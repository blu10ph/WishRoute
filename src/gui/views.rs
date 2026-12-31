//! 视图构建（UI 重设计 · 方案 A）：总览 / 网络接口 / 路由规则 / 设置。
//!
//! 每个视图是一个纯构建函数：从 [`SharedUi`] 取信号与模型，装配部件树。
//! 跨视图交互（如总览页“管理规则”跳转）通过 `selected_tab` 信号完成。

use std::rc::Rc;
use std::sync::Arc;

use teksilo::core::widget_builder::WidgetBuilder;
use teksilo::prelude::*;
use teksilo::widgets::{
    Badge, Button, ButtonVariant, Card, CellContext, Column, ColumnWidth, ComboBox, Dialog,
    DialogContent, Expand, GroupBox, HStack, IconLocation, IconWidget, MessageBox,
    MessageBoxButtons, MinSize, MaxSize, Padding, Repeater, ScrollArea, Shrinkable, Spacer,
    StandardButton, StatusBar, TabId, TabInfo, TabWidget, TableView, TextWidget, TextInput, Toggle,
    VStack,
};

use super::{error_text, locale_options, report_text, HistoryEntry, LocaleOption, RuleRowData};
use crate::model::{InterfaceId, InterfaceInfo, MutationPlan, MutationStep, RuleId, Target};

/// 行内小图标（feather 风格线性图标，颜色由主题接管）。
const SVG_DASHBOARD: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><rect x='3' y='3' width='7' height='7'/><rect x='14' y='3' width='7' height='7'/><rect x='14' y='14' width='7' height='7'/><rect x='3' y='14' width='7' height='7'/></svg>";
const SVG_NETWORK: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><rect x='2' y='2' width='20' height='8' rx='2' ry='2'/><rect x='2' y='14' width='20' height='8' rx='2' ry='2'/><line x1='6' y1='6' x2='6.01' y2='6'/><line x1='6' y1='18' x2='6.01' y2='18'/></svg>";
const SVG_LIST: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><line x1='8' y1='6' x2='21' y2='6'/><line x1='8' y1='12' x2='21' y2='12'/><line x1='8' y1='18' x2='21' y2='18'/><line x1='3' y1='6' x2='3.01' y2='6'/><line x1='3' y1='12' x2='3.01' y2='12'/><line x1='3' y1='18' x2='3.01' y2='18'/></svg>";
const SVG_SETTINGS: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><line x1='4' y1='21' x2='4' y2='14'/><line x1='4' y1='10' x2='4' y2='3'/><line x1='12' y1='21' x2='12' y2='12'/><line x1='12' y1='8' x2='12' y2='3'/><line x1='20' y1='21' x2='20' y2='16'/><line x1='20' y1='12' x2='20' y2='3'/><line x1='1' y1='14' x2='7' y2='14'/><line x1='9' y1='8' x2='15' y2='8'/><line x1='17' y1='16' x2='23' y2='16'/></svg>";
const SVG_REFRESH: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><polyline points='23 4 23 10 17 10'/><path d='M20.49 15a9 9 0 1 1-2.12-9.36L23 10'/></svg>";
const SVG_PLUS: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><line x1='12' y1='5' x2='12' y2='19'/><line x1='5' y1='12' x2='19' y2='12'/></svg>";
const SVG_TRASH: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='#000' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><polyline points='3 6 5 6 21 6'/><path d='M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2'/></svg>";

/// 各视图共享的可克隆句柄：信号、列表模型与服务句柄。
pub(crate) struct SharedUi {
    pub(crate) service: Arc<crate::CoreService>,
    pub(crate) interfaces_model: teksilo::data::ListModel<InterfaceInfo>,
    pub(crate) rules_model: teksilo::data::ListModel<RuleRowData>,
    pub(crate) history_model: teksilo::data::ListModel<HistoryEntry>,
    pub(crate) default_name: Signal<String>,
    pub(crate) default_detail: Signal<String>,
    pub(crate) status: Signal<String>,
    pub(crate) status_role: Signal<TextRole>,
    pub(crate) interfaces_hint: Signal<String>,
    /// 最近一次读取失败的原因（空 = 数据是新的）。列表保留旧内容，但必须可见。
    pub(crate) refresh_error: Signal<String>,
    /// 设置页的自动刷新开关（缺省开启）。
    pub(crate) auto_refresh: Signal<bool>,
    pub(crate) rules_hint: Signal<String>,
    pub(crate) interfaces_count: Signal<String>,
    pub(crate) rules_big: Signal<String>,
    pub(crate) rules_detail: Signal<String>,
    /// 是否存在“已启用但系统路由表中缺失”的规则（决定重新下发按钮是否可点）。
    pub(crate) has_stale: Signal<bool>,
    /// 总览拓扑图的数据快照与交互状态。
    pub(crate) topology: Signal<super::topology::TopologyData>,
    pub(crate) topo_selected: Signal<Option<super::topology::TopoNode>>,
    pub(crate) topo_hovered: Signal<Option<super::topology::TopoNode>>,
    pub(crate) topo_unused_open: Signal<bool>,
    pub(crate) target_input: Signal<String>,
    pub(crate) metric_input: Signal<String>,
    pub(crate) rule_iface: Signal<Option<InterfaceInfo>>,
    pub(crate) lang_selected: Signal<Option<LocaleOption>>,
    pub(crate) selected_tab: Signal<Option<TabId>>,
    pub(crate) tab_overview: TabId,
    pub(crate) tab_interfaces: TabId,
    pub(crate) tab_rules: TabId,
    pub(crate) tab_settings: TabId,
    pub(crate) refresh: Rc<dyn Fn()>,
}

