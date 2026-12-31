//! GUI 入口（Teksilo）：与 CLI 共享同一个 [`CoreService`]、错误语义与 `.ftl` 资源。
//!
//! 窗口结构（UI 重设计 · 方案 A）：
//! - 单窗口 + 左侧导航（纵向 `TabWidget`）：总览 / 网络接口 / 路由规则 / 设置，
//!   每个视图单一职能，避免功能全部平铺在一屏。
//! - 全局状态栏在窗口底部；添加规则走模态对话框，删除规则带确认框。
//! - 总览页是路由拓扑图（`topology` 模块自绘）：左列应用来源 → 中列规则与
//!   底部默认路由 → 右列出口接口与底部默认出口 / 未使用的接口，顶部摘要条
//!   显示默认出口与规则计数。最近操作历史仍写入 `history_model`（最多
//!   [`HISTORY_LIMIT`] 条），目前不在总览页展示。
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

mod topology;
mod views;

use topology::{TopoNode, TopologyData};
use views::SharedUi;

/// 语言选择器的一项：`tag` 用于切换与持久化，`label` 是给用户看的本地语言名。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocaleOption {
    pub(crate) tag: String,
    pub(crate) label: String,
}

/// 当前可用语言（内置 + exe 同级 `locales/` 目录中扫描到的自定义语言）。
pub(crate) fn locale_options() -> Vec<LocaleOption> {
    crate::i18n::available_locales()
        .into_iter()
        .map(|tag| {
            let endonym = tag
                .parse::<LanguageIdentifier>()
                .ok()
                .and_then(|id| teksilo::i18n::language_endonym(&id));
            let label = match endonym {
                Some(name) if !name.is_empty() && name != tag => format!("{name} ({tag})"),
                _ => tag.clone(),
            };
            LocaleOption { tag, label }
        })
        .collect()
}

/// 按标签找到对应选项；不在可用列表中时退回仅显示标签本身。
pub(crate) fn locale_option_for(tag: &str) -> LocaleOption {
    locale_options()
        .into_iter()
        .find(|option| option.tag == tag)
        .unwrap_or_else(|| LocaleOption {
            tag: tag.to_string(),
            label: tag.to_string(),
        })
}

/// “最近操作”历史最多保留的条数。
const HISTORY_LIMIT: usize = 6;

/// 自动刷新间隔（秒）。节流订阅只在窗口可见时唤醒事件循环。
const AUTO_REFRESH_SECS: u64 = 5;

/// 四个视图的键。测试用它指定初始页，`gui --tab` 也用它决定启动后停在哪个视图。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabKey {
    Overview,
    Interfaces,
    Rules,
    Settings,
}

/// 主窗口根部部件。
pub struct AppWindow {
    service: Arc<CoreService>,
    interfaces_model: ListModel<InterfaceInfo>,
    rules_model: ListModel<RuleRowData>,
    history_model: ListModel<HistoryEntry>,
    root: Option<WidgetId>,
    /// 自动刷新的节流唤醒句柄（RAII：随窗口重建/销毁自动退订）。
    tick_guard: Option<teksilo::core::FrameTickSubscription>,
    /// 四个视图的 TabId 在构造期分配，便于测试直接指定初始页。
    tab_ids: [(TabKey, TabId); 4],
    initial_tab: Option<TabKey>,
}

impl AppWindow {
    pub fn new(service: Arc<CoreService>) -> Self {
        Self {
            service,
            interfaces_model: ListModel::from_vec(Vec::new()),
            rules_model: ListModel::from_vec(Vec::new()),
            history_model: ListModel::from_vec(Vec::new()),
            root: None,
            tick_guard: None,
            tab_ids: [
                (TabKey::Overview, TabId::fresh()),
                (TabKey::Interfaces, TabId::fresh()),
                (TabKey::Rules, TabId::fresh()),
                (TabKey::Settings, TabId::fresh()),
            ],
            initial_tab: None,
        }
    }

    /// 指定启动时显示的视图（`gui --tab`）；真实点击由 TabWidget 自己写信号。
    pub fn with_initial_tab(mut self, tab: TabKey) -> Self {
        self.initial_tab = Some(tab);
        self
    }

    fn tab_id(&self, key: TabKey) -> TabId {
        self.tab_ids
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, id)| *id)
            .expect("四个视图的 TabId 在构造期就已分配")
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
            .field("auto_refresh_subscribed", &self.tick_guard.is_some())
            .finish()
    }
}

