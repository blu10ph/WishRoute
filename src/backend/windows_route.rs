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
//! 默认出口切换为什么走“接口跃点数”而不是改 `0.0.0.0/0` 行：
//! `MIB_IPFORWARD_ROW2.Metric` 只是**路由 metric 偏移**，Windows 选路用的是
//! `接口 metric + 路由偏移`，且 DHCP 会持续重新发布各接口自己的默认路由。
//! 因此只改一条默认路由行既改不动（`SetIpForwardEntry2` 要求
//! DestinationPrefix 与 NextHop 必须匹配“指定接口上”的既有条目，而
//! `InterfaceLuid` 一旦沿用旧接口的值就会把写入打到旧接口上），也压不过
//! 自动跃点数的重新发布。要稳定地把默认出口切到目标网卡，必须写目标
//! 接口的 IPv4 跃点数（并关闭其自动跃点数），等价于
//! `netsh interface ipv4 set interface <alias> metric=N`。
//!
//! 所有非 `pub(crate)` 纯函数（前缀换算、ID 编解码、默认路由选择、
//! 接口跃点数规划、行参数换算）都可以在无显示、无管理员权限的
//! 单元测试中直接验证。

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};

use ipnet::IpNet;
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CreateIpForwardEntry2, DeleteIpForwardEntry2, FreeMibTable, GetIpForwardEntry2,
    GetIpForwardTable2, GetIpInterfaceEntry, InitializeIpForwardEntry, InitializeIpInterfaceEntry,
    MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2, MIB_IPINTERFACE_ROW, SetIpInterfaceEntry,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, NL_ROUTE_PROTOCOL, SOCKADDR_INET, SOCKADDR_IN,
};
use windows_sys::Win32::Networking::WinSock::RouteProtocolNetMgmt;

use crate::error::BackendError;
use crate::model::{RuleId, TargetRule};

/// 我们创建/管理的路由协议标记。
pub const MANAGED_PROTOCOL: NL_ROUTE_PROTOCOL = RouteProtocolNetMgmt;

/// metric 缺省值：高于常见接口 metric，默认不抢出口。
pub const DEFAULT_ROUTE_METRIC: u32 = 256;

/// Windows 允许的接口跃点数下限（1 已经是最优先）。
pub const MIN_INTERFACE_METRIC: u32 = 1;

/// 无限有效期（CreateIpForwardEntry2 用 0 表示永久，这里保持显式常量）。
const LIFETIME_INFINITE: u32 = 0;

// ---------------------------------------------------------------------------
// 纯逻辑：规则 ID 与前缀换算（单元测试覆盖）
// ---------------------------------------------------------------------------

/// 规则 ID：`w-<dest>-<prefix>`，如 `w-198.51.100.0-24`。
/// 编码逻辑的唯一实现在 `Target::rule_id`（模型层），这里薄封装。
pub fn make_rule_id(net: &IpNet) -> RuleId {
    crate::model::Target::Cidr(net.clone()).rule_id()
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

/// 默认路由的有效 metric = 接口跃点数 + 路由 metric 偏移（文档口径）。
pub fn effective_metric(interface_metric: u32, route_offset: u32) -> u32 {
    interface_metric.saturating_add(route_offset)
}

/// 从候选行里选最优 IPv4 默认路由（按**有效 metric**，与 Windows 选路一致）。
///
/// 只有 `eligible_interfaces` 里的接口才参与竞争：链路断开 / 无网关的接口
/// 即使路由表里还残留 0.0.0.0/0（静态配置或之前固定过跃点数），也不能被
/// 当作可用的默认出口。
///
/// `interface_metrics` 以 ifIndex 为键；读不到某接口的跃点数时按 0 处理，
/// 退化为“只比偏移”，不会因为缺数据而误判成别的接口。
pub fn best_default_row(
    rows: &[MIB_IPFORWARD_ROW2],
    interface_metrics: &HashMap<u32, u32>,
    eligible_interfaces: &HashSet<u32>,
) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| is_default_row(r) && eligible_interfaces.contains(&r.InterfaceIndex))
        .min_by_key(|(_, r)| {
            effective_metric(
                *interface_metrics.get(&r.InterfaceIndex).unwrap_or(&0),
                r.Metric,
            )
        })
        .map(|(i, _)| i)
}

/// 一个接口 IPv4 跃点数的快照（撤销时要连同自动跃点数开关一起还原）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceMetric {
    pub index: u32,
    pub metric: u32,
    pub use_automatic_metric: bool,
}