impl Clone for SharedUi {
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            interfaces_model: self.interfaces_model.clone(),
            rules_model: self.rules_model.clone(),
            history_model: self.history_model.clone(),
            default_name: self.default_name.clone(),
            default_detail: self.default_detail.clone(),
            status: self.status.clone(),
            status_role: self.status_role.clone(),
            interfaces_hint: self.interfaces_hint.clone(),
            refresh_error: self.refresh_error.clone(),
            auto_refresh: self.auto_refresh.clone(),
            rules_hint: self.rules_hint.clone(),
            interfaces_count: self.interfaces_count.clone(),
            rules_big: self.rules_big.clone(),
            rules_detail: self.rules_detail.clone(),
            has_stale: self.has_stale.clone(),
            topology: self.topology.clone(),
            topo_selected: self.topo_selected.clone(),
            topo_hovered: self.topo_hovered.clone(),
            topo_unused_open: self.topo_unused_open.clone(),
            target_input: self.target_input.clone(),
            metric_input: self.metric_input.clone(),
            rule_iface: self.rule_iface.clone(),
            lang_selected: self.lang_selected.clone(),
            selected_tab: self.selected_tab.clone(),
            tab_overview: self.tab_overview,
            tab_interfaces: self.tab_interfaces,
            tab_rules: self.tab_rules,
            tab_settings: self.tab_settings,
            refresh: Rc::clone(&self.refresh),
        }
    }
}

impl SharedUi {
    /// 写状态栏并记入“最近操作”历史。
    pub(crate) fn set_status(&self, text: String, role: TextRole) {
        super::note_status(&self.history_model, &self.status, &self.status_role, text, role);
    }
}

/// 刷新并提示（读操作，无需提权）。
fn refresh_action(shared: &SharedUi) {
    (shared.refresh)();
    shared.set_status(tr!(gui_status_refreshed()).resolve_now(), TextRole::Secondary);
}

/// 页签内容允许被压缩到的最小宽度：再窄就横向滚动而不是压变形。
const PAGE_MIN_WIDTH: f32 = 420.0;

/// 接口名一列的最大宽度（超出显示省略号，窗口更窄时优先压缩这一列）。
const INTERFACE_NAME_WIDTH: f32 = 260.0;

/// 接口名单列最少保留的宽度（再窄就没法认出是哪块网卡了）。
const INTERFACE_NAME_MIN_WIDTH: f32 = 120.0;

/// 页签内容的可读宽度上限。
///
/// 它**不是**防裁切的手段：真实布局走的是有界提议（窗口宽度会传进来，内容能跟着
/// 窗口变宽变窄），`Expand` 只会吃到被提议的宽度，永远不会超过窗口。它只在两种情况
/// 起作用：超宽显示器上避免一行拉成近 1400px 没法读；以及万一宽度提议是开放的，
/// 给一个确定值而不是塌成 0（见 [`page_content`]）。
const PAGE_MAX_WIDTH: f32 = 1400.0;

/// 页签内容的宽度策略：**跟随窗口宽度铺满，外加一个可读性上限**。
///
/// - `Expand::horizontal()` 是关键的防裁切手段。`TabWidget` 的内容面板是
///   `Expand::new().respect_intrinsic()`（`tab_widget.rs:1519`，上报 `shrink = 0`），
///   只要页面固有宽度大于面板能给的宽度，压缩就传不进来，多出的部分被窗口右边缘
///   裁掉——这就是当初“看不到设为默认按钮”的成因（无头实测：内容固有宽 1322，
///   面板 132 起排到 1454，而窗口只有 1080）。把固有宽度按 0 报并声明 `flex = 1`，
///   父层就永远只有富余没有缺口：面板拿到全部剩余宽度并把它提议回页面，
///   长文本按真实宽度折行，卡片随窗口变宽变窄。
/// - 外面再套一层 `MaxSize`：`Expand` 在宽度提议为开放（`width: None`）时会报 0 宽，
///   实测 `TabPane/Card` 整个塌成 0；`MaxSize` 会把开放提议变成 `Some(上限)`，
///   那种情况下也有确定宽度，不会塌掉。
/// - 最外层 `Shrinkable(min_width)` 兜住窗口极窄时的压缩下限。
fn page_content(widget: Box<dyn Widget>) -> Box<dyn Widget> {
    Box::new(
        Shrinkable::new().shrink(1.0).min_width(PAGE_MIN_WIDTH).child(
            // 顺序不能反：`Expand` 在外吃满面板提议的宽度，`MaxSize` 在内做可读性上限。
            // 反过来（`MaxSize` 在外）时，面板被开放宽度测量会先被 `MaxSize` 变成
            // `Some(1400)` 交给 `Expand`，于是 `TabPane w=1400` 直接顶出窗口——
            // 这条由 `interfaces_list_fills_panel_and_fits_window` 的越界断言兜住。
            Expand::horizontal()
                .child(MaxSize::width(PAGE_MAX_WIDTH).child(widget)),
        ),
    )
}

/// 窗口根部：左侧导航（四个视图）+ 底部全局状态栏。
pub(crate) fn build_root(shared: &SharedUi) -> Box<dyn Widget> {
    let tabs = TabWidget::new(shared.selected_tab.clone())
        .vertical()
        .static_tab_factory_with_id(
            shared.tab_overview,
            TabInfo::new()
                .title(tr!(gui_nav_overview()))
                .icon(|| IconWidget::from_svg(SVG_DASHBOARD).icon_size(16.0)),
            {
                let shared = shared.clone();
                move |_| page_content(view_overview(&shared))
            },
        )
        .static_tab_factory_with_id(
            shared.tab_interfaces,
            TabInfo::new()
                .title(tr!(gui_nav_interfaces()))
                .icon(|| IconWidget::from_svg(SVG_NETWORK).icon_size(16.0)),
            {
                let shared = shared.clone();
                move |_| page_content(view_interfaces(&shared))
            },
        )
        .static_tab_factory_with_id(
            shared.tab_rules,
            TabInfo::new()
                .title(tr!(gui_nav_rules()))
                .icon(|| IconWidget::from_svg(SVG_LIST).icon_size(16.0)),
            {
                let shared = shared.clone();
                move |_| page_content(view_rules(&shared))
            },
        )
        .static_tab_factory_with_id(
            shared.tab_settings,
            TabInfo::new()
                .title(tr!(gui_nav_settings()))
                .icon(|| IconWidget::from_svg(SVG_SETTINGS).icon_size(16.0)),
            {
                let shared = shared.clone();
                move |_| page_content(view_settings(&shared))
            },
        );

    let status_bar = StatusBar::new().child(
        TextWidget::new(lit!(""))
            .style(TextStyleRole::Small)
            .color(shared.status_role.clone())
            .text(shared.status.clone()),
    );

    Box::new(
        VStack::new()
            .spacing(0.0)
            .child(Expand::vertical().child(tabs))
            .child(status_bar),
    )
}

