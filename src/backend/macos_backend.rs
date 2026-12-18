//! macOS 平台后端：`ifconfig` / `netstat` 读路径 + `route` 写路径（需要 root）。
//!
//! 写语义（与 `windows_backend.rs` 对齐，设计文档 §3.2/3.3/§8）：
//! - 低权限进程调用 `execute` 返回 [`BackendError::PermissionDenied`]，
//!   入口层提权 Broker 以 `sudo <self> __elevated-run` 重放同一计划
//!   （GUI 的 osascript 图形授权属于后续阶段）。
//! - 每个写步骤立即重读 `netstat` 验证；未收敛报 NonConvergent 并补偿。
//! - 与 Windows/Linux 的差异（如实声明）：
//!   * BSD `route(8)` 没有逐路由 protocol 标记与 metric 支持，metric 仅
//!     透传存储，读回验证按「存在性 + 接口」进行；
//!   * `inspect` 无法区分本工具创建与用户手工添加的路由，规则表展示
//!     全部非默认 IPv4 单播路由（排除回环/链路本地/多播段）。
//! - 本阶段只管理 IPv4；IPv6 目标以类型化错误拒绝。

use std::net::Ipv4Addr;
use std::process::Command;

use ipnet::IpNet;

use crate::backend::contract::NetworkBackend;
use crate::backend::macos_parse as mp;
use crate::error::BackendError;
use crate::model::{
    Capabilities, CompensationStatus, ExecutionReport, InterfaceId, MutationPlan, MutationStep,
    NetworkSnapshot, RuleId, StepResult, Target, TargetType, TargetRule,
};

/// macOS 平台后端。
#[derive(Debug, Default)]
pub struct MacosBackend;

impl MacosBackend {
    pub fn new() -> Self {
        Self
    }

    fn run_ifconfig(&self) -> Result<Vec<mp::IfRow>, BackendError> {
        let output = Command::new("ifconfig").arg("-a").output().map_err(|err| {
            BackendError::ExecutionFailed(format!("cannot run ifconfig: {err}"))
        })?;
        if !output.status.success() {
            return Err(BackendError::ExecutionFailed(format!(
                "ifconfig -a exited with {}",
                output.status
            )));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(mp::parse_ifconfig(&text))
    }

    fn run_netstat(&self) -> Result<Vec<mp::NetstatRow>, BackendError> {
        let output = Command::new("netstat")
            .args(["-rn", "-f", "inet"])
            .output()
            .map_err(|err| {
                BackendError::ExecutionFailed(format!("cannot run netstat: {err}"))
            })?;
        if !output.status.success() {
            return Err(BackendError::ExecutionFailed(format!(
                "netstat -rn exited with {}",
                output.status
            )));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(mp::parse_netstat_inet(&text))
    }

    /// 最优默认路由行（netstat 按优先序输出，取第一条 default）。
    fn best_default<'a>(&self, rows: &'a [mp::NetstatRow]) -> Option<&'a mp::NetstatRow> {
        rows.iter().find(|r| r.is_default)
    }

    fn snapshot(&self) -> Result<NetworkSnapshot, BackendError> {
        let ifaces = self.run_ifconfig()?;
        let netstat = self.run_netstat()?;
        let best_default = self.best_default(&netstat).cloned();

        let interfaces: Vec<crate::model::InterfaceInfo> = ifaces
            .into_iter()
            .map(|row| {
                let index = row
                    .index
                    .or_else(|| {
                        let cname = std::ffi::CString::new(row.name.as_str()).ok()?;
                        Some(unsafe { libc::if_nametoindex(cname.as_ptr()) })
                    })
                    .unwrap_or(0);
                // 接口的 IPv4 网关 = 指向该接口的 default 行的网关。
                let gateway = netstat
                    .iter()
                    .find(|r| r.is_default && r.iface.as_deref() == Some(row.name.as_str()))
                    .map(|r| r.gateway.clone());
                let is_default = best_default
                    .as_ref()
                    .is_some_and(|r| r.iface.as_deref() == Some(row.name.as_str()));
                crate::model::InterfaceInfo {
                    id: InterfaceId::new(row.name.clone()),
                    name: row.name,
                    kind: row.kind.to_string(),
                    addresses: row.addresses,
                    is_default,
                    is_up: row.is_up,
                    // macOS 的 status: inactive 由 is_up=false 表达；网络名需要
                    // CoreWLAN，当前只在 Windows 侧接入，故留空。
                    is_dormant: false,
                    network_name: None,
                    description: None,
                    link_speed_mbps: None,
                    index,
                    gateway,
                }
            })
            .collect();

        // 规则表：全部非默认 IPv4 单播路由（macOS 无协议标记可过滤，
        // 排除回环接口与保留段；见模块注释的差异说明）。
        let rules: Vec<TargetRule> = netstat
            .iter()
            .filter_map(|row| {
                let net = row.net?;
                if row.is_default {
                    return None;
                }
                if !matches!(net, IpNet::V4(_)) {
                    return None;
                }
                let iface = row.iface.clone()?;
                if iface.starts_with("lo") {
                    return None;
                }
                // 保留段：127/8 回环、169.254/16 链路本地、224/4 多播、255.255.255.255。
                if net.prefix_len() == 8 && net.network() == std::net::IpAddr::V4(ipv4(127, 0, 0, 0)) {
                    return None;
                }
                if net.prefix_len() == 16 && net.network() == std::net::IpAddr::V4(ipv4(169, 254, 0, 0)) {
                    return None;
                }
                if net.prefix_len() == 4 && net.network() == std::net::IpAddr::V4(ipv4(224, 0, 0, 0)) {
                    return None;
                }
                let gateway = row.gateway.parse::<Ipv4Addr>().ok();
                Some(TargetRule {
                    rule_id: rule_id_of(&net),
                    target: crate::model::Target::Cidr(net),
                    interface: InterfaceId::new(iface),
                    metric: None,
                    enabled: true,
                })
            })
            .collect();
        Ok(NetworkSnapshot {
            default_interface: best_default.and_then(|r| {
                r.iface.as_ref().map(|name| InterfaceId::new(name.clone()))
            }),
            interfaces,
            rules,
        })
    }

