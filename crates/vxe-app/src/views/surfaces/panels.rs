//! Compact preview and hover cards for the VXE app (Step 6A).
//!
//! Window flags, sizing and placement are handled by `shell.rs`; this view only
//! renders the card content for the physical preview window.
//!
//! Both cards follow the original v3.3.0 design exactly:
//! - preview: `PopupHeader` / `PopupRow` / `PopupFooter`
//!   (44 header, 68 hero with a 52 ring, 20 section, 54 px rows with
//!   6 px gaps, optional "more" line, 33 px footer, 12 px bottom padding);
//! - hover: `TipRow` (8.5 arrow, 32.3 header,
//!   42.5 rows, 3.825 bar).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};
use std::{cell::Cell, rc::Rc};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, Entity, FontWeight, Hsla, ImageSource,
    IntoElement, ObjectFit, Pixels, RenderImage, SharedString, Subscription, Window, div, img, px,
    svg,
};
use serde_json::{Map, Value};
use vxe_core::battery::{BatteryState, DeviceStatus};
use vxe_core::events::ThemeId;
use vxe_core::surface::SurfaceId;
use vxe_core::ui_logic as logic;
use vxe_core::ui_logic::metrics::TOOLTIP_WIDTH;
use vxe_ui::glass;
use vxe_ui::icons::{LineIconName, caption_refresh_icon, device_icon, line_icon};
use vxe_ui::metrics::Metrics;
use vxe_ui::primitives::PressExt;
use vxe_ui::primitives::{
    ControlStyle, OrbTone, PillButtonVariant, RingGaugeSpec, color_mix, icon_button_with_glyph,
    photo_card_orb, ring_gauge, window_texture,
};
use vxe_ui::text::{FONT_BODY, FONT_NUM, TextSpec};
use vxe_ui::veil;
use vxe_ui::{Theme, Tokens};

use crate::shell::shared_wallpaper;
use crate::state::{AppAction, AppState, MainPage};
use crate::views::main::gradient_bg;
use crate::views::minimal_style::{
    band_color, device_band_color, device_icon_of, is_low, pal, status_visual, Pal,
};
use crate::views::window_motion;

pub const POPUP_MAX_ROWS: usize = 4;
pub const TOOLTIP_MAX_ROWS: usize = 6;

const POPUP_RADIUS: f32 = 20.0;
const POPUP_PAD_X: f32 = 18.0;
const POPUP_HEADER_H: f32 = 44.0;
const POPUP_HERO_H: f32 = 68.0;
const POPUP_SECTION_H: f32 = 20.0;
const POPUP_ROW_H: f32 = 54.0;
const POPUP_ROW_GAP: f32 = 6.0;
const POPUP_EMPTY_H: f32 = 72.0;
const POPUP_MORE_H: f32 = 15.0;
const POPUP_FOOTER_H: f32 = 33.0;
const POPUP_FOOTER_GAP: f32 = 7.5;
const POPUP_BOTTOM: f32 = 12.0;

pub(crate) const TOOLTIP_TOP_INSET: f32 = 6.8;
const TOOLTIP_TOP: f32 = TOOLTIP_TOP_INSET;
const TOOLTIP_PAD: f32 = 17.0;
const TOOLTIP_BOTTOM: f32 = 3.4;
const TOOLTIP_HEADER_H: f32 = 32.3;
const TOOLTIP_ROW_H: f32 = 42.5;
const TOOLTIP_CARD_RADIUS: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelMode {
    Preview,
    Hover,
}

/// Settings the two cards read from the store.
#[derive(Clone)]
struct PanelSettings {
    band_colors: logic::BandColors,
    good: i32,
    warn: i32,
    last_refresh: Option<String>,
}

impl PanelSettings {
    fn from_state(app: &AppState) -> Self {
        let band_colors = band_colors_from(app.store.get("band_colors").and_then(Value::as_object));
        Self {
            band_colors,
            good: app.store.good_level(),
            warn: app.store.warn_level(),
            last_refresh: app.last_refresh.clone(),
        }
    }
}

pub struct PanelView {
    state: Entity<AppState>,
    mode: PanelMode,
    texture: Option<Arc<gpui::RenderImage>>,
    baked_theme: Option<ThemeId>,
    baked_size: (u32, u32),
    baked_scale: f32,
    background_revision: Option<u64>,
    anim_ticker: bool,
    anim_spin: bool,
    anim_orbs: bool,
    anim_ripple: bool,
    /// Last laid-out bounds of the popup refresh button (logical window px).
    refresh_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    ripple_ring: Option<Arc<gpui::RenderImage>>,
    _state_observation: Subscription,
}

impl PanelView {
    pub fn new(
        state: Entity<AppState>,
        mode: PanelMode,
        _rows: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let observation = cx.observe(&state, |_view, _state, cx| cx.notify());
        Self {
            state,
            mode,
            texture: None,
            baked_theme: None,
            baked_size: (0, 0),
            baked_scale: 0.0,
            background_revision: None,
            anim_ticker: false,
            anim_spin: false,
            anim_orbs: false,
            anim_ripple: false,
            refresh_bounds: Rc::new(Cell::new(None)),
            ripple_ring: None,
            _state_observation: observation,
        }
    }

    /// Whether the view needs 60 fps frames (orb ripples / header spin / refresh ripple).
    fn anim_wanted(&self) -> bool {
        self.anim_orbs || self.anim_spin || self.anim_ripple
    }

    fn ensure_textures(&mut self, theme: Theme, window: &mut Window, zoom: f32, cx: &gpui::App) {
        let app = self.state.read(cx);
        let viewport = window.viewport_size();
        let width = f32::from(viewport.width).max(1.0);
        let height = f32::from(viewport.height).max(1.0);
        let scale = window.scale_factor();
        let physical_w = (width * scale).round().max(1.0) as u32;
        let card_height = match self.mode {
            PanelMode::Preview => height,
            PanelMode::Hover => (height - TOOLTIP_TOP * zoom).max(1.0),
        };
        let physical_h = (card_height * scale).round().max(1.0) as u32;
        if self.texture.is_some()
            && self.baked_theme == Some(theme.id)
            && self.baked_size == (physical_w, physical_h)
            && self.baked_scale == scale
            && self.background_revision == Some(app.background_revision)
        {
            return;
        }
        if let Some(texture) = app.panel_cache.lookup_view(
            theme.id,
            (width, card_height),
            scale,
            app.background_revision,
        ) {
            self.background_revision = Some(app.background_revision);
            if let Some(old) = self.texture.replace(texture) {
                crate::views::retire_glass_images(window, [old]);
            }
            self.baked_theme = Some(theme.id);
            self.baked_size = (physical_w, physical_h);
            self.baked_scale = scale;
            return;
        }
        let saved = app.load_saved_background();
        let (custom, params) = app.centered_background_layer(saved.as_deref(), theme.is_dark());
        let builtin = custom.is_none().then(shared_wallpaper).flatten();
        let fallback;
        let source = if let Some(source) = custom.or(builtin.as_deref()) {
            source
        } else {
            fallback = crate::views::fallback_wallpaper(theme);
            &fallback
        };
        let texture = glass::bake_window(source, &theme, physical_w, physical_h, scale, params);
        self.background_revision = Some(app.background_revision);
        if let Some(old) = self.texture.replace(texture) {
            crate::views::retire_glass_images(window, [old]);
        }
        self.baked_theme = Some(theme.id);
        self.baked_size = (physical_w, physical_h);
        self.baked_scale = scale;
    }
}


impl PanelView {
    fn render_minimal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let (theme_id, settings, statuses, last_refresh, refresh_started, base_metrics, surface, mode) = {
            let app = self.state.read(cx);
            let base_metrics = match self.mode {
                PanelMode::Preview => {
                    Metrics::surface(SurfaceId::Popup, app.store.popup_scale() as f32)
                }
                PanelMode::Hover => {
                    Metrics::surface(SurfaceId::Tooltip, app.store.tip_scale() as f32)
                }
            };
            let surface = match self.mode {
                PanelMode::Preview => SurfaceId::Popup,
                PanelMode::Hover => SurfaceId::Tooltip,
            };
            (
                app.theme,
                PanelSettings::from_state(app),
                match self.mode {
                    PanelMode::Hover => hover_scoped_statuses(app),
                    PanelMode::Preview => app.statuses.clone(),
                },
                app.last_refresh.clone(),
                app.refresh_started,
                base_metrics,
                surface,
                self.mode,
            )
        };
        let motion = window_motion::frame(self.state.read(cx), surface);
        let metrics = window_motion::metrics(base_metrics, &motion);
        let pal = pal(theme_id);
        let spin_ms = refresh_started.map(|start| start.elapsed().as_secs_f32() * 1000.0);
        let reduce_motion = cx.reduce_motion();
        let spin_active = !reduce_motion && spin_ms.is_some_and(|ms| ms < 1330.0);
        let spin_deg = if reduce_motion {
            0.0
        } else {
            spin_ms
                .map(vxe_ui::motion::refresh_spin_rotation)
                .unwrap_or(0.0)
        };
        self.anim_orbs = false;
        self.anim_spin = spin_active;
        self.anim_ripple = false;
        let card = match mode {
            PanelMode::Preview => minimal_preview_card(
                &statuses,
                &settings,
                pal,
                metrics,
                spin_active,
                spin_deg,
            ),
            PanelMode::Hover => {
                minimal_hover_card(&statuses, &settings, last_refresh.as_deref(), pal, metrics)
            }
        };
        if self.anim_spin {
            window.request_animation_frame();
        }
        window_motion::wrap(card, &motion, metrics)
    }
}