// ---- 总览 ----

fn view_overview(shared: &SharedUi) -> Box<dyn Widget> {
    let refresh_btn = {
        let shared = shared.clone();
        Button::new(tr!(gui_overview_refresh_all()))
            .icon(
                IconWidget::from_svg(SVG_REFRESH).icon_size(14.0),
                IconLocation::Leading,
            )
            .on_activate_fn(move |_ctx| refresh_action(&shared))
    };
    let manage_rules = {
        let shared = shared.clone();
        Button::new(tr!(gui_overview_manage_rules())).on_activate_fn(move |_ctx| {
            shared.selected_tab.set(Some(shared.tab_rules));
        })
    };
    // 顶栏右侧摘要：当前默认出口 + 规则计数（绑定两个信号，刷新后自动更新）。
    let egress_label = tr!(gui_overview_card_default()).resolve_now();
    let egress_summary = shared
        .default_name
        .zip(&shared.rules_detail)
        .map(move |(name, rules)| format!("{egress_label}: {name} · {rules}"));
    // 三列连线拓扑图（自绘部件）：左=应用来源，中=规则与默认路由，右=出口接口与默认出口。
    let topology = super::topology::topology_widget(
        shared.topology.clone(),
        shared.topo_selected.clone(),
        shared.topo_hovered.clone(),
        shared.topo_unused_open.clone(),
    );

    Box::new(Padding::uniform(20.0).child(
        VStack::new()
            .spacing(12.0)
            .child(
                TextWidget::new(tr!(gui_nav_overview())).style(TextStyleRole::BodyBold),
            )
            .child(
                TextWidget::new(tr!(gui_overview_sub()))
                    .style(TextStyleRole::Small)
                    .color(TextRole::Secondary),
            )
            .child(
                HStack::new()
                    .spacing(10.0)
                    .child(refresh_btn)
                    .child(manage_rules)
                    .child(Spacer::new())
                    // 摘要文本要能压缩：接口名很长时以省略号收尾，不能把按钮或窗口撑破。
                    .child(
                        Shrinkable::new().shrink(1.0).min_width(0.0).child(
                            TextWidget::new(lit!(""))
                                .style(TextStyleRole::Small)
                                .color(TextRole::Secondary)
                                .single_line()
                                .text(egress_summary),
                        ),
                    ),
            )
            .child(Expand::vertical().child(ScrollArea::new().child(topology))),
    ))
}

// ---- 网络接口 ----

fn view_interfaces(shared: &SharedUi) -> Box<dyn Widget> {
    let refresh_btn = {
        let shared = shared.clone();
        Button::new(tr!(gui_refresh()))
            .variant(ButtonVariant::Tinted)
            .icon(
                IconWidget::from_svg(SVG_REFRESH).icon_size(14.0),
                IconLocation::Leading,
            )
            .on_activate_fn(move |_ctx| refresh_action(&shared))
    };
    Box::new(Padding::uniform(20.0).child(
        VStack::new()
            .spacing(12.0)
            .child(
                TextWidget::new(tr!(gui_interfaces())).style(TextStyleRole::BodyBold),
            )
            .child(
                TextWidget::new(tr!(gui_interfaces_sub()))
                    .style(TextStyleRole::Small)
                    .color(TextRole::Secondary),
            )
            .child(
                HStack::new()
                    .spacing(10.0)
                    .child(refresh_btn)
                    .child(Spacer::new())
                    .child(
                        TextWidget::new(lit!(""))
                            .style(TextStyleRole::Small)
                            .color(TextRole::Secondary)
                            .text(shared.interfaces_count.clone()),
                    ),
            )
            .child(
                Expand::vertical().child(Card::new().content(
                    // Card 内的容器也要显式声明“吃掉剩余高度”：ScrollArea 在
                    // 收到“高度未定”的提议时会退回固定的 200px 视口，
                    // 于是面板再高，列表也只有 200px。
                    Expand::vertical().child(ScrollArea::new().child(Repeater::new(
                        shared.interfaces_model.clone(),
                        {
                            let shared = shared.clone();
                            move |info: &InterfaceInfo| interface_row(&shared, info)
                        },
                    ))),
                )),
            )
            .child(
                TextWidget::new(lit!(""))
                    .style(TextStyleRole::Small)
                    .color(TextRole::Secondary)
                    .text(shared.interfaces_hint.clone()),
            )
            .child(
                // 读取失败时列表是旧数据，必须显眼地说出来，不能静默留着过期行。
                TextWidget::new(lit!(""))
                    .style(TextStyleRole::Small)
                    .color(TextRole::Error)
                    .text(shared.refresh_error.clone()),
            ),
    ))
}

/// 接口类型的本地化标签。
///
/// 核心层给的是稳定键（`wifi` / `ethernet` / ...），界面不能直接把它印出来：
/// 中文界面里出现裸的 “ethernet” 用户分不清有线还是无线。
pub(crate) fn kind_label(kind: &str) -> String {
    match kind {
        "wifi" => tr!(gui_iface_kind_wifi()).resolve_now(),
        "ethernet" => tr!(gui_iface_kind_ethernet()).resolve_now(),
        "loopback" => tr!(gui_iface_kind_loopback()).resolve_now(),
        "tunnel" => tr!(gui_iface_kind_tunnel()).resolve_now(),
        "virtual" => tr!(gui_iface_kind_virtual()).resolve_now(),
        "cellular" => tr!(gui_iface_kind_cellular()).resolve_now(),
        "dialup" => tr!(gui_iface_kind_dialup()).resolve_now(),
        "binding" => tr!(gui_iface_kind_binding()).resolve_now(),
        _ => tr!(gui_iface_kind_other()).resolve_now(),
    }
}

