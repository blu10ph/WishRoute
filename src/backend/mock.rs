//! 测试与演示用 Mock 后端：完整模拟能力检查、执行前快照、
//! 写后读回验证与失败补偿，用于核心层单元测试与 `--backend mock` 演示。

use std::sync::Mutex;

use crate::backend::contract::NetworkBackend;
use crate::error::BackendError;
use crate::model::{
    Capabilities, CompensationStatus, ExecutionReport, InterfaceId, InterfaceInfo, MutationPlan,
    MutationStep, NetworkSnapshot, StepResult, TargetType, TargetRule,
};

/// 注入的故障模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MockFault {
    /// 第 N 步（0 起）执行失败。
    pub fail_at: Option<usize>,
    /// 第 N 步原生调用成功但读回不收敛。
    pub non_converge_at: Option<usize>,
    /// 补偿失败。
    pub fail_compensation: bool,
}

impl MockFault {
    /// 无故障。
    pub fn none() -> Self {
        Self::default()
    }

    /// 指定步骤执行失败。
    pub fn failing_at(step: usize) -> Self {
        Self {
            fail_at: Some(step),
            ..Default::default()
        }
    }

    /// 指定步骤读回不收敛。
    pub fn non_converging_at(step: usize) -> Self {
        Self {
            non_converge_at: Some(step),
            ..Default::default()
        }
    }

    /// 在前述故障基础上追加“补偿失败”。
    pub fn with_failed_compensation(mut self) -> Self {
        self.fail_compensation = true;
        self
    }
}

#[derive(Debug, Clone)]
struct MockState {
    interfaces: Vec<InterfaceInfo>,
    default_interface: Option<InterfaceId>,
    rules: Vec<TargetRule>,
}

/// Mock 后端。
pub struct MockBackend {
    caps: Capabilities,
    state: Mutex<MockState>,
    fault: Mutex<MockFault>,
}

impl MockBackend {
    /// 以给定初始快照与能力构造。
    pub fn new(snapshot: NetworkSnapshot, caps: Capabilities) -> Self {
        Self {
            caps,
            state: Mutex::new(MockState {
                interfaces: snapshot.interfaces,
                default_interface: snapshot.default_interface,
                rules: snapshot.rules,
            }),
            fault: Mutex::new(MockFault::none()),
        }
    }

    /// 演示用默认实例：wifi0 / eth0 / lo，全能力开放。
    pub fn demo() -> Self {
        let interfaces = vec![
            InterfaceInfo {
                id: InterfaceId::new("wifi0"),
                name: "wifi0".into(),
                kind: "wifi".into(),
                addresses: vec!["192.168.1.42/24".into()],
                is_default: true,
                is_up: true,
                is_dormant: false,
                network_name: Some("Cafe-Guest".into()),
                description: Some("Mock Wi-Fi Adapter".into()),
                link_speed_mbps: Some(866),
                index: 1,
                gateway: Some("192.168.1.1".into()),
            },
            InterfaceInfo {
                id: InterfaceId::new("eth0"),
                name: "eth0".into(),
                kind: "ethernet".into(),
                addresses: vec!["10.0.0.5/24".into()],
                is_default: false,
                is_up: true,
                is_dormant: false,
                network_name: None,
                description: Some("Mock Ethernet Controller".into()),
                link_speed_mbps: Some(1000),
                index: 2,
                gateway: Some("10.0.0.1".into()),
            },
            InterfaceInfo {
                id: InterfaceId::new("lo"),
                name: "lo".into(),
                kind: "loopback".into(),
                addresses: vec!["127.0.0.1/8".into()],
                is_default: false,
                is_up: true,
                is_dormant: false,
                network_name: None,
                description: None,
                link_speed_mbps: None,
                index: 3,
                gateway: None,
            },
        ];
        let snapshot = NetworkSnapshot {
            default_interface: Some(InterfaceId::new("wifi0")),
            interfaces,
            rules: Vec::new(),
        };
        let caps = Capabilities {
            can_set_default_route: true,
            can_add_target_route: true,
            can_use_policy_rule: true,
            supported_target_types: vec![TargetType::Ip, TargetType::Cidr],
            platform: "mock".into(),
        };
        Self::new(snapshot, caps)
    }

    /// 注入故障。
    pub fn with_fault(self, fault: MockFault) -> Self {
        *self.fault.lock().expect("mock fault lock") = fault;
        self
    }

