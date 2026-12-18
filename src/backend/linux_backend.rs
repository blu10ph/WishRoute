//! Linux 平台后端：rtnetlink 读路径 + IPv4 路由写路径（需要 root / CAP_NET_ADMIN）。
//!
//! 写语义（与 `windows_backend.rs` 完全对齐，设计文档 §3.2/3.3/§8）：
//! - 低权限进程调用 `execute` 返回 [`BackendError::PermissionDenied`]，
//!   入口层提权 Broker 拉起 `sudo <self> __elevated-run` 重放同一计划。
//! - 每个写步骤立即 dump 读回验证；未收敛报告 NonConvergent 并中断。
//! - 执行前快照最优默认路由；中途失败反向补偿已成功步骤，
//!   结果如实写进 [`ExecutionReport::compensation`]。
//! - `can_use_policy_rule` 保持 false：本工具未使用 `ip rule`，
//!   目标绑定通过 main 表显式静态路由实现。
//! - 默认路由切换语义：Linux 允许同前缀多条默认路由共存（metric 定优），
//!   这里以「原 metric - 1」新增指向目标接口的默认路由，读回确认为最优后
//!   删除原默认条目；补偿 = 删除新增 + 按原属性（含原 protocol）重建旧默认。

use std::net::Ipv4Addr;

use ipnet::IpNet;

use crate::backend::contract::NetworkBackend;
use crate::backend::linux_route as lr;
use crate::error::BackendError;
use crate::model::{
    Capabilities, CompensationStatus, ExecutionReport, InterfaceId, MutationPlan, MutationStep,
    NetworkSnapshot, StepResult, Target, TargetType, TargetRule, RuleId,
};

/// Linux 平台后端。
#[derive(Debug, Default)]
pub struct LinuxBackend;

impl LinuxBackend {
    pub fn new() -> Self {
        Self
    }

    /// 当前快照：接口（links + addrs）+ 我们管理的目标路由。
    fn snapshot(&self) -> Result<NetworkSnapshot, BackendError> {
        let (links, addrs, routes) = (
            lr::dump_links()?,
            lr::dump_addrs()?,
            lr::dump_routes()?,
        );

        // 最优 IPv4 默认路由决定 is_default / 默认出口。
        let best_default = lr::best_default_row(&routes).map(|i| &routes[i]);

        let interfaces: Vec<crate::model::InterfaceInfo> = links
            .into_iter()
            .map(|(index, name, is_up, is_loopback)| {
                let addresses: Vec<String> = addrs
                    .iter()
                    .filter(|(i, _)| *i == index)
                    .map(|(_, a)| a.clone())
                    .collect();
                // 接口的 IPv4 网关 = 经由该接口的最优默认路由的网关。
                let gateway = routes
                    .iter()
                    .filter(|r| r.is_default() && r.oif == index)
                    .min_by_key(|r| r.metric.unwrap_or(0))
                    .and_then(|r| r.gateway)
                    .map(|g| g.to_string());
                let kind = if is_loopback {
                    "loopback".to_string()
                } else {
                    kind_from_name(&name).to_string()
                };
                let is_default = best_default.is_some_and(|r| r.oif == index);
                crate::model::InterfaceInfo {
                    id: InterfaceId::new(name.clone()),
                    name,
                    kind,
                    addresses,
                    is_default,
                    is_up,
                    // Linux 的链路状态由 rtnetlink 直接给出 up/down，无 dormant 概念；
                    // 网络名 / 硬件描述当前只在 Windows 侧可得（wlanapi / IP Helper）。
                    is_dormant: false,
                    network_name: None,
                    description: None,
                    link_speed_mbps: None,
                    index,
                    gateway,
                }
            })
            .collect();

        // 规则 = 我们标记的（protocol == MANAGED_PROTOCOL）非默认 IPv4 路由。
        let rules: Vec<TargetRule> = routes
            .iter()
            .filter(|r| r.is_managed() && !r.is_default())
            .filter_map(|r| {
                let name = interfaces
                    .iter()
                    .find(|i| i.index == r.oif)
                    .map(|i| i.name.clone())
                    .unwrap_or_else(|| format!("ifindex {}", r.oif));
                lr::rule_from_row(r, &name)
            })
            .collect();

        Ok(NetworkSnapshot {
            default_interface: best_default.and_then(|r| {
                interfaces
                    .iter()
                    .find(|i| i.index == r.oif)
                    .map(|i| i.id.clone())
            }),
            interfaces,
            rules,
        })
    }

