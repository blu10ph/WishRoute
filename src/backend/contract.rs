//! 平台后端契约：核心层与插件层的边界。
//!
//! 核心层只依赖本模块的 [`NetworkBackend`] trait；每个平台
//! （Linux / Windows / macOS）提供自己的实现，后续以动态库插件
//! 形式随应用分发（见设计文档 4.1）。

use crate::error::BackendError;
use crate::model::{Capabilities, ExecutionReport, MutationPlan, NetworkSnapshot};

/// 平台后端契约。
///
/// 实现方约定：
/// - `capabilities`：如实声明当前平台能力（“查询，不要假设”）。
/// - `inspect`：读取当前系统网络状态（接口、默认出口、规则），无需提权。
/// - `execute`：执行变更计划。实现方内部依次做能力预检（Rejected）、
///   执行前快照、逐步骤应用、写后读回验证（NonConvergent），
///   失败时反向补偿已成功步骤，并通过 `ExecutionReport` 如实报告。
pub trait NetworkBackend: Send + Sync {
    /// 声明当前平台支持的能力。
    fn capabilities(&self) -> Capabilities;

    /// 读取当前系统网络状态。
    fn inspect(&self) -> Result<NetworkSnapshot, BackendError>;

    /// 执行变更计划，返回逐步结果与补偿状态。
    fn execute(&self, plan: &MutationPlan) -> Result<ExecutionReport, BackendError>;
}

// 让 `Box<dyn NetworkBackend>` 可直接作为 CoreService 的后端。
impl<B: NetworkBackend + ?Sized> NetworkBackend for Box<B> {
    fn capabilities(&self) -> Capabilities {
        (**self).capabilities()
    }

    fn inspect(&self) -> Result<NetworkSnapshot, BackendError> {
        (**self).inspect()
    }

    fn execute(&self, plan: &MutationPlan) -> Result<ExecutionReport, BackendError> {
        (**self).execute(plan)
    }
}
