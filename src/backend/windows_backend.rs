//! Windows 后端：IP Helper 读路径 + IPv4 路由 / 接口跃点数写路径（需管理员权限）。
//!
//! 写语义（设计文档 §3.2/3.3/§8）：
//! - 低权限进程调用 `execute` 时返回 `PermissionDenied`，由入口层
//!   （CLI / GUI）的提权 Broker 拉起 elevated helper 重放同一计划。
//! - 每个写步骤立即读回验证；未收敛报告失败并中断。
//! - 执行前快照涉事接口的跃点数与已创建的路由；中途失败按反向顺序
//!   补偿已成功步骤，结果如实写进 `ExecutionReport::compensation`。
//! - 默认出口切换通过**接口 IPv4 跃点数**实现（见 `windows_route` 模块注释）：
//!   只改 `0.0.0.0/0` 行在 Windows 上既不合法也不稳定，因为选路比较的是
//!   `接口跃点数 + 路由偏移`，且自动跃点数会在链路变化时重新发布默认路由。
//! - `can_use_policy_rule` 保持 false：Windows 没有策略规则表，
//!   目标绑定通过显式静态路由实现。

use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::time::Duration;

use windows_sys::Win32::NetworkManagement::IpHelper::MIB_IPFORWARD_ROW2;

use crate::backend::contract::NetworkBackend;
use crate::backend::{self_inspect, windows_route as wr};
use crate::error::BackendError;
use crate::model::{
    Capabilities, CompensationStatus, ExecutionReport, InterfaceId, InterfaceInfo, MutationPlan,
    MutationStep, NetworkSnapshot, StepResult, Target, TargetType, TargetRule,
};

/// 默认出口收敛验证的重试次数与间隔（Windows 重算路由需要极短时间）。
const VERIFY_TRIES: usize = 3;
const VERIFY_DELAY_MS: u64 = 200;

/// 有资格承接默认出口的接口 ifIndex 集合（链路就绪 / 就绪中 + 有 IPv4 网关）。
///
/// 路由表里可能残留已断开接口的 0.0.0.0/0（例如静态配置或之前固定过跃点数），
/// 只按有效跃点数选路会把断开的网卡误判成默认出口。展示、验证与切换规划必须
/// 共用这一资格集合，与 `InterfaceInfo::can_host_default` 保持同一口径。
fn eligible_default_indices(snapshot: &NetworkSnapshot) -> HashSet<u32> {
    snapshot
        .interfaces
        .iter()
        .filter(|i| i.can_host_default())
        .map(|i| i.index)
        .collect()
}

