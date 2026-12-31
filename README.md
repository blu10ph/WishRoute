# WishRoute

[简体中文](README.md) | [English](README.en.md)

随心路由 · 跨平台网络接口策略管理器

## 项目简介

WishRoute 是一个用 Rust 编写的网络接口策略管理工具，支持查看和管理计算机的网络接口及路由策略。项目采用分层模块化设计，核心层与平台无关；Windows / Linux / macOS 均提供原生后端，未集成平台时使用占位后端，并支持通过动态平台插件扩展后端。自带基于 Teksilo 的图形界面与用于测试的模拟后端。

## 功能特性

- **网络接口查看**: 列出系统所有网络接口（类型、Wi‑Fi 网络名、IPv4 网关、ifIndex、链路速率）、运行状态及默认出口
- **默认出口切换**: 设置系统默认网络接口（Windows 通过接口跃点数实现，重连 / 重启后仍有效）
- **目标路由策略**: 创建、修改、删除目标 IP/CIDR → 出口接口的策略路由规则
- **规则持久化与启停**: 规则可持久化到配置文件，支持启用/停用，系统中不再存在的规则标记为失效，并可一键 `rule-apply` 重新下发
- **自动刷新**: GUI 每 5 秒重读网卡与路由（可关闭），插拔网线 / 重连 Wi‑Fi 后无需手动点刷新
- **多后端支持**: Windows (IP Helper)、Linux (rtnetlink)、macOS；动态平台插件 (`wishroute-plugin-<os>`) 经 ABI 版本与接口哈希校验后加载，校验失败则回退内置后端并如实上报
- **图形界面**: Teksilo GUI，包含总览 / 网络接口 / 路由规则 / 设置四个视图，界面语言与 CLI 共享
- **按需提权**: 读操作无需权限；写操作权限不足时触发系统提权（Windows UAC / Linux sudo），用户确认后执行，失败不吞掉
- **国际化**: 内置 12 种主要语言（中 / 英 / 日 / 韩 / 德 / 法 / 西 / 葡 / 俄 / 意 / 阿拉伯 / 繁体中文），并支持 exe 同级 `locales/` 目录自定义语言；CLI `--lang` 与 GUI 语言选择器共享并持久化
- **模拟后端**: 用于测试与演示的 MockBackend

## 快速开始

### 构建

```bash
cargo build --release
```

构建产物：`target/release/wishroute`（Windows 为 `wishroute.exe`）。

