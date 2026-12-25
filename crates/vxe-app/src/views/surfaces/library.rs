//! Device library window (VXE-设备库): read-only catalog of supported devices.
//!
//! Design baseline: `previews/vxe-device-list-demo.html` (860 × 690): category
//! tabs + search + two balanced columns of brand cards, each card clamped to
//! five rows with in-card scrolling. The catalog is built off the UI thread from
//! `profiles::load(dirs)` + `models::load` + named generic channel models
//! exported by `vxe-win`; no device list is duplicated here.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, FontWeight, Hsla, HighlightStyle, IntoElement,
    SharedString, StyledText, Subscription, Window, div, px, solid_background, svg,
};
use vxe_core::library::{
    self, DeviceKind, LibraryCatalog, LibraryLayout, LibraryTab, ROW_LINE_H, ROW_PAD_Y, WHY_H,
};
use vxe_core::surface::SurfaceId;
use vxe_ui::Theme;
use vxe_ui::icons::{DeviceIconName, LineIconName, device_icon, line_icon};
use vxe_ui::metrics::Metrics;
use vxe_ui::primitives::PressExt;
use vxe_ui::primitives::{
    ButtonSize, ControlStyle, PillButtonVariant, ScrollViewState, TextField, icon_button,
    pill_button, scroll_delta_px, scroll_view, text_field,
};
use vxe_ui::text::{FONT_BODY, TextSpec};

use crate::services::refresh;
use crate::state::{AppAction, AppState};
use crate::views::{AuxiliaryBackdrop, window_motion};

// ---------------------------------------------------------------------------
// Design geometry (860 × 690)
// ---------------------------------------------------------------------------

/// Design width (matches `window_spec(SurfaceId::Library)`).
#[cfg(test)]
pub const LIBRARY_WIDTH: f32 = 860.0;
/// Window corner radius.
pub const LIBRARY_RADIUS: f32 = 20.0;
const HEADER_H: f32 = 76.0;
const CONTROLS_H: f32 = 108.0;
const FOOT_H: f32 = 38.0;
const PAD_X: f32 = 20.0;
const BODY_PAD_X: f32 = 20.0;
const BODY_PAD_TOP: f32 = 14.0;
const BODY_PAD_BOTTOM: f32 = 18.0;
const COLUMN_GAP: f32 = 12.0;
/// Below this window width the brand cards collapse to a single column.
const TWO_COLUMN_MIN_W: f32 = 760.0;
const ROW_FONT: f32 = 12.0;
const WHY_FONT: f32 = 10.5;
const ROW_ICON: f32 = 22.0;
const ROW_GAP: f32 = 8.0;
const ROW_PAD_X: f32 = 7.0;
const LINK_CHIP_W: f32 = 38.0;
const SCROLLBAR_GUTTER: f32 = 6.0;
const CARD_CHROME_W: f32 = 2.0
    + 8.0
    + ROW_PAD_X * 2.0
    + ROW_ICON
    + ROW_GAP * 2.0
    + LINK_CHIP_W
    + SCROLLBAR_GUTTER;
const SEARCH_H: f32 = 40.0;
const TAB_H: f32 = 32.0;
const HINT_FONT: f32 = 10.0;
/// 渲染窗口化时视口外额外保留的品牌卡范围（设计 px）。
const BODY_OVERSCAN: f32 = 160.0;
const GRID_ICON: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" "#,
    r#"stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<rect x="3.5" y="3.5" width="7" height="7" rx="1.7"/><rect x="13.5" y="3.5" width="7" height="7" rx="1.7"/>"#,
    r#"<rect x="3.5" y="13.5" width="7" height="7" rx="1.7"/><rect x="13.5" y="13.5" width="7" height="7" rx="1.7"/></svg>"#,
);
const CHEVRON_DOWN: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" "#,
    r#"stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 9l6 6 6-6"/></svg>"#,
);
const CHEVRON_UP: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" "#,
    r#"stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 15l6-6 6 6"/></svg>"#,
);
/// 协议说明相对鼠标光标的右下偏移（设计 px）。
const TIP_OFFSET_X: f32 = 14.0;
const TIP_OFFSET_Y: f32 = 14.0;
/// 协议说明与窗口边缘的最小留白（设计 px）。
const TIP_MARGIN: f32 = 8.0;
/// 协议说明单行高度估算（设计 px，含上下内边距与边框）。
const TIP_EST_HEIGHT: f32 = 30.0;
/// 协议说明每多一行折行的增量高度估算（设计 px）。
const TIP_WRAP_LINE_H: f32 = 15.0;
const LOADING_TEXT: &str = "正在加载设备目录…";
const FOOTER_TEXT: &str = "设备识别问题可以到「设备页-设备卡片右上角」中进行检测及反馈";

/// `(两列?, 单列卡宽)`：按窗口设计宽度决定列数与品牌卡宽度。
pub(crate) fn column_geometry(design_w: f32) -> (bool, f32) {
    let content_w = (design_w - BODY_PAD_X * 2.0).max(120.0);
    if design_w >= TWO_COLUMN_MIN_W {
        (true, (content_w - COLUMN_GAP) * 0.5)
    } else {
        (false, content_w)
    }
}

/// 型号名可用宽度（em）：卡片宽度减去内边距、图标、连接方式胶囊与滚动条槽。
pub(crate) fn label_capacity_em(card_w: f32) -> f32 {
    ((card_w - CARD_CHROME_W).max(60.0) / ROW_FONT).max(4.0)
}

