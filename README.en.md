# WishRoute

[English](README.en.md) | [简体中文](README.md)

Network Interface Policy Manager

## Project Introduction

WishRoute is a network interface policy management tool written in Rust, supporting viewing and managing computer network interfaces and routing policies. The project adopts a layered modular design: the core layer is platform-agnostic, with native backends for Windows / Linux / macOS, and a placeholder backend for platforms without an integrated implementation. Platform backends can also be extended via dynamic plugins. It ships with a Teksilo-based graphical user interface and a mock backend for testing.

## Features

- **Network Interface View**: List all system interfaces (type, Wi-Fi network name, IPv4 gateway, ifIndex, link speed), their states, and the default exit interface
- **Default Exit Switching**: Set the system default network interface (on Windows via the interface metric, so it survives reconnects and reboots)
- **Target Routing Policies**: Create, modify, and delete target IP/CIDR → exit interface policy routing rules
- **Rule Persistence and Enable/Disable**: Rules can be persisted to the config file, support enable/disable, stale rules are marked, and `rule-apply` re-pushes them
- **Auto Refresh**: The GUI re-reads interfaces and routes every 5 seconds (can be turned off), so plugging in or reconnecting needs no manual refresh
- **Multi-backend Support**: Windows (IP Helper), Linux (rtnetlink), macOS; dynamic platform plugins (`wishroute-plugin-<os>`) are loaded after ABI version and interface-hash validation, falling back to the built-in backend on failure with the reason reported
- **Graphical User Interface**: Teksilo GUI with Overview / Network Interfaces / Routing Rules / Settings tabs, sharing the interface language with the CLI
- **On-Demand Privilege Elevation**: Read operations require no privileges; write operations trigger system elevation when denied (Windows UAC / Linux sudo) and execute after user confirmation; failures are not swallowed
- **Internationalization**: 12 built-in major languages (Chinese / English / Japanese / Korean / German / French / Spanish / Portuguese / Russian / Italian / Arabic / Traditional Chinese), plus custom languages from a `locales/` folder next to the executable; CLI `--lang` and the GUI language selector share and persist the configuration
- **Mock Backend**: MockBackend for testing and demonstration

## Quick Start

### Build

```bash
cargo build --release
```

Build artifact: `target/release/wishroute` (`wishroute.exe` on Windows).

