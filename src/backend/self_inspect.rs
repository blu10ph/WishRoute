//! Windows 只读自检：IP Helper 的 `GetAdaptersAddresses` 枚举接口，
//! 并用 `wlanapi` 补齐 Wi-Fi 的“网络名”（SSID / 配置文件名）。
//!
//! 仅使用原生 API（不 shell out）。默认出口推断：在处于 Up 状态、
//! 拥有网关且非回环的接口中，取 IPv4 接口 metric 最小者；
//! 该推断只是回退值——`WindowsBackend::snapshot` 会用真实路由表的
//! 有效 metric（接口 metric + 路由 metric 偏移）覆盖它，避免两套口径。
//!
//! 两个曾经导致“网卡列表不全 / 要点几次刷新才出来”的要点：
//! 1. 必须带 `GAA_FLAG_INCLUDE_ALL_INTERFACES`。文档明确：不设该 flag 时，
//!    只返回“已绑定到指定地址族的适配器”的地址；未连接 / 正在 DHCP /
//!    仅有链路本地地址的网卡会整条不出现。
//! 2. `GetAdaptersAddresses` 的两次调用之间适配器列表可能变化并再次返回
//!    `ERROR_BUFFER_OVERFLOW`，官方示例就是按新尺寸重试（最多 3 次）；
//!    只调一次会把“网络正在变动”变成整表读取失败。

use std::net::{Ipv4Addr, Ipv6Addr};
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_FASTETHER, IF_TYPE_FASTETHER_FX,
    IF_TYPE_GIGABITETHERNET, IF_TYPE_IEEE80211, IF_TYPE_IEEE80216_WMAN, IF_TYPE_IEEE8023AD_LAG,
    IF_TYPE_IP, IF_TYPE_IS088023_CSMACD, IF_TYPE_L2_VLAN, IF_TYPE_L3_IPVLAN, IF_TYPE_MODEM,
    IF_TYPE_PPP, IF_TYPE_PPPMULTILINKBUNDLE, IF_TYPE_PROP_VIRTUAL, IF_TYPE_SOFTWARE_LOOPBACK,
    IF_TYPE_TUNNEL, IF_TYPE_VIRTUALIPADDRESS, IF_TYPE_WWANPP, IF_TYPE_WWANPP2,
    IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_GATEWAY_ADDRESS_LH, IP_ADAPTER_UNICAST_ADDRESS_LH,
    GAA_FLAG_INCLUDE_ALL_INTERFACES, GAA_FLAG_INCLUDE_GATEWAYS,
};
use windows_sys::Win32::NetworkManagement::Ndis::{
    IfOperStatusDormant, IfOperStatusUp, NET_IF_CONNECTION_TYPE,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6,
};

use crate::backend::windows_wlan;
use crate::error::BackendError;

/// 读取失败时的最大重试次数（官方示例用 3）。
const MAX_TRIES: usize = 3;

/// IANA 定义的接口类型编号（SDK IF_TYPE_* 常量）中，本项目需要区分的那些。
const IF_TYPE_ETHERNET_SET: &[u32] = &[
    IF_TYPE_ETHERNET_CSMACD,
    IF_TYPE_IS088023_CSMACD,
    IF_TYPE_FASTETHER,
    IF_TYPE_FASTETHER_FX,
    IF_TYPE_GIGABITETHERNET,
    IF_TYPE_IEEE8023AD_LAG,
];
const IF_TYPE_WIFI_SET: &[u32] = &[IF_TYPE_IEEE80211, IF_TYPE_IEEE80216_WMAN];
const IF_TYPE_TUNNEL_SET: &[u32] = &[IF_TYPE_TUNNEL, IF_TYPE_IP];
const IF_TYPE_VIRTUAL_SET: &[u32] = &[
    IF_TYPE_PROP_VIRTUAL,
    IF_TYPE_VIRTUALIPADDRESS,
    IF_TYPE_L2_VLAN,
    IF_TYPE_L3_IPVLAN,
];
const IF_TYPE_CELLULAR_SET: &[u32] = &[IF_TYPE_WWANPP, IF_TYPE_WWANPP2];
const IF_TYPE_DIALUP_SET: &[u32] = &[IF_TYPE_PPP, IF_TYPE_PPPMULTILINKBUNDLE, IF_TYPE_MODEM];

