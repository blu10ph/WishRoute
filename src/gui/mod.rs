//! GUI 入口（Teksilo）：与 CLI 共享同一个 [`CoreService`]、错误语义与 `.ftl` 资源。
//!
//! 窗口结构（UI 重设计 · 方案 A）：
//! - 单窗口 + 左侧导航（纵向 `TabWidget`）：总览 / 网络接口 / 路由规则 / 设置，
//!   每个视图单一职能，避免功能全部平铺在一屏。
//! - 全局状态栏在窗口底部；添加规则走模态对话框，删除规则带确认框。
//! - 总览页提供默认出口 / 规则摘要卡片与最近操作历史（保留最近 [`HISTORY_LIMIT`] 条）。
//!
//! i18n（设计文档 §6.3）：翻译资源组 `teksilo-i18n` 编译期键校验，
//! 运行时经 `I18nManager` 按 locale 解析，支持运行时切换并持久化到配置文件。

use std::rc::Rc;
use std::sync::Arc;

use teksilo::data::ListModel;
use teksilo::i18n::{I18nConfig, LanguageIdentifier};
use teksilo::prelude::*;
use teksilo::widgets::TabId;

use crate::error::BackendError;
use crate::model::{ExecutionReport, InterfaceInfo, StepStatus, Target};
use crate::CoreService;

mod views;

use views::SharedUi;

/// 支持的界面语言（与 CLI `--lang` 一致）。
const LOCALES: [&str; 2] = ["zh-CN", "en-US"];

/// “最近操作”历史最多保留的条数。
const HISTORY_LIMIT: usize = 6;

/// 总览页“最近操作”的一行：语义色 + 文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HistoryEntry {
    pub(crate) role: TextRole,
    pub(crate) text: String,
}

/// 规则列表的一行数据：持久化意图 + 系统内实际存在性。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RuleRowData {
    pub(crate) target: String,
    pub(crate) interface: String,
    pub(crate) metric: Option<u32>,
    pub(crate) rule_id: String,
    /// 配置中的启用意图。
    pub(crate) enabled: bool,
    /// 系统路由表中当前是否存在。
    pub(crate) in_system: bool,
}

/// 启动图形界面。阻塞直到窗口关闭。
pub fn launch() -> Result<(), String> {
    let service = Arc::new(CoreService::new(crate::backend::platform_default_backend()));

    // 语言优先级与 CLI 一致：配置文件（GUI 语言选择器持久化处）> 系统 locale。
    let config = crate::config::load_config().unwrap_or_default();
    let user_locale = config
        .lang
        .as_deref()
        .map(crate::i18n::normalize_locale)
        .and_then(|l| l.parse::<LanguageIdentifier>().ok());

    let i18n = I18nConfig::new()
        // 框架自身的翻译键（菜单、编辑快捷键等），补齐 widget bundle。
        .framework_locales(teksilo::widgets::framework_locales())
        .compile_in(&[
            ("en-US", &[include_str!("../../locales/en-US/main.ftl")]),
            ("zh-CN", &[include_str!("../../locales/zh-CN/main.ftl")]),
        ])
        .user_locale(user_locale)
        .supported_locales(LOCALES.iter().filter_map(|l| l.parse().ok()));

    TeksiloAppBuilder::new()
        .theme(fluent::light())
        .i18n(i18n)
        .initial_window(
            WindowConfig::new()
                .title(crate::i18n::tr("gui-app-title"))
                .size(920, 640)
                .root(move |tree, _state| tree.add(AppWindow::new(Arc::clone(&service)))),
        )
        .run();
    Ok(())
}

/// 主窗口根部部件。
pub struct AppWindow {
    service: Arc<CoreService>,
    interfaces_model: ListModel<InterfaceInfo>,
    rules_model: ListModel<RuleRowData>,
    history_model: ListModel<HistoryEntry>,
    root: Option<WidgetId>,
}

impl AppWindow {
    pub fn new(service: Arc<CoreService>) -> Self {
        Self {
            service,
            interfaces_model: ListModel::from_vec(Vec::new()),
            rules_model: ListModel::from_vec(Vec::new()),
            history_model: ListModel::from_vec(Vec::new()),
            root: None,
        }
    }
}