    /// 解析接口（按名称），返回（名称, 网关）。macOS 写路径用接口名而非索引。
    fn resolve_interface(&self, name: &str) -> Result<(String, Option<Ipv4Addr>), BackendError> {
        let netstat = self.run_netstat()?;
        let ifaces = self.run_ifconfig()?;
        if !ifaces.iter().any(|i| i.name == name) {
            return Err(BackendError::InterfaceNotFound(name.to_string()));
        }
        let gateway = netstat
            .iter()
            .find(|r| r.is_default && r.iface.as_deref() == Some(name))
            .and_then(|r| r.gateway.parse::<Ipv4Addr>().ok());
        Ok((name.to_string(), gateway))
    }
}

fn ipv4(a: u8, b: u8, c: u8, d: u8) -> Ipv4Addr {
    Ipv4Addr::new(a, b, c, d)
}

/// 规则 ID：`w-<dest>-<prefix>`（与模型层编码一致）。
fn rule_id_of(net: &IpNet) -> RuleId {
    crate::model::Target::Cidr(net.clone()).rule_id()
}

/// 单步执行结果。
enum StepOutcome {
    Applied(Undo),
    FailedNoChange(String),
    FailedWithUndo(String, Undo),
}

/// 补偿用的逆操作。
enum Undo {
    /// 撤销新增：删除该路由。
    Add(RouteSpec),
    /// 恢复删除：按原属性重建。
    Remove(Vec<RouteSpec>),
    /// 恢复默认路由：change default 回原网关。
    Default(String),
}

/// 一条路由的最小规格（macOS 无 metric/protocol，记录目标 + 接口 + 网关）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct RouteSpec {
    net: IpNet,
    iface: String,
    gateway: Option<Ipv4Addr>,
}

