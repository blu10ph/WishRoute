# WishRoute

随心路由 · 跨平台网络接口策略管理器

## 项目简介

WishRoute 是一个用 Rust 编写的网络接口策略管理工具，支持查看和管理计算机的网络接口及路由策略。项目采用分层模块化设计，核心层与平台无关；Windows / Linux / macOS 均提供原生后端，未集成平台时使用占位后端，并支持通过动态平台插件扩展后端。自带基于 Teksilo 的图形界面与用于测试的模拟后端。

## 功能特性

- **网络接口查看**: 列出系统所有网络接口、地址、运行状态及默认出口
- **默认出口切换**: 设置系统默认网络接口
- **目标路由策略**: 创建、修改、删除目标 IP/CIDR → 出口接口的策略路由规则
- **规则持久化与启停**: 规则可持久化到配置文件，支持启用/停用，系统中不再存在的规则标记为失效
- **多后端支持**: Windows (IP Helper)、Linux (rtnetlink)、macOS；动态平台插件 (`wishroute-plugin-<os>`) 经 ABI 版本与接口哈希校验后加载，校验失败则回退内置后端并如实上报
- **图形界面**: Teksilo GUI，包含总览 / 网络接口 / 路由规则 / 设置四个视图，界面语言与 CLI 共享
- **按需提权**: 读操作无需权限；写操作权限不足时触发系统提权（Windows UAC / Linux sudo），用户确认后执行，失败不吞掉
- **国际化**: 中文 (zh-CN) / 英文 (en-US)，CLI `--lang` 与 GUI 语言选择器共享并持久化
- **模拟后端**: 用于测试与演示的 MockBackend

## 快速开始

### 构建

```bash
cargo build --release
```

构建产物：`target/release/wishroute`（Windows 为 `wishroute.exe`）。

v0.1.0 已提供四平台预构建包（Windows / Linux / macOS Intel / macOS Apple Silicon），可在 [GitHub Releases](https://github.com/blu10ph/WishRoute/releases/tag/v0.1.0) 或 [Gitee 发行版](https://gitee.com/blu10ph/WishRoute/releases/tag/v0.1.0) 下载。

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

# 删除目标规则
wishroute rule-remove <规则 ID>

# 启动图形界面
wishroute gui

# 指定界面语言
wishroute --lang zh-CN status
```

完整子命令：`list`、`status`、`set-default`、`rule-add`、`rule-remove`、`rule-enable`、`rule-disable`、`rule-list`、`gui`，以及内部隐藏子命令 `elevated-run`（提权后的执行入口，不对外展示）。

## 配置

配置文件路径优先级：环境变量 `WISHROUTE_CONFIG` > 当前目录 `config.toml`。文件不存在时使用默认值，首次写入时自动创建。

配置示例 (`config.toml`)：

```toml
lang = "zh-CN"

[[rules]]
target = "10.0.0.0/8"
interface = "eth0"
metric = 100
enabled = true
```

- `lang`: 界面语言，CLI `--lang` 与 GUI 语言选择器共享并持久化。
- `rules`: 持久化规则层（用户意图），`enabled = true` 表示该规则应存在于系统路由表。

## 架构设计

```
src/
├── backend/          # 平台后端层
│   ├── contract.rs   # NetworkBackend trait 契约
│   ├── mock.rs       # 模拟后端（测试/演示）
│   ├── windows_backend.rs  # Windows 原生后端（IP Helper）
│   ├── windows_route.rs    # Windows 路由表读写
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

## 提权

写操作（设置默认出口、增删启停规则）先以普通用户执行；后端返回 `PermissionDenied` 时，入口层按需提权——Windows 弹出 UAC 确认对话框，Linux/macOS 通过 `sudo` 重放计划。结果以 JSON 文件回传，退出码与执行步骤状态一致；用户取消或失败均不吞掉错误。

## 国际化

支持 `zh-CN` 与 `en-US`，资源位于 `locales/`，CLI 与 GUI 共用 `.ftl` 文本。语言优先级：`--lang` > `LANG`/`LC_ALL` > 配置文件 > 默认值。

## 许可证

MIT License

## 贡献

欢迎提交 Issue 和 Pull Request。
