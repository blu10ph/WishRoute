//! Windows 后端：IP Helper 读路径 + IPv4 路由表写路径（需管理员权限）。
//!
//! 写语义（设计文档 §3.2/3.3/§8）：
//! - 低权限进程调用 `execute` 时返回 `PermissionDenied`，由入口层
//!   （CLI / GUI）的提权 Broker 拉起 elevated helper 重放同一计划。
//! - 每个写步骤立即读回验证；未收敛报告 NonConvergent 并中断。
//! - 执行前快照路由表；中途失败按反向顺序补偿已成功步骤，
//!   结果如实写进 `ExecutionReport::compensation`。
//! - `can_use_policy_rule` 保持 false：Windows 没有策略规则表，
//!   目标绑定通过显式静态路由实现。

use crate::backend::contract::NetworkBackend;
use crate::backend::{self_inspect, windows_route as wr};
use crate::error::BackendError;
use crate::model::{
    Capabilities, CompensationStatus, ExecutionReport, InterfaceId, MutationPlan, MutationStep,
    StepResult, Target, TargetType, TargetRule,
};
use windows_sys::Win32::NetworkManagement::IpHelper::MIB_IPFORWARD_ROW2;

/// Windows 平台后端。
#[derive(Debug, Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    pub fn new() -> Self {
        Self
    }

    /// 当前快照（接口 + 管理的目标路由）。
    fn snapshot(&self) -> Result<crate::model::NetworkSnapshot, BackendError> {
        let mut snapshot = self_inspect::inspect_windows()?;
        let table = wr::get_forward_table()?;
        snapshot.rules = table
            .iter()
            .filter(|r| wr::is_managed_row(r))
            // 默认路由（0.0.0.0/0）即使带管理标记也只经 set-default 通道
            // 管理，不进规则表，避免诱导删除全机出口。
            .filter(|r| !wr::is_default_row(r))
            .filter_map(|r| {
                let index = r.InterfaceIndex;
                let name = snapshot
                    .interfaces
                    .iter()
                    .find(|i| i.index == index)
                    .map(|i| i.name.clone())
                    .unwrap_or_else(|| format!("ifindex {index}"));
                wr::rule_from_row(r, &name)
            })
            .collect::<Vec<TargetRule>>();
        Ok(snapshot)
    }

    /// 按接口名取（ifIndex, 网关）。
    fn resolve_interface(&self, name: &str) -> Result<(u32, Option<std::net::Ipv4Addr>), BackendError> {
        let snapshot = self_inspect::inspect_windows()?;
        let info = snapshot
            .interfaces
            .iter()
            .find(|i| i.name == name || i.id.as_str() == name)
            .ok_or_else(|| BackendError::InterfaceNotFound(name.to_string()))?;
        let gateway = info
            .gateway
            .as_deref()
            .and_then(|g| g.parse::<std::net::Ipv4Addr>().ok());
        Ok((info.index, gateway))
    }
}

/// 单步执行结果：成功携带逆操作，失败区分“未变更”与“已发出需补偿”。
enum StepOutcome {
    Applied(Undo),
    FailedNoChange(String),
    FailedWithUndo(String, Undo),
}

/// 补偿用的逆操作。
enum Undo {
    /// 撤销新增：删除该路由。
    Add(MIB_IPFORWARD_ROW2),
    /// 恢复删除：重建这些路由。
    Remove(Vec<MIB_IPFORWARD_ROW2>),
    /// 恢复默认路由：Set 回原条目。
    Default(MIB_IPFORWARD_ROW2),
}

