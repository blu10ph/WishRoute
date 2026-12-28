//! 总览页的路由拓扑视图：三列连线（应用来源 → 规则去向 → 出口接口）。
//!
//! 几何全部在纯函数 [`compute_layout`] 里算完（绝对坐标），`paint` 只负责按
//! 布局绘制，事件处理器用同一份布局做命中测试——三者不会各算各的。
//!
//! 列内语义（自上而下 = 优先级从高到低）：
//! - 左列：应用来源。首版不支持按应用分流，只画一个「所有应用」占位节点，
//!   虚线连向每条规则，不假装有按进程的数据。
//! - 中列：规则（持久化配置 ∪ 系统路由），最底部固定是系统默认路由 `0.0.0.0/0`。
//! - 右列：被规则引用的出口接口、最底部固定的默认出口（虚线连默认路由）、
//!   再往下是可折叠的「未使用的接口」。

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use teksilo::canvas::StrokeStyle;
use teksilo::core::binding::BindingLevel;
use teksilo::core::WidgetPlacement;
use teksilo::prelude::*;
use teksilo::tokens::{ColorTokens, TextStyle};

use super::views::kind_label;
use super::RuleRowData;
use crate::model::{InterfaceId, InterfaceInfo};

/// 出口接口的调色板（浅/深主题下都足够醒目的中间调）。
const PALETTE: [&str; 6] = [
    "#2F74E0", "#8B5CF6", "#E07A2F", "#0F9D84", "#C2418F", "#3A8FD9",
];
/// 默认出口 / 默认路由的中性色。
const NEUTRAL: &str = "#7A8699";

const HEADER_H: f32 = 24.0;
const PANEL_PAD: f32 = 8.0;
const CARD_GAP: f32 = 8.0;
const RULE_H: f32 = 52.0;
const IFACE_H: f32 = 58.0;
const APP_H: f32 = 58.0;
const SMALL_H: f32 = 48.0;
const TOP: f32 = 2.0;
const GAP_BEFORE_DEFAULT: f32 = 16.0;
const SEC_GAP: f32 = 12.0;
const UNUSED_HEAD_H: f32 = 24.0;
const DETAIL_GAP: f32 = 14.0;
const MIN_HEIGHT: f32 = 264.0;

// ---------------------------------------------------------------------------
// 数据与节点键
// ---------------------------------------------------------------------------

/// 拓扑视图的数据快照（由 `refresh_state` 在每次刷新时写入信号）。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TopologyData {
    pub(crate) rules: Vec<RuleRowData>,
    pub(crate) interfaces: Vec<InterfaceInfo>,
    pub(crate) default_interface: Option<InterfaceId>,
}

/// 拓扑里的可选中节点键。用稳定 ID 而不是下标：刷新后顺序变了也不会指错。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum TopoNode {
    /// 左列「所有应用」占位节点。
    Source,
    /// 规则节点，载荷为 `RuleRowData::rule_id`。
    Rule(String),
    /// 中列底部的系统默认路由。
    DefaultRoute,
    /// 出口接口节点，载荷为接口 ID。
    Iface(String),
    /// 右列底部的默认出口。
    DefaultEgress,
    /// 「未使用的接口」折叠头（单击展开 / 收起）。
    UnusedToggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EdgeTone {
    Muted,
    Error,
    Palette(usize),
}

#[derive(Debug, Clone)]
pub(crate) struct TopoEdge {
    pub(crate) from: TopoNode,
    pub(crate) to: Option<TopoNode>,
    /// `to == None`（规则指向已消失的接口）时的断头终点。
    pub(crate) end: Point,
    pub(crate) tone: EdgeTone,
    pub(crate) dashed: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct TopoLayout {
    pub(crate) height: f32,
    pub(crate) cols: [Rect; 3],
    pub(crate) detail: Option<Rect>,
    pub(crate) nodes: Vec<(TopoNode, Rect)>,
    pub(crate) edges: Vec<TopoEdge>,
    /// （接口下标 → 调色板下标），仅规则引用到的接口在表内。
    pub(crate) used: Vec<(usize, usize)>,
    pub(crate) unused: Vec<usize>,
    pub(crate) default_iface: Option<usize>,
    pub(crate) unused_open: bool,
}

impl TopoLayout {
    pub(crate) fn rect_of(&self, key: &TopoNode) -> Option<Rect> {
        self.nodes
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, r)| *r)
    }

    pub(crate) fn palette_of(&self, iface_idx: usize) -> Option<usize> {
        self.used
            .iter()
            .find(|(i, _)| *i == iface_idx)
            .map(|(_, p)| *p)
    }
}

fn pal_color(i: usize) -> Color {
    Color::from_hex(PALETTE[i % PALETTE.len()])
}

fn neutral() -> Color {
    Color::from_hex(NEUTRAL)
}

fn fade(col: Color, mul: f32) -> Color {
    if mul >= 0.999 {
        col
    } else {
        col.with_alpha(col.a() * mul)
    }
}

fn kind_abbr(kind: &str) -> &'static str {
    match kind {
        "wifi" => "Wi",
        "ethernet" => "Et",
        "tunnel" => "Tn",
        "virtual" => "Vt",
        "loopback" => "Lo",
        "cellular" => "Ce",
        "dialup" => "Di",
        _ => "Ot",
    }
}

// ---------------------------------------------------------------------------
// 纯布局
// ---------------------------------------------------------------------------