/// `Widget` 要求 `Debug`；`CoreService` 未实现，这里只输出模型规模等摘要。
impl std::fmt::Debug for AppWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppWindow")
            .field("interfaces", &self.interfaces_model.len())
            .field("rules", &self.rules_model.len())
            .field("history", &self.history_model.len())
            .field("root", &self.root)
            .finish()
    }
}

/// 写状态栏并记入“最近操作”历史（总览页展示，新条目在最前）。
fn note_status(
    history: &ListModel<HistoryEntry>,
    status: &Signal<String>,
    status_role: &Signal<TextRole>,
    text: String,
    role: TextRole,
) {
    status.set(text.clone());
    status_role.set(role);
    history.insert(0, HistoryEntry { role, text });
    if history.len() > HISTORY_LIMIT {
        history.remove(history.len() - 1);
    }
}

/// 读取系统状态并写入列表模型与信号；同时刷新总览页摘要。
#[allow(clippy::too_many_arguments)]
fn refresh_state(
    service: &CoreService,
    interfaces_model: &ListModel<InterfaceInfo>,
    rules_model: &ListModel<RuleRowData>,
    history_model: &ListModel<HistoryEntry>,
    default_name: &Signal<String>,
    default_detail: &Signal<String>,
    interfaces_hint: &Signal<String>,
    rules_hint: &Signal<String>,
    interfaces_count: &Signal<String>,
    rules_big: &Signal<String>,
    rules_detail: &Signal<String>,
    rule_iface: &Signal<Option<InterfaceInfo>>,
    status: &Signal<String>,
    status_role: &Signal<TextRole>,
) {
    match service.inspect() {
        Ok(snapshot) => {
            interfaces_model.replace_all(snapshot.interfaces.clone());

            // 规则区数据源 = 持久化配置（用户意图）∪ 系统实际路由（NetMgmt），
            // 以确定性 rule_id 对齐：配置决定开关状态，系统决定“生效中”徽章。
            let config = crate::config::load_config().unwrap_or_default();
            let mut rows: Vec<RuleRowData> = Vec::new();
            for rule in &config.rules {
                let rule_id = Target::parse(&rule.target)
                    .map(|t| t.rule_id().to_string())
                    .unwrap_or_default();
                let in_system = snapshot
                    .rules
                    .iter()
                    .any(|s| s.rule_id.to_string() == rule_id);
                rows.push(RuleRowData {
                    target: rule.target.clone(),
                    interface: rule.interface.clone(),
                    metric: rule.metric,
                    rule_id,
                    enabled: rule.enabled,
                    in_system,
                });
            }
            for system_rule in &snapshot.rules {
                let id = system_rule.rule_id.to_string();
                if !rows.iter().any(|r| r.rule_id == id) {
                    rows.push(RuleRowData {
                        target: system_rule.target.to_canonical_string(),
                        interface: system_rule.interface.to_string(),
                        metric: system_rule.metric,
                        rule_id: id,
                        enabled: true,
                        in_system: true,
                    });
                }
            }
            rules_model.replace_all(rows.clone());

            // ---- 总览页：默认出口卡片 ----
            let default_info = snapshot
                .default_interface
                .as_ref()
                .and_then(|id| snapshot.interfaces.iter().find(|i| &i.id == id));
            match default_info {
                Some(info) => {
                    default_name.set(info.name.clone());
                    let addr = info.addresses.first().cloned().unwrap_or_default();
                    default_detail.set(format!("{} · {}", info.kind, addr));
                }
                None => {
                    default_name.set(tr!(gui_overview_none()).resolve_now());
                    default_detail.set(String::new());
                }
            }

            // ---- 总览页 / 规则工具条：规则计数摘要 ----
            let total = rows.len();
            let active = rows.iter().filter(|r| r.enabled && r.in_system).count();
            rules_big.set(total.to_string());
            rules_detail.set(
                tr!(gui_overview_rules_summary(
                    total = total.to_string(),
                    active = active.to_string()
                ))
                .resolve_now(),
            );
            interfaces_count.set(
                tr!(gui_iface_count(count = snapshot.interfaces.len().to_string())).resolve_now(),
            );

            interfaces_hint.set(if snapshot.interfaces.is_empty() {
                tr!(cmd_list_empty()).resolve_now()
            } else {
                String::new()
            });
            rules_hint.set(if rows.is_empty() {
                tr!(cmd_status_no_rules()).resolve_now()
            } else {
                String::new()
            });

            // 添加规则对话框：默认选中第一个已启用接口。
            if rule_iface.get().is_none() {
                if let Some(first_up) = snapshot.interfaces.iter().find(|i| i.is_up) {
                    rule_iface.set(Some(first_up.clone()));
                }
            }
        }
        Err(err) => note_status(
            history_model,
            status,
            status_role,
            error_text(&err),
            TextRole::Error,
        ),
    }
}