impl NetworkBackend for WindowsBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            can_set_default_route: true,
            can_add_target_route: true,
            // Windows 没有 Linux `ip rule` 的对等物，如实声明。
            can_use_policy_rule: false,
            supported_target_types: vec![TargetType::Ip, TargetType::Cidr],
            platform: "windows (IP Helper; IPv4 routes; UAC elevation)".into(),
        }
    }

    fn inspect(&self) -> Result<crate::model::NetworkSnapshot, BackendError> {
        self.snapshot()
    }

    fn execute(&self, plan: &MutationPlan) -> Result<ExecutionReport, BackendError> {
        // 需要管理员权限；入口层的 Broker 会在收到 PermissionDenied 时
        // 拉起 elevated helper 重放同一计划（设计文档 §7 按需提权）。
        if !crate::elevation::is_elevated() {
            return Err(BackendError::PermissionDenied);
        }

        // 执行前快照：最优 IPv4 默认路由行（用于 SetDefault 补偿）。
        let table = wr::get_forward_table()?;
        let prev_default = wr::best_default_row(&table).map(|i| table[i]);

        let mut results = Vec::new();
        let mut undos: Vec<(usize, Undo)> = Vec::new();
        let mut stopped = false;

        for (idx, step) in plan.steps.iter().enumerate() {
            if stopped {
                break;
            }
            // 能力预检：不支持即 Rejected，不假装支持。
            let cap_ok = match step {
                MutationStep::SetDefaultInterface { .. } => self.capabilities().can_set_default_route,
                MutationStep::AddTargetRoute { target, .. } => {
                    self.capabilities().can_add_target_route
                        && self.capabilities().supports_target(target)
                }
                MutationStep::RemoveTargetRoute { .. } => self.capabilities().can_add_target_route,
            };
            if !cap_ok {
                results.push(StepResult::Rejected {
                    step_index: idx,
                    reason: "capability not supported by this backend".into(),
                });
                break;
            }

            match self.apply_step(step, &prev_default) {
                StepOutcome::Applied(undo) => {
                    results.push(StepResult::Applied);
                    undos.push((idx, undo));
                }
                StepOutcome::FailedNoChange(reason) => {
                    results.push(StepResult::Failed {
                        step_index: idx,
                        reason,
                    });
                    stopped = true;
                }
                StepOutcome::FailedWithUndo(reason, undo) => {
                    results.push(StepResult::Failed {
                        step_index: idx,
                        reason,
                    });
                    undos.push((idx, undo));
                    stopped = true;
                }
            }
        }

        // 失败时反向补偿已成功步骤（含读回未收敛的已发出步骤）。
        let compensation = if results.iter().any(|r| !r.status().is_success()) {
            if undos.is_empty() {
                CompensationStatus::NotNeeded
            } else {
                match undo_all(&undos) {
                    Ok(()) => CompensationStatus::Succeeded,
                    Err(reason) => CompensationStatus::Failed { reason },
                }
            }
        } else {
            CompensationStatus::NotNeeded
        };

        Ok(ExecutionReport { results, compensation })
    }
}

impl WindowsBackend {
    fn apply_step(&self, step: &MutationStep, prev_default: &Option<MIB_IPFORWARD_ROW2>) -> StepOutcome {
        match step {
            MutationStep::SetDefaultInterface { interface } => {
                self.apply_set_default(interface, prev_default)
            }
            MutationStep::AddTargetRoute {
                target,
                interface,
                metric,
            } => {
                // 单 IP 目标按 /32 主机路由处理；IPv6 本阶段类型化拒绝。
                let net: ipnet::IpNet = match target {
                    Target::Cidr(net) => net.clone(),
                    Target::Ip(std::net::IpAddr::V4(ip)) => {
                        ipnet::IpNet::new(std::net::IpAddr::V4(*ip), 32)
                            .expect("a /32 is always a valid network")
                    }
                    Target::Ip(std::net::IpAddr::V6(_)) => {
                        return StepOutcome::FailedNoChange(
                            "IPv6 route management lands with a later phase".into(),
                        );
                    }
                };
                let net = match net {
                    ipnet::IpNet::V4(v4) => ipnet::IpNet::V4(v4),
                    ipnet::IpNet::V6(_) => {
                        return StepOutcome::FailedNoChange(
                            "IPv6 route management lands with a later phase".into(),
                        );
                    }
                };
                self.apply_add_route(&net, interface.as_str(), *metric)
            }
            MutationStep::RemoveTargetRoute { rule_id } => self.apply_remove_route(rule_id),
        }
    }