fn min_txt(
    text: impl Into<SharedString>,
    size: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    div()
        .flex_none()
        .font_family(FONT_BODY)
        .text_size(px(metrics.s(size)))
        .line_height(px(metrics.s(size) * 1.25))
        .font_weight(weight)
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}

fn min_num(
    text: impl Into<SharedString>,
    size: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    div()
        .flex_none()
        .font_family(FONT_NUM)
        .text_size(px(metrics.s(size)))
        .line_height(px(metrics.s(size) * 1.15))
        .font_weight(weight)
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}

fn min_icon_btn(
    id: &'static str,
    icon: LineIconName,
    glyph_design: f32,
    pal: Pal,
    metrics: Metrics,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex_none()
        .size(px(metrics.s(26.0)))
        .rounded(px(metrics.s(7.0)))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(pal.hover))
        .on_click(on_click)
        .child(line_icon(icon, metrics.s(glyph_design), pal.ink2))
        .into_any_element()
}

fn level_of_status(status: &DeviceStatus) -> Option<f32> {
    let mapped = to_logic(status);
    logic::level_of(&mapped).level.map(|value| value as f32)
}

fn min_dot(color: Hsla, metrics: Metrics) -> Div {
    div()
        .flex_none()
        .size(px(metrics.s(5.0)))
        .rounded_full()
        .bg(color)
}

fn minimal_status_line(status: &DeviceStatus, pal: Pal, metrics: Metrics) -> Div {
    let (color, label, _) = status_visual(status, pal);
    div()
        .flex()
        .items_center()
        .gap(px(metrics.s(5.0)))
        .child(min_dot(color, metrics))
        .child(min_txt(label, 11.5, FontWeight::NORMAL, pal.ink3, metrics))
}

fn minimal_preview_card(
    statuses: &[DeviceStatus],
    settings: &PanelSettings,
    pal: Pal,
    metrics: Metrics,
    spin_active: bool,
    spin_deg: f32,
) -> Div {
    let shown = connected_first(statuses.to_vec());
    let visible: Vec<&DeviceStatus> = shown.iter().take(POPUP_MAX_ROWS).collect();
    let more = shown.len().saturating_sub(visible.len());
    let summary = summary_figures(statuses);
    let avg = summary.avg;
    let avg_color = band_color(Some(avg as f32), settings.good, settings.warn, pal);
    let avg_fill = (avg as f32 / 100.0).clamp(0.0, 1.0);
    let min_color = band_color(
        summary.min.map(|value| value as f32),
        settings.good,
        settings.warn,
        pal,
    );
    let min_low = is_low(
        summary.min.map(|value| value as f32),
        settings.good,
        settings.warn,
    );
    let min_text = logic::percent(summary.min);

    let mut rows = div().flex_none().flex().flex_col();
    if visible.is_empty() {
        rows = rows.child(
            div()
                .h(px(metrics.s(72.0)))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(metrics.s(6.0)))
                .child(min_txt(
                    "还没有添加设备",
                    12.0,
                    FontWeight::SEMIBOLD,
                    pal.ink,
                    metrics,
                ))
                .child(min_txt(
                    "点下面的「添加设备」开始",
                    11.0,
                    FontWeight::NORMAL,
                    pal.ink3,
                    metrics,
                )),
        );
    } else {
        let count = visible.len();
        for (index, status) in visible.iter().enumerate() {
            let level = level_of_status(status);
            let device_colors = band_colors_from(Some(&status.colors));
            let band = device_band_color(
                level,
                settings.good,
                settings.warn,
                &settings.band_colors,
                &device_colors,
                pal,
            );
            let low = is_low(level, settings.good, settings.warn);
            let (_, _, charging) = status_visual(status, pal);
            let name = if status.label.is_empty() {
                status.id.clone()
            } else {
                logic::display_label(&status.label)
            };
            let fill = level.map_or(0.0, |value| (value / 100.0).clamp(0.0, 1.0));
            let pct = level.map_or_else(
                || "--".to_owned(),
                |value| format!("{}", value.round() as i64),
            );
            let mut pct_row = div().flex().items_baseline().gap(px(metrics.s(1.0)));
            if charging {
                pct_row = pct_row.child(
                    div().flex_none().mr(px(metrics.s(2.0))).child(line_icon(
                        LineIconName::Bolt,
                        metrics.s(9.0),
                        pal.good,
                    )),
                );
            }
            pct_row = pct_row
                .child(min_num(
                    pct,
                    14.5,
                    FontWeight::BOLD,
                    if low { band } else { pal.ink },
                    metrics,
                ))
                .when_some(level, |el, _| {
                    el.child(min_txt("%", 10.5, FontWeight::SEMIBOLD, pal.ink3, metrics))
                });
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(metrics.s(10.0)))
                    .h(px(metrics.s(54.0)))
                    .when(index + 1 < count, |el| {
                        el.border_b_1().border_color(pal.line)
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(px(metrics.s(30.0)))
                            .rounded(px(metrics.s(8.0)))
                            .bg(pal.surface2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(device_icon(
                                device_icon_of(status),
                                metrics.s(16.0),
                                pal.ink2,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                min_txt(name, 13.0, FontWeight::SEMIBOLD, pal.ink, metrics)
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .truncate(),
                            )
                            .child(
                                div()
                                    .mt(px(metrics.s(2.0)))
                                    .child(minimal_status_line(status, pal, metrics)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .items_end()
                            .child(pct_row)
                            .child(
                                div()
                                    .mt(px(metrics.s(5.0)))
                                    .w(px(metrics.s(54.0)))
                                    .h(px(metrics.s(3.0)))
                                    .rounded(px(metrics.s(2.0)))
                                    .bg(pal.surface2)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(fill))
                                            .rounded(px(metrics.s(2.0)))
                                            .bg(band),
                                    ),
                            ),
                    ),
            );
        }
    }

    div()
        .relative()
        .size_full()
        .p(px(metrics.s(12.0)))
        .pb(px(metrics.s(10.0)))
        .rounded(px(metrics.s(14.0)))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.line)
        .overflow_hidden()
        .font_family(FONT_BODY)
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .h(px(metrics.s(26.0)))
                .flex()
                .items_center()
                .justify_between()
                .child(min_txt("VXE", 11.5, FontWeight::BOLD, pal.ink3, metrics))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(metrics.s(2.0)))
                        .child(
                            div()
                                .id("min-panel-refresh")
                                .flex_none()
                                .size(px(metrics.s(26.0)))
                                .rounded(px(metrics.s(7.0)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover))
                                .on_click(|_, _, _| {
                                    crate::state::send_global_action(AppAction::RefreshNow)
                                })
                                .child(caption_refresh_icon(
                                    metrics.s(15.0),
                                    metrics.s(1.5),
                                    if spin_active { pal.accent } else { pal.ink2 },
                                    spin_deg,
                                )),
                        )
                        .child(min_icon_btn(
                            "min-panel-close",
                            LineIconName::Close,
                            12.0,
                            pal,
                            metrics,
                            |_, _, _| {
                                crate::state::send_global_action(AppAction::Hide(SurfaceId::Popup))
                            },
                        )),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_end()
                .justify_between()
                .pt(px(metrics.s(6.0)))
                .pb(px(metrics.s(8.0)))
                .border_b_1()
                .border_color(pal.line)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(min_txt(
                            "平均电量",
                            11.5,
                            FontWeight::NORMAL,
                            pal.ink3,
                            metrics,
                        ))
                        .child(
                            div()
                                .mt(px(metrics.s(3.0)))
                                .flex()
                                .items_baseline()
                                .gap(px(metrics.s(2.0)))
                                .child(min_num(
                                    format!("{avg}"),
                                    32.0,
                                    FontWeight::BOLD,
                                    pal.ink,
                                    metrics,
                                ))
                                .child(min_txt(
                                    "%",
                                    16.0,
                                    FontWeight::SEMIBOLD,
                                    pal.ink3,
                                    metrics,
                                )),
                        )
                        .child(
                            div()
                                .mt(px(metrics.s(6.0)))
                                .w(px(metrics.s(168.0)))
                                .h(px(metrics.s(4.0)))
                                .rounded(px(metrics.s(2.0)))
                                .bg(pal.surface2)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(avg_fill))
                                        .rounded(px(metrics.s(2.0)))
                                        .bg(avg_color),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(metrics.s(7.0)))
                        .pb(px(metrics.s(2.0)))
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .child(min_txt("在线", 12.0, FontWeight::NORMAL, pal.ink3, metrics))
                                .child(div().ml(px(metrics.s(5.0))).child(min_num(
                                    format!("{} / {}", summary.online, summary.total),
                                    12.5,
                                    FontWeight::SEMIBOLD,
                                    pal.ink,
                                    metrics,
                                ))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .child(min_txt("最低", 12.0, FontWeight::NORMAL, pal.ink3, metrics))
                                .child(div().ml(px(metrics.s(5.0))).child(min_num(
                                    min_text,
                                    12.5,
                                    FontWeight::SEMIBOLD,
                                    if min_low { min_color } else { pal.ink },
                                    metrics,
                                ))),
                        ),
                ),
        )
        .child(
            div()
                .flex_none()
                .mt(px(metrics.s(8.0)))
                .mb(px(metrics.s(2.0)))
                .flex()
                .items_center()
                .justify_between()
                .child(min_txt("设备", 12.0, FontWeight::SEMIBOLD, pal.ink3, metrics))
                .child(min_txt(
                    format!("{} 台", shown.len()),
                    12.0,
                    FontWeight::NORMAL,
                    pal.ink3,
                    metrics,
                )),
        )
        .child(rows)
        .when(more > 0, |el| {
            el.child(
                div()
                    .flex_none()
                    .h(px(metrics.s(22.0)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(min_txt(
                        format!("还有 {more} 台设备"),
                        11.5,
                        FontWeight::NORMAL,
                        pal.ink3,
                        metrics,
                    )),
            )
        })
        .child(
            div()
                .mt_auto()
                .flex()
                .gap(px(metrics.s(8.0)))
                .child(
                    div()
                        .id("min-panel-add")
                        .flex_1()
                        .h(px(metrics.s(34.0)))
                        .rounded(px(metrics.s(8.0)))
                        .border_1()
                        .border_color(pal.line)
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(metrics.s(5.0)))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.hover))
                        .on_click(|_, _, _| {
                            crate::state::send_global_action(AppAction::Hide(SurfaceId::Popup));
                            crate::state::send_global_action(AppAction::OpenAdd);
                        })
                        .child(line_icon(LineIconName::Plus, metrics.s(10.0), pal.ink))
                        .child(min_txt("添加设备", 13.0, FontWeight::SEMIBOLD, pal.ink, metrics)),
                )
                .child(
                    div()
                        .id("min-panel-open")
                        .flex_1()
                        .h(px(metrics.s(34.0)))
                        .rounded(px(metrics.s(8.0)))
                        .bg(pal.accent)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.opacity(0.88))
                        .on_click(|_, _, _| {
                            crate::state::send_global_action(AppAction::Hide(SurfaceId::Popup));
                            crate::state::send_global_action(AppAction::OpenMain(Some(
                                crate::state::MainPage::Summary,
                            )));
                        })
                        .child(min_txt(
                            "打开面板",
                            13.0,
                            FontWeight::SEMIBOLD,
                            pal.on_accent,
                            metrics,
                        )),
                ),
        )
}