/// 协议说明定位：默认落在鼠标光标右下方，并收敛在窗口右/下边界内。
pub(crate) fn tooltip_position(
    mouse: (f32, f32),
    est_w: f32,
    est_h: f32,
    design_w: f32,
    design_h: f32,
) -> (f32, f32) {
    let max_left = (design_w - est_w - TIP_MARGIN).max(TIP_MARGIN);
    let max_top = (design_h - est_h - TIP_MARGIN).max(TIP_MARGIN);
    let left = (mouse.0 + TIP_OFFSET_X).clamp(TIP_MARGIN, max_left);
    let top = (mouse.1 + TIP_OFFSET_Y).clamp(TIP_MARGIN, max_top);
    (left, top)
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn kind_icon(kind: DeviceKind) -> DeviceIconName {
    match kind {
        DeviceKind::Mouse => DeviceIconName::Mouse,
        DeviceKind::Keyboard => DeviceIconName::Keyboard,
        DeviceKind::Headset => DeviceIconName::Headset,
        DeviceKind::Gamepad => DeviceIconName::Gamepad,
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

pub struct LibraryView {
    state: Entity<AppState>,
    catalog: Option<LibraryCatalog>,
    loading: Option<Receiver<LibraryCatalog>>,
    query: String,
    tab: LibraryTab,
    body_scroll: ScrollViewState,
    /// 卡内滚动偏移（品牌 → 设计 px），仅对折叠且超过 5 行的品牌卡有效。
    card_scroll: HashMap<String, f32>,
    /// 已展开全部条目的品牌（按品牌名记忆，窗口会话内有效）。
    expanded: HashSet<String>,
    scroll_active_until_ms: f64,
    hover_entry: Option<usize>,
    /// 悬停设备条目时的鼠标位置（窗口布局 px），用于定位协议说明。
    hover_pointer: Option<(f32, f32)>,
    /// 上一次布局（查询/分类/卡片宽度不变时复用，动画逐帧不再重算）。
    cached_layout: Option<CachedLayout>,
    focus_pending: bool,
    search_field: Entity<TextField>,
    backdrop: AuxiliaryBackdrop,
    resize_gate: crate::views::ResizeBakeGate,
    _state_observation: Subscription,
}

struct CachedLayout {
    query: String,
    tab: LibraryTab,
    capacity_bits: u32,
    catalog_total: usize,
    layout: Rc<LibraryLayout>,
}

impl LibraryView {
    /// Build the view and start the off-thread catalog build.
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observation = cx.observe(&state, |_view, _state, cx| cx.notify());
        let theme = Theme::from_id(state.read(cx).theme);
        let style = ControlStyle::new(theme, Metrics::default());
        let weak = cx.weak_entity();
        let search_field = cx.new(|cx| {
            text_field(
                window,
                cx,
                "可按品牌、型号、VID:PID、关键词或协议搜索（如 迈从、G733、373B:10C9、hidpp）…",
                move |text, _, cx| {
                    let Some(view) = weak.upgrade() else {
                        return;
                    };
                    view.update(cx, |view, cx| {
                        if view.query == text {
                            return;
                        }
                        view.query = text.to_owned();
                        view.body_scroll.offset = 0.0;
                        view.card_scroll.clear();
                        view.hover_entry = None;
                        view.hover_pointer = None;
                        cx.notify();
                    });
                },
                |_, _, _| {},
                style,
            )
            .with_bare()
        });
        let mut view = Self {
            state,
            catalog: None,
            loading: None,
            query: String::new(),
            tab: LibraryTab::All,
            body_scroll: ScrollViewState::default(),
            card_scroll: HashMap::new(),
            expanded: HashSet::new(),
            scroll_active_until_ms: 0.0,
            hover_entry: None,
            hover_pointer: None,
            cached_layout: None,
            focus_pending: true,
            search_field,
            backdrop: AuxiliaryBackdrop::default(),
            resize_gate: crate::views::ResizeBakeGate::new(),
            _state_observation: observation,
        };
        view.start_load(cx);
        view
    }

    /// 后台线程读取 `device_profiles` + 内置协议表并汇总目录。
    fn start_load(&mut self, cx: &mut Context<Self>) {
        let dirs = refresh::profile_dirs();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("vxe-library".to_owned())
            .spawn(move || {
                let (profiles, _errors) = vxe_core::battery::profiles::load(&dirs);
                let named = vxe_win::named_library_models();
                let catalog = library::collect(&profiles, &named);
                let _ = sender.send(catalog);
            });
        match spawned {
            Ok(_) => {
                self.loading = Some(receiver);
                self.pump(cx);
            }
            Err(error) => {
                eprintln!("[library] catalog worker unavailable: {error}");
                let profiles = HashMap::new();
                let named = vxe_win::named_library_models();
                self.catalog = Some(library::collect(&profiles, &named));
            }
        }
    }

    fn pump(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                let keep = view
                    .update(cx, |view, cx| {
                        let mut changed = false;
                        if let Some(receiver) = view.loading.take() {
                            match receiver.try_recv() {
                                Ok(catalog) => {
                                    println!(
                                        "[library] catalog ready: {} entries ({} builtin + {} named channels), {} profiles",
                                        catalog.total(),
                                        catalog.builtin_models,
                                        catalog.generic_models,
                                        catalog.protocols
                                    );
                                    view.catalog = Some(catalog);
                                    changed = true;
                                }
                                Err(TryRecvError::Empty) => view.loading = Some(receiver),
                                Err(TryRecvError::Disconnected) => {
                                    eprintln!("[library] catalog worker disconnected");
                                    changed = true;
                                }
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                        view.loading.is_some()
                    })
                    .unwrap_or_default();
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn close_window() {
        crate::state::send_global_action(AppAction::Hide(SurfaceId::Library));
    }

    fn reset_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.clear();
        self.body_scroll.offset = 0.0;
        self.card_scroll.clear();
        self.hover_entry = None;
        self.hover_pointer = None;
        self.search_field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.focus(window, cx);
        });
        cx.notify();
    }

    fn mark_scrolled(&mut self) {
        self.scroll_active_until_ms = now_ms() + 1200.0;
    }

    /// 切换某品牌卡的展开 / 收起状态；布局缓存随展开集合失效。
    fn toggle_card(&mut self, brand: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(brand) {
            self.expanded.insert(brand.to_owned());
        }
        self.card_scroll.remove(brand);
        self.cached_layout = None;
        self.hover_entry = None;
        self.hover_pointer = None;
        cx.notify();
    }

    /// 按当前查询/分类/卡片宽度取布局（命中缓存时零分配）。
    fn layout_for(&mut self, capacity_em: f32) -> Option<Rc<LibraryLayout>> {
        let capacity_bits = capacity_em.to_bits();
        let catalog = self.catalog.as_ref()?;
        let total = catalog.total();
        if let Some(cached) = &self.cached_layout
            && cached.query == self.query
            && cached.tab == self.tab
            && cached.capacity_bits == capacity_bits
            && cached.catalog_total == total
        {
            return Some(Rc::clone(&cached.layout));
        }
        let layout = Rc::new(catalog.layout_with_expanded(
            &self.query,
            self.tab,
            capacity_em,
            &self.expanded,
        ));
        self.cached_layout = Some(CachedLayout {
            query: self.query.clone(),
            tab: self.tab,
            capacity_bits,
            catalog_total: total,
            layout: Rc::clone(&layout),
        });
        Some(layout)
    }
}

impl Render for LibraryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.state.read(cx).awaiting_panel_bounds(SurfaceId::Library) {
            return div().size_full().into_any_element();
        }
        let (theme, motion, minimal) = {
            let app = self.state.read(cx);
            let theme = Theme::from_id(app.theme);
            (
                theme,
                window_motion::panel_frame(app, SurfaceId::Library, window),
                crate::views::minimal_style::is_minimal(&app.store),
            )
        };
        let tokens = theme.tokens;
        let metrics = window_motion::metrics(Metrics::default(), &motion);
        let style = ControlStyle::new(theme, metrics);
        // Keep the bare search editor's ink/caret on the current theme.
        self.search_field.update(cx, |field, cx| field.set_style(style, cx));
        let settled = self.resize_gate.settled(motion.panel_size(window), cx);
        let (backdrop, label) = if minimal {
            (
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(metrics.s(LIBRARY_RADIUS)))
                    .bg(tokens.color("card")),
                None,
            )
        } else {
            self.backdrop.panel_texture(
                theme,
                window,
                self.state.read(cx),
                motion,
                LIBRARY_RADIUS,
                settled,
            )
        };
        if self.focus_pending {
            self.focus_pending = false;
            let field = self.search_field.clone();
            window.defer(cx, move |window, cx| {
                field.update(cx, |field, cx| field.focus(window, cx));
            });
        }
        let window_size = motion.panel_size(window);
        let design_w = (window_size.0 / metrics.zoom).max(1.0);
        let design_h = (window_size.1 / metrics.zoom).max(1.0);
        // 页脚底色铺满底边：GPUI 的 overflow_hidden 只按矩形裁剪，必须自己按面板圆角收角，
        // 否则左下/右下圆角外会露出直角色块。
        let panel_radius = motion
            .geometry(window_size, window.scale_factor(), LIBRARY_RADIUS)
            .1;
        let foot_radius = (panel_radius - if tokens.theme().is_light() { 1.0 } else { 0.0 }).max(0.0);
        let entity = cx.entity();
        let ink: Hsla = tokens.ink().into();
        let ink2: Hsla = tokens.ink2().into();
        let ink3: Hsla = tokens.ink3().into();
        let muted: Hsla = tokens.color("muted").into();
        let accent: Hsla = tokens.color("accent").into();
        let accent_fg: Hsla = tokens.color("accent-fg").into();
        let card_bg: Hsla = tokens.color("card").into();
        let card_soft_bg: Hsla = tokens.color("card-soft").into();
        let card_line: Hsla = tokens.color("card-line").into();
        let card_line_hover: Hsla = tokens.color("card-line-hover").into();
        let bg_tint: Hsla = Hsla::from(tokens.color("bg")).opacity(0.40);
        let menu_solid: Hsla = tokens.color("menu-solid").into();
        let mark_bg = accent.opacity(0.34);
        let colors = CardColors {
            card_bg,
            card_soft_bg,
            card_line,
            ink,
            ink2,
            ink3,
            muted,
            accent,
            mark_bg,
            pal_purple: Hsla::from(tokens.color("pal-purple")),
            pal_cyan: Hsla::from(tokens.color("pal-cyan")),
            pal_amber: Hsla::from(tokens.color("pal-amber")),
            amber_text: Hsla::from(tokens.color("amber-text")),
            thumb: Hsla::from(tokens.color("thumb")),
        };

        let (two_columns, card_w) = column_geometry(design_w);
        let capacity_em = label_capacity_em(card_w);

        // ----- header ------------------------------------------------------
        let subtitle = match &self.catalog {
            Some(catalog) => format!(
                "共 {} 项设备（内置 {} 款型号 + {} 项通用通道）· {} 条内置协议 · 按设备类型分类查看 VXE 支持的键鼠、耳机与手柄",
                catalog.total(),
                catalog.builtin_models,
                catalog.generic_models,
                catalog.protocols
            ),
            None => LOADING_TEXT.to_owned(),
        };
        let divider_color = card_line.opacity(0.6);
        let header = div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(metrics.s(HEADER_H)))
            .when(!motion.transitioning(), |el| {
                el.on_mouse_down(gpui::MouseButton::Left, crate::shell::drag_caption)
            })
            .child(
                div()
                    .absolute()
                    .top(px(metrics.s(18.0)))
                    .left(px(metrics.s(PAD_X)))
                    .size(px(metrics.s(38.0)))
                    .rounded(px(metrics.s(11.0)))
                    .border_1()
                    .border_color(accent.opacity(0.38))
                    .bg(solid_background(tokens.color("accent-soft")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(line_icon(
                        LineIconName::ProcessList,
                        metrics.s(19.0),
                        tokens.color("accent"),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .top(px(metrics.s(15.0)))
                    .left(px(metrics.s(70.0)))
                    .right(px(metrics.s(52.0)))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(text_el(
                        "VXE-设备库",
                        TextSpec::new(FONT_BODY, 17.0, FontWeight::BOLD).scaled(metrics),
                        ink,
                    )),
            )
            .child(
                div()
                    .absolute()
                    .top(px(metrics.s(41.0)))
                    .left(px(metrics.s(70.0)))
                    .right(px(metrics.s(52.0)))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(text_el(
                        subtitle,
                        TextSpec::new(FONT_BODY, 11.8, FontWeight::NORMAL).scaled(metrics),
                        muted,
                    )),
            )
            .child(
                div()
                    .absolute()
                    .top(px(metrics.s(16.0)))
                    .right(px(metrics.s(12.0)))
                    .occlude()
                    .child(icon_button(
                        "library-close",
                        LineIconName::Close,
                        31,
                        PillButtonVariant::Ghost,
                        false,
                        |_, _, _| Self::close_window(),
                        style,
                    )),
            )
            .child(
                div()
                    .absolute()
                    .left(px(metrics.s(0.0)))
                    .right(px(metrics.s(0.0)))
                    .bottom(px(metrics.s(0.0)))
                    .h(px(1.0))
                    .bg(divider_color),
            );

        // ----- search + tabs ----------------------------------------------
        let layout = self.layout_for(capacity_em);
        let count_text = layout
            .as_deref()
            .map_or_else(|| "共 0 款".to_owned(), |layout| layout.count_text.clone());
        let count_zero = layout.as_deref().is_none_or(|layout| layout.count_zero);
        let tab_counts = layout.as_deref().map_or([0usize; 5], |layout| layout.tab_counts);

        let clear_entity = entity.clone();
        let has_query = !self.query.is_empty();
        let search_row = div()
            .flex_none()
            .h(px(metrics.s(SEARCH_H)))
            .px(px(metrics.s(12.0)))
            .rounded(px(metrics.s(11.0)))
            .border_1()
            .border_color(card_line)
            .bg(solid_background(bg_tint))
            .flex()
            .items_center()
            .gap(px(metrics.s(8.0)))
            .child(line_icon(LineIconName::Search, metrics.s(16.0), muted))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .child(self.search_field.clone()),
            )
            .when(has_query, |el| {
                el.child(
                    div()
                        .id("library-search-clear")
                        .flex_none()
                        .size(px(metrics.s(24.0)))
                        .rounded(px(metrics.s(7.0)))
                        .bg(solid_background(card_line))
                        .cursor_pointer()
                        .hover(move |el| el.bg(solid_background(card_line_hover)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(move |_, window, cx| {
                            clear_entity.update(cx, |view, cx| view.reset_query(window, cx));
                        })
                        .child(line_icon(LineIconName::Close, metrics.s(12.0), ink2)),
                )
            })
            .child(
                div()
                    .flex_none()
                    .px(px(metrics.s(9.0)))
                    .py(px(metrics.s(3.0)))
                    .rounded_full()
                    .border_1()
                    .border_color(if count_zero {
                        card_line
                    } else {
                        accent.opacity(0.28)
                    })
                    .bg(solid_background(if count_zero {
                        card_soft_bg
                    } else {
                        tokens.color("accent-soft").into()
                    }))
                    .child(text_el(
                        count_text,
                        TextSpec::new(FONT_BODY, 11.0, FontWeight::SEMIBOLD).scaled(metrics),
                        if count_zero { muted } else { accent },
                    )),
            );

        let mut tabs_children: Vec<AnyElement> = Vec::with_capacity(LibraryTab::ALL.len());
        for (index, tab) in LibraryTab::ALL.iter().copied().enumerate() {
            let active = tab == self.tab;
            let count = tab_counts[index];
            let zero = count == 0;
            let click_entity = entity.clone();
            let tab_color = if active { accent_fg } else { ink2 };
            let icon = if tab == LibraryTab::All {
                svg()
                    .data(GRID_ICON.as_bytes())
                    .size(px(metrics.s(14.0)))
                    .text_color(tab_color)
                    .into_any_element()
            } else {
                device_icon(
                    kind_icon(tab.kind().unwrap_or(DeviceKind::Mouse)),
                    metrics.s(14.0),
                    tab_color,
                )
                .into_any_element()
            };
            let num_bg = if active {
                Hsla { a: 0.22, ..accent_fg }
            } else {
                card_line.opacity(0.6)
            };
            tabs_children.push(
                div()
                    .id(format!("library-tab-{index}"))
                    .flex_none()
                    .h(px(metrics.s(TAB_H)))
                    .px(px(metrics.s(11.0)))
                    .rounded_full()
                    .border_1()
                    .border_color(if active { accent } else { card_line })
                    .bg(solid_background(if active { accent } else { card_soft_bg }))
                    .when(!active && zero, |el| el.opacity(0.45))
                    .flex()
                    .items_center()
                    .gap(px(metrics.s(6.0)))
                    .cursor_pointer()
                    .when(!active, |el| {
                        el.hover(move |el| {
                            el.border_color(card_line_hover)
                                .bg(solid_background(card_bg))
                        })
                    })
                    .on_click(move |_, _, cx| {
                        click_entity.update(cx, |view, cx| {
                            if view.tab == tab {
                                return;
                            }
                            view.tab = tab;
                            view.body_scroll.offset = 0.0;
                            view.card_scroll.clear();
                            view.hover_entry = None;
                            view.hover_pointer = None;
                            cx.notify();
                        });
                    })
                    .child(icon)
                    .child(text_el(
                        tab.label(),
                        TextSpec::new(FONT_BODY, 12.0, FontWeight::SEMIBOLD).scaled(metrics),
                        tab_color,
                    ))
                    .child(
                        div()
                            .ml(px(metrics.s(1.0)))
                            .px(px(metrics.s(6.0)))
                            .py(px(metrics.s(1.0)))
                            .rounded_full()
                            .bg(solid_background(num_bg))
                            .child(text_el(
                                count.to_string(),
                                TextSpec::new(FONT_BODY, 10.5, FontWeight::SEMIBOLD).scaled(metrics),
                                if active { accent_fg } else { muted },
                            )),
                    )
                    .press_feedback()
                    .into_any_element(),
            );
        }
        let tabs_row = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(metrics.s(6.0)))
            .children(tabs_children);

        let controls = div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(metrics.s(CONTROLS_H)))
            .px(px(metrics.s(PAD_X)))
            .pt(px(metrics.s(13.0)))
            .flex()
            .flex_col()
            .gap(px(metrics.s(11.0)))
            .child(search_row)
            .child(tabs_row)
            .child(
                div()
                    .absolute()
                    .left(px(metrics.s(0.0)))
                    .right(px(metrics.s(0.0)))
                    .bottom(px(metrics.s(0.0)))
                    .h(px(1.0))
                    .bg(divider_color),
            );

        // ----- body --------------------------------------------------------
        let foot = div()
            .flex_none()
            .w_full()
            .h(px(metrics.s(FOOT_H)))
            .px(px(metrics.s(PAD_X)))
            .pt(px(metrics.s(10.0)))
            .rounded_bl(px(foot_radius))
            .rounded_br(px(foot_radius))
            .border_t_1()
            .border_color(divider_color)
            .bg(solid_background(Hsla::from(tokens.color("bg")).opacity(0.22)))
            .child(text_el(
                FOOTER_TEXT,
                TextSpec::new(FONT_BODY, 11.2, FontWeight::NORMAL).scaled(metrics),
                muted,
            ));
        let body_viewport_h = (design_h - HEADER_H - CONTROLS_H - FOOT_H).max(60.0);

        let mut tooltip: Option<AnyElement> = None;
        let body: AnyElement = match (&self.catalog, layout.as_deref()) {
            (None, _) => div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .child(text_el(
                    LOADING_TEXT,
                    TextSpec::new(FONT_BODY, 12.0, FontWeight::NORMAL).scaled(metrics),
                    muted,
                ))
                .into_any_element(),
            (Some(_), Some(layout)) if layout.empty.is_some() => {
                let empty = layout.empty.as_ref().expect("empty state");
                let jump_entity = entity.clone();
                let clear_entity = entity.clone();
                let mut actions: Vec<AnyElement> = Vec::new();
                if let Some(count) = empty.jump_all_count {
                    actions.push(
                        pill_button(
                            "library-empty-all",
                            format!("在全部设备中查看（{count} 款）"),
                            PillButtonVariant::Soft,
                            ButtonSize::Sm,
                            None,
                            false,
                            move |_, _, cx| {
                                jump_entity.update(cx, |view, cx| {
                                    view.tab = LibraryTab::All;
                                    view.body_scroll.offset = 0.0;
                                    view.card_scroll.clear();
                                    view.hover_entry = None;
                                    view.hover_pointer = None;
                                    cx.notify();
                                });
                            },
                            style,
                        )
                        .into_any_element(),
                    );
                }
                if empty.clear_search {
                    actions.push(
                        pill_button(
                            "library-empty-clear",
                            "清空搜索",
                            PillButtonVariant::Dark,
                            ButtonSize::Sm,
                            None,
                            false,
                            move |_, window, cx| {
                                clear_entity.update(cx, |view, cx| view.reset_query(window, cx));
                            },
                            style,
                        )
                        .into_any_element(),
                    );
                }
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(metrics.s(6.0)))
                    .px(px(metrics.s(24.0)))
                    .child(
                        div()
                            .mb(px(metrics.s(8.0)))
                            .size(px(metrics.s(54.0)))
                            .rounded(px(metrics.s(16.0)))
                            .border_1()
                            .border_color(card_line)
                            .bg(solid_background(card_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(line_icon(LineIconName::Search, metrics.s(24.0), muted)),
                    )
                    .child(text_el(
                        "没有找到匹配的设备",
                        TextSpec::new(FONT_BODY, 14.0, FontWeight::BOLD).scaled(metrics),
                        ink,
                    ))
                    .child(
                        div()
                            .max_w(px(metrics.s(460.0)))
                            .text_center()
                            .child(text_el(
                                empty.text.clone(),
                                TextSpec::new(FONT_BODY, 12.0, FontWeight::NORMAL).scaled(metrics),
                                muted,
                            )),
                    )
                    .when(!actions.is_empty(), |el| {
                        el.child(
                            div()
                                .mt(px(metrics.s(8.0)))
                                .flex()
                                .items_center()
                                .gap(px(metrics.s(8.0)))
                                .children(actions),
                        )
                    })
                    .into_any_element()
            }
            (Some(catalog), Some(layout)) => {
                // 外层滚动：ScrollViewState 夹取偏移并显示拇指。
                let body_pad = metrics.s(BODY_PAD_TOP + BODY_PAD_BOTTOM);
                let cards_content_h = if two_columns {
                    layout.content_height
                } else {
                    let total: f32 = layout.cards.iter().map(|card| card.height).sum();
                    total + library::CARD_GAP * layout.cards.len().saturating_sub(1) as f32
                };
                let content_total = metrics.s(cards_content_h) + body_pad;
                self.body_scroll.viewport_height = metrics.s(body_viewport_h);
                self.body_scroll.content_height = content_total.max(metrics.s(body_viewport_h));
                self.body_scroll.clamp_offset();
                let body_offset_design = self.body_scroll.offset / metrics.zoom;

                let ranges: Vec<(usize, usize)> = if two_columns {
                    vec![
                        (0, layout.column_split),
                        (layout.column_split, layout.cards.len()),
                    ]
                } else {
                    vec![(0, layout.cards.len())]
                };
                let mut column_children: Vec<AnyElement> = Vec::with_capacity(ranges.len());
                let mut hovered_entry: Option<usize> = None;
                let card_gap = library::CARD_GAP;
                // 仅渲染视口（含预渲染余量）内的品牌卡：动画逐帧 / 滚动时元素数从 461 行降到 ~30 行。
                let visible_top = body_offset_design - BODY_OVERSCAN;
                let visible_bottom = body_offset_design + body_viewport_h + BODY_OVERSCAN;
                for (col_index, (start, end)) in ranges.into_iter().enumerate() {
                    let mut cards: Vec<AnyElement> = Vec::new();
                    let mut card_top = 0.0f32;
                    let column_height = if two_columns {
                        layout.column_heights[col_index]
                    } else {
                        cards_content_h
                    };
                    for card in &layout.cards[start..end] {
                        let card_bottom = card_top + card.height;
                        if card_bottom >= visible_top && card_top <= visible_bottom {
                            let max_scroll = (card.content_height - card.list_height).max(0.0);
                            let card_offset = self
                                .card_scroll
                                .get(&card.brand)
                                .copied()
                                .unwrap_or(0.0)
                                .clamp(0.0, max_scroll);
                            let rows: Vec<AnyElement> = card
                                .rows
                                .iter()
                                .map(|row| {
                                    let entry = &catalog.entries[row.entry];
                                    let hovered = self.hover_entry == Some(row.entry);
                                    if hovered {
                                        hovered_entry = Some(row.entry);
                                    }
                                    row_element(
                                        row,
                                        entry,
                                        hovered,
                                        &layout.tokens,
                                        &colors,
                                        metrics,
                                        entity.clone(),
                                    )
                                })
                                .collect();
                            cards.push(
                                div()
                                    .absolute()
                                    .left(px(0.0))
                                    .top(px(metrics.s(card_top)))
                                    .w(px(metrics.s(card_w)))
                                    .h(px(metrics.s(card.height)))
                                    .child(card_element(
                                        card,
                                        layout,
                                        &colors,
                                        metrics,
                                        card_offset,
                                        max_scroll,
                                        rows,
                                        entity.clone(),
                                    ))
                                    .into_any_element(),
                            );
                        }
                        card_top = card_bottom + card_gap;
                    }
                    column_children.push(
                        div()
                            .relative()
                            .flex_none()
                            .w(px(metrics.s(card_w)))
                            .h(px(metrics.s(column_height.max(0.0))))
                            .children(cards)
                            .into_any_element(),
                    );
                }

                if let Some(entry_index) = hovered_entry {
                    let entry = &catalog.entries[entry_index];
                    let text = if entry.ids.is_empty() {
                        format!("{} · 协议 {}", entry.link, entry.protocol)
                    } else {
                        format!(
                            "VID:PID {} · {} · 协议 {}",
                            entry.ids.join(" / "),
                            entry.link,
                            entry.protocol
                        )
                    };
                    let max_w = (design_w - 24.0).max(160.0);
                    let raw_w = text.chars().count() as f32 * 6.6 + 20.0;
                    let est_w = raw_w.min(max_w);
                    let lines = (raw_w / max_w).ceil().max(1.0);
                    let est_h = TIP_EST_HEIGHT + (lines - 1.0) * TIP_WRAP_LINE_H;
                    let pointer = self.hover_pointer.unwrap_or_else(|| {
                        let position = window.mouse_position();
                        (f32::from(position.x), f32::from(position.y))
                    });
                    let mouse = (pointer.0 / metrics.zoom, pointer.1 / metrics.zoom);
                    let (left, top) = tooltip_position(mouse, est_w, est_h, design_w, design_h);
                    tooltip = Some(
                        div()
                            .absolute()
                            .left(px(metrics.s(left)))
                            .top(px(metrics.s(top)))
                            .max_w(px(metrics.s(max_w)))
                            .px(px(metrics.s(10.0)))
                            .py(px(metrics.s(5.0)))
                            .rounded(px(metrics.s(8.0)))
                            .border_1()
                            .border_color(card_line_hover)
                            .bg(solid_background(menu_solid))
                            .shadow(vec![
                                BoxShadow::new(
                                    px(0.0),
                                    px(metrics.s(8.0)),
                                    Hsla {
                                        a: 0.35,
                                        ..Hsla::transparent_black()
                                    },
                                )
                                .blur_radius(px(metrics.s(24.0))),
                            ])
                            .child(text_el(
                                text,
                                TextSpec::new(FONT_BODY, 11.0, FontWeight::NORMAL).scaled(metrics),
                                ink,
                            ))
                            .into_any_element(),
                    );
                }

                let content = div()
                    .w_full()
                    .px(px(metrics.s(BODY_PAD_X)))
                    .pt(px(metrics.s(BODY_PAD_TOP)))
                    .pb(px(metrics.s(BODY_PAD_BOTTOM)))
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(metrics.s(COLUMN_GAP)))
                    .children(column_children);

                let scroll = scroll_view(
                    &theme,
                    metrics,
                    self.body_scroll,
                    now_ms(),
                    body_viewport_h,
                    content,
                );
                let body_entity = entity.clone();
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .id("library-body")
                    .on_scroll(move |event, _, cx| {
                        let delta = scroll_delta_px(event.delta);
                        if delta == 0.0 {
                            return;
                        }
                        body_entity.update(cx, |view, cx| {
                            view.body_scroll.scroll_by(delta);
                            view.mark_scrolled();
                            view.hover_entry = None;
                            view.hover_pointer = None;
                            cx.notify();
                        });
                    })
                    .child(scroll)
                    .into_any_element()
            }
            _ => div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .into_any_element(),
        };

        let column = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(controls)
            .child(body)
            .child(foot)
            .children(tooltip);

        let root = window_motion::wrap_panel(
            self.state.read(cx),
            SurfaceId::Library,
            motion
                .panel(window, window_size, LIBRARY_RADIUS)
                .when(tokens.theme().is_light(), |el| {
                    el.border_1().border_color(tokens.color("card-line"))
                })
                .font_family(FONT_BODY)
                .when(tokens.theme().is_light(), |el| {
                    el.bg(tokens.color("bg").opacity(motion.texture_opacity()))
                })
                .child(backdrop)
                .child(motion.group(0, column)),
            &motion,
            metrics,
        )
        .children(label);
        let key_entity = entity.clone();
        root.capture_key_down(move |event, _, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                key_entity.update(cx, |_view, _cx| Self::close_window());
            }
        })
        .into_any_element()
    }
}

