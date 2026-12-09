# WishRoute

Network Interface Policy Manager

## Project Introduction

WishRoute is a network interface policy management tool written in Rust, supporting viewing and managing computer network interfaces and routing policies. The project adopts a layered modular design: the core layer is platform-agnostic, with native backends for Windows / Linux / macOS, and a placeholder backend for platforms without an integrated implementation. Platform backends can also be extended via dynamic plugins. It ships with a Teksilo-based graphical user interface and a mock backend for testing.

## Features

- **Network Interface View**: List all system network interfaces, addresses, states, and the default exit interface
- **Default Exit Switching**: Set the system default network interface
- **Target Routing Policies**: Create, modify, and delete target IP/CIDR → exit interface policy routing rules
- **Rule Persistence and Enable/Disable**: Rules can be persisted to the config file, support enable/disable, and rules no longer present in the system are marked stale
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

# Delete a target rule
wishroute rule-remove <rule ID>

# Launch the graphical user interface
wishroute gui

# Specify the interface language
wishroute --lang en-US status
```

Subcommands: `list`, `status`, `set-default`, `rule-add`, `rule-remove`, `rule-enable`, `rule-disable`, `rule-list`, `gui`, plus the hidden internal subcommand `elevated-run` (elevated execution entry point, not exposed).

## Configuration

Config file path priority: environment variable `WISHROUTE_CONFIG` > `config.toml` in the current directory. Defaults are used when the file is missing, and it is created on first write.

Configuration example (`config.toml`):

```toml
lang = "en-US"

[[rules]]
target = "10.0.0.0/8"
interface = "eth0"
metric = 100
enabled = true
```

- `lang`: Interface language, shared and persisted between CLI `--lang` and the GUI language selector.
- `rules`: The persisted rule layer (user intent); `enabled = true` means the rule should exist in the system routing table.

## Architecture

```
src/
├── backend/          # Platform backend layer
│   ├── contract.rs   # NetworkBackend trait contract
│   ├── mock.rs       # Mock backend (testing/demo)
│   ├── windows_backend.rs  # Windows native backend (IP Helper)
│   ├── windows_route.rs    # Windows routing table read/write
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

## Repositories and Release Process

The project is hosted on both Gitee and GitHub, with identical content:

| Platform | URL | Role |
|---|---|---|
| Gitee | `https://gitee.com/blu10ph/WishRoute.git` | Primary repository; `fetch`/`pull` goes here (fast from China) |
| GitHub | `https://github.com/blu10ph/WishRoute.git` | Actual build runner for the three platforms (macOS runners are GitHub-only) |

A regular `git push` pushes to **both platforms** (locally, `origin` fetches from Gitee and pushes to GitHub + Gitee):

```bash
git remote set-url --add --push origin ssh://git@ssh.github.com:443/blu10ph/WishRoute.git
git remote set-url --add --push origin https://gitee.com/blu10ph/WishRoute.git
```

> GitHub is reached over SSH port 443 (`ssh.github.com:443`): plain HTTPS to `github.com` is unstable from this network, while SSH 443 is reliable.
> It uses a dedicated ed25519 key `~/.ssh/wishroute_ed25519`, bound at repository level so the global SSH config stays untouched:
> `git config core.sshCommand "ssh -i C:/Users/blu10ph/.ssh/wishroute_ed25519"`

### Automated Build Pipelines

Two workflows live in `.github/workflows/`:

| Workflow | Trigger | Purpose |
|---|---|---|
| `ci.yml` | push to master (docs-only changes ignored) / PR | Build + test check across four targets |
| `release.yml` | pushing a `v*` tag | Four-target release build → package → publish GitHub Release → sync to Gitee Releases |

Build targets: `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `aarch64-apple-darwin` (Apple Silicon), `x86_64-apple-darwin` (Intel, cross-compiled).
Artifacts are named `wishroute-<version>-<target>.<tar.gz|zip>` (zip on Windows, tar.gz elsewhere).

### Release Steps

```bash
# 1. Update the version in Cargo.toml
# 2. Commit, push, and wait for CI to go green
git add -A && git commit -m "release: v0.2.0" && git push

# 3. Tag to trigger release.yml
git tag -a v0.2.0 -m "v0.2.0" && git push origin v0.2.0
```

After tagging: four platforms build in parallel (~20-30 min) → packages → GitHub Release is created with the artifacts → a matching Gitee release is created and the same artifacts are uploaded.

Gitee syncing requires a `GITEE_TOKEN` secret in the GitHub repository (Settings → Secrets and variables → Actions): a Gitee personal access token with the `projects` permission.

> Secrets are snapshotted **when the run starts**: a token added while a run is already in progress only takes effect after re-running that run.
> Manual fallback steps for the rare case where the GitHub runner hangs while calling the Gitee API are documented in [`docs/发布流程.md`](docs/发布流程.md).

## Build Requirements

- Rust 1.70+
- Windows: Windows SDK (native backend)
- Linux / macOS: libc (rtnetlink / interface index)

## Platform Plugins

Plugin file `wishroute-plugin-<os>` (`.dll` / `.so` / `.dylib`) goes into the plugin directory (env var `WISHROUTE_PLUGIN_DIR`, default `plugins/` next to the executable). The loader validates `wishroute_plugin_abi_version` and the interface surface `wishroute.backend.v1.ipv4-routes`; mismatches are rejected and the built-in backend is used, with the reason written to stderr — no silent degradation.

## Privilege Elevation

Write operations (set default exit, add/remove/enable/disable rules) run as a normal user first; when the backend returns `PermissionDenied`, the entry layer elevates on demand — Windows shows a UAC confirmation dialog, Linux/macOS replays the plan via `sudo`. Results are returned via a JSON file, with exit codes consistent with step statuses; user cancellation or failure is never swallowed.

## Internationalization

Supports `zh-CN` and `en-US`, resources under `locales/`, shared `.ftl` texts between CLI and GUI. Language priority: `--lang` > `LANG`/`LC_ALL` > config file > default.

## License

MIT License

## Contributing

Issues and Pull Requests are welcome!
