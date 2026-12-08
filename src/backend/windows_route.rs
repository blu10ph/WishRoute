//! Windows IPv4 路由表写路径：IP Helper API（`MIB_IPFORWARD_ROW2`）。
//!
//! 语义约定（与设计文档 §3.2/3.3、§8 对齐）：
//! - 每次写操作后立即读回验证（`GetIpForwardEntry2` / 重读路由表），
//!   未收敛即报告失败并进入补偿。
//! - 我们创建的路由以 `Protocol = RouteProtocolNetMgmt` 标记，
//!   `inspect` 只读回这个标记的路由，避免把系统直连/广播路由混进规则表。
//! - 规则 ID 是确定性的 `w-<dest>-<prefix>`（如 `w-198.51.100.0-24`），
//!   不依赖进程内映射，任何进程实例都能按 ID 删除同一路由。
//! - metric 缺省时使用 256（保守值，通常高于接口 metric，不抢默认出口）。
//! - 本阶段只管理 IPv4；IPv6 目标以类型化错误拒绝（见 `apply_step`）。
//!
//! 所有非 `pub(crate)` 纯函数（前缀换算、ID 编解码、默认路由选择、
//! 行参数换算）都可以在无显示、无管理员权限的单元测试中直接验证。

use std::net::{IpAddr, Ipv4Addr};

use ipnet::IpNet;
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CreateIpForwardEntry2, DeleteIpForwardEntry2, FreeMibTable, GetIpForwardEntry2,
    GetIpForwardTable2, InitializeIpForwardEntry, SetIpForwardEntry2,
    MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, SOCKADDR_IN, SOCKADDR_INET, NL_ROUTE_PROTOCOL,
};
use windows_sys::Win32::Networking::WinSock::RouteProtocolNetMgmt;

use crate::error::BackendError;
use crate::model::{RuleId, TargetRule};

/// 我们创建/管理的路由协议标记。
pub const MANAGED_PROTOCOL: NL_ROUTE_PROTOCOL = RouteProtocolNetMgmt;

/// metric 缺省值：高于常见接口 metric，默认不抢出口。
pub const DEFAULT_ROUTE_METRIC: u32 = 256;

/// 无限有效期（CreateIpForwardEntry2 用 0 表示永久，这里保持显式常量）。
const LIFETIME_INFINITE: u32 = 0;

// ---------------------------------------------------------------------------
// 纯逻辑：规则 ID 与前缀换算（单元测试覆盖）
// ---------------------------------------------------------------------------

/// 规则 ID：`w-<dest>-<prefix>`，如 `w-198.51.100.0-24`。
pub fn make_rule_id(net: &IpNet) -> RuleId {
    match net {
        IpNet::V4(v4) => RuleId::new(format!("w-{}-{}", v4.network(), v4.prefix_len())),
        IpNet::V6(v6) => RuleId::new(format!("w-{}-{}", v6.network(), v6.prefix_len())),
    }
}

/// 解析确定性规则 ID；非本工具格式的 ID 返回 None。
pub fn parse_rule_id(id: &str) -> Option<IpNet> {
    let rest = id.strip_prefix("w-")?;
    let (addr, prefix) = rest.rsplit_once('-')?;
    let prefix: u8 = prefix.parse().ok()?;
    let ip: IpAddr = addr.parse().ok()?;
    match (ip, prefix) {
        (IpAddr::V4(ip), prefix) => IpNet::new(ip.into(), prefix).ok(),
        (IpAddr::V6(ip), prefix) => IpNet::new(ip.into(), prefix).ok(),
    }
}

/// `IpNet` -> 目标前缀（SOCKADDR_INET, PrefixLength）。
pub fn prefix_of(net: &IpNet) -> Result<(SOCKADDR_INET, u8), BackendError> {
    match net {
        IpNet::V4(v4) => Ok((ipv4_sockaddr(v4.network()), v4.prefix_len())),
        IpNet::V6(_) => Err(BackendError::UnsupportedOperation(
            "IPv6 route management lands with a later phase; this build manages IPv4 only"
                .into(),
        )),
    }
}

