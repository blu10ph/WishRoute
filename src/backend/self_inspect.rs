//! Windows 只读自检：通过 IP Helper 的 `GetAdaptersAddresses` 枚举接口。
//!
//! 仅使用原生 API（不 shell out）。默认出口推断：在处于 Up 状态、
//! 拥有网关且非回环的接口中，取 IPv4 接口 metric 最小者。

use std::net::{Ipv4Addr, Ipv6Addr};
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_GATEWAY_ADDRESS_LH,
    IP_ADAPTER_UNICAST_ADDRESS_LH,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6,
};

use crate::error::BackendError;

/// GAA_FLAG_INCLUDE_GATEWAYS：请求填充 FirstGatewayAddress 网关列表。
const GAA_FLAG_INCLUDE_GATEWAYS: u32 = 0x0080;

/// IANA 定义的接口类型编号（SDK IF_TYPE_* 常量）。
const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_IEEE80211: u32 = 71;

/// 单个适配器的观测结果。
struct AdapterRow {
    name: String,
    kind: String,
    is_up: bool,
    ipv4_metric: u32,
    if_index: u32,
    gateway: Option<String>,
    addresses: Vec<String>,
}

/// 读取当前系统网络快照。
pub fn inspect_windows() -> Result<crate::model::NetworkSnapshot, BackendError> {
    let rows = enum_adapters()?;

    // 当前默认出口：Up 且有网关、非回环的接口中 Ipv4Metric 最小者。
    let default_name = rows
        .iter()
        .filter(|r| r.is_up && r.gateway.is_some() && r.kind != "loopback")
        .min_by_key(|r| r.ipv4_metric)
        .map(|r| r.name.clone());

    let interfaces = rows
        .into_iter()
        .map(|r| {
            let is_default = default_name.as_deref() == Some(r.name.as_str());
            crate::model::InterfaceInfo {
                id: crate::model::InterfaceId::new(r.name.clone()),
                name: r.name,
                kind: r.kind,
                addresses: r.addresses,
                is_default,
                is_up: r.is_up,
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

/// 调用 GetAdaptersAddresses 枚举所有适配器。
fn enum_adapters() -> Result<Vec<AdapterRow>, BackendError> {
    let mut size: u32 = 0;
    let family = AF_UNSPEC as u32; // 同时获取 IPv4 与 IPv6

    let rc = unsafe {
        GetAdaptersAddresses(family, GAA_FLAG_INCLUDE_GATEWAYS, ptr::null_mut(), ptr::null_mut(), &mut size)
    };
    if rc != ERROR_BUFFER_OVERFLOW || size == 0 {
        return Err(BackendError::ExecutionFailed(format!(
            "GetAdaptersAddresses sizing call failed with code {rc}"
        )));
    }

    let mut buf = vec![0u8; size as usize];
    let head = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
    let rc = unsafe {
        GetAdaptersAddresses(family, GAA_FLAG_INCLUDE_GATEWAYS, ptr::null_mut(), head, &mut size)
    };
    if rc != NO_ERROR {
        return Err(BackendError::ExecutionFailed(format!(
            "GetAdaptersAddresses failed with code {rc}"
        )));
    }

    let mut rows = Vec::new();
    let mut cur = head;
    while !cur.is_null() {
        let adapter = unsafe { &*cur };
        let kind = match adapter.IfType {
            IF_TYPE_IEEE80211 => "wifi",
            IF_TYPE_ETHERNET_CSMACD => "ethernet",
            IF_TYPE_SOFTWARE_LOOPBACK => "loopback",
            _ => "other",
        };
        rows.push(AdapterRow {
            name: wide_to_string(adapter.FriendlyName),
            kind: kind.to_string(),
            is_up: adapter.OperStatus == IfOperStatusUp,
            ipv4_metric: adapter.Ipv4Metric,
            if_index: unsafe { adapter.Anonymous1.Anonymous.IfIndex },
            gateway: first_gateway_v4(adapter.FirstGatewayAddress),
            addresses: collect_addresses(adapter.FirstUnicastAddress),
        });
        cur = adapter.Next;
    }
    Ok(rows)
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

/// 遍历单播地址链表，转换为 `ip/prefix` 字符串。
fn collect_addresses(first: *mut IP_ADAPTER_UNICAST_ADDRESS_LH) -> Vec<String> {
    let mut out = Vec::new();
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
                out.push(format!("{ip}/{}", uc.OnLinkPrefixLength));
            } else if family == AF_INET6 {
                let sin6 = sa as *const SOCKADDR_IN6;
                let bytes = unsafe { (*sin6).sin6_addr.u.Byte };
                let ip = Ipv6Addr::from(bytes);
                out.push(format!("{ip}/{}", uc.OnLinkPrefixLength));
            }
        }
        cur = uc.Next;
    }
    out
}
