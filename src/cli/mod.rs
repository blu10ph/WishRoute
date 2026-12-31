//! CLI 入口：clap derive，子命令与核心操作一一对应。
//!
//! 输出约定：数据走 stdout，错误与提示走 stderr，任何错误返回非零退出码。

use clap::{Parser, Subcommand};
use serde::Serialize;

use crate::config::{load_config, save_config, PersistedRule};
use crate::error::BackendError;
use crate::i18n::{tr, tr_args};
use crate::model::{
    CompensationStatus, InterfaceId, MutationPlan, MutationStep, RuleId, StepStatus, Target,
};
use crate::{CoreService, ExecutionReport};

/// 把配置文件错误转成类型化错误。
fn config_error(err: Box<dyn std::error::Error>) -> BackendError {
    BackendError::ConfigError(err.to_string())
}

/// 把一条规则写入持久化配置（rule-add --save）。
fn persist_rule(rule: PersistedRule) -> Result<(), BackendError> {
    let mut config = load_config().map_err(config_error)?;
    config.upsert_rule(rule);
    save_config(&config).map_err(config_error)
}

/// 启用 / 停用持久化规则（设计文档 §6.1）：
/// - 停用：从系统路由移除（RemoveTargetRoute，按确定性 ID 覆盖全部接口行）；
/// - 启用：按配置定义重新写入（AddTargetRoute）；
/// - 只有系统变更成功才持久化意图，失败时配置保持原样，不吞掉失败。
fn apply_persisted_rule_state(
    service: &CoreService,
    target: &str,
    enabled: bool,
) -> Result<ExecutionReport, BackendError> {
    let mut config = load_config().map_err(config_error)?;
    if !config.set_rule_enabled(target, enabled) {
        return Err(BackendError::RuleNotFound(format!(
            "{target} (not persisted; use rule-add --save first)"
        )));
    }
    let parsed = Target::parse(target)
        .map_err(|e| BackendError::InvalidTarget(format!("{target}: {e}")))?;
    let plan = if enabled {
        let steps: Vec<MutationStep> = config
            .rules
            .iter()
            .filter(|r| r.target == target && r.enabled)
            .map(|r| MutationStep::AddTargetRoute {
                target: parsed.clone(),
                interface: InterfaceId::new(r.interface.clone()),
                metric: r.metric,
            })
            .collect();
        if steps.is_empty() {
            return Err(BackendError::RuleNotFound(format!(
                "{target} (no enabled interface binding)"
            )));
        }
        MutationPlan::new(steps)
    } else {
        MutationPlan::single(MutationStep::RemoveTargetRoute {
            rule_id: parsed.rule_id(),
        })
    };
    let report = crate::elevation::run_with_broker(service, &plan)?;
    if report.is_success() {
        save_config(&config).map_err(config_error)?;
    }
    Ok(report)
}

/// 重新下发“配置里已启用、系统路由表中缺失”的规则。
///
/// Windows / macOS 上手工添加的路由只存在于活动路由表，接口断开重连或
/// 系统重启后会被清掉，而持久化配置仍记录着用户意图；这里按确定性
/// rule_id 对齐，只补缺失的条目。返回 None 表示无需改动。
fn apply_missing_rules(
    service: &CoreService,
) -> Result<Option<(MutationPlan, ExecutionReport)>, BackendError> {
    let config = load_config().map_err(config_error)?;
    let snapshot = service.inspect()?;
    let mut steps: Vec<crate::model::MutationStep> = Vec::new();
    for rule in config.rules.iter().filter(|r| r.enabled) {
        let Ok(target) = Target::parse(&rule.target) else {
            continue;
        };
        let id = target.rule_id().to_string();
        if snapshot.rules.iter().any(|r| r.rule_id.to_string() == id) {
            continue;
        }
        steps.push(crate::model::MutationStep::AddTargetRoute {
            target,
            interface: InterfaceId::new(rule.interface.clone()),
            metric: rule.metric,
        });
    }
    if steps.is_empty() {
        return Ok(None);
    }
    let plan = MutationPlan::new(steps);
    let report = crate::elevation::run_with_broker(service, &plan)?;
    Ok(Some((plan, report)))
}

/// 跨平台网络接口策略管理器
#[derive(Parser, Debug)]
#[command(name = "wishroute", about = "Network interface policy manager", version)]
pub struct Cli {
    /// 输出语言（如 zh-CN、en-US、ja-JP；也可用 exe 同级 locales/ 目录中的自定义语言）
    #[arg(long, global = true)]
    pub lang: Option<String>,

