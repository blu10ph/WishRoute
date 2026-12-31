//! 进程级联网观测：把活动 TCP 连接与目标规则对照，判断是否真的走了指定出口。
//!
//! 判定口径（不猜、不假装）：
//! - 远端地址按最长前缀匹配：候选包括启用的目标规则与各已连接接口的
//!   **系统直连网段**（如 192.168.1.10/24 对应的 192.168.1.0/24）。
//!   直连网段是系统自动生成的，前缀往往比用户规则更具体，因此会优先命中。
//! - 实际出口优先由连接的**本地地址**对应的接口判定（这是内核实际使用的地址）；
//!   本地地址匹配不到任何接口时，Windows 上退回 `GetBestInterfaceEx` 的路由查询，
//!   仍取不到则标记为“无法确认”，不会算作“已按规则”。
//! - 只观测非回环、非未指定的 TCP 连接（ESTABLISHED / SYN_SENT）；UDP 没有可靠的
//!   远端信息，不纳入规则核对。
//! - 非 Windows 平台如实返回 `supported = false`，界面保留原来的占位说明。

use std::net::{IpAddr, SocketAddr};

use ipnet::{IpNet, Ipv4Net, Ipv6Net};

use crate::model::InterfaceInfo;
use crate::model::Target;

/// 用于匹配的一条规则（来自持久化配置 ∪ 系统路由表）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSpec {
    pub rule_id: String,
    pub target: String,
    pub interface: String,
    /// 配置中的启用意图。
    pub enabled: bool,
    /// 系统路由表中是否存在。
    pub in_system: bool,
}

/// 系统自动生成的直连网段（由接口地址/掩码得出，例如 192.168.1.0/24）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedSubnet {
    pub network: String,
    pub interface: String,
    pub ifindex: u32,
}

impl ConnectedSubnet {
    /// 拓扑节点用的稳定键。
    pub fn key(&self) -> String {
        direct_key(&self.network, &self.interface)
    }
}

/// 直连网段节点键：`网段|接口`。
pub fn direct_key(network: &str, interface: &str) -> String {
    format!("{network}|{interface}")
}

/// 把直连网段格式化成界面/命令行提示里用的列表（`网段 (接口)`，逗号分隔）。
pub fn format_directs(subnets: &[ConnectedSubnet]) -> String {
    subnets
        .iter()
        .map(|s| format!("{} ({})", s.network, s.interface))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 某程序实际命中的直连网段（用于拓扑连线）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectHit {
    pub network: String,
    pub interface: String,
}

/// 单条连接相对规则的判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnStatus {
    /// 命中规则，且实际出口就是规则指定的接口。
    RuleOk,
    /// 命中规则，但实际出口与规则指定不一致。
    RuleMiss,
    /// 命中规则，但无法确认实际出口。
    RuleUnknown,
    /// 命中接口的系统直连网段，且实际出口就是该接口（局域网直连）。
    Direct,
    /// 未命中规则或直连网段，走默认出口。
    Default,
    /// 命中直连网段但实际出口不符，或未命中任何规则、直连网段且实际出口不是默认出口。
    Other,
    /// 无法确认实际出口。
    Unknown,
}

impl ConnStatus {
    fn priority(self) -> u8 {
        match self {
            ConnStatus::RuleMiss => 0,
            ConnStatus::RuleUnknown => 1,
            ConnStatus::Other => 2,
            ConnStatus::Unknown => 3,
            ConnStatus::Default => 4,
            ConnStatus::RuleOk => 5,
            ConnStatus::Direct => 6,
        }
    }
}

/// 一条被观测连接及其规则核对结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionRow {
    pub pid: u32,
    pub protocol: &'static str,
    pub local: SocketAddr,
    pub remote: SocketAddr,
    pub rule_id: Option<String>,
    pub target: Option<String>,
    /// 命中系统直连网段时的网段（CIDR）。
    pub direct_network: Option<String>,
    pub expected_interface: Option<String>,
    pub actual_interface: Option<String>,
    /// 实际出口是否由连接的本地地址得出（false = 系统路由查询推断）。
    pub actual_from_local: bool,
    pub status: ConnStatus,
}

/// 按进程聚合的联网活动。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppActivity {
    pub process: String,
    pub pids: Vec<u32>,
    pub total: usize,
    pub rule_ok: usize,
    pub rule_miss: usize,
    pub rule_unknown: usize,
    pub direct: usize,
    pub default: usize,
    pub other: usize,
    pub unknown: usize,
    /// 命中过的规则 ID（去重，按规则输入顺序）。
    pub rules: Vec<String>,
    /// 存在偏离连接的规则 ID（去重）。
    pub miss_rules: Vec<String>,
    /// 命中的系统直连网段（去重）。
    pub directs: Vec<DirectHit>,
    /// 是否有未命中规则/直连网段、走默认路由的连接（用于连向默认路由）。
    pub uses_default: bool,
    /// 供详情展示的连接明细（偏离优先，最多 [`MAX_STORED_CONNECTIONS`] 条）。
    pub connections: Vec<ConnectionRow>,
}

/// 一次观测的聚合结果。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Observation {
    /// 当前平台是否支持进程级观测。
    pub supported: bool,
    pub apps: Vec<AppActivity>,
    pub total_connections: usize,
    pub rule_ok: usize,
    pub rule_miss: usize,
    pub direct: usize,
    pub default: usize,
    pub other: usize,
    pub unknown: usize,
    /// 枚举失败时的原因（支持观测但这次没读到）。
    pub error: Option<String>,
}

const MAX_STORED_CONNECTIONS: usize = 24;