Prebuilt v0.1.1 packages for four platforms (Windows, Linux, macOS Intel, macOS Apple Silicon) are available from [GitHub Releases](https://github.com/blu10ph/WishRoute/releases/tag/v0.1.1) or [Gitee Releases](https://gitee.com/blu10ph/WishRoute/releases/tag/v0.1.1); the previous build is [v0.1.0](https://github.com/blu10ph/WishRoute/releases/tag/v0.1.0).

### Common Commands

```bash
# Show help
wishroute --help

# List all network interfaces and the default exit
wishroute list

# Show the default interface and target rules (--json for script consumption)
wishroute status
wishroute status --json

# Switch the default exit
wishroute set-default "Wi-Fi"

# Add a target routing rule (--save persists it to the config file)
wishroute rule-add 10.0.0.0/8 eth0 --metric 100 --save

# List persisted rules and their system status
wishroute rule-list

# Enable / disable a persisted rule
wishroute rule-enable 10.0.0.0/8
wishroute rule-disable 10.0.0.0/8

# Re-apply rules that are enabled in the config but missing from the system table
wishroute rule-apply

# Show every interface, including NDIS filter bindings
wishroute --verbose list

# Delete a target rule
wishroute rule-remove <rule ID>

# Launch the graphical user interface (double-clicking the exe, or running wishroute without a subcommand, also opens the overview)
wishroute gui

# Open directly on a given view (overview / interfaces / rules / settings)
wishroute gui --tab interfaces

# Specify the interface language
wishroute --lang en-US status
```

Subcommands: `list`, `status`, `set-default`, `rule-add`, `rule-remove`, `rule-enable`, `rule-disable`, `rule-apply`, `rule-list`, `gui`, plus the hidden internal subcommand `elevated-run` (elevated execution entry point, not exposed).

## Configuration

Config file path priority: environment variable `WISHROUTE_CONFIG` > `config.toml` in the current directory. Defaults are used when the file is missing, and it is created on first write.

Configuration example (`config.toml`):

```toml
lang = "en-US"
auto_refresh = true

[[rules]]
target = "10.0.0.0/8"
interface = "eth0"
metric = 100
enabled = true
```

- `lang`: Interface language, shared and persisted between CLI `--lang` and the GUI language selector.
- `auto_refresh`: Whether the GUI re-reads interfaces and routes every 5 seconds; defaults to `true`, and configs written before this field existed are treated as enabled.
- `rules`: The persisted rule layer (user intent); `enabled = true` means the rule should exist in the system routing table.

## Architecture

```
src/
├── backend/          # Platform backend layer
│   ├── contract.rs   # NetworkBackend trait contract
│   ├── mock.rs       # Mock backend (testing/demo)
│   ├── windows_backend.rs  # Windows native backend (IP Helper)
│   ├── windows_route.rs    # Windows routing table / interface metric read-write
│   ├── windows_wlan.rs     # Windows Wi-Fi network name (SSID / profile name)
│   ├── self_inspect.rs     # Windows network info self-inspection
│   ├── linux_backend.rs    # Linux native backend (rtnetlink)
│   ├── linux_route.rs      # Linux routing parsing
│   ├── macos_backend.rs    # macOS native backend
│   └── macos_parse.rs      # macOS interface index parsing (pure function, testable cross-platform)
├── cli/              # clap command line interface
├── config/           # Configuration management (config.toml / WISHROUTE_CONFIG)
├── elevation/        # On-demand privilege elevation Broker (Windows runas / Linux sudo)
├── error/            # Typed errors and ErrorCode
├── gui/              # Teksilo graphical user interface (mod.rs, views.rs)
├── i18n/             # Internationalization (fluent .ftl resources)
├── model.rs          # Data model (interfaces, rules, plans, execution reports)
├── plugin/           # Dynamic platform plugin loader
└── main.rs           # Program entry point
lib.rs                # CoreService core service
```

Layering: `backend` platform contract and implementations → `model` rules and interfaces → `cli` / GUI entry adapters sharing `CoreService`, error codes, and i18n → `elevation` on-demand privilege broker. The core layer contains no platform conditional compilation; platform differences converge in backend modules. Detailed design is in `docs/` (design document and UI redesign prototype).

## Tech Stack

- **Language**: Rust (edition 2024)
- **Target Platforms**: Windows / Linux / macOS
- **GUI Framework**: Teksilo (Fluent theme)
- **Dependencies**:
  - `clap` - command line argument parsing
  - `serde` / `serde_json` - serialization
  - `ipnet` - IP/CIDR handling
  - `thiserror` - error handling
  - `toml` - config file
  - `fluent-bundle` / `unic-langid` - internationalization
  - `libloading` - dynamic platform plugin loading
  - `teksilo` - graphical user interface
  - `windows-sys` - Windows API (Windows only)
  - `libc` - Linux / macOS

## Repositories

The project is hosted on both platforms, with identical content:

| Platform | URL |
|---|---|
| Gitee | `https://gitee.com/blu10ph/WishRoute.git` |
| GitHub | `https://github.com/blu10ph/WishRoute.git` |

`git push` pushes to **both platforms** at once — no separate commands needed.

## Build Requirements

- Rust 1.70+
- Windows: Windows SDK (native backend)
- Linux / macOS: libc (rtnetlink / interface index)

## Platform Plugins

Plugin file `wishroute-plugin-<os>` (`.dll` / `.so` / `.dylib`) goes into the plugin directory (env var `WISHROUTE_PLUGIN_DIR`, default `plugins/` next to the executable). The loader validates `wishroute_plugin_abi_version` and the interface surface `wishroute.backend.v1.ipv4-routes`; mismatches are rejected and the built-in backend is used, with the reason written to stderr — no silent degradation.

## Windows: Default Egress and NIC Identification

**The default egress is switched through the interface metric.** Windows picks the default exit by `interface metric + route metric offset`, and DHCP / automatic metrics keep re-publishing each interface's own `0.0.0.0/0` route whenever the link changes. Re-pointing a single default route row is therefore neither reliable nor valid: `SetIpForwardEntry2` requires `DestinationPrefix` and `NextHop` to match an existing route *on the specified interface*, and the row's `InterfaceLuid` takes precedence over `InterfaceIndex` — keeping the old interface's LUID sends the write to the old interface. WishRoute instead writes the target interface's IPv4 metric (equivalent to `netsh interface ipv4 set interface <adapter> metric=N`, which also turns off its automatic metric, otherwise the stack re-derives it from link speed), then verifies that the default route with the best effective metric actually lands on the target interface. If it does not converge, or a step fails, every touched metric is restored from the snapshot. Metrics are interface settings, so the change survives reconnects and reboots.

**Default egress = default route `0.0.0.0/0`.** Switching the default egress only changes the priority of the default route; it does not remove the system connected (on-link) routes of other NICs, so same-subnet LAN traffic still goes directly through the corresponding interface. WishRoute includes those connected subnets in its routing model: under longest-prefix matching a connected subnet wins over broader rules and the default route. The overview topology lists each interface's system connected subnets in the middle column and interface details show the subnets they host; rules shadowed by a more specific connected subnet are flagged on the rule card, the rules table, the detail panel, and in CLI `rule-add` / `rule-list`.

Inspect and revert manually:

```powershell
netsh interface ipv4 show interface        # current metric per interface
netsh interface ipv4 set interface "Wi-Fi" metric=25
netsh interface ipv4 set interface "Ethernet" metric=35
```

**NIC identification.** Enumeration passes `GAA_FLAG_INCLUDE_ALL_INTERFACES`: without it Windows returns only adapters that already have addresses bound, so an adapter that is connecting, disconnected, or still waiting for an address disappears from the list entirely (the "I connected Wi-Fi but only see Ethernet" case); the buffer is also retried on `ERROR_BUFFER_OVERFLOW` instead of failing the whole read. `IfOperStatusDormant` is shown as "ready..." rather than "disconnected". Rows are ordered default → eligible → other up → down, and each row shows a localized type (Wi-Fi / Wired / Tunnel / Virtual NIC / Cellular / Dial-up), the Wi-Fi network name (SSID, via `wlanapi`), the IPv4 gateway, ifIndex and link speed. The "Set as default" button shares one eligibility rule with the backend write path (link ready + IPv4 gateway), and a disabled button states its reason.

**Driver filter bindings.** The same flag also surfaces NDIS lightweight filter bindings (named like `Adapter-WFP Native MAC Layer LightWeight Filter-0000`; 50 on a tested machine). They are not operable NICs, so the GUI collapses them and reports the count, the CLI skips them by default (`--verbose list` shows all), and the data marks them `kind = "binding"`. Classification uses structural signals (description ends with `-0000` and some other adapter's description is a `parent + "-"` prefix), not name guessing.

**Rules live in the active table.** Routes added through `CreateIpForwardEntry2` are dropped when the interface reconnects or the system reboots, while the persisted config still records the intent. The GUI's "Re-apply stale rules" button and the CLI's `rule-apply` re-add the missing entries; enabled rules absent from the system are marked stale.

**State refresh.** The GUI re-reads every 5 seconds (toggle in Settings, stored as `auto_refresh`). On a read failure the list keeps the previous rows and the interfaces page states the failure explicitly instead of silently showing stale data.

**Live app check (overview, left column).** Every refresh also enumerates active TCP connections (Windows: `GetExtendedTcpTable` with owning PID; process names via `QueryFullProcessImageNameW`). Each connection is matched by longest-prefix remote address across target rules **and** each interface's system connected subnets (the more specific prefix wins); only when neither matches does it fall back to the default route. It is then mapped to an interface through the connection's **actual local address** to decide whether the real egress equals the matched target's interface; if the local address matches no interface it falls back to `GetBestInterfaceEx`, and if that is also inconclusive the row is marked unverified rather than "via rule". The left column groups connections by process and shows the count and verdict (deviations in red; the app → rule edge turns red or red-dashed too; a system connected-subnet hit with matching egress is shown as LAN direct and links to that subnet); clicking an app lists per-connection details: remote endpoint, rule or connected subnet, expected interface, actual interface. This rides the same 5-second throttled refresh / `auto_refresh` toggle, and the manual Refresh also re-checks immediately. Only TCP is checked for now (UDP has no reliable remote info), and non-Windows platforms clearly state that process-level observation is unsupported.

**Interface layout.** The window opens at 1080×720 with a 1000×620 minimum, and tab content **tracks the window width**. `TabWidget`'s content pane is an `Expand::respect_intrinsic()` (it reports `shrink = 0`), so whenever the page's intrinsic width exceeds what the pane can offer, the compression never reaches the page and the surplus is clipped by the window edge; the page is therefore wrapped in `Expand::horizontal()` (intrinsic width counted as 0, `flex = 1`) to take the whole pane, with `MaxSize(1400)` only as a readability ceiling on ultrawide displays and `Shrinkable(min_width)` as the floor for very narrow windows. The nesting order matters: putting `MaxSize` *outside* `Expand` turns an open measurement into `Some(1400)` handed to `Expand`, which measured `TabPane w=1400` and pushed content straight out of the window. Each interface row has two lines: adapter name (capped at 260px — this column is compressed first, down to 120px and ellipsized) plus type/status badges with the "Set as default" button pinned to the right, then network name · gateway · link speed · ifIndex · description, which wraps at the real width. The list sits in `Expand` so it consumes the panel's remaining height (previously `ScrollArea` fell back to a fixed 200px with no height proposal, leaving most of the panel empty; the viewport is now 876×480 at 1080×720, card right edge 1060, button at x=899..1039). Regression tests: `every_tab_fits_the_smallest_window` checks all four tabs at 1080×720 / 1000×620 for content inside the window, `interfaces_card_tracks_window_width` checks the card really grows with the window (828 → 1428 from a 1000- to a 1600-wide window), and `interfaces_list_fills_panel_and_fits_window` checks the list fills the panel height, buttons stay inside and the card is not collapsed. `dump_real_interfaces_layout` (ignored; sizes via `WISHROUTE_DUMP_W/H`) prints the whole layout tree for this machine's real adapters. `wishroute gui --tab interfaces` also opens directly on a given view, which makes screenshots and automated checks possible.

Known limitations: IPv6 route management is not wired up yet (rejected with a typed error); wired vs wireless relies on `IfType`, so a few adapters such as Bluetooth PAN may still be labelled "Wired" (`PhysicalMediumType` would refine this); the UI blocks briefly while waiting for UAC.

## Privilege Elevation

Write operations (set default exit, add/remove/enable/disable rules) run as a normal user first; when the backend returns `PermissionDenied`, the entry layer elevates on demand — Windows shows a UAC confirmation dialog, Linux/macOS replays the plan via `sudo`. Results are returned via a JSON file, with exit codes consistent with step statuses; user cancellation or failure is never swallowed.

## Internationalization

**Built-in major languages** (embedded at compile time; CLI and GUI share `locales/<locale>/main.ftl`):

`zh-CN` (简体中文), `zh-TW` (繁體中文), `en-US` (English), `ja-JP` (日本語), `ko-KR` (한국어), `de-DE` (Deutsch), `fr-FR` (Français), `es-ES` (Español), `pt-BR` (Português), `ru-RU` (Русский), `it-IT` (Italiano), `ar-SA` (العربية).

**Custom languages (a `locales/` folder next to the executable)**: on startup the program scans the `locales/` folder beside the executable (override with the `WISHROUTE_LOCALES_DIR` environment variable). Two layouts are accepted:

- `locales/<locale>/main.ftl` (recommended; a folder may hold several `.ftl` files, merged in file-name order);
- `locales/<locale>.ftl` (single file).

`<locale>` is a BCP-47 tag such as `eo`, `pt-PT`, or `zh-Hant-TW`. Files/folders with syntax errors or non-locale names are ignored with a message on stderr and do not affect other languages. Discovered languages automatically appear in the GUI Settings language selector (shown with their endonym) and can be selected with `--lang <locale>` or the config file's `lang`. A custom locale with the same tag as a built-in one overrides it; keys it does not translate are filled from the built-in catalogue. Missing-key fallback order: current locale → `en-US` → `zh-CN` → the key itself.

To add a language: copy `locales/en-US/main.ftl` to `locales/<locale>/main.ftl` next to `wishroute.exe`, translate the text after `=` (keep keys and `{ $variable }` placeholders), and restart the app.

Language priority: `--lang` > `LANG`/`LC_ALL` > config file > default.

## License

MIT License

## Contributing

Issues and Pull Requests are welcome!