/// 卡内滚动一步：`(新偏移, 是否完全消费)`。到达边界时剩余增量交回外层滚动。
pub(crate) fn card_scroll_step(offset: f32, delta: f32, max_scroll: f32) -> (f32, bool) {
    let max_scroll = max_scroll.max(0.0);
    let old = offset.clamp(0.0, max_scroll);
    let next = if delta.is_finite() {
        (old + delta).clamp(0.0, max_scroll)
    } else {
        old
    };
    let consumed = (next - old).abs() + 0.01 >= delta.abs();
    (next, consumed || delta == 0.0)
}

#[derive(Clone, Copy)]
struct CardColors {
    card_bg: Hsla,
    card_soft_bg: Hsla,
    card_line: Hsla,
    ink: Hsla,
    ink2: Hsla,
    ink3: Hsla,
    muted: Hsla,
    accent: Hsla,
    mark_bg: Hsla,
    pal_purple: Hsla,
    pal_cyan: Hsla,
    pal_amber: Hsla,
    amber_text: Hsla,
    thumb: Hsla,
}

fn text_el(text: impl Into<SharedString>, spec: TextSpec, color: Hsla) -> Div {
    let text: SharedString = text.into();
    div()
        .font_family(spec.family)
        .text_size(px(spec.size))
        .font_weight(spec.weight)
        .text_color(color)
        .child(text)
}