/// 单个适配器的观测结果。
struct AdapterRow {
    name: String,
    kind: &'static str,
    is_up: bool,
    is_dormant: bool,
    ipv4_metric: u32,
    if_index: u32,
    gateway: Option<String>,
    addresses: Vec<String>,
    description: String,
    link_speed_mbps: Option<u64>,
    /// 适配器 GUID（`AdapterName`），用于把接口与 wlanapi 的 Wi-Fi 界面配对。
    adapter_guid: String,
    #[allow(dead_code)]
    connection_type: NET_IF_CONNECTION_TYPE,
}

/// 标记 NDIS 过滤器绑定（形如“网卡描述-WFP Native MAC Layer LightWeight Filter-0000”）。
///
/// 它们不是可插拔网卡，只是过滤驱动挂在物理网卡上的层；带上
/// `GAA_FLAG_INCLUDE_ALL_INTERFACES` 后会成批出现（实测一台机器 40+ 条），
/// 不识别就会把界面重新淹没成“分不清哪块是真网卡”。判定用的是 API 数据的
/// 结构特征，不是名字猜测：
/// 1. `Description` 以 NDIS 轻量过滤器的固定后缀 `-0000` 结尾；
/// 2. 且列表里存在另一个接口的 `Description` 恰好是它的“父串 + `-`”。
/// 两个条件同时成立才算绑定，避免把 “Hyper-V Virtual Ethernet Adapter #2”
/// 这类只是前缀相同的真实适配器误判掉。
fn mark_filter_bindings(rows: &mut [AdapterRow]) {
    let hits: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.description.ends_with("-0000"))
        .filter(|(i, row)| {
            rows.iter().enumerate().any(|(j, parent)| {
                j != *i
                    && !parent.description.is_empty()
                    && row.description.starts_with(&format!("{}-", parent.description))
            })
        })
        .map(|(i, _)| i)
        .collect();
    for i in hits {
        rows[i].kind = "binding";
    }
}

/// 读取当前系统网络快照。
pub fn inspect_windows() -> Result<crate::model::NetworkSnapshot, BackendError> {
    let mut rows = enum_adapters()?;
    mark_filter_bindings(&mut rows);
    // Wi-Fi 网络名（SSID / 配置文件名）。失败不影响主路径：拿不到就不显示。
    let wifi_names = windows_wlan::connected_network_names();

    // 当前默认出口：Up 且有网关、非回环的接口中 Ipv4Metric 最小者。
    let default_name = rows
        .iter()
        .filter(|r| r.is_up && r.gateway.is_some() && r.kind != "loopback" && r.kind != "binding")
        .min_by_key(|r| r.ipv4_metric)
        .map(|r| r.name.clone());

    let interfaces = rows
        .into_iter()
        .map(|r| {
            let is_default = default_name.as_deref() == Some(r.name.as_str());
            let network_name = if r.kind == "wifi" {
                wifi_names
                    .get(&norm_guid(&r.adapter_guid))
                    .filter(|n| !n.is_empty())
                    .cloned()
            } else {
                None
            };
            crate::model::InterfaceInfo {
                id: crate::model::InterfaceId::new(r.name.clone()),
                name: r.name,
                kind: r.kind.to_string(),
                addresses: r.addresses,
                is_default,
                is_up: r.is_up,
                is_dormant: r.is_dormant,
                network_name,
                description: Some(r.description).filter(|d| !d.is_empty()),
                link_speed_mbps: r.link_speed_mbps,
                index: r.if_index,
                gateway: r.gateway,
            }
        })
        .collect();

    Ok(crate::model::NetworkSnapshot {
        interfaces,
        default_interface: default_name.map(crate::model::InterfaceId::new),
        rules: Vec::new(),
    })
}

