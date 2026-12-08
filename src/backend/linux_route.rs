//! Linux IPv4 路由读写：rtnetlink（`NETLINK_ROUTE` 原始套接字）。
//!
//! 语义约定（与 `windows_route.rs` 对齐，设计文档 §3.2/3.3、§8）：
//! - 我们创建的路由以自定义 protocol 标记（[`MANAGED_PROTOCOL`]，内核
//!   不解释 >127 的值，等价 Windows 的 `RouteProtocolNetMgmt`），
//!   `inspect` 只读回该标记，避免混入系统直连/DHCP/广播路由。
//! - 规则 ID 是确定性的 `w-<dest>-<prefix>`，不依赖进程内映射。
//! - metric 缺省 256（保守值，默认不抢出口）。
//! - 每次写操作后立即 dump 读回验证，未收敛即报 NonConvergent。
//! - 本阶段只管理 IPv4；IPv6 目标以类型化错误拒绝。
//!
//! 纯函数（属性遍历、消息构造/解析、默认路由选择、ID 编解码）都有
//! 字节级 fixture 单元测试，可在任意平台无权限运行。

use std::net::Ipv4Addr;

use ipnet::IpNet;

use crate::error::BackendError;
use crate::model::{RuleId, TargetRule};

// ---------------------------------------------------------------------------
// 语义常量
// ---------------------------------------------------------------------------

/// 我们创建/管理的路由协议标记（>=128 内核不解释）。
pub const MANAGED_PROTOCOL: u8 = 130;

/// metric 缺省值：高于常见接口 metric，默认不抢出口。
pub const DEFAULT_ROUTE_METRIC: u32 = 256;

const AF_NETLINK: u16 = 16;
const AF_INET: u8 = 2;
const NETLINK_ROUTE: libc::c_int = 0;
const SOCK_RAW: libc::c_int = 3;
const SOCK_CLOEXEC: libc::c_int = 0o2000000;
/// SOL_NETLINK / NETLINK_EXT_ACK：让内核在错误应答里携带可读原因。
const SOL_NETLINK: libc::c_int = 270;
const NETLINK_EXT_ACK: libc::c_int = 11;
/// NLMSGERR_ATTR_MSG：扩展错误消息属性类型。
const NLMSGERR_ATTR_MSG: u16 = 1;

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 1;
const NLM_F_DUMP: u16 = 0x300;
const NLM_F_ACK: u16 = 4;
const NLM_F_EXCL: u16 = 0x200;
const NLM_F_CREATE: u16 = 0x400;

const RTM_NEWLINK: u16 = 16;
const RTM_GETLINK: u16 = 18;
const RTM_NEWADDR: u16 = 20;
const RTM_GETADDR: u16 = 22;
const RTM_NEWROUTE: u16 = 24;
const RTM_DELROUTE: u16 = 25;
const RTM_GETROUTE: u16 = 26;

const RTA_DST: u16 = 1;
const RTA_OIF: u16 = 4;
const RTA_GATEWAY: u16 = 5;
const RTA_PRIORITY: u16 = 6;

const RT_SCOPE_UNIVERSE: u8 = 0;
const RTN_UNICAST: u8 = 1;
const RT_TABLE_MAIN: u8 = 254;

/// IFF_UP（接口管理性 Up）。
const IFF_UP: u32 = 0x1;
/// IFF_RUNNING（链路就绪；loopback 也置位）。
const IFF_RUNNING: u32 = 0x40;
/// IFF_LOOPBACK。
const IFF_LOOPBACK: u32 = 0x8;

// ---------------------------------------------------------------------------
// 纯逻辑：规则 ID、属性遍历、默认路由选择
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
    let ip: std::net::IpAddr = addr.parse().ok()?;
    match (ip, prefix) {
        (std::net::IpAddr::V4(ip), prefix) => IpNet::new(ip.into(), prefix).ok(),
        (std::net::IpAddr::V6(ip), prefix) => IpNet::new(ip.into(), prefix).ok(),
    }
}

/// 属性遍历器：按 `NLA_ALIGN(4)` 步进 `(rta_type, payload)`。
/// 长度非法（不足 rta_len 或越界）即返回 None，调用方按解析失败处理。
pub fn walk_rta_attrs(mut buf: &[u8]) -> Option<Vec<(u16, &[u8])>> {
    let mut out = Vec::new();
    while !buf.is_empty() {
        if buf.len() < 4 {
            return None;
        }
        let len = u16::from_ne_bytes([buf[0], buf[1]]) as usize;
        let kind = u16::from_ne_bytes([buf[2], buf[3]]);
        if len < 4 || len > buf.len() {
            return None;
        }
        out.push((kind, &buf[4..len]));
        let aligned = (len + 3) & !3;
        if aligned >= buf.len() {
            return Some(out);
        }
        buf = &buf[aligned..];
    }
    Some(out)
}