/// 极简悬停卡。布局高度（10 顶 + 18 头 + 每行 33 + 14 底 + 1px 边框 ×2）
/// 与 `vxe_core::ui_logic::metrics::minimal_tooltip_design_height` 一一对应，
/// 窗口按它定高；改动行高或内边距时两边要一起改。
fn minimal_hover_card(
    statuses: &[DeviceStatus],
    settings: &PanelSettings,
    last_refresh: Option<&str>,
    pal: Pal,
    metrics: Metrics,
) -> Div {
    let shown = hover_statuses(statuses);
    let visible: Vec<&DeviceStatus> = shown.iter().take(TOOLTIP_MAX_ROWS).collect();
    let mut body = div()
        .size_full()
        .rounded(px(metrics.s(10.0)))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.line)
        .overflow_hidden()
        .font_family(FONT_BODY)
        .p(px(metrics.s(14.0)))
        .pt(px(metrics.s(10.0)))
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .h(px(metrics.s(18.0)))
                .flex()
                .items_center()
                .justify_between()
                .child(min_txt("VXE", 10.5, FontWeight::NORMAL, pal.ink3, metrics))
                .child(min_txt(
                    format!("刷新 {}", last_refresh.unwrap_or("--:--")),
                    10.5,
                    FontWeight::NORMAL,
                    pal.ink3,
                    metrics,
                )),
        );
    if visible.is_empty() {
        return body.child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .child(min_txt(
                    hover_empty_text(statuses),
                    11.5,
                    FontWeight::NORMAL,
                    pal.ink3,
                    metrics,
                )),
        );
    }
    for status in visible {
        let level = level_of_status(status);
        let device_colors = band_colors_from(Some(&status.colors));
        let band = device_band_color(
            level,
            settings.good,
            settings.warn,
            &settings.band_colors,
            &device_colors,
            pal,
        );
        let low = is_low(level, settings.good, settings.warn);
        let (_, label, charging) = status_visual(status, pal);
        let name = if status.label.is_empty() {
            status.id.clone()
        } else {
            logic::display_label(&status.label)
        };
        let fill = level.map_or(0.0, |value| (value / 100.0).clamp(0.0, 1.0));
        let pct = level.map_or_else(
            || "--".to_owned(),
            |value| format!("{}%", value.round() as i64),
        );
        let mut pct_el = div().ml_auto().flex().items_center().gap(px(metrics.s(1.0)));
        if charging {
            pct_el = pct_el.child(line_icon(LineIconName::Bolt, metrics.s(8.0), pal.good));
        }
        pct_el = pct_el.child(min_num(
            pct,
            12.0,
            FontWeight::BOLD,
            if low { band } else { pal.ink },
            metrics,
        ));
        body = body.child(
            div()
                .flex_none()
                .pt(px(metrics.s(8.0)))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(metrics.s(5.0)))
                        .child(
                            min_txt(name, 12.0, FontWeight::SEMIBOLD, pal.ink, metrics)
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .truncate(),
                        )
                        .child(min_txt(label, 11.0, FontWeight::NORMAL, pal.ink3, metrics))
                        .child(pct_el),
                )
                .child(
                    div()
                        .mt(px(metrics.s(7.0)))
                        .w_full()
                        .h(px(metrics.s(3.0)))
                        .rounded(px(metrics.s(2.0)))
                        .bg(pal.surface2)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(fill))
                                .rounded(px(metrics.s(2.0)))
                                .bg(band),
                        ),
                ),
        );
    }
    body
}