/// IPv4 地址 -> SOCKADDR_INET。
pub fn ipv4_sockaddr(ip: Ipv4Addr) -> SOCKADDR_INET {
    let octets = ip.octets();
    // S_addr 在内存中必须呈现网络序字节（a.b.c.d 依次存放）；
    // 用本机序解释字节组得到的 u32，在任意字节序机器上写入后
    // 内存布局都与网络序一致（读回侧对称地使用 to_ne_bytes）。
    let s_addr = u32::from_ne_bytes(octets);
    let mut sa = SOCKADDR_IN::default();
    sa.sin_family = AF_INET;
    sa.sin_addr.S_un.S_addr = s_addr;
    SOCKADDR_INET { Ipv4: sa }
}

/// SOCKADDR_INET -> IPv4 字符串（非 IPv4 时返回 None）。
pub fn sockaddr_to_ipv4_string(sa: &SOCKADDR_INET) -> Option<String> {
    unsafe {
        if sa.si_family != AF_INET {
            return None;
        }
        let bytes = sa.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes();
        Some(std::net::Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]).to_string())
    }
}

/// 从候选行里选最优 IPv4 默认路由（metric 最小且前缀为 0.0.0.0/0）。
pub fn best_default_row(rows: &[MIB_IPFORWARD_ROW2]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| is_default_row(r))
        .min_by_key(|(_, r)| r.Metric)
        .map(|(i, _)| i)
}

/// 判断一行是否为 IPv4 默认路由（0.0.0.0/0）。
pub fn is_default_row(row: &MIB_IPFORWARD_ROW2) -> bool {
    unsafe {
        row.DestinationPrefix.Prefix.si_family == AF_INET
            && row.DestinationPrefix.PrefixLength == 0
            && row.DestinationPrefix.Prefix.Ipv4.sin_addr.S_un.S_addr == 0
    }
}

/// 我们管理的路由（inspect 读回与补偿都用这个过滤）。
pub fn is_managed_row(row: &MIB_IPFORWARD_ROW2) -> bool {
    row.Protocol == MANAGED_PROTOCOL
}

/// 构造一行“绑定接口”的路由参数（不落库）。
#[allow(clippy::too_many_arguments)]
pub fn build_route_row(
    net: &IpNet,
    if_index: u32,
    gateway_v4: Option<Ipv4Addr>,
    metric: u32,
) -> Result<MIB_IPFORWARD_ROW2, BackendError> {
    let (prefix, prefix_len) = prefix_of(net)?;
    let mut row = MIB_IPFORWARD_ROW2::default();
    unsafe { InitializeIpForwardEntry(&mut row) };
    row.InterfaceIndex = if_index;
    row.DestinationPrefix.Prefix = prefix;
    row.DestinationPrefix.PrefixLength = prefix_len;
    row.NextHop = match gateway_v4 {
        Some(gw) => ipv4_sockaddr(gw),
        None => ipv4_sockaddr(Ipv4Addr::UNSPECIFIED), // on-link
    };
    row.Metric = metric;
    row.Protocol = MANAGED_PROTOCOL;
    row.ValidLifetime = LIFETIME_INFINITE;
    row.PreferredLifetime = LIFETIME_INFINITE;
    Ok(row)
}

/// 生成 inspect 读回用的规则条目（接口名由适配层回填）。
pub fn rule_from_row(row: &MIB_IPFORWARD_ROW2, interface_name: &str) -> Option<TargetRule> {
    unsafe {
        if row.DestinationPrefix.Prefix.si_family != AF_INET {
            return None;
        }
        let bytes = row
            .DestinationPrefix
            .Prefix
            .Ipv4
            .sin_addr
            .S_un
            .S_addr
            .to_ne_bytes();
        let network = std::net::Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]);
        let net = IpNet::new(network.into(), row.DestinationPrefix.PrefixLength).ok()?;
        Some(TargetRule {
            rule_id: make_rule_id(&net),
            target: crate::model::Target::Cidr(net),
            interface: crate::model::InterfaceId::new(interface_name),
            metric: Some(row.Metric),
            enabled: true,
        })
    }
}

// ---------------------------------------------------------------------------
// FFI 封装：路由表读写
// ---------------------------------------------------------------------------