/// 单条 IPv4 路由的解析视图（dump 与读回共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteRow {
    pub dst_len: u8,
    /// None = 默认路由（0.0.0.0/0）。
    pub dst: Option<Ipv4Addr>,
    pub oif: u32,
    pub gateway: Option<Ipv4Addr>,
    /// 内核 metric（RTA_PRIORITY）。
    pub metric: Option<u32>,
    pub protocol: u8,
    pub scope: u8,
}

impl RouteRow {
    pub fn is_default(&self) -> bool {
        self.dst_len == 0 && self.dst.is_none()
    }

    /// 我们管理的路由（inspect 读回与补偿过滤）。
    pub fn is_managed(&self) -> bool {
        self.protocol == MANAGED_PROTOCOL
    }
}

/// 在候选路由里选最优 IPv4 默认路由（metric 最小）。
pub fn best_default_row(rows: &[RouteRow]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| r.is_default() && r.scope == RT_SCOPE_UNIVERSE)
        .min_by_key(|(_, r)| r.metric.unwrap_or(0))
        .map(|(i, _)| i)
}

/// 从 dump 结果生成 inspect 规则条目（接口名由适配层回填）。
pub fn rule_from_row(row: &RouteRow, interface_name: &str) -> Option<TargetRule> {
    let dst = row.dst?;
    let net = IpNet::new(std::net::IpAddr::V4(dst), row.dst_len).ok()?;
    Some(TargetRule {
        rule_id: make_rule_id(&net),
        target: crate::model::Target::Cidr(net),
        interface: crate::model::InterfaceId::new(interface_name),
        metric: Some(row.metric.unwrap_or(0)),
        enabled: true,
    })
}

// ---------------------------------------------------------------------------
// 消息构造（写侧）与解析（读侧）
// ---------------------------------------------------------------------------
//
// rtnetlink 结构布局（本文件只手工定义用到的）：
// - nlmsghdr：len(4) type(2) flags(2) seq(4) pid(4)
// - rtmsg：family(1) dst_len(1) src_len(1) tos(1) table(1) protocol(1)
//           scope(1) type(1) flags(4)
// - ifinfomsg：family(1) pad(1) type(2) index(4) flags(4) change(4)
// - ifaddrmsg：family(1) prefixlen(1) flags(1) scope(1) index(4)