impl Render for PanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let minimal = {
            let app = self.state.read(cx);
            let minimal = crate::views::minimal_style::is_minimal(&app.store);
            crate::views::minimal_style::sync_button_motion(minimal);
            minimal
        };
        if minimal {
            return self.render_minimal(window, cx);
        }
        let (
            theme,
            settings,
            statuses,
            refresh_started,
            base_metrics,
            refreshing,
            refresh_age,
            refresh_finish_age,
        ) = {
            let app = self.state.read(cx);
            let (refreshing, refresh_age, refresh_finish_age) =
                app.refresh_clock(Instant::now());
            (
                Theme::from_id(app.theme),
                PanelSettings::from_state(app),
                match self.mode {
                    PanelMode::Hover => hover_scoped_statuses(app),
                    PanelMode::Preview => app.statuses.clone(),
                },
                app.refresh_started,
                match self.mode {
                    PanelMode::Preview => {
                        Metrics::surface(SurfaceId::Popup, app.store.popup_scale() as f32)
                    }
                    PanelMode::Hover => {
                        Metrics::surface(SurfaceId::Tooltip, app.store.tip_scale() as f32)
                    }
                },
                refreshing,
                refresh_age,
                refresh_finish_age,
            )
        };
        self.ensure_textures(theme, window, base_metrics.zoom, cx);
        let viewport = window.viewport_size();
        let window_size = (f32::from(viewport.width), f32::from(viewport.height));
        let tokens = theme.tokens;
        let reduce_motion = cx.reduce_motion();
        let refresh_fx = veil::refresh_fx(
            refreshing,
            refresh_age,
            refresh_finish_age,
            reduce_motion,
        );
        let bump_w = refresh_fx.bump_weight();
        let spin_ms = refresh_started.map(|start| start.elapsed().as_secs_f32() * 1000.0);
        let spin_active = !reduce_motion && spin_ms.is_some_and(|ms| ms < 1330.0);
        let spin_deg = if reduce_motion {
            0.0
        } else {
            spin_ms
                .map(vxe_ui::motion::refresh_spin_rotation)
                .unwrap_or(0.0)
        };
        self.anim_orbs = self.mode == PanelMode::Preview;
        self.anim_spin = spin_active;
        self.anim_ripple = refresh_fx.active;
        if self.anim_ripple || self.anim_spin {
            window.request_animation_frame();
        }
        if !self.anim_ticker {
            self.anim_ticker = true;
            cx.spawn_in(window, async move |weak, cx| {
                loop {
                    let Some(entity) = weak.upgrade() else {
                        break;
                    };
                    let visible = cx.update(|window, _| window.is_visible()).unwrap_or(false);
                    // The tooltip window never activates; poll the global refresh
                    // clock so its ripple starts without waiting for a state-triggered draw.
                    let wanted = cx
                        .update(|_, app| {
                            let view = entity.read(app);
                            if view.anim_wanted() {
                                return true;
                            }
                            let (refreshing, age, finish) =
                                view.state.read(app).refresh_clock(Instant::now());
                            veil::refresh_fx(refreshing, age, finish, false).active
                        })
                        .unwrap_or(false);
                    if visible && wanted {
                        cx.update(|window, app| {
                            entity.update(app, |_, cx| cx.notify());
                            window.refresh();
                        })
                        .ok();
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                    } else {
                        cx.background_executor()
                            .timer(Duration::from_millis(60))
                            .await;
                    }
                }
            })
            .detach();
        }

        let surface = match self.mode {
            PanelMode::Preview => SurfaceId::Popup,
            PanelMode::Hover => SurfaceId::Tooltip,
        };
        let motion = window_motion::frame(self.state.read(cx), surface);
        let metrics = window_motion::metrics(base_metrics, &motion);
        let style = ControlStyle::new(theme, metrics);
        let texture = self.texture.clone();
        let ripple_image = (!reduce_motion && refresh_fx.active)
            .then(|| self.ripple_ring.get_or_insert_with(veil::ripple_ring_texture).clone());

        window_motion::wrap(
            match self.mode {
                PanelMode::Preview => {
                    let origin = popup_refresh_origin(self.refresh_bounds.get(), window_size, metrics);
                    let ripple = ripple_image.map(|image| {
                        veil::ripple_layer(
                            origin,
                            metrics.zoom,
                            refresh_fx.rings,
                            image,
                            metrics.s(POPUP_RADIUS),
                        )
                    });
                    preview_root(
                        texture,
                        preview_card(
                            &statuses,
                            theme,
                            tokens,
                            metrics,
                            style,
                            &settings,
                            &self.state,
                            spin_active,
                            spin_deg,
                            self.refresh_bounds.clone(),
                            bump_w,
                        )
                        .into_any_element(),
                        tokens,
                        metrics,
                        window_size,
                        ripple,
                    )
                    .into_any_element()
                }
                PanelMode::Hover => {
                    let origin = hover_refresh_origin(window_size, metrics);
                    let ripple = ripple_image.map(|image| {
                        let local = (origin.0, origin.1 - metrics.s(TOOLTIP_TOP));
                        veil::ripple_layer(
                            local,
                            metrics.zoom,
                            refresh_fx.rings,
                            image,
                            metrics.s(TOOLTIP_CARD_RADIUS),
                        )
                    });
                    hover_root(
                        texture,
                        hover_card(&statuses, tokens, metrics, &settings, bump_w)
                            .into_any_element(),
                        tokens,
                        metrics,
                        window_size,
                        ripple,
                    )
                    .into_any_element()
                }
            },
            &motion,
            metrics,
        )
    }
}

fn popup_refresh_origin(
    bounds: Option<Bounds<Pixels>>,
    window_size: (f32, f32),
    metrics: Metrics,
) -> (f32, f32) {
    bounds.map_or(
        (
            window_size.0 - metrics.s(POPUP_PAD_X + 33.0 + 3.0 + 16.5),
            metrics.s(8.25 + 16.5),
        ),
        |b| {
            (
                f32::from(b.origin.x + b.size.width / 2.0),
                f32::from(b.origin.y + b.size.height / 2.0),
            )
        },
    )
}

fn hover_refresh_origin(window_size: (f32, f32), metrics: Metrics) -> (f32, f32) {
    (
        window_size.0 - metrics.s(TOOLTIP_PAD),
        metrics.s(TOOLTIP_TOP + TOOLTIP_HEADER_H * 0.5),
    )
}

fn preview_root(
    texture: Option<std::sync::Arc<gpui::RenderImage>>,
    content: gpui::AnyElement,
    tokens: &'static Tokens,
    metrics: Metrics,
    window_size: (f32, f32),
    ripple: Option<Div>,
) -> impl IntoElement {
    let mut root = div()
        .relative()
        .size_full()
        .overflow_hidden()
        .rounded(px(metrics.s(POPUP_RADIUS)))
        .when(tokens.theme().is_light(), |el| {
            el.border_1().border_color(tokens.color("card-line"))
        })
        .font_family(FONT_BODY)
        .when(texture.is_none() || tokens.theme().is_light(), |el| {
            el.bg(tokens.color("bg"))
        });
    if let Some(texture) = texture {
        root = root.child(window_texture(texture, window_size, POPUP_RADIUS, metrics));
    }
    root.child(div().relative().size_full().child(content))
        .when_some(ripple, |el, layer| el.child(layer))
}

fn hover_root(
    texture: Option<std::sync::Arc<gpui::RenderImage>>,
    content: gpui::AnyElement,
    tokens: &'static Tokens,
    metrics: Metrics,
    window_size: (f32, f32),
    ripple: Option<Div>,
) -> impl IntoElement {
    let card_line = tokens.color("card-line");
    let card = tokens.color("card");
    let arrow = arrow_svg(card_line, card);
    let mut card_body = div()
        .relative()
        .w_full()
        .h_full()
        .overflow_hidden()
        .rounded(px(metrics.s(TOOLTIP_CARD_RADIUS)))
        .when(tokens.theme().is_light(), |el| {
            el.border_1().border_color(card_line)
        })
        .when(texture.is_none() || tokens.theme().is_light(), |el| {
            el.bg(tokens.color("bg"))
        });
    if let Some(texture) = texture {
        let card_size = (
            window_size.0,
            (window_size.1 - metrics.s(TOOLTIP_TOP)).max(1.0),
        );
        card_body = card_body.child(window_texture(
            texture,
            card_size,
            TOOLTIP_CARD_RADIUS,
            metrics,
        ));
    }
    let mut root = div()
        .relative()
        .size_full()
        .font_family(FONT_BODY)
        .child(
            svg()
                .data(arrow.as_bytes())
                .absolute()
                .left(px(metrics.s(TOOLTIP_WIDTH as f32 / 2.0 - 7.0)))
                .top(px(metrics.s(TOOLTIP_TOP - 7.0)))
                .size(px(metrics.s(14.0))),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(metrics.s(TOOLTIP_TOP)))
                .bottom_0()
                .child(card_body),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .pt(px(metrics.s(TOOLTIP_TOP)))
                .child(content),
        );
    if let Some(layer) = ripple {
        root = root.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(metrics.s(TOOLTIP_TOP)))
                .bottom_0()
                .rounded(px(metrics.s(TOOLTIP_CARD_RADIUS)))
                .overflow_hidden()
                .child(layer),
        );
    }
    root
}

