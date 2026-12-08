//! WishRoute（随心路由）核心层：纯 Rust，无平台 cfg，无 UI 依赖。
//!
//! 分层（设计文档 §2）：
//! - [`backend`]：平台契约 [`NetworkBackend`] 与平台 / Mock 实现。
//! - [`model`]：规则模型、接口模型、MutationPlan、ExecutionReport。
//! - [`cli`] / GUI：入口适配器，共享 [`CoreService`]、错误码与 i18n 资源。
//! - [`elevation`]：按需提权 Broker（写操作返回 PermissionDenied 时触发）。
//!
//! 核心层不包含 `#[cfg(target_os)]`；平台差异全部收敛在 backend 模块的
//! 工厂函数与各平台后端实现中。

pub mod backend;
pub mod cli;
pub mod config;
pub mod elevation;
pub mod error;
pub mod gui;
pub mod i18n;
pub mod model;
pub mod plugin;

pub use backend::{MockBackend, MockFault, NetworkBackend};
pub use model::{
    Capabilities, CompensationStatus, ExecutionReport, InterfaceId, InterfaceInfo, MutationPlan,
    MutationStep, NetworkSnapshot, RuleId, StepResult, StepStatus, Target, TargetParseError,
    TargetRule, TargetType,
};

/// 核心服务：唯一的逻辑真相来源，CLI 与 GUI 都通过它调用插件。
///
/// 持有平台后端的 trait 对象；入口层通过
/// [`backend::platform_default_backend`]（或测试用 Mock）构造。
pub struct CoreService {
    backend: Box<dyn NetworkBackend>,
}

impl CoreService {
    pub fn new(backend: Box<dyn NetworkBackend>) -> Self {
        Self { backend }
    }

    /// 当前平台能力（“查询，不要假设”）。
    pub fn capabilities(&self) -> Capabilities {
        self.backend.capabilities()
    }

    /// 读取当前系统网络状态快照。
    pub fn inspect(&self) -> Result<NetworkSnapshot, error::BackendError> {
        self.backend.inspect()
    }

    /// 应用变更计划：能力预检 + 执行前快照 + 逐步执行 + 读回验证 + 失败补偿。
    ///
    /// CLI 与 GUI 都调用本方法，得到同一个 [`ExecutionReport`]（设计文档 §8）。
    pub fn apply(&self, plan: &MutationPlan) -> Result<ExecutionReport, error::BackendError> {
        self.backend.execute(plan)
    }
}