/// 按给定画布边界算出全部节点、列面板、连线与详情面板的位置。
///
/// `bounds.height` 不参与几何计算（高度由内容决定，返回值 `height` 才是总高）。
pub(crate) fn compute_layout(bounds: Rect, data: &TopologyData, unused_open: bool) -> TopoLayout {
    let w = bounds.width.max(1.0);
    let x0 = bounds.x;
    let y0 = bounds.y;

    // 详情面板在足够宽时出现；窄窗口让位给三列本体。
    let detail_w = if w >= 800.0 {
        (w * 0.23).clamp(200.0, 250.0)
    } else {
        0.0
    };
    let detail_gap = if detail_w > 0.0 { DETAIL_GAP } else { 0.0 };
    let usable = (w - detail_w - detail_gap).max(200.0);
    let gap1 = 38.0_f32;
    let gap2 = 44.0_f32;
    let inner = (usable - gap1 - gap2).max(200.0);
    let w1 = (inner * 0.20).clamp(128.0, 172.0);
    let mut w3 = (inner * 0.30).clamp(150.0, 260.0);
    if w1 + w3 + 120.0 > inner {
        w3 = (inner - w1 - 120.0).max(120.0);
    }
    let w2 = (inner - w1 - w3).max(120.0);
    let x1 = x0;
    let x2 = x1 + w1 + gap1;
    let x3 = x2 + w2 + gap2;
    let top = y0 + TOP;
    let content_top = top + PANEL_PAD + HEADER_H;

    // 接口分类：被规则引用的 → 规则出口；默认接口 → 默认出口节点；其余 → 未使用。
    let default_iface = data
        .default_interface
        .as_ref()
        .and_then(|id| data.interfaces.iter().position(|i| &i.id == id))
        .or_else(|| data.interfaces.iter().position(|i| i.is_default));
    let mut used: Vec<(usize, usize)> = Vec::new();
    let mut unused: Vec<usize> = Vec::new();
    for (i, iface) in data.interfaces.iter().enumerate() {
        if data.rules.iter().any(|r| r.interface == iface.name) {
            let pal = used.len();
            used.push((i, pal));
        } else if default_iface != Some(i) {
            unused.push(i);
        }
    }

    let mut nodes: Vec<(TopoNode, Rect)> = Vec::new();

    // ---- 左列：应用来源 ----
    let c1x = x1 + PANEL_PAD;
    let c1w = w1 - 2.0 * PANEL_PAD;
    let source = Rect::new(c1x, content_top, c1w, APP_H);
    nodes.push((TopoNode::Source, source));
    let col1_bottom = source.bottom() + 8.0 + 32.0;

    // ---- 中列：规则 + 默认路由 ----
    let c2x = x2 + PANEL_PAD;
    let c2w = w2 - 2.0 * PANEL_PAD;
    let mut y = content_top;
    let mut rule_rects: Vec<(usize, Rect)> = Vec::new();
    for (i, rule) in data.rules.iter().enumerate() {
        let r = Rect::new(c2x, y, c2w, RULE_H);
        nodes.push((TopoNode::Rule(rule.rule_id.clone()), r));
        rule_rects.push((i, r));
        y += RULE_H + CARD_GAP;
    }
    if !data.rules.is_empty() {
        y += GAP_BEFORE_DEFAULT - CARD_GAP;
    }
    let default_route = Rect::new(c2x, y, c2w, SMALL_H);
    nodes.push((TopoNode::DefaultRoute, default_route));
    let col2_bottom = default_route.bottom();

    // ---- 右列：规则出口 → 默认出口 → 未使用的接口 ----
    let c3x = x3 + PANEL_PAD;
    let c3w = w3 - 2.0 * PANEL_PAD;
    let mut y = content_top;
    let mut used_rects: Vec<(usize, Rect)> = Vec::new();
    for &(i, _) in &used {
        let r = Rect::new(c3x, y, c3w, IFACE_H);
        nodes.push((TopoNode::Iface(data.interfaces[i].id.to_string()), r));
        used_rects.push((i, r));
        y += IFACE_H + CARD_GAP;
    }
    if !used.is_empty() {
        y += GAP_BEFORE_DEFAULT - CARD_GAP;
    }
    let default_egress = Rect::new(c3x, y, c3w, SMALL_H);
    nodes.push((TopoNode::DefaultEgress, default_egress));
    y = default_egress.bottom();
    if !unused.is_empty() {
        y += SEC_GAP;
        let head = Rect::new(c3x, y, c3w, UNUSED_HEAD_H);
        nodes.push((TopoNode::UnusedToggle, head));
        y = head.bottom();
        if unused_open {
            y += 4.0;
            for &i in &unused {
                let r = Rect::new(c3x, y, c3w, IFACE_H);
                nodes.push((TopoNode::Iface(data.interfaces[i].id.to_string()), r));
                y += IFACE_H + CARD_GAP;
            }
            y -= CARD_GAP;
        }
    }
    let col3_bottom = y;

    let content_bottom = col1_bottom.max(col2_bottom).max(col3_bottom);
    let panel_h = content_bottom + PANEL_PAD - top;
    let height = (panel_h + TOP + 2.0).max(MIN_HEIGHT);

    let cols = [
        Rect::new(x1, top, w1, panel_h),
        Rect::new(x2, top, w2, panel_h),
        Rect::new(x3, top, w3, panel_h),
    ];
    let detail = (detail_w > 0.0).then(|| {
        Rect::new(
            x3 + w3 + detail_gap,
            top,
            detail_w,
            (height - TOP - 2.0).max(120.0),
        )
    });

    // ---- 连线 ----
    let mut edges: Vec<TopoEdge> = Vec::new();
    for (i, rule) in data.rules.iter().enumerate() {
        let rule_key = TopoNode::Rule(rule.rule_id.clone());
        edges.push(TopoEdge {
            from: TopoNode::Source,
            to: Some(rule_key.clone()),
            end: Point::new(0.0, 0.0),
            tone: EdgeTone::Muted,
            dashed: false,
        });
        let iface_pos = data.interfaces.iter().position(|x| x.name == rule.interface);
        match iface_pos.and_then(|p| layout_pal_of(&used, p).map(|pal| (p, pal))) {
            Some((p, pal)) => edges.push(TopoEdge {
                from: rule_key,
                to: Some(TopoNode::Iface(data.interfaces[p].id.to_string())),
                end: Point::new(0.0, 0.0),
                tone: EdgeTone::Palette(pal),
                dashed: !(rule.enabled && rule.in_system),
            }),
            None => {
                let (_, rr) = rule_rects[i];
                edges.push(TopoEdge {
                    from: rule_key,
                    to: None,
                    end: Point::new(x2 + w2 + gap2 * 0.6, rr.y + rr.height / 2.0),
                    tone: EdgeTone::Error,
                    dashed: true,
                });
            }
        }
    }
    // 所有应用 → 默认路由：未命中任何规则的流量从这里兜底。
    edges.push(TopoEdge {
        from: TopoNode::Source,
        to: Some(TopoNode::DefaultRoute),
        end: Point::new(0.0, 0.0),
        tone: EdgeTone::Muted,
        dashed: false,
    });
    edges.push(TopoEdge {
        from: TopoNode::DefaultRoute,
        to: Some(TopoNode::DefaultEgress),
        end: Point::new(0.0, 0.0),
        tone: EdgeTone::Muted,
        dashed: true,
    });

    TopoLayout {
        height,
        cols,
        detail,
        nodes,
        edges,
        used,
        unused,
        default_iface,
        unused_open,
    }
}

fn layout_pal_of(used: &[(usize, usize)], iface_idx: usize) -> Option<usize> {
    used.iter()
        .find(|(i, _)| *i == iface_idx)
        .map(|(_, p)| *p)
}

/// 命中测试：返回包含该点（画布绝对坐标）的最上层节点。
pub(crate) fn hit_test(layout: &TopoLayout, p: Point) -> Option<TopoNode> {
    layout
        .nodes
        .iter()
        .rev()
        .find(|(_, r)| p.x >= r.x && p.x <= r.right() && p.y >= r.y && p.y <= r.bottom())
        .map(|(k, _)| k.clone())
}

// ---------------------------------------------------------------------------
// 聚焦链路
// ---------------------------------------------------------------------------

struct Chain {
    nodes: HashSet<TopoNode>,
    edges: HashSet<usize>,
}

/// 从聚焦节点出发收集整条链路：沿连线方向向前（它能到达的）和向后（能到达它的）
/// 各做一次闭包，不做无向扩散——否则经过「所有应用」这个公共起点会把无关规则、
/// 无关接口一起点亮。
fn chain_for(focus: &TopoNode, layout: &TopoLayout) -> Chain {
    let mut nodes: HashSet<TopoNode> = HashSet::new();
    let mut edges: HashSet<usize> = HashSet::new();
    nodes.insert(focus.clone());

    // 向前：from 在已收集节点里 → 收下 to。
    loop {
        let mut changed = false;
        for (i, e) in layout.edges.iter().enumerate() {
            if edges.contains(&i) || !nodes.contains(&e.from) {
                continue;
            }
            edges.insert(i);
            if let Some(t) = &e.to {
                nodes.insert(t.clone());
            }
            changed = true;
        }
        if !changed {
            break;
        }
    }
    // 向后：to 在已收集节点里 → 收下 from（只沿反向边，不向兄弟分支扩散）。
    loop {
        let mut changed = false;
        for (i, e) in layout.edges.iter().enumerate() {
            if edges.contains(&i) {
                continue;
            }
            if e.to.as_ref().is_some_and(|t| nodes.contains(t)) {
                edges.insert(i);
                changed |= nodes.insert(e.from.clone());
            }
        }
        if !changed {
            break;
        }
    }
    Chain { nodes, edges }
}