v0.1.1 提供四平台预构建包（Windows / Linux / macOS Intel / macOS Apple Silicon），可在 [GitHub Releases](https://github.com/blu10ph/WishRoute/releases/tag/v0.1.1) 或 [Gitee 发行版](https://gitee.com/blu10ph/WishRoute/releases/tag/v0.1.1) 下载；上一版见 [v0.1.0](https://github.com/blu10ph/WishRoute/releases/tag/v0.1.0)。

### 常用命令

```bash
# 查看帮助
wishroute --help

# 查看所有网络接口与默认出口
wishroute list

# 查看默认接口和目标规则（--json 输出可供脚本消费）
wishroute status
wishroute status --json

# 切换默认出口
wishroute set-default "Wi-Fi"

# 添加目标路由规则（--save 持久化到配置文件）
wishroute rule-add 10.0.0.0/8 eth0 --metric 100 --save

# 列出持久化规则及其在系统中的状态
wishroute rule-list

# 启用 / 停用一条持久化规则
wishroute rule-enable 10.0.0.0/8
wishroute rule-disable 10.0.0.0/8

# 重新下发“配置里已启用、系统路由表中缺失”的规则（重连 / 重启后用）
wishroute rule-apply

# 查看全部接口（含 NDIS 驱动过滤器绑定）
wishroute --verbose list

# 删除目标规则
wishroute rule-remove <规则 ID>

# 启动图形界面（直接双击 exe，或不带子命令运行 wishroute，也会默认打开总览页）
wishroute gui

# 启动后直接停在指定视图（overview / interfaces / rules / settings）
wishroute gui --tab interfaces

# 指定界面语言
wishroute --lang zh-CN status
```

完整子命令：`list`、`status`、`set-default`、`rule-add`、`rule-remove`、`rule-enable`、`rule-disable`、`rule-apply`、`rule-list`、`gui`，以及内部隐藏子命令 `elevated-run`（提权后的执行入口，不对外展示）。

## 配置

配置文件路径优先级：环境变量 `WISHROUTE_CONFIG` > 当前目录 `config.toml`。文件不存在时使用默认值，首次写入时自动创建。

配置示例 (`config.toml`)：

```toml
lang = "zh-CN"
auto_refresh = true

[[rules]]
target = "10.0.0.0/8"
interface = "eth0"
metric = 100
enabled = true
```

- `lang`: 界面语言，CLI `--lang` 与 GUI 语言选择器共享并持久化。
- `auto_refresh`: GUI 是否每 5 秒自动重新读取网卡与路由，缺省为 `true`；旧配置文件没有该字段时按开启处理。
- `rules`: 持久化规则层（用户意图），`enabled = true` 表示该规则应存在于系统路由表。

## 架构设计

```
src/
├── backend/          # 平台后端层
│   ├── contract.rs   # NetworkBackend trait 契约
│   ├── mock.rs       # 模拟后端（测试/演示）
│   ├── windows_backend.rs  # Windows 原生后端（IP Helper）
│   ├── windows_route.rs    # Windows 路由表 / 接口跃点数读写
│   ├── windows_wlan.rs     # Windows Wi-Fi 网络名（SSID / 配置文件名）
│   ├── self_inspect.rs     # Windows 网络信息自检
│   ├── linux_backend.rs    # Linux 原生后端（rtnetlink）
│   ├── linux_route.rs      # Linux 路由解析
│   ├── macos_backend.rs    # macOS 原生后端
│   └── macos_parse.rs      # macOS 接口索引解析（纯函数，可跨平台测试）
├── cli/              # clap 命令行接口
├── config/           # 配置管理（config.toml / WISHROUTE_CONFIG）
├── elevation/        # 按需提权 Broker（Windows runas / Linux sudo）
├── error/            # 类型化错误与 ErrorCode
├── gui/              # Teksilo 图形界面（mod.rs, views.rs）
├── i18n/             # 国际化（fluent .ftl 资源）
├── model.rs          # 数据模型（接口、规则、计划、执行报告）
├── plugin/           # 动态平台插件加载器
└── main.rs           # 程序入口
lib.rs                # CoreService 核心服务
```

核心分层：`backend` 平台契约与实现 → `model` 规则与接口模型 → `cli` / GUI 入口适配器，共享 `CoreService`、错误码与 i18n → `elevation` 按需提权 Broker。核心层不含平台条件编译，平台差异收敛于后端模块。详细设计见 `docs/` 下的设计文档与 UI 重设计原型。

## 技术栈

- **语言**: Rust (edition 2024)
- **目标平台**: Windows / Linux / macOS
- **GUI 框架**: Teksilo (Fluent 主题)
- **依赖**:
  - `clap` - 命令行参数解析
  - `serde` / `serde_json` - 序列化
  - `ipnet` - IP/CIDR 处理
  - `thiserror` - 错误处理
  - `toml` - 配置文件
  - `fluent-bundle` / `unic-langid` - 国际化
  - `libloading` - 动态平台插件加载
  - `teksilo` - 图形界面
  - `windows-sys` - Windows API（仅 Windows）
  - `libc` - Linux / macOS

## 仓库地址

项目同时托管在两个平台，内容保持一致：

| 平台 | 地址 |
|---|---|
| Gitee | `https://gitee.com/blu10ph/WishRoute.git` |
| GitHub | `https://github.com/blu10ph/WishRoute.git` |

`git push` 会**同时推送到两个平台**，无需分别操作。

## 构建要求

- Rust 1.70+
- Windows: Windows SDK（原生后端）
- Linux / macOS: libc（rtnetlink / 接口索引）

## 平台插件

插件文件 `wishroute-plugin-<os>` (`.dll` / `.so` / `.dylib`) 放在插件目录（环境变量 `WISHROUTE_PLUGIN_DIR`，默认可执行文件同级的 `plugins/`）。加载器校验 `wishroute_plugin_abi_version` 与接口面 `wishroute.backend.v1.ipv4-routes`；不匹配即拒绝加载并回退内置后端，拒绝原因如实写入 stderr，不静默降级。

## Windows：默认出口与网卡识别

**默认出口用接口跃点数实现。** Windows 选默认出口比较的是 `接口跃点数 + 路由 metric 偏移`，而 DHCP / 自动跃点数会在链路变化时重新发布各接口自己的 `0.0.0.0/0` 路由。因此只改一条默认路由行既不可靠也不合法：`SetIpForwardEntry2` 要求 `DestinationPrefix` 与 `NextHop` 必须匹配“指定接口上”的既有路由，并且行的 `InterfaceLuid` 优先于 `InterfaceIndex`（沿用旧接口的 LUID 会把写入打到旧接口上）。WishRoute 改为写目标接口的 IPv4 跃点数（等价于 `netsh interface ipv4 set interface <adapter> metric=N`，同时关闭该接口的自动跃点数，否则系统会按链路速度改回去），再读回“有效跃点数最优的默认路由是否落在目标接口”确认收敛，未收敛或中途失败就按快照还原被改动的跃点数。跃点数属于接口配置，改动在重连与重启后仍然有效。

**默认出口 = 默认路由 `0.0.0.0/0`。** 切换默认出口只改变默认路由的优先级，不会删除其它网卡的系统直连（on-link）路由；同网段的局域网流量仍然直接走对应接口。WishRoute 把这些直连网段纳入选路模型：最长前缀匹配时直连网段会先于宽泛规则和默认路由命中。总览拓扑的中列会列出各接口的系统直连网段，接口详情显示所属网段；会被更具体直连网段抢先覆盖的规则在规则卡片、规则列表、详情面板以及 CLI `rule-add` / `rule-list` 中都会给出提示。

查看与手工回退：

```powershell
netsh interface ipv4 show interface                  # 各接口当前跃点数
netsh interface ipv4 set interface "以太网" metric=25  # 手工改回
netsh interface ipv4 set interface "WLAN" metric=35
```

**网卡识别。** 枚举带 `GAA_FLAG_INCLUDE_ALL_INTERFACES`：不设该 flag 时 Windows 只返回“已绑定地址”的适配器，正在连接 / 已断开 / 还没拿到 IP 的网卡会整条不出现（即“连了 Wi‑Fi 但列表里只有一块以太网”）；同时缓冲区不足时按官方建议重试而不是整体失败。`IfOperStatusDormant` 显示为“就绪中”而非“已断开”。列表按“当前默认 → 可承接默认 → 其它已启用 → 已断开”排序，每行显示本地化类型（Wi‑Fi / 有线 / 隧道 / 虚拟网卡 / 蜂窝 / 拨号）、Wi‑Fi 的网络名（SSID，来自 `wlanapi`）、IPv4 网关、ifIndex 与链路速率；「设为默认」的可点性与后端前置条件共用同一判定（链路就绪 + 有 IPv4 网关），不可用时直接写明原因。

**驱动过滤器绑定。** 开启上述 flag 后系统还会返回 NDIS 轻量过滤器绑定（形如 `网卡-WFP Native MAC Layer LightWeight Filter-0000`，实测一台机器 50 条）。它们不是可操作网卡，界面默认收起并在计数里说明；CLI 默认同样跳过，`--verbose list` 查看全部，数据里以 `kind = "binding"` 标记。识别依据是结构特征（描述以 `-0000` 结尾且存在“父网卡描述 + `-`”前缀），不靠名字猜。

**规则是活动路由。** `CreateIpForwardEntry2` 写入的目标路由只进活动路由表，接口断开重连或系统重启后会被清除，而配置里的规则仍代表用户意图。GUI 的「重新下发失效规则」与 CLI 的 `rule-apply` 负责补齐缺失条目；已启用但系统中不存在的规则标记为“失效”。

**状态刷新。** GUI 每 5 秒自动重读（设置页可关闭，写入 `auto_refresh`）；读取失败时列表保留上次内容并显式提示“刷新失败……可能是过期数据”，不会静默停在旧状态。

**联网程序核对（总览左列）。** 每次刷新同时枚举活动 TCP 连接（Windows：`GetExtendedTcpTable` 带 owning PID，进程名来自 `QueryFullProcessImageNameW`），按「远端地址最长前缀匹配」在目标规则与各接口的系统直连网段之间选出命中项（更具体者优先），未命中任何规则或直连网段时才归到默认路由，再用连接的**实际本地地址**对应到接口，判断实际出口是否等于命中项指定接口；本地地址匹配不到网卡时退回 `GetBestInterfaceEx` 路由查询，仍无法确认则标为待确认而不是“已按规则”。左列按进程聚合显示连接数与核对结果（偏离规则标红，卡片与规则的连线同样标红或红色虚线；命中系统直连网段且实际出口一致时显示为局域网直连并连向对应网段），点击程序可在详情面板看到逐条连接：远端、规则或直连网段、期望接口与实际接口。自动刷新走同一套 5 秒节流 / `auto_refresh` 开关，手动「刷新全部」也会立即重测。当前只核对 TCP（UDP 无可靠远端信息），非 Windows 平台暂不支持进程级观测并在界面明确说明。

**界面布局。** 窗口默认 1080×720、最小 1000×620。页签内容**跟随窗口宽度伸缩**：`TabWidget` 的内容面板是 `Expand::respect_intrinsic()`（上报 `shrink = 0`），只要页面固有宽度大于面板能给宽度，压缩就传不进来、多出的部分被窗口右边缘裁掉；所以页面外层用 `Expand::horizontal()`（固有宽度按 0 计、`flex = 1`）吃满面板，`MaxSize(1400)` 只作超宽显示器下的可读性上限，`Shrinkable(min_width)` 兜住极窄窗口。注意顺序不能反：`MaxSize` 套在 `Expand` 外面会把开放测量变成 `Some(1400)` 交给 `Expand`，实测 `TabPane w=1400` 直接顶出窗口。接口行两排式：上排「接口名（上限 260px，空间不足先压缩这一列，最低 120px，超出显示省略号）+ 类型 / 状态徽章 + 行尾「设为默认」按钮」，下排「网络名 · 网关 · 速率 · ifIndex · 描述」按真实宽度自动换行。列表区用 `Expand` 吃满面板剩余高度——此前 `ScrollArea` 拿不到高度提议时回退成固定 200px，可视区域远小于面板高度（现在 1080×720 下视口 876×480，卡片右边缘 1060、按钮 x=899..1039）。回归测试：`every_tab_fits_the_smallest_window` 检查四个页签在 1080×720 / 1000×620 下无内容越界，`interfaces_card_tracks_window_width` 检查卡片确实随窗口变宽（1000→828、1600→1428），`interfaces_list_fills_panel_and_fits_window` 检查列表吃满面板高度、按钮不越界、卡片不被压扁；`dump_real_interfaces_layout`（`#[ignore]`，可用 `WISHROUTE_DUMP_W/H` 改尺寸）用本机真实网卡打印整棵布局树。另外 `wishroute gui --tab interfaces` 可直接停在指定视图，便于截图与自动化核对。

已知限制：IPv6 路由管理尚未接入（以类型化错误拒绝）；有线 / 无线判定基于 `IfType`，蓝牙 PAN 等少数适配器可能仍显示为“有线”（可结合 `PhysicalMediumType` 进一步区分）；提权等待 UAC 期间界面会短暂阻塞。

## 提权

写操作（设置默认出口、增删启停规则）先以普通用户执行；后端返回 `PermissionDenied` 时，入口层按需提权——Windows 弹出 UAC 确认对话框，Linux/macOS 通过 `sudo` 重放计划。结果以 JSON 文件回传，退出码与执行步骤状态一致；用户取消或失败均不吞掉错误。

## 国际化

**内置主要语言**（编译期嵌入，CLI 与 GUI 共用 `locales/<locale>/main.ftl`）：

`zh-CN`（简体中文）、`zh-TW`（繁體中文）、`en-US`（English）、`ja-JP`（日本語）、`ko-KR`（한국어）、`de-DE`（Deutsch）、`fr-FR`（Français）、`es-ES`（Español）、`pt-BR`（Português）、`ru-RU`（Русский）、`it-IT`（Italiano）、`ar-SA`（العربية）。

**自定义语言（exe 同级 `locales/` 目录）**：程序启动时扫描可执行文件旁边的 `locales/` 目录（可用环境变量 `WISHROUTE_LOCALES_DIR` 覆盖），支持两种布局：

- `locales/<locale>/main.ftl`：推荐，目录内可放多个 `.ftl` 文件，按文件名排序合并；
- `locales/<locale>.ftl`：单文件。

`<locale>` 是 BCP-47 标签（如 `eo`、`pt-PT`、`zh-Hant-TW`）。语法错误或非语言标签的文件/目录会被忽略并在 stderr 说明原因，不影响其它语言。扫描到的语言自动出现在 GUI 设置页的语言选择器（显示本地语言名），也可用 `--lang <locale>` 或配置文件 `lang` 指定；与内置同名的语言覆盖内置翻译，未翻译的键自动用内置内容补齐。缺键回退顺序：当前语言 → `en-US` → `zh-CN` → 键名。

新增一种语言：把 `locales/en-US/main.ftl` 复制到 `wishroute.exe` 同级的 `locales/<locale>/main.ftl`，翻译等号右侧文本（保留键名与 `{ $变量 }` 占位符），重启程序即可。

语言优先级：`--lang` > `LANG`/`LC_ALL` > 配置文件 > 默认值。

## 许可证

MIT License

## 贡献

欢迎提交 Issue 和 Pull Request。