    /// 当前 mock 状态快照（测试断言用）。
    pub fn snapshot(&self) -> NetworkSnapshot {
        let state = self.state.lock().expect("mock state lock");
        NetworkSnapshot {
            interfaces: state.interfaces.clone(),
            default_interface: state.default_interface.clone(),
            rules: state.rules.clone(),
        }
    }
}

impl Default for MockBackend {
    fn default() -> Self {
        Self::demo()
    }
}

impl NetworkBackend for MockBackend {
    fn capabilities(&self) -> Capabilities {
        self.caps.clone()
    }

    fn inspect(&self) -> Result<NetworkSnapshot, BackendError> {
        Ok(self.snapshot())
    }

    fn execute(&self, plan: &MutationPlan) -> Result<ExecutionReport, BackendError> {
        let fault = *self.fault.lock().expect("mock fault lock");
        let mut state = self.state.lock().expect("mock state lock");

        // 执行前快照，用于失败补偿。
        let snapshot_default = state.default_interface.clone();
        let snapshot_rules = state.rules.clone();

        let mut results: Vec<StepResult> = Vec::new();
        let mut applied: Vec<usize> = Vec::new();

        for (idx, step) in plan.steps.iter().enumerate() {
            // 能力预检：不支持即 Rejected，不假装支持。
            let cap_ok = match step {
                MutationStep::SetDefaultInterface { .. } => self.caps.can_set_default_route,
                MutationStep::AddTargetRoute { target, .. } => {
                    self.caps.can_add_target_route && self.caps.supports_target(target)
                }
                MutationStep::RemoveTargetRoute { .. } => self.caps.can_add_target_route,
            };
            if !cap_ok {
                results.push(StepResult::Rejected {
                    step_index: idx,
                    reason: "capability not supported by this backend".into(),
                });
                break;
            }

            // 注入的执行失败。
            if fault.fail_at == Some(idx) {
                results.push(StepResult::Failed {
                    step_index: idx,
                    reason: "injected mock failure".into(),
                });
                break;
            }

            // 应用变更。
            let applied_res = match step {
                MutationStep::SetDefaultInterface { interface } => {
                    if state.interfaces.iter().any(|i| &i.id == interface) {
                        state.default_interface = Some(interface.clone());
                        Ok(())
                    } else {
                        Err(format!("interface {interface} not found"))
                    }
                }
                MutationStep::AddTargetRoute {
                    target,
                    interface,
                    metric,
                } => {
                    if state.interfaces.iter().any(|i| &i.id == interface) {
                        // 与真实后端契约一致：确定性规则 ID（w-<dest>-<prefix>）。
                        let rule_id = target.rule_id();
                        state.rules.retain(|r| r.rule_id != rule_id);
                        state.rules.push(TargetRule {
                            rule_id,
                            target: target.clone(),
                            interface: interface.clone(),
                            metric: *metric,
                            enabled: true,
                        });
                        Ok(())
                    } else {
                        Err(format!("interface {interface} not found"))
                    }
                }
                MutationStep::RemoveTargetRoute { rule_id } => {
                    let before = state.rules.len();
                    state.rules.retain(|r| &r.rule_id != rule_id);
                    if state.rules.len() == before {
                        Err(format!("rule {rule_id} not found"))
                    } else {
                        Ok(())
                    }
                }
            };

            match applied_res {
                Ok(()) => {
                    // 读回验证：注入不收敛故障时报告 NonConvergent。
                    if fault.non_converge_at == Some(idx) {
                        results.push(StepResult::NonConvergent {
                            step_index: idx,
                            reason: "read-back observation did not converge".into(),
                        });
                        break;
                    }
                    results.push(StepResult::Applied);
                    applied.push(idx);
                }
                Err(reason) => {
                    results.push(StepResult::Failed {
                        step_index: idx,
                        reason,
                    });
                    break;
                }
            }
        }

        // 失败时反向补偿：恢复执行前快照。
        let compensation = if results.iter().any(|r| !r.status().is_success()) {
            if applied.is_empty() {
                CompensationStatus::NotNeeded
            } else if fault.fail_compensation {
                CompensationStatus::Failed {
                    reason: "injected mock compensation failure".into(),
                }
            } else {
                state.rules = snapshot_rules;
                state.default_interface = snapshot_default;
                CompensationStatus::Succeeded
            }
        } else {
            CompensationStatus::NotNeeded
        };

        Ok(ExecutionReport { results, compensation })
    }
}
