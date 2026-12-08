# WishRoute

Network Interface Policy Manager

## Project Introduction

WishRoute is a network interface policy management tool written in Rust, supporting the viewing and management of computer network interfaces and routing policies. The project adopts a modular design and provides multiple backend implementations, including a Windows native backend and a mock backend for testing.

## Features

- **Network Interface View**: List all system network interfaces and their detailed information
- **Policy Management**: Supports creating, modifying, and managing network interface routing policies
- **Multi-backend Support**: 
  - Windows Native Backend (Requires Windows platform)
  - Mock Backend (For testing and demonstration)
- **Internationalization Support**: Supports English (en-US) and Chinese (zh-CN)
- **Privilege Elevation**: Supports administrator privilege elevation on Windows platforms

## Architecture Design

```
src/
├── backend/          # Backend implementations
│   ├── contract.rs   # Network backend trait definition
│   ├── mock.rs       # Mock backend implementation
│   ├── windows_backend.rs  # Windows native backend
│   └── self_inspect.rs     # Windows network info self-inspection
├── cli/              # Command Line Interface
├── config/           # Configuration management
├── elevation/        # Privilege elevation
├── error/            # Error type definitions
├── i18n/             # Internationalization
├── model.rs          # Data models
└── lib.rs            # Core service
```

## Tech Stack

- **Language**: Rust
- **Target Platform**: Windows (Primary), supports cross-platform backend interfaces
- **Dependencies**: 
  - `clap` - Command line argument parsing
  - `serde` - Serialization/Deserialization
  - `thiserror` - Error handling
  - `fluent-rs` - Internationalization

## Build Requirements

- Rust 1.70+
- Windows SDK (Required for Windows backend)

## Installation

```bash
cargo build --release
```

## Usage

```bash
# View help information
wishroute --help

# View network interface status
wishroute status

# Apply policy
wishroute apply <policy_file>
```

## Configuration

The configuration file is located in the user configuration directory by default:
- Windows: `%APPDATA%\WishRoute\config.json`

## License

MIT License

## Contributing

Issues and Pull Requests are welcome!