fn arrow_svg(card_line: gpui::Rgba, card: gpui::Rgba) -> String {
    let color = |c: gpui::Rgba| {
        format!(
            "rgba({},{},{},{})",
            (c.r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (c.g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (c.b.clamp(0.0, 1.0) * 255.0).round() as u8,
            c.a.clamp(0.0, 1.0)
        )
    };
    format!(
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 14 14">"#,
            r##"<polygon points="7,0 14,7 7,14 0,7" fill="{}"/>"##,
            r##"<polygon points="7,1.4 12.6,7 7,12.6 1.4,7" fill="{}"/>"##,
            r#"</svg>"#
        ),
        color(card_line),
        color(card)
    )
}

#[allow(clippy::too_many_arguments)]
fn preview_card(
    statuses: &[DeviceStatus],
    theme: Theme,
    tokens: &'static Tokens,
    metrics: Metrics,
    style: ControlStyle,
    settings: &PanelSettings,
    state: &Entity<AppState>,
    spin_active: bool,
    spin_deg: f32,
    refresh_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    bump_w: f32,
) -> impl IntoElement {
    let shown = connected_first(statuses.to_vec());
    let visible: Vec<&DeviceStatus> = shown.iter().take(POPUP_MAX_ROWS).collect();
    let more = shown.len().saturating_sub(visible.len());
    let summary = summary_figures(statuses);
    let ink: Hsla = tokens.ink().into();
    let ink2: Hsla = tokens.ink2().into();
    let ink3: Hsla = tokens.ink3().into();

    let hero_color: Hsla = if summary.total == 0 {
        tokens.color("faint").into()
    } else {
        band_token(
            tokens,
            logic::band_of(
                Some(summary.avg as f64),
                good_f64(settings),
                warn_f64(settings),
            ),
        )
        .into()
    };
    let tone = if summary.total == 0 {
        OrbTone::None
    } else {
        match logic::band_of(
            Some(summary.avg as f64),
            good_f64(settings),
            warn_f64(settings),
        ) {
            logic::BatteryBand::Good => OrbTone::Good,
            logic::BatteryBand::Mid => OrbTone::Mid,
            logic::BatteryBand::Low => OrbTone::Low,
        }
    };
    let online_dot: Hsla = if summary.online > 0 {
        tokens.color("good").into()
    } else {
        tokens.color("gray").into()
    };
    let min_dot: Hsla = match summary.min {
        Some(min) => band_token(
            tokens,
            logic::band_of(Some(min), good_f64(settings), warn_f64(settings)),
        )
        .into(),
        None => tokens.color("gray").into(),
    };
    let track: Hsla = tokens.color("track").into();

    let rows: Vec<gpui::AnyElement> = visible
        .iter()
        .map(|status| {
            preview_row(status, theme, tokens, metrics, settings, bump_w).into_any_element()
        })
        .collect();

    let mut rows_body = div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(metrics.s(POPUP_ROW_GAP)))
        .children(rows);
    if visible.is_empty() {
        rows_body = rows_body.child(
            div()
                .id("panel-empty")
                .h(px(metrics.s(POPUP_EMPTY_H)))
                .px(px(metrics.s(13.5)))
                .rounded(px(metrics.s(14.0)))
                .border_1()
                .border_color(tokens.color("card-line"))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(metrics.s(7.5)))
                .child(txt(
                    "还没有添加设备",
                    TextSpec::new(FONT_BODY, 11.25, FontWeight::BOLD).scaled(metrics),
                    ink,
                ))
                .child(txt(
                    "点下面的「添加设备」开始",
                    TextSpec::new(FONT_BODY, 9.75, FontWeight::NORMAL).scaled(metrics),
                    ink3,
                )),
        );
    }

    let more_row = (more > 0).then(|| {
        div()
            .id("panel-more")
            .flex_none()
            .w_full()
            .h(px(metrics.s(POPUP_MORE_H)))
            .flex()
            .items_center()
            .justify_center()
            .child(txt(
                format!("还有 {more} 台设备"),
                TextSpec::new(FONT_BODY, 9.75, FontWeight::NORMAL).scaled(metrics),
                ink3,
            ))
    });

    let state_add_footer = state.clone();
    let state_open_footer = state.clone();
    let refresh_bounds_prepaint = refresh_bounds;

    div()
        .size_full()
        .flex()
        .flex_col()
        .pb(px(metrics.s(POPUP_BOTTOM)))
        // Header: 44 with an 18 px title and two 33 px ghost buttons.
        .child(
            div()
                .relative()
                .flex_none()
                .h(px(metrics.s(POPUP_HEADER_H)))
                .mx(px(metrics.s(POPUP_PAD_X)))
                .child(
                    div()
                        .absolute()
                        .top(px(metrics.s(9.0)))
                        .left_0()
                        .h(px(metrics.s(33.0)))
                        .flex()
                        .items_center()
                        .child(txt(
                            "VXE",
                            TextSpec::new(FONT_BODY, 18.0, FontWeight::BOLD).scaled(metrics),
                            ink,
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(metrics.s(9.0)))
                        .right_0()
                        .flex()
                        .items_center()
                        .gap(px(metrics.s(3.0)))
                        .child(
                            div()
                                .flex_none()
                                .on_children_prepainted(move |bounds, _, _| {
                                    if let Some(bounds) = bounds.first() {
                                        refresh_bounds_prepaint.set(Some(*bounds));
                                    }
                                })
                                .child(icon_button_with_glyph(
                                    "panel-refresh",
                                    33,
                                    PillButtonVariant::Soft,
                                    false,
                                    move |color| {
                                        vxe_ui::icons::refresh_icon_with_stroke(
                                            metrics.s(17.0),
                                            metrics.s(1.3),
                                            color,
                                            if spin_active { spin_deg } else { 0.0 },
                                        )
                                        .into_any_element()
                                    },
                                    |_, _, _| {
                                        crate::state::send_global_action(AppAction::RefreshNow)
                                    },
                                    style,
                                )),
                        )
                        .child(icon_button_with_glyph(
                            "panel-close",
                            33,
                            PillButtonVariant::Soft,
                            false,
                            move |color| {
                                line_icon(LineIconName::Close, metrics.s(9.0), color)
                                    .into_any_element()
                            },
                            |_, _, _| {
                                crate::state::send_global_action(AppAction::Hide(SurfaceId::Popup))
                            },
                            style,
                        )),
                ),
        )
        // Hero: 68 px（压缩自 102），ring at (12, 8) 52 px，readout 在 x 78，stats 右对齐容器右缘。
        .child(
            div()
                .relative()
                .flex_none()
                .h(px(metrics.s(POPUP_HERO_H)))
                .mx(px(metrics.s(POPUP_PAD_X)))
                .child(
                    div()
                        .absolute()
                        .top(px(metrics.s(8.0)))
                        .left(px(metrics.s(12.0)))
                        .size(px(metrics.s(52.0)))
                        .child(ring_gauge(
                            &theme,
                            metrics,
                            Some(summary.avg as f32),
                            hero_color,
                            track,
                            RingGaugeSpec {
                                size: 52.0,
                                thickness: 4.2,
                                show_text: false,
                                ..Default::default()
                            },
                        ))
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(photo_card_orb(
                                    &theme,
                                    metrics,
                                    tone,
                                    hero_color,
                                    metrics.s(24.0),
                                    vxe_ui::motion::orb_clock_ms(),
                                )),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(metrics.s(14.0)))
                        .left(px(metrics.s(78.0)))
                        .flex()
                        .items_baseline()
                        .gap(px(metrics.s(2.5)))
                        .child(txt(
                            summary.avg.to_string(),
                            TextSpec::new(FONT_NUM, 22.0, FontWeight::BOLD).scaled(metrics),
                            ink,
                        ))
                        .child(txt(
                            "%",
                            TextSpec::new(FONT_NUM, 10.25, FontWeight::BOLD).scaled(metrics),
                            hero_color,
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(metrics.s(42.0)))
                        .left(px(metrics.s(78.0)))
                        .whitespace_nowrap()
                        .child(txt(
                            format!("{} / {} 台设备在线", summary.online, summary.total),
                            TextSpec::new(FONT_BODY, 9.75, FontWeight::NORMAL).scaled(metrics),
                            ink2,
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(metrics.s(15.0)))
                        .right(px(metrics.s(10.0)))
                        .w(px(metrics.s(110.0)))
                        .flex()
                        .flex_col()
                        .gap(px(metrics.s(7.0)))
                        .child(hero_stat_row(
                            metrics,
                            online_dot,
                            "在线设备",
                            format!("{} 台", summary.online),
                            ink2,
                            ink,
                        ))
                        .child(hero_stat_row(
                            metrics,
                            min_dot,
                            "最低电量",
                            percent_text(summary.min),
                            ink2,
                            ink,
                        )),
                ),
        )
        // 设备
        .child(
            div()
                .flex_none()
                .h(px(metrics.s(POPUP_SECTION_H)))
                .px(px(metrics.s(POPUP_PAD_X)))
                .flex()
                .items_center()
                .justify_between()
                .child(txt(
                    "设备",
                    TextSpec::new(FONT_BODY, 11.25, FontWeight::BOLD).scaled(metrics),
                    ink,
                )),
        )
        .child(
            div()
                .flex_none()
                .mx(px(metrics.s(POPUP_PAD_X)))
                .mb(px(metrics.s(POPUP_ROW_GAP)))
                .child(rows_body),
        )
        .when_some(more_row, |el, row| el.child(row))
        .child(
            div()
                .flex_none()
                .mt(px(metrics.s(POPUP_FOOTER_GAP)))
                .h(px(metrics.s(POPUP_FOOTER_H)))
                .px(px(metrics.s(POPUP_PAD_X)))
                .flex()
                .items_center()
                .gap(px(metrics.s(7.5)))
                .child(
                    action_button(
                        "panel-add",
                        "添加设备",
                        false,
                        Some(LineIconName::Plus),
                        metrics,
                        tokens,
                    )
                    .on_click(move |_, _, cx| {
                        let app = state_add_footer.read(cx);
                        app.send_action(AppAction::Hide(SurfaceId::Popup));
                        app.send_action(AppAction::OpenAdd);
                    })
                    .press_feedback(),
                )
                .child(
                    action_button("panel-open", "打开面板", true, None, metrics, tokens)
                        .on_click(move |_, _, cx| {
                            let app = state_open_footer.read(cx);
                            app.send_action(AppAction::Hide(SurfaceId::Popup));
                            app.send_action(AppAction::OpenMain(Some(MainPage::Summary)));
                        })
                        .press_feedback(),
                ),
        )
}

fn hero_stat_row(
    metrics: Metrics,
    dot: Hsla,
    label: &'static str,
    value: String,
    label_color: Hsla,
    value_color: Hsla,
) -> impl IntoElement {
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(metrics.s(5.0)))
        .child(
            div()
                .flex_none()
                .w(px(metrics.s(6.0)))
                .flex()
                .items_center()
                .child(div().size(px(metrics.s(4.5))).rounded_full().bg(dot)),
        )
        .child(txt(
            label,
            TextSpec::new(FONT_BODY, 12.75, FontWeight::NORMAL).scaled(metrics),
            label_color,
        ))
        .child(div().flex_1())
        .child(txt(
            value,
            TextSpec::new(FONT_NUM, 13.5, FontWeight::BOLD).scaled(metrics),
            value_color,
        ))
}