/// 判断是否为虚拟 / 系统内置网卡。
///
/// Windows 的 Hyper-V 虚拟交换机、VirtualBox Host-Only、WAN Miniport 等
/// 在 IP Helper 里仍上报为 Ethernet 类型，单看 `kind` 会显示成“有线”，
/// 让用户分不清物理网卡和虚拟设备。这里仅对 `ethernet` 用名称/描述中的
/// 明确厂商或驱动特征补充识别；不改变后端上报的类型，也不影响任何路由判定。
pub(crate) fn iface_is_virtual(info: &InterfaceInfo) -> bool {
    if info.kind == "virtual" {
        return true;
    }
    if info.kind != "ethernet" {
        return false;
    }
    let mut hay = info.name.to_ascii_lowercase();
    if let Some(desc) = &info.description {
        hay.push(' ');
        hay.push_str(&desc.to_ascii_lowercase());
    }
    const MARKERS: &[&str] = &[
        "virtualbox",
        "host-only",
        "hyper-v",
        "vethernet",
        "vswitch",
        "vmware",
        "wan miniport",
        "tap-windows",
        "wintun",
    ];
    MARKERS.iter().any(|marker| hay.contains(marker))
}

/// 界面展示用的接口类型标签：把虚拟网卡从“有线”里单独标出来。
pub(crate) fn iface_kind_label(info: &InterfaceInfo) -> String {
    if iface_is_virtual(info) {
        tr!(gui_iface_kind_virtual()).resolve_now()
    } else {
        kind_label(&info.kind)
    }
}

/// 不可设为默认的原因码 -> 本地化文案（原因码来自 `InterfaceInfo::default_block_reason`）。
fn block_reason_text(reason: &str) -> String {
    match reason {
        "down" => tr!(gui_iface_blocked_down()).resolve_now(),
        "no-gateway" => tr!(gui_iface_blocked_no_gateway()).resolve_now(),
        _ => tr!(gui_iface_blocked_other()).resolve_now(),
    }
}

/// IPv4 地址优先，方便一眼看出这块网卡走的网段。
fn ipv4_first(addresses: &[String]) -> String {
    let mut v4: Vec<&String> = addresses.iter().filter(|a| !a.contains(':')).collect();
    let mut v6: Vec<&String> = addresses.iter().filter(|a| a.contains(':')).collect();
    v4.append(&mut v6);
    v4.iter().take(3).map(|a| a.as_str()).collect::<Vec<_>>().join("  ")
}

/// 接口列表的一行：名称 + 类型 / 状态徽章 + 明细行 + 行尾“设为默认”。
fn interface_row(shared: &SharedUi, info: &InterfaceInfo) -> Box<dyn Widget> {
    let kind_badge = Badge::new(lit!(iface_kind_label(info)));
    let state_badge = if info.is_up {
        Badge::new(tr!(cmd_list_up()))
            .background(SurfaceRole::Sunken)
            .text_role(TextRole::Success)
    } else if info.is_dormant {
        // 链路正在就绪（关联 / DHCP 中）：不是断开，稍后就会可用。
        Badge::new(tr!(gui_iface_dormant()))
            .background(SurfaceRole::Sunken)
            .text_role(TextRole::Warning)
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

    // 可点性与后端写路径共用同一判定：链路就绪 + 有 IPv4 网关。
    let settable = info.can_host_default() && !info.is_default;
    let blocked_reason = if info.is_default {
        String::new()
    } else {
        info.default_block_reason()
            .map(block_reason_text)
            .unwrap_or_default()
    };

    // 明细行：不可点的原因 → 网络名（Wi‑Fi 的 SSID）→ 网关 → ifIndex → 速率
    // → 硬件描述 → 地址。宽度不够时整行自动换行，不再横向裁掉。
    let mut detail: Vec<String> = Vec::new();
    if !blocked_reason.is_empty() {
        detail.push(blocked_reason);
    }
    if let Some(network) = &info.network_name {
        detail.push(format!("{}: {network}", tr!(gui_iface_network()).resolve_now()));
    }
    if let Some(gw) = &info.gateway {
        detail.push(format!(
            "{} {gw}",
            tr!(gui_iface_gateway()).resolve_now()
        ));
    }
    // 关键连通信息（IPv4 优先）放在前面，硬件描述和 IPv6 留在后面；
    // 一长串信息折行时用户先看到的是地址和网关，而不是网卡型号。
    let addresses = ipv4_first(&info.addresses);
    if !addresses.is_empty() {
        detail.push(addresses);
    }
    detail.push(format!("ifIndex {}", info.index));
    if let Some(speed) = info.link_speed_mbps {
        detail.push(format!("{speed} Mbps"));
    }
    if let Some(desc) = &info.description {
        detail.push(desc.clone());
    }
    let detail_line = detail.join("   ·   ");

    let button_label = if info.is_default {
        tr!(gui_iface_current_default()).resolve_now()
    } else {
        tr!(gui_set_default()).resolve_now()
    };
    let set_default_btn = Button::new(lit!(button_label))
        .variant(ButtonVariant::Tinted)
        .enabled(Signal::new(settable))
        .on_activate_fn(set_default_handler(shared, info.name.clone()));

    Box::new(
        MinSize::new(0.0, 48.0).child(Padding::uniform(5.0).child(
            VStack::new()
                .spacing(3.0)
                .child(
                    HStack::new()
                        .spacing(8.0)
                        // 宽度不够时先压缩名称列（省略号），保住徽章和按钮。
                        .child(Shrinkable::new().shrink(1.0).min_width(INTERFACE_NAME_MIN_WIDTH).child(
                            MaxSize::width(INTERFACE_NAME_WIDTH).child(
                                TextWidget::new(lit!(info.name.clone()))
                                    .style(TextStyleRole::BodyBold)
                                    .single_line(),
                            ),
                        ))
                        .child(kind_badge)
                        .child(state_badge)
                        .child_opt(default_badge)
                        .child(Spacer::new())
                        .child(set_default_btn),
                )
                // 不用 single_line：默认是 Wrap，宽度不够就折行，信息不会被裁掉。
                .child(
                    TextWidget::new(lit!(detail_line))
                        .style(TextStyleRole::Small)
                        .color(TextRole::Secondary),
                ),
        )),
    )
}

/// “设为默认”按钮处理器：生成 `SetDefaultInterface` 计划并经提权 Broker 执行。
fn set_default_handler(shared: &SharedUi, name: String) -> impl Fn(&mut EventContext) + 'static {
    let shared = shared.clone();
    move |_ctx: &mut EventContext| {
        // 提权是同步等待 UAC 的过程，先把“在等什么”写进状态栏，
        // 否则界面短暂无响应会被理解成“按钮没生效”。
        shared.set_status(tr!(gui_status_waiting_uac()).resolve_now(), TextRole::Secondary);
        let plan = MutationPlan::single(MutationStep::SetDefaultInterface {
            interface: InterfaceId::new(name.clone()),
        });
        match crate::elevation::run_with_broker(&shared.service, &plan) {
            Ok(report) if report.is_success() => {
                shared.set_status(
                    tr!(gui_status_default_changed(interface = name.clone())).resolve_now(),
                    TextRole::Success,
                );
            }
            Ok(report) => {
                shared.set_status(report_text(&report), TextRole::Error);
                // 失败可能已经回滚或部分生效：立刻重读，别让用户看旧状态。
                (shared.refresh)();
                return;
            }
            Err(err) => {
                shared.set_status(error_text(&err), TextRole::Error);
                (shared.refresh)();
                return;
            }
        }
        (shared.refresh)();
    }
}

