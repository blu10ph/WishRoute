//! GUI 入口（Teksilo）：与 CLI 共享同一个 [`CoreService`]、错误语义与 `.ftl` 资源。
//!
//! 窗口结构（设计文档 §6.1）：
//! - 接口状态区：每个接口一行（名称 / 类型徽章 / 启停徽章 / 地址 / 默认标记）。
//! - 默认接口选择器：下拉（随接口列表联动）+ 应用按钮。
//! - 目标规则区：每行一条规则，行内直接删除。
//! - 状态栏：最近操作结果，按成功 / 失败着色。
//!
//! i18n（设计文档 §6.3）：翻译资源经 `teksilo-i18n` 编译期键校验
//! （`tr!` 宏在编译期读取 `locales/en-US/` 校验键与参数），
//! 运行时经 `I18nManager` 按 locale 解析，支持运行时切换并持久化到配置文件。

use std::sync::Arc;

use teksilo::data::ListModel;
use teksilo::i18n::{I18nConfig, LanguageIdentifier};
use teksilo::prelude::*;
use teksilo::widgets::{
    Badge, Button, ButtonVariant, ComboBox, Divider, Expand, FixedSize, GroupBox, HStack,
    IconLocation, IconWidget, MinSize, Padding, Repeater, ScrollArea, Spacer, StatusBar,
    TextWidget, TextInput, Toggle, VStack,
};

use crate::config::PersistedRule;
use crate::error::BackendError;
use crate::model::{
    InterfaceId, InterfaceInfo, MutationPlan, MutationStep, RuleId, StepStatus, Target,
};
use crate::CoreService;

/// 规则列表的一行数据：持久化意图 + 系统内实际存在性。
#[derive(Debug, Clone, PartialEq, Eq)]
struct RuleRowData {
    target: String,
    interface: String,
    metric: Option<u32>,
    rule_id: String,
    /// 配置中的启用意图。
    enabled: bool,
    /// 系统路由表中当前是否存在。
    in_system: bool,
}

/// 支持的界面语言（与 CLI `--lang` 一致）。
const LOCALES: [&str; 2] = ["zh-CN", "en-US"];

/// 行内小图标（feather 风格线性图标，颜色由主题接管）。
const SVG_REFRESH: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><polyline points='23 4 23 10 17 10'/><path d='M20.49 15a9 9 0 1 1-2.12-9.36L23 10'/></svg>";
const SVG_PLUS: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><line x1='12' y1='5' x2='12' y2='19'/><line x1='5' y1='12' x2='19' y2='12'/></svg>";
const SVG_TRASH: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><polyline points='3 6 5 6 21 6'/><path d='M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2'/></svg>";
const SVG_CHECK: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><polyline points='20 6 9 17 4 12'/></svg>";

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
                .size(1020, 720)
                .root(move |tree, _state| tree.add(AppWindow::new(Arc::clone(&service)))),
        )
        .run();
    Ok(())
}

/// 主窗口根部件。
pub struct AppWindow {
    service: Arc<CoreService>,
    interfaces_model: ListModel<InterfaceInfo>,
    rules_model: ListModel<RuleRowData>,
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
            interfaces_model: ListModel::from_vec(Vec::new()),
            rules_model: ListModel::from_vec(Vec::new()),
            root: None,
        }
    }
}

/// 写状态栏：文本 + 语义色。
fn emit_status(status: &Signal<String>, role: &Signal<TextRole>, text: String, r: TextRole) {
    status.set(text);
    role.set(r);
}

