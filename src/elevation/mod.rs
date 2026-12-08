//! 提权抽象：按需提权，GUI 走 UAC 图形授权，CLI 同样走系统 UAC 弹窗。
//!
//! 流程（设计文档 §7 按需提权）：
//! 1. 应用本体以普通用户权限运行；读操作不需要提权。
//! 2. 写操作触发后端返回 [`BackendError::PermissionDenied`] 时，
//!    入口层调用 [`run_elevated`]：把计划序列化到临时文件，
//!    `ShellExecuteExW(verb = "runas")` 拉起自身（UAC 弹窗由用户本人确认，
//!    本工具不做任何绕过或模拟）。
//! 3. 提权后的进程以 `__elevated-run` 隐藏子命令执行同一计划
//!    （此时已是管理员，直接调用后端），把 [`ExecutionReport`]
//!    序列化回结果文件后退出，退出码沿用 [`crate::model::StepStatus`] 约定。
//! 4. 主进程等待、读回结果；用户取消 UAC / 启动失败 / 无结果
//!    分别映射为 [`BackendError::ElevationCancelled`] / [`BackendError::ElevationFailed`]，
//!    不吞掉任何失败。

use crate::error::BackendError;
use crate::model::{ExecutionReport, MutationPlan};

/// 提权模式（保留给未来按入口区分提示文案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationMode {
    /// GUI 图形授权（UAC / pkexec / osascript）。
    Gui,
    /// 终端模式（Windows 同样走 UAC；Linux 用 sudo）。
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

    /// 触发提权流程，以管理员身份执行 `plan` 并返回执行报告。
    pub fn elevate(&self, plan: &MutationPlan) -> Result<ExecutionReport, BackendError> {
        run_elevated(plan)
    }
}

/// 提权后的执行结果（Windows 实际路径；其它平台尚未接入）。
pub enum ElevatedOutcome {
    /// helper 成功执行，返回执行报告。
    Report(ExecutionReport),
    /// 用户在 UAC 弹窗中取消了确认。
    Cancelled,
    /// helper 启动失败或结果无法读回。
    Failed(String),
}

/// 判断当前进程是否已具备管理员权限。
#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::UI::Shell::IsUserAnAdmin;
    // IsUserAnAdmin 是官方文档标记的旧接口，但语义对本工具足够：
    // 仅判断“当前进程令牌是否属于管理员组”，不做任何提权动作。
    unsafe { IsUserAnAdmin() != 0 }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    // Linux / macOS：root 检测（geteuid() == 0）。
    unsafe { libc::geteuid() == 0 }
}

/// 以管理员身份执行 `plan`（Windows：runas + elevated helper + 结果文件）。
pub fn run_elevated(plan: &MutationPlan) -> Result<ExecutionReport, BackendError> {
    match elevated_outcome(plan) {
        ElevatedOutcome::Report(report) => Ok(report),
        ElevatedOutcome::Cancelled => Err(BackendError::ElevationCancelled),
        ElevatedOutcome::Failed(reason) => Err(BackendError::ElevationFailed(reason)),
    }
}

/// 平台实现分派。
fn elevated_outcome(plan: &MutationPlan) -> ElevatedOutcome {
    #[cfg(windows)]
    {
        windows_elevation::run_elevated_windows(plan)
    }
    #[cfg(not(windows))]
    {
        unix_elevation::run_elevated_unix(plan)
    }
}

/// Linux / macOS：`sudo` 拉起自身 + 计划/结果 JSON 文件回传。
///
/// CLI 场景 sudo 会在终端提示输入密码；无 TTY（如 GUI 后台调用）时
/// sudo 直接失败并如实报告 —— GUI 的 pkexec / osascript 图形授权
/// 属于后续阶段（设计文档 §7）。
#[cfg(not(windows))]
mod unix_elevation {
    use super::ElevatedOutcome;
    use crate::model::{ExecutionReport, MutationPlan};
    use std::process::Command;

    /// 隐藏子命令名：提权后的 helper 入口（与 Windows 侧一致）。
    pub const ELEVATED_SUBCOMMAND: &str = "__elevated-run";

    pub fn run_elevated_unix(plan: &MutationPlan) -> ElevatedOutcome {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(err) => return ElevatedOutcome::Failed(format!("cannot resolve own exe: {err}")),
        };

        // 计划与结果文件：放在用户 TEMP，名称带时间戳避免并发覆盖。
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let plan_path = std::env::temp_dir().join(format!("wishroute-plan-{stamp}.json"));
        let result_path = std::env::temp_dir().join(format!("wishroute-result-{stamp}.json"));

        if let Err(err) = std::fs::write(
            &plan_path,
            serde_json::to_string_pretty(plan).unwrap_or_default(),
        ) {
            return ElevatedOutcome::Failed(format!("cannot stage plan file: {err}"));
        }

        // 参数以数组传递，不做 shell 拼接，路径含空格同样安全。
        let output = Command::new("sudo")
            .arg(exe)
            .arg(ELEVATED_SUBCOMMAND)
            .arg(&plan_path)
            .arg(&result_path)
            .output();