#[derive(Debug, Clone)]
struct RawConnection {
    pid: u32,
    process: String,
    local: SocketAddr,
    remote: SocketAddr,
}

#[derive(Debug, Clone, Copy)]
struct ParsedRule<'a> {
    spec: &'a RuleSpec,
    net: IpNet,
}

fn target_net(target: &str) -> Option<IpNet> {
    match Target::parse(target).ok()? {
        Target::Ip(IpAddr::V4(ip)) => Ipv4Net::new(ip, 32).ok().map(IpNet::V4),
        Target::Ip(IpAddr::V6(ip)) => Ipv6Net::new(ip, 128).ok().map(IpNet::V6),
        Target::Cidr(net) => Some(net),
    }
}

fn net_contains(net: &IpNet, ip: IpAddr) -> bool {
    match (net, ip) {
        (IpNet::V4(net), IpAddr::V4(ip)) => net.contains(&ip),
        (IpNet::V6(net), IpAddr::V6(ip)) => net.contains(&ip),
        _ => false,
    }
}

/// 解析接口地址字符串（形如 `192.168.1.5/24` 或纯 IP）。
fn iface_ip(address: &str) -> Option<IpAddr> {
    address.split('/').next()?.trim().parse().ok()
}

/// 解析接口地址为网络（自动截断主机位）；纯 IP 按 /32 或 /128 处理。
fn iface_net(address: &str) -> Option<IpNet> {
    let raw = address.trim();
    if let Ok(net) = raw.parse::<IpNet>() {
        return Some(net.trunc());
    }
    let ip: IpAddr = raw.split('%').next()?.parse().ok()?;
    target_net(&ip.to_string())
}

