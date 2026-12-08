//! macOS 网络输出解析：`ifconfig -a` 与 `netstat -rn -f inet` 的纯文本解析。
//!
//! 本模块不做 cfg 门控：解析是纯字符串逻辑，fixture 单元测试可以在
//! 任意平台运行（CI / Linux 容器），只有真正的系统调用与命令执行
//! 部分位于 `macos_backend`（仅 macOS 编译）。
//!
//! 覆盖的输出形态（macOS 13-15 实测格式）：
//! - ifconfig 块头：`en0: flags=8863<UP,BROADCAST,...> mtu 1500 index 3`
//! - IPv4：`\tinet 192.168.7.2 netmask 0xffffff00 broadcast ...`
//! - IPv6：`\tinet6 fe80::1%en0 prefixlen 64 secured scopeid 0x4`
//! - netstat 行：`default 192.168.7.1 UGScg 38 0 en0`
//!                `198.51.100/24 link#4 UCS 3 0 en0`

use ipnet::IpNet;

/// `ifconfig` 一个接口块的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IfRow {
    pub name: String,
    pub is_up: bool,
    pub kind: &'static str,
    pub addresses: Vec<String>,
    /// macOS 新版 `ifconfig` 才输出 index；缺失时由调用方用 if_nametoindex 兜底。
    pub index: Option<u32>,
}

/// `netstat -rn -f inet` 一行的解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetstatRow {
    /// Destination == default。
    pub is_default: bool,
    /// 解析成功的目标网段（default / 无法解析的行 = None）。
    pub net: Option<IpNet>,
    /// Gateway 列原文（可能是 IP、`link#N`）。
    pub gateway: String,
    /// Flags 列原文（如 `UGScg`）。
    pub flags: String,
    /// Netif 列。
    pub iface: Option<String>,
}

/// 从接口名推断类型徽章。
pub fn macos_kind_for(name: &str, header_flags: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("lo") {
        "loopback"
    } else if header_flags.contains("LOOPBACK") {
        "loopback"
    } else if lower.starts_with("en") {
        // macOS 的 Wi-Fi 与有线共享 en* 前缀，无法从名字区分。
        "ethernet"
    } else {
        "other"
    }
}

/// 解析 `ifconfig -a` 输出。
pub fn parse_ifconfig(text: &str) -> Vec<IfRow> {
    let mut rows: Vec<IfRow> = Vec::new();
    for line in text.lines() {
        // 块头：`name: flags=...<...> mtu ... [index N]`，无前导空白。
        if !line.starts_with(' ') && !line.starts_with('\t') {
            let Some(colon) = line.find(':') else {
                continue;
            };
            let name = line[..colon].trim().to_string();
            if name.is_empty() || !line[colon..].contains("flags=") {
                continue;
            }
            let header = &line[colon..];
            let is_up = header.contains("UP,");
            let kind = macos_kind_for(&name, header);
            let index = header
                .split_whitespace()
                .skip_while(|tok| *tok != "index")
                .nth(1)
                .and_then(|tok| tok.parse::<u32>().ok());
            rows.push(IfRow {
                name,
                is_up,
                kind,
                addresses: Vec::new(),
                index,
            });
            continue;
        }
        // 地址行：归属最近一个块。
        let Some(current) = rows.last_mut() else {
            continue;
        };
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("inet ") {
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            // inet <ip> netmask <mask> [broadcast ...]
            if tokens.len() >= 3 && tokens[1] == "netmask" {
                let prefix = netmask_prefix(tokens[2]);
                current.addresses.push(format!("{}/{}", tokens[0], prefix));
            }
        } else if let Some(rest) = trimmed.strip_prefix("inet6 ") {
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            // inet6 <addr%zone> prefixlen <n> ...
            if tokens.len() >= 3 && tokens[1] == "prefixlen" {
                let addr = tokens[0].split('%').next().unwrap_or(tokens[0]);
                if let Some(prefix) = tokens[2].parse::<u8>().ok() {
                    current
                        .addresses
                        .push(format!("{addr}/{prefix}"));
                }
            }
        }
    }
    rows
}

/// 解析 netmask（`0xffffff00` 或点分十进制）为前缀长度。
pub fn netmask_prefix(mask: &str) -> u8 {
    let value = if let Some(hex) = mask.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).unwrap_or(0)
    } else if let Ok(ip) = mask.parse::<std::net::Ipv4Addr>() {
        u32::from(ip)
    } else {
        return 0;
    };
    value.count_ones() as u8
}

/// 解析 BSD 风格目标列：`default` / `10` / `192.168.7/24` / `1.2.3.4/32`。
/// `default` 返回 None；前缀缺失时按完整 octet 数推断（1 段 = /8 …）。
pub fn parse_bsd_dest(dest: &str) -> Option<IpNet> {
    if dest == "default" {
        return None;
    }
    let (base, prefix) = match dest.split_once('/') {
        Some((b, p)) => (b, p.parse::<u8>().ok()),
        None => (dest, None),
    };
    let mut octets = [0u8; 4];
    let mut count = 0usize;
    for (i, part) in base.split('.').enumerate() {
        if i >= 4 {
            return None;
        }
        octets[i] = part.parse::<u8>().ok()?;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    let prefix = prefix.unwrap_or((count * 8) as u8);
    let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(
        octets[0], octets[1], octets[2], octets[3],
    ));
    IpNet::new(ip, prefix).ok()
}