// ---- 路由规则 ----

fn view_rules(shared: &SharedUi) -> Box<dyn Widget> {
    let add_dialog = {
        let shared = shared.clone();
        Dialog::new(tr!(gui_add_rule()))
            .trigger(
                Button::new(tr!(gui_add_rule()))
                    .variant(ButtonVariant::Filled)
                    .icon(
                        IconWidget::from_svg(SVG_PLUS).icon_size(14.0),
                        IconLocation::Leading,
                    ),
            )
            .content(move || add_rule_content(&shared))
    };
    let refresh_btn = {
        let shared = shared.clone();
        Button::new(tr!(gui_refresh()))
            .variant(ButtonVariant::Tinted)
            .icon(
                IconWidget::from_svg(SVG_REFRESH).icon_size(14.0),
                IconLocation::Leading,
            )
            .on_activate_fn(move |_ctx| refresh_action(&shared))
    };
    // 路由条目只存在于活动路由表：Wi‑Fi 重连 / 重启后会被系统清掉，
    // 而配置里的规则还在。给一个显式的“重新下发”入口，而不是让规则长期失效。
    let reapply_btn = {
        let shared = shared.clone();
        Button::new(tr!(gui_rules_reapply()))
            .variant(ButtonVariant::Tinted)
            .enabled(shared.has_stale.clone())
            .on_activate_fn(move |_ctx| reapply_stale_rules(&shared))
    };

    Box::new(Padding::uniform(20.0).child(
        VStack::new()
            .spacing(12.0)
            // 页内标题与左侧导航保持一致（导航叫“路由规则”，页内不再叫“目标规则”）。
            .child(TextWidget::new(tr!(gui_nav_rules())).style(TextStyleRole::BodyBold))
            .child(
                TextWidget::new(tr!(gui_rules_sub()))
                    .style(TextStyleRole::Small)
                    .color(TextRole::Secondary),
            )
            .child(
                HStack::new()
                    .spacing(10.0)
                    .child(add_dialog)
                    .child(refresh_btn)
                    .child(reapply_btn)
                    .child(Spacer::new())
                    .child(
                        TextWidget::new(lit!(""))
                            .style(TextStyleRole::Small)
                            .color(TextRole::Secondary)
                            .text(shared.rules_detail.clone()),
                    ),
            )
            .child(
                TextWidget::new(lit!(""))
                    .style(TextStyleRole::Small)
                    .color(TextRole::Secondary)
                    .text(shared.rules_hint.clone()),
            )
            .child(
                Expand::vertical().child(
                    Card::new()
                        .content(ScrollArea::new().child(rule_table(shared))),
                ),
            ),
    ))
}