    /// 切换默认出口：把当前最优 0.0.0.0/0 条目改指目标接口，读回验证。
    fn apply_set_default(
        &self,
        interface: &InterfaceId,
        prev_default: &Option<MIB_IPFORWARD_ROW2>,
    ) -> StepOutcome {
        let Some(prev) = prev_default else {
            return StepOutcome::FailedNoChange(
                "no existing IPv4 default route to re-point".into(),
            );
        };
        let (if_index, gateway) = match self.resolve_interface(interface.as_str()) {
            Ok(v) => v,
            Err(reason) => return StepOutcome::FailedNoChange(reason.to_string()),
        };
        let Some(gw) = gateway else {
            return StepOutcome::FailedNoChange(format!(
                "interface {interface} has no IPv4 gateway; cannot host the default route"
            ));
        };

        let mut new_row = *prev;
        new_row.InterfaceIndex = if_index;
        new_row.NextHop = wr::ipv4_sockaddr(gw);

        if let Err(reason) = wr::set_route(&new_row) {
            return StepOutcome::FailedNoChange(reason.to_string());
        }

        // 读回验证：全局最优默认路由必须属于目标接口。
        let verify = self.verify_default_points_to(if_index);
        if let Some(reason) = verify {
            // 二次尝试：把本行 metric 压到比原来更低。
            let mut aggressive = new_row;
            aggressive.Metric = aggressive.Metric.saturating_sub(1);
            if wr::set_route(&aggressive).is_ok()
                && self.verify_default_points_to(if_index).is_none()
            {
                return StepOutcome::Applied(Undo::Default(*prev));
            }
            return StepOutcome::FailedWithUndo(reason, Undo::Default(*prev));
        }
        StepOutcome::Applied(Undo::Default(*prev))
    }

    /// 验证全局最优默认路由指向 if_index；不满足时返回原因。
    fn verify_default_points_to(&self, if_index: u32) -> Option<String> {
        let table = match wr::get_forward_table() {
            Ok(table) => table,
            Err(reason) => return Some(reason.to_string()),
        };
        let best = match wr::best_default_row(&table) {
            Some(best) => best,
            None => return Some("no IPv4 default route present after the change".into()),
        };
        let actual = table[best].InterfaceIndex;
        if actual == if_index {
            None
        } else {
            Some(format!(
                "default route did not converge: best default still on ifIndex {actual}, expected {if_index}"
            ))
        }
    }

    /// 添加目标路由（幂等：已存在且一致时视为成功）。
    fn apply_add_route(
        &self,
        net: &ipnet::IpNet,
        interface: &str,
        metric: Option<u32>,
    ) -> StepOutcome {
        let (if_index, gateway) = match self.resolve_interface(interface) {
            Ok(v) => v,
            Err(reason) => return StepOutcome::FailedNoChange(reason.to_string()),
        };
        let row = match wr::build_route_row(
            net,
            if_index,
            gateway,
            metric.unwrap_or(wr::DEFAULT_ROUTE_METRIC),
        ) {
            Ok(row) => row,
            Err(reason) => return StepOutcome::FailedNoChange(reason.to_string()),
        };

        if let Err(reason) = wr::create_route(&row) {
            // 幂等：已存在且内容一致 → 视为成功。
            if let Ok(Some(existing)) = wr::read_back(&row) {
                if existing.Metric == row.Metric && wr::is_managed_row(&existing) {
                    return StepOutcome::Applied(Undo::Add(row));
                }
            }
            return StepOutcome::FailedNoChange(reason.to_string());
        }

        // 读回验证：条目存在且 metric 与协议标记一致。
        match wr::read_back(&row) {
            Ok(Some(existing)) if existing.Metric == row.Metric && wr::is_managed_row(&existing) => {
                StepOutcome::Applied(Undo::Add(row))
            }
            Ok(Some(existing)) => StepOutcome::FailedWithUndo(
                format!(
                    "route did not converge: stored metric {}, expected {}",
                    existing.Metric, row.Metric
                ),
                Undo::Add(row),
            ),
            Ok(None) => StepOutcome::FailedWithUndo(
                "route did not converge: entry not found after CreateIpForwardEntry2".into(),
                Undo::Add(row),
            ),
            Err(reason) => StepOutcome::FailedWithUndo(reason.to_string(), Undo::Add(row)),
        }
    }