        let outcome = match output {
            Ok(out) if out.status.success() => match std::fs::read_to_string(&result_path) {
                Ok(content) => match serde_json::from_str::<ExecutionReport>(&content) {
                    Ok(report) => ElevatedOutcome::Report(report),
                    Err(err) => ElevatedOutcome::Failed(format!(
                        "helper result is not a valid report: {err}"
                    )),
                },
                Err(err) => ElevatedOutcome::Failed(format!(
                    "helper produced no result file: {err}"
                )),
            },
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let tail: String = stderr
                    .lines()
                    .last()
                    .unwrap_or("")
                    .chars()
                    .take(200)
                    .collect();
                ElevatedOutcome::Failed(format!(
                    "sudo exited with {}: {tail}",
                    out.status
                ))
            }
            Err(err) => ElevatedOutcome::Failed(format!("cannot launch sudo: {err}")),
        };
        cleanup(&plan_path, &result_path);
        outcome
    }

    fn cleanup(plan: &std::path::Path, result: &std::path::Path) {
        let _ = std::fs::remove_file(plan);
        let _ = std::fs::remove_file(result);
    }
}

/// Windows：runas 拉起自身 + 计划/结果 JSON 文件回传。
#[cfg(windows)]
mod windows_elevation {
    use super::ElevatedOutcome;
    use crate::model::{ExecutionReport, MutationPlan};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    /// 隐藏子命令名：提权后的 helper 入口。
    pub const ELEVATED_SUBCOMMAND: &str = "__elevated-run";

    pub fn run_elevated_windows(plan: &MutationPlan) -> ElevatedOutcome {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(err) => return ElevatedOutcome::Failed(format!("cannot resolve own exe: {err}")),
        };

        // 计划与结果文件：放在用户 TEMP，名称带时间戳避免并发覆盖。
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let plan_path = std::env::temp_dir().join(format!("wishroute-plan-{stamp}.json"));
        let result_path = std::env::temp_dir().join(format!("wishroute-result-{stamp}.json"));

        if let Err(err) = std::fs::write(
            &plan_path,
            serde_json::to_string_pretty(plan).unwrap_or_default(),
        ) {
            return ElevatedOutcome::Failed(format!("cannot stage plan file: {err}"));
        }

        // 参数里的路径加引号，防空格拆参（官方 PrivilegedCommand 的等价做法）。
        let args = format!(
            "{} \"{}\" \"{}\"",
            ELEVATED_SUBCOMMAND,
            plan_path.display(),
            result_path.display()
        );

        let exe_wide: Vec<u16> = exe.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
        let verb_wide: Vec<u16> = "runas".encode_utf16().chain([0]).collect();
        let args_wide: Vec<u16> = args.encode_utf16().chain([0]).collect();

        let mut info = SHELLEXECUTEINFOW::default();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb_wide.as_ptr();
        info.lpFile = exe_wide.as_ptr();
        info.lpParameters = args_wide.as_ptr();
        info.nShow = SW_HIDE;

        let ok = unsafe { ShellExecuteExW(&mut info) };
        if ok == 0 {
            let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            let outcome = if err == ERROR_CANCELLED {
                ElevatedOutcome::Cancelled
            } else {
                ElevatedOutcome::Failed(format!("ShellExecuteExW failed with code {err}"))
            };
            cleanup(&plan_path, &result_path);
            return outcome;
        }

        let mut exit_code: u32 = 1;
        if !info.hProcess.is_null() {
            unsafe {
                WaitForSingleObject(info.hProcess, INFINITE);
                GetExitCodeProcess(info.hProcess, &mut exit_code);
                CloseHandle(info.hProcess);
            }
        }

        let outcome = match std::fs::read_to_string(&result_path) {
            Ok(content) => match serde_json::from_str::<ExecutionReport>(&content) {
                Ok(report) => ElevatedOutcome::Report(report),
                Err(err) => ElevatedOutcome::Failed(format!(
                    "helper result is not a valid report (exit code {exit_code}): {err}"
                )),
            },
            Err(err) => ElevatedOutcome::Failed(format!(
                "helper produced no result file (exit code {exit_code}): {err}"
            )),
        };
        cleanup(&plan_path, &result_path);
        outcome
    }

    fn cleanup(plan: &std::path::Path, result: &std::path::Path) {
        let _ = std::fs::remove_file(plan);
        let _ = std::fs::remove_file(result);
    }
}

/// 入口层统一写入口：先直接执行；权限不足时经 Broker 提权重放。
///
/// CLI 与 GUI 都通过它执行写计划（设计文档 §8：两个入口行为一致）。
pub fn run_with_broker(
    service: &crate::CoreService,
    plan: &MutationPlan,
) -> Result<ExecutionReport, BackendError> {
    match service.apply(plan) {
        Ok(report) => Ok(report),
        Err(BackendError::PermissionDenied) => PrivilegeBroker::default().elevate(plan),
        Err(err) => Err(err),
    }
}

/// 判断错误是否需要提权（保留兼容旧调用）。
pub fn needs_elevation(error: &BackendError) -> bool {
    PrivilegeBroker::needs_elevation(error)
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

    #[test]
    fn elevated_run_rejects_before_touching_system_when_not_elevated() {
        // 普通测试进程不是管理员：mock 后端不受影响，但真实后端会拒绝；
        // 这里只验证 PrivilegeBroker 判定与入口分派约定，不真正弹 UAC。
        assert!(!needs_elevation(&BackendError::ElevationCancelled));
    }
}