/// 规则表：目标 / 出口接口 / Metric / 启用开关 / 系统状态 / 操作。
fn rule_table(shared: &SharedUi) -> TableView<RuleRowData> {
    let columns = vec![
        Column::new(
            "target",
            tr!(gui_rule_target()),
            move |row: &RuleRowData, _cell: &CellContext| {
                Box::new(
                    TextWidget::new(lit!(row.target.clone()))
                        .style(TextStyleRole::BodyBold)
                        .single_line(),
                ) as Box<dyn Widget>
            },
        )
        .width(ColumnWidth::Flex(2.2)),
        Column::new(
            "interface",
            tr!(gui_rule_interface()),
            |row: &RuleRowData, _cell: &CellContext| {
                Box::new(TextWidget::new(lit!(row.interface.clone())).single_line())
                    as Box<dyn Widget>
            },
        )
        .width(ColumnWidth::Flex(1.4)),
        Column::new(
            "metric",
            tr!(gui_rule_metric()),
            |row: &RuleRowData, _cell: &CellContext| {
                let text = row
                    .metric
                    .map(|m| format!("metric {m}"))
                    .unwrap_or_else(|| tr!(gui_metric_none()).resolve_now());
                Box::new(
                    TextWidget::new(lit!(text))
                        .style(TextStyleRole::Small)
                        .color(TextRole::Secondary),
                ) as Box<dyn Widget>
            },
        )
        .width(ColumnWidth::Fixed(90.0)),
        Column::new(
            "enabled",
            tr!(gui_rules_col_enabled()),
            {
                let shared = shared.clone();
                move |row: &RuleRowData, _cell: &CellContext| {
                    let state = Signal::new(row.enabled);
                    let label = format!(
                        "{}: {}",
                        tr!(gui_rules_col_enabled()).resolve_now(),
                        row.target
                    );
                    let handler = toggle_rule_handler(&shared, row.clone(), state.clone());
                    // 表格列头只提供视觉上下文；无障碍节点必须自带名字。
                    // `.label()` 会把文字画在开关旁边撑爆固定列宽，所以用
                    // `labelled_externally()` + `access_label()` 只设置名称。
                    Box::new(
                        Toggle::new(state)
                            .on_change(handler)
                            .labelled_externally()
                            .access_label(lit!(label)),
                    ) as Box<dyn Widget>
                }
            },
        )
        .width(ColumnWidth::Fixed(80.0)),
        Column::new(
            "system",
            tr!(gui_rules_col_system()),
            |row: &RuleRowData, _cell: &CellContext| {
                let badge = if !row.enabled {
                    Badge::new(tr!(cmd_rule_state_disabled()))
                        .background(SurfaceRole::Sunken)
                        .text_role(TextRole::Secondary)
                } else if !row.in_system {
                    Badge::new(tr!(cmd_rule_state_stale()))
                        .background(SurfaceRole::Sunken)
                        .text_role(TextRole::Error)
                } else if !row.shadowed.is_empty() {
                    Badge::new(tr!(gui_topo_badge_shadowed()))
                        .background(SurfaceRole::Sunken)
                        .text_role(TextRole::Warning)
                } else {
                    Badge::new(tr!(cmd_rule_state_active()))
                        .background(SurfaceRole::Sunken)
                        .text_role(TextRole::Success)
                };
                Box::new(badge) as Box<dyn Widget>
            },
        )
        .width(ColumnWidth::Fixed(190.0)),
        Column::new(
            "action",
            tr!(gui_rules_col_action()),
            {
                let shared = shared.clone();
                move |row: &RuleRowData, _cell: &CellContext| {
                    let shared = shared.clone();
                    let row = row.clone();
                    Box::new(
                        Button::new(tr!(gui_remove_rule()))
                            .variant(ButtonVariant::Destructive)
                            .icon(
                                IconWidget::from_svg(SVG_TRASH).icon_size(13.0),
                                IconLocation::Leading,
                            )
                            .on_activate_fn(move |ctx| {
                                confirm_remove(&shared, row.clone(), ctx)
                            }),
                    ) as Box<dyn Widget>
                }
            },
        )
        .width(ColumnWidth::Fixed(130.0)),
    ];
    TableView::new(shared.rules_model.clone()).columns(columns)
}

/// 删除前的确认框：删除是提权写操作，避免误删。
fn confirm_remove(shared: &SharedUi, row: RuleRowData, ctx: &mut EventContext) {
    let shared_for_result = shared.clone();
    let row_for_result = row.clone();
    MessageBox::question(tr!(gui_delete_rule_title()))
        .text(tr!(gui_delete_rule_text(
            target = row.target.clone(),
            interface = row.interface.clone()
        )))
        .buttons(MessageBoxButtons::OkCancel)
        .on_result(move |result, _ctx| {
            if matches!(result.button, StandardButton::Ok) {
                remove_rule(&shared_for_result, &row_for_result);
            }
        })
        .present(ctx);
}

/// 删除规则：从系统移除（若在），并清掉持久化定义。
fn remove_rule(shared: &SharedUi, row: &RuleRowData) {
    if row.in_system {
        let plan = MutationPlan::single(MutationStep::RemoveTargetRoute {
            rule_id: RuleId::new(row.rule_id.clone()),
        });
        match crate::elevation::run_with_broker(&shared.service, &plan) {
            Ok(report) if report.is_success() => {}
            Ok(report) => {
                shared.set_status(report_text(&report), TextRole::Error);
                return;
            }
            Err(err) => {
                shared.set_status(error_text(&err), TextRole::Error);
                return;
            }
        }
    }
    let mut config = crate::config::load_config().unwrap_or_default();
    config.remove_rule(&row.target);
    let _ = crate::config::save_config(&config);
    shared.set_status(
        tr!(gui_status_rule_removed(rule = row.rule_id.clone())).resolve_now(),
        TextRole::Success,
    );
    (shared.refresh)();
}

/// 启停开关：切换即经 Broker 落到系统路由，并同步配置意图。
fn toggle_rule_handler(
    shared: &SharedUi,
    row: RuleRowData,
    state: Signal<bool>,
) -> impl Fn(bool, &mut EventContext) + 'static {
    let shared = shared.clone();
    move |new_enabled: bool, _ctx: &mut EventContext| {
        let parsed = match Target::parse(&row.target) {
            Ok(target) => target,
            Err(err) => {
                shared.set_status(
                    tr!(error_invalid_target(detail =
                        format!("{}: {err}", row.target.clone())))
                    .resolve_now(),
                    TextRole::Error,
                );
                state.set(!new_enabled);
                return;
            }
        };
        let step = if new_enabled {
            MutationStep::AddTargetRoute {
                target: parsed,
                interface: InterfaceId::new(row.interface.clone()),
                metric: row.metric,
            }
        } else {
            MutationStep::RemoveTargetRoute {
                rule_id: RuleId::new(row.rule_id.clone()),
            }
        };
        let plan = MutationPlan::single(step);
        match crate::elevation::run_with_broker(&shared.service, &plan) {
            Ok(report) if report.is_success() => {
                // 同步持久化意图；系统态与配置态保持一致。
                let mut config = crate::config::load_config().unwrap_or_default();
                if new_enabled {
                    config.upsert_rule(crate::config::PersistedRule {
                        target: row.target.clone(),
                        interface: row.interface.clone(),
                        metric: row.metric,
                        enabled: true,
                    });
                }
                config.set_rule_enabled(&row.target, new_enabled);
                let _ = crate::config::save_config(&config);
                let text = if new_enabled {
                    tr!(cmd_rule_enable_applied(target = row.target.clone())).resolve_now()
                } else {
                    tr!(cmd_rule_disable_applied(target = row.target.clone())).resolve_now()
                };
                shared.set_status(text, TextRole::Success);
                (shared.refresh)();
            }
            Ok(report) => {
                state.set(!new_enabled);
                shared.set_status(report_text(&report), TextRole::Error);
            }
            Err(err) => {
                state.set(!new_enabled);
                shared.set_status(error_text(&err), TextRole::Error);
            }
        }
    }
}