/// 读取 IPv4 路由表全部条目（调用方负责 FreeMibTable 的封装在此消化）。
pub fn get_forward_table() -> Result<Vec<MIB_IPFORWARD_ROW2>, BackendError> {
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    let rc = unsafe { GetIpForwardTable2(AF_INET, &mut table) };
    if rc != NO_ERROR {
        return Err(BackendError::ExecutionFailed(format!(
            "GetIpForwardTable2 failed with code {rc}"
        )));
    }
    let mut rows = Vec::new();
    unsafe {
        if !table.is_null() {
            let count = (*table).NumEntries as usize;
            // Table 在 C 里是柔性数组，Rust 类型只声明了 1 个元素；
            // 必须以基址做指针遍历，不能用会做边界检查的索引访问。
            let base = (*table).Table.as_ptr();
            for i in 0..count {
                rows.push(*base.add(i));
            }
            FreeMibTable(table as *const core::ffi::c_void);
        }
    }
    Ok(rows)
}

/// 按行写入路由表（Create）。
pub fn create_route(row: &MIB_IPFORWARD_ROW2) -> Result<(), BackendError> {
    let rc = unsafe { CreateIpForwardEntry2(row) };
    if rc != NO_ERROR {
        return Err(BackendError::ExecutionFailed(format!(
            "CreateIpForwardEntry2 failed with code {rc}"
        )));
    }
    Ok(())
}

/// 修改路由表已有条目（Set）。
pub fn set_route(row: &MIB_IPFORWARD_ROW2) -> Result<(), BackendError> {
    let rc = unsafe { SetIpForwardEntry2(row) };
    if rc != NO_ERROR {
        return Err(BackendError::ExecutionFailed(format!(
            "SetIpForwardEntry2 failed with code {rc}"
        )));
    }
    Ok(())
}

/// 删除路由表条目（Delete，按 (目标前缀, 接口) 精确匹配）。
pub fn delete_route(row: &MIB_IPFORWARD_ROW2) -> Result<(), BackendError> {
    let rc = unsafe { DeleteIpForwardEntry2(row) };
    if rc != NO_ERROR {
        return Err(BackendError::ExecutionFailed(format!(
            "DeleteIpForwardEntry2 failed with code {rc}"
        )));
    }
    Ok(())
}

/// 读回一条路由：按 (目标前缀, 接口索引) 定位，返回系统中的实际行。
pub fn read_back(row: &MIB_IPFORWARD_ROW2) -> Result<Option<MIB_IPFORWARD_ROW2>, BackendError> {
    let mut probe = *row;
    probe.Metric = 0;
    probe.Protocol = MANAGED_PROTOCOL;
    let rc = unsafe { GetIpForwardEntry2(&mut probe) };
    if rc == NO_ERROR {
        Ok(Some(probe))
    } else if rc == ERROR_NOT_FOUND {
        Ok(None)
    } else {
        Err(BackendError::ExecutionFailed(format!(
            "GetIpForwardEntry2 failed with code {rc}"
        )))
    }
}

/// 判断两行的路由身份是否相同（目标前缀 + 接口）。
pub fn same_route_identity(a: &MIB_IPFORWARD_ROW2, b: &MIB_IPFORWARD_ROW2) -> bool {
    a.InterfaceIndex == b.InterfaceIndex
        && a.DestinationPrefix.PrefixLength == b.DestinationPrefix.PrefixLength
        && unsafe { a.DestinationPrefix.Prefix.si_family == b.DestinationPrefix.Prefix.si_family }
        && unsafe {
            a.DestinationPrefix.Prefix.Ipv4.sin_addr.S_un.S_addr
                == b.DestinationPrefix.Prefix.Ipv4.sin_addr.S_un.S_addr
        }
}

/// 在快照里按路由身份查找。
pub fn find_row<'a>(
    rows: &'a [MIB_IPFORWARD_ROW2],
    identity: &MIB_IPFORWARD_ROW2,
) -> Option<&'a MIB_IPFORWARD_ROW2> {
    rows.iter().find(|r| same_route_identity(r, identity))
}