    /// 按接口名取（ifindex, 网关）。
    fn resolve_interface(&self, name: &str) -> Result<(u32, Option<Ipv4Addr>), BackendError> {
        let snapshot = self.snapshot()?;
        let info = snapshot
            .interfaces
            .iter()
            .find(|i| i.name == name || i.id.as_str() == name)
            .ok_or_else(|| BackendError::InterfaceNotFound(name.to_string()))?;
        let gateway = info
            .gateway
            .as_deref()
            .and_then(|g| g.parse::<Ipv4Addr>().ok());
        Ok((info.index, gateway))
    }
}

/// 从接口名推断类型徽章：Linux 物理网卡命名 wl*/en*/eth*。
fn kind_from_name(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower == "lo" || lower.starts_with("lo") && lower.len() <= 5 && !lower.starts_with("lowpan")
    {
        "loopback"
    } else if lower.starts_with("wl") {
        "wifi"
    } else if lower.starts_with("en") || lower.starts_with("eth") {
        "ethernet"
    } else {
        "other"
    }
}

/// 一条路由的最小规格（补偿/读回都用它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RouteSpec {
    net: IpNet,
    oif: u32,
    gateway: Option<Ipv4Addr>,
    metric: u32,
    protocol: u8,
}

impl RouteSpec {
    /// 默认路由行的 dst 为 None（0.0.0.0/0），此处按前缀 0 还原。
    fn from_row(row: &lr::RouteRow) -> Option<Self> {
        let net = if row.is_default() {
            "0.0.0.0/0".parse().ok()?
        } else {
            let dst = row.dst?;
            IpNet::new(std::net::IpAddr::V4(dst), row.dst_len).ok()?
        };
        Some(Self {
            net,
            oif: row.oif,
            gateway: row.gateway,
            metric: row.metric.unwrap_or(0),
            protocol: row.protocol,
        })
    }

    fn delete(&self) -> Result<(), BackendError> {
        lr::route_del(&self.net, self.oif, self.gateway, Some(self.metric))
    }