/// 调用 GetAdaptersAddresses 枚举所有适配器（含未完全配置的接口）。
fn enum_adapters() -> Result<Vec<AdapterRow>, BackendError> {
    // INCLUDE_GATEWAYS 填充网关链表；INCLUDE_ALL_INTERFACES 保证未绑定地址的
    // 网卡（正在连接 / 已断开 / 仅链路本地）也会出现在列表里。
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_INCLUDE_ALL_INTERFACES;
    let family = AF_UNSPEC as u32; // 同时获取 IPv4 与 IPv6
    let reserved = ptr::null();

    // 第一步：探测所需缓冲区大小。
    let mut size: u32 = 0;
    let probe =
        unsafe { GetAdaptersAddresses(family, flags, reserved, ptr::null_mut(), &mut size) };
    if probe == ERROR_NO_DATA {
        return Ok(Vec::new());
    }
    if probe != ERROR_BUFFER_OVERFLOW || size == 0 {
        return Err(BackendError::ExecutionFailed(format!(
            "GetAdaptersAddresses sizing call failed with code {probe}"
        )));
    }

    // 第二步：按探测值分配，并在列表变动导致缓冲区不足时放大重试。
    let mut buf = vec![0u8; size as usize];
    let mut ok = false;
    for attempt in 0..MAX_TRIES {
        let mut capacity = buf.len() as u32;
        let head = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        let rc = unsafe { GetAdaptersAddresses(family, flags, reserved, head, &mut capacity) };
        if rc == NO_ERROR {
            ok = true;
            break;
        }
        if rc == ERROR_NO_DATA {
            return Ok(Vec::new());
        }
        if rc == ERROR_BUFFER_OVERFLOW && attempt + 1 < MAX_TRIES {
            // Windows 会把所需尺寸写回 capacity；再加一点余量减少再次溢出。
            let needed = capacity.max(1) + capacity / 4 + 1024;
            buf = vec![0u8; needed as usize];
            continue;
        }
        return Err(BackendError::ExecutionFailed(format!(
            "GetAdaptersAddresses failed with code {rc}"
        )));
    }
    if !ok {
        return Err(BackendError::ExecutionFailed(
            "GetAdaptersAddresses 在重试 3 次后缓冲区仍不足（网络适配器列表正在变化，请稍候再刷新）"
                .into(),
        ));
    }

    let mut rows = Vec::new();
    let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !cur.is_null() {
        let adapter = unsafe { &*cur };
        rows.push(AdapterRow {
            name: wide_to_string(adapter.FriendlyName),
            kind: kind_from_if_type(adapter.IfType),
            is_up: adapter.OperStatus == IfOperStatusUp,
            is_dormant: adapter.OperStatus == IfOperStatusDormant,
            ipv4_metric: adapter.Ipv4Metric,
            if_index: unsafe { adapter.Anonymous1.Anonymous.IfIndex },
            gateway: first_gateway_v4(adapter.FirstGatewayAddress),
            addresses: collect_addresses(adapter.FirstUnicastAddress),
            description: wide_to_string(adapter.Description),
            link_speed_mbps: link_speed_mbps(adapter.TransmitLinkSpeed),
            adapter_guid: ansi_to_string(adapter.AdapterName),
            connection_type: adapter.ConnectionType,
        });
        cur = adapter.Next;
    }
    Ok(rows)
}