/// 规划“让 target 成为默认出口”需要改动的接口跃点数，返回最小改动集合。
///
/// `current` 是 (ifIndex, 当前接口跃点数) 列表，必须包含 target 以及所有
/// 当前持有默认路由的接口。规则：
/// - 只有一个接口有默认路由 → 无需改动；
/// - target 已经严格最小 → 无需改动；
/// - 其它接口的最小跃点数 > 1 → 把 target 设为 `其它最小值 - 1`；
/// - 其它接口已经踩到 1（无法再低）→ target 取 1，并把冲突的接口抬到 2。
///
/// 该函数是纯函数，可在无权限、无系统的单元测试中验证。
pub fn metric_plan(current: &[(u32, u32)], target: u32) -> Vec<(u32, u32)> {
    let others: Vec<(u32, u32)> = current
        .iter()
        .copied()
        .filter(|(index, _)| *index != target)
        .collect();
    let Some(&(_, others_min)) = others.iter().min_by_key(|(_, metric)| *metric) else {
        // 没有竞争对手：本机只有目标接口能出网。
        return Vec::new();
    };
    let target_now = current
        .iter()
        .find(|(index, _)| *index == target)
        .map(|(_, metric)| *metric);
    if target_now.is_some_and(|metric| metric < others_min) {
        return Vec::new();
    }
    if others_min > MIN_INTERFACE_METRIC {
        let want = others_min - 1;
        if target_now == Some(want) {
            return Vec::new();
        }
        vec![(target, want)]
    } else {
        // 其它接口已是最小值：把 target 钉到 1，并抬升与其冲突的接口。
        let mut plan = Vec::new();
        if target_now != Some(MIN_INTERFACE_METRIC) {
            plan.push((target, MIN_INTERFACE_METRIC));
        }
        for (index, metric) in others {
            if metric <= MIN_INTERFACE_METRIC {
                plan.push((index, MIN_INTERFACE_METRIC + 1));
            }
        }
        plan
    }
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

/// 读取指定接口的 IPv4 跃点数与自动跃点数开关。
pub fn get_interface_metric(index: u32) -> Result<InterfaceMetric, BackendError> {
    let row = get_interface_row(index)?;
    Ok(InterfaceMetric {
        index,
        metric: row.Metric,
        use_automatic_metric: row.UseAutomaticMetric != 0,
    })
}

/// 取一份可写的 IPv4 接口行（必须先 Get 再改，避免把未设置的字段清零）。
fn get_interface_row(index: u32) -> Result<MIB_IPINTERFACE_ROW, BackendError> {
    let mut row = MIB_IPINTERFACE_ROW::default();
    unsafe { InitializeIpInterfaceEntry(&mut row) };
    row.Family = AF_INET as u16;
    row.InterfaceIndex = index;
    let rc = unsafe { GetIpInterfaceEntry(&mut row) };
    if rc != NO_ERROR {
        return Err(BackendError::ExecutionFailed(format!(
            "GetIpInterfaceEntry(ifIndex {index}) failed with code {rc}"
        )));
    }
    Ok(row)
}

/// 把接口 IPv4 跃点数钉为固定值（关闭自动跃点数），返回改前快照用于撤销。
///
/// 关闭自动跃点数是必须的：只要 `UseAutomaticMetric` 为真，Windows 会在
/// 每次链路变化按链路速度重算跃点数，把手写的值覆盖回去。
pub fn pin_interface_metric(index: u32, metric: u32) -> Result<InterfaceMetric, BackendError> {
    let before = get_interface_metric(index)?;
    let mut row = get_interface_row(index)?;
    row.UseAutomaticMetric = 0;
    row.Metric = metric.max(MIN_INTERFACE_METRIC);
    // 文档要求 IPv4 的 SitePrefixLength 必须为 0；但 Windows 10 上
    // GetIpInterfaceEntry 可能返回 64 等非法值，直接 SetIpInterfaceEntry
    // 会以 ERROR_INVALID_PARAMETER (87) 失败。
    row.SitePrefixLength = 0;
    let rc = unsafe { SetIpInterfaceEntry(&mut row) };
    if rc != NO_ERROR {
        return Err(BackendError::ExecutionFailed(format!(
            "SetIpInterfaceEntry(ifIndex {index}, metric {metric}) failed with code {rc}"
        )));
    }
    Ok(before)
}

/// 还原接口跃点数快照（连同自动跃点数开关）。
pub fn restore_interface_metric(saved: &InterfaceMetric) -> Result<(), BackendError> {
    let mut row = get_interface_row(saved.index)?;
    row.UseAutomaticMetric = u8::from(saved.use_automatic_metric);
    row.Metric = saved.metric;
    // 同 pin_interface_metric：IPv4 必须显式清零，避免 ERROR_INVALID_PARAMETER。
    row.SitePrefixLength = 0;
    let rc = unsafe { SetIpInterfaceEntry(&mut row) };
    if rc != NO_ERROR {
        return Err(BackendError::ExecutionFailed(format!(
            "SetIpInterfaceEntry(restore ifIndex {}, metric {}) failed with code {rc}",
            saved.index, saved.metric
        )));
    }
    Ok(())
}

/// 采集一组接口的跃点数，返回 (ifIndex -> metric) 映射，读不到的接口跳过。
pub fn interface_metrics(indices: &[u32]) -> HashMap<u32, u32> {
    let mut map = HashMap::new();
    for index in indices {
        if let Ok(metric) = get_interface_metric(*index) {
            map.insert(metric.index, metric.metric);
        }
    }
    map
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

    /// 有效 metric = 接口跃点数 + 路由偏移。这是 Windows 真正的选路口径；
    /// 只比偏移（曾经的实现）会在两条默认路由偏移相同时选错网卡。
    #[test]
    fn best_default_row_uses_effective_metric() {
        let rows = vec![
            row_v4([10, 0, 0, 0], 8, 1, 500),
            // 两条默认路由的偏移相同，胜负完全取决于接口跃点数。
            row_v4([0, 0, 0, 0], 0, 2, 0),
            row_v4([0, 0, 0, 0], 0, 3, 0),
            row_v4([192, 168, 1, 0], 24, 4, 1),
        ];
        let eligible: HashSet<u32> = [2, 3, 4].into_iter().collect();
        let mut im = HashMap::new();
        im.insert(2, 35);
        im.insert(3, 25);
        let best = best_default_row(&rows, &im, &eligible).unwrap();
        assert_eq!(rows[best].InterfaceIndex, 3, "接口跃点数小的网卡应胜出");

        // 路由偏移可以反超接口跃点数：eth 25+20=45 输给 wifi 40+0=40。
        let rows = vec![
            row_v4([0, 0, 0, 0], 0, 2, 20),
            row_v4([0, 0, 0, 0], 0, 3, 0),
        ];
        let eligible23: HashSet<u32> = [2, 3].into_iter().collect();
        let mut im = HashMap::new();
        im.insert(2, 25);
        im.insert(3, 40);
        let best = best_default_row(&rows, &im, &eligible23).unwrap();
        assert_eq!(
            rows[best].InterfaceIndex, 3,
            "有效 metric 更小的一方（wifi 40 < eth 45）应胜出"
        );

        // 缺接口跃点数时退化为只比偏移，不 panic。
        let empty = HashMap::new();
        assert_eq!(best_default_row(&rows, &empty, &eligible23), Some(1));
        assert_eq!(best_default_row(&[], &im, &eligible23), None);
    }

    /// 断开的接口即使路由表残留更优的默认路由，也不能抢走默认出口；
    /// 没有任何合格接口时宁可返回 None，而不是把断开接口标成默认。
    #[test]
    fn best_default_row_ignores_ineligible_interfaces() {
        let rows = vec![
            // 已断开的 WLAN 残留默认路由，且接口跃点数更低。
            row_v4([0, 0, 0, 0], 0, 24, 0),
            // 在线的以太网。
            row_v4([0, 0, 0, 0], 0, 13, 0),
        ];
        let mut im = HashMap::new();
        im.insert(24, 1);
        im.insert(13, 25);
        let eligible: HashSet<u32> = [13].into_iter().collect();
        let best = best_default_row(&rows, &im, &eligible).unwrap();
        assert_eq!(rows[best].InterfaceIndex, 13, "断开的接口不应参与默认出口竞争");

        let none: HashSet<u32> = [7].into_iter().collect();
        assert_eq!(best_default_row(&rows, &im, &none), None);
    }

    #[test]
    fn metric_plan_keeps_changes_minimal() {
        // eth=25（当前默认）, wifi=35 → wifi 设 24 即可胜出。
        let plan = metric_plan(&[(1, 25), (2, 35)], 2);
        assert_eq!(plan, vec![(2, 24)]);

        // 目标已经严格最小 → 不动任何东西。
        assert!(metric_plan(&[(1, 25), (2, 10)], 2).is_empty());

        // 只有一个接口有默认路由 → 无需改动。
        assert!(metric_plan(&[(2, 35)], 2).is_empty());

        // 对手已在最小值 1 → 目标钉 1，冲突者抬到 2。
        let plan = metric_plan(&[(1, 1), (2, 35)], 2);
        assert_eq!(plan, vec![(2, 1), (1, 2)]);

        // 目标跃点数与期望值相同 → 无需再写。
        assert!(metric_plan(&[(1, 25), (2, 24)], 2).is_empty());
    }

    #[test]
    fn effective_metric_saturates_instead_of_overflowing() {
        assert_eq!(effective_metric(u32::MAX, 10), u32::MAX);
        assert_eq!(effective_metric(25, 20), 45);
    }

    #[test]
    fn build_route_row_sets_managed_protocol_and_metric() {
        let net: IpNet = "198.51.100.0/24".parse().unwrap();
        let row = build_route_row(&net, 7, Some(Ipv4Addr::new(192, 168, 7, 1)), 50).unwrap();
        assert_eq!(row.InterfaceIndex, 7);
        assert_eq!(row.Metric, 50);
        assert_eq!(row.Protocol, MANAGED_PROTOCOL);
        assert_eq!(sockaddr_to_ipv4_string(&row.NextHop).unwrap(), "192.168.7.1");
        // on-link：无网关时 NextHop 为 0.0.0.0
        let row = build_route_row(&net, 7, None, DEFAULT_ROUTE_METRIC).unwrap();
        assert_eq!(sockaddr_to_ipv4_string(&row.NextHop).unwrap(), "0.0.0.0");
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
