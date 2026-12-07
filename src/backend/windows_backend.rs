//! Windows 后端：IP Helper 读路径 + 占位写路径（Phase 2 接入完整实现）。
//!
//! 当前交付范围：
//! - 读路径（inspect）：通过 `GetAdaptersAddresses` 原生 API 枚举接口、
//!   地址与网关，推断当前默认出口。无需管理员权限。
//! - 写路径（execute）：尚未接入 IP Helper 路由修改，所有步骤以类型化
//!   `Rejected` 拒绝，核心层据此在 CLI / GUI 中给出明确错误，
//!   不假装支持（设计文档 3.1 “Query, don't assume”）。
//!
//! 后续按设计文档 Phase 2：接入 IP Helper 路由写路径（`CreateIpForwardEntry2`
//! 等），`Capabilities` 如实声明 `can_use_policy_rule = false`，
//! 提权走 UAC 辅助进程；并迁移到 net-lattice 的 Windows 后端做适配封装。

use crate::backend::self_inspect;
use crate::backend::contract::NetworkBackend;
use crate::error::BackendError;
use crate::model::{
    Capabilities, ExecutionReport, MutationPlan, StepResult, TargetType,
};

/// Windows 平台后端。
#[derive(Debug, Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    pub fn new() -> Self {
        Self
    }
}

impl NetworkBackend for WindowsBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            can_set_default_route: false,
            can_add_target_route: false,
            // Windows 没有 Linux `ip rule` 的对等物，如实声明。
            can_use_policy_rule: false,
            supported_target_types: vec![TargetType::Ip, TargetType::Cidr],
            platform: "windows (read-only stub; write path pending Phase 2)".into(),
        }
    }

    fn inspect(&self) -> Result<crate::model::NetworkSnapshot, BackendError> {
        self_inspect::inspect_windows()
    }

    fn execute(&self, plan: &MutationPlan) -> Result<ExecutionReport, BackendError> {
        let results = plan
            .steps
            .iter()
            .enumerate()
            .map(|(idx, _step)| StepResult::Rejected {
                step_index: idx,
                reason: "Windows write path is not implemented yet (Phase 2 pending); \
                         this build is read-only"
                    .into(),
            })
            .collect();
        Ok(ExecutionReport::new(results))
    }
}
