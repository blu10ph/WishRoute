//! 核心层错误类型：与 UI 无关，CLI 与 GUI 共享同一套错误码。
//!
//! 错误本身不携带本地化文本；入口层根据 [`ErrorCode`] 从 Fluent 资源
//! 查出当前 locale 的消息，错误内部数据通过 [`BackendError::detail`] 提供。

use thiserror::Error;

/// 后端 / 核心层统一错误。
#[derive(Debug, Error)]
pub enum BackendError {
    #[error("permission denied")]
    PermissionDenied,

    #[error("unsupported operation: {0}")]
    UnsupportedOperation(String),

    #[error("interface not found: {0}")]
    InterfaceNotFound(String),

    #[error("invalid target: {0}")]
    InvalidTarget(String),

    #[error("rule not found: {0}")]
    RuleNotFound(String),

    #[error("execution failed: {0}")]
    ExecutionFailed(String),

    #[error("non convergent: {0}")]
    NonConvergent(String),

    #[error("plugin load failed: {0}")]
    PluginLoadFailed(String),

    #[error("abi mismatch: {0}")]
    AbiMismatch(String),

    #[error("config error: {0}")]
    ConfigError(String),

    #[error("elevation cancelled by user")]
    ElevationCancelled,

    #[error("elevation failed: {0}")]
    ElevationFailed(String),

    #[error("unknown error: {0}")]
    Unknown(String),
}

impl BackendError {
    /// 错误携带的内部数据（用于 i18n 参数插值）。
    pub fn detail(&self) -> String {
        match self {
            BackendError::PermissionDenied | BackendError::ElevationCancelled => String::new(),
            BackendError::UnsupportedOperation(s)
            | BackendError::InterfaceNotFound(s)
            | BackendError::InvalidTarget(s)
            | BackendError::RuleNotFound(s)
            | BackendError::ExecutionFailed(s)
            | BackendError::NonConvergent(s)
            | BackendError::PluginLoadFailed(s)
            | BackendError::AbiMismatch(s)
            | BackendError::ConfigError(s)
            | BackendError::ElevationFailed(s)
            | BackendError::Unknown(s) => s.clone(),
        }
    }
}

/// 错误码：用于与 Fluent 资源查表，得到当前 locale 下的可读消息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    PermissionDenied,
    UnsupportedOperation,
    InterfaceNotFound,
    InvalidTarget,
    RuleNotFound,
    ExecutionFailed,
    NonConvergent,
    PluginLoadFailed,
    AbiMismatch,
    ConfigError,
    ElevationCancelled,
    ElevationFailed,
    Unknown,
}

impl ErrorCode {
    /// 该错误码对应的 Fluent 资源键。
    pub fn key(&self) -> &'static str {
        match self {
            ErrorCode::PermissionDenied => "error-permission-denied",
            ErrorCode::UnsupportedOperation => "error-unsupported-operation",
            ErrorCode::InterfaceNotFound => "error-interface-not-found",
            ErrorCode::InvalidTarget => "error-invalid-target",
            ErrorCode::RuleNotFound => "error-rule-not-found",
            ErrorCode::ExecutionFailed => "error-execution-failed",
            ErrorCode::NonConvergent => "error-non-convergent",
            ErrorCode::PluginLoadFailed => "error-plugin-load-failed",
            ErrorCode::AbiMismatch => "error-abi-mismatch",
            ErrorCode::ConfigError => "error-config-error",
            ErrorCode::ElevationCancelled => "error-elevation-cancelled",
            ErrorCode::ElevationFailed => "error-elevation-failed",
            ErrorCode::Unknown => "error-unknown",
        }
    }
}

impl From<&BackendError> for ErrorCode {
    fn from(e: &BackendError) -> Self {
        match e {
            BackendError::PermissionDenied => ErrorCode::PermissionDenied,
            BackendError::UnsupportedOperation(_) => ErrorCode::UnsupportedOperation,
            BackendError::InterfaceNotFound(_) => ErrorCode::InterfaceNotFound,
            BackendError::InvalidTarget(_) => ErrorCode::InvalidTarget,
            BackendError::RuleNotFound(_) => ErrorCode::RuleNotFound,
            BackendError::ExecutionFailed(_) => ErrorCode::ExecutionFailed,
            BackendError::NonConvergent(_) => ErrorCode::NonConvergent,
            BackendError::PluginLoadFailed(_) => ErrorCode::PluginLoadFailed,
            BackendError::AbiMismatch(_) => ErrorCode::AbiMismatch,
            BackendError::ConfigError(_) => ErrorCode::ConfigError,
            BackendError::ElevationCancelled => ErrorCode::ElevationCancelled,
            BackendError::ElevationFailed(_) => ErrorCode::ElevationFailed,
            BackendError::Unknown(_) => ErrorCode::Unknown,
        }
    }
}

impl From<BackendError> for ErrorCode {
    fn from(e: BackendError) -> Self {
        ErrorCode::from(&e)
    }
}
