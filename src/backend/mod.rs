//! 平台插件层：核心层在此选择当前平台的后端实现。

#[cfg(windows)]
pub mod self_inspect;
pub mod contract;
pub mod mock;
pub mod observe;

#[cfg(windows)]
pub mod windows_backend;

#[cfg(windows)]
pub mod windows_route;

/// Wi‑Fi 网络名（SSID / 配置文件名）读取，供 Windows 只读自检使用。
#[cfg(windows)]
pub mod windows_wlan;

#[cfg(target_os = "linux")]
pub mod linux_backend;

#[cfg(target_os = "linux")]
pub mod linux_route;

#[cfg(target_os = "macos")]
pub mod macos_backend;

/// macOS 的解析逻辑是纯函数，不做 cfg 门控，fixture 测试可在任意平台运行。
pub mod macos_parse;

pub use contract::NetworkBackend;
pub use mock::{MockBackend, MockFault};

use crate::error::BackendError;

/// 平台默认后端工厂。
///
/// 加载顺序（设计文档 §4.1）：
/// 1. 尝试动态加载当前 OS 插件（`wishroute-plugin-<os>`，含 ABI 版本
///    与接口哈希校验，不匹配即拒绝）；
/// 2. 插件不存在或被拒绝时，回退到随二进制内置的平台后端
///    （Windows：IP Helper 读路径 + 写路径；其它平台：占位实现）。
///
/// 回退是显式的：插件被拒绝的原因会写到 stderr，不静默吞掉。
pub fn platform_default_backend() -> Box<dyn NetworkBackend> {
    match crate::plugin::try_load() {
        Ok(Some(loaded)) => {
            eprintln!("wishroute: using platform plugin `{}`", loaded.name());
            Box::new(loaded)
        }
        Ok(None) => builtin_backend(),
        Err(reason) => {
            eprintln!("wishroute: platform plugin rejected, falling back to builtin: {reason}");
            builtin_backend()
        }
    }
}

/// 随二进制内置的平台后端。
fn builtin_backend() -> Box<dyn NetworkBackend> {
    #[cfg(windows)]
    {
        Box::new(windows_backend::WindowsBackend::new())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(linux_backend::LinuxBackend::new())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(macos_backend::MacosBackend::new())
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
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