/// Windows 平台后端。
#[derive(Debug, Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    pub fn new() -> Self {
        Self
    }

    /// 当前快照（接口 + 管理的目标路由）。
    ///
    /// 默认出口以**路由表的有效跃点数**为准覆盖只读自检的接口跃点数回退推断，
    /// 且只在有资格承接默认出口的接口（链路就绪 / 就绪中 + 有 IPv4 网关）中竞争，
    /// 保证“界面显示 / 按钮可用性 / 写路径验证”三处使用同一口径。
    fn snapshot(&self) -> Result<NetworkSnapshot, BackendError> {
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

        let eligible = eligible_default_indices(&snapshot);
        let default_indices: Vec<u32> = table
            .iter()
            .filter(|r| wr::is_default_row(r) && eligible.contains(&r.InterfaceIndex))
            .map(|r| r.InterfaceIndex)
            .collect();
        if !default_indices.is_empty() {
            let metrics = wr::interface_metrics(&default_indices);
            if let Some(best) = wr::best_default_row(&table, &metrics, &eligible) {
                let index = table[best].InterfaceIndex;
                // 按 ifIndex 打标（而非名字），友好名重复时不会误标多行。
                for iface in snapshot.interfaces.iter_mut() {
                    iface.is_default = iface.index == index;
                }
                if let Some(name) = snapshot
                    .interfaces
                    .iter()
                    .find(|i| i.index == index)
                    .map(|i| i.name.clone())
                {
                    snapshot.default_interface = Some(InterfaceId::new(name));
                }
            }
        }
        Ok(snapshot)
    }

    /// 按接口名取（ifIndex, 网关）。
    fn resolve_interface(&self, name: &str) -> Result<(u32, Option<Ipv4Addr>), BackendError> {
        let snapshot = self_inspect::inspect_windows()?;
        let info = pick_interface(&snapshot.interfaces, name)
            .ok_or_else(|| BackendError::InterfaceNotFound(name.to_string()))?;
        let gateway = info
            .gateway
            .as_deref()
            .and_then(|g| g.parse::<Ipv4Addr>().ok());
        Ok((info.index, gateway))
    }

    /// 验证有效跃点数最优的默认路由是否指向 `if_index`（断开的接口不算候选）。
    fn verify_default_points_to(&self, if_index: u32) -> Result<(), String> {
        let snapshot = self_inspect::inspect_windows().map_err(|err| err.to_string())?;
        let eligible = eligible_default_indices(&snapshot);
        let table = wr::get_forward_table().map_err(|err| err.to_string())?;
        let indices: Vec<u32> = table
            .iter()
            .filter(|r| wr::is_default_row(r) && eligible.contains(&r.InterfaceIndex))
            .map(|r| r.InterfaceIndex)
            .collect();
        let metrics = wr::interface_metrics(&indices);
        let Some(best) = wr::best_default_row(&table, &metrics, &eligible) else {
            return Err("变更后系统里没有任何可用的 IPv4 默认路由".into());
        };
        let row = table[best];
        if row.InterfaceIndex == if_index {
            return Ok(());
        }
        let effective = wr::effective_metric(
            *metrics.get(&row.InterfaceIndex).unwrap_or(&0),
            row.Metric,
        );
        Err(format!(
            "默认出口未收敛：有效跃点数最优的默认路由仍在 ifIndex {}（{effective}），期望 ifIndex {if_index}",
            row.InterfaceIndex
        ))
    }
}

/// 按名字（或 id）在快照里挑接口。
///
/// Windows 的友好名可能重复（板载与扩展坞都叫“以太网”），此时优先取
/// “能承接默认出口”的那个，再保留先出现者，避免把操作打到另一块网卡上。
fn pick_interface<'a>(interfaces: &'a [InterfaceInfo], name: &str) -> Option<&'a InterfaceInfo> {
    let mut matches = interfaces
        .iter()
        .filter(|i| i.name == name || i.id.as_str() == name);
    let first = matches.next()?;
    Some(matches.fold(first, |best, cand| {
        if cand.can_host_default() && !best.can_host_default() {
            cand
        } else {
            best
        }
    }))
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
    /// 恢复默认出口：删掉补写的默认路由，并把涉事接口跃点数还原。
    DefaultSwitch {
        created: Option<MIB_IPFORWARD_ROW2>,
        metrics: Vec<wr::InterfaceMetric>,
    },
}