// ---------------------------------------------------------------------------
// 部件
// ---------------------------------------------------------------------------

/// 自绘拓扑图部件。信号变化经 `bind_to` 触发重排 / 重绘。
#[derive(Clone)]
pub(crate) struct TopologyView {
    data: Signal<TopologyData>,
    selected: Signal<Option<TopoNode>>,
    hovered: Signal<Option<TopoNode>>,
    unused_open: Signal<bool>,
    /// 最近一次布局后的绝对边界，事件处理器据此把本地坐标换算成绝对坐标。
    bounds: Rc<Cell<Rect>>,
}

impl std::fmt::Debug for TopologyView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TopologyView").finish_non_exhaustive()
    }
}

/// 构造带悬停 / 单击交互的拓扑部件。
pub(crate) fn topology_widget(
    data: Signal<TopologyData>,
    selected: Signal<Option<TopoNode>>,
    hovered: Signal<Option<TopoNode>>,
    unused_open: Signal<bool>,
) -> Box<dyn Widget> {
    let bounds: Rc<Cell<Rect>> = Rc::new(Cell::new(Rect::default()));
    let view = TopologyView {
        data: data.clone(),
        selected: selected.clone(),
        hovered: hovered.clone(),
        unused_open: unused_open.clone(),
        bounds: bounds.clone(),
    };

    // 悬停：只在命中的节点变化时才写信号，避免每次指针移动都触发重绘。
    let last_hover: Rc<RefCell<Option<TopoNode>>> = Rc::new(RefCell::new(None));
    let moved = {
        let bounds = bounds.clone();
        let data = data.clone();
        let unused_open = unused_open.clone();
        let hovered = hovered.clone();
        let last_hover = last_hover.clone();
        move |ev: &WidgetEvent, _ctx: &mut EventContext| -> EventResponse {
            match ev {
                WidgetEvent::PointerMove { position, .. } => {
                    let hit = hit_at(&bounds, &data, &unused_open, *position);
                    if *last_hover.borrow() != hit {
                        *last_hover.borrow_mut() = hit.clone();
                        hovered.set(hit);
                    }
                }
                WidgetEvent::PointerLeave { .. } => {
                    if last_hover.borrow_mut().take().is_some() {
                        hovered.set(None);
                    }
                }
                _ => {}
            }
            EventResponse::Ignored
        }
    };

    // 单击：规则 / 接口 / 默认节点 = 锁定或取消锁定；折叠头 = 展开 / 收起未使用接口。
    let tapped = {
        let bounds = bounds.clone();
        let data = data.clone();
        let unused_open = unused_open.clone();
        let selected = selected.clone();
        move |ev: &TapEvent, _ctx: &mut EventContext| {
            match hit_at(&bounds, &data, &unused_open, ev.position) {
                Some(TopoNode::UnusedToggle) => unused_open.set(!unused_open.get()),
                Some(node) => {
                    if selected.get().as_ref() == Some(&node) {
                        selected.set(None);
                    } else {
                        selected.set(Some(node));
                    }
                }
                None => selected.set(None),
            }
        }
    };

    Box::new(
        view.on_pointer_event(moved)
            .on_tap(tapped)
            .cursor(CursorIcon::Pointer),
    )
}

fn hit_at(
    bounds: &Rc<Cell<Rect>>,
    data: &Signal<TopologyData>,
    unused_open: &Signal<bool>,
    local: Point,
) -> Option<TopoNode> {
    let b = bounds.get();
    if b.width <= 0.0 {
        return None;
    }
    let layout = compute_layout(b, &data.get(), unused_open.get());
    hit_test(&layout, Point::new(b.x + local.x, b.y + local.y))
}

impl Widget for TopologyView {
    fn build(&mut self, ctx: &mut BuildContext) -> Vec<WidgetId> {
        let id = ctx.self_id();
        let reg = ctx.binding_registry();
        self.data.bind_to(id, reg, BindingLevel::Relayout);
        self.unused_open.bind_to(id, reg, BindingLevel::Relayout);
        self.selected.bind_to(id, reg, BindingLevel::RepaintOnly);
        self.hovered.bind_to(id, reg, BindingLevel::RepaintOnly);
        Vec::new()
    }

    fn layout_response(&self, proposal: SizeProposal, _ctx: &LayoutContext) -> LayoutResponse {
        let w = proposal.width.unwrap_or(820.0).max(320.0);
        let data = self.data.get();
        let layout = compute_layout(Rect::new(0.0, 0.0, w, 0.0), &data, self.unused_open.get());
        Size::new(w, layout.height).into()
    }

    fn place_children(
        &self,
        bounds: Rect,
        _proposal: SizeProposal,
        _children: &mut [WidgetPlacement],
        _ctx: &LayoutContext,
    ) {
        self.bounds.set(bounds);
    }

    fn paint(&self, bounds: Rect, canvas: &mut Canvas, ctx: &PaintContext) {
        let data = self.data.get();
        let layout = compute_layout(bounds, &data, self.unused_open.get());
        let focus = self.hovered.get().or(self.selected.get());
        let chain = focus.as_ref().map(|f| chain_for(f, &layout));
        draw_all(canvas, ctx, &layout, &data, focus.as_ref(), chain.as_ref());
    }

    fn accessibility(&self, builder: &mut AccessNodeBuilder) {
        builder.set_role(teksilo::core::accesskit::Role::Group);
    }
}

// ---------------------------------------------------------------------------
// 绘制
// ---------------------------------------------------------------------------

struct Styles {
    col: TextStyle,
    bold: TextStyle,
    small: TextStyle,
    small_bold: TextStyle,
    tiny: TextStyle,
}

impl Styles {
    fn new(theme: &Theme) -> Self {
        let ty = &theme.typography;
        Self {
            col: TextStyleRole::SmallBold.resolve(ty),
            bold: TextStyleRole::BodyBold.resolve(ty),
            small: TextStyleRole::Small.resolve(ty),
            small_bold: TextStyleRole::SmallBold.resolve(ty),
            tiny: TextStyleRole::Tiny.resolve(ty),
        }
    }
}

struct Brush<'a> {
    c: &'a ColorTokens,
    st: &'a Styles,
}

fn measure(canvas: &Canvas, text: &str, style: &TextStyle, max_w: Option<f32>) -> f32 {
    match canvas.text_backend() {
        Some(b) => b
            .borrow_mut()
            .layout_single_line(text, style, max_w)
            .width,
        None => {
            let est = text.chars().count() as f32 * style.size * 0.62;
            max_w.map_or(est, |m| est.min(m))
        }
    }
}

fn put(canvas: &mut Canvas, text: &str, x: f32, y: f32, w: f32, h: f32, style: &TextStyle, color: Color) {
    if w <= 4.0 {
        return;
    }
    canvas.draw_text(text, Rect::new(x, y, w, h), style, color);
}

/// 右对齐画一行文字；返回其测量宽度（不超过 `max_w`）。
fn put_right(
    canvas: &mut Canvas,
    text: &str,
    right: f32,
    y: f32,
    max_w: f32,
    h: f32,
    style: &TextStyle,
    color: Color,
) -> f32 {
    if max_w <= 4.0 {
        return 0.0;
    }
    let w = measure(canvas, text, style, Some(max_w));
    put(canvas, text, right - w, y, w + 2.0, h, style, color);
    w
}

fn line_h(style: &TextStyle) -> f32 {
    (style.size * style.line_height).max(style.size)
}