/// 解析 `netstat -rn -f inet` 的 IPv4 路由表。
pub fn parse_netstat_inet(text: &str) -> Vec<NetstatRow> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "Internet:" || trimmed.starts_with("Destination") {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        // Netif 固定在 Expire 列之前：标准 7 列取第 6 列；无 Expire 时取最后一列。
        let iface = if cols.len() >= 6 {
            Some(cols[5].to_string())
        } else {
            Some(cols[cols.len() - 1].to_string())
        };
        let dest = cols[0];
        rows.push(NetstatRow {
            is_default: dest == "default",
            net: parse_bsd_dest(dest),
            gateway: cols[1].to_string(),
            flags: cols[2].to_string(),
            iface,
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE_IFCONFIG: &str = "\
lo0: flags=8049<UP,LOOPBACK,RUNNING,MULTICAST> mtu 16384 index 1
	inet 127.0.0.1 netmask 0xff000000
	inet6 ::1 prefixlen 128
	inet6 fe80::1%lo0 prefixlen 64 scopeid 0x1
en0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500 index 3
	ether ab:cd:ef:01:02:03
	inet6 fe80::1234:5678:9abc:def%en0 prefixlen 64 secured scopeid 0x4
	inet 192.168.7.2 netmask 0xffffff00 broadcast 192.168.7.255
	media: autoselect
	status: active
utun0: flags=8051<UP,POINTOPOINT,RUNNING,MULTICAST> mtu 1380 index 12
";

    const FIXTURE_NETSTAT: &str = "\
Routing tables

Internet:
Destination      Gateway            Flags               Refs      Use   Netif Expire
default          192.168.7.1        UGScg                 38        0     en0
127              127.0.0.1          UCS                     0        0     lo0
127.0.0.1        127.0.0.1          UH                     10   123456     lo0
169.254          link#4             UCS                     1        0     en0      !
192.168.7/24     link#4             UCS                     3        0     en0
198.51.100.0/24  192.168.7.1        UGSc                    0        0     en0
224.0.0/4        link#4             Umcs                   13        0     en0
";

    #[test]
    fn ifconfig_parses_blocks_addresses_and_index() {
        let rows = parse_ifconfig(FIXTURE_IFCONFIG);
        assert_eq!(rows.len(), 3);

        assert_eq!(rows[0].name, "lo0");
        assert!(rows[0].is_up);
        assert_eq!(rows[0].kind, "loopback");
        assert_eq!(rows[0].index, Some(1));
        assert!(rows[0].addresses.contains(&"127.0.0.1/8".to_string()));
        assert!(rows[0].addresses.contains(&"::1/128".to_string()));
        assert!(rows[0].addresses.contains(&"fe80::1/64".to_string()));

        assert_eq!(rows[1].name, "en0");
        assert!(rows[1].is_up);
        assert_eq!(rows[1].kind, "ethernet");
        assert!(rows[1].addresses.contains(&"192.168.7.2/24".to_string()));
        assert!(rows[1]
            .addresses
            .contains(&"fe80::1234:5678:9abc:def/64".to_string()));

        // utun0 无地址行。
        assert_eq!(rows[2].name, "utun0");
        assert!(rows[2].addresses.is_empty());
        assert_eq!(rows[2].kind, "other");
    }

    #[test]
    fn netstat_parses_default_and_routes() {
        let rows = parse_netstat_inet(FIXTURE_NETSTAT);
        let default = rows.iter().find(|r| r.is_default).expect("default row");
        assert_eq!(default.gateway, "192.168.7.1");
        assert_eq!(default.iface.as_deref(), Some("en0"));
        assert!(default.net.is_none());

        let vpn = rows
            .iter()
            .find(|r| r.net.as_ref().is_some_and(|n| n.to_string() == "198.51.100.0/24"))
            .expect("managed-style row");
        assert_eq!(vpn.gateway, "192.168.7.1");
        assert_eq!(vpn.iface.as_deref(), Some("en0"));
    }

    #[test]
    fn bsd_dest_partial_octets_and_prefixes() {
        assert_eq!(parse_bsd_dest("default"), None);
        assert_eq!(
            parse_bsd_dest("127").map(|n| n.to_string()),
            Some("127.0.0.0/8".to_string())
        );
        assert_eq!(
            parse_bsd_dest("192.168.7/24").map(|n| n.to_string()),
            Some("192.168.7.0/24".to_string())
        );
        assert_eq!(
            parse_bsd_dest("1.2.3.4/32").map(|n| n.to_string()),
            Some("1.2.3.4/32".to_string())
        );
        assert_eq!(parse_bsd_dest("garbage"), None);
    }

    #[test]
    fn netmask_prefix_handles_hex_and_dotted() {
        assert_eq!(netmask_prefix("0xffffff00"), 24);
        assert_eq!(netmask_prefix("0xff000000"), 8);
        assert_eq!(netmask_prefix("255.255.255.0"), 24);
        assert_eq!(netmask_prefix("0xffffffff"), 32);
    }
}