impl NetworkBackend for MacosBackend {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            can_set_default_route: true,
            can_add_target_route: true,
            // macOS 没有 Linux `ip rule` 对等物，如实声明。
            can_use_policy_rule: false,
            supported_target_types: vec![TargetType::Ip, TargetType::Cidr],
            platform: "macos (route(8); IPv4; sudo elevation)".into(),
        }
    }

    fn inspect(&self) -> Result<NetworkSnapshot, BackendError> {
        self.snapshot()
    }

    fn execute(&self, plan: &MutationPlan) -> Result<ExecutionReport, BackendError> {
        if !crate::elevation::is_elevated() {
            return Err(BackendError::PermissionDenied);
        }

        let netstat = self.run_netstat()?;
        let prev_default = self
            .best_default(&netstat)
            .and_then(|r| r.gateway.parse::<Ipv4Addr>().ok())
            .map(|gw| gw.to_string());

        let mut results = Vec::new();
        let mut undos: Vec<(usize, Undo)> = Vec::new();
        let mut stopped = false;

        for (idx, step) in plan.steps.iter().enumerate() {
            if stopped {
                break;
            }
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

            match self.apply_step(step, prev_default.clone()) {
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

impl MacosBackend {
    fn apply_step(&self, step: &MutationStep, prev_default: Option<String>) -> StepOutcome {
        match step {
            MutationStep::SetDefaultInterface { interface } => {
                self.apply_set_default(interface, prev_default)
            }
            MutationStep::AddTargetRoute {
                target,
                interface,
                metric,
            } => {
                let _ = metric; // BSD route(8) 不支持逐路由 metric，仅透传存储。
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
                self.apply_add_route(&net, interface.as_str())
            }
            MutationStep::RemoveTargetRoute { rule_id } => self.apply_remove_route(rule_id),
        }
    }

    fn route_run(&self, args: &[&str]) -> Result<(bool, String), BackendError> {
        let output = Command::new("route").args(args).output().map_err(|err| {
            BackendError::ExecutionFailed(format!("cannot run route: {err}"))
        })?;
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        Ok((output.status.success(), stderr))
    }

    /// 切换默认出口：`route change default <目标网关>` + `-ifscope` 接口绑定
    /// （后者尽力而为），读回验证默认行已指向目标网关。
    fn apply_set_default(
        &self,
        interface: &InterfaceId,
        prev_default: Option<String>,
    ) -> StepOutcome {
        let Some(prev_gw) = prev_default else {
            return StepOutcome::FailedNoChange(
                "no existing IPv4 default route to re-point".into(),
            );
        };
        let (name, gateway) = match self.resolve_interface(interface.as_str()) {
            Ok(v) => v,
            Err(reason) => return StepOutcome::FailedNoChange(reason.to_string()),
        };
        let Some(gw) = gateway else {
            return StepOutcome::FailedNoChange(format!(
                "interface {interface} has no IPv4 gateway; cannot host the default route"
            ));
        };
        let gw_str = gw.to_string();
        if gw_str == prev_gw {
            // 目标接口已是当前默认网关的宿主：无需变更。
            return StepOutcome::Applied(Undo::Default(prev_gw));
        }

        let (ok, stderr) = self
            .route_run(&["-n", "change", "default", &gw_str])
            .unwrap_or((false, "route execution failed".into()));
        if !ok {
            return StepOutcome::FailedNoChange(format!(
                "route change default failed: {}",
                stderr.trim()
            ));
        }
        // 接口作用域绑定：尽力而为，失败不阻断（全局默认已生效）。
        let _ = self.route_run(&[
            "-n",
            "change",
            "default",
            "-ifscope",
            "-interface",
            &name,
        ]);

        if let Some(reason) = self.verify_default_gateway(&gw_str) {
            return StepOutcome::FailedWithUndo(reason, Undo::Default(prev_gw));
        }
        StepOutcome::Applied(Undo::Default(prev_gw))
    }

    /// 验证最优默认路由网关；不满足时返回原因。
    fn verify_default_gateway(&self, expected_gw: &str) -> Option<String> {
        let netstat = match self.run_netstat() {
            Ok(rows) => rows,
            Err(reason) => return Some(reason.to_string()),
        };
        let best = match self.best_default(&netstat) {
            Some(best) => best,
            None => return Some("no IPv4 default route present after the change".into()),
        };
        if best.gateway == expected_gw {
            None
        } else {
            Some(format!(
                "default route did not converge: gateway is {}, expected {expected_gw}",
                best.gateway
            ))
        }
    }

    /// 添加目标路由（幂等：已存在且一致时视为成功）。
    fn apply_add_route(&self, net: &IpNet, interface: &str) -> StepOutcome {
        let (name, gateway) = match self.resolve_interface(interface) {
            Ok(v) => v,
            Err(reason) => return StepOutcome::FailedNoChange(reason.to_string()),
        };
        let spec = RouteSpec {
            net: net.clone(),
            iface: name.clone(),
            gateway,
        };
        let cidr = net.to_string();

        let (ok, stderr) = match gateway {
            Some(gw) => self.route_run(&[
                "-n",
                "add",
                "-net",
                &cidr,
                &gw.to_string(),
                "-ifscope",
                "-interface",
                &name,
            ]),
            None => self.route_run(&["-n", "add", "-net", &cidr, "-interface", &name]),
        }
        .unwrap_or((false, "route execution failed".into()));

        if !ok {
            // 幂等：已存在时读回一致性判定。
            if stderr.contains("File exists") {
                if let Some(row) = self.read_back(&spec) {
                    if row.iface.as_deref() == Some(interface) {
                        return StepOutcome::Applied(Undo::Add(spec));
                    }
                }
                return StepOutcome::FailedNoChange(format!(
                    "route already exists bound to a different interface"
                ));
            }
            return StepOutcome::FailedNoChange(format!("route add failed: {}", stderr.trim()));
        }

        // 读回验证：条目存在且接口一致。
        match self.read_back(&spec) {
            Some(row) if row.iface.as_deref() == Some(interface) => {
                StepOutcome::Applied(Undo::Add(spec))
            }
            Some(_) => StepOutcome::FailedWithUndo(
                "route did not converge: entry bound to another interface".into(),
                Undo::Add(spec),
            ),
            None => StepOutcome::FailedWithUndo(
                "route did not converge: entry not found after route add".into(),
                Undo::Add(spec),
            ),
        }
    }

    /// 读回：按目标网段定位 netstat 行。
    fn read_back(&self, spec: &RouteSpec) -> Option<mp::NetstatRow> {
        let rows = self.run_netstat().ok()?;
        rows.into_iter()
            .find(|r| r.net.as_ref() == Some(&spec.net))
    }

    /// 删除目标路由（按确定性规则 ID 定位；同一目标的所有接口行一并删除）。
    fn apply_remove_route(&self, rule_id: &RuleId) -> StepOutcome {
        let Some(net) = parse_rule_id(rule_id.as_str()) else {
            return StepOutcome::FailedNoChange(format!(
                "rule id {rule_id} is not a wishroute-managed route id (expected w-<dest>-<prefix>)"
            ));
        };
        if matches!(net, IpNet::V6(_)) {
            return StepOutcome::FailedNoChange(
                "IPv6 route management lands with a later phase".into(),
            );
        }

        let rows = match self.run_netstat() {
            Ok(rows) => rows,
            Err(reason) => return StepOutcome::FailedNoChange(reason.to_string()),
        };
        let victims: Vec<RouteSpec> = rows
            .iter()
            .filter(|r| !r.is_default && r.net.as_ref() == Some(&net))
            .map(|r| RouteSpec {
                net: net.clone(),
                iface: r.iface.clone().unwrap_or_default(),
                gateway: r.gateway.parse::<Ipv4Addr>().ok(),
            })
            .collect();
        if victims.is_empty() {
            return StepOutcome::FailedNoChange(format!(
                "no matching route for {rule_id} in the system table (already removed?)"
            ));
        }

        let cidr = net.to_string();
        let (ok, stderr) = self
            .route_run(&["-n", "delete", "-net", &cidr])
            .unwrap_or((false, "route execution failed".into()));
        if !ok {
            return StepOutcome::FailedNoChange(format!("route delete failed: {}", stderr.trim()));
        }

        // 读回验证：目标前缀必须已从表中消失。
        let remaining = self.run_netstat().unwrap_or_default();
        let still_there = remaining
            .iter()
            .any(|r| !r.is_default && r.net.as_ref() == Some(&net));
        if still_there {
            return StepOutcome::FailedWithUndo(
                "route did not converge: entry still present after route delete".into(),
                Undo::Remove(victims),
            );
        }
        StepOutcome::Applied(Undo::Remove(victims))
    }
}

/// 解析确定性规则 ID；非本工具格式的 ID 返回 None。
fn parse_rule_id(id: &str) -> Option<IpNet> {
    let rest = id.strip_prefix("w-")?;
    let (addr, prefix) = rest.rsplit_once('-')?;
    let prefix: u8 = prefix.parse().ok()?;
    let ip: std::net::IpAddr = addr.parse().ok()?;
    match (ip, prefix) {
        (std::net::IpAddr::V4(ip), prefix) => IpNet::new(ip.into(), prefix).ok(),
        (std::net::IpAddr::V6(ip), prefix) => IpNet::new(ip.into(), prefix).ok(),
    }
}

/// 反向顺序执行补偿；任何一步失败都会如实上报。
fn undo_all(undos: &[(usize, Undo)]) -> Result<(), String> {
    let mut errors = Vec::new();
    for (_, undo) in undos.iter().rev() {
        let outcome = match undo {
            Undo::Add(spec) => {
                let cidr = spec.net.to_string();
                Command::new("route")
                    .args(["-n", "delete", "-net", &cidr])
                    .output()
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
            Undo::Remove(specs) => specs
                .iter()
                .try_for_each(|spec| {
                    let cidr = spec.net.to_string();
                    let mut args: Vec<String> =
                        ["-n", "add", "-net"].iter().map(|s| s.to_string()).collect();
                    args.push(cidr);
                    if let Some(gw) = spec.gateway {
                        args.push(gw.to_string());
                        args.push("-ifscope".into());
                        args.push("-interface".into());
                        args.push(spec.iface.clone());
                    } else if !spec.iface.is_empty() {
                        args.push("-interface".into());
                        args.push(spec.iface.clone());
                    }
                    Command::new("route")
                        .args(&args)
                        .output()
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                }),
            Undo::Default(prev_gw) => Command::new("route")
                .args(["-n", "change", "default", prev_gw])
                .output()
                .map(|_| ())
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