/// 画一个胶囊徽标，右边缘对齐 `right`、垂直居中 `center_y`。
fn draw_pill(
    canvas: &mut Canvas,
    text: &str,
    right: f32,
    center_y: f32,
    style: &TextStyle,
    fg: Color,
    bg: Color,
    h: f32,
) {
    let tw = measure(canvas, text, style, None);
    let w = tw + 12.0;
    let rect = Rect::new(right - w, center_y - h / 2.0, w, h);
    canvas.fill_rounded_rect(rect, CornerRadius::uniform(h / 2.0), bg);
    let lh = line_h(style).max(h - 2.0);
    put(canvas, text, rect.x + 6.0, center_y - lh / 2.0, tw + 2.0, lh, style, fg);
}

/// 画圆角方形图标（底色块 + 居中缩写字母）。
fn draw_icon(canvas: &mut Canvas, rect: Rect, label: &str, bg: Color, fg: Color, st: &Styles) {
    canvas.fill_rounded_rect(rect, CornerRadius::uniform(5.0), bg);
    let tw = measure(canvas, label, &st.tiny, None);
    let lh = line_h(&st.tiny);
    put(
        canvas,
        label,
        rect.x + (rect.width - tw) / 2.0,
        rect.y + (rect.height - lh) / 2.0,
        tw + 2.0,
        lh,
        &st.tiny,
        fg,
    );
}