/// 接口排序：当前默认 → 可承接默认 → 其它已启用 → 已断开；同级按类型与名称。
///
/// Windows 返回的适配器顺序由路由度量决定，且修好枚举后会一并出现回环、
/// 虚拟网卡等条目，界面必须有稳定可读的次序，否则用户找不到那块网卡。
fn iface_sort_key(iface: &InterfaceInfo) -> (u8, u8, String) {
    let group = if iface.is_default {
        0
    } else if iface.can_host_default() {
        1
    } else if iface.is_up || iface.is_dormant {
        2
    } else {
        3
    };
    let kind_rank = match iface.kind.as_str() {
        "ethernet" | "wifi" => 0,
        "cellular" => 1,
        "dialup" => 2,
        "tunnel" => 3,
        "virtual" => 4,
        "other" => 5,
        "loopback" => 6,
        _ => 5,
    };
    (group, kind_rank, iface.name.clone())
}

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
    /// 会被更具体的系统直连网段抢先匹配的网段（`网段 (接口)` 列表）。
    pub(crate) shadowed: Vec<String>,
}

/// 启动图形界面。阻塞直到窗口关闭。
///
/// `initial_tab` 为 `Some` 时启动后直接停在该视图（`gui --tab`），否则停在总览。
/// `lang_override` 是显式的 `--lang` 参数，优先级高于配置文件里的 `lang`；
/// 两者都没有时由 Teksilo 按系统语言自动匹配（含 exe 同级 `locales/` 里的自定义语言）。
pub fn launch(initial_tab: Option<TabKey>, lang_override: Option<&str>) -> Result<(), String> {
    let service = Arc::new(CoreService::new(crate::backend::platform_default_backend()));

    // 语言优先级与 CLI 一致：--lang > 配置文件（GUI 语言选择器持久化处）> 系统 locale。
    let config = crate::config::load_config().unwrap_or_default();
    let user_locale = lang_override
        .map(crate::i18n::normalize_locale)
        .or_else(|| config.lang.as_deref().map(crate::i18n::normalize_locale))
        .and_then(|l| l.parse::<LanguageIdentifier>().ok());

    // 语言目录 = 内置主要语言 + exe 同级 `locales/` 目录里的自定义语言。
    // 目录本身是进程级静态数据，编译进 I18nConfig 时只需把条目列表提升为 'static。
    let catalog = crate::i18n::catalog();
    let compile_entries: Vec<(&'static str, &'static [&'static str])> = catalog
        .entries()
        .iter()
        .map(|entry| (entry.tag, entry.resources))
        .collect();
    let compile_entries: &'static [(&'static str, &'static [&'static str])] =
        Box::leak(compile_entries.into_boxed_slice());
    let supported_locales: Vec<LanguageIdentifier> = catalog
        .entries()
        .iter()
        .filter_map(|entry| entry.tag.parse().ok())
        .collect();

    let i18n = I18nConfig::new()
        // 框架自身的翻译键（菜单、编辑快捷键等），补齐 widget bundle。
        .framework_locales(teksilo::widgets::framework_locales())
        .compile_in(compile_entries)
        .user_locale(user_locale)
        .supported_locales(supported_locales);

    // 窗口标题跟随 Teksilo 解析出的初始语言（配置 / 系统语言），避免标题与界面语言不一致。
    let window_title = {
        let initial = teksilo::i18n::I18nManager::resolve_initial_locale(&i18n);
        crate::i18n::I18n::new(&initial.to_string()).tr("gui-app-title")
    };

    TeksiloAppBuilder::new()
        .theme(fluent::light())
        .i18n(i18n)
        .initial_window(
            WindowConfig::new()
                .title(window_title)
                .size(1080, 720)
                // 左侧导航约 132 + 页面内边距 + 接口行的宽度预算需要约 1000px；
                // 再窄内容就要被裁，所以直接限制窗口的最小尺寸。
                .min_size(1000, 620)
                .root(move |tree, _state| {
            let mut window = AppWindow::new(Arc::clone(&service));
            if let Some(tab) = initial_tab {
                window = window.with_initial_tab(tab);
            }
            tree.add(window)
        }),
        )
        .run();
    Ok(())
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
    has_stale: &Signal<bool>,
    rule_iface: &Signal<Option<InterfaceInfo>>,
    refresh_error: &Signal<String>,
    status: &Signal<String>,
    status_role: &Signal<TextRole>,
    iface_cache: &std::cell::RefCell<Vec<InterfaceInfo>>,
    rule_cache: &std::cell::RefCell<Vec<RuleRowData>>,
    topology: &Signal<TopologyData>,
) {
    match service.inspect() {
        Ok(snapshot) => {
            refresh_error.set(String::new());
            // 排序后写入；内容与上次完全一致时不动模型，避免每 5 秒
            // 触发一次全表重建（Replace 会重置 Repeater 的每一行）。
            // 驱动过滤器绑定（NDIS lightweight filter）不是可操作网卡，
            // 默认收起，只在计数里说明，避免 40+ 条噪声盖掉真正的网卡。
            let hidden_bindings = snapshot
                .interfaces
                .iter()
                .filter(|i| i.is_filter_binding())
                .count();
            let mut interfaces: Vec<InterfaceInfo> = snapshot
                .interfaces
                .iter()
                .filter(|i| !i.is_filter_binding())
                .cloned()
                .collect();
            interfaces.sort_by_key(iface_sort_key);
            if iface_cache.borrow().as_slice() != interfaces.as_slice() {
                *iface_cache.borrow_mut() = interfaces.clone();
                interfaces_model.replace_all(interfaces.clone());
            }

            // 规则区数据源 = 持久化配置（用户意图）∪ 系统实际路由（NetMgmt），
            // 以确定性 rule_id 对齐：配置决定开关状态，系统决定“生效中”徽章。
            // 系统直连网段（on-link）参与最长前缀匹配，用来提示被覆盖的规则。
            let direct_subnets = crate::backend::observe::connected_subnets(&interfaces);
            let shadowed_nets = |target: &str, interface: &str, enabled: bool| -> Vec<String> {
                if !enabled {
                    return Vec::new();
                }
                crate::backend::observe::shadowing_directs(target, interface, &direct_subnets)
                    .iter()
                    .map(|s| format!("{} ({})", s.network, s.interface))
                    .collect()
            };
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
                let shadowed = shadowed_nets(&rule.target, &rule.interface, rule.enabled);
                rows.push(RuleRowData {
                    target: rule.target.clone(),
                    interface: rule.interface.clone(),
                    metric: rule.metric,
                    rule_id,
                    enabled: rule.enabled,
                    in_system,
                    shadowed,
                });
            }
            for system_rule in &snapshot.rules {
                let id = system_rule.rule_id.to_string();
                if !rows.iter().any(|r| r.rule_id == id) {
                    let target = system_rule.target.to_canonical_string();
                    let interface = system_rule.interface.to_string();
                    let shadowed = shadowed_nets(&target, &interface, true);
                    rows.push(RuleRowData {
                        target,
                        interface,
                        metric: system_rule.metric,
                        rule_id: id,
                        enabled: true,
                        in_system: true,
                        shadowed,
                    });
                }
            }
            if rule_cache.borrow().as_slice() != rows.as_slice() {
                *rule_cache.borrow_mut() = rows.clone();
                rules_model.replace_all(rows.clone());
            }

            // 进程级联网观测：活动 TCP 连接 → 规则核对（实际出口是否与规则一致）。
            // 读取路径无需提权；刷新节奏由上面的自动刷新开关 / 5 秒节流和手动刷新统一控制。
            let observe_rules: Vec<crate::backend::observe::RuleSpec> = rows
                .iter()
                .map(|r| crate::backend::observe::RuleSpec {
                    rule_id: r.rule_id.clone(),
                    target: r.target.clone(),
                    interface: r.interface.clone(),
                    enabled: r.enabled,
                    in_system: r.in_system,
                })
                .collect();
            let observation = crate::backend::observe::observe(
                &interfaces,
                &observe_rules,
                snapshot.default_interface.as_ref().map(|id| id.as_str()),
            );

            // 总览拓扑图的数据快照：内容不变时不写信号，避免每 5 秒重排一次。
            topology.set_if_changed(TopologyData {
                rules: rows.clone(),
                interfaces: interfaces.clone(),
                default_interface: snapshot.default_interface.clone(),
                observation,
            });

            // ---- 总览页：默认出口卡片 ----
            let default_info = snapshot
                .default_interface
                .as_ref()
                .and_then(|id| snapshot.interfaces.iter().find(|i| &i.id == id));
            match default_info {
                Some(info) => {
                    default_name.set(info.name.clone());
                    let addr = info
                        .addresses
                        .iter()
                        .find(|a| !a.contains(':'))
                        .cloned()
                        .or_else(|| info.addresses.first().cloned())
                        .unwrap_or_default();
                    let network = info
                        .network_name
                        .as_ref()
                        .map(|n| format!("{n} · "))
                        .unwrap_or_default();
                    default_detail.set(format!(
                        "{network}{} · {addr}",
                        views::kind_label(&info.kind)
                    ));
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
            has_stale.set(rows.iter().any(|r| r.enabled && !r.in_system));
            interfaces_count.set(if hidden_bindings > 0 {
                tr!(gui_iface_count_hidden(
                    count = interfaces.len().to_string(),
                    hidden = hidden_bindings.to_string()
                ))
                .resolve_now()
            } else {
                tr!(gui_iface_count(count = interfaces.len().to_string())).resolve_now()
            });

            interfaces_hint.set(if interfaces.is_empty() {
                tr!(cmd_list_empty()).resolve_now()
            } else {
                String::new()
            });
            rules_hint.set(if rows.is_empty() {
                tr!(cmd_status_no_rules()).resolve_now()
            } else {
                String::new()
            });

            // 添加规则对话框：优先选中“能承接默认出口”的接口；
            // 之前选中的接口若已消失（拔线 / 网卡禁用），必须清掉，
            // 否则对话框会拿着一个不存在于列表里的选项。
            let stale = rule_iface
                .get()
                .filter(|picked| !interfaces.iter().any(|i| i.index == picked.index));
            if stale.is_some() || rule_iface.get().is_none() {
                let preferred = interfaces
                    .iter()
                    .find(|i| i.can_host_default() && !i.is_default)
                    .or_else(|| interfaces.iter().find(|i| i.can_host_default()))
                    .or_else(|| interfaces.iter().find(|i| i.is_up));
                rule_iface.set(preferred.cloned());
            }
        }
        Err(err) => {
            // 列表保留上次内容，但必须说清“这是旧的、这次没读到”。
            refresh_error.set(
                tr!(gui_iface_refresh_failed(detail = error_text(&err))).resolve_now(),
            );
            note_status(
                history_model,
                status,
                status_role,
                error_text(&err),
                TextRole::Error,
            );
        }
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
        let has_stale: Signal<bool> = ctx.signal(false);
        let target_input: Signal<String> = ctx.signal(String::new());
        let metric_input: Signal<String> = ctx.signal(String::new());
        let rule_iface: Signal<Option<InterfaceInfo>> = ctx.signal(None);
        let refresh_error: Signal<String> = ctx.signal(String::new());
        let auto_refresh: Signal<bool> = ctx.signal(
            crate::config::load_config()
                .unwrap_or_default()
                .auto_refresh_enabled(),
        );
        let lang_selected: Signal<Option<LocaleOption>> = ctx.signal(
            // 初始值 = 当前激活 locale，语言框与界面语言保持一致。
            teksilo::i18n::current_locale()
                .map(|s| locale_option_for(&s.get().to_string())),
        );
        // 四个视图的 TabId 在构造期分配（测试可直接指定初始页，
        // “管理规则”等跨视图跳转也用它）。
        let tab_overview = self.tab_id(TabKey::Overview);
        let tab_interfaces = self.tab_id(TabKey::Interfaces);
        let tab_rules = self.tab_id(TabKey::Rules);
        let tab_settings = self.tab_id(TabKey::Settings);
        let selected_tab: Signal<Option<TabId>> = ctx.signal(self.initial_tab.map(|key| {
            self.tab_ids
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, id)| *id)
                .unwrap_or(tab_overview)
        }));

        // 总览拓扑图：数据快照 + 选中 / 悬停 / 未使用接口折叠状态。
        let topology: Signal<TopologyData> = ctx.signal(TopologyData::default());
        let topo_selected: Signal<Option<TopoNode>> = ctx.signal(None);
        let topo_hovered: Signal<Option<TopoNode>> = ctx.signal(None);
        // 未使用的接口在真实机器上可能有几十个（虚拟交换机、WAN Miniport 等），
        // 默认展开会把三列拓扑拉出几屏，违背“一屏看清流量去向”；默认折叠，单击展开。
        let topo_unused_open: Signal<bool> = ctx.signal(false);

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
            let has_stale = has_stale.clone();
            let rule_iface = rule_iface.clone();
            let refresh_error = refresh_error.clone();
            let status = status_text.clone();
            let status_role = status_role.clone();
            // 内容缓存：仅当快照真的变化时才 replace_all，节流刷新不重画没变的行。
            let iface_cache: Rc<std::cell::RefCell<Vec<InterfaceInfo>>> =
                Rc::new(std::cell::RefCell::new(Vec::new()));
            let rule_cache: Rc<std::cell::RefCell<Vec<RuleRowData>>> =
                Rc::new(std::cell::RefCell::new(Vec::new()));
            let topology = topology.clone();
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
                    &has_stale,
                    &rule_iface,
                    &refresh_error,
                    &status,
                    &status_role,
                    &iface_cache,
                    &rule_cache,
                    &topology,
                );
            }) as Rc<dyn Fn()>
        };

        // 自动刷新：5 秒节流的唤醒订阅（只在窗口可见时驱动），
        // 让“插网线 / 连 Wi‑Fi 之后界面停在旧数据”不再需要用户连点刷新。
        let tick_handle = ctx.subscribe_frame_tick_throttled(std::time::Duration::from_secs(
            AUTO_REFRESH_SECS,
        ));
        let elapsed: Rc<std::cell::Cell<f32>> = Rc::new(std::cell::Cell::new(0.0));
        let tick_auto = auto_refresh.clone();
        let tick_refresh = Rc::clone(&refresh);
        let frame_tick = ctx.frame_tick();
        ctx.effect(&frame_tick, move |delta: &f32| {
            if !tick_auto.get() {
                return;
            }
            let next = elapsed.get() + *delta;
            if next >= AUTO_REFRESH_SECS as f32 {
                elapsed.set(0.0);
                tick_refresh();
            } else {
                elapsed.set(next);
            }
        });
        self.tick_guard = Some(tick_handle);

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
            refresh_error,
            auto_refresh,
            rules_hint,
            interfaces_count,
            rules_big,
            rules_detail,
            has_stale,
            topology,
            topo_selected,
            topo_hovered,
            topo_unused_open,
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
    use crate::model::{Capabilities, InterfaceId, NetworkSnapshot};

    /// 造一个有 `count` 块网卡的 Mock 后端（默认出口在第一块上）。
    fn many_interfaces_service(count: usize) -> Arc<CoreService> {
        let interfaces = (0..count)
            .map(|i| InterfaceInfo {
                id: InterfaceId::new(format!("nic{i}")),
                name: format!("VirtualBox Host-Only Network {i}"),
                kind: if i % 2 == 0 { "ethernet" } else { "wifi" }.into(),
                addresses: vec![format!("10.0.{i}.5/24")],
                is_default: i == 0,
                is_up: true,
                is_dormant: false,
                network_name: Some(format!("SomeLongNetworkName-{i}")),
                description: Some("Intel(R) Wi-Fi 6 AX200 160MHz Model X".into()),
                link_speed_mbps: Some(1000),
                index: i as u32 + 1,
                gateway: Some("10.0.0.1".into()),
            })
            .collect::<Vec<_>>();
        let snapshot = NetworkSnapshot {
            interfaces,
            default_interface: Some(InterfaceId::new("nic0")),
            rules: Vec::new(),
        };
        Arc::new(CoreService::new(Box::new(MockBackend::new(
            snapshot,
            Capabilities::default(),
        ))))
    }

    fn dump_tree(
        tree: &teksilo::core::WidgetTree,
        id: WidgetId,
        depth: usize,
        out: &mut Vec<String>,
    ) {
        let b = tree.bounds(id);
        let name = tree.widget_type_name(id).unwrap_or("?");
        let short = name.rsplit("::").next().unwrap_or(name);
        // 只打印真正参与布局的节点：未选中的页签内容是 0x0 的休眠子树，
        // 打出来只会淹没有用信息。
        if b.width > 0.0 || b.height > 0.0 {
            out.push(format!(
                "{:>2} {:<22} x={:<6.0} y={:<6.0} w={:<6.0} h={:<6.0}",
                depth,
                short,
                b.x,
                b.y,
                b.width,
                b.height
            ));
        }
        for child in tree.children(id) {
            dump_tree(tree, child, depth + 1, out);
        }
    }

    /// 收集满足条件的节点（深度优先，返回 id + 边界 + 类型名）。
    fn collect(
        tree: &teksilo::core::WidgetTree,
        id: WidgetId,
        out: &mut Vec<(WidgetId, teksilo::canvas::Rect, &'static str)>,
    ) {
        let b = tree.bounds(id);
        let name = tree.widget_type_name(id).unwrap_or("?");
        out.push((id, b, name));
        for child in tree.children(id) {
            collect(tree, child, out);
        }
    }

    /// 回归：接口列表必须吃满面板高度，页面也不得把窗口撑破。
    ///
    /// 两个曾经的实际故障（实测数据）：
    /// - `ScrollArea` 在没拿到高度提议时回退到固定 200px，于是 620px 高的面板
    ///   里列表只有 200px，其余全是空白；
    /// - 明细行不换行 + 名称固定 200px，使页面固有宽度约 1322px，右侧
    ///   「设为默认」按钮被推到窗口外（看起来像“按钮不见了”）。
    #[test]
    fn interfaces_list_fills_panel_and_fits_window() {
        // 1080x720 = 窗口默认；1000x620 = `min_size`，比这更窄的窗口被 min_size 挡住，
        // 所以不再测 864/800（那种尺寸实际到不了，测了只会逼出更小的内容宽度）。
        for (w, h) in [(1080.0f32, 720.0f32), (1000.0, 620.0)] {
            assert_interfaces_layout(w, h);
        }
    }

    fn assert_interfaces_layout(w: f32, h: f32) {
        let service = many_interfaces_service(24);
        let mut tree = teksilo::core::WidgetTree::new();
        let id = tree.add(AppWindow::new(service).with_initial_tab(TabKey::Interfaces));
        tree.layout(SizeProposal::exact(w, h));

        let mut nodes = Vec::new();
        collect(&tree, id, &mut nodes);

        // 1) 列表可视高度：取“内容比视口高”的那个 ScrollArea（即接口列表）。
        let list_area = nodes
            .iter()
            .filter(|(_, _, name)| name.contains("ScrollArea"))
            .filter(|(sid, bounds, _)| {
                tree.children(*sid)
                    .iter()
                    .any(|c| tree.bounds(*c).height > bounds.height + 1.0)
            })
            .max_by(|a, b| a.1.width.total_cmp(&b.1.width))
            .expect("应能找到接口列表的 ScrollArea");
        let viewport = list_area.1;
        assert!(
            viewport.height >= h * 0.5,
            "[{w}x{h}] 列表可视高度 {} 太矮：ScrollArea 没吃到面板剩余高度",
            viewport.height
        );

        // 2) 横向不得溢出窗口。
        let offenders: Vec<String> = nodes
            .iter()
            .filter(|(_, b, _)| b.width > 0.0)
            .filter(|(_, b, _)| b.x + b.width > w + 12.0 || b.x < -12.0)
            .map(|(_, b, name)| {
                let short = name.rsplit("::").next().unwrap_or(name);
                format!("{short}@x={:.0},w={:.0}", b.x, b.width)
            })
            .collect();
        assert!(
            offenders.is_empty(),
            "[{w}x{h}] 有内容超出窗口宽度：{}",
            offenders.join(", ")
        );

        // 3) 按钮必须落在可视范围内（曾经的故障就是它被推到窗口外）。
        let buttons: Vec<&str> = nodes
            .iter()
            .filter(|(_, b, name)| name.ends_with("Button") && b.width > 0.0)
            .map(|(_, b, _)| {
                assert!(
                    b.x >= 0.0 && b.x + b.width <= w,
                    "[{w}x{h}] 按钮 x={:.0} w={:.0} 超出窗口",
                    b.x,
                    b.width
                );
                "ok"
            })
            .collect();
        assert!(!buttons.is_empty(), "接口行里应当有「设为默认」按钮");

        // 4) 文本单元不得比窗口还宽（超宽就该折行，而不是把内容推到窗口外）。
        let overwide: Vec<String> = nodes
            .iter()
            .filter(|(_, b, name)| name.ends_with("TextWidget") && b.width > w + 1.0)
            .map(|(_, b, _)| format!("w={:.0}", b.width))
            .collect();
        assert!(
            overwide.is_empty(),
            "[{w}x{h}] 有文本单元宽于窗口：{}",
            overwide.join(", ")
        );

        let card = nodes
            .iter()
            .filter(|(_, b, name)| name.ends_with("Card") && b.width > 0.0)
            .max_by(|a, b| a.1.width.total_cmp(&b.1.width))
            .expect("接口页应当有列表 Card");
        // 5) 卡片要跟着窗口铺满（留白不超过面板内边距），也不能被压扁。
        assert!(
            card.1.x + card.1.width >= w - 40.0,
            "[{w}x{h}] 列表卡片只到 x={:.0}（宽 {:.0}），右边空出 {:.0}px",
            card.1.x,
            card.1.width,
            w - (card.1.x + card.1.width)
        );
        assert!(
            card.1.width >= 660.0,
            "[{w}x{h}] 列表卡片宽度只有 {:.0}，内容被压扁了",
            card.1.width
        );
        assert!(
            card.1.x + card.1.width <= w + 1.0,
            "[{w}x{h}] 列表卡片右边缘 {:.0} 超出窗口 {w}",
            card.1.x + card.1.width
        );
    }

    /// 关键行为：列表卡片必须**随窗口宽度变化**。曾经有一版把内容硬夹成固定上限
    /// （700），不裁切但也不跟着窗口变宽，用户一眼就看出“怎么又成固定宽度了”。
    /// 宽度提议为开放（`width: None`）时 `Expand::horizontal()` 会按 0 基数上报、
    /// 卡片塌成 0 宽——但实机走的是有界提议（窗口宽度会传进来，缩放窗口能看到卡片
    /// 跟着变），所以这里断言的是“跟着变”，而不是给开放提议兜底。
    #[test]
    fn interfaces_card_tracks_window_width() {
        let narrow = interfaces_card_width(1000.0, 620.0);
        let wide = interfaces_card_width(1600.0, 900.0);
        println!("card width: 1000 窗口 {narrow:.0} → 1600 窗口 {wide:.0}");
        assert!(narrow >= 660.0, "1000 宽窗口下卡片只有 {narrow:.0}，太窄");
        assert!(
            wide > narrow + 300.0,
            "卡片宽度没跟着窗口变：1000→{narrow:.0}，1600→{wide:.0}"
        );
        assert!(
            wide <= 1600.0 - 132.0,
            "1600 宽窗口下卡片 {wide:.0} 超过可用宽度"
        );
    }

    /// 列表里最宽那张 Card 的宽度（用于比较不同窗口宽度下的表现）。
    fn interfaces_card_width(w: f32, h: f32) -> f32 {
        let service = many_interfaces_service(24);
        let mut tree = teksilo::core::WidgetTree::new();
        let id = tree.add(AppWindow::new(service).with_initial_tab(TabKey::Interfaces));
        tree.layout(SizeProposal::exact(w, h));
        let mut nodes = Vec::new();
        collect(&tree, id, &mut nodes);
        nodes
            .iter()
            .filter(|(_, b, name)| name.ends_with("Card") && b.width > 0.0)
            .map(|(_, b, _)| b.width)
            .fold(0.0f32, f32::max)
    }

    /// 诊断用（默认不跑）：用**本机真实网卡数据**跑一遍接口页布局。
    /// 合成数据的字符串偏短，真实数据（长驱动名 + IPv6）才能暴露折行/溢出问题。
    /// 运行：`cargo test -- --ignored --nocapture dump_real_interfaces_layout`
    #[test]
    #[ignore]
    fn dump_real_interfaces_layout() {
        let w = std::env::var("WISHROUTE_DUMP_W")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1080.0f32);
        let h = std::env::var("WISHROUTE_DUMP_H")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(720.0f32);
        let backend = crate::backend::platform_default_backend();
        let snapshot = backend.inspect().expect("读取本机网卡快照失败");
        let caps = backend.capabilities();
        drop(backend);
        let service = Arc::new(CoreService::new(Box::new(MockBackend::new(
            snapshot, caps,
        ))));
        let mut tree = teksilo::core::WidgetTree::new();
        let id = tree.add(AppWindow::new(service).with_initial_tab(TabKey::Interfaces));
        // WISHROUTE_DUMP_OPEN=1 → 宽度提议开放（复现运行时可能的无界测量路径）。
        let proposal = if std::env::var("WISHROUTE_DUMP_OPEN").is_ok() {
            println!("(宽度提议开放)");
            SizeProposal {
                width: None,
                height: Some(h),
            }
        } else {
            SizeProposal::exact(w, h)
        };
        tree.layout(proposal);
        let mut out = Vec::new();
        dump_tree(&tree, id, 0, &mut out);
        println!("==== 真实数据 · 窗口 {w}x{h} ====");
        for line in out.iter().take(200) {
            println!("{line}");
        }
        let over: Vec<&String> = out
            .iter()
            .filter(|l| {
                l.contains("x=") && {
                    let re = regex_x_plus_w(l);
                    re.map(|(x, ww)| x + ww > w + 1.0).unwrap_or(false)
                }
            })
            .collect();
        println!("越界节点数 = {}", over.len());
        for l in over.iter().take(15) {
            println!("  OVER {l}");
        }
    }

    /// 从 dump 行里解析出 x 与 w，用于判定越界。
    fn regex_x_plus_w(line: &str) -> Option<(f32, f32)> {
        let grab = |key: &str| -> Option<f32> {
            let at = line.find(key)? + key.len();
            let rest = line[at..].trim_start();
            let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
            rest[..end].parse().ok()
        };
        Some((grab("x=")?, grab("w=")?))
    }

    /// 诊断用（默认不跑）：打印四个页签在指定窗口下的布局树。
    /// 运行：`cargo test -- --ignored --nocapture dump_interfaces_layout`
    /// 尺寸可用 `WISHROUTE_DUMP_W` / `WISHROUTE_DUMP_H` 覆盖。
    #[test]
    #[ignore]
    fn dump_interfaces_layout() {
        let w = std::env::var("WISHROUTE_DUMP_W")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1080.0f32);
        let h = std::env::var("WISHROUTE_DUMP_H")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(720.0f32);
        for tab in [TabKey::Overview, TabKey::Interfaces, TabKey::Rules, TabKey::Settings] {
            let service = many_interfaces_service(24);
            let mut tree = teksilo::core::WidgetTree::new();
            let id = tree.add(AppWindow::new(service).with_initial_tab(tab));
            tree.layout(SizeProposal::exact(w, h));
            let mut out = Vec::new();
            dump_tree(&tree, id, 0, &mut out);
            println!("==== 窗口 {w}x{h} · 页签 {tab:?} · 24 块网卡 ====");
            for line in out.iter().take(160) {
                println!("{line}");
            }
        }
    }

    /// 四个页签在最窄的可用窗口里都不许把内容顶出窗口：
    /// `TabWidget` 的内容面板用 `Expand::respect_intrinsic()`（`shrink = 0`），
    /// 窗口压缩传不下去，只能靠页面自身的固有宽度兜住。
    #[test]
    fn every_tab_fits_the_smallest_window() {
        for (w, h) in [(1080.0f32, 720.0f32), (1000.0, 620.0)] {
            for tab in [TabKey::Overview, TabKey::Interfaces, TabKey::Rules, TabKey::Settings] {
                let service = many_interfaces_service(24);
                let mut tree = teksilo::core::WidgetTree::new();
                let id = tree.add(AppWindow::new(service).with_initial_tab(tab));
                tree.layout(SizeProposal::exact(w, h));
                let mut nodes = Vec::new();
                collect(&tree, id, &mut nodes);
                let over: Vec<String> = nodes
                    .iter()
                    .filter(|(_, b, _)| b.width > 0.0)
                    // 选项卡指示条是装饰层，故意画在条外 4px，不参与“内容溢出”判定。
                    .filter(|(_, _, name)| !name.contains("Painter"))
                    .filter(|(_, b, _)| b.x + b.width > w + 1.0 || b.x < -1.0)
                    .map(|(_, b, name)| {
                        let short = name.rsplit("::").next().unwrap_or(name);
                        format!("{short}@x={:.0},w={:.0}", b.x, b.width)
                    })
                    .collect();
                assert!(
                    over.is_empty(),
                    "[{w}x{h}] {tab:?} 有内容超出窗口宽度：{}",
                    over.join(", ")
                );
            }
        }
    }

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

    /// 语言选择器的数据源来自语言目录：内置主要语言都在，且标签带有语言本地名。
    #[test]
    fn locale_options_cover_builtin_languages() {
        let options = locale_options();
        for tag in [
            "zh-CN", "zh-TW", "en-US", "ja-JP", "ko-KR", "de-DE", "fr-FR", "es-ES",
            "pt-BR", "ru-RU", "it-IT", "ar-SA",
        ] {
            let option = options
                .iter()
                .find(|option| option.tag == tag)
                .unwrap_or_else(|| panic!("missing locale option {tag}"));
            assert!(!option.label.is_empty(), "{tag}: empty label");
            assert!(option.label.contains(tag), "{tag}: label lacks tag: {}", option.label);
        }
        assert_eq!(options.first().map(|o| o.tag.as_str()), Some("zh-CN"));
    }

    /// 虚拟适配器在 Windows 上仍上报为 Ethernet，界面展示时必须标成“虚拟网卡”
    /// 而不是“有线”，同时不能把真实物理网卡误判进去。
    #[test]
    fn virtual_adapters_are_labelled_virtual_not_wired() {
        let mk = |name: &str, desc: Option<&str>, kind: &str| InterfaceInfo {
            id: InterfaceId::new(name),
            name: name.into(),
            kind: kind.into(),
            addresses: Vec::new(),
            is_default: false,
            is_up: true,
            is_dormant: false,
            network_name: None,
            description: desc.map(str::to_string),
            link_speed_mbps: None,
            index: 1,
            gateway: None,
        };
        for info in [
            mk("vEthernet (Default Switch)", Some("Hyper-V Virtual Ethernet Adapter"), "ethernet"),
            mk("vSwitch (Default Switch)", Some("Hyper-V Virtual Switch Extension Adapter"), "ethernet"),
            mk("VirtualBox Host-Only Network", Some("VirtualBox Host-Only Ethernet Adapter"), "ethernet"),
            mk("本地连接* 10", Some("WAN Miniport (Network Monitor)"), "ethernet"),
            mk("tap0", Some("TAP-Windows Adapter V9"), "ethernet"),
        ] {
            assert!(
                views::iface_is_virtual(&info),
                "{} should be shown as virtual",
                info.name
            );
        }
        assert!(!views::iface_is_virtual(&mk(
            "以太网",
            Some("Realtek PCIe GbE Family Controller"),
            "ethernet"
        )));
        assert!(!views::iface_is_virtual(&mk(
            "WLAN",
            Some("Intel(R) Wi-Fi 6 AX200 160MHz"),
            "wifi"
        )));
    }

    /// Teksilo 的 I18nManager 用同一份语言目录构建后，可以切换到每一种内置语言并解析出文本。
    #[test]
    fn teksilo_i18n_config_loads_all_catalog_locales() {
        let catalog = crate::i18n::catalog();
        let compile: Vec<(&'static str, &'static [&'static str])> = catalog
            .entries()
            .iter()
            .map(|entry| (entry.tag, entry.resources))
            .collect();
        let cfg = I18nConfig::new()
            .framework_locales(teksilo::widgets::framework_locales())
            .compile_in(&compile)
            .supported_locales(catalog.entries().iter().filter_map(|e| e.tag.parse().ok()));
        let manager = teksilo::i18n::I18nManager::from_config(&cfg);
        for entry in catalog.entries() {
            manager
                .set_locale(entry.tag.parse().expect("valid locale tag"));
            let title = manager.resolve_app("gui-app-title", &[]);
            assert_ne!(
                title, "gui-app-title",
                "{}: GUI title did not resolve",
                entry.tag
            );
        }
    }
}