fn rich_text(text: &str, tokens: &[String], spec: TextSpec, color: Hsla, mark_bg: Hsla) -> Div {
    let base = div()
        .font_family(spec.family)
        .text_size(px(spec.size))
        .font_weight(spec.weight)
        .text_color(color);
    if tokens.is_empty() {
        return base.child(SharedString::from(text.to_owned()));
    }
    let segments = library::highlight_segments(text, tokens);
    let mut ranges: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
    let mut offset = 0usize;
    for (segment, hit) in &segments {
        if *hit && !segment.is_empty() {
            ranges.push((
                offset..offset + segment.len(),
                HighlightStyle {
                    color: Some(color),
                    background_color: Some(mark_bg),
                    ..Default::default()
                },
            ));
        }
        offset += segment.len();
    }
    if ranges.is_empty() {
        base.child(SharedString::from(text.to_owned()))
    } else {
        base.child(StyledText::new(SharedString::from(text.to_owned())).with_highlights(ranges))
    }
}

fn kind_colors(kind: DeviceKind, colors: &CardColors) -> Hsla {
    match kind {
        DeviceKind::Mouse => colors.accent,
        DeviceKind::Keyboard => colors.pal_purple,
        DeviceKind::Headset => colors.pal_cyan,
        DeviceKind::Gamepad => colors.pal_amber,
    }
}

