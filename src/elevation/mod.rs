//! 提权抽象：按需提权，GUI 走图形授权（pkexec / UAC / osascript），CLI 走 sudo。
//!
//! 读取操作不需要提权；只有写操作返回 [`BackendError::PermissionDenied`]
//! 时，入口层才调用 [`PrivilegeBroker`] 触发提权流程（设计文档 §7）。

use crate::error::BackendError;
use crate::i18n::tr;

/// 提权模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationMode {
    /// GUI 图形授权（pkexec / UAC / osascript）。
    Gui,
    /// 终端模式（sudo）。
    Cli,
}

/// 提权 Broker：按需触发，进程内不做常驻提权。
#[derive(Debug, Clone, Copy, Default)]
pub struct PrivilegeBroker;

impl PrivilegeBroker {
    /// 判断错误是否需要提权。
    pub fn needs_elevation(error: &BackendError) -> bool {
        matches!(error, BackendError::PermissionDenied)
    }

    /// 触发提权流程。
    ///
    /// 当前阶段（写路径尚未接入各平台原生实现）只输出本地化提示并返回
    /// 原错误；Phase 2 接入 privesc 辅助进程后，在此完成最小化辅助进程
    /// 的拉起与参数安全传递。
    pub fn elevate(&self, mode: ElevationMode) -> Result<(), BackendError> {
        match mode {
            ElevationMode::Gui => {
                eprintln!("{}", tr("gui-elevation-required"));
            }
            ElevationMode::Cli => {
                eprintln!("{}", tr("cli-elevation-sudo"));
            }
        }
        Err(BackendError::PermissionDenied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_permission_denied_needs_elevation() {
        assert!(PrivilegeBroker::needs_elevation(&BackendError::PermissionDenied));
        assert!(!PrivilegeBroker::needs_elevation(&BackendError::InterfaceNotFound(
            "eth0".into()
        )));
    }
}
