//! GUI 入口（Teksilo）：与 CLI 共享同一个 [`CoreService`]、错误语义与 `.ftl` 资源。
//!
//! 窗口结构（设计文档 §6.1）：
//! - 接口状态区：所有网络接口（名称 / 类型 / 地址 / 是否默认出口）。
//! - 默认接口选择器：下拉选择 + 应用。
//! - 目标规则区：规则的展示与添加 / 删除。
//! - 状态栏：最近操作结果，失败时附带结构化原因。
//!
//! i18n（设计文档 §6.3）：翻译资源经 `teksilo-i18n` 编译期键校验
//! （`tr!` 宏在编译期读取 `locales/en-US/` 校验键与参数），
//! 运行时经 `I18nManager` 按 locale 解析，支持运行时切换并持久化到配置文件。

use std::sync::Arc;

use teksilo::i18n::{I18nConfig, LanguageIdentifier};
use teksilo::prelude::*;
use teksilo::widgets::{Button, ComboBox, HStack, Padding, TextWidget, TextInput, VStack};

use crate::error::BackendError;
use crate::model::{InterfaceId, MutationPlan, MutationStep, NetworkSnapshot, StepStatus, Target};
use crate::CoreService;

/// 支持的界面语言（与 CLI `--lang` 一致）。
const LOCALES: [&str; 2] = ["zh-CN", "en-US"];

/// 启动图形界面。阻塞直到窗口关闭。
pub fn launch() -> Result<(), String> {
    let service = Arc::new(CoreService::new(crate::backend::platform_default_backend()));

    // 语言优先级与 CLI 一致：配置文件（GUI 语言选择器持久化处）> 系统 locale。
    let config = crate::config::load_config().unwrap_or_default();
    let user_locale = config
        .lang
        .as_deref()
        .map(normalize_for_langid)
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
        .theme(intui::light())
        .i18n(i18n)
        .initial_window(
            WindowConfig::new()
                .title(crate::i18n::tr("gui-app-title"))
                .size(920, 680)
                .root(move |tree, _state| tree.add(AppWindow::new(Arc::clone(&service)))),
        )
        .run();
    Ok(())
}

/// 归一化配置中的语言值（`zh_CN` -> `zh-CN`）。
fn normalize_for_langid(input: &str) -> String {
    crate::i18n::normalize_locale(input)
}

/// 主窗口根部件。
pub struct AppWindow {
    service: Arc<CoreService>,
    root: Option<WidgetId>,
}

impl std::fmt::Debug for AppWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppWindow").finish_non_exhaustive()
    }
}

impl AppWindow {
    pub fn new(service: Arc<CoreService>) -> Self {
        Self {
            service,
            root: None,
        }
    }
}