/// 重新下发“配置里已启用、系统里已消失”的规则。
///
/// Windows 的活动路由表在接口断开 / 重连、系统重启后会丢掉这些条目，
/// 而持久化配置仍记录着用户意图。这里按同一确定性 rule_id 对齐，
/// 只补缺失的，不重复写已生效的。
fn reapply_stale_rules(shared: &SharedUi) {
    let config = crate::config::load_config().unwrap_or_default();
    let snapshot = match shared.service.inspect() {
        Ok(snapshot) => snapshot,
        Err(err) => {
            shared.set_status(error_text(&err), TextRole::Error);
            return;
        }
    };
    let mut steps = Vec::new();
    for rule in config.rules.iter().filter(|r| r.enabled) {
        let Ok(target) = Target::parse(&rule.target) else {
            continue;
        };
        let id = target.rule_id().to_string();
        if snapshot.rules.iter().any(|s| s.rule_id.to_string() == id) {
            continue;
        }
        steps.push(MutationStep::AddTargetRoute {
            target,
            interface: InterfaceId::new(rule.interface.clone()),
            metric: rule.metric,
        });
    }
    if steps.is_empty() {
        shared.set_status(tr!(gui_rules_reapply_none()).resolve_now(), TextRole::Secondary);
        return;
    }
    let count = steps.len();
    shared.set_status(tr!(gui_status_waiting_uac()).resolve_now(), TextRole::Secondary);
    let plan = MutationPlan::new(steps);
    match crate::elevation::run_with_broker(&shared.service, &plan) {
        Ok(report) if report.is_success() => shared.set_status(
            tr!(gui_status_rules_reapplied(count = count.to_string())).resolve_now(),
            TextRole::Success,
        ),
        Ok(report) => shared.set_status(report_text(&report), TextRole::Error),
        Err(err) => shared.set_status(error_text(&err), TextRole::Error),
    }
    (shared.refresh)();
}

/// “添加规则”对话框内容：目标 / 出口接口（下拉）/ Metric（可选）。
fn add_rule_content(shared: &SharedUi) -> DialogContent {
    let shared_for_add = shared.clone();
    DialogContent::new()
        .title(tr!(gui_add_rule()))
        .supporting_text(tr!(gui_add_rule_hint()))
        .body(
            VStack::new()
                .spacing(10.0)
                .child(
                    VStack::new().spacing(4.0).child(
                        TextWidget::new(tr!(gui_rule_target()))
                            .style(TextStyleRole::Small)
                            .color(TextRole::Secondary),
                    ).child(
                        TextInput::new(shared.target_input.clone())
                            .placeholder(tr!(gui_rule_target_placeholder())),
                    ),
                )
                .child(
                    VStack::new().spacing(4.0)
                        .child(
                            TextWidget::new(tr!(gui_rule_interface()))
                                .style(TextStyleRole::Small)
                                .color(TextRole::Secondary),
                        )
                        .child(
                            ComboBox::from_model(
                                shared.interfaces_model.clone(),
                                shared.rule_iface.clone(),
                                |info: &InterfaceInfo| lit!(info.name.clone()),
                            )
                            .placeholder(tr!(gui_rule_interface())),
                        ),
                )
                .child(
                    VStack::new().spacing(4.0)
                        .child(
                            TextWidget::new(tr!(gui_rule_metric()))
                                .style(TextStyleRole::Small)
                                .color(TextRole::Secondary),
                        )
                        .child(
                            TextInput::new(shared.metric_input.clone())
                                .placeholder(tr!(gui_rule_metric_placeholder())),
                        ),
                ),
        )
        .footer(
            HStack::new()
                .spacing(10.0)
                .child(Spacer::new())
                .child(Button::new(tr!(gui_cancel())).on_activate_fn(|ctx| {
                    ctx.dismiss_modal();
                }))
                .child(
                    Button::new(tr!(gui_confirm_add()))
                        .variant(ButtonVariant::Filled)
                        .icon(
                            IconWidget::from_svg(SVG_PLUS).icon_size(14.0),
                            IconLocation::Leading,
                        )
                        .on_activate_fn(move |ctx| add_rule_apply(&shared_for_add, ctx)),
                ),
        )
}