impl Widget for AppWindow {
    fn build(&mut self, ctx: &mut BuildContext) -> Vec<WidgetId> {
        // ---- 响应式状态（设计文档 §6.2 的信号映射） ----
        let default_name: Signal<String> = ctx.signal(String::new());
        let default_detail: Signal<String> = ctx.signal(String::new());
        let status_text: Signal<String> = ctx.signal(String::new());
        let status_role: Signal<TextRole> = ctx.signal(TextRole::Secondary);
        let interfaces_hint: Signal<String> = ctx.signal(String::new());
        let rules_hint: Signal<String> = ctx.signal(String::new());
        let interfaces_count: Signal<String> = ctx.signal(String::new());
        let rules_big: Signal<String> = ctx.signal(String::new());
        let rules_detail: Signal<String> = ctx.signal(String::new());
        let target_input: Signal<String> = ctx.signal(String::new());
        let metric_input: Signal<String> = ctx.signal(String::new());
        let rule_iface: Signal<Option<InterfaceInfo>> = ctx.signal(None);
        let lang_selected: Signal<Option<String>> = ctx.signal(
            // 初始值 = 当前激活 locale，语言框与界面语言保持一致。
            teksilo::i18n::current_locale().map(|s| s.get().to_string()),
        );
        let selected_tab: Signal<Option<TabId>> = ctx.signal(None);
        // 预分配四个视图的 TabId，供“管理规则”等跨视图跳转。
        let tab_overview = TabId::fresh();
        let tab_interfaces = TabId::fresh();
        let tab_rules = TabId::fresh();
        let tab_settings = TabId::fresh();

        // 刷新：读路径无需提权。
        let refresh = {
            let service = Arc::clone(&self.service);
            let interfaces_model = self.interfaces_model.clone();
            let rules_model = self.rules_model.clone();
            let history_model = self.history_model.clone();
            let default_name = default_name.clone();
            let default_detail = default_detail.clone();
            let interfaces_hint = interfaces_hint.clone();
            let rules_hint = rules_hint.clone();
            let interfaces_count = interfaces_count.clone();
            let rules_big = rules_big.clone();
            let rules_detail = rules_detail.clone();
            let rule_iface = rule_iface.clone();
            let status = status_text.clone();
            let status_role = status_role.clone();
            Rc::new(move || {
                refresh_state(
                    &service,
                    &interfaces_model,
                    &rules_model,
                    &history_model,
                    &default_name,
                    &default_detail,
                    &interfaces_hint,
                    &rules_hint,
                    &interfaces_count,
                    &rules_big,
                    &rules_detail,
                    &rule_iface,
                    &status,
                    &status_role,
                );
            }) as Rc<dyn Fn()>
        };

        let shared = SharedUi {
            service: Arc::clone(&self.service),
            interfaces_model: self.interfaces_model.clone(),
            rules_model: self.rules_model.clone(),
            history_model: self.history_model.clone(),
            default_name,
            default_detail,
            status: status_text,
            status_role,
            interfaces_hint,
            rules_hint,
            interfaces_count,
            rules_big,
            rules_detail,
            target_input,
            metric_input,
            rule_iface,
            lang_selected,
            selected_tab,
            tab_overview,
            tab_interfaces,
            tab_rules,
            tab_settings,
            refresh,
        };

        // 首次构建即加载当前系统状态。
        (shared.refresh)();
        shared.status.set(tr!(gui_status_idle()).resolve_now());

        let root = views::build_root(&shared);
        let root_id = ctx.add(root);
        self.root = Some(root_id);
        vec![root_id]
    }