    /// 输出详细日志
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// 省略子命令（例如双击可执行文件）时默认启动图形界面。
    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// 实际要执行的子命令：无参数默认打开图形界面总览页。
pub fn effective_command(cli: &Cli) -> Commands {
    cli.command
        .clone()
        .unwrap_or(Commands::Gui { tab: GuiTab::Overview })
}

/// `gui --tab` 的取值：启动后直接停在哪个视图。
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum GuiTab {
    Overview,
    Interfaces,
    Rules,
    Settings,
}

impl GuiTab {
    fn to_key(self) -> crate::gui::TabKey {
        match self {
            GuiTab::Overview => crate::gui::TabKey::Overview,
            GuiTab::Interfaces => crate::gui::TabKey::Interfaces,
            GuiTab::Rules => crate::gui::TabKey::Rules,
            GuiTab::Settings => crate::gui::TabKey::Settings,
        }
    }
}

#[derive(Subcommand, Debug, Clone)]
pub enum Commands {
    /// 列出所有网络接口和当前默认出口
    List,

    /// 显示当前默认接口和目标规则
    Status {
        /// 以 JSON 输出（供脚本消费）
        #[arg(long)]
        json: bool,
    },

    /// 设置默认网络接口
    SetDefault {
        /// 接口名称（例如 "wlan0", "Wi-Fi"）
        interface: String,
    },

    /// 添加规则：目标 IP/CIDR -> 出口接口
    RuleAdd {
        /// 目标 IP 或 CIDR（例如 "10.0.0.0/8"）
        target: String,
        /// 出口接口名称
        interface: String,
        /// 可选路由 metric
        #[arg(long)]
        metric: Option<u32>,
        /// 同时持久化到配置文件（可用 rule-enable / rule-disable 管理）
        #[arg(long)]
        save: bool,
    },

    /// 删除目标规则
    RuleRemove {
        /// 规则 ID（来自 status 输出）
        rule_id: String,
    },

    /// 启用一条持久化规则（重新写入系统路由）
    RuleEnable {
        /// 目标（与配置中一致，如 "198.51.100.0/24"）
        target: String,
    },

    /// 停用一条持久化规则（从系统路由移除，配置中保留定义）
    RuleDisable {
        /// 目标（与配置中一致）
        target: String,
    },

    /// 重新下发所有“配置里已启用、系统路由表中缺失”的规则
    /// （接口重连 / 重启后活动路由会被系统清掉，用这条修复）
    RuleApply,

    /// 列出持久化规则及其在系统中的状态
    RuleList,

    /// 启动图形界面
    Gui {
        /// 启动后停在的视图（默认 overview）
        #[arg(long, value_name = "VIEW", default_value = "overview")]
        tab: GuiTab,
    },