/// 应用“添加规则”：校验输入 → 生成计划 → 经提权 Broker 执行 → 持久化。
fn add_rule_apply(shared: &SharedUi, ctx: &mut EventContext) {
    let target_text = shared.target_input.get();
    let Some(info) = shared.rule_iface.get() else {
        shared.set_status(tr!(gui_error_no_interface()).resolve_now(), TextRole::Error);
        return;
    };
    let target = match Target::parse(&target_text) {
        Ok(target) => target,
        Err(err) => {
            shared.set_status(
                tr!(error_invalid_target(detail = format!("{target_text}: {err}"))).resolve_now(),
                TextRole::Error,
            );
            return;
        }
    };
    let metric_value = shared.metric_input.get().trim().parse::<u32>().ok();
    let plan = MutationPlan::single(MutationStep::AddTargetRoute {
        target: target.clone(),
        interface: InterfaceId::new(info.name.clone()),
        metric: metric_value,
    });
    match crate::elevation::run_with_broker(&shared.service, &plan) {
        Ok(report) if report.is_success() => {
            // GUI 添加的规则同时持久化（设计文档 §5.3 常用规则）。
            let canonical = target.to_canonical_string();
            let shadowed = shared
                .service
                .inspect()
                .ok()
                .map(|snap| {
                    let subnets = crate::backend::observe::connected_subnets(&snap.interfaces);
                    crate::backend::observe::shadowing_directs(
                        &canonical,
                        &info.name,
                        &subnets,
                    )
                })
                .unwrap_or_default();
            let subnets_text = crate::backend::observe::format_directs(&shadowed);
            let mut config = crate::config::load_config().unwrap_or_default();
            config.upsert_rule(crate::config::PersistedRule {
                target: canonical,
                interface: info.name.clone(),
                metric: metric_value,
                enabled: true,
            });
            let _ = crate::config::save_config(&config);
            if shadowed.is_empty() {
                shared.set_status(
                    tr!(gui_status_rule_added(
                        target = target_text.clone(),
                        interface = info.name.clone(),
                    ))
                    .resolve_now(),
                    TextRole::Success,
                );
            } else {
                shared.set_status(
                    tr!(gui_status_rule_added_shadow(
                        target = target_text.clone(),
                        interface = info.name.clone(),
                        subnets = subnets_text,
                    ))
                    .resolve_now(),
                    TextRole::Warning,
                );
            }
            shared.target_input.set(String::new());
            shared.metric_input.set(String::new());
            (shared.refresh)();
            ctx.dismiss_modal();
        }
        Ok(report) => shared.set_status(report_text(&report), TextRole::Error),
        Err(err) => shared.set_status(error_text(&err), TextRole::Error),
    }
}

// ---- 设置 ----

/// 设置项右侧的说明文字。
///
/// 必须限宽：`GroupBox` 会把子节点的固有宽度当作自己的下限，长说明（700px 以上）
/// 会把整页顶到窗口外；限宽后文字自己折行。
fn secondary_desc(text: impl Into<LocalizedString>) -> Box<dyn Widget> {
    Box::new(MaxSize::width(SETTING_DESC_WIDTH).child(
        TextWidget::new(text)
            .style(TextStyleRole::Small)
            .color(TextRole::Secondary),
    ))
}

/// 设置项说明文字的列宽。
const SETTING_DESC_WIDTH: f32 = 300.0;

fn view_settings(shared: &SharedUi) -> Box<dyn Widget> {
    let platform = shared.service.capabilities().platform.clone();
    let language_box = ComboBox::from_items(
        locale_options(),
        shared.lang_selected.clone(),
        |option: &LocaleOption| lit!(option.label.clone()),
    )
    .searchable(true)
    .on_select(on_language_handler(shared));

    Box::new(Padding::uniform(20.0).child(
        VStack::new()
            .spacing(12.0)
            .child(
                TextWidget::new(tr!(gui_nav_settings())).style(TextStyleRole::BodyBold),
            )
            .child(
                TextWidget::new(tr!(gui_settings_sub()))
                    .style(TextStyleRole::Small)
                    .color(TextRole::Secondary),
            )
            .child(
                GroupBox::new(tr!(gui_language())).child(
                    HStack::new()
                        .spacing(10.0)
                        .child(language_box)
                        .child(Spacer::new())
                        .child(secondary_desc(tr!(gui_settings_language_desc()))),
                ),
            )
            .child(
                GroupBox::new(tr!(gui_settings_refresh())).child(
                    HStack::new()
                        .spacing(10.0)
                        .child(
                            // 右侧已有可见的“自动刷新”文字，无障碍名称通过
                            // access_label 提供，避免 `.label()` 再画一份。
                            Toggle::new(shared.auto_refresh.clone())
                                .on_change(on_auto_refresh_handler(shared))
                                .labelled_externally()
                                .access_label(tr!(gui_settings_auto_refresh())),
                        )
                        .child(TextWidget::new(tr!(gui_settings_auto_refresh())))
                        .child(Spacer::new())
                        .child(secondary_desc(tr!(gui_settings_auto_refresh_desc()))),
                ),
            )
            .child(
                GroupBox::new(tr!(gui_settings_backend())).child(
                    VStack::new().spacing(6.0)
                        .child(
                            TextWidget::new(lit!(platform))
                                .style(TextStyleRole::Small)
                                .color(TextRole::Secondary),
                        )
                        .child(
                            TextWidget::new(tr!(gui_app_version(
                                version = env!("CARGO_PKG_VERSION").to_string()
                            )))
                            .style(TextStyleRole::Small)
                            .color(TextRole::Secondary),
                        ),
                ),
            ),
    ))
}

/// 自动刷新开关：即时生效并持久化（写失败要在状态栏说清楚）。
fn on_auto_refresh_handler(shared: &SharedUi) -> impl Fn(bool, &mut EventContext) + 'static {
    let shared = shared.clone();
    move |enabled: bool, _ctx: &mut EventContext| {
        let mut config = crate::config::load_config().unwrap_or_default();
        config.auto_refresh = Some(enabled);
        if let Err(err) = crate::config::save_config(&config) {
            shared.set_status(
                tr!(error_config_error(detail = err.to_string())).resolve_now(),
                TextRole::Error,
            );
            return;
        }
        shared.set_status(
            tr!(gui_status_auto_refresh(
                enabled = if enabled {
                    tr!(gui_auto_refresh_on()).resolve_now()
                } else {
                    tr!(gui_auto_refresh_off()).resolve_now()
                }
            ))
            .resolve_now(),
            TextRole::Secondary,
        );
    }
}

/// 语言切换：运行时切换并持久化（设计文档 §6.3）。
fn on_language_handler(shared: &SharedUi) -> impl Fn(&LocaleOption, &mut EventContext) + 'static {
    let shared = shared.clone();
    move |option: &LocaleOption, ctx: &mut EventContext| {
        let locale = option.tag.clone();
        ctx.set_locale(locale.clone());
        let mut config = crate::config::load_config().unwrap_or_default();
        config.lang = Some(locale);
        if let Err(err) = crate::config::save_config(&config) {
            shared.set_status(
                tr!(error_config_error(detail = err.to_string())).resolve_now(),
                TextRole::Error,
            );
        }
    }
}