fn skip_direct_net(net: &IpNet) -> bool {
    match net {
        IpNet::V4(n) => {
            let ip = n.network();
            ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_multicast()
        }
        IpNet::V6(n) => {
            let ip = n.network();
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (ip.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// 从接口地址生成系统直连网段（仅已启用/就绪中的非回环接口）。
///
/// 这些网段是操作系统自动写入的 on-link 路由，不受“默认出口”切换影响：
/// 只要网线连着、接口有地址，同网段流量就会直接走该接口。跳过回环、
/// IPv4 169.254/16 与 IPv6 fe80::/10 这类链路本地噪声。
pub fn connected_subnets(interfaces: &[InterfaceInfo]) -> Vec<ConnectedSubnet> {
    let mut out: Vec<ConnectedSubnet> = Vec::new();
    for iface in interfaces {
        if iface.kind == "loopback" || !(iface.is_up || iface.is_dormant) {
            continue;
        }
        for addr in &iface.addresses {
            let Some(net) = iface_net(addr) else {
                continue;
            };
            if skip_direct_net(&net) {
                continue;
            }
            let network = net.trunc().to_string();
            if !out
                .iter()
                .any(|s| s.network == network && s.interface == iface.name)
            {
                out.push(ConnectedSubnet {
                    network,
                    interface: iface.name.clone(),
                    ifindex: iface.index,
                });
            }
        }
    }
    out
}

/// 找出会被更具体的系统直连网段“抢先匹配”的直连网段。
///
/// 例如规则 `192.168.0.0/16 -> WLAN` 而以太网直连网段是 `192.168.1.0/24`：
/// 访问 `192.168.1.x` 时最长前缀优先，直连网段获胜，这条规则对这段地址不生效。
/// 同接口上的直连网段不算冲突（最终出口一致）。
pub fn shadowing_directs(
    rule_target: &str,
    rule_interface: &str,
    subnets: &[ConnectedSubnet],
) -> Vec<ConnectedSubnet> {
    let Some(rule_net) = target_net(rule_target) else {
        return Vec::new();
    };
    subnets
        .iter()
        .filter(|s| {
            if s.interface == rule_interface {
                return false;
            }
            let Some(direct) = s.network.parse::<IpNet>().ok().map(|n| n.trunc()) else {
                return false;
            };
            direct.prefix_len() > rule_net.prefix_len() && net_contains(&rule_net, direct.network())
        })
        .cloned()
        .collect()
}

fn actual_interface_for<F>(
    interfaces: &[InterfaceInfo],
    local: IpAddr,
    remote: IpAddr,
    route_ifindex: &F,
) -> (Option<String>, bool)
where
    F: Fn(IpAddr) -> Option<u32>,
{
    // 1) 连接的本地地址直接对应某块接口：这是内核实际选中的出口。
    if let Some(iface) = interfaces
        .iter()
        .find(|i| i.addresses.iter().filter_map(|a| iface_ip(a)).any(|ip| ip == local))
    {
        return (Some(iface.name.clone()), true);
    }
    // 2) 本地地址在接口列表里找不到（如地址刚变化）：退回系统选路查询。
    if let Some(index) = route_ifindex(remote) {
        if let Some(iface) = interfaces.iter().find(|i| i.index == index) {
            return (Some(iface.name.clone()), false);
        }
    }
    (None, false)
}

/// 纯分析入口（不触碰系统 API，便于跨平台单测）。
fn analyze<F>(
    raw: &[RawConnection],
    interfaces: &[InterfaceInfo],
    rules: &[RuleSpec],
    default_interface: Option<&str>,
    route_ifindex: F,
) -> Observation
where
    F: Fn(IpAddr) -> Option<u32>,
{
    // 参与匹配的规则：启用中的（即便系统里缺失，也要让用户看到它没生效），
    // 以及系统里实际存在但配置已停用的（路由仍在生效）。
    let parsed_rules: Vec<ParsedRule> = rules
        .iter()
        .filter(|r| r.enabled || r.in_system)
        .filter_map(|r| {
            let net = target_net(&r.target)?;
            Some(ParsedRule { spec: r, net })
        })
        .collect();

    // 系统直连网段是隐式路由：同样参与最长前缀匹配。
    let parsed_directs: Vec<(ConnectedSubnet, IpNet)> = connected_subnets(interfaces)
        .into_iter()
        .filter_map(|subnet| {
            let net = subnet.network.parse::<IpNet>().ok()?.trunc();
            Some((subnet, net))
        })
        .collect();

    enum Pick {
        Rule(usize),
        Direct(usize),
        Fallback,
    }

    let mut groups: std::collections::BTreeMap<String, Vec<ConnectionRow>> =
        std::collections::BTreeMap::new();

    for conn in raw {
        let local_ip = conn.local.ip();
        let remote_ip = conn.remote.ip();

        // 只看真正出网的连接：跳过回环 / 未指定。
        if remote_ip.is_loopback()
            || remote_ip.is_unspecified()
            || remote_ip.is_multicast()
            || local_ip.is_loopback()
            || local_ip.is_unspecified()
        {
            continue;
        }

        let (actual, from_local) =
            actual_interface_for(interfaces, local_ip, remote_ip, &route_ifindex);

        // 规则候选：最长前缀；同前缀优先系统里实际存在的，再按输入顺序。
        let mut best_rule: Option<(usize, u8, bool)> = None;
        for (i, rule) in parsed_rules.iter().enumerate() {
            if !net_contains(&rule.net, remote_ip) {
                continue;
            }
            let prefix = rule.net.prefix_len();
            let rank = (prefix, rule.spec.in_system);
            if best_rule.is_none_or(|(_, p, sys)| rank > (p, sys)) {
                best_rule = Some((i, prefix, rule.spec.in_system));
            }
        }
        let rule_prefix = best_rule.map(|(_, p, _)| p);
        let rule_candidates: Vec<usize> = match rule_prefix {
            Some(rp) => parsed_rules
                .iter()
                .enumerate()
                .filter(|(_, r)| r.net.prefix_len() == rp && net_contains(&r.net, remote_ip))
                .map(|(i, _)| i)
                .collect(),
            None => Vec::new(),
        };
        let rule_pick = best_rule
            .map(|(i, _, _)| i)
            .or_else(|| rule_candidates.first().copied())
            .unwrap_or(0);

        // 直连网段候选：最长前缀。
        let direct_prefix = parsed_directs
            .iter()
            .filter(|(_, net)| net_contains(net, remote_ip))
            .map(|(_, net)| net.prefix_len())
            .max();
        let direct_candidates: Vec<usize> = match direct_prefix {
            Some(dp) => parsed_directs
                .iter()
                .enumerate()
                .filter(|(_, (_, net))| net.prefix_len() == dp && net_contains(net, remote_ip))
                .map(|(i, _)| i)
                .collect(),
            None => Vec::new(),
        };
        let direct_pick = direct_candidates
            .iter()
            .copied()
            .find(|&i| actual.as_deref() == Some(parsed_directs[i].0.interface.as_str()))
            .unwrap_or_else(|| direct_candidates.first().copied().unwrap_or(0));

        // 规则 vs 直连：前缀更长者优先；同前缀由系统跃点数决定，
        // 这里用实际出口反推胜者（两边都对不上时按规则核对，会如实显示偏离）。
        let pick = match (rule_prefix, direct_prefix) {
            (Some(rp), Some(dp)) if rp > dp => Pick::Rule(rule_pick),
            (Some(rp), Some(dp)) if dp > rp => Pick::Direct(direct_pick),
            (Some(_), Some(_)) => {
                if let Some(a) = &actual {
                    if let Some(&i) = rule_candidates
                        .iter()
                        .find(|&&i| &parsed_rules[i].spec.interface == a)
                    {
                        Pick::Rule(i)
                    } else if let Some(&i) = direct_candidates
                        .iter()
                        .find(|&&i| &parsed_directs[i].0.interface == a)
                    {
                        Pick::Direct(i)
                    } else {
                        Pick::Rule(rule_pick)
                    }
                } else {
                    Pick::Rule(rule_pick)
                }
            }
            (Some(_), None) => Pick::Rule(rule_pick),
            (None, Some(_)) => Pick::Direct(direct_pick),
            (None, None) => Pick::Fallback,
        };

        let row = match pick {
            Pick::Rule(i) => {
                let rule = &parsed_rules[i].spec;
                let expected = rule.interface.clone();
                let status = match &actual {
                    Some(a) if a == &expected => ConnStatus::RuleOk,
                    Some(_) => ConnStatus::RuleMiss,
                    None => ConnStatus::RuleUnknown,
                };
                ConnectionRow {
                    pid: conn.pid,
                    protocol: "TCP",
                    local: conn.local,
                    remote: conn.remote,
                    rule_id: Some(rule.rule_id.clone()),
                    target: Some(rule.target.clone()),
                    direct_network: None,
                    expected_interface: Some(expected),
                    actual_interface: actual,
                    actual_from_local: from_local,
                    status,
                }
            }
            Pick::Direct(i) => {
                let (subnet, _) = &parsed_directs[i];
                let status = match &actual {
                    Some(a) if a == &subnet.interface => ConnStatus::Direct,
                    Some(_) => ConnStatus::Other,
                    None => ConnStatus::Unknown,
                };
                ConnectionRow {
                    pid: conn.pid,
                    protocol: "TCP",
                    local: conn.local,
                    remote: conn.remote,
                    rule_id: None,
                    target: None,
                    direct_network: Some(subnet.network.clone()),
                    expected_interface: Some(subnet.interface.clone()),
                    actual_interface: actual,
                    actual_from_local: from_local,
                    status,
                }
            }
            Pick::Fallback => {
                let status = match &actual {
                    Some(a) if default_interface == Some(a.as_str()) => ConnStatus::Default,
                    Some(_) => ConnStatus::Other,
                    None => ConnStatus::Unknown,
                };
                ConnectionRow {
                    pid: conn.pid,
                    protocol: "TCP",
                    local: conn.local,
                    remote: conn.remote,
                    rule_id: None,
                    target: None,
                    direct_network: None,
                    expected_interface: None,
                    actual_interface: actual,
                    actual_from_local: from_local,
                    status,
                }
            }
        };
        groups.entry(conn.process.clone()).or_default().push(row);
    }

    let mut apps: Vec<AppActivity> = groups
        .into_iter()
        .map(|(process, mut rows)| {
            let mut app = AppActivity {
                process,
                ..Default::default()
            };
            for row in &rows {
                app.total += 1;
                if let Some(pid) = (!app.pids.contains(&row.pid)).then_some(row.pid) {
                    app.pids.push(pid);
                }
                match row.status {
                    ConnStatus::RuleOk => app.rule_ok += 1,
                    ConnStatus::RuleMiss => app.rule_miss += 1,
                    ConnStatus::RuleUnknown => app.rule_unknown += 1,
                    ConnStatus::Direct => app.direct += 1,
                    ConnStatus::Default => app.default += 1,
                    ConnStatus::Other => app.other += 1,
                    ConnStatus::Unknown => app.unknown += 1,
                }
                if let Some(rid) = &row.rule_id {
                    if !app.rules.contains(rid) {
                        app.rules.push(rid.clone());
                    }
                    if matches!(row.status, ConnStatus::RuleMiss | ConnStatus::RuleUnknown)
                        && !app.miss_rules.contains(rid)
                    {
                        app.miss_rules.push(rid.clone());
                    }
                } else if let Some(network) = &row.direct_network {
                    if row.status == ConnStatus::Direct {
                        let hit = DirectHit {
                            network: network.clone(),
                            interface: row.expected_interface.clone().unwrap_or_default(),
                        };
                        if !app.directs.contains(&hit) {
                            app.directs.push(hit);
                        }
                    }
                } else {
                    app.uses_default = true;
                }
            }
            // 规则顺序与输入一致，避免 HashMap 式随机顺序导致图里连线乱跳。
            app.rules.sort_by_key(|rid| {
                rules
                    .iter()
                    .position(|r| &r.rule_id == rid)
                    .unwrap_or(usize::MAX)
            });
            app.pids.sort_unstable();
            rows.sort_by(|a, b| {
                a.status
                    .priority()
                    .cmp(&b.status.priority())
                    .then_with(|| a.remote.to_string().cmp(&b.remote.to_string()))
            });
            rows.truncate(MAX_STORED_CONNECTIONS);
            app.connections = rows;
            app
        })
        .collect();

    // 偏离规则的程序排在最上面，其次按连接数、进程名，保证问题一眼可见。
    apps.sort_by(|a, b| {
        b.rule_miss
            .cmp(&a.rule_miss)
            .then_with(|| b.rule_unknown.cmp(&a.rule_unknown))
            .then_with(|| b.total.cmp(&a.total))
            .then_with(|| a.process.cmp(&b.process))
    });

    let mut obs = Observation {
        supported: true,
        apps,
        ..Default::default()
    };
    for app in &obs.apps {
        obs.total_connections += app.total;
        obs.rule_ok += app.rule_ok;
        obs.rule_miss += app.rule_miss;
        obs.direct += app.direct;
        obs.default += app.default;
        obs.other += app.other;
        obs.unknown += app.rule_unknown + app.unknown;
    }
    obs
}

/// 观测当前活动的 TCP 连接并按规则归类。
///
/// 读取路径，不需要提权；每次调用都重新枚举，不做跨刷新缓存
/// （由 GUI 的自动刷新节流统一控制频率）。
pub fn observe(
    interfaces: &[InterfaceInfo],
    rules: &[RuleSpec],
    default_interface: Option<&str>,
) -> Observation {
    #[cfg(windows)]
    {
        match windows_impl::enumerate() {
            Ok(raw) => {
                analyze(raw.as_slice(), interfaces, rules, default_interface, |remote| {
                    windows_impl::best_interface_index(remote)
                })
            }
            Err(err) => Observation {
                supported: true,
                error: Some(err),
                ..Default::default()
            },
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (interfaces, rules, default_interface);
        Observation {
            supported: false,
            ..Default::default()
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::mem::{offset_of, size_of};
    use std::net::{Ipv4Addr, Ipv6Addr};

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetBestInterfaceEx, GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID,
        MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_TCP_STATE_ESTAB, MIB_TCP_STATE_SYN_SENT,
        TCP_TABLE_OWNER_PID_ALL,
    };
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, IN6_ADDR, IN6_ADDR_0, IN_ADDR, IN_ADDR_0, SOCKADDR, SOCKADDR_IN,
        SOCKADDR_IN6, SOCKADDR_IN6_0, SOCKADDR_INET,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    const MAX_TRIES: usize = 3;

    fn net_port(raw: u32) -> u16 {
        u16::from_be(raw as u16)
    }

    fn tcp_v4() -> Result<Vec<MIB_TCPROW_OWNER_PID>, String> {
        let mut size: u32 = 0;
        let rc = unsafe {
            GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut size,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if rc == NO_ERROR && size == 0 {
            return Ok(Vec::new());
        }
        if rc != ERROR_INSUFFICIENT_BUFFER && rc != NO_ERROR {
            return Err(format!("GetExtendedTcpTable(IPv4) 探测失败，错误码 {rc}"));
        }
        for _ in 0..MAX_TRIES {
            let mut buf = vec![0u8; size.max(4) as usize];
            let mut cap = buf.len() as u32;
            let rc = unsafe {
                GetExtendedTcpTable(
                    buf.as_mut_ptr() as *mut c_void,
                    &mut cap,
                    0,
                    AF_INET as u32,
                    TCP_TABLE_OWNER_PID_ALL,
                    0,
                )
            };
            if rc == NO_ERROR {
                let count = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const u32) } as usize;
                let off = offset_of!(MIB_TCPTABLE_OWNER_PID, table);
                let stride = size_of::<MIB_TCPROW_OWNER_PID>();
                let max_count = buf.len().saturating_sub(off) / stride;
                let mut rows = Vec::with_capacity(count.min(max_count));
                for i in 0..count.min(max_count) {
                    let row = unsafe {
                        std::ptr::read_unaligned(
                            buf.as_ptr().add(off + i * stride) as *const MIB_TCPROW_OWNER_PID,
                        )
                    };
                    rows.push(row);
                }
                return Ok(rows);
            }
            if rc == ERROR_INSUFFICIENT_BUFFER {
                size = cap.max(size.saturating_mul(2)).max(1);
                continue;
            }
            return Err(format!("GetExtendedTcpTable(IPv4) 失败，错误码 {rc}"));
        }
        Err("GetExtendedTcpTable(IPv4) 缓冲区持续不足".into())
    }

    fn tcp_v6() -> Result<Vec<MIB_TCP6ROW_OWNER_PID>, String> {
        let mut size: u32 = 0;
        let rc = unsafe {
            GetExtendedTcpTable(
                std::ptr::null_mut(),
                &mut size,
                0,
                AF_INET6 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if rc == NO_ERROR && size == 0 {
            return Ok(Vec::new());
        }
        if rc != ERROR_INSUFFICIENT_BUFFER && rc != NO_ERROR {
            return Err(format!("GetExtendedTcpTable(IPv6) 探测失败，错误码 {rc}"));
        }
        for _ in 0..MAX_TRIES {
            let mut buf = vec![0u8; size.max(4) as usize];
            let mut cap = buf.len() as u32;
            let rc = unsafe {
                GetExtendedTcpTable(
                    buf.as_mut_ptr() as *mut c_void,
                    &mut cap,
                    0,
                    AF_INET6 as u32,
                    TCP_TABLE_OWNER_PID_ALL,
                    0,
                )
            };
            if rc == NO_ERROR {
                let count = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const u32) } as usize;
                let off = offset_of!(MIB_TCP6TABLE_OWNER_PID, table);
                let stride = size_of::<MIB_TCP6ROW_OWNER_PID>();
                let max_count = buf.len().saturating_sub(off) / stride;
                let mut rows = Vec::with_capacity(count.min(max_count));
                for i in 0..count.min(max_count) {
                    let row = unsafe {
                        std::ptr::read_unaligned(
                            buf.as_ptr().add(off + i * stride) as *const MIB_TCP6ROW_OWNER_PID,
                        )
                    };
                    rows.push(row);
                }
                return Ok(rows);
            }
            if rc == ERROR_INSUFFICIENT_BUFFER {
                size = cap.max(size.saturating_mul(2)).max(1);
                continue;
            }
            return Err(format!("GetExtendedTcpTable(IPv6) 失败，错误码 {rc}"));
        }
        Err("GetExtendedTcpTable(IPv6) 缓冲区持续不足".into())
    }

    fn active_state(state: u32) -> bool {
        state as i32 == MIB_TCP_STATE_ESTAB || state as i32 == MIB_TCP_STATE_SYN_SENT
    }

    fn query_process_name(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
        unsafe { CloseHandle(handle) };
        if ok == 0 || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let base = full.rsplit(['\\', '/']).next().unwrap_or(&full).trim();
        (!base.is_empty()).then(|| base.to_string())
    }

    fn process_name(pid: u32, cache: &mut HashMap<u32, String>) -> String {
        if let Some(name) = cache.get(&pid) {
            return name.clone();
        }
        let name = query_process_name(pid).unwrap_or_else(|| format!("PID {pid}"));
        cache.insert(pid, name.clone());
        name
    }

    fn push_if_interesting(
        out: &mut Vec<(u32, SocketAddr, SocketAddr)>,
        pid: u32,
        local: SocketAddr,
        remote: SocketAddr,
    ) {
        let local_ip = local.ip();
        let remote_ip = remote.ip();
        if pid == 0
            || remote.port() == 0
            || remote_ip.is_loopback()
            || remote_ip.is_unspecified()
            || remote_ip.is_multicast()
            || local_ip.is_loopback()
            || local_ip.is_unspecified()
        {
            return;
        }
        out.push((pid, local, remote));
    }

    pub(super) fn enumerate() -> Result<Vec<RawConnection>, String> {
        let mut found: Vec<(u32, SocketAddr, SocketAddr)> = Vec::new();

        let v4 = tcp_v4();
        let v6 = tcp_v6();
        match (&v4, &v6) {
            (Err(e4), Err(e6)) => return Err(format!("{e4}；{e6}")),
            _ => {}
        }
        if let Ok(rows) = v4 {
            for row in rows {
                if !active_state(row.dwState) {
                    continue;
                }
                let local_ip = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                let remote_ip = Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes());
                let local = SocketAddr::from((local_ip, net_port(row.dwLocalPort)));
                let remote = SocketAddr::from((remote_ip, net_port(row.dwRemotePort)));
                push_if_interesting(&mut found, row.dwOwningPid, local, remote);
            }
        }
        if let Ok(rows) = v6 {
            for row in rows {
                if !active_state(row.dwState) {
                    continue;
                }
                let local_ip = Ipv6Addr::from(row.ucLocalAddr);
                let remote_ip = Ipv6Addr::from(row.ucRemoteAddr);
                let local = SocketAddr::from((local_ip, net_port(row.dwLocalPort)));
                let remote = SocketAddr::from((remote_ip, net_port(row.dwRemotePort)));
                push_if_interesting(&mut found, row.dwOwningPid, local, remote);
            }
        }

        let mut named: HashMap<u32, String> = HashMap::new();
        let raw = found
            .into_iter()
            .map(|(pid, local, remote)| RawConnection {
                pid,
                process: process_name(pid, &mut named),
                local,
                remote,
            })
            .collect();
        Ok(raw)
    }

    /// 系统选路查询：远端地址按当前路由表（含目标路由）会从哪个 ifIndex 出。
    pub(super) fn best_interface_index(remote: IpAddr) -> Option<u32> {
        let mut sa = SOCKADDR_INET::default();
        match remote {
            IpAddr::V4(ip) => {
                sa.Ipv4 = SOCKADDR_IN {
                    sin_family: AF_INET,
                    sin_port: 0,
                    sin_addr: IN_ADDR {
                        S_un: IN_ADDR_0 {
                            S_addr: u32::from_ne_bytes(ip.octets()),
                        },
                    },
                    sin_zero: [0; 8],
                };
            }
            IpAddr::V6(ip) => {
                sa.Ipv6 = SOCKADDR_IN6 {
                    sin6_family: AF_INET6,
                    sin6_port: 0,
                    sin6_flowinfo: 0,
                    sin6_addr: IN6_ADDR {
                        u: IN6_ADDR_0 { Byte: ip.octets() },
                    },
                    Anonymous: SOCKADDR_IN6_0 { sin6_scope_id: 0 },
                };
            }
        }
        let mut index: u32 = 0;
        let rc = unsafe {
            GetBestInterfaceEx(&sa as *const SOCKADDR_INET as *const SOCKADDR, &mut index)
        };
        (rc == 0 && index != 0).then_some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::InterfaceId;
    use std::net::Ipv6Addr;

    fn iface(name: &str, index: u32, addrs: &[&str]) -> InterfaceInfo {
        InterfaceInfo {
            id: InterfaceId::new(name),
            name: name.into(),
            kind: "ethernet".into(),
            addresses: addrs.iter().map(|s| s.to_string()).collect(),
            is_default: false,
            is_up: true,
            is_dormant: false,
            network_name: None,
            description: None,
            link_speed_mbps: None,
            index,
            gateway: None,
        }
    }

    fn rule(id: &str, target: &str, iface: &str, enabled: bool, in_system: bool) -> RuleSpec {
        RuleSpec {
            rule_id: id.into(),
            target: target.into(),
            interface: iface.into(),
            enabled,
            in_system,
        }
    }

    fn raw(pid: u32, process: &str, local: &str, remote: &str) -> RawConnection {
        RawConnection {
            pid,
            process: process.into(),
            local: local.parse().unwrap(),
            remote: remote.parse().unwrap(),
        }
    }

    fn sample() -> (Vec<InterfaceInfo>, Vec<RuleSpec>) {
        let interfaces = vec![
            iface("以太网", 1, &["192.168.1.10/24"]),
            iface("WLAN", 2, &["10.0.0.5/24"]),
            iface("vpn0", 3, &["172.16.0.2/24"]),
        ];
        let rules = vec![
            rule("w-1.1.1.0-24", "1.1.1.0/24", "WLAN", true, true),
            rule("w-8.8.8.8-32", "8.8.8.8", "vpn0", true, false),
            rule("w-9.9.9.0-24", "9.9.9.0/24", "vpn0", false, false),
        ];
        (interfaces, rules)
    }

    fn find<'a>(obs: &'a Observation, process: &str) -> &'a AppActivity {
        obs.apps
            .iter()
            .find(|a| a.process == process)
            .unwrap_or_else(|| panic!("missing app {process}"))
    }

    #[test]
    fn classifies_rule_ok_miss_default_and_other() {
        let (interfaces, rules) = sample();
        let conns = vec![
            raw(100, "curl.exe", "10.0.0.5:50000", "1.1.1.1:443"),
            raw(100, "curl.exe", "192.168.1.10:50001", "8.8.8.8:443"),
            raw(200, "chrome.exe", "192.168.1.10:50002", "93.184.216.34:443"),
            raw(200, "chrome.exe", "10.0.0.5:50003", "2.2.2.2:443"),
        ];
        let obs = analyze(&conns, &interfaces, &rules, Some("以太网"), |_| None);
        assert!(obs.supported);
        assert_eq!(obs.total_connections, 4);
        assert_eq!(obs.rule_ok, 1);
        assert_eq!(obs.rule_miss, 1);
        assert_eq!(obs.default, 1);
        assert_eq!(obs.other, 1);

        // 有偏离的程序排在最前，便于一眼看到问题。
        assert_eq!(obs.apps[0].process, "curl.exe");
        let curl = find(&obs, "curl.exe");
        assert_eq!(curl.total, 2);
        assert_eq!(curl.rule_ok, 1);
        assert_eq!(curl.rule_miss, 1);
        assert_eq!(curl.rules, vec!["w-1.1.1.0-24", "w-8.8.8.8-32"]);
        assert_eq!(curl.miss_rules, vec!["w-8.8.8.8-32"]);
        // 偏离的连接排在明细最前。
        assert_eq!(curl.connections[0].status, ConnStatus::RuleMiss);
        assert_eq!(curl.connections[0].expected_interface.as_deref(), Some("vpn0"));
        assert_eq!(curl.connections[0].actual_interface.as_deref(), Some("以太网"));

        let chrome = find(&obs, "chrome.exe");
        assert_eq!(chrome.default, 1);
        assert_eq!(chrome.other, 1);
        assert!(chrome.uses_default);
        assert!(chrome.rules.is_empty());
    }

    #[test]
    fn longest_prefix_wins_and_disabled_missing_rule_is_ignored() {
        let interfaces = vec![
            iface("以太网", 1, &["192.168.1.10/24"]),
            iface("WLAN", 2, &["10.0.0.5/24"]),
            iface("vpn0", 3, &["172.16.0.2/24"]),
        ];
        let rules = vec![
            rule("w-1.1.1.0-24", "1.1.1.0/24", "WLAN", true, true),
            rule("w-1.1.1.2-32", "1.1.1.2", "vpn0", true, true),
            rule("w-9.9.9.0-24", "9.9.9.0/24", "vpn0", false, false),
        ];
        let conns = vec![
            raw(1, "a.exe", "192.168.1.10:40000", "1.1.1.2:443"),
            raw(1, "a.exe", "10.0.0.5:40001", "1.1.1.3:443"),
            raw(1, "a.exe", "192.168.1.10:40002", "9.9.9.9:443"),
        ];
        let obs = analyze(&conns, &interfaces, &rules, Some("以太网"), |_| None);
        let a = find(&obs, "a.exe");
        assert_eq!(a.total, 3);
        // 1.1.1.2 命中 /32（vpn0）却从以太网出 -> 偏离；1.1.1.3 命中 /24（WLAN）实际 WLAN -> 一致；
        // 9.9.9.9 的规则已停用且系统没有 -> 视为默认路径。
        assert_eq!(a.rule_miss, 1);
        assert_eq!(a.rule_ok, 1);
        assert_eq!(a.default, 1);
        assert_eq!(a.miss_rules, vec!["w-1.1.1.2-32"]);
    }

    #[test]
    fn loopback_and_disabled_only_rules_are_skipped() {
        let (interfaces, _) = sample();
        let conns = vec![
            raw(1, "a.exe", "127.0.0.1:50000", "127.0.0.1:8080"),
            raw(1, "a.exe", "10.0.0.5:50001", "0.0.0.0:0"),
            raw(1, "a.exe", "10.0.0.5:50002", "224.0.0.1:5353"),
        ];
        let obs = analyze(&conns, &interfaces, &[], None, |_| None);
        assert_eq!(obs.total_connections, 0);
        assert!(obs.apps.is_empty());
    }

    #[test]
    fn unknown_actual_is_not_counted_as_rule_ok() {
        let interfaces = vec![iface("WLAN", 2, &["10.0.0.5/24"])];
        let rules = vec![rule("w-1.1.1.0-24", "1.1.1.0/24", "WLAN", true, true)];
        // 本地地址不在任何接口上，且没有路由查询结果 -> 无法确认。
        let conns = vec![raw(7, "x.exe", "10.9.9.9:50000", "1.1.1.1:443")];
        let obs = analyze(&conns, &interfaces, &rules, None, |_| None);
        let x = find(&obs, "x.exe");
        assert_eq!(x.rule_unknown, 1);
        assert_eq!(x.rule_ok, 0);
        assert_eq!(x.connections[0].status, ConnStatus::RuleUnknown);

        // 提供路由查询 ifIndex 后可确认（但标记为 not from local）。
        let obs = analyze(&conns, &interfaces, &rules, None, |_| Some(2));
        let x = find(&obs, "x.exe");
        assert_eq!(x.rule_ok, 1);
        assert_eq!(x.connections[0].actual_interface.as_deref(), Some("WLAN"));
        assert!(!x.connections[0].actual_from_local);
    }

    #[test]
    fn ipv6_rule_matches_and_classifies() {
        let interfaces = vec![
            iface("以太网", 1, &["fe80::1/64", "2001:db8:1::10/64"]),
            iface("vpn0", 3, &["2001:db8:a::2/64"]),
        ];
        let rules = vec![rule("w-2001-db8-9--48", "2001:db8:9::/48", "vpn0", true, true)];
        let conns = vec![raw(
            9,
            "v6.exe",
            "[2001:db8:1::10]:50000",
            "[2001:db8:9::5]:443",
        )];
        let obs = analyze(&conns, &interfaces, &rules, Some("以太网"), |_| None);
        let v6 = find(&obs, "v6.exe");
        assert_eq!(v6.rule_miss, 1);
        assert_eq!(v6.connections[0].actual_interface.as_deref(), Some("以太网"));
        assert_eq!(v6.connections[0].remote.ip(), IpAddr::V6("2001:db8:9::5".parse::<Ipv6Addr>().unwrap()));
    }

    #[test]
    fn connected_subnets_skip_noise_and_deduplicate() {
        let mut loopback = iface("lo", 9, &["127.0.0.1/8"]);
        loopback.kind = "loopback".into();
        let mut down = iface("down0", 8, &["192.168.9.1/24"]);
        down.is_up = false;
        let interfaces = vec![
            iface("以太网", 1, &["192.168.1.10/24", "192.168.1.11/24", "169.254.3.4/16"]),
            iface("WLAN", 2, &["10.0.0.5/24", "fe80::5/64", "2001:db8:1::5/64"]),
            loopback,
            down,
        ];
        let subnets = connected_subnets(&interfaces);
        let nets: Vec<(String, String)> = subnets
            .iter()
            .map(|s| (s.network.clone(), s.interface.clone()))
            .collect();
        assert_eq!(
            nets,
            vec![
                ("192.168.1.0/24".into(), "以太网".into()),
                ("10.0.0.0/24".into(), "WLAN".into()),
                ("2001:db8:1::/64".into(), "WLAN".into()),
            ]
        );
        assert!(subnets.iter().all(|s| s.ifindex != 8 && s.ifindex != 9));
    }

    #[test]
    fn system_connected_subnet_wins_over_shorter_rule_and_is_reported() {
        let interfaces = vec![
            iface("以太网", 1, &["192.168.1.10/24"]),
            iface("WLAN", 2, &["10.0.0.5/24"]),
        ];
        let rules = vec![rule("w-192-168-0-16", "192.168.0.0/16", "WLAN", true, true)];
        let conns = vec![raw(
            300,
            "lan.exe",
            "192.168.1.10:50000",
            "192.168.1.20:445",
        )];
        let obs = analyze(&conns, &interfaces, &rules, Some("WLAN"), |_| None);
        assert_eq!(obs.direct, 1);
        assert_eq!(obs.rule_ok, 0);
        assert_eq!(obs.rule_miss, 0);
        let app = find(&obs, "lan.exe");
        assert_eq!(app.direct, 1);
        assert!(!app.uses_default);
        assert!(app.rules.is_empty());
        assert_eq!(
            app.directs,
            vec![DirectHit {
                network: "192.168.1.0/24".into(),
                interface: "以太网".into(),
            }]
        );
        assert_eq!(app.connections[0].status, ConnStatus::Direct);
        assert_eq!(
            app.connections[0].direct_network.as_deref(),
            Some("192.168.1.0/24")
        );
        assert_eq!(
            app.connections[0].actual_interface.as_deref(),
            Some("以太网")
        );
    }

    #[test]
    fn more_specific_rule_beats_connected_subnet() {
        let interfaces = vec![
            iface("以太网", 1, &["192.168.1.10/24"]),
            iface("WLAN", 2, &["10.0.0.5/24"]),
        ];
        let rules = vec![rule("w-192-168-1-50", "192.168.1.50", "WLAN", true, true)];
        let conns = vec![raw(
            301,
            "host.exe",
            "192.168.1.10:50001",
            "192.168.1.50:443",
        )];
        let obs = analyze(&conns, &interfaces, &rules, Some("WLAN"), |_| None);
        let app = find(&obs, "host.exe");
        assert_eq!(app.rule_miss, 1);
        assert_eq!(app.direct, 0);
        assert_eq!(app.connections[0].status, ConnStatus::RuleMiss);
        assert_eq!(
            app.connections[0].expected_interface.as_deref(),
            Some("WLAN")
        );
    }

    #[test]
    fn shadowing_directs_are_more_specific_and_on_other_interfaces() {
        let interfaces = vec![
            iface("以太网", 1, &["192.168.1.10/24", "2001:db8:1::10/64"]),
            iface("WLAN", 2, &["10.0.0.5/24"]),
        ];
        let subnets = connected_subnets(&interfaces);
        let shadowed = shadowing_directs("192.168.0.0/16", "WLAN", &subnets);
        assert_eq!(shadowed.len(), 1);
        assert_eq!(shadowed[0].network, "192.168.1.0/24");
        assert_eq!(shadowed[0].interface, "以太网");

        // 同接口直连不冲突（最终出口一致）；同前缀不比规则更具体。
        assert!(shadowing_directs("10.0.0.0/8", "WLAN", &subnets).is_empty());
        assert!(shadowing_directs("192.168.1.0/24", "WLAN", &subnets).is_empty());

        let v6 = shadowing_directs("2001:db8::/32", "WLAN", &subnets);
        assert_eq!(v6.len(), 1);
        assert_eq!(v6[0].network, "2001:db8:1::/64");
        assert_eq!(format_directs(&v6), "2001:db8:1::/64 (以太网)");
    }

    /// 真实调用 IP Helper 枚举 TCP 表：结构偏移 / 缓冲重试 / 进程名查询整条链路不报错。
    #[cfg(windows)]
    #[test]
    fn windows_observe_does_not_error_on_live_system() {
        let snap = crate::backend::self_inspect::inspect_windows().expect("inspect");
        let interfaces: Vec<InterfaceInfo> = snap
            .interfaces
            .iter()
            .filter(|i| !i.is_filter_binding())
            .cloned()
            .collect();
        let obs = observe(
            &interfaces,
            &[],
            snap.default_interface.as_ref().map(|id| id.as_str()),
        );
        assert!(obs.supported);
        assert!(obs.error.is_none(), "observe error: {:?}", obs.error);
        // 只要有连接，聚合计数必须自洽。
        assert_eq!(
            obs.total_connections,
            obs.rule_ok
                + obs.rule_miss
                + obs.direct
                + obs.default
                + obs.other
                + obs.unknown
        );
        for app in &obs.apps {
            assert!(!app.process.is_empty());
            assert_eq!(
                app.total,
                app.rule_ok
                    + app.rule_miss
                    + app.rule_unknown
                    + app.direct
                    + app.default
                    + app.other
                    + app.unknown
            );
        }
    }
}