struct ThumbEntry {
    modified: Option<SystemTime>,
    len: u64,
    image: Option<Arc<RenderImage>>,
}

static THUMB_CACHE: LazyLock<Mutex<HashMap<String, ThumbEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 读取托盘面板行用的设备缩略图（来自 `card-images/<id>.dat`），按文件修改时间缓存。
fn device_thumbnail(id: &str) -> Option<Arc<RenderImage>> {
    use crate::services::images;

    let path = images::card_image_path(id);
    let meta = std::fs::metadata(&path).ok()?;
    let modified = meta.modified().ok();
    let len = meta.len();
    let mut cache = THUMB_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(entry) = cache.get(id)
        && entry.modified == modified
        && entry.len == len
    {
        return entry.image.clone();
    }
    let image = images::read_card_picture(id).and_then(|rgba| {
        let (w, h) = rgba.dimensions();
        let scaled = if w.max(h) > 96 {
            image::DynamicImage::ImageRgba8(rgba)
                .resize(96, 96, image::imageops::FilterType::Lanczos3)
                .into_rgba8()
        } else {
            rgba
        };
        let (tw, th) = scaled.dimensions();
        let mut raw = scaled.into_raw();
        for pixel in raw.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let bgra = image::RgbaImage::from_raw(tw, th, raw)?;
        Some(Arc::new(RenderImage::new(vec![image::Frame::new(bgra)])))
    });
    cache.insert(
        id.to_owned(),
        ThumbEntry {
            modified,
            len,
            image: image.clone(),
        },
    );
    image
}

fn preview_row(
    status: &DeviceStatus,
    theme: Theme,
    tokens: &'static Tokens,
    metrics: Metrics,
    settings: &PanelSettings,
    bump_w: f32,
) -> impl IntoElement {
    let mapped = to_logic(status);
    let display = logic::level_of(&mapped);
    let level = display.level.map(|value| value as f32);
    let live = display.live;
    let charging = logic::is_charging(&mapped);
    let name = if status.label.is_empty() {
        status.id.clone()
    } else {
        logic::display_label(&status.label)
    };
    let device_colors = band_colors_from(Some(&status.colors));
    let key = logic::level_color(
        display.level,
        good_f64(settings),
        warn_f64(settings),
        &settings.band_colors,
        &device_colors,
    );
    let base: Hsla = match key {
        Some(key) => key_token(tokens, key).into(),
        None => tokens.color("faint").into(),
    };
    let card: Hsla = tokens.color("card").into();
    let ring_color = if live {
        base
    } else {
        color_mix(base, card, 0.55)
    };
    let pct_color = if live {
        base
    } else {
        color_mix(base, card, 0.65)
    };
    let num_color: Hsla = if live {
        tokens.ink().into()
    } else {
        tokens.color("muted").into()
    };
    let ink: Hsla = tokens.ink().into();
    let state_color = state_color(tokens, status);
    let state_text = state_label(status);
    // Device lightning always uses the current battery-band colour (accent retired).
    let bolt_color = base;
    let track: Hsla = tokens.color("track").into();
    let state_devices = status.id.clone();
    let accent: Hsla = tokens.accent().into();
    let num_color = crate::views::main::bumped_pct_color(num_color, accent, bump_w);
    let pct_color = crate::views::main::bumped_pct_color(pct_color, accent, bump_w);

    div()
        .id(format!("panel-row-{state_devices}"))
        .flex_none()
        .relative()
        .w_full()
        .h(px(metrics.s(POPUP_ROW_H)))
        .rounded(px(metrics.s(14.0)))
        .border_1()
        .border_color(tokens.color("card-line"))
        .child({
            let icon: AnyElement = if let Some(image) = device_thumbnail(&status.id) {
                div()
                    .size_full()
                    .child(
                        img(ImageSource::Render(image))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                    .into_any_element()
            } else {
                div()
                    .size_full()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ring_gauge(
                        &theme,
                        metrics,
                        level,
                        ring_color,
                        track,
                        RingGaugeSpec {
                            size: 30.0,
                            thickness: 3.0,
                            show_text: false,
                            ..Default::default()
                        },
                    ))
                    .child(
                        svg()
                            .data(BOLT_SVG.as_bytes())
                            .absolute()
                            .left(px(metrics.s(9.75)))
                            .top(px(metrics.s(9.75)))
                            .size(px(metrics.s(13.5)))
                            .text_color(bolt_color),
                    )
                    .into_any_element()
            };
            div()
                .absolute()
                .top(px(metrics.s(10.5)))
                .left(px(metrics.s(12.0)))
                .size(px(metrics.s(33.0)))
                .child(icon)
        })
        .child(
            div()
                .absolute()
                .top(px(metrics.s(13.5)))
                .left(px(metrics.s(55.5)))
                .w(px(metrics.s(177.0)))
                .flex()
                .flex_col()
                .gap(px(metrics.s(6.0)))
                .child(
                    txt(
                        name,
                        TextSpec::new(FONT_BODY, 11.25, FontWeight::BOLD).scaled(metrics),
                        ink,
                    )
                    .w_full()
                    .overflow_hidden()
                    .truncate(),
                )
                .child(txt(
                    state_text,
                    TextSpec::new(FONT_BODY, 9.75, FontWeight::NORMAL).scaled(metrics),
                    state_color,
                )),
        )
        .child(
            div()
                .absolute()
                .top(px(metrics.s(12.75 + crate::views::main::bump_lift(bump_w))))
                .right(px(metrics.s(12.0)))
                .flex()
                .items_center()
                .gap(px(metrics.s(3.0)))
                .when(charging, |el| {
                    el.child(line_icon(
                        LineIconName::Bolt,
                        metrics.s(10.5),
                        tokens.color("good"),
                    ))
                })
                .child(txt(
                    level_text(display.level),
                    TextSpec::new(FONT_NUM, 15.75, FontWeight::BOLD).scaled(metrics),
                    num_color,
                ))
                .child(txt(
                    "%",
                    TextSpec::new(FONT_BODY, 9.0, FontWeight::BOLD).scaled(metrics),
                    pct_color,
                )),
        )
}

