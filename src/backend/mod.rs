//! 平台插件层：核心层在此选择当前平台的后端实现。

#[cfg(windows)]
pub mod self_inspect;
pub mod contract;
pub mod mock;

#[cfg(windows)]
pub mod windows_backend;

#[cfg(windows)]
pub mod windows_route;

pub use contract::NetworkBackend;
pub use mock::{MockBackend, MockFault};

use crate::error::BackendError;

/// 平台默认后端工厂。
///
/// - Windows：只读自检后端（写路径 Phase 2 接入）。
/// - Linux / macOS：后端尚未集成（Phase 0 Linux / Phase 3 macOS），
///   返回 `NotImplementedBackend`，以类型化错误拒绝全部操作。
pub fn platform_default_backend() -> Box<dyn NetworkBackend> {
    #[cfg(windows)]
    {
        Box::new(windows_backend::WindowsBackend::new())
    }
    #[cfg(not(windows))]
    {
        Box::new(NotImplementedBackend::new())
    }
}

/// 尚未集成平台后端时的占位实现：全部操作以类型化错误拒绝。
#[derive(Debug, Default)]
pub struct NotImplementedBackend;

impl NotImplementedBackend {
    pub fn new() -> Self {
        Self
    }
}

impl NetworkBackend for NotImplementedBackend {
    fn capabilities(&self) -> crate::model::Capabilities {
        crate::model::Capabilities {
            platform: "unimplemented".into(),
            ..Default::default()
        }
    }

    fn inspect(&self) -> Result<crate::model::NetworkSnapshot, BackendError> {
        Err(BackendError::UnsupportedOperation(
            "no platform backend integrated on this platform yet".into(),
        ))
    }

    fn execute(&self, plan: &crate::model::MutationPlan) -> Result<crate::model::ExecutionReport, BackendError> {
        let results = plan
            .steps
            .iter()
            .enumerate()
            .map(|(idx, _)| crate::model::StepResult::Rejected {
                step_index: idx,
                reason: "no platform backend integrated on this platform yet".into(),
            })
            .collect();
        Ok(crate::model::ExecutionReport::new(results))
    }
}