/// 读取系统状态并写入列表模型与信号。
#[allow(clippy::too_many_arguments)]
fn refresh_state(
    service: &CoreService,
    interfaces_model: &ListModel<InterfaceInfo>,
    rules_model: &ListModel<RuleRowData>,
    default_name: &Signal<String>,
    selected: &Signal<Option<InterfaceInfo>>,
    interfaces_hint: &Signal<String>,
    rules_hint: &Signal<String>,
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

            let name = snapshot
                .default_interface
                .as_ref()
                .map(|i| i.to_string())
                .unwrap_or_default();
            default_name.set(name.clone());
            let should_reset = match selected.get() {
                Some(current) => current.name != name,
                None => true,
            };
            if should_reset {
                selected.set(
                    snapshot
                        .interfaces
                        .iter()
                        .find(|i| i.name == name)
                        .cloned(),
                );
            }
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
        }
        Err(err) => emit_status(
            status,
            status_role,
            error_text(&err),
            TextRole::Error,
        ),
    }
}

/// 接口列表的一行。
fn interface_row(info: &InterfaceInfo) -> Box<dyn Widget> {
    let kind_badge = Badge::new(lit!(info.kind.clone()));
    let state_badge = if info.is_up {
        Badge::new(tr!(cmd_list_up()))
            .background(SurfaceRole::Sunken)
            .text_role(TextRole::Success)
    } else {
        Badge::new(tr!(cmd_list_down()))
            .background(SurfaceRole::Sunken)
            .text_role(TextRole::Error)
    };
    let default_badge = if info.is_default {
        Some(
            Badge::new(tr!(cmd_list_default()))
                .background(SurfaceRole::Sunken)
                .text_role(TextRole::Accent),
        )
    } else {
        None
    };
    let addresses = info.addresses.join("   ");
    let row = HStack::new().spacing(10.0)
        .child(
            MinSize::new(200.0, 0.0)
                .child(TextWidget::new(lit!(info.name.clone())).style(TextStyleRole::BodyBold)),
        )
        .child(kind_badge)
        .child(state_badge)
        .child_opt(default_badge)
        .child(
            Expand::new().child(
                TextWidget::new(lit!(addresses))
                    .style(TextStyleRole::Small)
                    .color(TextRole::Secondary)
                    .single_line(),
            ),
        );
    Box::new(
        MinSize::new(0.0, 30.0)
            .child(Padding::uniform(4.0).child(row)),
    )
}