    /// 删除目标路由（按确定性规则 ID 定位；同一目标的所有接口行一并删除）。
    fn apply_remove_route(&self, rule_id: &crate::model::RuleId) -> StepOutcome {
        let Some(net) = wr::parse_rule_id(rule_id.as_str()) else {
            return StepOutcome::FailedNoChange(format!(
                "rule id {rule_id} is not a wishroute-managed route id (expected w-<dest>-<prefix>)"
            ));
        };
        let (prefix, prefix_len) = match wr::prefix_of(&net) {
            Ok(v) => v,
            Err(reason) => return StepOutcome::FailedNoChange(reason.to_string()),
        };

        let table = match wr::get_forward_table() {
            Ok(table) => table,
            Err(reason) => return StepOutcome::FailedNoChange(reason.to_string()),
        };
        let victims: Vec<MIB_IPFORWARD_ROW2> = table
            .into_iter()
            .filter(|r| {
                r.DestinationPrefix.PrefixLength == prefix_len
                    && unsafe { r.DestinationPrefix.Prefix.si_family }
                        == windows_sys::Win32::Networking::WinSock::AF_INET
                    && unsafe {
                        r.DestinationPrefix.Prefix.Ipv4.sin_addr.S_un.S_addr
                            == prefix.Ipv4.sin_addr.S_un.S_addr
                    }
            })
            .collect();
        if victims.is_empty() {
            return StepOutcome::FailedNoChange(format!(
                "no matching route for {rule_id} in the system table (already removed?)"
            ));
        }

        let mut delete_errors = Vec::new();
        for row in &victims {
            if let Err(reason) = wr::delete_route(row) {
                delete_errors.push(reason.to_string());
            }
        }
        if !delete_errors.is_empty() {
            return StepOutcome::FailedNoChange(delete_errors.join("; "));
        }

        // 读回验证：目标前缀必须已从表中消失。
        let remaining = wr::get_forward_table().unwrap_or_default();
        let still_there = remaining
            .iter()
            .any(|r| victims.iter().any(|v| wr::same_route_identity(r, v)));
        if still_there {
            return StepOutcome::FailedWithUndo(
                "route did not converge: entry still present after DeleteIpForwardEntry2".into(),
                Undo::Remove(victims),
            );
        }
        StepOutcome::Applied(Undo::Remove(victims))
    }
}

/// 反向顺序执行补偿；任何一步失败都会如实上报。
fn undo_all(undos: &[(usize, Undo)]) -> Result<(), String> {
    let mut errors = Vec::new();
    for (_, undo) in undos.iter().rev() {
        let outcome = match undo {
            Undo::Add(row) => wr::delete_route(row).map_err(|e| e.to_string()),
            Undo::Remove(rows) => rows
                .iter()
                .try_for_each(|r| wr::create_route(r).map_err(|e| e.to_string())),
            Undo::Default(row) => wr::set_route(row).map_err(|e| e.to_string()),
        };
        if let Err(reason) = outcome {
            errors.push(reason);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "compensation failed on some steps: {}",
            errors.join("; ")
        ))
    }
}