    /// 内部子命令：提权 helper 以管理员身份重放计划（不对外展示）
    #[command(hide = true)]
    ElevatedRun {
        /// 计划 JSON 文件路径
        plan: std::path::PathBuf,
        /// 结果 JSON 文件路径
        result: std::path::PathBuf,
    },
}

/// 执行 CLI 命令，返回进程退出码。
pub fn run(cli: &Cli, service: &CoreService) -> Result<i32, BackendError> {
    if cli.verbose {
        eprintln!("backend: {}", service.capabilities().platform);
    }
    let command = effective_command(cli);
    match &command {
        Commands::List => {
            let snapshot = service.inspect()?;
            print_interfaces(&snapshot, cli.verbose);
            Ok(0)
        }

        Commands::Status { json } => {
            let snapshot = service.inspect()?;
            if *json {
                let out = StatusOutput::from_snapshot(&snapshot);
                println!("{}", serde_json::to_string_pretty(&out).map_err(|e| {
                    BackendError::Unknown(format!("json encode failed: {e}"))
                })?);
            } else {
                println!(
                    "{}: {}",
                    tr("cmd-status-default"),
                    snapshot
                        .default_interface
                        .as_ref()
                        .map(|i| i.to_string())
                        .unwrap_or_else(|| tr("cmd-status-default-none"))
                );
                print_interfaces(&snapshot, cli.verbose);
                println!("{}", tr("cmd-status-rules"));
                if snapshot.rules.is_empty() {
                    println!("  {}", tr("cmd-status-no-rules"));
                } else {
                    for rule in &snapshot.rules {
                        let metric = rule
                            .metric
                            .map(|m| format!(" metric {m}"))
                            .unwrap_or_default();
                        let state = if rule.enabled {
                            String::new()
                        } else {
                            " [disabled]".to_string()
                        };
                        println!(
                            "  {} -> {}{} [{}]{}",
                            rule.target.to_canonical_string(),
                            rule.interface,
                            metric,
                            rule.rule_id,
                            state
                        );
                    }
                }
            }
            Ok(0)
        }

        Commands::SetDefault { interface } => {
            let snapshot = service.inspect()?;
            let iface = InterfaceId::new(interface);
            if snapshot.interface(&iface).is_none() {
                return Err(BackendError::InterfaceNotFound(iface.to_string()));
            }
            let plan = MutationPlan::single(MutationStep::SetDefaultInterface {
                interface: iface,
            });
            let report = crate::elevation::run_with_broker(service, &plan)?;
            print_report(&plan, &report);
            if report.is_success() {
                if let Some(applied) = plan.steps.first() {
                    if let MutationStep::SetDefaultInterface { interface } = applied {
                        println!("{}", tr_args("cmd-set-default-applied", &[("interface", interface.as_str())]));
                    }
                }
            }
            Ok(report.exit_code())
        }

        Commands::RuleAdd {
            target,
            interface,
            metric,
            save,
        } => {
            let target = Target::parse(target)
                .map_err(|e| BackendError::InvalidTarget(format!("{target}: {e}")))?;
            let snapshot = service.inspect()?;
            let iface = InterfaceId::new(interface);
            if snapshot.interface(&iface).is_none() {
                return Err(BackendError::InterfaceNotFound(iface.to_string()));
            }
            let plan = MutationPlan::single(MutationStep::AddTargetRoute {
                target: target.clone(),
                interface: iface.clone(),
                metric: *metric,
            });
            let report = crate::elevation::run_with_broker(service, &plan)?;
            print_report(&plan, &report);
            if report.is_success() {
                println!(
                    "{}",
                    tr_args("cmd-rule-add-applied", &[
                        ("target", &target.to_canonical_string()),
                        ("interface", interface.as_str()),
                    ])
                );
                if *save {
                    persist_rule(PersistedRule {
                        target: target.to_canonical_string(),
                        interface: interface.clone(),
                        metric: *metric,
                        enabled: true,
                    })?;
                    println!(
                        "{}",
                        tr_args("cmd-rule-persist-applied", &[
                            ("target", &target.to_canonical_string()),
                            ("interface", interface.as_str()),
                        ])
                    );
                }
                // 更具体的系统直连网段会按最长前缀优先命中，提前提醒用户。
                let subnets = crate::backend::observe::connected_subnets(&snapshot.interfaces);
                let shadowed = crate::backend::observe::shadowing_directs(
                    &target.to_canonical_string(),
                    interface.as_str(),
                    &subnets,
                );
                if !shadowed.is_empty() {
                    let list = crate::backend::observe::format_directs(&shadowed);
                    println!(
                        "{}",
                        tr_args("cmd-rule-add-shadow", &[
                            ("subnets", &list),
                            ("interface", interface.as_str()),
                        ])
                    );
                }
            }
            Ok(report.exit_code())
        }

        Commands::RuleRemove { rule_id } => {
            let snapshot = service.inspect()?;
            let rule_id = RuleId::new(rule_id);
            if snapshot.rule(&rule_id).is_none() {
                return Err(BackendError::RuleNotFound(rule_id.to_string()));
            }
            let plan = MutationPlan::single(MutationStep::RemoveTargetRoute {
                rule_id: rule_id.clone(),
            });
            let report = crate::elevation::run_with_broker(service, &plan)?;
            print_report(&plan, &report);
            if report.is_success() {
                println!(
                    "{}",
                    tr_args("cmd-rule-remove-applied", &[("rule", rule_id.as_str())])
                );
                // 同步持久化层：被删除的规则不再保留为“启用”意图。
                let mut config = load_config().map_err(config_error)?;
                let before = config.rules.len();
                config.rules.retain(|r| {
                    Target::parse(&r.target)
                        .map(|t| t.rule_id() != rule_id)
                        .unwrap_or(true)
                });
                if config.rules.len() != before {
                    save_config(&config).map_err(config_error)?;
                }
            }
            Ok(report.exit_code())
        }

        Commands::RuleEnable { target } => {
            let report = apply_persisted_rule_state(service, target, true)?;
            if report.is_success() {
                println!("{}", tr_args("cmd-rule-enable-applied", &[("target", target)]));
            }
            Ok(report.exit_code())
        }

        Commands::RuleDisable { target } => {
            let report = apply_persisted_rule_state(service, target, false)?;
            if report.is_success() {
                println!("{}", tr_args("cmd-rule-disable-applied", &[("target", target)]));
            }
            Ok(report.exit_code())
        }

        Commands::RuleApply => match apply_missing_rules(service)? {
            None => {
                println!("{}", tr("cmd-rule-apply-none"));
                Ok(0)
            }
            Some((plan, report)) => {
                print_report(&plan, &report);
                if report.is_success() {
                    println!(
                        "{}",
                        tr_args("cmd-rule-apply-applied", &[("count", &plan.steps.len().to_string())])
                    );
                }
                Ok(report.exit_code())
            }
        },

        Commands::RuleList => {
            let config = load_config().map_err(config_error)?;
            let snapshot = service.inspect()?;
            println!("{}", tr("cmd-rule-list-header"));
            if config.rules.is_empty() {
                println!("  {}", tr("cmd-rule-list-empty"));
                return Ok(0);
            }
            let direct_subnets =
                crate::backend::observe::connected_subnets(&snapshot.interfaces);
            for r in &config.rules {
                let in_system = Target::parse(&r.target)
                    .ok()
                    .map(|t| snapshot.rule(&t.rule_id()).is_some())
                    .unwrap_or(false);
                let metric = r
                    .metric
                    .map(|m| format!(" metric {m}"))
                    .unwrap_or_default();
                let state = if !r.enabled {
                    tr("cmd-rule-state-disabled")
                } else if in_system {
                    tr("cmd-rule-state-active")
                } else {
                    tr("cmd-rule-state-stale")
                };
                let mut line = format!("  {} -> {}{}  {}", r.target, r.interface, metric, state);
                if r.enabled {
                    let shadowed = crate::backend::observe::shadowing_directs(
                        &r.target,
                        &r.interface,
                        &direct_subnets,
                    );
                    if !shadowed.is_empty() {
                        let list = crate::backend::observe::format_directs(&shadowed);
                        line.push(' ');
                        line.push_str(&tr_args("cmd-rule-list-shadow", &[("subnets", &list)]));
                    }
                }
                println!("{line}");
            }
            Ok(0)
        }

        Commands::Gui { tab } => {
            // 无参数（双击）启动时控制台已被分离，不能再向 stdout 打印，
            // 否则 Windows 上会因句柄失效触发 println 的写入失败 panic。
            if cli.command.is_some() {
                println!("{}", tr("cmd-gui-launching"));
            }
            crate::gui::launch(Some(tab.to_key()), cli.lang.as_deref())
                .map_err(BackendError::Unknown)?;
            Ok(0)
        }

        Commands::ElevatedRun { plan, result } => {
            // 提权 helper 入口：此刻已是管理员，直接执行并回传报告。
            // 不再触发 Broker，也不打印用户向文案。
            let plan_content = std::fs::read_to_string(plan).map_err(|err| {
                BackendError::ExecutionFailed(format!("cannot read plan file: {err}"))
            })?;
            let plan: MutationPlan = serde_json::from_str(&plan_content).map_err(|err| {
                BackendError::ExecutionFailed(format!("cannot parse plan file: {err}"))
            })?;
            let report = match service.apply(&plan) {
                Ok(report) => report,
                Err(err) => crate::model::ExecutionReport::new(vec![
                    crate::model::StepResult::Failed {
                        step_index: 0,
                        reason: err.to_string(),
                    },
                ]),
            };
            let content = serde_json::to_string_pretty(&report).map_err(|err| {
                BackendError::ExecutionFailed(format!("cannot encode report: {err}"))
            })?;
            std::fs::write(result, content).map_err(|err| {
                BackendError::ExecutionFailed(format!("cannot write result file: {err}"))
            })?;
            Ok(report.exit_code())
        }
    }
}

/// 打印接口列表。`show_all` 为 false 时收起驱动过滤器绑定。
fn print_interfaces(snapshot: &crate::model::NetworkSnapshot, show_all: bool) {
    println!("{}", tr("cmd-list-header"));
    let visible: Vec<&crate::model::InterfaceInfo> = snapshot
        .interfaces
        .iter()
        .filter(|i| show_all || !i.is_filter_binding())
        .collect();
    if visible.is_empty() {
        println!("  {}", tr("cmd-list-empty"));
        return;
    }
    let hidden = snapshot.interfaces.len() - visible.len();
    for i in visible {
        let state = if i.is_up {
            tr("cmd-list-up")
        } else if i.is_dormant {
            tr("gui-iface-dormant")
        } else {
            tr("cmd-list-down")
        };
        let default = if i.is_default {
            format!(" [{}]", tr("cmd-list-default"))
        } else {
            String::new()
        };
        // 网络名 / 网关 / ifIndex 是区分网卡的关键信息，之前只在结构体里
        // 存着没输出，导致命令行与界面都分不清哪块是有线、哪块是 Wi-Fi。
        let mut tail: Vec<String> = Vec::new();
        if let Some(network) = &i.network_name {
            tail.push(format!("{} {network}", tr("gui-iface-network")));
        }
        match &i.gateway {
            Some(gw) => tail.push(format!("{} {gw}", tr("gui-iface-gateway"))),
            None => tail.push(tr("gui-iface-blocked-no-gateway")),
        }
        if let Some(speed) = i.link_speed_mbps {
            tail.push(format!("{speed} Mbps"));
        }
        let addrs: Vec<&String> = i.addresses.iter().filter(|a| !a.contains(':')).collect();
        if !addrs.is_empty() {
            tail.push(addrs.iter().map(|a| a.as_str()).collect::<Vec<_>>().join(", "));
        }
        println!(
            "  {:<22} {:<10} #{:<4} {:<10} {}{}",
            i.name,
            tr(&format!("gui-iface-kind-{}", i.kind)),
            i.index,
            state,
            tail.join("  ·  "),
            default
        );
    }
    if hidden > 0 {
        println!(
            "  {}",
            tr_args("cmd-list-hidden-bindings", &[("count", &hidden.to_string())])
        );
    }
}

/// 打印执行报告。
fn print_report(plan: &MutationPlan, report: &ExecutionReport) {
    if plan.is_empty() {
        return;
    }
    println!("{}", tr("cmd-report-header"));
    for r in &report.results {
        let idx = r.step_index();
        let step = plan.steps.get(idx).map(|s| s.describe()).unwrap_or_default();
        let status = match r.status() {
            StepStatus::Applied => tr("cmd-report-applied"),
            StepStatus::Failed => tr_args("cmd-report-failed", &[("reason", r.reason().unwrap_or(""))]),
            StepStatus::Rejected => tr_args("cmd-report-rejected", &[("reason", r.reason().unwrap_or(""))]),
            StepStatus::NonConvergent => {
                tr_args("cmd-report-non-convergent", &[("reason", r.reason().unwrap_or(""))])
            }
        };
        println!("  - {step} → {status}");
    }
    match &report.compensation {
        CompensationStatus::NotNeeded => {}
        CompensationStatus::Succeeded => println!("  {}", tr("cmd-compensation-succeeded")),
        CompensationStatus::Failed { reason } => println!(
            "  {}",
            tr_args("cmd-compensation-failed", &[("reason", reason)])
        ),
    }
}

/// `status --json` 的输出结构（与设计文档 5.2 的示例一致）。
#[derive(Debug, Serialize)]
struct StatusOutput {
    default_interface: Option<String>,
    interfaces: Vec<InterfaceOut>,
    rules: Vec<RuleOut>,
}

#[derive(Debug, Serialize)]
struct InterfaceOut {
    name: String,
    r#type: String,
    addresses: Vec<String>,
    is_default: bool,
    is_up: bool,
    /// 链路正在就绪（已连接但仍在认证 / DHCP）。
    is_dormant: bool,
    /// 平台原生索引（Windows 的 ifIndex）：友好名重复时用它定位。
    index: u32,
    gateway: Option<String>,
    /// Wi-Fi 的网络名（SSID / 配置文件名）。
    network_name: Option<String>,
    description: Option<String>,
    link_speed_mbps: Option<u64>,
    /// 能否承接默认出口（GUI 按钮可点性与后端前置条件共用同一判定）。
    can_host_default: bool,
}

#[derive(Debug, Serialize)]
struct RuleOut {
    rule_id: String,
    target: String,
    interface: String,
    metric: Option<u32>,
    enabled: bool,
}

impl StatusOutput {
    fn from_snapshot(snapshot: &crate::model::NetworkSnapshot) -> Self {
        Self {
            default_interface: snapshot
                .default_interface
                .as_ref()
                .map(|i| i.to_string()),
            interfaces: snapshot
                .interfaces
                .iter()
                .map(|i| InterfaceOut {
                    name: i.name.clone(),
                    r#type: i.kind.clone(),
                    addresses: i.addresses.clone(),
                    is_default: i.is_default,
                    is_up: i.is_up,
                    is_dormant: i.is_dormant,
                    index: i.index,
                    gateway: i.gateway.clone(),
                    network_name: i.network_name.clone(),
                    description: i.description.clone(),
                    link_speed_mbps: i.link_speed_mbps,
                    can_host_default: i.can_host_default(),
                })
                .collect(),
            rules: snapshot
                .rules
                .iter()
                .map(|r| RuleOut {
                    rule_id: r.rule_id.to_string(),
                    target: r.target.to_canonical_string(),
                    interface: r.interface.to_string(),
                    metric: r.metric,
                    enabled: r.enabled,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::contract::NetworkBackend;
    use crate::backend::mock::{MockBackend, MockFault};
    use crate::model::{
        Capabilities, InterfaceInfo, NetworkSnapshot, StepResult, TargetType,
    };

    fn service() -> CoreService {
        CoreService::new(Box::new(MockBackend::demo()))
    }

    fn cli(command: Commands) -> Cli {
        Cli {
            lang: None,
            verbose: false,
            command: Some(command),
        }
    }

    /// 无参数（例如双击 exe）默认等价于 `gui --tab overview`；有子命令/help/version 维持 CLI 行为。
    #[test]
    fn no_arguments_defaults_to_gui_and_help_stays_cli() {
        use clap::Parser;

        let bare = Cli::try_parse_from(["wishroute"]).expect("bare invocation parses");
        assert!(bare.command.is_none(), "无子命令应解析成功");
        assert!(matches!(
            effective_command(&bare),
            Commands::Gui {
                tab: GuiTab::Overview
            }
        ));

        let lang_only = Cli::try_parse_from(["wishroute", "--lang", "en-US"])
            .expect("global option without subcommand parses");
        assert!(lang_only.command.is_none(), "只带全局选项也应启动 GUI");

        let list = Cli::try_parse_from(["wishroute", "list"]).expect("list parses");
        assert!(matches!(list.command, Some(Commands::List)));
        let explicit_gui = Cli::try_parse_from(["wishroute", "gui", "--tab", "rules"])
            .expect("gui subcommand parses");
        assert!(matches!(
            explicit_gui.command,
            Some(Commands::Gui {
                tab: GuiTab::Rules
            })
        ));

        // --help / --version 仍由 clap 作为 CLI 用法/版本信息处理并结束，不会打开 GUI。
        for flag in ["--help", "--version", "-h", "-V"] {
            assert!(
                Cli::try_parse_from(["wishroute", flag]).is_err(),
                "{flag} 应由 clap 直接输出并退出"
            );
        }
    }

    fn snap(name: &str, kind: &str) -> InterfaceInfo {
        InterfaceInfo {
            id: InterfaceId::new(name),
            name: name.into(),
            kind: kind.into(),
            addresses: vec!["10.0.0.1/24".into()],
            is_default: false,
            is_up: true,
            is_dormant: false,
            network_name: None,
            description: None,
            link_speed_mbps: None,
            index: 1,
            gateway: Some("10.0.0.1".into()),
        }
    }

    #[test]
    fn list_and_status_succeed() {
        let svc = service();
        assert_eq!(run(&cli(Commands::List), &svc).unwrap(), 0);
        assert_eq!(run(&cli(Commands::Status { json: true }), &svc).unwrap(), 0);
        assert_eq!(run(&cli(Commands::Status { json: false }), &svc).unwrap(), 0);
    }

    #[test]
    fn set_default_roundtrip() {
        let svc = service();
        assert_eq!(
            run(&cli(Commands::SetDefault { interface: "eth0".into() }), &svc).unwrap(),
            0
        );
        let snapshot = svc.inspect().unwrap();
        assert_eq!(
            snapshot.default_interface.as_ref().map(|i| i.as_str()),
            Some("eth0")
        );
    }

    #[test]
    fn set_default_unknown_interface_fails() {
        let svc = service();
        let err = run(&cli(Commands::SetDefault { interface: "nope".into() }), &svc).unwrap_err();
        assert!(matches!(err, BackendError::InterfaceNotFound(_)));
    }

    #[test]
    fn rule_add_status_remove_roundtrip() {
        let svc = service();
        let code = run(
            &cli(Commands::RuleAdd {
                target: "10.0.0.0/8".into(),
                interface: "eth0".into(),
                metric: Some(50),
                save: false,
            }),
            &svc,
        )
        .unwrap();
        assert_eq!(code, 0);

        let snapshot = svc.inspect().unwrap();
        assert_eq!(snapshot.rules.len(), 1);
        let rule = &snapshot.rules[0];
        assert_eq!(rule.target.to_canonical_string(), "10.0.0.0/8");
        assert_eq!(rule.interface.as_str(), "eth0");
        assert_eq!(rule.metric, Some(50));

        // 再加一条单 IP 规则
        assert_eq!(
            run(
                &cli(Commands::RuleAdd {
                    target: "192.0.2.1".into(),
                    interface: "eth0".into(),
                    metric: None,
                    save: false,
                }),
                &svc
            )
            .unwrap(),
            0
        );

        // 删除第一条
        let snapshot = svc.inspect().unwrap();
        let rule_id = snapshot.rules[0].rule_id.to_string();
        assert_eq!(
            run(&cli(Commands::RuleRemove { rule_id }), &svc).unwrap(),
            0
        );
        assert_eq!(svc.inspect().unwrap().rules.len(), 1);
    }

    #[test]
    fn rule_add_invalid_target() {
        let svc = service();
        let err = run(
            &cli(Commands::RuleAdd {
                target: "not-an-ip".into(),
                interface: "eth0".into(),
                metric: None,
                save: false,
            }),
            &svc,
        )
        .unwrap_err();
        assert!(matches!(err, BackendError::InvalidTarget(_)));
    }

    #[test]
    fn rule_add_unknown_interface() {
        let svc = service();
        let err = run(
            &cli(Commands::RuleAdd {
                target: "10.0.0.0/8".into(),
                interface: "nope".into(),
                metric: None,
                save: false,
            }),
            &svc,
        )
        .unwrap_err();
        assert!(matches!(err, BackendError::InterfaceNotFound(_)));
    }

    #[test]
    fn rule_remove_unknown_rule() {
        let svc = service();
        let err = run(
            &cli(Commands::RuleRemove {
                rule_id: "mock-999".into(),
            }),
            &svc,
        )
        .unwrap_err();
        assert!(matches!(err, BackendError::RuleNotFound(_)));
    }

    #[test]
    fn rejected_when_capability_missing() {
        let caps = Capabilities {
            can_set_default_route: false,
            can_add_target_route: true,
            can_use_policy_rule: false,
            supported_target_types: vec![TargetType::Ip, TargetType::Cidr],
            platform: "mock-no-default".into(),
        };
        let snapshot = NetworkSnapshot {
            interfaces: vec![snap("eth0", "ethernet")],
            default_interface: None,
            rules: vec![],
        };
        let svc = CoreService::new(Box::new(MockBackend::new(snapshot, caps)));
        let code = run(&cli(Commands::SetDefault { interface: "eth0".into() }), &svc).unwrap();
        assert_eq!(code, 3); // StepStatus::Rejected
        assert!(svc.inspect().unwrap().default_interface.is_none());
    }

    #[test]
    fn rejected_when_target_type_unsupported() {
        let caps = Capabilities {
            can_set_default_route: true,
            can_add_target_route: true,
            can_use_policy_rule: false,
            supported_target_types: vec![TargetType::Ip],
            platform: "mock-ip-only".into(),
        };
        let snapshot = NetworkSnapshot {
            interfaces: vec![snap("eth0", "ethernet")],
            default_interface: None,
            rules: vec![],
        };
        let svc = CoreService::new(Box::new(MockBackend::new(snapshot, caps)));
        let code = run(
            &cli(Commands::RuleAdd {
                target: "10.0.0.0/8".into(),
                interface: "eth0".into(),
                metric: None,
                save: false,
            }),
            &svc,
        )
        .unwrap();
        assert_eq!(code, 3);
        assert!(svc.inspect().unwrap().rules.is_empty());
    }

    #[test]
    fn compensation_restores_default_on_mid_plan_failure() {
        let svc = service();
        let before = svc.inspect().unwrap().default_interface.clone();

        // 第二步注入失败：第一步已应用，必须回滚。
        let plan = MutationPlan::new(vec![
            MutationStep::SetDefaultInterface {
                interface: InterfaceId::new("eth0"),
            },
            MutationStep::AddTargetRoute {
                target: Target::parse("10.0.0.0/8").unwrap(),
                interface: InterfaceId::new("eth0"),
                metric: None,
            },
        ]);
        let backend = MockBackend::demo().with_fault(MockFault::failing_at(1));
        let report = backend.execute(&plan).unwrap();
        assert!(matches!(
            report.results.as_slice(),
            [StepResult::Applied, StepResult::Failed { .. }]
        ));
        assert_eq!(report.compensation, CompensationStatus::Succeeded);
        assert!(!report.is_success());
        assert_eq!(report.exit_code(), 5);

        // 状态已回滚到执行前。
        let snapshot = backend.snapshot();
        assert_eq!(snapshot.default_interface, before);
        assert!(snapshot.rules.is_empty());
    }

    #[test]
    fn non_convergent_reported_when_readback_fails() {
        let backend = MockBackend::demo().with_fault(MockFault::non_converging_at(0));
        let plan = MutationPlan::single(MutationStep::SetDefaultInterface {
            interface: InterfaceId::new("eth0"),
        });
        let report = backend.execute(&plan).unwrap();
        assert!(matches!(report.results.as_slice(), [StepResult::NonConvergent { .. }]));
        assert_eq!(report.exit_code(), 4);
    }

    #[test]
    fn compensation_failure_is_reported() {
        let backend = MockBackend::demo()
            .with_fault(MockFault::failing_at(1).with_failed_compensation());
        let plan = MutationPlan::new(vec![
            MutationStep::SetDefaultInterface {
                interface: InterfaceId::new("eth0"),
            },
            MutationStep::AddTargetRoute {
                target: Target::parse("10.0.0.0/8").unwrap(),
                interface: InterfaceId::new("eth0"),
                metric: None,
            },
        ]);
        let report = backend.execute(&plan).unwrap();
        assert!(matches!(
            report.compensation,
            CompensationStatus::Failed { .. }
        ));
        assert_eq!(report.exit_code(), 5);
    }

    /// 规则持久化闭环（save → list → disable → enable）：全程走
    /// 独立配置文件（环境变量指向临时路径），结束后清理。
    #[test]
    fn rule_persistence_end_to_end() {
        struct EnvGuard;
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                unsafe { std::env::remove_var("WISHROUTE_CONFIG") };
            }
        }
        let path = std::env::temp_dir().join("wishroute-cli-rule-persist-test.toml");
        let _ = std::fs::remove_file(&path);
        unsafe { std::env::set_var("WISHROUTE_CONFIG", &path) };
        let _guard = EnvGuard;

        let svc = service();

        // save + 应用
        let code = run(
            &cli(Commands::RuleAdd {
                target: "198.51.100.0/24".into(),
                interface: "eth0".into(),
                metric: Some(50),
                save: true,
            }),
            &svc,
        )
        .unwrap();
        assert_eq!(code, 0);

        // 配置里已持久化且启用
        let config = load_config().unwrap();
        assert_eq!(config.rules.len(), 1);
        assert!(config.rules[0].enabled);

        // rule-list 可执行（输出给人类检查）
        run(&cli(Commands::RuleList), &svc).unwrap();

        // 停用：系统路由移除，配置保留但标记停用
        let code = run(
            &cli(Commands::RuleDisable {
                target: "198.51.100.0/24".into(),
            }),
            &svc,
        )
        .unwrap();
        assert_eq!(code, 0);
        assert!(svc.inspect().unwrap().rules.is_empty());
        assert!(!load_config().unwrap().rules[0].enabled);

        // 启用：按配置重新写入
        let code = run(
            &cli(Commands::RuleEnable {
                target: "198.51.100.0/24".into(),
            }),
            &svc,
        )
        .unwrap();
        assert_eq!(code, 0);
        let snapshot = svc.inspect().unwrap();
        assert_eq!(snapshot.rules.len(), 1);
        assert_eq!(snapshot.rules[0].metric, Some(50));
        assert!(load_config().unwrap().rules[0].enabled);

        // 删除：系统移除且持久化条目一并清掉
        let snapshot = svc.inspect().unwrap();
        let rule_id = snapshot.rules[0].rule_id.to_string();
        let code = run(&cli(Commands::RuleRemove { rule_id }), &svc).unwrap();
        assert_eq!(code, 0);
        assert!(load_config().unwrap().rules.is_empty());

        let _ = std::fs::remove_file(&path);
    }
}