/// IANA IfType -> 平台无关的类型标签（入口层负责本地化显示）。
pub fn kind_from_if_type(if_type: u32) -> &'static str {
    if IF_TYPE_WIFI_SET.contains(&if_type) {
        "wifi"
    } else if IF_TYPE_ETHERNET_SET.contains(&if_type) {
        "ethernet"
    } else if if_type == IF_TYPE_SOFTWARE_LOOPBACK {
        "loopback"
    } else if IF_TYPE_CELLULAR_SET.contains(&if_type) {
        "cellular"
    } else if IF_TYPE_TUNNEL_SET.contains(&if_type) {
        "tunnel"
    } else if IF_TYPE_VIRTUAL_SET.contains(&if_type) {
        "virtual"
    } else if IF_TYPE_DIALUP_SET.contains(&if_type) {
        "dialup"
    } else {
        "other"
    }
}

/// 链路速率：0 与 u64::MAX 都是 Windows 表示“速率未知”的哨兵值
/// （断开 / NDIS 过滤器绑定常报 MAX），否则会把 18446744073709 Mbps 打到界面上。
fn link_speed_mbps(bps: u64) -> Option<u64> {
    match bps {
        0 | u64::MAX => None,
        // 超过 10 Tbps 的“速率”一定是哨兵或驱动瞎报，按未知处理。
        n if n > 10_000_000_000_000 => None,
        n => Some(n / 1_000_000),
    }
}

/// 以 NUL 结尾的 UTF-16 宽字符转 String。
fn wide_to_string(wide: *mut u16) -> String {
    if wide.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *wide.add(len) != 0 {
            len += 1;
        }
    }
    let slice = unsafe { std::slice::from_raw_parts(wide, len) };
    String::from_utf16_lossy(slice)
}

/// `AdapterName` 是以 NUL 结尾的 ANSI 字符串（适配器 GUID）。
fn ansi_to_string(raw: *mut u8) -> String {
    if raw.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *raw.add(len) != 0 {
            len += 1;
        }
    }
    let slice = unsafe { std::slice::from_raw_parts(raw, len) };
    String::from_utf8_lossy(slice).into_owned()
}

/// GUID 归一化：统一大写、去花括号，便于跨 API 比对。
fn norm_guid(guid: &str) -> String {
    guid.trim().trim_start_matches('{').trim_end_matches('}').to_ascii_uppercase()
}

/// 取第一个 IPv4 网关地址（写路由时的 NextHop）。
fn first_gateway_v4(first: *mut IP_ADAPTER_GATEWAY_ADDRESS_LH) -> Option<String> {
    let mut cur = first;
    while !cur.is_null() {
        let gw = unsafe { &*cur };
        let sa = gw.Address.lpSockaddr as *const SOCKADDR;
        if !sa.is_null() && unsafe { (*sa).sa_family } == AF_INET {
            let sin = sa as *const SOCKADDR_IN;
            let bytes = unsafe { (*sin).sin_addr.S_un.S_addr }.to_ne_bytes();
            return Some(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]).to_string());
        }
        cur = gw.Next;
    }
    None
}

/// 遍历单播地址链表，转换为 `ip/prefix` 字符串（IPv4 排在前面，便于展示）。
fn collect_addresses(first: *mut IP_ADAPTER_UNICAST_ADDRESS_LH) -> Vec<String> {
    let mut v4 = Vec::new();
    let mut v6 = Vec::new();
    let mut cur = first;
    while !cur.is_null() {
        let uc = unsafe { &*cur };
        let sa = uc.Address.lpSockaddr as *const SOCKADDR;
        if !sa.is_null() {
            let family = unsafe { (*sa).sa_family };
            if family == AF_INET {
                let sin = sa as *const SOCKADDR_IN;
                // S_addr 按网络字节序存放在内存中；以本机序读出字节
                // 即可直接得到 a.b.c.d 的排列。
                let bytes = unsafe { (*sin).sin_addr.S_un.S_addr }.to_ne_bytes();
                let ip = Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]);
                v4.push(format!("{ip}/{}", uc.OnLinkPrefixLength));
            } else if family == AF_INET6 {
                let sin6 = sa as *const SOCKADDR_IN6;
                let bytes = unsafe { (*sin6).sin6_addr.u.Byte };
                let ip = Ipv6Addr::from(bytes);
                v6.push(format!("{ip}/{}", uc.OnLinkPrefixLength));
            }
        }
        cur = uc.Next;
    }
    v4.extend(v6);
    v4
}