#[allow(clippy::too_many_arguments)]
fn row_element(
    row: &library::LibraryRow,
    entry: &library::LibraryEntry,
    hovered: bool,
    tokens: &[String],
    colors: &CardColors,
    metrics: Metrics,
    entity: Entity<LibraryView>,
) -> AnyElement {
    let label_spec = TextSpec::new(FONT_BODY, ROW_FONT, FontWeight::NORMAL).scaled(metrics);
    let why_spec = TextSpec::new(FONT_BODY, WHY_FONT, FontWeight::NORMAL).scaled(metrics);
    let kind_color = kind_colors(entry.kind, colors);
    let label = rich_text(
        &entry.label,
        tokens,
        label_spec,
        if hovered { colors.ink } else { colors.ink2 },
        colors.mark_bg,
    );
    let label_box = if row.lines <= 1 {
        div()
            .w_full()
            .h(px(metrics.s(ROW_LINE_H)))
            .line_height(px(metrics.s(ROW_LINE_H)))
            .truncate()
            .child(label)
    } else {
        div()
            .w_full()
            .h(px(metrics.s(ROW_LINE_H * row.lines as f32)))
            .line_height(px(metrics.s(ROW_LINE_H)))
            .overflow_hidden()
            .line_clamp(row.lines)
            .child(label)
    };
    let why = row.why.as_ref().map(|reason| {
        let full = format!("{}{}", reason.prefix(), reason.text());
        div()
            .w_full()
            .h(px(metrics.s(WHY_H)))
            .line_height(px(metrics.s(WHY_H)))
            .truncate()
            .child(rich_text(
                &full,
                tokens,
                why_spec,
                colors.ink3,
                colors.mark_bg,
            ))
    });
    let link_color = match entry.link.as_str() {
        "USB" => colors.amber_text,
        "蓝牙" => colors.accent,
        _ => colors.muted,
    };
    let row_entity = entity.clone();
    let move_entity = entity.clone();
    let entry_index = row.entry;
    div()
        .id(format!("library-row-{entry_index}"))
        .w_full()
        .h(px(metrics.s(row.height)))
        .px(px(metrics.s(ROW_PAD_X)))
        .pt(px(metrics.s(ROW_PAD_Y)))
        .flex()
        .items_start()
        .gap(px(metrics.s(ROW_GAP)))
        .rounded(px(metrics.s(8.0)))
        .when(hovered, |el| el.bg(solid_background(colors.card_bg)))
        .on_hover(move |hovered, window, cx| {
            let hovered = *hovered;
            let position = window.mouse_position();
            let pointer = (f32::from(position.x), f32::from(position.y));
            row_entity.update(cx, |view, cx| {
                let changed = if hovered {
                    let changed = view.hover_entry != Some(entry_index)
                        || view.hover_pointer != Some(pointer);
                    view.hover_entry = Some(entry_index);
                    view.hover_pointer = Some(pointer);
                    changed
                } else if view.hover_entry == Some(entry_index) {
                    view.hover_entry = None;
                    view.hover_pointer = None;
                    true
                } else {
                    false
                };
                if changed {
                    cx.notify();
                }
            });
        })
        .on_mouse_move(move |event, _, cx| {
            let pointer = (
                f32::from(event.position.x),
                f32::from(event.position.y),
            );
            move_entity.update(cx, |view, cx| {
                if view.hover_entry != Some(entry_index) {
                    return;
                }
                let changed = view.hover_pointer.is_none_or(|(x, y)| {
                    (x - pointer.0).abs() > 0.5 || (y - pointer.1).abs() > 0.5
                });
                if changed {
                    view.hover_pointer = Some(pointer);
                    cx.notify();
                }
            });
        })
        .child(
            div()
                .flex_none()
                .size(px(metrics.s(ROW_ICON)))
                .rounded(px(metrics.s(7.0)))
                .bg(solid_background(kind_color.opacity(0.14)))
                .flex()
                .items_center()
                .justify_center()
                .child(device_icon(
                    kind_icon(entry.kind),
                    metrics.s(13.0),
                    kind_color,
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(label_box)
                .children(why),
        )
        .child(
            div()
                .flex_none()
                .mt(px(metrics.s(1.0)))
                .px(px(metrics.s(6.0)))
                .rounded_full()
                .border_1()
                .border_color(match entry.link.as_str() {
                    "USB" | "蓝牙" => link_color.opacity(0.32),
                    _ => colors.card_line,
                })
                .bg(solid_background(match entry.link.as_str() {
                    "USB" => link_color.opacity(0.10),
                    "蓝牙" => link_color.opacity(0.12),
                    _ => colors.card_line.opacity(0.35),
                }))
                .child(text_el(
                    entry.link.clone(),
                    TextSpec::new(FONT_BODY, 9.5, FontWeight::NORMAL).scaled(metrics),
                    link_color,
                )),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn card_element(
    card: &library::LibraryCard,
    layout: &vxe_core::library::LibraryLayout,
    colors: &CardColors,
    metrics: Metrics,
    card_offset: f32,
    max_scroll: f32,
    rows: Vec<AnyElement>,
    entity: Entity<LibraryView>,
) -> AnyElement {
    let head = div()
        .flex_none()
        .w_full()
        .h(px(metrics.s(library::BRAND_HEAD_H)))
        .px(px(metrics.s(11.0)))
        .flex()
        .items_center()
        .gap(px(metrics.s(8.0)))
        .border_b_1()
        .border_color(colors.card_line.opacity(0.5))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .child(rich_text(
                    &card.brand,
                    &layout.tokens,
                    TextSpec::new(FONT_BODY, 12.5, FontWeight::BOLD).scaled(metrics),
                    colors.ink,
                    colors.mark_bg,
                )),
        )
        .child(
            div()
                .flex_none()
                .px(px(metrics.s(7.0)))
                .py(px(metrics.s(1.0)))
                .rounded_full()
                .border_1()
                .border_color(colors.card_line)
                .bg(solid_background(colors.card_soft_bg))
                .child(text_el(
                    card.count_text.clone(),
                    TextSpec::new(FONT_BODY, 10.0, FontWeight::NORMAL).scaled(metrics),
                    colors.muted,
                )),
        );

    let list: AnyElement = if card.clamped {
        let list_entity = entity.clone();
        let brand = card.brand.clone();
        let max_scroll_design = max_scroll;
        let content = div()
            .relative()
            .w_full()
            .top(px(metrics.s(-card_offset)))
            .flex()
            .flex_col()
            .children(rows);
        let viewport = div()
            .id(format!("library-list-{}", card.brand))
            .relative()
            .w_full()
            .h(px(metrics.s(card.list_height)))
            .overflow_hidden()
            .pt(px(metrics.s(library::LIST_PAD_Y)))
            .when(card.expanded, |el| el.pb(px(metrics.s(library::LIST_PAD_Y))))
            .on_scroll(move |event, _, cx| {
                let delta = scroll_delta_px(event.delta);
                if delta == 0.0 {
                    return;
                }
                let delta_design = delta / metrics.zoom;
                let mut consumed_all = false;
                list_entity.update(cx, |view, cx| {
                    let old = view.card_scroll.get(&brand).copied().unwrap_or(0.0);
                    let (next, consumed) = card_scroll_step(old, delta_design, max_scroll_design);
                    if (next - old).abs() > f32::EPSILON {
                        view.card_scroll.insert(brand.clone(), next);
                        view.mark_scrolled();
                        view.hover_entry = None;
                        view.hover_pointer = None;
                        cx.notify();
                    }
                    consumed_all = consumed;
                });
                if consumed_all {
                    cx.stop_propagation();
                }
            })
            .child(content);
        // 细滚动条：内容溢出时固定在右侧。
        let thumb = if max_scroll > 0.01 {
            let track_h = (card.list_height - library::LIST_PAD_Y).max(1.0);
            let content_h = (card.content_height - library::LIST_PAD_Y).max(1.0);
            let thumb_h = (track_h * track_h / content_h).clamp(16.0_f32.min(track_h), track_h);
            let travel = (track_h - thumb_h).max(0.0);
            let thumb_top = travel * (card_offset / max_scroll).clamp(0.0, 1.0);
            Some(
                div()
                    .absolute()
                    .right(px(metrics.s(1.0)))
                    .top(px(metrics.s(library::LIST_PAD_Y + thumb_top)))
                    .w(px(metrics.s(4.0)))
                    .h(px(metrics.s(thumb_h)))
                    .rounded_full()
                    .bg(solid_background(colors.thumb))
                    .into_any_element(),
            )
        } else {
            None
        };
        let expanded = card.expanded;
        let brand = card.brand.clone();
        let label = if expanded {
            "收起".to_owned()
        } else {
            format!("展开全部 {} 项", card.rows.len())
        };
        let icon = if expanded { CHEVRON_UP } else { CHEVRON_DOWN };
        let toggle_entity = entity.clone();
        let hover_bg = colors.card_bg;
        let toggle = div()
            .id(format!("library-card-toggle-{}", card.brand))
            .flex_none()
            .w_full()
            .h(px(metrics.s(library::SCROLL_HINT_H)))
            .px(px(metrics.s(8.0)))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(metrics.s(4.0)))
            .border_t_1()
            .border_color(colors.card_line.opacity(0.35))
            .cursor_pointer()
            .hover(move |el| el.bg(solid_background(hover_bg)))
            .on_click(move |_, _, cx| {
                toggle_entity.update(cx, |view, cx| view.toggle_card(&brand, cx));
            })
            .child(text_el(
                label,
                TextSpec::new(FONT_BODY, HINT_FONT, FontWeight::NORMAL).scaled(metrics),
                colors.ink3,
            ))
            .child(
                svg()
                    .data(icon.as_bytes())
                    .size(px(metrics.s(11.0)))
                    .text_color(colors.muted),
            );
        div()
            .relative()
            .flex_none()
            .w_full()
            .child(viewport)
            .children(thumb)
            .child(toggle)
            .into_any_element()
    } else {
        div()
            .relative()
            .flex_none()
            .w_full()
            .pt(px(metrics.s(library::LIST_PAD_Y)))
            .pb(px(metrics.s(library::LIST_PAD_Y)))
            .flex()
            .flex_col()
            .children(rows)
            .into_any_element()
    };

    div()
        .w_full()
        .h_full()
        .rounded(px(metrics.s(13.0)))
        .border_1()
        .border_color(colors.card_line.opacity(0.75))
        .bg(solid_background(colors.card_soft_bg))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(head)
        .child(list)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_geometry_matches_design_widths() {
        let (two, card_w) = column_geometry(LIBRARY_WIDTH);
        assert!(two);
        assert!((card_w - 404.0).abs() < 0.01, "{card_w}");
        let (two, card_w) = column_geometry(620.0);
        assert!(!two);
        assert!((card_w - 580.0).abs() < 0.01, "{card_w}");
        let (two, card_w) = column_geometry(760.0);
        assert!(two);
        assert!((card_w - 354.0).abs() < 0.01, "{card_w}");
    }

    #[test]
    fn label_capacity_leaves_room_for_icon_and_chips() {
        let (_, card_w) = column_geometry(LIBRARY_WIDTH);
        let capacity = label_capacity_em(card_w);
        assert!((capacity - 24.8).abs() < 0.05, "{capacity}");
        assert!(label_capacity_em(120.0) >= 4.0);
    }

    #[test]
    fn tooltip_anchor_follows_cursor_lower_right_and_clamps_to_window() {
        // 常规位置：光标右下方 +14px。
        assert_eq!(
            tooltip_position((100.0, 120.0), 220.0, TIP_EST_HEIGHT, 860.0, 690.0),
            (100.0 + TIP_OFFSET_X, 120.0 + TIP_OFFSET_Y)
        );
        // 贴近右边缘：向左收敛，右侧保留 8px 留白。
        let (x, y) = tooltip_position((840.0, 120.0), 220.0, TIP_EST_HEIGHT, 860.0, 690.0);
        assert_eq!(x, 860.0 - 220.0 - TIP_MARGIN);
        assert_eq!(y, 120.0 + TIP_OFFSET_Y);
        // 贴近下边缘：向上收敛，底部保留 8px 留白。
        let (x, y) = tooltip_position((100.0, 680.0), 220.0, TIP_EST_HEIGHT, 860.0, 690.0);
        assert_eq!(x, 100.0 + TIP_OFFSET_X);
        assert_eq!(y, 690.0 - TIP_EST_HEIGHT - TIP_MARGIN);
        // 右下角同时收敛。
        let (x, y) = tooltip_position((855.0, 685.0), 300.0, TIP_EST_HEIGHT, 860.0, 690.0);
        assert_eq!(x, 860.0 - 300.0 - TIP_MARGIN);
        assert_eq!(y, 690.0 - TIP_EST_HEIGHT - TIP_MARGIN);
        // 极小窗口下不会越过左上留白，也不会 panic。
        let (x, y) = tooltip_position((0.0, 0.0), 400.0, 90.0, 200.0, 100.0);
        assert_eq!((x, y), (TIP_MARGIN, TIP_MARGIN));
        // 负坐标同样收敛。
        let (x, y) = tooltip_position((-50.0, -20.0), 220.0, TIP_EST_HEIGHT, 860.0, 690.0);
        assert_eq!((x, y), (TIP_MARGIN, TIP_MARGIN));
    }

    #[test]
    fn card_scroll_consumes_inside_and_hands_leftover_to_body() {
        assert_eq!(card_scroll_step(0.0, 30.0, 100.0), (30.0, true));
        assert_eq!(card_scroll_step(30.0, -10.0, 100.0), (20.0, true));
        // At the end only 10 of 30 is consumed, so the event keeps bubbling.
        assert_eq!(card_scroll_step(90.0, 30.0, 100.0), (100.0, false));
        // At the top a further upward step bubbles to the body.
        assert_eq!(card_scroll_step(0.0, -30.0, 100.0), (0.0, false));
        // A card without overflow never consumes the wheel.
        assert_eq!(card_scroll_step(0.0, 30.0, 0.0), (0.0, false));
        assert_eq!(card_scroll_step(5.0, 0.0, 100.0), (5.0, true));
        assert_eq!(card_scroll_step(10.0, f32::NAN, 100.0), (10.0, false));
    }
}