fn hover_card(
    statuses: &[DeviceStatus],
    tokens: &'static Tokens,
    metrics: Metrics,
    settings: &PanelSettings,
    bump_w: f32,
) -> impl IntoElement {
    let shown = hover_statuses(statuses);
    let visible: Vec<&DeviceStatus> = shown.iter().take(TOOLTIP_MAX_ROWS).collect();
    let ink3: Hsla = tokens.ink3().into();
    let sync_text = match settings.last_refresh.as_deref() {
        Some(stamp) => format!("刷新 {stamp}"),
        None => "刷新 --:--:--".to_owned(),
    };

    let rows: Vec<gpui::AnyElement> = visible
        .iter()
        .map(|status| hover_row(status, tokens, metrics, settings, bump_w).into_any_element())
        .collect();

    let mut body = div()
        .size_full()
        .px(px(metrics.s(TOOLTIP_PAD)))
        .pb(px(metrics.s(TOOLTIP_BOTTOM)))
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .h(px(metrics.s(TOOLTIP_HEADER_H)))
                .flex()
                .items_center()
                .justify_between()
                .child(txt(
                    "VXE",
                    TextSpec::new(FONT_BODY, 11.05, FontWeight::NORMAL).scaled(metrics),
                    ink3,
                ))
                .child(txt(
                    sync_text,
                    TextSpec::new(FONT_BODY, 11.05, FontWeight::NORMAL).scaled(metrics),
                    ink3,
                )),
        )
        .children(rows);
    if visible.is_empty() {
        body = body.child(
            div()
                .flex_none()
                .h(px(metrics.s(TOOLTIP_ROW_H)))
                .flex()
                .items_center()
                .child(txt(
                    hover_empty_text(statuses),
                    TextSpec::new(FONT_BODY, 11.05, FontWeight::NORMAL).scaled(metrics),
                    ink3,
                )),
        );
    }
    body
}

fn hover_row(
    status: &DeviceStatus,
    tokens: &'static Tokens,
    metrics: Metrics,
    settings: &PanelSettings,
    bump_w: f32,
) -> impl IntoElement {
    let mapped = to_logic(status);
    let display = logic::level_of(&mapped);
    let live = display.live;
    let charging = logic::is_charging(&mapped);
    let name = if status.label.is_empty() {
        status.id.clone()
    } else {
        logic::display_label(&status.label)
    };
    let device_colors = band_colors_from(Some(&status.colors));
    let key = logic::level_color(
        display.level,
        good_f64(settings),
        warn_f64(settings),
        &settings.band_colors,
        &device_colors,
    );
    let base: Hsla = match key {
        Some(key) => key_token(tokens, key).into(),
        None => tokens.color("faint").into(),
    };
    let bar_color = if live {
        base
    } else {
        color_mix(base, tokens.color("card-soft").into(), 0.5)
    };
    let ink: Hsla = tokens.ink().into();
    let ink3: Hsla = tokens.ink3().into();
    let level_color: Hsla = if display.level.is_some() { ink } else { ink3 };
    let fill = display
        .level
        .map(|value| (value / 100.0) as f32)
        .unwrap_or(0.0);
    let track: Hsla = tokens.color("track").into();
    let bar_w = TOOLTIP_WIDTH as f32 - 2.0 * TOOLTIP_PAD;

    div()
        .flex_none()
        .relative()
        .h(px(metrics.s(TOOLTIP_ROW_H)))
        .pt(px(metrics.s(4.25)))
        .flex()
        .flex_col()
        .hover(move |el| el.top(px(-metrics.s(1.0))))
        .child(
            div()
                .flex_none()
                .h(px(metrics.s(10.2)))
                .flex()
                .items_center()
                .gap(px(metrics.s(5.1)))
                .child(
                    txt(
                        name,
                        TextSpec::new(FONT_BODY, 11.05, FontWeight::BOLD).scaled(metrics),
                        ink,
                    )
                    .flex_none()
                    .max_w(px(metrics.s(110.0)))
                    .overflow_hidden()
                    .truncate(),
                )
                .child(txt(
                    state_label(status),
                    TextSpec::new(FONT_BODY, 11.05, FontWeight::NORMAL).scaled(metrics),
                    ink3,
                ))
                .child(
                    div()
                        .ml_auto()
                        .flex()
                        .items_center()
                        .gap(px(metrics.s(2.55)))
                        .when(charging, |el| {
                            el.child(line_icon(
                                LineIconName::Bolt,
                                metrics.s(9.35),
                                tokens.color("good"),
                            ))
                        })
                        .child({
                            let color = crate::views::main::bumped_pct_color(
                                level_color,
                                tokens.accent().into(),
                                bump_w,
                            );
                            div()
                                .relative()
                                .top(px(metrics.s(crate::views::main::bump_lift(bump_w))))
                                .child(txt(
                                    percent_text(display.level),
                                    TextSpec::new(FONT_NUM, 11.05, FontWeight::BOLD)
                                        .scaled(metrics),
                                    color,
                                ))
                        }),
                ),
        )
        .child(
            div()
                .mt(px(metrics.s(7.65)))
                .relative()
                .w(px(metrics.s(bar_w)))
                .h(px(metrics.s(3.825)))
                .rounded(px(metrics.s(1.912)))
                .overflow_hidden()
                .bg(track)
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .h_full()
                        .w(px(metrics.s(bar_w) * fill.clamp(0.0, 1.0)))
                        .rounded(px(metrics.s(1.912)))
                        .bg(bar_color),
                ),
        )
}

/// One footer pill: 33 px tall, fill 1, control gradient (or the CTA gradient),
/// 11.25 bold label and an optional 9.75 leading glyph.
fn action_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    icon: Option<LineIconName>,
    metrics: Metrics,
    tokens: &'static Tokens,
) -> gpui::Stateful<gpui::Div> {
    let fg = if primary {
        tokens.color("cta-fg")
    } else {
        tokens.ink()
    };
    let border = if primary {
        tokens.color("cta-line")
    } else {
        tokens.color("ctrl-line")
    };
    let bg = if primary {
        gradient_bg(tokens, "cta-bg", tokens.color("card-hi"))
    } else {
        gradient_bg(tokens, "ctrl-bg", tokens.color("card"))
    };
    let base = div()
        .id(id)
        .flex_1()
        .h(px(metrics.s(POPUP_FOOTER_H)))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(metrics.s(4.5)))
        .px(px(metrics.s(7.5)));
    let base = base.when_some(icon, |el, glyph| {
        el.child(line_icon(glyph, metrics.s(9.75), fg))
    });
    base.child(txt(
        label,
        TextSpec::new(FONT_BODY, 11.25, FontWeight::BOLD).scaled(metrics),
        fg,
    ))
}

fn txt(text: impl Into<SharedString>, spec: TextSpec, color: impl Into<Hsla>) -> gpui::Div {
    div()
        .font_family(spec.family)
        .text_size(px(spec.size))
        .line_height(px(spec.size))
        .font_weight(spec.weight)
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}

pub(crate) fn band_colors_from(map: Option<&Map<String, Value>>) -> logic::BandColors {
    vxe_core::config::band_colors_from_value(map)
}

fn to_logic(status: &DeviceStatus) -> logic::DeviceStatus {
    logic::DeviceStatus {
        id: status.id.clone(),
        label: logic::display_label(&status.label),
        state: Some(match status.state {
            BatteryState::Ok => logic::BatteryState::Ok,
            BatteryState::Sleep => logic::BatteryState::Sleep,
            BatteryState::Absent => logic::BatteryState::Absent,
            BatteryState::Error => logic::BatteryState::Error,
        }),
        level: status.level.map(f64::from),
        last: status.last.map(f64::from),
        charging: status.charging,
        link: status.link.clone(),
    }
}

/// 点击面板：已连接（Ok）排最前，其余排在后面，未连接（Absent）最后。
fn connected_first(mut statuses: Vec<DeviceStatus>) -> Vec<DeviceStatus> {
    statuses.sort_by_key(|status| match status.state {
        BatteryState::Ok => 0u8,
        BatteryState::Sleep => 1u8,
        BatteryState::Error => 2u8,
        BatteryState::Absent => 3u8,
    });
    statuses
}

/// 悬停卡使用的状态：任务栏芯片悬停时只保留该设备，托盘悬停时保留全部。
fn hover_scoped_statuses(app: &AppState) -> Vec<DeviceStatus> {
    match app.hover_device.as_deref() {
        Some(id) => app
            .statuses
            .iter()
            .filter(|status| status.id == id)
            .cloned()
            .collect(),
        None => app.statuses.clone(),
    }
}

/// 悬停面板：隐去未连接条目，其余按 connected_first 排序。
fn hover_statuses(statuses: &[DeviceStatus]) -> Vec<DeviceStatus> {
    connected_first(
        statuses
            .iter()
            .filter(|status| logic::is_device_present(Some(&to_logic(status))))
            .cloned()
            .collect(),
    )
}

fn hover_empty_text(statuses: &[DeviceStatus]) -> &'static str {
    if statuses.is_empty() {
        "还没有添加设备"
    } else {
        "没有已连接的设备"
    }
}

