//! Wi‑Fi 网络名读取（`wlanapi`）。
//!
//! `GetAdaptersAddresses` 只能给出适配器的友好名（中文系统里通常是
//! “WLAN / Wi‑Fi”），拿不到用户真正关心的“连的是哪个网络”。这里用
//! `WlanQueryInterface(wlan_opcode_current_connection)` 取当前连接的
//! SSID（优先）或配置文件名（回退），键为适配器 GUID。
//!
//! 这是纯增强信息：服务未启动、无 Wi‑Fi 硬件、权限受限等情况一律
//! 返回空表，绝不能让只读自检失败。

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;

use windows_sys::Win32::Foundation::{HANDLE, NO_ERROR};
use windows_sys::Win32::NetworkManagement::WiFi::{
    WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface,
    WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST, wlan_interface_state_connected,
};

/// `WLAN_INTF_OPCODE::wlan_opcode_current_connection`。
///
/// windows-sys 只导出了该枚举的类型而没有导出取值，这里按 `wlanapi.h` 的
/// 枚举顺序显式写出（`autoconf_start = 0` 起）：
/// 0 autoconf_start / 1 autoconf_enabled / 2 background_scan_enabled /
/// 3 media_streaming_mode / 4 radio_state / 5 bss_type / 6 interface_state /
/// **7 current_connection**。
///
/// 取错值会静默拿到别的数据（例如 1 = autoconf_enabled 只返回 4 字节 BOOL），
/// 再按 `WLAN_CONNECTION_ATTRIBUTES` 解读就是越界读，因此下面还会校验返回长度。
const WLAN_OPCODE_CURRENT_CONNECTION: i32 = 7;

/// wlanapi 客户端版本 2（Windows Vista 及以后）。
const WLAN_CLIENT_VERSION_2: u32 = 2;

/// 返回「适配器 GUID（归一化大写）-> 当前连接的网络名」。
///
/// 任何一步失败都只跳过该接口，不向上抛错。
pub fn connected_network_names() -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut handle: HANDLE = ptr::null_mut();
    let mut negotiated: u32 = 0;
    let rc = unsafe {
        WlanOpenHandle(
            WLAN_CLIENT_VERSION_2,
            ptr::null(),
            &mut negotiated,
            &mut handle,
        )
    };
    if rc != NO_ERROR || handle.is_null() {
        return out;
    }

    let mut list: *mut WLAN_INTERFACE_INFO_LIST = ptr::null_mut();
    let rc = unsafe { WlanEnumInterfaces(handle, ptr::null(), &mut list) };
    if rc == NO_ERROR && !list.is_null() {
        unsafe {
            let count = (*list).dwNumberOfItems as usize;
            // InterfaceInfo 在 C 里是柔性数组，Rust 类型只声明了 1 个元素，
            // 必须以基址做指针遍历。
            let base = (*list).InterfaceInfo.as_ptr();
            for i in 0..count {
                let info = &*base.add(i);
                let guid = guid_string(&info.InterfaceGuid);
                if let Some(name) = query_current_connection(handle, &info.InterfaceGuid) {
                    if !name.is_empty() {
                        out.insert(guid, name);
                    }
                }
            }
        }
    }
    if !list.is_null() {
        unsafe { WlanFreeMemory(list as *const c_void) };
    }
    unsafe { WlanCloseHandle(handle, ptr::null()) };
    out
}

/// 查询单个 Wi‑Fi 界面的当前连接名：SSID 优先，配置文件名回退。
unsafe fn query_current_connection(
    handle: HANDLE,
    guid: &windows_sys::core::GUID,
) -> Option<String> {
    let mut size: u32 = 0;
    let mut data: *mut c_void = ptr::null_mut();
    let mut value_type: i32 = 0;
    let rc = unsafe {
        WlanQueryInterface(
            handle,
            guid as *const windows_sys::core::GUID,
            WLAN_OPCODE_CURRENT_CONNECTION,
            ptr::null(),
            &mut size,
            &mut data,
            &mut value_type,
        )
    };
    if rc != NO_ERROR || data.is_null() {
        if !data.is_null() {
            unsafe { WlanFreeMemory(data as *const c_void) };
        }
        return None;
    }
    // 返回长度必须能装下整个结构，否则说明 opcode 或驱动返回与预期不符：
    // 此时宁可不要网络名，也不能越界读。
    if (size as usize) < std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>() {
        unsafe { WlanFreeMemory(data as *const c_void) };
        return None;
    }
    let name = unsafe {
        let attrs = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
        if attrs.isState == wlan_interface_state_connected {
            let ssid = &attrs.wlanAssociationAttributes.dot11Ssid;
            let len = (ssid.uSSIDLength as usize).min(ssid.ucSSID.len());
            let raw = String::from_utf8_lossy(&ssid.ucSSID[..len]).into_owned();
            if raw.trim().is_empty() {
                wide_array_to_string(&attrs.strProfileName)
            } else {
                raw
            }
        } else {
            String::new()
        }
    };
    unsafe { WlanFreeMemory(data as *const c_void) };
    if name.trim().is_empty() {
        None
    } else {
        Some(name)
    }
}

/// GUID -> 大写、无花括号的 `8-4-4-4-12` 文本（与 self_inspect 的归一化一致）。
fn guid_string(guid: &windows_sys::core::GUID) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7]
    )
}

/// 定长 NUL 结尾 UTF-16 数组转 String。
fn wide_array_to_string(wide: &[u16]) -> String {
    let len = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_string_matches_expected_layout() {
        let guid = windows_sys::core::GUID {
            data1: 0x1234_5678,
            data2: 0xabcd,
            data3: 0xef01,
            data4: [1, 2, 3, 4, 5, 6, 7, 8],
        };
        assert_eq!(guid_string(&guid), "12345678-ABCD-EF01-0102-030405060708");
    }

    #[test]
    fn profile_name_stops_at_first_nul() {
        let wide: Vec<u16> = "Home".encode_utf16().chain([0, 0]).collect();
        assert_eq!(wide_array_to_string(&wide), "Home");
    }

    #[test]
    fn current_connection_opcode_matches_wlanapi_header() {
        // 枚举值写错会读到别的数据类型（曾经的 1 = autoconf_enabled，只有 4 字节），
        // 表现为“网络名是一串 GUID 形状的乱码”。
        assert_eq!(WLAN_OPCODE_CURRENT_CONNECTION, 7);
    }

    /// 冒烟：不得 panic，且必须返回已归一化的大写键。
    #[test]
    fn connected_names_never_panic() {
        let map = connected_network_names();
        for (guid, name) in map {
            assert!(!name.is_empty());
            assert_eq!(guid, guid.to_ascii_uppercase());
            assert!(!guid.contains('{'));
            // 真正的 SSID / 配置文件名不会是 GUID 形状（那是 opcode 取错的症状）。
            assert!(
                !name.starts_with('{') || name.len() < 20,
                "network name looks like a GUID, opcode may be wrong: {name}"
            );
        }
    }
}