    fn layout_response(
        &self,
        proposal: SizeProposal,
        ctx: &LayoutContext,
    ) -> LayoutResponse {
        self.root
            .and_then(|id| ctx.child_size(id, proposal))
            .unwrap_or_else(|| proposal.resolve(0.0, 0.0))
            .into()
    }

    fn children(&self) -> Vec<WidgetId> {
        self.root.map(|id| vec![id]).unwrap_or_default()
    }
}

/// 结构化错误 -> 本地化文本（核心层不持有 UI 字符串，设计文档 §6.3 边界）。
pub(crate) fn error_text(err: &BackendError) -> String {
    let code = crate::error::ErrorCode::from(err);
    let detail = err.detail();
    match code {
        crate::error::ErrorCode::PermissionDenied => {
            tr!(gui_status_need_elevation()).resolve_now()
        }
        crate::error::ErrorCode::UnsupportedOperation => tr!(
            error_unsupported_operation(detail = detail)
        )
        .resolve_now(),
        crate::error::ErrorCode::InterfaceNotFound => tr!(
            error_interface_not_found(detail = detail)
        ).resolve_now(),
        crate::error::ErrorCode::InvalidTarget => {
            tr!(error_invalid_target(detail = detail)).resolve_now()
        }
        crate::error::ErrorCode::RuleNotFound => {
            tr!(error_rule_not_found(detail = detail)).resolve_now()
        }
        crate::error::ErrorCode::ExecutionFailed => {
            tr!(error_execution_failed(detail = detail)).resolve_now()
        }
        crate::error::ErrorCode::NonConvergent => {
            tr!(error_non_convergent(detail = detail)).resolve_now()
        }
        crate::error::ErrorCode::PluginLoadFailed => {
            tr!(error_plugin_load_failed(detail = detail)).resolve_now()
        }
        crate::error::ErrorCode::AbiMismatch => {
            tr!(error_abi_mismatch(detail = detail)).resolve_now()
        }
        crate::error::ErrorCode::ConfigError => {
            tr!(error_config_error(detail = detail)).resolve_now()
        }
        crate::error::ErrorCode::ElevationCancelled => {
            tr!(error_elevation_cancelled()).resolve_now()
        }
        crate::error::ErrorCode::ElevationFailed => {
            tr!(error_elevation_failed(detail = detail)).resolve_now()
        }
        crate::error::ErrorCode::Unknown => tr!(error_unknown(detail = detail)).resolve_now(),
    }
}

/// 执行报告 -> 多行本地化文本。
pub(crate) fn report_text(report: &ExecutionReport) -> String {
    let mut lines = vec![tr!(cmd_report_header()).resolve_now()];
    for r in &report.results {
        let idx = r.step_index();
        let reason = r.reason().unwrap_or("").to_string();
        let line = match r.status() {
            StepStatus::Applied => tr!(cmd_report_applied()).resolve_now(),
            StepStatus::Failed => tr!(cmd_report_failed(reason = reason)).resolve_now(),
            StepStatus::Rejected => tr!(cmd_report_rejected(reason = reason)).resolve_now(),
            StepStatus::NonConvergent => {
                tr!(cmd_report_non_convergent(reason = reason)).resolve_now()
            }
        };
        lines.push(format!("  [{idx}] {line}"));
    }
    match &report.compensation {
        crate::model::CompensationStatus::NotNeeded => {}
        crate::model::CompensationStatus::Succeeded => {
            lines.push(tr!(cmd_compensation_succeeded()).resolve_now());
        }
        crate::model::CompensationStatus::Failed { reason } => {
            lines.push(tr!(cmd_compensation_failed(reason = reason.clone())).resolve_now());
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::mock::MockBackend;

    /// 无显示环境验证：窗口部件树可构建并完成布局（Teksilo 无头测试模式）。
    #[test]
    fn window_builds_and_lays_out_headless() {
        let service = Arc::new(CoreService::new(Box::new(MockBackend::demo())));
        let mut tree = teksilo::core::WidgetTree::new();
        let id = tree.add(AppWindow::new(service));
        tree.layout(SizeProposal::exact(640.0, 480.0));
        let bounds = tree.bounds(id);
        assert!(bounds.width > 0.0, "width should be positive");
        assert!(bounds.height > 0.0, "height should be positive");
    }
}