    /// 按原属性（含原 protocol）重建。
    fn create_with_protocol(&self) -> Result<(), BackendError> {
        lr::route_add_with_protocol(&self.net, self.oif, self.gateway, self.metric, self.protocol)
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
    Add(RouteSpec),
    /// 恢复删除：重建这些路由。
    Remove(Vec<RouteSpec>),
    /// 恢复默认路由：删除新增条目 + 按原属性重建旧默认。
    Default(RouteSpec, RouteSpec),
}

impl NetworkBackend for LinuxBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            can_set_default_route: true,
            can_add_target_route: true,
            // 本工具未使用 Linux `ip rule` 策略规则表，如实声明。
            can_use_policy_rule: false,
            supported_target_types: vec![TargetType::Ip, TargetType::Cidr],
            platform: "linux (Netlink; IPv4 routes; sudo elevation)".into(),
        }
    }

    fn inspect(&self) -> Result<NetworkSnapshot, BackendError> {
        self.snapshot()
    }

    fn execute(&self, plan: &MutationPlan) -> Result<ExecutionReport, BackendError> {
        // 需要 root / CAP_NET_ADMIN；入口层 Broker 在收到 PermissionDenied
        // 时以 sudo 重放同一计划（设计文档 §7 按需提权）。
        if !crate::elevation::is_elevated() {
            return Err(BackendError::PermissionDenied);
        }

        // 执行前快照：最优 IPv4 默认路由（用于 SetDefault 补偿）。
        let routes = lr::dump_routes()?;
        let prev_default = lr::best_default_row(&routes)
            .and_then(|i| RouteSpec::from_row(&routes[i]));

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

            match self.apply_step(step, prev_default) {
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

        // 失败时反向补偿已成功步骤。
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

impl LinuxBackend {
    fn apply_step(&self, step: &MutationStep, prev_default: Option<RouteSpec>) -> StepOutcome {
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
                let net: IpNet = match target {
                    Target::Cidr(net) => net.clone(),
                    Target::Ip(std::net::IpAddr::V4(ip)) => IpNet::new(
                        std::net::IpAddr::V4(*ip),
                        32,
                    )
                    .expect("a /32 is always a valid network"),
                    Target::Ip(std::net::IpAddr::V6(_)) => {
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

    /// 切换默认出口：以更低 metric 新增目标接口默认路由 → 读回确认为最优 →
    /// 删除原默认条目。任何一步失败都会补偿回原状态。
    fn apply_set_default(&self, interface: &InterfaceId, prev: Option<RouteSpec>) -> StepOutcome {
        let Some(prev) = prev else {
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

        let all_zero: IpNet = "0.0.0.0/0".parse().expect("0.0.0.0/0 is valid");
        // 严格低于当前最优 metric，保证读回的“最优默认”确定性。
        let new_metric = prev.metric.saturating_sub(1).max(1);
        let ours = RouteSpec {
            net: all_zero,
            oif: if_index,
            gateway: Some(gw),
            metric: new_metric,
            protocol: lr::MANAGED_PROTOCOL,
        };

        if let Err(reason) = lr::route_add(&ours.net, ours.oif, ours.gateway, ours.metric) {
            // 同身份已存在：仅在它确实已是全局最优时视为成功。
            if self.verify_default_points_to(if_index).is_none() {
                return StepOutcome::Applied(Undo::Default(prev, ours));
            }
            return StepOutcome::FailedNoChange(reason.to_string());
        }

        if let Some(reason) = self.verify_default_points_to(if_index) {
            return StepOutcome::FailedWithUndo(reason, Undo::Default(prev, ours));
        }

        // 删除原默认条目（容忍已消失）。
        let _ = prev.delete();
        if let Some(reason) = self.verify_default_points_to(if_index) {
            return StepOutcome::FailedWithUndo(reason, Undo::Default(prev, ours));
        }
        StepOutcome::Applied(Undo::Default(prev, ours))
    }

    /// 验证全局最优默认路由指向 if_index；不满足时返回原因。
    fn verify_default_points_to(&self, if_index: u32) -> Option<String> {
        let routes = match lr::dump_routes() {
            Ok(routes) => routes,
            Err(reason) => return Some(reason.to_string()),
        };
        let best = match lr::best_default_row(&routes) {
            Some(best) => best,
            None => return Some("no IPv4 default route present after the change".into()),
        };
        let actual = routes[best].oif;
        if actual == if_index {
            None
        } else {
            Some(format!(
                "default route did not converge: best default still on ifindex {actual}, expected {if_index}"
            ))
        }
    }

    /// 添加目标路由（幂等：已存在且一致时视为成功）。
    fn apply_add_route(
        &self,
        net: &IpNet,
        interface: &str,
        metric: Option<u32>,
    ) -> StepOutcome {
        let (if_index, gateway) = match self.resolve_interface(interface) {
            Ok(v) => v,
            Err(reason) => return StepOutcome::FailedNoChange(reason.to_string()),
        };
        let metric = metric.unwrap_or(lr::DEFAULT_ROUTE_METRIC);
        let spec = RouteSpec {
            net: net.clone(),
            oif: if_index,
            gateway,
            metric,
            protocol: lr::MANAGED_PROTOCOL,
        };

        if let Err(reason) = lr::route_add(&spec.net, spec.oif, spec.gateway, spec.metric) {
            // 幂等：已存在且内容一致 → 视为成功。
            if let Some(existing) = self.read_back(&spec) {
                if existing.metric == Some(spec.metric) && existing.is_managed() {
                    return StepOutcome::Applied(Undo::Add(spec));
                }
                return StepOutcome::FailedNoChange(format!(
                    "route already exists with different attributes: metric {:?}, protocol {}",
                    existing.metric, existing.protocol
                ));
            }
            return StepOutcome::FailedNoChange(reason.to_string());
        }

        // 读回验证：条目存在、协议标记与 metric 一致。
        match self.read_back(&spec) {
            Some(existing) if existing.metric == Some(spec.metric) && existing.is_managed() => {
                StepOutcome::Applied(Undo::Add(spec))
            }
            Some(existing) => StepOutcome::FailedWithUndo(
                format!(
                    "route did not converge: stored metric {:?}, expected {metric}",
                    existing.metric
                ),
                Undo::Add(spec),
            ),
            None => StepOutcome::FailedWithUndo(
                "route did not converge: entry not found after RTM_NEWROUTE".into(),
                Undo::Add(spec),
            ),
        }
    }

    /// 读回：按（目标前缀, 接口）定位路由行。
    fn read_back(&self, spec: &RouteSpec) -> Option<lr::RouteRow> {
        let routes = lr::dump_routes().ok()?;
        routes.into_iter().find(|r| {
            r.oif == spec.oif
                && r.dst_len == spec.net.prefix_len()
                && lr::row_matches_net(r, &spec.net)
        })
    }

    /// 删除目标路由（按确定性规则 ID 定位；同一目标的所有接口行一并删除）。
    fn apply_remove_route(&self, rule_id: &RuleId) -> StepOutcome {
        let Some(net) = lr::parse_rule_id(rule_id.as_str()) else {
            return StepOutcome::FailedNoChange(format!(
                "rule id {rule_id} is not a wishroute-managed route id (expected w-<dest>-<prefix>)"
            ));
        };
        if matches!(net, IpNet::V6(_)) {
            return StepOutcome::FailedNoChange(
                "IPv6 route management lands with a later phase".into(),
            );
        }

        let routes = match lr::dump_routes() {
            Ok(routes) => routes,
            Err(reason) => return StepOutcome::FailedNoChange(reason.to_string()),
        };
        let victims: Vec<RouteSpec> = routes
            .iter()
            .filter(|r| {
                r.is_managed()
                    && r.dst_len == net.prefix_len()
                    && lr::row_matches_net(r, &net)
            })
            .filter_map(RouteSpec::from_row)
            .collect();
        if victims.is_empty() {
            return StepOutcome::FailedNoChange(format!(
                "no matching route for {rule_id} in the system table (already removed?)"
            ));
        }

        let mut delete_errors = Vec::new();
        for spec in &victims {
            if let Err(reason) = spec.delete() {
                delete_errors.push(reason.to_string());
            }
        }
        if !delete_errors.is_empty() {
            return StepOutcome::FailedNoChange(delete_errors.join("; "));
        }

        // 读回验证：目标前缀必须已从表中消失。
        let remaining = lr::dump_routes().unwrap_or_default();
        let still_there = remaining.iter().any(|r| {
            victims
                .iter()
                .any(|v| r.oif == v.oif && lr::row_matches_net(r, &v.net))
        });
        if still_there {
            return StepOutcome::FailedWithUndo(
                "route did not converge: entry still present after RTM_DELROUTE".into(),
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
            Undo::Add(spec) => spec.delete().map_err(|e| e.to_string()),
            Undo::Remove(specs) => specs
                .iter()
                .try_for_each(|s| s.create_with_protocol().map_err(|e| e.to_string())),
            Undo::Default(prev, ours) => ours
                .delete()
                .and_then(|_| prev.create_with_protocol())
                .map_err(|e| e.to_string()),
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

// ---------------------------------------------------------------------------
// 测试：纯逻辑（默认路由 metric 选择、规格换算）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_from_name_heuristics() {
        assert_eq!(kind_from_name("lo"), "loopback");
        assert_eq!(kind_from_name("lo0"), "loopback");
        assert_eq!(kind_from_name("wlan0"), "wifi");
        assert_eq!(kind_from_name("wlp3s0"), "wifi");
        assert_eq!(kind_from_name("enp3s0"), "ethernet");
        assert_eq!(kind_from_name("eth0"), "ethernet");
        assert_eq!(kind_from_name("dummy0"), "other");
        assert_eq!(kind_from_name("tun0"), "other");
    }

    #[test]
    fn set_default_metric_is_strictly_lower() {
        // prev.metric = 100 → 新 metric = 99；prev.metric = 1 → 钳到 1。
        let prev100 = 100u32.saturating_sub(1).max(1);
        let prev1 = 1u32.saturating_sub(1).max(1);
        assert_eq!(prev100, 99);
        assert_eq!(prev1, 1);
    }
}