#[repr(C)]
struct SockaddrNl {
    nl_family: u16,
    nl_pad: u16,
    nl_pid: u32,
    nl_groups: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct RtMsg {
    family: u8,
    dst_len: u8,
    src_len: u8,
    tos: u8,
    table: u8,
    protocol: u8,
    scope: u8,
    r#type: u8,
    flags: u32,
}

fn msg_to_bytes(msg: &RtMsg) -> Vec<u8> {
    let mut v = Vec::with_capacity(12);
    v.extend_from_slice(&[msg.family, msg.dst_len, msg.src_len, msg.tos]);
    v.extend_from_slice(&[msg.table, msg.protocol, msg.scope, msg.r#type]);
    v.extend_from_slice(&msg.flags.to_ne_bytes());
    v
}

fn nlmsg_header(len: u32, kind: u16, flags: u16, seq: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(16);
    h.extend_from_slice(&len.to_ne_bytes());
    h.extend_from_slice(&kind.to_ne_bytes());
    h.extend_from_slice(&flags.to_ne_bytes());
    h.extend_from_slice(&seq.to_ne_bytes());
    h.extend_from_slice(&0u32.to_ne_bytes()); // pid = 0
    h
}

fn build_nlmsg(kind: u16, flags: u16, seq: u32, payload: &[u8], attrs: &[u8]) -> Vec<u8> {
    let total = (16 + payload.len() + attrs.len()) as u32;
    let mut buf = nlmsg_header(total, kind, flags, seq);
    buf.extend_from_slice(payload);
    buf.extend_from_slice(attrs);
    buf
}

fn push_attr_u32(buf: &mut Vec<u8>, kind: u16, value: u32) {
    buf.extend_from_slice(&(8u16).to_ne_bytes());
    buf.extend_from_slice(&kind.to_ne_bytes());
    buf.extend_from_slice(&value.to_ne_bytes());
}

/// 地址属性必须按网络字节序（大端）写入 —— rtnetlink 的 RTA_DST /
/// RTA_GATEWAY 载荷是 `struct in_addr`（字节即地址字节），
/// 与 RTA_OIF / RTA_PRIORITY 的本机序 u32 不同。
fn push_attr_ipv4(buf: &mut Vec<u8>, kind: u16, ip: Ipv4Addr) {
    buf.extend_from_slice(&(8u16).to_ne_bytes());
    buf.extend_from_slice(&kind.to_ne_bytes());
    buf.extend_from_slice(&ip.octets());
}

fn route_key_of(net: &IpNet) -> Result<(Ipv4Addr, u8), BackendError> {
    match net {
        IpNet::V4(v4) => Ok((v4.network(), v4.prefix_len())),
        IpNet::V6(_) => Err(BackendError::UnsupportedOperation(
            "IPv6 route management lands with a later phase; this build manages IPv4 only".into(),
        )),
    }
}

/// `RTM_NEWROUTE`（添加，CREATE|EXCL|ACK）请求字节，IPv4。
pub fn build_route_add_bytes(
    net: &IpNet,
    oif: u32,
    gateway: Option<Ipv4Addr>,
    metric: u32,
    seq: u32,
) -> Result<Vec<u8>, BackendError> {
    build_route_add_with_protocol_bytes(net, oif, gateway, metric, MANAGED_PROTOCOL, seq)
}

/// 同 [`build_route_add_bytes`]，但允许显式指定 protocol（补偿按原属性重建用）。
pub fn build_route_add_with_protocol_bytes(
    net: &IpNet,
    oif: u32,
    gateway: Option<Ipv4Addr>,
    metric: u32,
    protocol: u8,
    seq: u32,
) -> Result<Vec<u8>, BackendError> {
    let (dst, dst_len) = route_key_of(net)?;
    let msg = RtMsg {
        family: AF_INET,
        dst_len,
        table: RT_TABLE_MAIN,
        protocol,
        scope: RT_SCOPE_UNIVERSE,
        r#type: RTN_UNICAST,
        ..RtMsg::default()
    };
    let mut attrs = Vec::new();
    push_attr_ipv4(&mut attrs, RTA_DST, dst);
    push_attr_u32(&mut attrs, RTA_OIF, oif);
    if let Some(gw) = gateway {
        push_attr_ipv4(&mut attrs, RTA_GATEWAY, gw);
    }
    push_attr_u32(&mut attrs, RTA_PRIORITY, metric);
    Ok(build_nlmsg(
        RTM_NEWROUTE,
        NLM_F_REQUEST | NLM_F_CREATE | NLM_F_EXCL | NLM_F_ACK,
        seq,
        &msg_to_bytes(&msg),
        &attrs,
    ))
}

/// `RTM_DELROUTE`（删除，ACK）请求字节，IPv4。按完整身份精确匹配。
pub fn build_route_del_bytes(
    net: &IpNet,
    oif: u32,
    gateway: Option<Ipv4Addr>,
    metric: Option<u32>,
    seq: u32,
) -> Result<Vec<u8>, BackendError> {
    let (dst, dst_len) = route_key_of(net)?;
    let msg = RtMsg {
        family: AF_INET,
        dst_len,
        table: RT_TABLE_MAIN,
        scope: RT_SCOPE_UNIVERSE,
        r#type: RTN_UNICAST,
        ..RtMsg::default()
    };
    let mut attrs = Vec::new();
    push_attr_ipv4(&mut attrs, RTA_DST, dst);
    push_attr_u32(&mut attrs, RTA_OIF, oif);
    if let Some(gw) = gateway {
        push_attr_ipv4(&mut attrs, RTA_GATEWAY, gw);
    }
    if let Some(m) = metric {
        push_attr_u32(&mut attrs, RTA_PRIORITY, m);
    }
    Ok(build_nlmsg(
        RTM_DELROUTE,
        NLM_F_REQUEST | NLM_F_ACK,
        seq,
        &msg_to_bytes(&msg),
        &attrs,
    ))
}

/// dump 请求字节（RTM_GETLINK / RTM_GETADDR / RTM_GETROUTE）。
pub fn build_dump_bytes(kind: u16, seq: u32) -> Vec<u8> {
    let payload = [0u8]; // rtgenmsg { family = AF_UNSPEC }
    build_nlmsg(kind, NLM_F_REQUEST | NLM_F_DUMP, seq, &payload, &[])
}

/// 解析响应流为 owned 消息负载（拷贝出 `nlmsghdr` 之后的段）。
/// `NLMSG_ERROR` 的 error<0 映射为类型化 [`BackendError`]；error==0（ACK）
/// 与 `NLMSG_DONE` 终止流并返回 done = true。返回值第二项表示流是否结束。
pub fn parse_nlmsg_stream_owned(
    buf: &[u8],
    want_kind: u16,
) -> Result<(Vec<Vec<u8>>, bool), BackendError> {
    let mut out = Vec::new();
    let mut done = false;
    let mut cur = buf;
    while cur.len() >= 16 {
        let len = u32::from_ne_bytes([cur[0], cur[1], cur[2], cur[3]]) as usize;
        let kind = u16::from_ne_bytes([cur[4], cur[5]]);
        if len < 16 || len > cur.len() {
            return Err(BackendError::ExecutionFailed(format!(
                "netlink: malformed message length {len}"
            )));
        }
        let body = &cur[..len];
        match kind {
            NLMSG_ERROR => {
                if body.len() < 20 {
                    return Err(BackendError::ExecutionFailed(
                        "netlink: short NLMSG_ERROR".into(),
                    ));
                }
                let errno = i32::from_ne_bytes([body[16], body[17], body[18], body[19]]);
                if errno == 0 {
                    done = true;
                } else {
                    // EXT_ACK：解析错误应答附带的内核原因文本。
                    let mut ext = String::new();
                    if body.len() > 20 {
                        if let Some(attrs) = walk_rta_attrs(&body[20..]) {
                            for (t, p) in attrs {
                                if t == NLMSGERR_ATTR_MSG && !p.is_empty() {
                                    let end = p
                                        .iter()
                                        .rposition(|&b| b != 0)
                                        .map_or(p.len(), |i| i + 1);
                                    ext = String::from_utf8_lossy(&p[..end]).into_owned();
                                }
                            }
                        }
                    }
                    let err = map_errno(errno);
                    if ext.is_empty() {
                        return Err(err);
                    }
                    return Err(with_ext_ack(err, &ext));
                }
            }
            NLMSG_DONE => {
                done = true;
            }
            k if k == want_kind => out.push(body[16..len].to_vec()),
            _ => {}
        }
        let aligned = (len + 3) & !3;
        if aligned >= cur.len() {
            break;
        }
        cur = &cur[aligned..];
    }
    Ok((out, done))
}

/// errno -> 类型化错误：EPERM/EACCES 触发提权链路，ENOENT/ESRCH = 路由不存在。
fn map_errno(errno: i32) -> BackendError {
    match errno {
        libc::EPERM | libc::EACCES => BackendError::PermissionDenied,
        libc::ENOENT | libc::ESRCH => {
            BackendError::RuleNotFound(format!("netlink error {errno}: no such route"))
        }
        libc::EEXIST => BackendError::ExecutionFailed(format!(
            "netlink error {errno}: route already exists"
        )),
        libc::ENETDOWN | libc::ENETUNREACH | libc::EHOSTUNREACH => BackendError::ExecutionFailed(
            format!("netlink error {errno}: network unreachable"),
        ),
        _ => BackendError::ExecutionFailed(format!(
            "netlink error {errno}: {}",
            std::io::Error::from_raw_os_error(errno)
        )),
    }
}

/// 把内核 EXT_ACK 原因文本附加到类型化错误上。
fn with_ext_ack(err: BackendError, ext: &str) -> BackendError {
    match err {
        BackendError::ExecutionFailed(s) => BackendError::ExecutionFailed(format!("{s}: {ext}")),
        BackendError::RuleNotFound(s) => BackendError::RuleNotFound(format!("{s}: {ext}")),
        other => other,
    }
}

/// 判断路由行目标是否为指定网段（前缀长度 + 网络地址都一致）。
pub fn row_matches_net(row: &RouteRow, net: &IpNet) -> bool {
    row.dst_len == net.prefix_len()
        && row
            .dst
            .map(std::net::IpAddr::from)
            .as_ref()
            == Some(&net.network())
}

/// 解析 `RTM_NEWLINK` 负载：`(ifindex, flags, name)`。
pub fn parse_link(body: &[u8]) -> Option<(u32, u32, String)> {
    if body.len() < 16 {
        return None;
    }
    let index = i32::from_ne_bytes([body[4], body[5], body[6], body[7]]) as u32;
    let flags = u32::from_ne_bytes([body[8], body[9], body[10], body[11]]);
    let attrs = walk_rta_attrs(&body[16..])?;
    let mut name = String::new();
    for (kind, payload) in attrs {
        if kind == 3 && !payload.is_empty() {
            // IFLA_IFNAME（NUL 结尾）
            let end = payload
                .iter()
                .rposition(|&b| b != 0)
                .map_or(payload.len(), |i| i + 1);
            name = String::from_utf8_lossy(&payload[..end]).into_owned();
        }
    }
    Some((index, flags, name))
}

/// 解析 `RTM_NEWADDR` 负载：`(ifindex, "addr/prefix")`（仅 IPv4）。
pub fn parse_addr(body: &[u8]) -> Option<(u32, String)> {
    if body.len() < 8 {
        return None;
    }
    let family = body[0];
    let prefix_len = body[1];
    if family != AF_INET {
        return None;
    }
    let index = u32::from_ne_bytes([body[4], body[5], body[6], body[7]]);
    let attrs = walk_rta_attrs(&body[8..])?;
    let mut octets: Option<[u8; 4]> = None;
    for (kind, payload) in attrs {
        // IFA_LOCAL 优先，退回 IFA_ADDRESS。
        if payload.len() == 4 && (kind == 2 || (kind == 1 && octets.is_none())) {
            octets = Some([payload[0], payload[1], payload[2], payload[3]]);
        }
    }
    let octets = octets?;
    let ip = Ipv4Addr::new(octets[0], octets[1], octets[2], octets[3]);
    Some((index, format!("{ip}/{prefix_len}")))
}

/// 解析 `RTM_NEWROUTE` 负载为 [`RouteRow`]；非 IPv4 单播返回 None。
pub fn parse_route(body: &[u8]) -> Option<RouteRow> {
    if body.len() < 12 {
        return None;
    }
    let family = body[0];
    let dst_len = body[1];
    // rtmsg 偏移：protocol=5, scope=6, type=7。
    let protocol = body[5];
    let scope = body[6];
    let r#type = body[7];
    if family != AF_INET || r#type != RTN_UNICAST {
        return None;
    }
    let attrs = walk_rta_attrs(&body[12..])?;
    let mut row = RouteRow {
        dst_len,
        dst: None,
        oif: 0,
        gateway: None,
        metric: None,
        protocol,
        scope,
    };
    for (kind, payload) in attrs {
        if payload.len() != 4 {
            continue;
        }
        match kind {
            // 地址属性是网络序字节，直接按字节还原；整数属性是本机序 u32。
            RTA_DST => {
                row.dst = Some(Ipv4Addr::new(payload[0], payload[1], payload[2], payload[3]))
            }
            RTA_GATEWAY => {
                row.gateway = Some(Ipv4Addr::new(payload[0], payload[1], payload[2], payload[3]))
            }
            RTA_OIF => row.oif = u32::from_ne_bytes([payload[0], payload[1], payload[2], payload[3]]),
            RTA_PRIORITY => {
                row.metric =
                    Some(u32::from_ne_bytes([payload[0], payload[1], payload[2], payload[3]]))
            }
            _ => {}
        }
    }
    Some(row)
}

// ---------------------------------------------------------------------------
// 套接字收发
// ---------------------------------------------------------------------------

fn open_netlink_socket() -> Result<std::os::unix::io::RawFd, BackendError> {
    let fd = unsafe {
        libc::socket(AF_NETLINK as libc::c_int, SOCK_RAW | SOCK_CLOEXEC, NETLINK_ROUTE)
    };
    if fd < 0 {
        return Err(BackendError::ExecutionFailed(format!(
            "socket(AF_NETLINK) failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let addr = SockaddrNl {
        nl_family: AF_NETLINK,
        nl_pad: 0,
        nl_pid: 0,
        nl_groups: 0,
    };
    let rc = unsafe {
        libc::bind(
            fd,
            &addr as *const SockaddrNl as *const libc::sockaddr,
            std::mem::size_of::<SockaddrNl>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(BackendError::ExecutionFailed(format!(
            "bind(AF_NETLINK) failed: {err}"
        )));
    }
    // 开启扩展错误应答：内核校验失败时回传可读原因（便于诊断与报错）。
    let one: libc::c_int = 1;
    unsafe {
        libc::setsockopt(
            fd,
            SOL_NETLINK,
            NETLINK_EXT_ACK,
            &one as *const libc::c_int as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    Ok(fd)
}

/// 发送请求并接收完整响应，返回 owned 消息负载。
/// dump 多包响应持续 recv 直到 `NLMSG_DONE`/ACK；缓冲不足时指数扩容并
/// 重发整个请求（netlink 截断不可恢复，只能重来）。
fn transact(request: &[u8], want_kind: u16) -> Result<Vec<Vec<u8>>, BackendError> {
    let fd = open_netlink_socket()?;
    let out = transact_on(fd, request, want_kind);
    unsafe { libc::close(fd) };
    out
}

fn transact_on(
    fd: std::os::unix::io::RawFd,
    request: &[u8],
    want_kind: u16,
) -> Result<Vec<Vec<u8>>, BackendError> {
    let mut size: usize = 1 << 16;
    loop {
        let sent =
            unsafe { libc::send(fd, request.as_ptr() as *const libc::c_void, request.len(), 0) };
        if sent < 0 {
            return Err(BackendError::ExecutionFailed(format!(
                "send(netlink) failed: {}",
                std::io::Error::last_os_error()
            )));
        }

        let mut all: Vec<Vec<u8>> = Vec::new();
        let mut done = false;
        let mut suspect_truncation = false;

        while !done {
            let mut buf = vec![0u8; size];
            let n = loop {
                let received = unsafe {
                    libc::recv(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0)
                };
                if received >= 0 {
                    break received as usize;
                }
                let err = std::io::Error::last_os_error();
                if err.kind() != std::io::ErrorKind::Interrupted {
                    return Err(BackendError::ExecutionFailed(format!(
                        "recv(netlink) failed: {err}"
                    )));
                }
            };
            if n == buf.len() {
                // 恰好填满：可能被截断。
                suspect_truncation = true;
            }

            match parse_nlmsg_stream_owned(&buf[..n], want_kind) {
                Ok((msgs, is_done)) => {
                    all.extend(msgs);
                    done = is_done;
                }
                Err(err) => {
                    // 解析发现长度越界，基本可以断定被截断。
                    if err.detail().contains("malformed message length") {
                        suspect_truncation = true;
                        done = true;
                    } else {
                        return Err(err);
                    }
                }
            }
        }

        if !suspect_truncation {
            return Ok(all);
        }
        size *= 2;
        if size > (1 << 22) {
            return Err(BackendError::ExecutionFailed(
                "netlink response exceeds 4 MiB".into(),
            ));
        }
        // 重新发送同一请求（新序列由调用方请求字节固定；重放 dump 幂等）。
    }
}

// ---------------------------------------------------------------------------
// 高层读路径
// ---------------------------------------------------------------------------

/// 枚举接口：`(ifindex, 名称, is_up, is_loopback)`。
pub fn dump_links() -> Result<Vec<(u32, String, bool, bool)>, BackendError> {
    let bodies = transact(&build_dump_bytes(RTM_GETLINK, 1), RTM_NEWLINK)?;
    let mut out = Vec::new();
    for body in &bodies {
        if let Some((index, flags, name)) = parse_link(body) {
            if name.is_empty() {
                continue;
            }
            let is_up = (flags & IFF_UP) != 0 && (flags & IFF_RUNNING) != 0;
            let is_loopback = (flags & IFF_LOOPBACK) != 0;
            out.push((index, name, is_up, is_loopback));
        }
    }
    Ok(out)
}

/// 枚举地址：`(ifindex, "addr/prefix")`。
pub fn dump_addrs() -> Result<Vec<(u32, String)>, BackendError> {
    let bodies = transact(&build_dump_bytes(RTM_GETADDR, 2), RTM_NEWADDR)?;
    Ok(bodies.iter().filter_map(|b| parse_addr(b)).collect())
}

/// 枚举 IPv4 单播路由。
pub fn dump_routes() -> Result<Vec<RouteRow>, BackendError> {
    let bodies = transact(&build_dump_bytes(RTM_GETROUTE, 3), RTM_NEWROUTE)?;
    Ok(bodies.iter().filter_map(|b| parse_route(b)).collect())
}

/// 添加一条 IPv4 路由（CREATE|EXCL|ACK）。已存在同一身份时返回 EEXIST。
pub fn route_add(
    net: &IpNet,
    oif: u32,
    gateway: Option<Ipv4Addr>,
    metric: u32,
) -> Result<(), BackendError> {
    let req = build_route_add_bytes(net, oif, gateway, metric, 7)?;
    transact(&req, RTM_NEWROUTE)?;
    Ok(())
}

/// 按显式 protocol 添加路由（补偿按原属性重建时使用）。
pub fn route_add_with_protocol(
    net: &IpNet,
    oif: u32,
    gateway: Option<Ipv4Addr>,
    metric: u32,
    protocol: u8,
) -> Result<(), BackendError> {
    let req = build_route_add_with_protocol_bytes(net, oif, gateway, metric, protocol, 9)?;
    transact(&req, RTM_NEWROUTE)?;
    Ok(())
}

/// 删除一条 IPv4 路由（ACK）。ENOENT/ESRCH 映射为 [`BackendError::RuleNotFound`]。
pub fn route_del(
    net: &IpNet,
    oif: u32,
    gateway: Option<Ipv4Addr>,
    metric: Option<u32>,
) -> Result<(), BackendError> {
    let req = build_route_del_bytes(net, oif, gateway, metric, 8)?;
    transact(&req, RTM_DELROUTE)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 测试：纯逻辑（不触系统、无权限要求）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// 手工构造一条 rtnetlink 路由消息字节（fixture，不依赖内核）。
    fn fixture_route_bytes(
        dst: Option<Ipv4Addr>,
        dst_len: u8,
        oif: u32,
        metric: u32,
        protocol: u8,
        gateway: Option<Ipv4Addr>,
    ) -> Vec<u8> {
        let msg = RtMsg {
            family: AF_INET,
            dst_len,
            table: RT_TABLE_MAIN,
            protocol,
            scope: RT_SCOPE_UNIVERSE,
            r#type: RTN_UNICAST,
            ..RtMsg::default()
        };
        let mut attrs = Vec::new();
        if let Some(d) = dst {
            push_attr_ipv4(&mut attrs, RTA_DST, d);
        }
        push_attr_u32(&mut attrs, RTA_OIF, oif);
        if let Some(gw) = gateway {
            push_attr_ipv4(&mut attrs, RTA_GATEWAY, gw);
        }
        push_attr_u32(&mut attrs, RTA_PRIORITY, metric);
        let total = (16 + 12 + attrs.len()) as u32;
        let mut buf = nlmsg_header(total, RTM_NEWROUTE, NLM_F_MULTI_MARK, 1);
        buf.extend_from_slice(&msg_to_bytes(&msg));
        buf.extend_from_slice(&attrs);
        buf
    }

    const NLM_F_MULTI_MARK: u16 = 2;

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
    fn route_fixture_parses_with_all_attributes() {
        let bytes = fixture_route_bytes(
            Some(Ipv4Addr::new(198, 51, 100, 0)),
            24,
            7,
            50,
            MANAGED_PROTOCOL,
            Some(Ipv4Addr::new(192, 168, 7, 1)),
        );
        let (bodies, done) = parse_nlmsg_stream_owned(&bytes, RTM_NEWROUTE).unwrap();
        assert!(!done);
        assert_eq!(bodies.len(), 1);
        let row = parse_route(&bodies[0]).unwrap();
        assert_eq!(row.dst, Some(Ipv4Addr::new(198, 51, 100, 0)));
        assert_eq!(row.dst_len, 24);
        assert_eq!(row.oif, 7);
        assert_eq!(row.metric, Some(50));
        assert_eq!(row.gateway, Some(Ipv4Addr::new(192, 168, 7, 1)));
        assert!(row.is_managed());
        assert!(rule_from_row(&row, "eth0").is_some());
    }

    #[test]
    fn default_route_has_no_dst_and_best_pick_lowest_metric() {
        // parse_route 的入参是去掉 nlmsghdr 的负载，先剥头再解析。
        let bytes0 = fixture_route_bytes(None, 0, 2, 100, 2, Some(Ipv4Addr::new(10, 0, 0, 1)));
        let (bodies0, _) = parse_nlmsg_stream_owned(&bytes0, RTM_NEWROUTE).unwrap();
        let bytes1 = fixture_route_bytes(
            None,
            0,
            3,
            20,
            MANAGED_PROTOCOL,
            Some(Ipv4Addr::new(10, 0, 1, 1)),
        );
        let (bodies1, _) = parse_nlmsg_stream_owned(&bytes1, RTM_NEWROUTE).unwrap();
        let bytes2 = fixture_route_bytes(Some(Ipv4Addr::new(10, 0, 0, 0)), 8, 1, 5, 2, None);
        let (bodies2, _) = parse_nlmsg_stream_owned(&bytes2, RTM_NEWROUTE).unwrap();
        let rows = vec![
            parse_route(&bodies0[0]).unwrap(),
            parse_route(&bodies1[0]).unwrap(),
            parse_route(&bodies2[0]).unwrap(),
        ];
        let best = best_default_row(&rows).unwrap();
        assert_eq!(rows[best].oif, 3);
        let empty: Vec<RouteRow> = Vec::new();
        assert_eq!(best_default_row(&empty), None);
    }

    #[test]
    fn ipv6_and_non_unicast_rows_are_skipped() {
        // family = AF_INET6 (10) → parse_route 返回 None。
        let mut v6 = fixture_route_bytes(None, 0, 1, 0, 2, None);
        v6[16] = 10;
        let (bodies, _) = parse_nlmsg_stream_owned(&v6, RTM_NEWROUTE).unwrap();
        assert_eq!(bodies.len(), 1);
        assert!(parse_route(&bodies[0]).is_none());

        // type = RTN_LOCAL (2) → 返回 None。
        let mut local = fixture_route_bytes(None, 0, 1, 0, 2, None);
        local[16 + 7] = 2;
        let (bodies, _) = parse_nlmsg_stream_owned(&local, RTM_NEWROUTE).unwrap();
        assert!(parse_route(&bodies[0]).is_none());
    }

    #[test]
    fn rta_walker_rejects_truncated_attrs() {
        assert!(walk_rta_attrs(&[4, 0, 1, 0]).is_some()); // 空 payload 合法
        assert!(walk_rta_attrs(&[9, 0, 1, 0]).is_none()); // len=9 越界
        assert!(walk_rta_attrs(&[2, 0, 1, 0]).is_none()); // len < 4
        assert!(walk_rta_attrs(&[]).is_some()); // 空属性区合法
    }

    #[test]
    fn add_request_carries_managed_protocol_and_metric() {
        let net: IpNet = "198.51.100.0/24".parse().unwrap();
        let bytes =
            build_route_add_bytes(&net, 7, Some(Ipv4Addr::new(192, 168, 7, 1)), 50, 1).unwrap();
        let (bodies, done) = parse_nlmsg_stream_owned(&bytes, RTM_NEWROUTE).unwrap();
        assert!(!done);
        let row = parse_route(&bodies[0]).unwrap();
        assert_eq!(row.oif, 7);
        assert_eq!(row.metric, Some(50));
        assert_eq!(row.protocol, MANAGED_PROTOCOL);
        assert_eq!(row.gateway, Some(Ipv4Addr::new(192, 168, 7, 1)));
        assert_eq!(row.dst, Some(Ipv4Addr::new(198, 51, 100, 0)));
    }

    #[test]
    fn v6_targets_are_rejected_typed() {
        let net: IpNet = "2001:db8::/32".parse().unwrap();
        let err = build_route_add_bytes(&net, 1, None, 10, 1).unwrap_err();
        assert!(matches!(err, BackendError::UnsupportedOperation(_)));
    }

    #[test]
    fn dst_attr_bytes_are_network_order() {
        // 内核按 `struct in_addr`（网络序字节）读取 RTA_DST/RTA_GATEWAY。
        let net: IpNet = "198.51.100.0/24".parse().unwrap();
        let bytes = build_route_add_bytes(&net, 7, None, 50, 1).unwrap();
        // 布局：nlmsghdr(16) + rtmsg(12) + [len(2) type(2) value(4)]
        assert_eq!(
            &bytes[16 + 12 + 4..16 + 12 + 8],
            &[198, 51, 100, 0],
            "RTA_DST 必须是地址的网络序字节"
        );
    }

    #[test]
    fn errno_mapping_routes_to_typed_errors() {
        assert!(matches!(map_errno(libc::EPERM), BackendError::PermissionDenied));
        assert!(matches!(map_errno(libc::EACCES), BackendError::PermissionDenied));
        assert!(matches!(map_errno(libc::ENOENT), BackendError::RuleNotFound(_)));
        assert!(matches!(
            map_errno(libc::EEXIST),
            BackendError::ExecutionFailed(_)
        ));
    }
}