/// 测试辅助：让本模块的纯函数可被外部单测使用（避免 dead_code）。
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn if_type_maps_to_platform_kind_labels() {
        assert_eq!(kind_from_if_type(IF_TYPE_IEEE80211), "wifi");
        assert_eq!(kind_from_if_type(IF_TYPE_ETHERNET_CSMACD), "ethernet");
        assert_eq!(kind_from_if_type(IF_TYPE_GIGABITETHERNET), "ethernet");
        assert_eq!(kind_from_if_type(IF_TYPE_SOFTWARE_LOOPBACK), "loopback");
        assert_eq!(kind_from_if_type(IF_TYPE_PROP_VIRTUAL), "virtual");
        assert_eq!(kind_from_if_type(IF_TYPE_TUNNEL), "tunnel");
        assert_eq!(kind_from_if_type(IF_TYPE_WWANPP2), "cellular");
        assert_eq!(kind_from_if_type(IF_TYPE_PPP), "dialup");
        assert_eq!(kind_from_if_type(9999), "other");
    }

    #[test]
    fn guid_normalization_is_case_and_brace_insensitive() {
        assert_eq!(
            norm_guid("{f4a3-abc}"),
            norm_guid("f4a3-abc"),
            "花括号与大小写不应影响配对"
        );
        assert_eq!(norm_guid("  abcd  "), "ABCD");
    }

    #[test]
    fn zero_link_speed_is_reported_as_unknown() {
        assert_eq!(link_speed_mbps(0), None);
        assert_eq!(link_speed_mbps(1_000_000_000), Some(1000));
    }

    #[test]
    fn windows_flags_include_all_interfaces() {
        // 少了这个 flag，未绑定 IP 的网卡会整条消失（曾经的“Wi‑Fi 看不到”）。
        assert_ne!(GAA_FLAG_INCLUDE_ALL_INTERFACES, 0);
    }

    /// 只读自检冒烟：不要求管理员，也不断言具体网卡数量（CI 环境可能极少）。
    #[test]
    fn inspect_windows_does_not_error_on_live_system() {
        match inspect_windows() {
            Ok(snapshot) => {
                // 每个接口都必须有非空类型标签；有网关的应可解析为 IPv4。
                for i in &snapshot.interfaces {
                    assert!(!i.kind.is_empty());
                    if let Some(gw) = &i.gateway {
                        assert!(
                            gw.parse::<Ipv4Addr>().is_ok(),
                            "gateway {gw} is not an IPv4 literal"
                        );
                    }
                }
            }
            Err(err) => panic!("inspect_windows failed: {err}"),
        }
    }

    /// 真实系统交叉验证：Windows 上应当至少能看到一个回环接口。
    /// 该断言在 INCLUDE_ALL_INTERFACES 之前可能失败（枚举不全）。
    #[test]
    fn loopback_interface_is_enumerated() {
        let snapshot = inspect_windows().expect("enumerate adapters");
        assert!(
            snapshot
                .interfaces
                .iter()
                .any(|i| i.kind == "loopback" || i.name.to_lowercase().contains("loopback")),
            "回环接口缺失，枚举可能仍然不完整：{:?}",
            snapshot
                .interfaces
                .iter()
                .map(|i| (i.name.clone(), i.kind.clone()))
                .collect::<Vec<_>>()
        );
    }

    /// 构造一个最小 AdapterRow（只为验证绑定识别规则）。
    fn row(name: &str, description: &str) -> AdapterRow {
        AdapterRow {
            name: name.into(),
            kind: "ethernet",
            is_up: true,
            is_dormant: false,
            ipv4_metric: 25,
            if_index: 1,
            gateway: None,
            addresses: Vec::new(),
            description: description.into(),
            link_speed_mbps: None,
            adapter_guid: String::new(),
            connection_type: 0,
        }
    }

    /// 过滤器绑定必须靠“父网卡描述是前缀 + -0000 后缀”识别；
    /// 只共享前缀的真实适配器（如 Hyper-V 的 #2）不能被误判。
    #[test]
    fn filter_bindings_are_detected_from_description_structure() {
        let mut rows = vec![
            row("以太网", "Realtek Gaming GbE Family Controller"),
            row(
                "以太网-WFP Native MAC Layer LightWeight Filter-0000",
                "Realtek Gaming GbE Family Controller-WFP Native MAC Layer LightWeight Filter-0000",
            ),
            row("vEthernet (Default Switch)", "Hyper-V Virtual Ethernet Adapter"),
            row("vEthernet (WSL)", "Hyper-V Virtual Ethernet Adapter #2"),
        ];
        mark_filter_bindings(&mut rows);
        assert_eq!(rows[0].kind, "ethernet", "物理网卡不应被标记");
        assert_eq!(rows[1].kind, "binding", "过滤器绑定应被标记");
        assert_eq!(rows[2].kind, "ethernet");
        assert_eq!(
            rows[3].kind, "ethernet",
            "仅前缀相同、没有 -0000 后缀的真实适配器不能被误判"
        );
    }

    #[test]
    fn suffix_without_parent_is_not_a_binding() {
        // 没有“父网卡”在列表里时，即便后缀形如 -0000 也不标记（宁可多显示不误删）。
        let mut rows = vec![row("x", "Mystery Driver-0000")];
        mark_filter_bindings(&mut rows);
        assert_eq!(rows[0].kind, "ethernet");
    }

    /// 诊断用（默认不跑）：打印每个接口的 IfType / 物理介质 / 接入类型，
    /// 用来判断 `GAA_FLAG_INCLUDE_ALL_INTERFACES` 带出来的 NDIS 过滤器绑定
    /// 能否用可靠的 API 字段识别（而不是靠名字猜）。
    /// 运行：`cargo test -- --ignored --nocapture dump_adapter_diagnostics`
    #[test]
    #[ignore]
    fn dump_adapter_diagnostics() {
        use windows_sys::Win32::NetworkManagement::IpHelper::{
            GetIfEntry2Ex, MibIfEntryNormal, MIB_IF_ROW2,
        };
        let snapshot = inspect_windows().expect("enumerate");
        println!("{:<52} {:>6} {:>7} {:>7} {:>6} {:>4}", "NAME", "ifType", "medium", "access", "up", "addrs");
        for i in &snapshot.interfaces {
            let mut row = MIB_IF_ROW2::default();
            row.InterfaceIndex = i.index;
            let rc = unsafe { GetIfEntry2Ex(MibIfEntryNormal, &mut row) };
            let (medium, access, if_type, mtu) = if rc == 0 {
                (row.PhysicalMediumType, row.AccessType, row.Type, row.Mtu)
            } else {
                (-1, -1, 0, 0)
            };
            println!(
                "{:<52} {:>6} {:>7} {:>7} {:>6} {:>4}  mtu={mtu}  kind={}  {}",
                i.name,
                if_type,
                medium,
                access,
                i.is_up,
                i.addresses.len(),
                i.kind,
                i.description.clone().unwrap_or_default()
            );
        }
    }

    #[test]
    fn wifi_names_are_keyed_map() {
        let map: HashMap<String, String> = windows_wlan::connected_network_names();
        // 不要求非空（无 Wi‑Fi 硬件的机器返回空表），只要求键已归一化。
        for key in map.keys() {
            assert_eq!(key, &norm_guid(key), "SSID 映射键必须归一化");
        }
    }
}
