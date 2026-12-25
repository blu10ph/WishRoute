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
- **Internationalization**: Chinese (zh-CN) / English (en-US); CLI `--lang` and the GUI language selector share and persist the configuration
- **Mock Backend**: MockBackend for testing and demonstration

## Quick Start

### Build

```bash
cargo build --release
```

Build artifact: `target/release/wishroute` (`wishroute.exe` on Windows).

Prebuilt v0.1.0 packages for four platforms (Windows, Linux, macOS Intel, macOS Apple Silicon) are available from [GitHub Releases](https://github.com/blu10ph/WishRoute/releases/tag/v0.1.0) or [Gitee Releases](https://gitee.com/blu10ph/WishRoute/releases/tag/v0.1.0).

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

# Launch the graphical user interface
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

**Interface layout.** The window opens at 1080×720 with a 1000×620 minimum. `TabWidget`'s content pane is an `Expand::respect_intrinsic()` (`Expand` reports `shrink = 0`), so narrowing the window never propagates into the page — the pane is exactly as wide as the page's intrinsic width, which is why the content bounds itself instead: pages cap at 588px, interface rows at 540px, the adapter-name column at 260px (it is the first thing compressed, down to 120px, ellipsized beyond that), badges follow it, and the action buttons stay pinned to the right edge of the row; the second line — network name · gateway · link speed · ifIndex · description — wraps when it exceeds the row rather than being clipped by the window edge. The list is wrapped in `Expand` so it consumes the panel's remaining height (previously `ScrollArea` fell back to a fixed 200px when it received no height proposal, leaving most of the panel empty; the viewport is now ~480px in a 1080×720 window). The `every_tab_fits_the_smallest_window` regression test checks all four tabs at 1080×720 / 864×576 / 800×496 for content that stays inside the window.

Known limitations: IPv6 route management is not wired up yet (rejected with a typed error); wired vs wireless relies on `IfType`, so a few adapters such as Bluetooth PAN may still be labelled "Wired" (`PhysicalMediumType` would refine this); the UI blocks briefly while waiting for UAC.

## Privilege Elevation

Write operations (set default exit, add/remove/enable/disable rules) run as a normal user first; when the backend returns `PermissionDenied`, the entry layer elevates on demand — Windows shows a UAC confirmation dialog, Linux/macOS replays the plan via `sudo`. Results are returned via a JSON file, with exit codes consistent with step statuses; user cancellation or failure is never swallowed.

## Internationalization

Supports `zh-CN` and `en-US`, resources under `locales/`, shared `.ftl` texts between CLI and GUI. Language priority: `--lang` > `LANG`/`LC_ALL` > config file > default.

## License

MIT License

## Contributing

Issues and Pull Requests are welcome!