impl Widget for AppWindow {
    fn build(&mut self, ctx: &mut BuildContext) -> Vec<WidgetId> {
        // ---- 响应式状态（设计文档 §6.2 的信号映射） ----
        let interfaces: Signal<Vec<crate::model::InterfaceInfo>> = ctx.signal(Vec::new());
        let rules: Signal<Vec<crate::model::TargetRule>> = ctx.signal(Vec::new());
        let default_name: Signal<String> = ctx.signal(String::new());
        let selected_interface: Signal<Option<String>> = ctx.signal(None);
        let status: Signal<String> = ctx.signal(String::new());
        let target_input: Signal<String> = ctx.signal(String::new());
        let interface_input: Signal<String> = ctx.signal(String::new());
        let metric_input: Signal<String> = ctx.signal(String::new());
        let remove_input: Signal<String> = ctx.signal(String::new());
        let lang_selected: Signal<Option<String>> = ctx.signal(
            // 初始值 = 当前激活 locale，语言框与界面语言保持一致。
            teksilo::i18n::current_locale().map(|s| s.get().to_string()),
        );

        // ---- 刷新：读路径无需提权 ----
        let refresh = {
            let service = Arc::clone(&self.service);
            let interfaces = interfaces.clone();
            let rules = rules.clone();
            let default_name = default_name.clone();
            let selected = selected_interface.clone();
            let status = status.clone();
            move |_ctx: &mut EventContext| {
                apply_snapshot(
                    &service,
                    &interfaces,
                    &rules,
                    &default_name,
                    &selected,
                    &status,
                );
                status.set(tr!(gui_status_refreshed()).resolve_now());
            }
        };

        // 首次构建即加载当前系统状态。
        apply_snapshot(
            &self.service,
            &interfaces,
            &rules,
            &default_name,
            &selected_interface,
            &status,
        );
        status.set(tr!(gui_status_idle()).resolve_now());

        // ---- 默认接口选择器 ----
        let set_default = {
            let service = Arc::clone(&self.service);
            let selected = selected_interface.clone();
            let status = status.clone();
            let interfaces = interfaces.clone();
            let rules = rules.clone();
            let default_name = default_name.clone();
            move |_ctx: &mut EventContext| {
                let Some(name) = selected.get() else {
                    status.set(tr!(gui_status_idle()).resolve_now());
                    return;
                };
                let plan = MutationPlan::single(MutationStep::SetDefaultInterface {
                    interface: InterfaceId::new(name.clone()),
                });
                let report = match service.apply(&plan) {
                    Ok(report) => report,
                    Err(err) => {
                        status.set(error_text(&err));
                        return;
                    }
                };
                if report.is_success() {
                    status.set(tr!(gui_status_default_changed(interface = name)).resolve_now());
                } else {
                    status.set(report_text(&report));
                }
                apply_snapshot(
                    &service,
                    &interfaces,
                    &rules,
                    &default_name,
                    &selected,
                    &status,
                );
            }
        };

        // ---- 添加规则 ----
        let add_rule = {
            let service = Arc::clone(&self.service);
            let target_input = target_input.clone();
            let interface_input = interface_input.clone();
            let metric_input = metric_input.clone();
            let status = status.clone();
            let interfaces = interfaces.clone();
            let rules = rules.clone();
            let default_name = default_name.clone();
            let selected = selected_interface.clone();
            move |_ctx: &mut EventContext| {
                let target_text = target_input.get();
                let iface_text = interface_input.get();
                let target = match Target::parse(&target_text) {
                    Ok(target) => target,
                    Err(err) => {
                        status.set(tr!(
                            error_invalid_target(detail = format!("{target_text}: {err}"))
                        )
                        .resolve_now());
                        return;
                    }
                };
                let plan = MutationPlan::single(MutationStep::AddTargetRoute {
                    target,
                    interface: InterfaceId::new(iface_text.clone()),
                    metric: metric_input.get().trim().parse::<u32>().ok(),
                });
                let report = match service.apply(&plan) {
                    Ok(report) => report,
                    Err(err) => {
                        status.set(error_text(&err));
                        return;
                    }
                };
                if report.is_success() {
                    status.set(tr!(
                        gui_status_rule_added(
                            target = target_text,
                            interface = iface_text,
                        )
                    )
                    .resolve_now());
                    target_input.set(String::new());
                    metric_input.set(String::new());
                } else {
                    status.set(report_text(&report));
                }
                apply_snapshot(
                    &service,
                    &interfaces,
                    &rules,
                    &default_name,
                    &selected,
                    &status,
                );
            }
        };

        // ---- 删除规则 ----
        let remove_rule = {
            let service = Arc::clone(&self.service);
            let remove_input = remove_input.clone();
            let status = status.clone();
            let interfaces = interfaces.clone();
            let rules = rules.clone();
            let default_name = default_name.clone();
            let selected = selected_interface.clone();
            move |_ctx: &mut EventContext| {
                let rule_id = remove_input.get();
                let plan = MutationPlan::single(MutationStep::RemoveTargetRoute {
                    rule_id: crate::model::RuleId::new(rule_id.clone()),
                });
                let report = match service.apply(&plan) {
                    Ok(report) => report,
                    Err(err) => {
                        status.set(error_text(&err));
                        return;
                    }
                };
                if report.is_success() {
                    status.set(tr!(gui_status_rule_removed(rule = rule_id)).resolve_now());
                    remove_input.set(String::new());
                } else {
                    status.set(report_text(&report));
                }
                apply_snapshot(
                    &service,
                    &interfaces,
                    &rules,
                    &default_name,
                    &selected,
                    &status,
                );
            }
        };

        // ---- 语言切换：运行时切换并持久化（设计文档 §6.3） ----
        let on_language = {
            let status = status.clone();
            move |locale: &String, ctx: &mut EventContext| {
                ctx.set_locale(locale.clone());
                let mut config = crate::config::load_config().unwrap_or_default();
                config.lang = Some(locale.clone());
                match crate::config::save_config(&config) {
                    Ok(()) => status.set(String::new()),
                    Err(err) => status.set(tr!(
                        error_config_error(detail = err.to_string())
                    )
                    .resolve_now()),
                }
            }
        };

        // ---- 布局（§6.1 三区 + 状态栏） ----
        let interfaces_text = {
            let default_name = default_name.clone();
            interfaces.map(move |rows| format_interfaces(rows, &default_name.get()))
        };
        let rules_text = rules.map(|rows| format_rules(rows));
        let interface_names = interfaces.map(|rows| {
            let mut names: Vec<String> = rows.iter().map(|i| i.name.clone()).collect();
            names.sort();
            names
        });

        let language_box =
            ComboBox::new(LOCALES, lang_selected).on_select(on_language);
        let default_box = ComboBox::new(interface_names.get(), selected_interface.clone())
            .placeholder(tr!(gui_default_interface()))
            .on_select({
                let selected = selected_interface.clone();
                move |name: &String, _ctx: &mut EventContext| {
                    selected.set(Some(name.clone()));
                }
            });

        let tree = VStack::new().spacing(8.0)
            .child(
                HStack::new().spacing(8.0)
                    .child(
                        TextWidget::new(tr!(gui_app_title()))
                            .style(TextStyleRole::BodyBold),
                    )
                    .child(Button::new(tr!(gui_refresh())).on_activate_fn(refresh)),
            )
            .child(
                HStack::new().spacing(8.0)
                    .child(TextWidget::new(tr!(gui_language())))
                    .child(language_box),
            )
            .child(
                HStack::new().spacing(8.0)
                    .child(TextWidget::new(tr!(gui_default_interface())))
                    .child(default_box)
                    .child(Button::new(tr!(gui_set_default())).on_activate_fn(set_default)),
            )
            .child(TextWidget::new(tr!(gui_interfaces())).style(TextStyleRole::BodyBold))
            .child(TextWidget::new(lit!("")).text(interfaces_text))
            .child(TextWidget::new(tr!(gui_rules())).style(TextStyleRole::BodyBold))
            .child(TextWidget::new(lit!("")).text(rules_text))
            .child(
                HStack::new().spacing(8.0)
                    .child(
                        TextInput::new(target_input.clone())
                            .placeholder(tr!(gui_rule_target())),
                    )
                    .child(
                        TextInput::new(interface_input.clone())
                            .placeholder(tr!(gui_rule_interface())),
                    )
                    .child(
                        TextInput::new(metric_input.clone())
                            .placeholder(tr!(gui_rule_metric())),
                    )
                    .child(Button::new(tr!(gui_add_rule())).on_activate_fn(add_rule)),
            )
            .child(
                HStack::new().spacing(8.0)
                    .child(
                        TextInput::new(remove_input.clone())
                            .placeholder(tr!(gui_rule_id())),
                    )
                    .child(Button::new(tr!(gui_remove_rule())).on_activate_fn(remove_rule)),
            )
            .child(TextWidget::new(lit!("")).text(status.clone()));
        let root = ctx.add(Padding::uniform(16.0).child(tree));
        self.root = Some(root);
        vec![root]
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

/// 读取系统状态并写入信号。
fn apply_snapshot(
    service: &CoreService,
    interfaces: &Signal<Vec<crate::model::InterfaceInfo>>,
    rules: &Signal<Vec<crate::model::TargetRule>>,
    default_name: &Signal<String>,
    selected: &Signal<Option<String>>,
    status: &Signal<String>,
) {
    match service.inspect() {
        Ok(snapshot) => {
            interfaces.set(snapshot.interfaces.clone());
            rules.set(snapshot.rules.clone());
            let name = snapshot
                .default_interface
                .as_ref()
                .map(|i| i.to_string())
                .unwrap_or_default();
            default_name.set(name);
            if selected.get().is_none() {
                selected.set(snapshot.default_interface.as_ref().map(|i| i.to_string()));
            }
        }
        Err(err) => status.set(error_text(&err)),
    }
}

/// 接口列表的多行文本。
fn format_interfaces(
    rows: &[crate::model::InterfaceInfo],
    default_name: &str,
) -> String {
    if rows.is_empty() {
        return tr!(cmd_list_empty()).resolve_now();
    }
    let mut lines = Vec::with_capacity(rows.len());
    for i in rows {
        let state = if i.is_up {
            tr!(cmd_list_up()).resolve_now()
        } else {
            tr!(cmd_list_down()).resolve_now()
        };
        let default_mark = if i.name == default_name {
            format!(" [{}]", tr!(cmd_list_default()).resolve_now())
        } else {
            String::new()
        };
        lines.push(format!(
            "{:<24} {:<10} {:<6} {}{}",
            i.name,
            i.kind,
            state,
            i.addresses.join(", "),
            default_mark
        ));
    }
    lines.join("\n")
}

/// 规则列表的多行文本。
fn format_rules(rules: &[crate::model::TargetRule]) -> String {
    if rules.is_empty() {
        return tr!(cmd_status_no_rules()).resolve_now();
    }
    rules
        .iter()
        .map(|r| {
            let metric = r
                .metric
                .map(|m| format!(" metric {m}"))
                .unwrap_or_default();
            let state = if r.enabled {
                String::new()
            } else {
                " [off]".to_string()
            };
            format!(
                "{} -> {}{} [{}]{}",
                r.target.to_canonical_string(),
                r.interface,
                metric,
                r.rule_id,
                state
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 结构化错误 -> 本地化文本（核心层不持有 UI 字符串，设计文档 §6.3 边界）。
fn error_text(err: &BackendError) -> String {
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
        )
        .resolve_now(),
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
        crate::error::ErrorCode::Unknown => tr!(error_unknown(detail = detail)).resolve_now(),
    }
}

/// 执行报告 -> 多行本地化文本。
fn report_text(report: &crate::model::ExecutionReport) -> String {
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

/// 供 CLI 的 `gui` 子命令调用；快照类型供测试断言使用。
pub fn snapshot_of(service: &CoreService) -> Result<NetworkSnapshot, BackendError> {
    service.inspect()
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