// ---------------------------------------------------------------------------
// 测试：纯逻辑（不触系统）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn row_v4(network: [u8; 4], prefix_len: u8, if_index: u32, metric: u32) -> MIB_IPFORWARD_ROW2 {
        let mut row = MIB_IPFORWARD_ROW2::default();
        row.InterfaceIndex = if_index;
        row.DestinationPrefix.Prefix = ipv4_sockaddr(Ipv4Addr::from(network));
        row.DestinationPrefix.PrefixLength = prefix_len;
        row.Metric = metric;
        row.Protocol = MANAGED_PROTOCOL;
        row
    }

    #[test]
    fn rule_id_roundtrip() {
        let net: IpNet = "198.51.100.0/24".parse().unwrap();
        let id = make_rule_id(&net);
        assert_eq!(id.as_str(), "w-198.51.100.0-24");
        assert_eq!(parse_rule_id(id.as_str()), Some(net));
        assert_eq!(parse_rule_id("mock-3"), None);
        assert_eq!(parse_rule_id("w-not-an-ip-24"), None);
    }

    #[test]
    fn ipv4_sockaddr_preserves_byte_order() {
        let sa = ipv4_sockaddr(Ipv4Addr::new(192, 168, 7, 2));
        let text = sockaddr_to_ipv4_string(&sa).unwrap();
        assert_eq!(text, "192.168.7.2");
        let unspecified = ipv4_sockaddr(Ipv4Addr::UNSPECIFIED);
        assert_eq!(sockaddr_to_ipv4_string(&unspecified).unwrap(), "0.0.0.0");
    }

    #[test]
    fn v6_targets_are_rejected_typed() {
        let net: IpNet = "2001:db8::/32".parse().unwrap();
        assert!(prefix_of(&net).is_err());
    }

    #[test]
    fn best_default_row_picks_lowest_metric() {
        let rows = vec![
            row_v4([10, 0, 0, 0], 8, 1, 500),
            row_v4([0, 0, 0, 0], 0, 2, 35),
            row_v4([0, 0, 0, 0], 0, 3, 20),
            row_v4([192, 168, 1, 0], 24, 4, 1),
        ];
        let best = best_default_row(&rows).unwrap();
        assert_eq!(rows[best].InterfaceIndex, 3);
        assert_eq!(best_default_row(&[]), None);
        // 没有默认路由时返回 None
        let rows = vec![row_v4([10, 0, 0, 0], 8, 1, 500)];
        assert_eq!(best_default_row(&rows), None);
    }

    #[test]
    fn build_route_row_sets_managed_protocol_and_metric() {
        let net: IpNet = "198.51.100.0/24".parse().unwrap();
        let row = build_route_row(&net, 7, Some(Ipv4Addr::new(192, 168, 7, 1)), 50).unwrap();
        assert_eq!(row.InterfaceIndex, 7);
        assert_eq!(row.Metric, 50);
        assert_eq!(row.Protocol, MANAGED_PROTOCOL);
        assert_eq!(sockaddr_to_ipv4_string(unsafe { &row.NextHop }).unwrap(), "192.168.7.1");
        // on-link：无网关时 NextHop 为 0.0.0.0
        let row = build_route_row(&net, 7, None, DEFAULT_ROUTE_METRIC).unwrap();
        assert_eq!(sockaddr_to_ipv4_string(unsafe { &row.NextHop }).unwrap(), "0.0.0.0");
        assert_eq!(row.Metric, DEFAULT_ROUTE_METRIC);
    }

    #[test]
    fn identity_matching_ignores_metric_and_protocol() {
        let a = row_v4([198, 51, 100, 0], 24, 7, 50);
        let mut b = row_v4([198, 51, 100, 0], 24, 7, 999);
        b.Protocol = 1;
        assert!(same_route_identity(&a, &b));
        let c = row_v4([198, 51, 100, 0], 24, 8, 50);
        assert!(!same_route_identity(&a, &c));
        assert_eq!(find_row(&[a.clone(), c.clone()], &b).map(|r| r.InterfaceIndex), Some(7));
    }

    #[test]
    fn managed_rows_are_filtered() {
        let managed = row_v4([198, 51, 100, 0], 24, 7, 50);
        let mut system = row_v4([10, 0, 0, 0], 8, 1, 500);
        system.Protocol = 2; // RouteProtocolLocal
        let rows = vec![managed, system];
        let filtered: Vec<_> = rows.iter().filter(|r| is_managed_row(r)).collect();
        assert_eq!(filtered.len(), 1);
    }
}