struct Summary {
    total: usize,
    online: usize,
    min: Option<f64>,
    avg: i64,
}

fn summary_figures(statuses: &[DeviceStatus]) -> Summary {
    let mapped: Vec<logic::DeviceStatus> = statuses.iter().map(to_logic).collect();
    let stats = logic::stats(&mapped);
    Summary {
        total: statuses.len(),
        online: stats.online,
        min: stats.min,
        avg: stats.avg,
    }
}

fn good_f64(settings: &PanelSettings) -> f64 {
    f64::from(settings.good)
}

fn warn_f64(settings: &PanelSettings) -> f64 {
    f64::from(settings.warn)
}

fn band_token(tokens: &'static Tokens, band: logic::BatteryBand) -> gpui::Rgba {
    match band {
        logic::BatteryBand::Good => tokens.color("good"),
        logic::BatteryBand::Mid => tokens.color("mid"),
        logic::BatteryBand::Low => tokens.color("low"),
    }
}

fn key_token(tokens: &'static Tokens, key: logic::ColorKey) -> gpui::Rgba {
    match key {
        logic::ColorKey::Green => tokens.color("good"),
        logic::ColorKey::Blue => tokens.color("mid"),
        logic::ColorKey::Red => tokens.color("low"),
        logic::ColorKey::Purple => tokens.color("pal-purple"),
        logic::ColorKey::Amber => tokens.color("pal-amber"),
        logic::ColorKey::Cyan => tokens.color("pal-cyan"),
    }
}

fn state_color(tokens: &'static Tokens, status: &DeviceStatus) -> Hsla {
    let charging =
        status.charging && matches!(status.state, BatteryState::Ok | BatteryState::Sleep);
    if charging {
        return tokens.color("ink-good").into();
    }
    match status.state {
        BatteryState::Ok => tokens.color("ink-good").into(),
        BatteryState::Sleep => tokens.color("ink-sleep").into(),
        BatteryState::Absent => tokens.color("muted").into(),
        BatteryState::Error => tokens.color("ink-low").into(),
    }
}

fn state_label(status: &DeviceStatus) -> &'static str {
    match status.state {
        BatteryState::Ok => crate::views::minimal_style::connection_label(status),
        BatteryState::Sleep if status.charging => {
            crate::views::minimal_style::connection_label(status)
        }
        _ => logic::state_text(
            Some(match status.state {
                BatteryState::Ok => logic::BatteryState::Ok,
                BatteryState::Sleep => logic::BatteryState::Sleep,
                BatteryState::Absent => logic::BatteryState::Absent,
                BatteryState::Error => logic::BatteryState::Error,
            }),
            status.charging,
        ),
    }
}

fn level_text(level: Option<f64>) -> String {
    match level {
        Some(level) => format!("{}", level.round() as i64),
        None => "--".to_owned(),
    }
}

fn percent_text(level: Option<f64>) -> String {
    match level {
        Some(level) => format!("{}%", level.round() as i64),
        None => "--".to_owned(),
    }
}

#[cfg(test)]
fn clamp_rows(mode: PanelMode, rows: usize) -> usize {
    match mode {
        PanelMode::Preview => rows.clamp(0, POPUP_MAX_ROWS),
        PanelMode::Hover => rows.clamp(1, TOOLTIP_MAX_ROWS),
    }
}

const BOLT_SVG: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none">"#,
    r#"<path d="M13.5 2.5 L6 13.5 H11 L10 21.5 L18 10.5 H12.5 L13.5 2.5 Z" "#,
    r#"fill="currentColor" stroke="none"/></svg>"#
);

#[cfg(test)]
mod tests {
    use super::*;
    use vxe_core::ui_logic::metrics::POPUP_WIDTH;
    use vxe_core::ui_logic::metrics::{popup_design_height_for_count, tooltip_height};

    fn status(level: u8, state: BatteryState) -> DeviceStatus {
        DeviceStatus {
            id: "id".into(),
            label: "设备".into(),
            vid: "0000".into(),
            pid: "0000".into(),
            state,
            level: Some(level),
            charging: false,
            link: "2.4G".into(),
            color: "blue".into(),
            colors: Default::default(),
            profile: "p".into(),
            icon: "mouse".into(),
            last: Some(level),
            channels: Vec::new(),
        }
    }

    #[test]
    fn rows_clamp_per_mode() {
        assert_eq!(clamp_rows(PanelMode::Preview, 99), 4);
        assert_eq!(clamp_rows(PanelMode::Hover, 0), 1);
        assert_eq!(clamp_rows(PanelMode::Hover, 99), 6);
    }

    #[test]
    fn card_widths_come_from_core_metrics() {
        assert_eq!(POPUP_WIDTH, 345.0);
        assert_eq!(TOOLTIP_WIDTH, 243.1);
        assert!(popup_design_height_for_count(3) > popup_design_height_for_count(1));
    }

    #[test]
    fn tooltip_height_grows_with_rows() {
        assert!(tooltip_height(6, 1.0) > tooltip_height(1, 1.0));
    }

    #[test]
    fn percent_and_level_text() {
        assert_eq!(percent_text(Some(92.4)), "92%");
        assert_eq!(percent_text(None), "--");
        assert_eq!(level_text(Some(92.4)), "92");
        assert_eq!(level_text(None), "--");
    }

    #[test]
    fn summary_uses_all_statuses() {
        let list = vec![
            status(80, BatteryState::Ok),
            status(60, BatteryState::Sleep),
        ];
        let summary = summary_figures(&list);
        assert_eq!(summary.total, 2);
        assert_eq!(summary.online, 2);
        assert_eq!(summary.avg, 70);
        assert_eq!(summary.min, Some(60.0));
    }

    #[test]
    fn preview_sorts_all_and_hover_hides_absent() {
        let list = vec![
            status(0, BatteryState::Absent),
            status(80, BatteryState::Ok),
            status(40, BatteryState::Sleep),
        ];
        let preview = connected_first(list.clone());
        assert_eq!(preview[0].state, BatteryState::Ok);
        assert_eq!(preview[1].state, BatteryState::Sleep);
        assert_eq!(preview[2].state, BatteryState::Absent);
        let hover = hover_statuses(&list);
        assert_eq!(hover.len(), 2);
        assert_eq!(hover[0].state, BatteryState::Ok);
        assert_eq!(hover[1].state, BatteryState::Sleep);
    }

    #[test]
    fn connected_first_orders_states_stably() {
        let mut list = vec![
            status(0, BatteryState::Absent),
            status(50, BatteryState::Error),
            status(60, BatteryState::Sleep),
            status(80, BatteryState::Ok),
            status(70, BatteryState::Ok),
        ];
        list[3].label = "前".into();
        list[4].label = "后".into();
        let sorted = connected_first(list);
        let states: Vec<BatteryState> = sorted.iter().map(|item| item.state).collect();
        assert_eq!(
            states,
            vec![
                BatteryState::Ok,
                BatteryState::Ok,
                BatteryState::Sleep,
                BatteryState::Error,
                BatteryState::Absent
            ]
        );
        assert_eq!(sorted[0].label, "前");
        assert_eq!(sorted[1].label, "后");
    }

    #[test]
    fn hover_statuses_hides_absent_and_distinguishes_empty_text() {
        let all = vec![
            status(80, BatteryState::Ok),
            status(0, BatteryState::Absent),
            status(50, BatteryState::Error),
        ];
        let shown = hover_statuses(&all);
        assert_eq!(shown.len(), 2);
        assert!(shown.iter().all(|item| item.state != BatteryState::Absent));
        assert_eq!(hover_empty_text(&[]), "还没有添加设备");
        assert_eq!(hover_empty_text(&all), "没有已连接的设备");
    }

    #[test]
    fn state_label_uses_actual_connection_link() {
        let mut ok = status(80, BatteryState::Ok);
        ok.link = "有线".into();
        assert_eq!(state_label(&ok), "有线已连接");
        ok.link = "2.4G".into();
        assert_eq!(state_label(&ok), "2.4G已连接");
        ok.link = "蓝牙".into();
        assert_eq!(state_label(&ok), "蓝牙已连接");
        ok.link = "手柄".into();
        assert_eq!(state_label(&ok), "无线已连接");

        let mut sleeping = status(60, BatteryState::Sleep);
        sleeping.link = "有线".into();
        assert_eq!(state_label(&sleeping), "休眠");
        sleeping.charging = true;
        assert_eq!(state_label(&sleeping), "有线已连接");

        assert_eq!(state_label(&status(0, BatteryState::Absent)), "未连接");
        assert_eq!(state_label(&status(0, BatteryState::Error)), "读取失败");
    }
}
