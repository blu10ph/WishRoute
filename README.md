# WishRoute

网络接口策略管理器 (Network Interface Policy Manager)

## 项目简介

WishRoute 是一个用 Rust 编写的网络接口策略管理工具，支持查看和管理计算机的网络接口及路由策略。该项目采用模块化设计，提供多种后端实现，包括 Windows 原生后端和用于测试的模拟后端。

## 功能特性

- **网络接口查看**: 列出系统所有网络接口及其详细信息
- **策略管理**: 支持创建、修改和管理网络接口的路由策略
- **多后端支持**: 
  - Windows 原生后端 (需要 Windows 平台)
  - 模拟后端 (用于测试和演示)
- **国际化支持**: 支持英文 (en-US) 和中文 (zh-CN)
- **权限提升**: 支持 Windows 平台的管理员权限提升

## 架构设计

```
src/
├── backend/          # 后端实现
│   ├── contract.rs   # 网络后端 trait 定义
│   ├── mock.rs       # 模拟后端实现
│   ├── windows_backend.rs  # Windows 原生后端
│   └── self_inspect.rs     # Windows 网络信息自检
├── cli/              # 命令行接口
├── config/           # 配置管理
├── elevation/        # 权限提升
├── error/            # 错误类型定义
├── i18n/             # 国际化
├── model.rs          # 数据模型
└── lib.rs            # 核心服务
```

## 技术栈

- **语言**: Rust
- **目标平台**: Windows (主要), 支持跨平台后端接口
- **依赖**: 
  - `clap` - 命令行参数解析
  - `serde` - 序列化/反序列化
  - `thiserror` - 错误处理
  - `fluent-rs` - 国际化

## 构建要求

- Rust 1.70+
- Windows SDK (用于 Windows 后端)

## 安装

```bash
cargo build --release
```

## 使用方法

```bash
# 查看帮助信息
wishroute --help

# 查看网络接口状态
wishroute status

# 应用策略
wishroute apply <策略文件>
```

## 配置

配置文件默认位于用户配置目录:
- Windows: `%APPDATA%\WishRoute\config.json`

## 许可证

MIT License

## 贡献

欢迎提交 Issue 和 Pull Request！