impl NetworkBackend for WindowsBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            can_set_default_route: true,
            can_add_target_route: true,
            // Windows 没有 Linux `ip rule` 的对等物，如实声明。
            can_use_policy_rule: false,
            supported_target_types: vec![TargetType::Ip, TargetType::Cidr],
            platform: "windows (IP Helper; IPv4 routes + interface metric; UAC elevation)".into(),
        }
    }

    fn inspect(&self) -> Result<NetworkSnapshot, BackendError> {
        self.snapshot()
    }

    fn execute(&self, plan: &MutationPlan) -> Result<ExecutionReport, BackendError> {
        // 需要管理员权限；入口层的 Broker 会在收到 PermissionDenied 时
        // 拉起 elevated helper 重放同一计划（设计文档 §7 按需提权）。
        if !crate::elevation::is_elevated() {
            return Err(BackendError::PermissionDenied);
        }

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

            match self.apply_step(step) {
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
    fn apply_step(&self, step: &MutationStep) -> StepOutcome {
        match step {
            MutationStep::SetDefaultInterface { interface } => self.apply_set_default(interface),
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

    /// 切换默认出口：把目标接口的 IPv4 跃点数压到其它默认出口接口之下
    /// （必要时补写一条默认路由），再按有效跃点数读回验证。
    fn apply_set_default(&self, interface: &InterfaceId) -> StepOutcome {
        // 1) 解析接口：需要 ifIndex、链路状态与 IPv4 网关。
        let snapshot = match self_inspect::inspect_windows() {
            Ok(snapshot) => snapshot,
            Err(err) => return StepOutcome::FailedNoChange(err.to_string()),
        };
        let Some(info) = pick_interface(&snapshot.interfaces, interface.as_str()) else {
            return StepOutcome::FailedNoChange(format!(
                "接口 {interface} 不在当前列表里（可能刚断开或尚未完成配置，请刷新后重试）"
            ));
        };
        let index = info.index;
        if !info.can_host_default() {
            let mut reasons: Vec<&str> = Vec::new();
            if !(info.is_up || info.is_dormant) {
                reasons.push("链路未就绪");
            } else if info.is_dormant && !info.is_up {
                reasons.push("链路正在就绪");
            }
            if info.gateway.is_none() {
                reasons.push("无 IPv4 网关");
            }
            return StepOutcome::FailedNoChange(format!(
                "接口 {}（ifIndex {index}）{}，无法承接默认出口",
                info.name,
                reasons.join("、")
            ));
        }
        let Some(gw) = info
            .gateway
            .as_deref()
            .and_then(|g| g.parse::<Ipv4Addr>().ok())
        else {
            return StepOutcome::FailedNoChange(format!(
                "接口 {} 的网关不是 IPv4 地址，本阶段只支持 IPv4 默认出口",
                info.name
            ));
        };

        // 2) 涉事接口 = 当前所有有资格且持有默认路由的接口 + 目标接口。
        //    不考虑已断开接口残留的默认路由，避免去改一块断开网卡的跃点数。
        let eligible = eligible_default_indices(&snapshot);
        let table = match wr::get_forward_table() {
            Ok(table) => table,
            Err(err) => return StepOutcome::FailedNoChange(err.to_string()),
        };
        let mut involved: Vec<u32> = table
            .iter()
            .filter(|r| wr::is_default_row(r) && eligible.contains(&r.InterfaceIndex))
            .map(|r| r.InterfaceIndex)
            .collect();
        involved.push(index);
        involved.sort_unstable();
        involved.dedup();
        let mut current: Vec<(u32, u32)> = Vec::new();
        for if_index in &involved {
            match wr::get_interface_metric(*if_index) {
                Ok(metric) => current.push((metric.index, metric.metric)),
                Err(err) => return StepOutcome::FailedNoChange(err.to_string()),
            }
        }

        // 3) 写入跃点数（记录改前快照，任何一步失败都由补偿还原）。
        let mut saved: Vec<wr::InterfaceMetric> = Vec::new();
        for (if_index, metric) in wr::metric_plan(&current, index) {
            match wr::pin_interface_metric(if_index, metric) {
                Ok(before) => saved.push(before),
                Err(err) => {
                    return StepOutcome::FailedWithUndo(
                        format!("设置接口跃点数失败（ifIndex {if_index} -> {metric}）：{err}"),
                        Undo::DefaultSwitch {
                            created: None,
                            metrics: saved,
                        },
                    );
                }
            }
        }

        // 4) 目标接口若仍没有 0.0.0.0/0 行（例如静态配置禁用了自动默认路由），
        //    补写一条经其网关的管理路由。
        let mut created: Option<MIB_IPFORWARD_ROW2> = None;
        let after = match wr::get_forward_table() {
            Ok(after) => after,
            Err(err) => {
                return StepOutcome::FailedWithUndo(
                    err.to_string(),
                    Undo::DefaultSwitch {
                        created: None,
                        metrics: saved,
                    },
                );
            }
        };
        if !after
            .iter()
            .any(|r| wr::is_default_row(r) && r.InterfaceIndex == index)
        {
            let net = ipnet::IpNet::new(std::net::IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
                .expect("0.0.0.0/0 is a valid network");
            match wr::build_route_row(&net, index, Some(gw), 0)
                .map_err(|err| err.to_string())
                .and_then(|row| wr::create_route(&row).map(|_| row).map_err(|err| err.to_string()))
            {
                Ok(row) => created = Some(row),
                Err(err) => {
                    return StepOutcome::FailedWithUndo(
                        format!("为 ifIndex {index} 补写默认路由失败：{err}"),
                        Undo::DefaultSwitch {
                            created: None,
                            metrics: saved,
                        },
                    );
                }
            }
        }

        // 5) 读回验证：有效跃点数最优的默认路由必须落在目标接口上。
        let mut reason: Option<String> = None;
        for attempt in 0..VERIFY_TRIES {
            match self.verify_default_points_to(index) {
                Ok(()) => {
                    reason = None;
                    break;
                }
                Err(text) => {
                    reason = Some(text);
                    if attempt + 1 < VERIFY_TRIES {
                        std::thread::sleep(Duration::from_millis(VERIFY_DELAY_MS));
                    }
                }
            }
        }
        let undo = Undo::DefaultSwitch {
            created,
            metrics: saved,
        };
        match reason {
            None => StepOutcome::Applied(undo),
            Some(text) => StepOutcome::FailedWithUndo(text, undo),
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
        let outcome: Result<(), String> = match undo {
            Undo::Add(row) => wr::delete_route(row).map_err(|e| e.to_string()),
            Undo::Remove(rows) => rows
                .iter()
                .try_for_each(|r| wr::create_route(r).map_err(|e| e.to_string())),
            Undo::DefaultSwitch { created, metrics } => {
                if let Some(row) = created {
                    if let Err(err) = wr::delete_route(row) {
                        errors.push(err.to_string());
                    }
                }
                metrics
                    .iter()
                    .rev()
                    .try_for_each(|saved| wr::restore_interface_metric(saved).map_err(|e| e.to_string()))
                    .map_err(|e| {
                        errors.push(e.clone());
                        e
                    })
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(name: &str, index: u32, up: bool, gateway: Option<&str>) -> InterfaceInfo {
        InterfaceInfo {
            id: InterfaceId::new(name),
            name: name.into(),
            kind: "ethernet".into(),
            addresses: Vec::new(),
            is_default: false,
            is_up: up,
            is_dormant: false,
            network_name: None,
            description: None,
            link_speed_mbps: None,
            index,
            gateway: gateway.map(str::to_string),
        }
    }

    /// 友好名重复时（板载与扩展坞都叫“以太网”）必须挑能承接默认出口的那块。
    #[test]
    fn duplicate_friendly_names_prefer_ready_interface() {
        let rows = vec![
            iface("以太网", 1, true, None),
            iface("以太网", 2, true, Some("192.168.9.1")),
        ];
        let picked = pick_interface(&rows, "以太网").expect("found");
        assert_eq!(picked.index, 2, "应优先选择有 IPv4 网关的那块网卡");
    }

    #[test]
    fn duplicate_names_keep_first_when_both_ready() {
        let rows = vec![
            iface("以太网", 1, true, Some("10.0.0.1")),
            iface("以太网", 3, true, Some("10.0.1.1")),
        ];
        assert_eq!(pick_interface(&rows, "以太网").unwrap().index, 1);
    }

    #[test]
    fn unknown_name_resolves_to_none() {
        let rows = vec![iface("WLAN", 7, true, Some("192.168.1.1"))];
        assert!(pick_interface(&rows, "不存在").is_none());
    }

    /// 资格集合必须排除断开 / 无网关的接口：路由表覆盖默认出口时只认这个集合。
    #[test]
    fn eligible_default_indices_exclude_disconnected_and_gatewayless() {
        let interfaces = vec![
            iface("WLAN", 24, false, Some("10.113.99.253")),
            iface("以太网 2", 13, true, Some("10.10.227.253")),
            iface("vEthernet (Default Switch)", 36, true, None),
        ];
        let snapshot = NetworkSnapshot {
            interfaces,
            default_interface: None,
            rules: Vec::new(),
        };
        let eligible = eligible_default_indices(&snapshot);
        assert!(!eligible.contains(&24), "已断开的 WLAN 不能参与默认出口竞争");
        assert!(eligible.contains(&13), "在线的以太网应具备资格");
        assert!(!eligible.contains(&36), "无 IPv4 网关的接口不具备资格");
    }
}