/// 规则列表的一行：配置意图（Toggle 启停）+ 系统存在性徽章 + 行内删除。
fn rule_row(
    row: &RuleRowData,
    service: &Arc<CoreService>,
    status: &Signal<String>,
    status_role: &Signal<TextRole>,
    refresh: impl Fn() + 'static + Clone,
) -> Box<dyn Widget> {
    let metric_text = row
        .metric
        .map(|m| format!("metric {m}"))
        .unwrap_or_default();

    let state_badge = if !row.enabled {
        Badge::new(tr!(cmd_rule_state_disabled()))
            .background(SurfaceRole::Sunken)
            .text_role(TextRole::Secondary)
    } else if row.in_system {
        Badge::new(tr!(cmd_rule_state_active()))
            .background(SurfaceRole::Sunken)
            .text_role(TextRole::Success)
    } else {
        Badge::new(tr!(cmd_rule_state_stale()))
            .background(SurfaceRole::Sunken)
            .text_role(TextRole::Error)
    };

    // 启停开关：切换即经 Broker 落到系统路由，并同步配置意图。
    let toggle_state = Signal::new(row.enabled);
    let toggle = {
        let service = Arc::clone(service);
        let status = status.clone();
        let status_role = status_role.clone();
        let refresh = refresh.clone();
        let toggle_state = toggle_state.clone();
        let target = row.target.clone();
        let interface = row.interface.clone();
        let metric = row.metric;
        let rule_id = row.rule_id.clone();
        move |new_enabled: bool, _ctx: &mut EventContext| {
            let parsed = match Target::parse(&target) {
                Ok(t) => t,
                Err(err) => {
                    emit_status(
                        &status,
                        &status_role,
                        tr!(error_invalid_target(detail = format!("{target}: {err}")))
                            .resolve_now(),
                        TextRole::Error,
                    );
                    toggle_state.set(!new_enabled);
                    return;
                }
            };
            let step = if new_enabled {
                MutationStep::AddTargetRoute {
                    target: parsed,
                    interface: InterfaceId::new(interface.clone()),
                    metric,
                }
            } else {
                MutationStep::RemoveTargetRoute {
                    rule_id: RuleId::new(rule_id.clone()),
                }
            };
            let plan = MutationPlan::single(step);
            match crate::elevation::run_with_broker(&service, &plan) {
                Ok(report) if report.is_success() => {
                    // 同步持久化意图；系统态与配置态保持一致。
                    let mut config = crate::config::load_config().unwrap_or_default();
                    if new_enabled {
                        config.upsert_rule(PersistedRule {
                            target: target.clone(),
                            interface: interface.clone(),
                            metric,
                            enabled: true,
                        });
                    }
                    config.set_rule_enabled(&target, new_enabled);
                    let _ = crate::config::save_config(&config);
                    let text = if new_enabled {
                        tr!(cmd_rule_enable_applied(target = target.clone())).resolve_now()
                    } else {
                        tr!(cmd_rule_disable_applied(target = target.clone())).resolve_now()
                    };
                    emit_status(&status, &status_role, text, TextRole::Success);
                    refresh();
                }
                Ok(report) => {
                    toggle_state.set(!new_enabled);
                    emit_status(
                        &status,
                        &status_role,
                        report_text(&report),
                        TextRole::Error,
                    );
                }
                Err(err) => {
                    toggle_state.set(!new_enabled);
                    emit_status(&status, &status_role, error_text(&err), TextRole::Error);
                }
            }
        }
    };

    // 删除：从系统移除（若在），并清掉持久化定义。
    let remove = {
        let service = Arc::clone(service);
        let status = status.clone();
        let status_role = status_role.clone();
        let refresh = refresh.clone();
        let rule_id = row.rule_id.clone();
        let in_system = row.in_system;
        let target = row.target.clone();
        move |_ctx: &mut EventContext| {
            if in_system {
                let plan = MutationPlan::single(MutationStep::RemoveTargetRoute {
                    rule_id: RuleId::new(rule_id.clone()),
                });
                match crate::elevation::run_with_broker(&service, &plan) {
                    Ok(report) if report.is_success() => {}
                    Ok(report) => {
                        emit_status(
                            &status,
                            &status_role,
                            report_text(&report),
                            TextRole::Error,
                        );
                        return;
                    }
                    Err(err) => {
                        emit_status(&status, &status_role, error_text(&err), TextRole::Error);
                        return;
                    }
                }
            }
            let mut config = crate::config::load_config().unwrap_or_default();
            config.remove_rule(&target);
            let _ = crate::config::save_config(&config);
            emit_status(
                &status,
                &status_role,
                tr!(gui_status_rule_removed(rule = rule_id.clone())).resolve_now(),
                TextRole::Success,
            );
            refresh();
        }
    };

    let row_widget = HStack::new().spacing(10.0)
        .child(
            MinSize::new(180.0, 0.0)
                .child(
                    TextWidget::new(lit!(row.target.clone()))
                        .style(TextStyleRole::BodyBold)
                        .single_line(),
                ),
        )
        .child(TextWidget::new(lit!("→")).style(TextStyleRole::Small))
        .child(
            MinSize::new(140.0, 0.0)
                .child(TextWidget::new(lit!(row.interface.clone())).single_line()),
        )
        .child(
            TextWidget::new(lit!(metric_text))
                .style(TextStyleRole::Small)
                .color(TextRole::Secondary),
        )
        .child(state_badge)
        .child(Spacer::new())
        .child(
            TextWidget::new(lit!(row.rule_id.clone()))
                .style(TextStyleRole::Tiny)
                .color(TextRole::Secondary),
        )
        .child(Toggle::new(toggle_state).on_change(toggle))
        .child(
            Button::new(tr!(gui_remove_rule()))
                .variant(ButtonVariant::Destructive)
                .icon(
                    IconWidget::from_svg(SVG_TRASH).icon_size(13.0),
                    IconLocation::Leading,
                )
                .on_activate_fn(remove),
        );
    Box::new(
        MinSize::new(0.0, 34.0)
            .child(Padding::uniform(4.0).child(row_widget)),
    )
}