fn card(
    canvas: &mut Canvas,
    rect: Rect,
    bg: Color,
    border: Color,
    border_width: f32,
    dashed: bool,
) {
    canvas.fill_rounded_rect(rect, CornerRadius::uniform(9.0), bg);
    if dashed {
        canvas.stroke_rounded_rect(
            rect,
            CornerRadius::uniform(9.0),
            border,
            StrokeStyle::dashed(border_width, 4.0, 3.0),
        );
    } else {
        canvas.stroke_rounded_rect(rect, CornerRadius::uniform(9.0), border, border_width);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_all(
    canvas: &mut Canvas,
    ctx: &PaintContext,
    layout: &TopoLayout,
    data: &TopologyData,
    focus: Option<&TopoNode>,
    chain: Option<&Chain>,
) {
    let theme = &ctx.theme;
    let c = &theme.colors;
    let st = Styles::new(theme);
    let b = Brush { c, st: &st };
    let dimmed = focus.is_some();

    // 1) 三列面板
    for col in &layout.cols {
        canvas.fill_rounded_rect(*col, CornerRadius::uniform(12.0), c.surface_sunken);
        canvas.stroke_rounded_rect(*col, CornerRadius::uniform(12.0), c.border, 1.0);
    }
    draw_column_headers(canvas, &b, layout, data);

    // 2) 连线（在卡片之下）
    for (i, e) in layout.edges.iter().enumerate() {
        let Some(from) = layout.rect_of(&e.from) else {
            continue;
        };
        let p0 = Point::new(from.right(), from.y + from.height / 2.0);
        let (p1, curved) = match &e.to {
            Some(to) => match layout.rect_of(to) {
                Some(r) => (Point::new(r.x, r.y + r.height / 2.0), true),
                None => continue,
            },
            None => (e.end, false),
        };
        let mut path = Path::new();
        path.move_to(p0);
        if curved {
            let mx = (p0.x + p1.x) / 2.0;
            path.cubic_to(Point::new(mx, p0.y), Point::new(mx, p1.y), p1);
        } else {
            let mx = p0.x + (p1.x - p0.x) * 0.55;
            path.cubic_to(Point::new(mx, p0.y), Point::new(mx, p1.y), p1);
        }
        let tone = match e.tone {
            EdgeTone::Muted => c.border_strong,
            EdgeTone::Error => c.text_error,
            EdgeTone::Palette(p) => pal_color(p),
        };
        let in_chain = chain.is_some_and(|ch| ch.edges.contains(&i));
        let alpha = if !dimmed {
            if matches!(e.tone, EdgeTone::Palette(_)) { 0.8 } else { 0.62 }
        } else if in_chain {
            1.0
        } else {
            0.14
        };
        let width = if dimmed && in_chain { 2.4 } else { 1.6 };
        let style = if e.dashed {
            StrokeStyle::dashed(width, 5.0, 4.5)
        } else {
            StrokeStyle::solid(width)
        };
        canvas.stroke_path(&path, fade(tone, alpha), style);
        canvas.fill_circle(p1, if dimmed && in_chain { 3.6 } else { 3.0 }, fade(tone, alpha.min(1.0)));
    }

    // 中列没有规则时的空态提示：画在默认路由卡片下方（仍在列面板内）。
    if data.rules.is_empty()
        && let Some(dr) = layout.rect_of(&TopoNode::DefaultRoute)
    {
        let col = &layout.cols[1];
        let x = col.x + PANEL_PAD;
        let y = dr.bottom() + 10.0;
        let avail_h = col.bottom() - PANEL_PAD - y;
        if avail_h >= 18.0 {
            canvas.draw_paragraph(
                &tr!(gui_topo_none_rules()).resolve_now(),
                Rect::new(x, y, col.width - 2.0 * PANEL_PAD, avail_h),
                &st.tiny,
                c.text_secondary,
                Some(2),
            );
        }
    }

    // 3) 节点
    for (key, rect) in &layout.nodes {
        let mul = match chain {
            Some(ch) if !ch.nodes.contains(key) => 0.38,
            _ => 1.0,
        };
        let lit = chain.is_some_and(|ch| ch.nodes.contains(key));
        draw_node(canvas, &b, key, *rect, data, layout, mul, lit);
    }

    // 4) 详情面板
    if let Some(dr) = layout.detail {
        draw_detail(canvas, &b, dr, data, layout, focus);
    }
}

fn draw_column_headers(canvas: &mut Canvas, b: &Brush, layout: &TopoLayout, data: &TopologyData) {
    let c = b.c;
    let st = b.st;
    for (i, col) in layout.cols.iter().enumerate() {
        let title = match i {
            0 => tr!(gui_topo_col_source()).resolve_now(),
            1 => tr!(gui_topo_col_rules()).resolve_now(),
            _ => tr!(gui_topo_col_egress()).resolve_now(),
        };
        let x = col.x + PANEL_PAD;
        let y = col.y + PANEL_PAD;
        let w = col.width - 2.0 * PANEL_PAD;
        match i {
            0 => {
                put(canvas, &title, x, y + 2.0, w, HEADER_H, &st.col, c.text_primary);
            }
            1 => {
                let count = tr!(gui_topo_rule_count(count = data.rules.len().to_string())).resolve_now();
                let cw = measure(canvas, &count, &st.tiny, Some(w * 0.4));
                put_right(canvas, &count, x + w, y + 5.0, w * 0.4, HEADER_H, &st.tiny, c.text_secondary);
                put(canvas, &title, x, y + 2.0, w - cw - 8.0, HEADER_H, &st.col, c.text_primary);
            }
            _ => {
                let count = tr!(gui_topo_egress_inuse(count = layout.used.len().to_string())).resolve_now();
                let cw = measure(canvas, &count, &st.tiny, Some(w * 0.45));
                put_right(canvas, &count, x + w, y + 5.0, w * 0.45, HEADER_H, &st.tiny, c.text_secondary);
                put(canvas, &title, x, y + 2.0, w - cw - 8.0, HEADER_H, &st.col, c.text_primary);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_node(
    canvas: &mut Canvas,
    b: &Brush,
    key: &TopoNode,
    rect: Rect,
    data: &TopologyData,
    layout: &TopoLayout,
    mul: f32,
    lit: bool,
) {
    let c = b.c;
    match key {
        TopoNode::Source => draw_source(canvas, b, rect, mul, lit),
        TopoNode::Rule(id) => {
            if let Some(rule) = data.rules.iter().find(|r| &r.rule_id == id) {
                let iface_pos = data.interfaces.iter().position(|x| x.name == rule.interface);
                let pal = iface_pos.and_then(|p| layout.palette_of(p));
                let tone = pal.map(pal_color).unwrap_or(c.text_error);
                draw_rule(canvas, b, rect, rule, pal, tone, mul, lit);
            }
        }
        TopoNode::DefaultRoute => draw_default_route(canvas, b, rect, mul, lit),
        TopoNode::Iface(id) => {
            if let Some(iface) = data.interfaces.iter().find(|i| i.id.as_str() == id) {
                let idx = data.interfaces.iter().position(|i| i.id.as_str() == id).unwrap_or(0);
                let pal = layout.palette_of(idx);
                draw_iface(canvas, b, rect, iface, pal, mul, lit);
            }
        }
        TopoNode::DefaultEgress => {
            let iface = layout.default_iface.and_then(|i| data.interfaces.get(i));
            draw_default_egress(canvas, b, rect, iface, mul, lit);
        }
        TopoNode::UnusedToggle => {
            let count = layout.unused.len();
            if lit {
                canvas.fill_rounded_rect(rect, CornerRadius::uniform(6.0), c.surface_hover);
            }
            let arrow = if layout.unused_open { "▾" } else { "▸" };
            put(canvas, arrow, rect.x, rect.y + 3.0, 14.0, 18.0, &b.st.small, fade(c.text_secondary, mul));
            put(
                canvas,
                &tr!(gui_topo_egress_unused()).resolve_now(),
                rect.x + 16.0,
                rect.y + 2.0,
                rect.width - 60.0,
                18.0,
                &b.st.small_bold,
                fade(c.text_secondary, mul),
            );
            let count_txt =
                tr!(gui_topo_egress_unused_count(count = count.to_string())).resolve_now();
            put_right(
                canvas,
                &count_txt,
                rect.right(),
                rect.y + 4.0,
                44.0,
                16.0,
                &b.st.tiny,
                fade(c.text_secondary, mul),
            );
        }
    }
}

fn highlight_border(b: &Brush, tone: Color, lit: bool) -> Color {
    if lit { tone } else { b.c.border }
}

fn border_width(lit: bool) -> f32 {
    if lit { 1.6 } else { 1.0 }
}

fn draw_source(canvas: &mut Canvas, b: &Brush, rect: Rect, mul: f32, lit: bool) {
    let c = b.c;
    let st = b.st;
    card(
        canvas,
        rect,
        fade(c.surface_raised, mul),
        fade(highlight_border(b, c.accent, lit), mul),
        border_width(lit),
        false,
    );
    let icon = Rect::new(rect.x + 8.0, rect.y + 7.0, 18.0, 18.0);
    draw_icon(canvas, icon, "A", fade(c.surface_sunken, mul), fade(c.text_secondary, mul), st);
    put(
        canvas,
        &tr!(gui_topo_any_app()).resolve_now(),
        icon.right() + 6.0,
        rect.y + 7.0,
        rect.width - 40.0,
        18.0,
        &st.bold,
        fade(c.text_primary, mul),
    );
    put(
        canvas,
        &tr!(gui_topo_any_app_sub()).resolve_now(),
        rect.x + 8.0,
        rect.y + 30.0,
        rect.width - 16.0,
        15.0,
        &st.tiny,
        fade(c.text_secondary, mul),
    );
    // 卡片下方的说明：按应用分流暂未支持（最多两行）。
    canvas.draw_paragraph(
        &tr!(gui_topo_source_note()).resolve_now(),
        Rect::new(rect.x, rect.bottom() + 6.0, rect.width, 32.0),
        &st.tiny,
        fade(c.text_secondary, mul),
        Some(2),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_rule(
    canvas: &mut Canvas,
    b: &Brush,
    rect: Rect,
    rule: &RuleRowData,
    pal: Option<usize>,
    tone: Color,
    mul: f32,
    lit: bool,
) {
    let c = b.c;
    let st = b.st;
    let stale = rule.enabled && !rule.in_system;
    let dim = if rule.enabled { mul } else { mul * 0.66 };
    let base_border = if stale { c.border_error } else { c.border };
    card(
        canvas,
        rect,
        fade(c.surface_raised, dim),
        fade(if lit { tone } else { base_border }, dim),
        border_width(lit),
        stale,
    );
    let icon = Rect::new(rect.x + 8.0, rect.y + 7.0, 18.0, 18.0);
    draw_icon(canvas, icon, "R", fade(tone, dim), Color::WHITE, st);

    // 状态徽标（右上）
    let (badge, fg) = if !rule.enabled {
        (tr!(cmd_rule_state_disabled()).resolve_now(), c.text_secondary)
    } else if stale {
        (tr!(gui_topo_badge_stale()).resolve_now(), c.text_error)
    } else {
        (tr!(cmd_rule_state_active()).resolve_now(), c.text_success)
    };
    let bw = measure(canvas, &badge, &st.tiny, None) + 12.0;
    draw_pill(
        canvas,
        &badge,
        rect.right() - 8.0,
        rect.y + 16.0,
        &st.tiny,
        fade(fg, dim),
        fade(c.surface_sunken, dim),
        17.0,
    );

    let title_w = rect.width - (8.0 + 24.0) - bw - 6.0 - 8.0;
    put(
        canvas,
        &rule.target,
        icon.right() + 6.0,
        rect.y + 7.0,
        title_w.max(16.0),
        18.0,
        &st.bold,
        fade(c.text_primary, dim),
    );

    // 第二行：出口接口（点 + 名称）与 metric（右对齐）
    let metric = rule
        .metric
        .map(|m| format!("metric {m}"))
        .unwrap_or_else(|| tr!(gui_topo_metric_default()).resolve_now());
    let mw = measure(canvas, &metric, &st.tiny, Some(rect.width * 0.45));
    put_right(
        canvas,
        &metric,
        rect.right() - 8.0,
        rect.y + 33.0,
        rect.width * 0.45,
        15.0,
        &st.tiny,
        fade(c.text_secondary, dim),
    );
    let dot = Point::new(rect.x + 8.0 + 3.5, rect.y + 33.0 + 7.0);
    canvas.fill_circle(dot, 3.0, fade(tone, dim));
    put(
        canvas,
        &rule.interface,
        rect.x + 8.0 + 12.0,
        rect.y + 32.0,
        (rect.width - 8.0 - 12.0 - mw - 12.0 - 8.0).max(16.0),
        15.0,
        &st.small,
        if pal.is_some() {
            fade(c.text_secondary, dim)
        } else {
            fade(c.text_error, dim)
        },
    );
}

fn draw_default_route(canvas: &mut Canvas, b: &Brush, rect: Rect, mul: f32, lit: bool) {
    let c = b.c;
    let st = b.st;
    card(
        canvas,
        rect,
        fade(c.surface_raised, mul),
        fade(if lit { c.accent } else { c.border_strong }, mul),
        border_width(lit),
        true,
    );
    let icon = Rect::new(rect.x + 8.0, rect.y + 7.0, 18.0, 18.0);
    draw_icon(canvas, icon, "D", fade(neutral(), mul), Color::WHITE, st);
    let tag = tr!(gui_topo_system_tag()).resolve_now();
    let tw = measure(canvas, &tag, &st.tiny, Some(rect.width * 0.4));
    put_right(
        canvas,
        &tag,
        rect.right() - 8.0,
        rect.y + 8.0,
        rect.width * 0.4,
        15.0,
        &st.tiny,
        fade(c.text_secondary, mul),
    );
    put(
        canvas,
        &tr!(gui_topo_default_route()).resolve_now(),
        icon.right() + 6.0,
        rect.y + 7.0,
        (rect.width - 32.0 - tw - 14.0).max(16.0),
        18.0,
        &st.bold,
        fade(c.text_primary, mul),
    );
    put(
        canvas,
        &tr!(gui_topo_default_route_sub()).resolve_now(),
        rect.x + 8.0,
        rect.y + 27.0,
        rect.width - 16.0,
        15.0,
        &st.tiny,
        fade(c.text_secondary, mul),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_iface(
    canvas: &mut Canvas,
    b: &Brush,
    rect: Rect,
    iface: &InterfaceInfo,
    pal: Option<usize>,
    mul: f32,
    lit: bool,
) {
    let c = b.c;
    let st = b.st;
    let tone = pal.map(pal_color).unwrap_or_else(neutral);
    card(
        canvas,
        rect,
        fade(c.surface_raised, mul),
        fade(highlight_border(b, tone, lit), mul),
        border_width(lit),
        false,
    );
    let icon = Rect::new(rect.x + 8.0, rect.y + 7.0, 18.0, 18.0);
    draw_icon(canvas, icon, kind_abbr(&iface.kind), fade(tone, mul), Color::WHITE, st);

    let kind = kind_label(&iface.kind);
    let kw = measure(canvas, &kind, &st.tiny, Some(rect.width * 0.34));
    put_right(
        canvas,
        &kind,
        rect.right() - 8.0,
        rect.y + 8.0,
        rect.width * 0.34,
        15.0,
        &st.tiny,
        fade(c.text_secondary, mul),
    );
    put(
        canvas,
        &iface.name,
        icon.right() + 6.0,
        rect.y + 7.0,
        (rect.width - 32.0 - kw - 14.0).max(16.0),
        18.0,
        &st.bold,
        fade(c.text_primary, mul),
    );

    let net = iface
        .network_name
        .clone()
        .or_else(|| iface.addresses.first().cloned())
        .unwrap_or_default();
    put(
        canvas,
        &net,
        rect.x + 8.0,
        rect.y + 29.0,
        rect.width - 16.0,
        15.0,
        &st.tiny,
        fade(c.text_secondary, mul),
    );

    let third = match &iface.gateway {
        Some(gw) => format!("ifIndex {} · {gw}", iface.index),
        None => format!("ifIndex {}", iface.index),
    };
    put(
        canvas,
        &third,
        rect.x + 8.0,
        rect.y + 43.0,
        rect.width - 16.0,
        14.0,
        &st.tiny,
        fade(c.text_disabled, mul),
    );
}

fn draw_default_egress(
    canvas: &mut Canvas,
    b: &Brush,
    rect: Rect,
    iface: Option<&InterfaceInfo>,
    mul: f32,
    lit: bool,
) {
    let c = b.c;
    let st = b.st;
    card(
        canvas,
        rect,
        fade(c.surface_raised, mul),
        fade(if lit { c.accent } else { c.border_strong }, mul),
        border_width(lit),
        true,
    );
    let icon = Rect::new(rect.x + 8.0, rect.y + 7.0, 18.0, 18.0);
    draw_icon(canvas, icon, "★", fade(neutral(), mul), Color::WHITE, st);
    let name = iface
        .map(|i| i.name.clone())
        .unwrap_or_else(|| tr!(gui_topo_default_none()).resolve_now());
    let badge = tr!(gui_topo_fallback_tag()).resolve_now();
    let bw = measure(canvas, &badge, &st.tiny, None) + 12.0;
    draw_pill(
        canvas,
        &badge,
        rect.right() - 8.0,
        rect.y + 16.0,
        &st.tiny,
        fade(c.text_secondary, mul),
        fade(c.surface_sunken, mul),
        17.0,
    );
    put(
        canvas,
        &name,
        icon.right() + 6.0,
        rect.y + 7.0,
        (rect.width - 32.0 - bw - 14.0).max(16.0),
        18.0,
        &st.bold,
        fade(c.text_primary, mul),
    );
    put(
        canvas,
        &tr!(gui_topo_default_egress_sub()).resolve_now(),
        rect.x + 8.0,
        rect.y + 27.0,
        rect.width - 16.0,
        15.0,
        &st.tiny,
        fade(c.text_secondary, mul),
    );
}

// ---------------------------------------------------------------------------
// 详情面板
// ---------------------------------------------------------------------------

struct DetailInfo {
    icon: Option<(String, Color)>,
    title: String,
    sub: String,
    rows: Vec<(String, String)>,
    paragraphs: Vec<String>,
}

fn draw_detail(
    canvas: &mut Canvas,
    b: &Brush,
    dr: Rect,
    data: &TopologyData,
    layout: &TopoLayout,
    focus: Option<&TopoNode>,
) {
    let c = b.c;
    let st = b.st;
    canvas.fill_rounded_rect(dr, CornerRadius::uniform(12.0), c.surface_raised);
    canvas.stroke_rounded_rect(dr, CornerRadius::uniform(12.0), c.border, 1.0);

    let info = detail_info(data, layout, focus, c);
    canvas.set_clip(Rect::new(
        dr.x + 1.0,
        dr.y + 1.0,
        (dr.width - 2.0).max(0.0),
        (dr.height - 2.0).max(0.0),
    ));

    let x = dr.x + 12.0;
    let inner = (dr.width - 24.0).max(20.0);
    let mut y = dr.y + 12.0;

    // 标题行（可选图标 + 标题），副标题在下
    let mut title_x = x;
    if let Some((label, tone)) = &info.icon {
        let icon = Rect::new(x, y, 20.0, 20.0);
        draw_icon(canvas, icon, label, *tone, Color::WHITE, st);
        title_x = x + 26.0;
    }
    put(
        canvas,
        &info.title,
        title_x,
        y + 1.0,
        (x + inner - title_x).max(16.0),
        20.0,
        &st.bold,
        c.text_primary,
    );
    y += 22.0;
    put(canvas, &info.sub, x, y, inner, 15.0, &st.tiny, c.text_secondary);
    y += 20.0;

    // 字段行
    for (label, value) in &info.rows {
        let lw = measure(canvas, label, &st.tiny, Some(inner * 0.5));
        put(canvas, label, x, y + 3.0, lw + 2.0, 15.0, &st.tiny, c.text_secondary);
        let max_vw = (inner - lw - 8.0).max(16.0);
        let vw = measure(canvas, value, &st.small, Some(max_vw));
        put(
            canvas,
            value,
            x + inner - vw,
            y + 1.0,
            vw + 2.0,
            17.0,
            &st.small,
            c.text_primary,
        );
        y += 21.0;
        canvas.draw_line(
            Point::new(x, y - 1.0),
            Point::new(x + inner, y - 1.0),
            c.divider,
            StrokeStyle::solid(1.0),
        );
    }

    // 说明段落
    y += 6.0;
    for para in &info.paragraphs {
        if para.is_empty() {
            continue;
        }
        let avail_h = (dr.bottom() - 8.0 - y).max(0.0);
        if avail_h < 18.0 {
            break;
        }
        let used = canvas
            .draw_paragraph(
                para,
                Rect::new(x, y, inner, avail_h),
                &st.small,
                c.text_secondary,
                None,
            )
            .map(|s| s.height)
            .unwrap_or(18.0);
        y += used + 6.0;
    }
    canvas.clear_clip();
}

fn detail_info(
    data: &TopologyData,
    layout: &TopoLayout,
    focus: Option<&TopoNode>,
    c: &ColorTokens,
) -> DetailInfo {
    let none = tr!(gui_topo_value_none()).resolve_now();
    let state_text = |rule: &RuleRowData| -> String {
        if !rule.enabled {
            tr!(cmd_rule_state_disabled()).resolve_now()
        } else if !rule.in_system {
            tr!(cmd_rule_state_stale()).resolve_now()
        } else {
            tr!(cmd_rule_state_active()).resolve_now()
        }
    };
    match focus {
        None => DetailInfo {
            icon: None,
            title: tr!(gui_topo_detail_title()).resolve_now(),
            sub: tr!(gui_topo_detail_sub()).resolve_now(),
            rows: Vec::new(),
            paragraphs: vec![
                tr!(gui_topo_detail_body()).resolve_now(),
                tr!(gui_topo_detail_hint()).resolve_now(),
                tr!(gui_topo_detail_note()).resolve_now(),
            ],
        },
        Some(TopoNode::Source) => DetailInfo {
            icon: Some(("A".into(), c.text_secondary)),
            title: tr!(gui_topo_any_app()).resolve_now(),
            sub: tr!(gui_topo_kind_source()).resolve_now(),
            rows: vec![
                (
                    tr!(gui_topo_row_scope()).resolve_now(),
                    format!(
                        "{} · {}",
                        tr!(gui_topo_any_app()).resolve_now(),
                        tr!(gui_topo_any_app_sub()).resolve_now()
                    ),
                ),
                (
                    tr!(gui_topo_row_state()).resolve_now(),
                    tr!(gui_topo_source_note()).resolve_now(),
                ),
            ],
            paragraphs: vec![tr!(gui_topo_source_hint()).resolve_now()],
        },
        Some(TopoNode::Rule(id)) => {
            let Some(rule) = data.rules.iter().find(|r| &r.rule_id == id) else {
                return default_detail(c);
            };
            let iface_pos = data.interfaces.iter().position(|x| x.name == rule.interface);
            let pal = iface_pos.and_then(|p| layout.palette_of(p));
            let tone = pal.map(pal_color).unwrap_or(c.text_error);
            let metric = rule
                .metric
                .map(|m| m.to_string())
                .unwrap_or_else(|| tr!(gui_topo_rule_nometric()).resolve_now());
            let hint = if !rule.enabled {
                tr!(gui_topo_rule_disabled_hint()).resolve_now()
            } else if !rule.in_system {
                tr!(gui_topo_rule_stale_hint()).resolve_now()
            } else {
                tr!(
                    gui_topo_rule_hint(
                        target = rule.target.clone(),
                        interface = rule.interface.clone()
                    )
                )
                .resolve_now()
            };
            DetailInfo {
                icon: Some(("R".into(), tone)),
                title: rule.target.clone(),
                sub: tr!(gui_topo_kind_rule()).resolve_now(),
                rows: vec![
                    (
                        tr!(gui_rule_id()).resolve_now(),
                        if rule.rule_id.is_empty() {
                            none.clone()
                        } else {
                            rule.rule_id.clone()
                        },
                    ),
                    (
                        tr!(gui_topo_row_egress()).resolve_now(),
                        rule.interface.clone(),
                    ),
                    (tr!(gui_rule_metric()).resolve_now(), metric),
                    (tr!(gui_topo_row_state()).resolve_now(), state_text(rule)),
                ],
                paragraphs: vec![hint],
            }
        }
        Some(TopoNode::DefaultRoute) => {
            let egress = layout
                .default_iface
                .and_then(|i| data.interfaces.get(i))
                .map(|i| i.name.clone())
                .unwrap_or_else(|| tr!(gui_topo_default_none()).resolve_now());
            DetailInfo {
                icon: Some(("D".into(), neutral())),
                title: tr!(gui_topo_default_route()).resolve_now(),
                sub: tr!(gui_topo_kind_default_route()).resolve_now(),
                rows: vec![
                    (
                        tr!(gui_topo_row_target()).resolve_now(),
                        "0.0.0.0/0".to_string(),
                    ),
                    (tr!(gui_topo_row_egress()).resolve_now(), egress),
                    (
                        tr!(gui_topo_row_priority()).resolve_now(),
                        tr!(gui_topo_value_lowest()).resolve_now(),
                    ),
                    (
                        tr!(gui_topo_row_state()).resolve_now(),
                        tr!(cmd_rule_state_active()).resolve_now(),
                    ),
                ],
                paragraphs: vec![tr!(gui_topo_default_hint()).resolve_now()],
            }
        }
        Some(TopoNode::Iface(id)) => {
            let Some(idx) = data.interfaces.iter().position(|i| i.id.as_str() == id) else {
                return default_detail(c);
            };
            let iface = &data.interfaces[idx];
            let rules = data
                .rules
                .iter()
                .filter(|r| r.interface == iface.name)
                .count();
            let used = layout.palette_of(idx).is_some();
            let tone = layout.palette_of(idx).map(pal_color).unwrap_or_else(neutral);
            let (sub, hint) = if used {
                (
                    tr!(gui_topo_kind_egress()).resolve_now(),
                    tr!(gui_topo_iface_rules(count = rules.to_string())).resolve_now(),
                )
            } else {
                (
                    tr!(gui_topo_kind_unused()).resolve_now(),
                    tr!(gui_topo_iface_unused()).resolve_now(),
                )
            };
            DetailInfo {
                icon: Some((kind_abbr(&iface.kind).into(), tone)),
                title: iface.name.clone(),
                sub,
                rows: vec![
                    (tr!(gui_topo_row_kind()).resolve_now(), kind_label(&iface.kind)),
                    (
                        tr!(gui_topo_row_gateway()).resolve_now(),
                        iface.gateway.clone().unwrap_or_else(|| none.clone()),
                    ),
                    (
                        tr!(gui_topo_row_address()).resolve_now(),
                        iface.addresses.first().cloned().unwrap_or_else(|| none.clone()),
                    ),
                    (
                        "ifIndex".to_string(),
                        iface.index.to_string(),
                    ),
                    (
                        tr!(gui_topo_row_rules()).resolve_now(),
                        if rules == 0 { none.clone() } else { rules.to_string() },
                    ),
                ],
                paragraphs: vec![hint],
            }
        }
        Some(TopoNode::DefaultEgress) => {
            let iface = layout.default_iface.and_then(|i| data.interfaces.get(i));
            let (title, rows) = match iface {
                Some(i) => (
                    i.name.clone(),
                    vec![
                        (tr!(gui_topo_row_kind()).resolve_now(), kind_label(&i.kind)),
                        (
                            tr!(gui_topo_row_gateway()).resolve_now(),
                            i.gateway.clone().unwrap_or_else(|| none.clone()),
                        ),
                        (
                            tr!(gui_topo_row_address()).resolve_now(),
                            i.addresses.first().cloned().unwrap_or_else(|| none.clone()),
                        ),
                    ],
                ),
                None => (
                    tr!(gui_topo_default_none()).resolve_now(),
                    vec![(
                        tr!(gui_topo_row_state()).resolve_now(),
                        tr!(gui_topo_value_none()).resolve_now(),
                    )],
                ),
            };
            DetailInfo {
                icon: Some(("★".into(), neutral())),
                title,
                sub: tr!(gui_topo_kind_default_egress()).resolve_now(),
                rows,
                paragraphs: vec![
                    tr!(gui_topo_default_egress_sub()).resolve_now(),
                    tr!(gui_topo_default_hint()).resolve_now(),
                ],
            }
        }
        Some(TopoNode::UnusedToggle) => DetailInfo {
            icon: None,
            title: tr!(gui_topo_egress_unused()).resolve_now(),
            sub: tr!(gui_topo_kind_unused()).resolve_now(),
            rows: vec![(
                tr!(gui_topo_row_rules()).resolve_now(),
                tr!(gui_topo_egress_unused_count(count = layout.unused.len().to_string()))
                    .resolve_now(),
            )],
            paragraphs: vec![tr!(gui_topo_iface_unused()).resolve_now()],
        },
    }
}

fn default_detail(_c: &ColorTokens) -> DetailInfo {
    DetailInfo {
        icon: None,
        title: tr!(gui_topo_detail_title()).resolve_now(),
        sub: tr!(gui_topo_detail_sub()).resolve_now(),
        rows: Vec::new(),
        paragraphs: vec![
            tr!(gui_topo_detail_body()).resolve_now(),
            tr!(gui_topo_detail_hint()).resolve_now(),
            tr!(gui_topo_detail_note()).resolve_now(),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::InterfaceId;

    fn data() -> TopologyData {
        let iface = |i: usize, name: &str, kind: &str, default: bool| InterfaceInfo {
            id: InterfaceId::new(format!("nic{i}")),
            name: name.into(),
            kind: kind.into(),
            addresses: vec![format!("10.0.{i}.5/24")],
            is_default: default,
            is_up: true,
            is_dormant: false,
            network_name: Some(format!("Net-{i}")),
            description: None,
            link_speed_mbps: Some(1000),
            index: i as u32 + 1,
            gateway: Some(format!("10.0.{i}.1")),
        };
        TopologyData {
            rules: vec![
                RuleRowData {
                    target: "10.0.0.0/16".into(),
                    interface: "eth0".into(),
                    metric: Some(15),
                    rule_id: "rule-10.0.0.0/16".into(),
                    enabled: true,
                    in_system: true,
                },
                RuleRowData {
                    target: "172.16.0.0/12".into(),
                    interface: "vpn0".into(),
                    metric: None,
                    rule_id: "rule-172.16.0.0/12".into(),
                    enabled: false,
                    in_system: false,
                },
                RuleRowData {
                    target: "192.168.9.0/24".into(),
                    interface: "gone0".into(),
                    metric: Some(90),
                    rule_id: "rule-192.168.9.0/24".into(),
                    enabled: true,
                    in_system: false,
                },
            ],
            interfaces: vec![
                iface(0, "eth0", "ethernet", true),
                iface(1, "wlan0", "wifi", false),
                iface(2, "vpn0", "tunnel", false),
                iface(3, "eth1", "ethernet", false),
            ],
            default_interface: Some(InterfaceId::new("nic0")),
        }
    }

    #[test]
    fn layout_places_default_nodes_at_bottom() {
        let data = data();
        let bounds = Rect::new(0.0, 0.0, 900.0, 0.0);
        let layout = compute_layout(bounds, &data, true);
        let last_rule = layout
            .nodes
            .iter()
            .filter(|(k, _)| matches!(k, TopoNode::Rule(_)))
            .map(|(_, r)| r.bottom())
            .fold(0.0f32, f32::max);
        let default_route = layout.rect_of(&TopoNode::DefaultRoute).expect("默认路由节点");
        assert!(default_route.y >= last_rule, "默认路由必须排在所有规则之下");

        let default_egress = layout.rect_of(&TopoNode::DefaultEgress).expect("默认出口节点");
        let unused_toggle = layout.rect_of(&TopoNode::UnusedToggle).expect("未使用接口折叠头");
        assert!(default_egress.bottom() <= unused_toggle.y, "默认出口在未使用接口之上");
        for (key, rect) in &layout.nodes {
            if let TopoNode::Iface(id) = key {
                if layout.unused.iter().any(|&i| data.interfaces[i].id.as_str() == id) {
                    assert!(rect.y >= unused_toggle.bottom(), "未使用接口必须沉在最底部");
                }
            }
        }
        assert!(layout.height >= 264.0);
        assert_eq!(layout.used.len(), 2, "eth0 / vpn0 被规则引用");
        assert_eq!(layout.unused.len(), 2, "wlan0 / eth1 未被引用且不是默认出口");
    }

    #[test]
    fn layout_edges_cover_rules_and_default_route() {
        let data = data();
        let layout = compute_layout(Rect::new(0.0, 0.0, 900.0, 0.0), &data, true);
        // 3 条 Source→Rule + 2 条 Rule→Iface + 1 条断头
        // + Source→DefaultRoute + DefaultRoute→DefaultEgress = 8
        assert_eq!(layout.edges.len(), 8);
        let source_to_default = layout
            .edges
            .iter()
            .filter(|e| e.from == TopoNode::Source && e.to == Some(TopoNode::DefaultRoute))
            .count();
        assert_eq!(source_to_default, 1, "所有应用始终有一条兜底路径连向默认路由");
        let dangling = layout
            .edges
            .iter()
            .filter(|e| e.to.is_none() && matches!(e.tone, EdgeTone::Error))
            .count();
        assert_eq!(dangling, 1, "接口消失的规则应画成断头线");
        let default_edges = layout
            .edges
            .iter()
            .filter(|e| e.from == TopoNode::DefaultRoute)
            .count();
        assert_eq!(default_edges, 1, "默认路由只有一条连向默认出口的虚线");
    }

    #[test]
    fn hit_test_maps_points_to_nodes() {
        let data = data();
        let bounds = Rect::new(10.0, 20.0, 900.0, 0.0);
        let layout = compute_layout(bounds, &data, true);
        for (key, rect) in &layout.nodes {
            let p = Point::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
            assert_eq!(hit_test(&layout, p).as_ref(), Some(key));
        }
        assert!(hit_test(&layout, Point::new(-50.0, -50.0)).is_none());
        // 折叠后未使用接口节点不再出现
        let collapsed = compute_layout(bounds, &data, false);
        let un = collapsed
            .nodes
            .iter()
            .filter(|(k, _)| matches!(k, TopoNode::Iface(_)))
            .count();
        assert_eq!(un, collapsed.used.len());
        assert!(collapsed.height <= layout.height);
    }

    #[test]
    fn chain_highlights_whole_path() {
        let data = data();
        let layout = compute_layout(Rect::new(0.0, 0.0, 900.0, 0.0), &data, true);
        let focus = TopoNode::Rule("rule-10.0.0.0/16".into());
        let chain = chain_for(&focus, &layout);
        assert!(chain.nodes.contains(&TopoNode::Source));
        assert!(chain.nodes.contains(&TopoNode::Rule("rule-10.0.0.0/16".into())));
        assert!(chain.nodes.contains(&TopoNode::Iface("nic0".into())));
        // 不能经由「所有应用」扩散到默认兜底路径或其它规则。
        assert!(!chain.nodes.contains(&TopoNode::DefaultEgress));
        assert!(!chain.nodes.contains(&TopoNode::DefaultRoute));
        assert!(!chain.nodes.contains(&TopoNode::Rule("rule-172.16.0.0/12".into())));

        // 聚焦接口：反向收下指向它的规则与「所有应用」，不点亮别的接口。
        let iface_focus = TopoNode::Iface("nic0".into());
        let chain = chain_for(&iface_focus, &layout);
        assert!(chain.nodes.contains(&TopoNode::Rule("rule-10.0.0.0/16".into())));
        assert!(chain.nodes.contains(&TopoNode::Source));
        assert!(!chain.nodes.contains(&TopoNode::Iface("nic2".into())));
    }
}