impl Widget for AppWindow {
    fn build(&mut self, ctx: &mut BuildContext) -> Vec<WidgetId> {
        // ---- 响应式状态（设计文档 §6.2 的信号映射） ----
        let default_name: Signal<String> = ctx.signal(String::new());
        let selected_interface: Signal<Option<InterfaceInfo>> = ctx.signal(None);
        let status_text: Signal<String> = ctx.signal(String::new());
        let status_role: Signal<TextRole> = ctx.signal(TextRole::Secondary);
        let interfaces_hint: Signal<String> = ctx.signal(String::new());
        let rules_hint: Signal<String> = ctx.signal(String::new());
        let target_input: Signal<String> = ctx.signal(String::new());
        let interface_input: Signal<String> = ctx.signal(String::new());
        let metric_input: Signal<String> = ctx.signal(String::new());
        let lang_selected: Signal<Option<String>> = ctx.signal(
            // 初始值 = 当前激活 locale，语言框与界面语言保持一致。
            teksilo::i18n::current_locale().map(|s| s.get().to_string()),
        );

        // 刷新：读路径无需提权。
        let do_refresh = {
            let service = Arc::clone(&self.service);
            let interfaces_model = self.interfaces_model.clone();
            let rules_model = self.rules_model.clone();
            let default_name = default_name.clone();
            let selected = selected_interface.clone();
            let interfaces_hint = interfaces_hint.clone();
            let rules_hint = rules_hint.clone();
            let status = status_text.clone();
            let status_role = status_role.clone();
            move || {
                refresh_state(
                    &service,
                    &interfaces_model,
                    &rules_model,
                    &default_name,
                    &selected,
                    &interfaces_hint,
                    &rules_hint,
                    &status,
                    &status_role,
                );
            }
        };

        // 首次构建即加载当前系统状态。
        do_refresh();
        emit_status(
            &status_text,
            &status_role,
            tr!(gui_status_idle()).resolve_now(),
            TextRole::Secondary,
        );

        // ---- 默认接口选择器 ----
        let set_default = {
            let service = Arc::clone(&self.service);
            let selected = selected_interface.clone();
            let status = status_text.clone();
            let status_role = status_role.clone();
            let refresh = do_refresh.clone();
            move |_ctx: &mut EventContext| {
                let Some(info) = selected.get() else {
                    return;
                };
                let name = info.name.clone();
                let plan = MutationPlan::single(MutationStep::SetDefaultInterface {
                    interface: InterfaceId::new(name.clone()),
                });
                match crate::elevation::run_with_broker(&service, &plan) {
                    Ok(report) if report.is_success() => emit_status(
                        &status,
                        &status_role,
                        tr!(gui_status_default_changed(interface = name.clone()))
                            .resolve_now(),
                        TextRole::Success,
                    ),
                    Ok(report) => emit_status(
                        &status,
                        &status_role,
                        report_text(&report),
                        TextRole::Error,
                    ),
                    Err(err) => {
                        emit_status(&status, &status_role, error_text(&err), TextRole::Error)
                    }
                }
                refresh();
            }
        };

        // ---- 添加规则 ----
        let add_rule = {
            let service = Arc::clone(&self.service);
            let target_input = target_input.clone();
            let interface_input = interface_input.clone();
            let metric_input = metric_input.clone();
            let status = status_text.clone();
            let status_role = status_role.clone();
            let refresh = do_refresh.clone();
            move |_ctx: &mut EventContext| {
                let target_text = target_input.get();
                let iface_text = interface_input.get();
                let target = match Target::parse(&target_text) {
                    Ok(target) => target,
                    Err(err) => {
                        emit_status(
                            &status,
                            &status_role,
                            tr!(error_invalid_target(detail = format!("{target_text}: {err}")))
                                .resolve_now(),
                            TextRole::Error,
                        );
                        return;
                    }
                };
                let metric_value = metric_input.get().trim().parse::<u32>().ok();
                let plan = MutationPlan::single(MutationStep::AddTargetRoute {
                    target: target.clone(),
                    interface: InterfaceId::new(iface_text.clone()),
                    metric: metric_value,
                });
                match crate::elevation::run_with_broker(&service, &plan) {
                    Ok(report) if report.is_success() => {
                        // GUI 添加的规则同时持久化（设计文档 §5.3 常用规则）。
                        let mut config = crate::config::load_config().unwrap_or_default();
                        config.upsert_rule(PersistedRule {
                            target: target.to_canonical_string(),
                            interface: iface_text.clone(),
                            metric: metric_value,
                            enabled: true,
                        });
                        let _ = crate::config::save_config(&config);
                        emit_status(
                            &status,
                            &status_role,
                            tr!(gui_status_rule_added(
                                target = target_text.clone(),
                                interface = iface_text.clone(),
                            ))
                            .resolve_now(),
                            TextRole::Success,
                        );
                        target_input.set(String::new());
                        metric_input.set(String::new());
                    }
                    Ok(report) => emit_status(
                        &status,
                        &status_role,
                        report_text(&report),
                        TextRole::Error,
                    ),
                    Err(err) => {
                        emit_status(&status, &status_role, error_text(&err), TextRole::Error)
                    }
                }
                refresh();
            }
        };

        // ---- 语言切换：运行时切换并持久化（设计文档 §6.3） ----
        let on_language = {
            let status_text = status_text.clone();
            let status_role = status_role.clone();
            move |locale: &String, ctx: &mut EventContext| {
                ctx.set_locale(locale.clone());
                let mut config = crate::config::load_config().unwrap_or_default();
                config.lang = Some(locale.clone());
                if let Err(err) = crate::config::save_config(&config) {
                    emit_status(
                        &status_text,
                        &status_role,
                        tr!(error_config_error(detail = err.to_string())).resolve_now(),
                        TextRole::Error,
                    );
                }
            }
        };

        // ---- 行组件工厂 ----
        let interfaces_repeater = Repeater::new(self.interfaces_model.clone(), |info| {
            interface_row(info)
        });
        let rules_repeater = {
            let service = Arc::clone(&self.service);
            let status = status_text.clone();
            let status_role = status_role.clone();
            let refresh = do_refresh.clone();
            Repeater::new(self.rules_model.clone(), move |rule| {
                rule_row(rule, &service, &status, &status_role, refresh.clone())
            })
        };

        // ---- 布局（§6.1 三区 + 状态栏，Fluent 预设） ----
        let platform = self.service.capabilities().platform;
        let language_box =
            ComboBox::new(LOCALES, lang_selected).on_select(on_language);
        let default_box = ComboBox::from_model(
            self.interfaces_model.clone(),
            selected_interface.clone(),
            |info: &InterfaceInfo| lit!(info.name.clone()),
        )
        .placeholder(tr!(gui_default_interface()))
        .on_select({
            let selected = selected_interface.clone();
            move |info: &InterfaceInfo, _ctx: &mut EventContext| {
                selected.set(Some(info.clone()));
            }
        });

        let root = Padding::uniform(20.0).child(
            VStack::new().spacing(12.0)
                .child(
                    // 头部：标题 + 语言 + 刷新
                    HStack::new().spacing(10.0)
                        .child(
                            TextWidget::new(tr!(gui_app_title()))
                                .style(TextStyleRole::BodyBold),
                        )
                        .child(Spacer::new())
                        .child(TextWidget::new(tr!(gui_language())).style(TextStyleRole::Small))
                        .child(language_box)
                        .child(
                            Button::new(tr!(gui_refresh()))
                                .variant(ButtonVariant::Tinted)
                                .icon(
                                    IconWidget::from_svg(SVG_REFRESH).icon_size(14.0),
                                    IconLocation::Leading,
                                )
                                .on_activate_fn({
                                    let refresh = do_refresh.clone();
                                    let status = status_text.clone();
                                    let status_role = status_role.clone();
                                    move |_ctx| {
                                        refresh();
                                        emit_status(
                                            &status,
                                            &status_role,
                                            tr!(gui_status_refreshed()).resolve_now(),
                                            TextRole::Secondary,
                                        );
                                    }
                                }),
                        ),
                )
                .child(Divider::new())
                .child(
                    // 默认接口选择器
                    GroupBox::new(tr!(gui_default_interface())).child(
                        HStack::new().spacing(10.0)
                            .child(
                                MinSize::new(240.0, 0.0).child(default_box),
                            )
                            .child(
                                Button::new(tr!(gui_set_default()))
                                    .variant(ButtonVariant::Filled)
                                    .icon(
                                        IconWidget::from_svg(SVG_CHECK).icon_size(14.0),
                                        IconLocation::Leading,
                                    )
                                    .on_activate_fn(set_default),
                            )
                            .child(Spacer::new())
                            .child(
                                TextWidget::new(lit!(platform.clone()))
                                    .style(TextStyleRole::Tiny)
                                    .color(TextRole::Secondary),
                            ),
                    ),
                )
                .child(
                    // 接口状态区
                    GroupBox::new(tr!(gui_interfaces())).child(
                        VStack::new().spacing(6.0)
                            .child(
                                FixedSize::new()
                                    .width(920.0)
                                    .height(210.0)
                                    .child(ScrollArea::new().child(interfaces_repeater)),
                            )
                            .child(
                                TextWidget::new(lit!(""))
                                    .style(TextStyleRole::Small)
                                    .color(TextRole::Secondary)
                                    .text(interfaces_hint.clone()),
                            ),
                    ),
                )
                .child(
                    // 目标规则区
                    GroupBox::new(tr!(gui_rules())).child(
                        VStack::new().spacing(6.0)
                            .child(
                                FixedSize::new()
                                    .width(920.0)
                                    .height(150.0)
                                    .child(ScrollArea::new().child(rules_repeater)),
                            )
                            .child(
                                TextWidget::new(lit!(""))
                                    .style(TextStyleRole::Small)
                                    .color(TextRole::Secondary)
                                    .text(rules_hint.clone()),
                            ),
                    ),
                )
                .child(
                    // 添加规则表单
                    GroupBox::new(tr!(gui_add_rule())).child(
                        HStack::new().spacing(10.0)
                            .child(
                                MinSize::new(220.0, 30.0).child(
                                    TextInput::new(target_input.clone())
                                        .placeholder(tr!(gui_rule_target())),
                                ),
                            )
                            .child(
                                MinSize::new(220.0, 30.0).child(
                                    TextInput::new(interface_input.clone())
                                        .placeholder(tr!(gui_rule_interface())),
                                ),
                            )
                            .child(
                                MinSize::new(140.0, 30.0).child(
                                    TextInput::new(metric_input.clone())
                                        .placeholder(tr!(gui_rule_metric())),
                                ),
                            )
                            .child(
                                Button::new(tr!(gui_add_rule()))
                                    .variant(ButtonVariant::Filled)
                                    .icon(
                                        IconWidget::from_svg(SVG_PLUS).icon_size(14.0),
                                        IconLocation::Leading,
                                    )
                                    .on_activate_fn(add_rule),
                            ),
                    ),
                )
                .child(
                    // 状态栏
                    StatusBar::new().child(
                        TextWidget::new(lit!(""))
                            .style(TextStyleRole::Small)
                            .color(status_role.clone())
                            .text(status_text.clone()),
                    ),
                ),
        );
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
