//! Main-window shell (Step 5 foundation).
//!
//! The window is the old 1040 × 720 design canvas rendered at
//! `Metrics::main(1.0)` (zoom 0.8, native 832 × 576). Layout is:
//!
//! - baked wallpaper / `--win-bg` veil as the full-window background;
//! - a 180 px (60 px collapsed) sidebar: brand, 总览/设备/设置 nav with the
//!   static rail glider and the quit pill;
//! - an 88 px header: page title/subtitle + add / theme / refresh / minimize /
//!   close actions;
//! - the page host: summary (hero ring + glass cards), devices (2/3 column grid)
//!   and settings (folded rows) built from the Step 4b primitives.
//!
//! State lives in [`AppState`]; the view observes the entity and re-renders on
//! every `cx.notify()`. Theme changes re-bake the glass textures synchronously
//! (debug bake ≈ 0.4 s, release ≈ 20 ms — accepted for this foundation step).
//!
//! Known foundation gaps are deliberate: “添加设备” only logs (Step 6 opens the
//! add surface), “退出应用” only logs (Step 7 wires `shell.shutdown`), and the
//! page transition animation is omitted. The page content itself is a
//! placeholder for the Step 5 page agents.

mod gallery;
mod minimal;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::fluid::Triggers;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Background, Bounds, BoxShadow, ClickEvent, Context, Corners, Div, Entity,
    FontWeight, Hsla, ImageSource, IntoElement, ObjectFit, Pixels, RenderImage, Rgba, SharedString,
    Subscription, Task, Window, canvas, div, img, linear_color_stop, linear_gradient, point, px,
    solid_background, svg,
};
use image::RgbaImage;
use serde_json::{Map, Value};
use vxe_core::battery::{BatteryState, DeviceStatus as BatteryStatus};
use vxe_core::events::ThemeId;
use vxe_core::surface::SurfaceId;
use vxe_core::ui_logic as logic;
use vxe_ui::Theme;
use vxe_ui::glass::{self, GlassTextures};
use vxe_ui::icons::{
    LineIconName, caption_refresh_icon, line_icon, line_icon_with_stroke, photo_battery_icon,
    photo_grid_icon, theme_toggle_icon, trash_icon,
};
use vxe_ui::metrics::Metrics;
use vxe_ui::motion::{
    EASE, EASE_IN_OUT, EASE_NAV, EASE_OUT, GridHover, LottiePlay, MENU_LOTTIE_MS, TRASH_LOTTIE_MS,
    ThemeToggleMotion,
};
use vxe_ui::primitives::PressExt;
use vxe_ui::primitives::{
    ButtonSize, ControlStyle, HintTone, HoverHooks, OrbTone, PillButtonVariant, RingGaugeSpec,
    RowSize, ScrollViewState, SegmentedOption, TaskbarStylePreview, TextField, battery_orb,
    color_mix,
    fold_section_with_progress, glass_card, hover_fade, icon_button_with_glyph, lerp_color,
    photo_card_orb, photo_card_surface, pill_button, ring_gauge, scroll_delta_px, scroll_view,
    segmented, segmented_with_progress, setting_row, stepper, stepper_with_width, text_field,
    toggle_switch, tracked_text, window_texture,
};
use vxe_ui::text::{FONT_BODY, FONT_MONO, FONT_NUM, TRACK_LOGO, TextSpec};
use vxe_ui::tokens::Tokens;
use vxe_ui::veil::{self, RefreshFx};

use super::assets;
use super::window_motion;
use crate::shell::shared_wallpaper;
use crate::state::{AppAction, AppState, MainPage, date_line_today};

/// Design canvas width (1040 × 0.8 = 832 native at 1×).
const CANVAS_W: f32 = 1040.0;
/// Design canvas height (720 × 0.8 = 576 native at 1×).
const CANVAS_H: f32 = 720.0;
/// Expanded sidebar width in design pixels.
const SIDEBAR_W: f32 = 180.0;
/// Collapsed sidebar width in design pixels.
const SIDEBAR_MIN_W: f32 = 60.0;
/// Sidebar nav top offset in design pixels.
const NAV_TOP: f32 = 126.0;
/// One nav row height in design pixels.
const NAV_ROW_H: f32 = 54.0;
/// Header height in design pixels.
const HEADER_H: f32 = 88.0;
/// Hero card height in design pixels (816 × 116).
const HERO_H: f32 = 116.0;
/// Hero ring outer diameter in design pixels (93 × 7).
const HERO_RING_SIZE: f32 = 93.0;
/// Hero ring stroke width in design pixels.
const HERO_RING_THICKNESS: f32 = 7.0;
/// Hero orb diameter in design pixels (`--orb-size: 50px`).
const HERO_ORB_SIZE: f32 = 50.0;
/// Photo devices grid top inset (`padding-top: 20px`).
const PHOTO_GRID_TOP: f32 = 20.0;
/// Photo devices grid bottom inset (`inset: 0 0 8px`).
const PHOTO_GRID_BOTTOM: f32 = 8.0;
/// Photo cards delete confirm window (`DELETE_CONFIRM_MS`).
const PHOTO_DELETE_MS: u64 = 3000;
/// Hover grace for reveal-on-hover controls (descendant hitboxes cancel parent hover).
const HOVER_GRACE_MS: u64 = 220;
/// Grid gap in design pixels.
const GRID_GAP: f32 = 14.0;
/// Vertical budget of the summary page outside the card region: top inset 8,
/// hero 116, section head 20, status row 24 and the spacers between them.
const SUMMARY_CHROME_H: f32 = 168.0 + 40.0;
/// Photo-card typography compact breakpoint (content box width): below this the
/// power row and state chip are hidden. Calibrated so the 1× four-column devices
/// card (193.5 wide → content 163.4) stays complete and still fits before hiding.
const PHOTO_COMPACT_BREAKPOINT: f32 = 120.0;
/// Delay before the scroll thumb hides again (`SCROLL_HIDE_DELAY_MS`).
const SCROLL_HIDE_MS: u64 = 950;
/// Post-drop FLIP settle duration (200 ms).
const FLIP_SETTLE_MS: f64 = 200.0;
/// Page leave (`--dur-page-leave`) in ms.
const PAGE_EXIT_MS: f64 = 140.0;
/// Page enter (`--dur-page-enter`) in ms.
const PAGE_ENTER_MS: f64 = 200.0;

/// Out-in page transition clock (`page-leave` then `page-enter`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct PageClock {
    start_ms: f64,
}

/// One page-transition frame.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PageStage {
    /// Old page still painted above the incoming one: fade out, rise 4 px.
    Exit {
        opacity: f32,
        offset_y: f32,
    },
    /// New page fading in from 6 px below.
    Enter {
        opacity: f32,
        offset_y: f32,
    },
    Done,
}

impl PageClock {
    fn stage(&self, now_ms: f64) -> PageStage {
        let elapsed = now_ms - self.start_ms;
        if elapsed < PAGE_EXIT_MS {
            let p = EASE_IN_OUT.sample((elapsed / PAGE_EXIT_MS) as f32);
            PageStage::Exit {
                opacity: 1.0 - p,
                offset_y: -4.0 * p,
            }
        } else if elapsed < PAGE_EXIT_MS + PAGE_ENTER_MS {
            let p = EASE_OUT.sample(((elapsed - PAGE_EXIT_MS) / PAGE_ENTER_MS) as f32);
            PageStage::Enter {
                opacity: p,
                offset_y: 6.0 * (1.0 - p),
            }
        } else {
            PageStage::Done
        }
    }
}

/// Frozen page being replaced, painted during the 140 ms exit.
#[derive(Clone)]
struct PageAnim {
    from: Snapshot,
    clock: PageClock,
}

/// Sidebar width collapse (`width 0.26s var(--ease)`).
#[derive(Clone, Copy, Debug)]
struct SidebarClock {
    start_ms: f64,
    from: f32,
    to: f32,
}

impl SidebarClock {
    const MS: f64 = 260.0;

    fn width(&self, now_ms: f64) -> f32 {
        let t = ((now_ms - self.start_ms) / Self::MS).clamp(0.0, 1.0) as f32;
        let p = EASE.sample(t);
        self.from + (self.to - self.from) * p
    }

    fn active(&self, now_ms: f64) -> bool {
        now_ms - self.start_ms < Self::MS
    }
}

/// Rail glider travel (`transform 0.5s cubic-bezier(0.37,1.95,0.66,0.56)`).
#[derive(Clone, Copy, Debug)]
struct GliderClock {
    start_ms: f64,
    from: f32,
    to: f32,
}

impl GliderClock {
    const MS: f64 = 500.0;

    fn index(&self, now_ms: f64) -> f32 {
        let t = ((now_ms - self.start_ms) / Self::MS).clamp(0.0, 1.0) as f32;
        let p = EASE_NAV.sample(t);
        self.from + (self.to - self.from) * p
    }

    fn active(&self, now_ms: f64) -> bool {
        now_ms - self.start_ms < Self::MS
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

/// The main-window root view.
/// Long-lived text editors used by the settings page (created once per view).
struct SettingsFields {
    light_at: Entity<TextField>,
    dark_at: Entity<TextField>,
    alert_title: Entity<TextField>,
    alert_subtitle: Entity<TextField>,
    hotkey: Entity<TextField>,
}

/// Pre-bake identity: theme, device-pixel size, DPI scale bits, wallpaper revision.
type GlassKey = (ThemeId, u32, u32, u32, u64);

pub struct MainView {
    state: Entity<AppState>,
    textures: Option<GlassTextures>,
    /// Theme the installed `textures` belong to; stays set while a size-only
    /// re-bake keeps painting the previous texture stretched.
    texture_theme: Option<ThemeId>,
    baked_theme: Option<ThemeId>,
    baked_scale: f32,
    /// Last window DPI scale observed by render (drives work-area relayout).
    observed_scale: f32,
    window_size: (f32, f32),
    background_revision: Option<u64>,
    custom_wallpaper: Option<std::sync::Arc<RgbaImage>>,
    /// Target-theme glass textures baked in the background during a theme
    /// reveal, keyed by `(theme, physical_w, physical_h, scale_bits, bg_revision)`.
    prebaked_glass: Option<(GlassKey, GlassTextures)>,
    /// First-frame placeholder bake in flight (async glass bake dedupe key).
    bake_pending: Option<GlassKey>,
    /// Bumped per async bake; stale completions are ignored.
    bake_generation: u64,
    /// Auxiliary texture warm scheduled after the first frame.
    panel_warm_scheduled: bool,
    /// Target-theme gallery card layers baked in the background during a reveal.
    prebaked_gallery: Option<gallery::PrebakedTiles>,
    photo_cards: Rc<HashMap<String, PhotoCardAppearance>>,
    photo_revision: Option<u64>,
    photo_sources: Arc<HashMap<String, PhotoSource>>,
    photo_load: Option<u64>,
    photo_load_task: Option<Task<()>>,
    photo_replay: Option<f64>,
    photo_editing: bool,
    /// 设备页是否可承载设备库窗口；离开设备页或切到极简时由 true→false 收起设备库。
    library_eligible: Option<bool>,
    fold_display: bool,
    fold_scale: bool,
    fold_popup_alert: bool,
    fold_tray_alert: bool,
    fold_tray_style: bool,
    fold_taskbar_style: bool,
    /// Tray "specified device" pill row expanded under the level segmented.
    tray_device_expand: bool,
    /// Taskbar self-selected device pills expanded under the device segmented.
    taskbar_pills_expand: bool,
    /// Taskbar pill drag source id.
    taskbar_drag_source: Option<String>,
    /// Taskbar pill drop target `(id, insert_after)`.
    taskbar_drag_target: Option<(String, bool)>,
    /// Settings page scroll state (offset in layout pixels).
    settings_scroll: gpui::ScrollHandle,
    settings_scroll_offset: Pixels,
    settings_reset_seen: u64,
    /// Pending `ui_scale` value (saved by the green filter pill).
    pending_ui_scale: Option<f32>,
    sound_names: Rc<[String]>,
    /// Settings text editors (schedule times, alert copy, hotkey).
    settings_fields: SettingsFields,
    /// Hotkey draft shown in the settings field.
    hotkey_draft: String,
    /// Inline hotkey error (`该快捷键被占用…`).
    hotkey_error: Option<String>,
    /// Mirrors `AppState::hotkey_rebind_error` (last global rebind failure).
    hotkey_rebind_error: Option<String>,
    /// The hotkey field is capturing the next keystroke.
    hotkey_recording: bool,
    /// Two-click confirmation for `恢复默认设置`.
    reset_confirm: Rc<Cell<bool>>,
    /// Focus target of the settings page (hotkey recording key capture).
    settings_focus: gpui::FocusHandle,
    gallery: gallery::Gallery,
    /// Photo devices grid scroll state (offset in layout pixels).
    device_scroll: ScrollViewState,
    /// Pending two-click delete + its confirmation deadline (ms).
    pending_delete: Option<PendingDelete>,
    /// Device id whose hover controls are revealed (grace-delayed clear).
    hover_id: Option<String>,
    /// Deadline for `hover_id` while the pointer is over a child control.
    hover_deadline_ms: f64,
    /// Drop target highlighted during a card/row drag.
    drag_target: Option<String>,
    /// Device currently being dragged.
    drag_source: Option<String>,
    /// Device being renamed inline.
    rename_id: Option<String>,
    /// Shared single-line editor used by the inline rename fields.
    rename_field: Entity<TextField>,
    /// Optional user-declared actual model in the diagnostics mode popover.
    diag_model_field: Entity<TextField>,
    scroll_hide_task: Option<Task<()>>,
    /// Last laid-out bounds of the header theme button (logical window px).
    theme_button_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    theme_toggle_motion: Option<ThemeToggleMotion>,
    photo_grid_hover: GridHover,
    /// Last laid-out bounds of the header refresh button (logical window px).
    refresh_button_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Soft ripple ring texture (lazily generated once).
    ripple_ring: Option<Arc<RenderImage>>,
    /// One 16 ms task is driving refresh ripple/pulse/bump and page transitions.
    fx_ticker: bool,
    /// The current frame still has refresh ripple/pulse/bump to animate.
    anim_refresh: bool,
    /// Out-in page transition (`page-leave` 140 + `page-enter` 200).
    page_anim: Option<PageAnim>,
    /// Page currently shown; a change starts [`PageAnim`].
    last_kind: Option<MainPage>,
    /// Snapshot as of the previous render (frozen into the exiting page).
    last_snap: Option<Snapshot>,
    /// Sidebar width animation after a collapse toggle.
    sidebar_anim: Option<SidebarClock>,
    /// Collapsed flag as of the previous render.
    last_collapsed: Option<bool>,
    /// Rail glider travel between nav pages.
    glider_anim: Option<GliderClock>,
    /// Active nav index as of the previous render.
    last_glider: Option<f32>,
    /// The first render already happened (skip the startup read).
    painted: bool,
    /// First baked, settled content frame rendered (the shell moves the window
    /// on-screen from its off-screen creation bounds once this flips).
    ready: Rc<Cell<bool>>,
    /// Logical client size the shell actually placed (shared cell updated once
    /// the native window is sized); before `ready` flips, a render whose
    /// viewport differs from it is the transient creation viewport.
    expected_viewport: Rc<Cell<(f32, f32)>>,
    /// Continuous animation ticker (orb ripples / header spin) is running.
    anim_ticker: bool,
    /// Current page shows battery orbs.
    anim_page_orbs: bool,
    /// The 1330 ms header refresh spin is still playing.
    anim_spin: bool,
    /// Reversible icon animation players (menu / trash) keyed by element id.
    icon_lotties: HashMap<String, LottiePlay>,
    /// Post-drop FLIP offsets (design px) keyed by device id.
    flip_settles: HashMap<String, FlipSettle>,
    /// Cached smooth rail-pillar texture (accent key, image).
    rail_pillar: Option<(u64, std::sync::Arc<RenderImage>)>,
    _state_observation: Subscription,
    _visibility_observation: Subscription,
    _gallery_keys: Subscription,
    /// Last UI style rendered (drives the style-switch fade).
    last_ui_style: Option<String>,
    /// Start of the 180 ms style-switch fade-in.
    style_fade_started: Option<Instant>,
}

impl MainView {
    /// Create the main view bound to the shared [`AppState`].
    pub fn new(
        state: Entity<AppState>,
        window: &mut Window,
        cx: &mut Context<Self>,
        ready: Rc<Cell<bool>>,
        expected_viewport: Rc<Cell<(f32, f32)>>,
    ) -> Self {
        let state_reset_revision = state.read(cx).settings_reset_revision;
        let snap = snapshot(state.read(cx));
        let observation = cx.observe(&state, |_view, _state, cx| cx.notify());
        let visible_view = cx.weak_entity();
        let visibility_observation = window.observe_window_visibility(move |_, window, cx| {
            if window.is_visible() {
                let _ = visible_view.update(cx, |_, cx| cx.notify());
            }
        });
        let window_handle = window.window_handle();
        let gallery_keys = cx.observe_keystrokes(move |view, event, window, cx| {
            if window.window_handle() == window_handle
                && event.keystroke.modifiers == gpui::Modifiers::default()
            {
                let dir = match event.keystroke.key.as_str() {
                    "left" => -1,
                    "right" => 1,
                    _ => 0,
                };
                if dir != 0 && view.gallery.step(dir) {
                    cx.notify();
                }
            }
        });
        let metrics = Metrics::main(snap.ui_scale);
        let style = ControlStyle::new(*theme_static(snap.theme), metrics);
        let weak_view = cx.weak_entity();
        let submit_view = weak_view.clone();
        let rename_field = cx.new(|cx| {
            text_field(
                window,
                cx,
                "设备名称",
                |_, _, _| {},
                move |text, window, cx| {
                    let target = submit_view.clone();
                    if let Some(view) = target.upgrade() {
                        view.update(cx, |view, cx| {
                            view.commit_rename(text.to_owned(), window, cx)
                        });
                    }
                },
                style,
            )
        });
        let diag_field_view = weak_view.clone();
        let diag_model_field = cx.new(|cx| {
            text_field(
                window,
                cx,
                "实际型号（可选，如 迈从 A7 V2）",
                move |text, _window, cx| {
                    if let Some(view) = diag_field_view.upgrade() {
                        view.update(cx, |view, cx| view.set_diag_model_text(text, cx));
                    }
                },
                |_, _, _| {},
                style,
            )
            .with_centered_accent(cx)
        });
        let light_view = weak_view.clone();
        let light_submit = weak_view.clone();
        let light_at = cx.new(|cx| {
            let field = text_field(
                window,
                cx,
                "07:00",
                |_, _, _| {},
                move |text, window, cx| {
                    if let Some(view) = light_submit.upgrade() {
                        view.update(cx, |view, cx| {
                            view.commit_clock("theme_light_at", text, window, cx)
                        });
                    }
                },
                style,
            );
            let blur_view = light_view;
            field.with_on_blur(move |text, window, cx| {
                if let Some(view) = blur_view.upgrade() {
                    view.update(cx, |view, cx| {
                        view.commit_clock("theme_light_at", text, window, cx)
                    });
                }
            })
        });
        let dark_view = weak_view.clone();
        let dark_submit = weak_view.clone();
        let dark_at = cx.new(|cx| {
            let field = text_field(
                window,
                cx,
                "19:00",
                |_, _, _| {},
                move |text, window, cx| {
                    if let Some(view) = dark_submit.upgrade() {
                        view.update(cx, |view, cx| {
                            view.commit_clock("theme_dark_at", text, window, cx)
                        });
                    }
                },
                style,
            );
            let blur_view = dark_view;
            field.with_on_blur(move |text, window, cx| {
                if let Some(view) = blur_view.upgrade() {
                    view.update(cx, |view, cx| {
                        view.commit_clock("theme_dark_at", text, window, cx)
                    });
                }
            })
        });
        let title_view = weak_view.clone();
        let title_submit = weak_view.clone();
        let alert_title = cx.new(|cx| {
            let field = text_field(
                window,
                cx,
                "默认：电量不足",
                |_, _, _| {},
                move |text, window, cx| {
                    if let Some(view) = title_submit.upgrade() {
                        view.update(cx, |view, cx| {
                            view.commit_text_setting("alert_title", text, window, cx)
                        });
                    }
                },
                style,
            );
            let blur_view = title_view;
            field.with_on_blur(move |text, window, cx| {
                if let Some(view) = blur_view.upgrade() {
                    view.update(cx, |view, cx| {
                        view.commit_text_setting("alert_title", text, window, cx)
                    });
                }
            })
        });
        let subtitle_view = weak_view.clone();
        let subtitle_submit = weak_view.clone();
        let alert_subtitle = cx.new(|cx| {
            let field = text_field(
                window,
                cx,
                "默认：{device} 剩余 {battery}%",
                |_, _, _| {},
                move |text, window, cx| {
                    if let Some(view) = subtitle_submit.upgrade() {
                        view.update(cx, |view, cx| {
                            view.commit_text_setting("alert_subtitle", text, window, cx)
                        });
                    }
                },
                style,
            );
            let blur_view = subtitle_view;
            field.with_on_blur(move |text, window, cx| {
                if let Some(view) = blur_view.upgrade() {
                    view.update(cx, |view, cx| {
                        view.commit_text_setting("alert_subtitle", text, window, cx)
                    });
                }
            })
        });
        let hotkey_view = weak_view.clone();
        let hotkey_submit = weak_view.clone();
        let hotkey = cx.new(|cx| {
            let draft_view = hotkey_view;
            text_field(
                window,
                cx,
                "ctrl+alt+d",
                move |text, _window, cx| {
                    if let Some(view) = draft_view.upgrade() {
                        view.update(cx, |view, cx| view.set_hotkey_draft(text, cx));
                    }
                },
                move |_text, window, cx| {
                    if let Some(view) = hotkey_submit.upgrade() {
                        view.update(cx, |view, cx| view.apply_hotkey(window, cx));
                    }
                },
                style,
            )
        });
        light_at.update(cx, |field, cx| {
            field.set_value(snap.theme_light_at.clone(), window, cx)
        });
        dark_at.update(cx, |field, cx| {
            field.set_value(snap.theme_dark_at.clone(), window, cx)
        });
        alert_title.update(cx, |field, cx| {
            field.set_value(snap.alert_title.clone(), window, cx)
        });
        alert_subtitle.update(cx, |field, cx| {
            field.set_value(snap.alert_subtitle.clone(), window, cx)
        });
        hotkey.update(cx, |field, cx| {
            field.set_value(snap.hotkey.clone(), window, cx)
        });
        let view = Self {
            state,
            textures: None,
            texture_theme: None,
            baked_theme: None,
            baked_scale: 0.0,
            observed_scale: window.scale_factor(),
            window_size: (CANVAS_W * 0.8, CANVAS_H * 0.8),
            background_revision: None,
            custom_wallpaper: None,
            prebaked_glass: None,
            bake_pending: None,
            bake_generation: 0,
            panel_warm_scheduled: false,
            prebaked_gallery: None,
            photo_cards: Rc::new(HashMap::new()),
            photo_revision: None,
            photo_sources: Arc::new(HashMap::new()),
            photo_load: None,
            photo_load_task: None,
            photo_replay: None,
            photo_editing: false,
            library_eligible: None,
            fold_display: false,
            fold_scale: false,
            fold_popup_alert: false,
            fold_tray_alert: false,
            fold_tray_style: false,
            fold_taskbar_style: false,
            tray_device_expand: false,
            taskbar_pills_expand: false,
            taskbar_drag_source: None,
            taskbar_drag_target: None,
            settings_scroll: gpui::ScrollHandle::new(),
            settings_scroll_offset: px(0.0),
            settings_reset_seen: state_reset_revision,
            pending_ui_scale: None,
            sound_names: vxe_win::sound::sound_names(&crate::shell::alert_sound_dirs()).into(),
            settings_fields: SettingsFields {
                light_at,
                dark_at,
                alert_title,
                alert_subtitle,
                hotkey,
            },
            hotkey_draft: snap.hotkey.clone(),
            hotkey_error: None,
            hotkey_rebind_error: None,
            hotkey_recording: false,
            reset_confirm: Rc::new(Cell::new(false)),
            settings_focus: cx.focus_handle(),
            gallery: gallery::Gallery::default(),
            device_scroll: ScrollViewState::default(),
            pending_delete: None,
            hover_id: None,
            hover_deadline_ms: 0.0,
            // Debug QA hook: `VXE_QA_DRAG_TARGET=<id>` renders the drop-target
            // highlight at startup (drag-trace evidence capture).
            drag_target: cfg!(debug_assertions)
                .then(|| std::env::var("VXE_QA_DRAG_TARGET").ok())
                .flatten(),
            drag_source: None,
            rename_id: None,
            rename_field,
            diag_model_field,
            scroll_hide_task: None,
            theme_button_bounds: Rc::new(Cell::new(None)),
            theme_toggle_motion: None,
            photo_grid_hover: GridHover::default(),
            refresh_button_bounds: Rc::new(Cell::new(None)),
            ripple_ring: None,
            fx_ticker: false,
            anim_refresh: false,
            page_anim: None,
            last_kind: None,
            last_snap: None,
            sidebar_anim: None,
            last_collapsed: None,
            glider_anim: None,
            last_glider: None,
            painted: false,
            ready,
            expected_viewport,
            anim_ticker: false,
            anim_page_orbs: false,
            anim_spin: false,
            icon_lotties: HashMap::new(),
            flip_settles: HashMap::new(),
            rail_pillar: None,
            _state_observation: observation,
            _visibility_observation: visibility_observation,
            _gallery_keys: gallery_keys,
            last_ui_style: None,
            style_fade_started: None,
        };
        println!(
            "[main] view theme={} page={} devices={} statuses={}",
            snap.theme,
            snap.page.label(),
            snap.devices,
            snap.statuses.len()
        );
        view
    }

    /// Theme whose glass textures are currently baked (theme reveal paint gate).
    pub fn baked_theme(&self) -> Option<ThemeId> {
        self.baked_theme
    }

    pub(crate) fn backdrop_geometry(&self) -> ((i32, i32), f32) {
        let scale = self.baked_scale;
        let (width, height) = self.window_size;
        (
            (
                (width * scale).round() as i32,
                (height * scale).round() as i32,
            ),
            scale,
        )
    }

    /// Bake the target theme's glass textures on a background thread so the
    /// first frame under the reveal overlay is cheap (the synchronous bake
    /// used to stall the message pump and show the Windows busy cursor).
    pub(crate) fn prebake_theme(&mut self, target: ThemeId, cx: &mut Context<Self>) {
        let theme = theme_static(target);
        let scale = self.baked_scale;
        let (width, height) = self.window_size;
        if scale <= 0.0 || width <= 0.0 || height <= 0.0 {
            return;
        }
        let physical_w = (width * scale).round().max(1.0) as u32;
        let physical_h = (height * scale).round().max(1.0) as u32;
        self.bake_generation = self.bake_generation.wrapping_add(1);
        self.bake_pending = None;
        let generation = self.bake_generation;
        let app = self.state.read(cx);
        let app_revision = app.background_revision;
        let cached = app.cached_saved_background();
        let wallpaper_changed = self.background_revision != Some(app_revision);
        self.background_revision = Some(app_revision);
        let custom_arc = custom_source_after_revision(
            wallpaper_changed,
            cached.clone(),
            self.custom_wallpaper.clone(),
        );
        self.custom_wallpaper = custom_arc.clone();
        let has_saved = cached
            .as_ref()
            .map_or_else(|| app.has_saved_background(), |value| value.is_some());
        let rotation = app.background_rotation();
        let preview = app
            .background_preview
            .as_ref()
            .map(|(source, _)| source.clone());
        let (_, mut params) = app.background_layer(None, theme.is_dark(), (width, height));
        if preview.is_none() {
            params.custom = has_saved;
        }
        let has_custom = preview.is_none() && has_saved;
        let load_saved = has_custom && custom_arc.is_none();
        let key: GlassKey = (
            target,
            physical_w,
            physical_h,
            scale.to_bits(),
            app.background_revision,
        );
        // Gallery card inputs (Send): committed draft + decoded picture per device.
        let good = app.store.good_level();
        let warn = app.store.warn_level();
        let band_colors = super::surfaces::panels::band_colors_from(
            app.store.get("band_colors").and_then(Value::as_object),
        );
        let display_summary = app
            .store
            .get("display_summary")
            .and_then(Value::as_str)
            .unwrap_or("all")
            .to_owned();
        let density = (Metrics::main(app.ui_scale()).zoom * scale * 1.5).clamp(1.25, 2.5);
        let stamp: gallery::BakeStamp = (target, app.card_revision, density.to_bits());
        let cards: Vec<gallery::BakeCard> = statuses_for_display(&app.statuses, &display_summary)
            .iter()
            .map(|status| {
                let appearance = self.photo_cards.get(&status.id);
                gallery::BakeCard {
                    status: status.clone(),
                    saved: appearance.filter(|a| !a.preview).map(|a| a.draft.clone()),
                    source: appearance
                        .and_then(|a| a.media.as_ref())
                        .and_then(|m| m.source.borrow().clone()),
                }
            })
            .collect();
        let view = cx.entity();
        let state = self.state.clone();
        cx.spawn(async move |_, cx| {
            let (textures, tiles, loaded_custom) = cx
                .background_executor()
                .spawn(async move {
                    let source = if let Some(arc) = preview {
                        arc
                    } else if let Some(arc) = custom_arc {
                        arc
                    } else if has_custom {
                        match AppState::decode_saved_background_file(rotation) {
                            Some(arc) => arc,
                            None => shared_wallpaper()
                                .unwrap_or_else(|| std::sync::Arc::new(crate::views::fallback_wallpaper(*theme))),
                        }
                    } else {
                        shared_wallpaper()
                            .unwrap_or_else(|| std::sync::Arc::new(crate::views::fallback_wallpaper(*theme)))
                    };
                    let loaded = load_saved.then(|| source.clone());
                    let textures =
                        glass::bake(&source, theme, physical_w, physical_h, scale, params);
                    let tiles =
                        gallery::prebake_tiles(cards, good, warn, band_colors, target, density);
                    (textures, tiles, loaded)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                // A newer bake (theme hover, revision change) supersedes this one.
                if view.bake_generation != generation
                    || view.state.read(cx).background_revision != app_revision
                {
                    return;
                }
                if let Some(source) = loaded_custom {
                    state.update(cx, |app, _| {
                        app.adopt_saved_background(Some(source.clone()))
                    });
                    view.custom_wallpaper = Some(source);
                }
                view.prebaked_glass = Some((key, textures));
                view.prebaked_gallery = Some((stamp, tiles));
            });
        })
        .detach();
    }

    /// Defer auxiliary texture warm to idle time after the first frame so it
    /// does not compete with the main window's first paint.
    fn schedule_panel_warm(&mut self, scale: f32, cx: &mut Context<Self>) {
        if self.panel_warm_scheduled {
            return;
        }
        self.panel_warm_scheduled = true;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(240))
                .await;
            let _ = weak.update(cx, |view, cx| {
                view.panel_warm_scheduled = false;
                let reduce_motion = cx.reduce_motion();
                let app = view.state.read(cx);
                if app.background_preview.is_none() && !reduce_motion {
                    app.panel_cache
                        .warm(app, view.custom_wallpaper.clone(), scale, cx);
                }
            });
        })
        .detach();
    }

    /// Re-warm auxiliary panel textures after a popup/tooltip scale or row
    /// setting changed (the cache keys no longer match).
    pub(crate) fn request_panel_warm(&mut self, cx: &mut Context<Self>) {
        let scale = self.baked_scale;
        if scale > 0.0 {
            self.schedule_panel_warm(scale, cx);
        }
    }

    /// Whether the background pre-bake for `target` matches the current geometry.
    pub(crate) fn prebaked_ready(&self, target: ThemeId) -> bool {
        let scale = self.baked_scale;
        let (width, height) = self.window_size;
        if scale <= 0.0 {
            return false;
        }
        let physical_w = (width * scale).round().max(1.0) as u32;
        let physical_h = (height * scale).round().max(1.0) as u32;
        let revision = self.background_revision.unwrap_or(0);
        self.prebaked_glass.as_ref().is_some_and(|(key, _)| {
            *key == (target, physical_w, physical_h, scale.to_bits(), revision)
        })
    }

    /// Bake the wallpaper / veil / card textures for the current window size.
    ///
    /// A pre-baked hit installs synchronously; a miss first installs a cheap
    /// solid-colour placeholder so the first frame can present, and bakes the
    /// real glass textures plus custom wallpaper decode on a background thread.
    fn bake(&mut self, theme: &'static Theme, window: &mut Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        let viewport = window.viewport_size();
        let mut width = f32::from(viewport.width);
        let mut height = f32::from(viewport.height);
        if width <= 0.0 || height <= 0.0 {
            width = CANVAS_W * 0.8;
            height = CANVAS_H * 0.8;
        }
        let physical_w = (width * scale).round().max(1.0) as u32;
        let physical_h = (height * scale).round().max(1.0) as u32;
        let state = self.state.clone();
        let revision;
        let cached_state;
        let has_saved_file;
        let rotation;
        let mut params;
        let preview;
        {
            let app = state.read(cx);
            revision = app.background_revision;
            cached_state = app.cached_saved_background();
            has_saved_file = app.has_saved_background();
            rotation = app.background_rotation();
            preview = app
                .background_preview
                .as_ref()
                .map(|(source, _)| source.clone());
            (_, params) = app.background_layer(None, theme.is_dark(), (width, height));
        }
        let wallpaper_changed = self.background_revision != Some(revision);
        self.background_revision = Some(revision);
        let custom_arc = custom_source_after_revision(
            wallpaper_changed,
            cached_state.clone(),
            self.custom_wallpaper.clone(),
        );
        self.custom_wallpaper = custom_arc.clone();
        let has_saved = cached_state
            .as_ref()
            .map_or(has_saved_file, |value| value.is_some());
        if preview.is_none() {
            params.custom = has_saved;
        }
        let started = std::time::Instant::now();
        let prebaked_key: GlassKey = (
            theme.id,
            physical_w,
            physical_h,
            scale.to_bits(),
            revision,
        );
        // Same theme / DPI / wallpaper, only the window size changed: keep the
        // previous texture stretched until the background bake finishes instead
        // of flashing a solid placeholder.
        let size_only = self.textures.is_some()
            && self.texture_theme == Some(theme.id)
            && self.baked_scale == scale
            && !wallpaper_changed;
        // Hit: reuse pre-baked or asynchronously completed textures.
        let mut deferred = false;
        let mut spawned = false;
        let mut loaded_custom = None;
        let (textures, prebaked) = match self.prebaked_glass.take() {
            Some((key, textures)) if key == prebaked_key => (Some(textures), true),
            _ => {
                deferred = true;
                if self.bake_pending != Some(prebaked_key) {
                    spawned = true;
                    self.bake_pending = Some(prebaked_key);
                    self.bake_generation = self.bake_generation.wrapping_add(1);
                    let generation = self.bake_generation;
                    let custom_arc = custom_arc.clone();
                    let preview_arc = preview.clone();
                    let load_saved = preview_arc.is_none() && has_saved && custom_arc.is_none();
                    let view = cx.entity();
                    let state = state.clone();
                    cx.spawn(async move |_, cx| {
                        let (textures, loaded_custom) = cx
                            .background_executor()
                            .spawn(async move {
                                let source = if let Some(arc) = preview_arc {
                                    arc
                                } else if let Some(arc) = custom_arc {
                                    arc
                                } else if has_saved {
                                    match AppState::decode_saved_background_file(rotation) {
                                        Some(arc) => arc,
                                        None => shared_wallpaper().unwrap_or_else(|| {
                                            std::sync::Arc::new(crate::views::fallback_wallpaper(*theme))
                                        }),
                                    }
                                } else {
                                    shared_wallpaper().unwrap_or_else(|| {
                                        std::sync::Arc::new(crate::views::fallback_wallpaper(*theme))
                                    })
                                };
                                let loaded = load_saved.then(|| source.clone());
                                let textures = glass::bake(
                                    &source,
                                    theme,
                                    physical_w,
                                    physical_h,
                                    scale,
                                    params,
                                );
                                (textures, loaded)
                            })
                            .await;
                        let _ = view.update(cx, |view, cx| {
                            // A newer bake or wallpaper revision supersedes this one:
                            // never install its wallpaper or cache result.
                            if view.bake_generation != generation
                                || view.state.read(cx).background_revision != revision
                            {
                                return;
                            }
                            view.bake_pending = None;
                            if let Some(source) = loaded_custom {
                                state.update(cx, |app, _| {
                                    app.adopt_saved_background(Some(source.clone()))
                                });
                                view.custom_wallpaper = Some(source);
                            }
                            view.prebaked_glass = Some((prebaked_key, textures));
                            view.baked_theme = None;
                            cx.notify();
                        });
                    })
                    .detach();
                }
                let textures = if size_only {
                    None
                } else {
                    Some(placeholder_glass(theme, physical_w, physical_h))
                };
                (textures, false)
            }
        };
        let Some(textures) = textures else {
            // Keep the old texture (and its size) stretched until the async
            // bake completes; restore the theme gate so renders stay on it.
            self.baked_theme = Some(theme.id);
            if spawned {
                println!(
                    "[main] bake defer keep-old theme={} window={}x{} physical={}x{} scale={scale:.2}",
                    theme.id, width, height, physical_w, physical_h
                );
            }
            return;
        };
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        if prebaked
            && let Some(source) = cached_state.flatten()
        {
            loaded_custom = Some(source);
        }
        if let Some(source) = loaded_custom {
            self.custom_wallpaper = Some(source);
        }
        if prebaked {
            self.schedule_panel_warm(scale, cx);
        }
        if let Some(old) = self.textures.replace(textures) {
            super::retire_glass_images(window, [old.window_bg, old.card_bg]);
        }
        self.texture_theme = Some(theme.id);
        self.baked_theme = Some(theme.id);
        self.baked_scale = scale;
        self.window_size = (width, height);
        println!(
            "[main] bake theme={} window={}x{} physical={}x{} scale={scale:.2} ms={elapsed_ms:.1} prebaked={prebaked} deferred={deferred}",
            theme.id, width, height, physical_w, physical_h
        );
    }

    /// Smooth rail-pillar texture: horizontal falloff (Gaussian approximation of
    /// the CSS 12 px blur on the 9 px pillar) x smooth vertical 28 / 72 percent
    /// fade. A single texture avoids the banding of stacked quads.
    fn ensure_rail_pillar(
        &mut self,
        accent: Hsla,
        metrics: Metrics,
    ) -> std::sync::Arc<RenderImage> {
        let rgba: Rgba = accent.into();
        let key = (u64::from(rgba.r.to_bits()) << 40)
            ^ (u64::from(rgba.g.to_bits()) << 20)
            ^ u64::from(rgba.b.to_bits())
            ^ (u64::from(rgba.a.to_bits()) << 52);
        if let Some((cached, image)) = &self.rail_pillar
            && *cached == key
        {
            return image.clone();
        }
        let zoom = metrics.zoom.clamp(0.2, 4.0);
        let width = (64.0 * zoom).ceil().max(1.0) as u32;
        let height = (96.0 * zoom).ceil().max(1.0) as u32;
        let profile = |d: f32| 0.20 * (-(d / 16.0).powf(1.25)).exp();
        let floor = profile(64.0);
        let fade = 0.34;
        let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
        let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8;
        let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8;
        let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8;
        let image = RgbaImage::from_fn(width, height, |x, y| {
            let dx = (x as f32 + 0.5) / zoom;
            let alpha = (profile(dx) - floor).max(0.0);
            let dy = (y as f32 + 0.5) / zoom / 96.0;
            let v = if dy < fade {
                smooth(dy / fade)
            } else if dy > 1.0 - fade {
                smooth((1.0 - dy) / fade)
            } else {
                1.0
            };
            let a = (alpha * v).clamp(0.0, 1.0);
            image::Rgba([r, g, b, (a * 255.0).round() as u8])
        });
        let image = render_texture(image);
        self.rail_pillar = Some((key, image.clone()));
        image
    }

    fn set_diag_model_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.state.update(cx, |app, _| {
            app.set_diag_actual_model(text);
        });
    }

    fn open_diag(
        &mut self,
        device_id: String,
        anchor: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = self.state.update(cx, |app, cx| {
            let opened = app.open_diag_popover(&device_id, anchor);
            if opened {
                cx.notify();
            }
            opened
        });
        if opened {
            self.diag_model_field
                .update(cx, |field, cx| field.set_value(String::new(), window, cx));
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.state.read(cx).refreshing {
            return;
        }
        // 手动刷新：清掉成功读数的最小间隔节流，立刻重新询问设备。
        vxe_win::hid::clear_read_throttle();
        let started = self.state.update(cx, |app, cx| {
            let started = app.begin_refresh();
            cx.notify();
            started
        });
        if started {
            self.ensure_fx_ticker(cx);
        }
        cx.notify();
    }

    fn sync_photo_cards(&mut self, snap: &mut Snapshot, window: &Window, cx: &mut Context<Self>) {
        let app = self.state.read(cx);
        let revision = app.card_revision;
        if self.photo_revision != Some(revision) {
            let previous = &self.photo_cards;
            let cards: HashMap<_, _> = app
                .devices
                .iter()
                .filter_map(|device| {
                    let id = device.get("id")?.as_str()?;
                    let draft = super::surfaces::inspector::InspectorDraft::from_value(device);
                    let media = draft.has_image.then(|| {
                        previous
                            .get(id)
                            .and_then(|card| card.media.clone())
                            .unwrap_or_default()
                    });
                    Some((
                        id.to_owned(),
                        PhotoCardAppearance {
                            draft,
                            media,
                            preview: false,
                        },
                    ))
                })
                .collect();
            for (id, old) in previous.iter() {
                if cards.get(id).is_none_or(|card| card.media.is_none())
                    && let Some(media) = &old.media
                {
                    media.clear_on_next_frame(window);
                }
            }
            self.photo_cards = Rc::new(cards);
            self.photo_revision = Some(revision);
        }
        if self.photo_load != Some(revision) {
            self.photo_load = Some(revision);
            let ids: Vec<_> = self
                .photo_cards
                .iter()
                .filter(|(_, card)| card.media.is_some())
                .map(|(id, _)| id.clone())
                .collect();
            let previous = self.photo_sources.clone();
            self.photo_load_task = Some(cx.spawn_in(window, async move |view, cx| {
                let sources = cx
                    .background_executor()
                    .spawn(async move {
                        Arc::new(
                            ids.into_iter()
                                .filter_map(|id| {
                                    let source = PhotoSource::load(&id, previous.get(&id))?;
                                    Some((id, source))
                                })
                                .collect::<HashMap<_, _>>(),
                        )
                    })
                    .await;
                cx.update(|window, app| {
                    let _ = view.update(app, |view, cx| {
                        if view.photo_load != Some(revision) {
                            return;
                        }
                        view.photo_sources = sources;
                        for (id, card) in view.photo_cards.iter() {
                            if let Some(media) = &card.media {
                                let source = view
                                    .photo_sources
                                    .get(id)
                                    .map(|source| source.pixels.clone());
                                media.set_source(source, window);
                            }
                        }
                        cx.notify();
                    });
                })
                .ok();
            }));
        }
        let mut display = self.photo_cards.clone();
        if snap.page == MainPage::Devices
            && let Some(target) = app.inspector_target.as_deref()
            && let Some(saved) = app
                .devices
                .iter()
                .find(|d| d.get("id").and_then(Value::as_str) == Some(target))
            && let std::borrow::Cow::Owned(preview) = app.card_device_for_display(saved)
            && let Some(base) = display.get(target)
        {
            let appearance = base.for_preview(&preview);
            Rc::make_mut(&mut display).insert(target.to_owned(), appearance);
        }
        snap.photo_cards = Some(display);
    }

    /// Whether the view needs 60 fps frames (orb ripples / header spin / refresh ripple).
    fn anim_wanted(&self) -> bool {
        self.anim_page_orbs || self.anim_spin || self.anim_refresh
    }

    fn schedule_scroll_hide(&mut self, cx: &mut Context<Self>) {
        self.scroll_hide_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SCROLL_HIDE_MS))
                .await;
            let _ = view.update(cx, |_, cx| cx.notify());
        }));
    }

    /// Devices page: only card fallback orbs animate; a fully pictured grid is static.
    fn devices_page_orbs(snap: &Snapshot) -> bool {
        let Some(cards) = snap.photo_cards.as_ref() else {
            return true;
        };
        snap.statuses
            .iter()
            .filter(|status| is_shown(status, &snap.display_devices))
            .any(|status| {
                cards
                    .get(&status.id)
                    .is_none_or(|appearance| !appearance.has_picture())
            })
    }

    fn ensure_fx_ticker(&mut self, cx: &mut Context<Self>) {
        if self.fx_ticker {
            return;
        }
        self.fx_ticker = true;
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let still = view
                    .update(cx, |view, cx| {
                        let now = now_ms();
                        // Post-drop FLIP settles expire after 200 ms.
                        view.flip_settles
                            .retain(|_, settle| now - settle.start_ms < FLIP_SETTLE_MS);
                        let (refreshing, age, finish) = view
                            .state
                            .read(cx)
                            .refresh_clock(Instant::now());
                        let refresh_active =
                            veil::refresh_fx(refreshing, age, finish, false).active;
                        let mut active = refresh_active
                            || view.anim_refresh
                            || view.anim_spin
                            || (!cx.reduce_motion() && view.photo_grid_hover.active(now));
                        if view.drag_source.is_some() && !cx.has_active_drag() {
                            view.drag_source = None;
                            view.drag_target = None;
                        }
                        if view.drag_source.is_some() {
                            active = true;
                        }
                        if let Some(anim) = &view.page_anim {
                            if anim.clock.stage(now) == PageStage::Done {
                                println!(
                                    "[main] page transition done at +{:.0} ms",
                                    now - anim.clock.start_ms
                                );
                                view.page_anim = None;
                            } else {
                                active = true;
                            }
                        }
                        if view.sidebar_anim.is_some() {
                            if view.sidebar_anim.is_some_and(|clock| clock.active(now)) {
                                active = true;
                            } else {
                                view.sidebar_anim = None;
                            }
                        }
                        if view.glider_anim.is_some() {
                            if view.glider_anim.is_some_and(|clock| clock.active(now)) {
                                active = true;
                            } else {
                                view.glider_anim = None;
                            }
                        }
                        if !view.flip_settles.is_empty() {
                            active = true;
                        }
                        if !active {
                            view.fx_ticker = false;
                        }
                        cx.notify();
                        active
                    })
                    .unwrap_or(false);
                if !still {
                    break;
                }
            }
        })
        .detach();
    }

    /// Build the page host body for `snap` (current or frozen exiting page).
    #[allow(clippy::too_many_arguments)]
    fn page_body(
        &mut self,
        window: &mut Window,
        snap: &Snapshot,
        theme: &'static Theme,
        metrics: Metrics,
        tokens: &'static Tokens,
        style: ControlStyle,
        textures: &GlassTextures,
        window_size: (f32, f32),
        state: &Entity<AppState>,
        entity: &Entity<MainView>,
        now: f64,
    ) -> AnyElement {
        match snap.page {
            MainPage::Summary if snap.ui_style == "gallery" => {
                self.gallery
                    .render(snap, theme, metrics, window_size, entity, window)
            }
            MainPage::Summary => photo_summary_page(
                snap,
                theme,
                metrics,
                tokens,
                textures,
                window_size,
                entity,
                &self.flip_settles,
                self.drag_source.clone(),
                now,
            )
            .into_any_element(),
            MainPage::Devices => photo_devices_page(
                snap,
                theme,
                metrics,
                tokens,
                style,
                textures,
                window_size,
                entity,
                &self.rename_field,
                self.device_scroll,
                self.pending_delete.clone(),
                self.drag_target.clone(),
                self.drag_source.clone(),
                self.rename_id.clone(),
                &self.icon_lotties,
                &self.flip_settles,
                now,
            )
            .into_any_element(),
            MainPage::Settings => {
                let scroll = self.settings_scroll.clone();
                let fold_progress = [
                    self.icon_lottie("fold-display", self.fold_display, now),
                    self.icon_lottie("fold-scale", self.fold_scale, now),
                    self.icon_lottie("fold-popup-alert", self.fold_popup_alert, now),
                    self.icon_lottie("fold-tray-alert", self.fold_tray_alert, now),
                    self.icon_lottie("fold-tray-style", self.fold_tray_style, now),
                    self.icon_lottie("fold-taskbar-style", self.fold_taskbar_style, now),
                ];
                let tray_expand_fallback =
                    snap.tray_level_mode == "device" && self.tray_device_expand;
                let tray_expand_progress =
                    self.icon_lottie("seg-tray-level", tray_expand_fallback, now);
                let taskbar_expand_fallback = self.taskbar_pills_expand;
                let taskbar_expand_progress =
                    self.icon_lottie("seg-taskbar-device", taskbar_expand_fallback, now);
                settings_page(
                    snap,
                    theme,
                    metrics,
                    window.scale_factor(),
                    tokens,
                    style,
                    state,
                    entity,
                    textures,
                    window_size,
                    &scroll,
                    &self.settings_focus,
                    &self.settings_fields,
                    self.fold_display,
                    self.fold_scale,
                    self.fold_popup_alert,
                    self.fold_tray_alert,
                    self.fold_tray_style,
                    self.fold_taskbar_style,
                    self.tray_device_expand,
                    self.taskbar_pills_expand,
                    self.taskbar_drag_source.clone(),
                    self.taskbar_drag_target.clone(),
                    self.pending_ui_scale,
                    self.hotkey_error
                        .as_deref()
                        .or(self.hotkey_rebind_error.as_deref()),
                    self.hotkey_recording,
                    fold_progress,
                    tray_expand_progress,
                    taskbar_expand_progress,
                    self.reset_confirm.clone(),
                    &self.sound_names,
                )
                .into_any_element()
            }
        }
    }

    fn begin_rename(
        &mut self,
        id: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_delete = None;
        self.rename_id = Some(id.clone());
        self.rename_field.update(cx, |field, cx| {
            field.set_value(label, window, cx);
            field.focus(window, cx);
        });
        cx.notify();
        println!("[main] rename start {id}");
    }

    /// Commit the inline rename (Enter / field submit).
    fn commit_rename(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.rename_id.take() else {
            return;
        };
        window.blur(cx);
        let current = self
            .state
            .read(cx)
            .statuses
            .iter()
            .find(|status| status.id == id)
            .map(|status| status.label.clone())
            .unwrap_or_default();
        if let Some(label) = normalized_label(&text, &current) {
            self.state.update(cx, |app, cx| {
                let mut fields = Map::new();
                fields.insert("label".to_owned(), Value::String(label.clone()));
                match app.save_device_fields(&id, fields) {
                    Ok(()) => println!("[main] rename {id} -> {label}"),
                    Err(error) => eprintln!("[main] rename {id} failed: {error}"),
                }
                cx.notify();
            });
        }
        cx.notify();
    }

    /// Leave rename mode without writing.
    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.rename_id.take() {
            window.blur(cx);
            println!("[main] rename cancelled {id}");
            cx.notify();
        }
    }

    // ---------- Settings page commits ----------

    /// Commit one `HH:MM` schedule field; invalid input falls back to the store.
    fn commit_clock(
        &mut self,
        key: &'static str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = match key {
            "theme_light_at" => self.settings_fields.light_at.clone(),
            _ => self.settings_fields.dark_at.clone(),
        };
        let current = self
            .state
            .read(cx)
            .store
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned();
        let Some(next) = normalize_clock(text) else {
            field.update(cx, |field, cx| field.set_value(current, window, cx));
            return;
        };
        if next.as_str() != text {
            let reset = next.clone();
            field.update(cx, |field, cx| field.set_value(reset, window, cx));
        }
        if next != current {
            persist_store(&self.state, key, serde_json::json!(next), cx);
        }
    }

    /// Commit one free-text alert template (blur / Enter).
    fn commit_text_setting(
        &mut self,
        key: &'static str,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .state
            .read(cx)
            .store
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned();
        if text != current {
            persist_store(&self.state, key, serde_json::json!(text), cx);
        }
    }

    fn set_hotkey_draft(&mut self, text: &str, cx: &mut Context<Self>) {
        self.hotkey_draft = text.to_owned();
        self.hotkey_error = None;
        cx.notify();
    }

    fn toggle_hotkey_recording(&mut self, cx: &mut Context<Self>) {
        self.hotkey_recording = !self.hotkey_recording;
        self.hotkey_error = None;
        cx.notify();
    }

    fn capture_hotkey(&mut self, accelerator: String, window: &mut Window, cx: &mut Context<Self>) {
        self.hotkey_recording = false;
        self.hotkey_draft = accelerator.clone();
        self.settings_fields.hotkey.update(cx, |field, cx| {
            field.set_value(accelerator.clone(), window, cx)
        });
        cx.notify();
        println!("[main] hotkey captured {}", accelerator);
    }

    fn apply_hotkey(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let accelerator = self.hotkey_draft.trim().to_owned();
        if accelerator.is_empty() {
            self.hotkey_error = Some("请先录制或输入组合键".to_owned());
            cx.notify();
            return;
        }
        self.hotkey_error = None;
        crate::state::send_global_action(AppAction::RebindHotkey(accelerator));
        cx.notify();
    }

    fn save_pending_scale(&mut self, cx: &mut Context<Self>) {
        let Some(value) = self.pending_ui_scale.take() else {
            return;
        };
        persist_store(&self.state, "ui_scale", serde_json::json!(value), cx);
        cx.notify();
    }

    /// Drop the user-dragged main window size: the main window returns to the
    /// size for the configured `ui_scale` and the settings stepper re-enables.
    fn reset_main_window_size(&mut self, cx: &mut Context<Self>) {
        self.pending_ui_scale = None;
        let changed = self.state.update(cx, |app, cx| {
            let changed = app.set_window_size("main", None);
            if changed {
                cx.notify();
            }
            changed
        });
        if changed {
            crate::state::send_global_action(AppAction::MainScaleChanged);
        }
        cx.notify();
    }

    /// Hover bookkeeping for the reveal-on-hover controls.
    ///
    /// GPUI hitboxes are occlusive, so moving from a card onto one of its own
    /// buttons clears the card hover. The grace deadline keeps the controls
    /// visible while the pointer travels onto them.
    fn touch_hover(&mut self, id: &str, hovered: bool, cx: &mut Context<Self>) {
        let now = now_ms();
        if hovered {
            self.hover_id = Some(id.to_owned());
            self.hover_deadline_ms = now + HOVER_GRACE_MS as f64;
            cx.notify();
            return;
        }
        if self.hover_id.as_deref() != Some(id) {
            return;
        }
        self.hover_deadline_ms = now + HOVER_GRACE_MS as f64;
        let deadline = self.hover_deadline_ms;
        let target = id.to_owned();
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(HOVER_GRACE_MS + 30))
                .await;
            let _ = view.update(cx, |view, cx| {
                if view.hover_id.as_deref() == Some(target.as_str()) && now_ms() >= deadline {
                    view.hover_id = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Start / reverse one icon Lottie and keep repainting until it settles.
    ///
    /// The player starts from the opposite state on first use (the caller only
    /// reports flips), then follows Lottie reverse semantics: mid-flight toggles
    /// keep the current progress and reverse at the same frame speed.
    fn set_icon_lottie(&mut self, key: &str, on: bool, duration_ms: f32, cx: &mut Context<Self>) {
        let now = now_ms();
        self.icon_lotties
            .entry(key.to_owned())
            .or_insert_with(|| LottiePlay::new(!on, duration_ms))
            .set_target(on, now);
        cx.notify();
        if !self
            .icon_lotties
            .get(key)
            .is_some_and(|play| play.is_animating(now))
        {
            return;
        }
        let key = key.to_owned();
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let Ok(animating) = view.update(cx, |view, cx| {
                    let now = now_ms();
                    cx.notify();
                    view.icon_lotties
                        .get(&key)
                        .is_some_and(|play| play.is_animating(now))
                }) else {
                    break;
                };
                if !animating {
                    break;
                }
            }
        })
        .detach();
    }

    /// Sampled progress of one icon Lottie (`fallback` = resting state).
    fn icon_lottie(&self, key: &str, fallback: bool, now: f64) -> f32 {
        self.icon_lotties
            .get(key)
            .map(|play| play.sample(now))
            .unwrap_or(if fallback { 1.0 } else { 0.0 })
    }

    /// Arm / commit the two-click delete (3 s confirmation window).
    fn request_device_delete(&mut self, id: String, grace_ms: u64, cx: &mut Context<Self>) {
        let now = now_ms();
        match delete_click(self.pending_delete.as_ref(), &id, now) {
            DeleteAction::Delete => {
                self.pending_delete = None;
                self.remove_device(&id, cx);
            }
            DeleteAction::Arm => {
                let deadline = now + grace_ms as f64;
                self.pending_delete = Some(PendingDelete {
                    id: id.clone(),
                    deadline_ms: deadline,
                });
                if self.hover_id.as_deref() == Some(id.as_str()) {
                    self.hover_deadline_ms = deadline;
                }
                cx.notify();
                println!("[main] delete armed {id} ({grace_ms} ms)");
                cx.spawn(async move |view, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(grace_ms + 20))
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        if view.pending_delete.as_ref().is_some_and(|pending| {
                            pending.id == id && now_ms() >= pending.deadline_ms
                        }) {
                            view.pending_delete = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Remove the device from config/state (called on the confirmed second click).
    fn remove_device(&mut self, id: &str, cx: &mut Context<Self>) {
        self.state.update(cx, |app, cx| {
            match app.store.remove_device(id) {
                Ok(()) => {
                    app.devices = app.store.devices().to_vec();
                    app.devices_revision = app.devices_revision.wrapping_add(1);
                    app.statuses.retain(|status| status.id != id);
                    app.card_revision = app.card_revision.wrapping_add(1);
                    println!("[main] device removed {id}");
                }
                Err(error) => eprintln!("[main] device remove {id} failed: {error}"),
            }
            cx.notify();
        });
        if self.rename_id.as_deref() == Some(id) {
            self.rename_id = None;
        }
        if self.hover_id.as_deref() == Some(id) {
            self.hover_id = None;
        }
        self.drag_target = None;
        self.drag_source = None;
        cx.notify();
    }

    /// Commit a drag reorder: visible ids move; hidden (absent) slots keep theirs.
    fn commit_device_reorder(&mut self, source: String, target: String, cx: &mut Context<Self>) {
        if source == target {
            self.drag_target = None;
            self.drag_source = None;
            cx.notify();
            return;
        }
        let display = {
            let app = self.state.read(cx);
            let key = if app.page == MainPage::Devices {
                "display_devices"
            } else {
                "display_summary"
            };
            app.store
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("connected")
                .to_owned()
        };
        let before = {
            let app = self.state.read(cx);
            (
                app.page,
                app.sidebar_collapsed,
                f64::from(app.ui_scale()),
                visible_ids(&app.statuses, &display),
            )
        };
        self.state.update(cx, |app, cx| {
            let visible = visible_ids(&app.statuses, &display);
            let (Some(from), Some(to)) = (
                visible.iter().position(|id| id == &source),
                visible.iter().position(|id| id == &target),
            ) else {
                return;
            };
            let mut order = visible.clone();
            if !move_visible_id(&mut order, from, to) {
                return;
            }
            let reordered = reorder_statuses(&app.statuses, &order);
            let ids: Vec<String> = reordered.iter().map(|status| status.id.clone()).collect();
            match app.store.reorder_devices(&ids) {
                Ok(()) => {
                    app.statuses = reordered;
                    app.devices = app.store.devices().to_vec();
                    println!("[main] reorder {source} -> {target}");
                }
                Err(error) => eprintln!("[main] reorder failed: {error}"),
            }
            cx.notify();
        });
        self.drag_target = None;
        self.drag_source = None;
        // FLIP: animate every shifted card/row from its old slot to the new one
        // over 200 ms.
        let after = visible_ids(&self.state.read(cx).statuses, &display);
        if before.3 != after && matches!(before.0, MainPage::Devices | MainPage::Summary) {
            let (page, collapsed, ui_scale, before_ids) = before;
            let metrics = Metrics::main(ui_scale as f32);
            let sidebar_w = if collapsed { SIDEBAR_MIN_W } else { SIDEBAR_W };
            let content_w = summary_content_width(self.window_size.0, metrics, sidebar_w);
            let win_h = self.window_size.1;
            let position = |index: usize| -> (f32, f32) {
                match page {
                    MainPage::Devices => {
                        let page_h = page_height_design(win_h, metrics);
                        let available_h = (page_h - PHOTO_GRID_TOP - PHOTO_GRID_BOTTOM).max(120.0);
                        let cells = after.len().max(1) + 1;
                        let geometry = photo_grid_geometry(content_w, available_h, cells);
                        let (col, row) = (index % geometry.cols, index / geometry.cols);
                        (
                            col as f32 * (geometry.card_w + GRID_GAP),
                            row as f32 * (geometry.card_h + GRID_GAP),
                        )
                    }
                    // Summary photo cards: the centred overview-fit grid.
                    _ => {
                        let page_h = page_height_design(win_h, metrics);
                        let region_h = content_region_height(page_h);
                        let fit = photo_grid_fit(after.len().max(2), content_w, region_h);
                        let cols = fit.cols.max(1) as f32;
                        let (col, row) = (index as f32 % cols, (index as f32 / cols).floor());
                        (
                            col * (fit.card_width as f32 + GRID_GAP),
                            row * (fit.card_height as f32 + GRID_GAP),
                        )
                    }
                }
            };
            let now = now_ms();
            let mut settles = HashMap::new();
            for id in &after {
                let (Some(old), Some(new)) = (
                    before_ids.iter().position(|value| value == id),
                    after.iter().position(|value| value == id),
                ) else {
                    continue;
                };
                if old == new {
                    continue;
                }
                let (ox, oy) = position(old);
                let (nx, ny) = position(new);
                settles.insert(
                    id.clone(),
                    FlipSettle {
                        dx: ox - nx,
                        dy: oy - ny,
                        start_ms: now,
                    },
                );
            }
            if !settles.is_empty() {
                self.flip_settles = settles;
                self.ensure_fx_ticker(cx);
            }
        }
        cx.notify();
    }
}

struct RenderProbe(Instant);

impl RenderProbe {
    fn new() -> Self {
        Self(Instant::now())
    }
}

impl Drop for RenderProbe {
    fn drop(&mut self) {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        if *ENABLED.get_or_init(|| std::env::var_os("VXE_RENDER_LOG").is_some()) {
            let ms = self.0.elapsed().as_secs_f64() * 1_000.0;
            if ms > 4.0 {
                println!("[render] main {ms:.1}ms at {:.0}", now_ms());
            }
        }
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Triggers::reset_layout(cx);
        let _render_probe = RenderProbe::new();
        let app = self.state.read(cx);
        let mut snap = snapshot(app);
        let library_eligible = app.page == MainPage::Devices && snap.ui_style != "minimal";
        let reset_revision = app.settings_reset_revision;
        if self.taskbar_drag_source.is_some() && !cx.has_active_drag() {
            self.taskbar_drag_source = None;
            self.taskbar_drag_target = None;
        }
        if self.library_eligible == Some(true) && !library_eligible {
            crate::state::send_global_action(AppAction::Hide(SurfaceId::Library));
        }
        self.library_eligible = Some(library_eligible);
        if self.settings_reset_seen != reset_revision {
            self.settings_reset_seen = reset_revision;
            self.pending_ui_scale = None;
            self.fold_display = false;
            self.fold_scale = false;
            self.fold_popup_alert = false;
            self.fold_tray_alert = false;
            self.fold_tray_style = false;
            self.fold_taskbar_style = false;
            self.tray_device_expand = false;
            self.taskbar_pills_expand = false;
            self.taskbar_drag_source = None;
            self.taskbar_drag_target = None;
            self.hotkey_recording = false;
            self.hotkey_error = None;
            self.hotkey_draft.clone_from(&snap.hotkey);
            for (field, value) in [
                (&self.settings_fields.light_at, &snap.theme_light_at),
                (&self.settings_fields.dark_at, &snap.theme_dark_at),
                (&self.settings_fields.alert_title, &snap.alert_title),
                (&self.settings_fields.alert_subtitle, &snap.alert_subtitle),
                (&self.settings_fields.hotkey, &snap.hotkey),
            ] {
                field.update(cx, |field, cx| field.set_value(value.clone(), window, cx));
            }
        }
        // A custom main window size disables the scale stepper: any pending
        // (unsaved) scale change is dropped so the row shows the saved value.
        if snap.custom_main_size && self.pending_ui_scale.is_some() {
            self.pending_ui_scale = None;
        }
        if snap.ui_style == "minimal" {
            if let Some(triggers) = cx.try_global::<Triggers>() {
                snap.active_config = triggers.active.get(&SurfaceId::Inspector).cloned();
            }
            return self.render_minimal(window, cx, snap);
        }
        crate::views::minimal_style::sync_button_motion(false);
        let gallery_active = snap.page == MainPage::Summary && snap.ui_style == "gallery";
        if gallery_active || snap.page != MainPage::Settings {
            self.sync_photo_cards(&mut snap, window, cx);
        }
        if snap.page != MainPage::Devices && std::mem::take(&mut self.photo_editing) {
            crate::state::send_global_action(AppAction::Hide(SurfaceId::Inspector));
        }
        snap.photo_editing = self.photo_editing;
        if let Some(triggers) = cx.try_global::<Triggers>() {
            snap.active_config = triggers.active.get(&SurfaceId::Inspector).cloned();
        }
        self.hotkey_rebind_error = self.state.read(cx).hotkey_rebind_error.clone();
        let refresh_started = self.state.read(cx).refresh_started;
        let theme = theme_static(snap.theme);
        let motion = window_motion::frame(self.state.read(cx), SurfaceId::Main);
        let metrics = window_motion::metrics(Metrics::main(snap.ui_scale), &motion);
        let window_scale = window.scale_factor();
        if (self.observed_scale - window_scale).abs() > f32::EPSILON {
            self.observed_scale = window_scale;
            crate::state::send_global_action(AppAction::MainScaleChanged);
        }
        let tokens = theme.tokens();
        let style = ControlStyle::new(*theme, metrics);

        let viewport = window.viewport_size();
        let mut width = f32::from(viewport.width);
        let mut height = f32::from(viewport.height);
        if width <= 0.0 || height <= 0.0 {
            width = metrics.s(CANVAS_W);
            height = metrics.s(CANVAS_H);
        }
        // The first render can observe a transient default viewport before GPUI
        // applies the off-screen creation bounds; wait until the viewport is the
        // size the shell placed so the glass textures are baked for the real
        // client area. Later user resizes happen after `ready` is set.
        let expected = self.expected_viewport.get();
        if !self.ready.get()
            && ((width - expected.0).abs() > 1.0 || (height - expected.1).abs() > 1.0)
        {
            // Stay invisible until the real viewport is known; the shell keeps
            // this window off-screen until `ready` is set (no placeholder flash).
            return div().size_full();
        }
        // Theme / DPI / wallpaper changes bake immediately. A window-size
        // change keeps the existing texture and lets paint_image stretch it
        // into the live bounds (no re-bake or crop jump when the drag stops).
        let non_size_change = self.baked_theme != Some(snap.theme)
            || self.baked_scale != window.scale_factor()
            || self.background_revision != Some(self.state.read(cx).background_revision);
        if non_size_change {
            self.bake(theme, window, cx);
        } else if self.window_size != (width, height) {
            self.window_size = (width, height);
        }
        let Some(textures) = self.textures.clone() else {
            return div().size_full();
        };
        // The shell keeps the cold-start window shape-clipped until `ready`
        // flips; flip it only once this frame has actually gone to the screen
        // (the next-frame callback runs after this frame's present), so the
        // reveal never exposes a built tree that has not been painted yet.
        if !self.ready.get() {
            let ready = self.ready.clone();
            window.on_next_frame(move |_, _| ready.set(true));
        }
        self.anim_page_orbs = match snap.page {
            MainPage::Summary => {
                !gallery_active && summary_orbs_wanted(&snap.statuses, &snap.display_summary)
            }
            MainPage::Devices => Self::devices_page_orbs(&snap),
            MainPage::Settings => false,
        };

        // Refresh effect (soft ripple) is driven purely by the global refresh
        // clock so header clicks, RefreshNow from previews and periodic
        // refreshes all animate every visible surface.
        let now = now_ms();
        let page_freeze = self.state.read(cx).page_freeze;
        let sidebar_freeze = self.state.read(cx).sidebar_freeze;
        let reduce_motion = cx.reduce_motion();
        let (refreshing, refresh_age_ms, refresh_finish_age_ms) =
            self.state.read(cx).refresh_clock(Instant::now());
        let refresh_fx = veil::refresh_fx(
            refreshing,
            refresh_age_ms,
            refresh_finish_age_ms,
            reduce_motion,
        );
        self.anim_refresh = refresh_fx.active;
        snap.refresh_fx = refresh_fx;
        self.painted = true;
        let dark = snap.theme == ThemeId::Dark;
        let theme_toggle = self
            .theme_toggle_motion
            .get_or_insert_with(|| ThemeToggleMotion::new(dark));
        theme_toggle.set_dark(dark, now);
        let sun_amount = if reduce_motion {
            f32::from(u8::from(dark))
        } else {
            theme_toggle.sun_amount(now)
        };
        let theme_morph_active = !reduce_motion && theme_toggle.active(now);
        let show_photo_tools = shows_photo_edit_toggle(snap.page);
        if !show_photo_tools {
            self.photo_grid_hover = GridHover::default();
        }
        let grid_scales =
            self.photo_grid_hover
                .scales(if reduce_motion { f64::INFINITY } else { now });
        let spin_ms = refresh_started.map(|start| start.elapsed().as_secs_f32() * 1000.0);
        let spin_active = spin_ms.is_some_and(|ms| ms < 1330.0);
        let spin_deg = spin_ms
            .map(vxe_ui::motion::refresh_spin_rotation)
            .unwrap_or(0.0);
        self.anim_spin = spin_active;
        if !self.anim_ticker && self.anim_wanted() && window.is_visible() {
            self.anim_ticker = true;
            cx.spawn_in(window, async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    let active = cx
                        .update(|window, app| {
                            weak.update(app, |view, cx| {
                                let active = window.is_visible() && view.anim_wanted();
                                if active {
                                    cx.notify();
                                } else {
                                    view.anim_ticker = false;
                                }
                                active
                            })
                            .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    if !active {
                        break;
                    }
                }
            })
            .detach();
        }

        let texture = textures.window_bg.clone();
        // Layout follows the live viewport; the texture keeps its baked pixels
        // and paint_image stretches it into the new bounds.
        let window_size = (width, height);
        let state = self.state.clone();
        let entity = cx.entity();

        // Out-in page transition: a page change freezes the old snapshot for
        // the 140 ms exit, then the new page enters from 6 px.
        let kind = snap.page;
        if let Some(pin_ms) = page_freeze {
            let from = self.last_snap.clone().unwrap_or_else(|| snap.clone());
            self.page_anim = Some(PageAnim {
                from,
                clock: PageClock {
                    start_ms: now - f64::from(pin_ms),
                },
            });
        } else if self.painted
            && let (Some(previous), Some(previous_snap)) = (self.last_kind, self.last_snap.as_ref())
            && previous != kind
        {
            println!("[main] page transition {:?}->{:?}", previous, kind);
            self.page_anim = Some(PageAnim {
                from: previous_snap.clone(),
                clock: PageClock { start_ms: now },
            });
            self.ensure_fx_ticker(cx);
        }
        if self
            .last_kind
            .is_some_and(|previous_page| page_change_discards_pending_scale(previous_page, snap.page))
        {
            self.pending_ui_scale = None;
            if let Some(id) = self.state.read(cx).scale_preview {
                crate::state::send_global_action(AppAction::ScalePreviewHide(id));
            }
        }
        let previous_replay = self.photo_replay;
        if self.last_kind != Some(kind) || reduce_motion || page_freeze.is_some() {
            self.photo_replay = photo_replay_start(
                kind,
                self.page_anim.as_ref().map(|anim| anim.clock),
                !gallery_active && !reduce_motion && page_freeze.is_none(),
            );
        }
        if self
            .photo_replay
            .is_some_and(|start| now >= start + PHOTO_ROTATE_MS)
        {
            self.photo_replay = None;
        }
        if previous_replay.is_some() && previous_replay != self.photo_replay {
            for card in self.photo_cards.values() {
                if let Some(media) = &card.media {
                    media.raster.borrow_mut().clear_replay(window);
                }
            }
        }
        snap.photo_replay = self.photo_replay;
        self.last_kind = Some(kind);
        self.last_snap = Some(snap.clone());
        if page_freeze.is_none()
            && self
                .page_anim
                .as_ref()
                .is_some_and(|anim| anim.clock.stage(now) == PageStage::Done)
        {
            self.page_anim = None;
        }
        let page_stage = self
            .page_anim
            .as_ref()
            .map(|anim| anim.clock.stage(now))
            .unwrap_or(PageStage::Done);

        // Sidebar width + rail glider animations: the sidebar only transitions its
        // width (0.26 s `--ease`); children switch to the collapsed layout instantly,
        // The glider travels with the 0.5 s overshoot.
        let base_sidebar = if snap.collapsed {
            SIDEBAR_MIN_W
        } else {
            SIDEBAR_W
        };
        let page_index = nav_index(snap.page);
        if self.painted {
            if let Some(previous) = self.last_collapsed
                && previous != snap.collapsed
            {
                let from = if previous { SIDEBAR_MIN_W } else { SIDEBAR_W };
                println!("[main] sidebar anim {from}->{base_sidebar}");
                self.sidebar_anim = Some(SidebarClock {
                    start_ms: now,
                    from,
                    to: base_sidebar,
                });
                self.ensure_fx_ticker(cx);
            }
            if let Some(previous) = self.last_glider
                && previous != page_index
            {
                println!("[main] glider anim {previous}->{page_index}");
                self.glider_anim = Some(GliderClock {
                    start_ms: now,
                    from: previous,
                    to: page_index,
                });
                self.ensure_fx_ticker(cx);
            }
        }
        self.last_collapsed = Some(snap.collapsed);
        self.last_glider = Some(page_index);
        if self.sidebar_anim.is_some_and(|clock| !clock.active(now)) {
            self.sidebar_anim = None;
        }
        if self.glider_anim.is_some_and(|clock| !clock.active(now)) {
            self.glider_anim = None;
        }
        snap.sidebar_w = if let Some(progress) = sidebar_freeze {
            SIDEBAR_W + (SIDEBAR_MIN_W - SIDEBAR_W) * progress
        } else {
            self.sidebar_anim
                .map(|clock| clock.width(now))
                .unwrap_or(base_sidebar)
        };
        let glider_index = self
            .glider_anim
            .map(|clock| clock.index(now))
            .unwrap_or(page_index);

        let page_h = page_height_design(height, metrics);
        if gallery_active && window.is_visible() {
            // Only hand over the pre-bake once its stamp matches the CURRENT
            // theme; taking it every frame would discard it before the switch
            // and force a synchronous re-bake on the switch frame.
            let revision = self.state.read(cx).card_revision;
            let density =
                (Metrics::main(snap.ui_scale).zoom * window.scale_factor() * 1.5).clamp(1.25, 2.5);
            let want = (snap.theme, revision, density.to_bits());
            let prebaked = if self
                .prebaked_gallery
                .as_ref()
                .is_some_and(|(stamp, _)| *stamp == want)
            {
                self.prebaked_gallery.take()
            } else {
                None
            };
            self.gallery.update(
                &snap,
                revision,
                now,
                reduce_motion || page_freeze.is_some(),
                prebaked,
                window,
                cx,
            );
        } else {
            self.gallery.stop(window);
        }
        // Devices page: clamp the transient states and derive the grid/content
        // heights from the real viewport before rendering.
        if self
            .pending_delete
            .as_ref()
            .is_some_and(|pending| now >= pending.deadline_ms)
        {
            self.pending_delete = None;
        }
        if snap.page == MainPage::Devices {
            let visible_count = page_counts(&snap.statuses, &snap.display_devices).0;
            let content_w = summary_content_width(width, metrics, snap.sidebar_w);
            let available_h = (page_h - PHOTO_GRID_TOP - PHOTO_GRID_BOTTOM).max(120.0);
            let cells = if visible_count == 0 {
                2
            } else {
                visible_count + 1
            };
            let geometry = photo_grid_geometry(content_w, available_h, cells);
            self.device_scroll.content_height = metrics.s(geometry.content_h);
            self.device_scroll.viewport_height = metrics.s(page_h - PHOTO_GRID_BOTTOM);
            self.device_scroll.clamp_offset();
        }

        if let Some(start) = snap.photo_replay {
            // Prepare the unrotated first sample during exit. Subsequent samples
            // follow the paint clock; the replay outlasts the page fade.
            if now < start && previous_replay != Some(start) {
                warm_photo_replay(
                    &snap,
                    (width, height),
                    metrics,
                    self.device_scroll,
                    start,
                    window,
                    cx,
                );
            }
            window.request_animation_frame();
        }

        let rail_pillar = self.ensure_rail_pillar(tokens.accent().into(), metrics);
        let sidebar = sidebar(
            &snap,
            metrics,
            tokens,
            &state,
            glider_index,
            Some(&rail_pillar),
            window.scale_factor(),
        );
        let header = header(
            &snap,
            metrics,
            tokens,
            style,
            &entity,
            &self.theme_button_bounds,
            &self.refresh_button_bounds,
            sun_amount,
            grid_scales,
            spin_deg,
            (width / metrics.zoom - snap.sidebar_w - 44.0).max(0.0),
        );
        if snap.page == MainPage::Settings {
            let enabled = snap.hotkey_enabled;
            self.settings_fields
                .hotkey
                .update(cx, |field, cx| field.set_disabled(!enabled, cx));
        }
        let page: AnyElement = {
            let painted_snapshot = if matches!(page_stage, PageStage::Exit { .. }) {
                self.page_anim.as_ref().map(|anim| anim.from.clone())
            } else {
                Some(snap.clone())
            };
            let body = painted_snapshot
                .map(|painted| {
                    self.page_body(
                        window,
                        &painted,
                        theme,
                        metrics,
                        tokens,
                        style,
                        &textures,
                        window_size,
                        &state,
                        &entity,
                        now,
                    )
                })
                .unwrap_or_else(|| div().into_any_element());
            match page_stage {
                PageStage::Exit { opacity, offset_y } | PageStage::Enter { opacity, offset_y } => {
                    div()
                        .relative()
                        .size_full()
                        .top(px(metrics.s(offset_y)))
                        .opacity(opacity)
                        .child(body)
                        .into_any_element()
                }
                PageStage::Done => body,
            }
        };
        let ripple_layer = (!reduce_motion && refresh_fx.active).then(|| {
            let origin = main_refresh_origin(self.refresh_button_bounds.get(), width, metrics);
            let image = self
                .ripple_ring
                .get_or_insert_with(veil::ripple_ring_texture)
                .clone();
            veil::ripple_layer(
                origin,
                metrics.zoom,
                refresh_fx.rings,
                image,
                metrics.s(vxe_ui::metrics::MAIN_CORNER_RADIUS),
            )
        });

        let rim = Hsla::from(Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.14,
        });

        // Interaction animations (sidebar width, rail glider, page/refresh, drag)
        // are clock-sampled; drive them from the compositor's animation frame so
        // cadence follows the display instead of drifting on 16 ms timers.
        if self.sidebar_anim.is_some()
            || self.glider_anim.is_some()
            || self.page_anim.is_some()
            || self.anim_refresh
            || self.anim_spin
            || theme_morph_active
            || self.drag_source.is_some()
            || !self.flip_settles.is_empty()
        {
            window.request_animation_frame();
        }

        let style_fade = self.style_fade_opacity(&snap.ui_style, cx);
        self.diag_model_field
            .update(cx, |field, cx| field.set_style(style, cx));
        let diag_layer = {
            let app = self.state.read(cx);
            super::diag::render_layers(
                &self.state,
                &self.diag_model_field,
                app,
                theme,
                tokens,
                metrics,
                window_size,
                crate::state::DiagOrigin::Main,
            )
        };
        window_motion::wrap(
            div()
                .relative()
                .size_full()
                .overflow_hidden()
                .opacity(style_fade)
                .rounded(px(metrics.s(vxe_ui::metrics::MAIN_CORNER_RADIUS)))
                .font_family(FONT_BODY)
                .child(
                    window_texture(
                        texture,
                        window_size,
                        vxe_ui::metrics::MAIN_CORNER_RADIUS,
                        metrics,
                    )
                    .into_any_element(),
                )
                .child(
                    div()
                        .relative()
                        .size_full()
                        .flex()
                        .flex_row()
                        .child(sidebar)
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .h_full()
                                .min_w(px(0.0))
                                .pl(px(metrics.s(20.0)))
                                .pr(px(metrics.s(24.0)))
                                .pb(px(metrics.s(6.0)))
                                .flex()
                                .flex_col()
                                .child(header)
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_h(px(0.0))
                                        .w_full()
                                        .pt(px(metrics.s(2.0)))
                                        .overflow_hidden()
                                        .child(page),
                                ),
                        ),
                )
                .when_some(ripple_layer, |el, layer| el.child(layer))
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(metrics.s(vxe_ui::metrics::MAIN_CORNER_RADIUS)))
                        .border_1()
                        .border_color(tokens.window_stroke())
                        .shadow(vec![
                            BoxShadow::new(px(0.0), px(metrics.s(1.0)), rim).inset(),
                        ]),
                )
                .when_some(diag_layer, |el, layer| el.child(layer)),
            &motion,
            metrics,
        )
    }
}

// ---------------------------------------------------------------------------
// Refresh ripple
// ---------------------------------------------------------------------------

/// Header refresh-button centre in logical window pixels; falls back to the
/// refresh action slot (right padding 24 + four 44 px buttons, center y 42).
fn main_refresh_origin(bounds: Option<Bounds<Pixels>>, window_w: f32, metrics: Metrics) -> (f32, f32) {
    bounds.map_or((window_w - metrics.s(142.0), metrics.s(42.0)), |b| {
        (
            f32::from(b.origin.x + b.size.width / 2.0),
            f32::from(b.origin.y + b.size.height / 2.0),
        )
    })
}

/// White highlight border + expanding pulse ring drawn over a photo card.
fn refresh_card_overlay(
    metrics: Metrics,
    tokens: &'static Tokens,
    fx: &RefreshFx,
) -> Option<Div> {
    if fx.glow <= 0.001 && fx.pulse.is_none() {
        return None;
    }
    let mut shadows = Vec::new();
    if fx.glow > 0.001 {
        shadows.push(
            BoxShadow::new(px(0.0), px(0.0), Hsla::from(Rgba { r: 1.0, g: 1.0, b: 1.0, a: 0.45 * fx.glow }))
                .spread_radius(px(metrics.s(1.5))),
        );
    }
    if let Some((spread, alpha)) = fx.pulse {
        shadows.push(
            BoxShadow::new(px(0.0), px(0.0), Hsla::from(Rgba { r: 1.0, g: 1.0, b: 1.0, a: alpha }))
                .spread_radius(px(metrics.s(spread))),
        );
    }
    Some(
        div()
            .absolute()
            .inset_0()
            .rounded(px(metrics.s(tokens.r_panel())))
            .border(px(metrics.s(1.0)))
            .border_color(Hsla::from(Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.85 * fx.glow,
            }))
            .shadow(shadows),
    )
}

/// Mix a battery-number colour toward the accent and lift it by up to 2 px
/// while the post-refresh bump plays (weight 0..1).
pub(super) fn bumped_pct_color(base: Hsla, accent: Hsla, weight: f32) -> Hsla {
    if weight <= 0.0 { base } else { color_mix(accent, base, weight) }
}

pub(super) fn bump_lift(weight: f32) -> f32 {
    -2.0 * weight
}

// ---------------------------------------------------------------------------
// Snapshot
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Snapshot {
    data: Rc<SnapshotData>,
    sidebar_w: f32,
    photo_cards: Option<Rc<HashMap<String, PhotoCardAppearance>>>,
    photo_replay: Option<f64>,
    photo_editing: bool,
    active_config: Option<String>,
    refresh_fx: RefreshFx,
}

impl std::ops::Deref for Snapshot {
    type Target = SnapshotData;

    fn deref(&self) -> &Self::Target {
        &self.data
    }
}

struct SnapshotData {
    theme: ThemeId,
    page: MainPage,
    collapsed: bool,
    refreshing: bool,
    last_refresh: Option<String>,
    statuses: Vec<BatteryStatus>,
    devices: usize,
    good: i32,
    warn: i32,
    band_colors: logic::BandColors,
    refresh_seconds: u64,
    ui_scale: f32,
    /// User-configured `ui_scale` shown in settings (before screen-fit cap).
    ui_scale_saved: f32,
    /// The main window has a user-dragged size in `window_sizes.main`.
    custom_main_size: bool,
    scale_preview: Option<SurfaceId>,
    display_summary: String,
    display_devices: String,
    notify_low: bool,
    notify_level: i32,
    notify_interval: i32,
    alert_mode: String,
    tray_taskbar_mode: String,
    taskbar_style: String,
    taskbar_color: String,
    taskbar_device_mode: String,
    taskbar_selected: Vec<String>,
    tray_icon_style: String,
    tray_device_count: usize,
    tray_level_mode: String,
    tray_blink_seconds: u64,
    autostart: bool,
    autostart_error: Option<String>,
    hotkey_enabled: bool,
    hotkey: String,
    ui_style: String,
    theme_mode: String,
    theme_light_at: String,
    theme_dark_at: String,
    hover_delay: f64,
    popup_scale: f32,
    tip_scale: f32,
    alert_scale: f32,
    alert_sound: bool,
    alert_sound_file: String,
    alert_title: String,
    alert_subtitle: String,
    alert_pos: Option<(i32, i32)>,
    tray_level_device: String,
    device_options: Vec<(String, String)>,
}

fn snapshot(state: &AppState) -> Snapshot {
    let ui_style = crate::views::minimal_style::store_ui_style(&state.store).to_owned();
    let page = if ui_style == "minimal" && state.page == MainPage::Devices {
        MainPage::Summary
    } else {
        state.page
    };
    let data = SnapshotData {
        theme: state.theme,
        page,
        collapsed: state.sidebar_collapsed,
        refreshing: state.refreshing,
        last_refresh: state.last_refresh.clone(),
        statuses: state.statuses.clone(),
        devices: state.devices.len(),
        good: state.store.good_level(),
        warn: state.store.warn_level(),
        band_colors: super::surfaces::panels::band_colors_from(
            state.store.get("band_colors").and_then(Value::as_object),
        ),
        refresh_seconds: state.store.refresh_seconds(),
        ui_scale: state.ui_scale(),
        ui_scale_saved: state.configured_ui_scale(),
        custom_main_size: state.custom_main_size(),
        scale_preview: state.scale_preview,
        display_summary: state
            .store
            .get("display_summary")
            .and_then(|value| value.as_str())
            .unwrap_or("connected")
            .to_owned(),
        display_devices: state
            .store
            .get("display_devices")
            .and_then(|value| value.as_str())
            .unwrap_or("connected")
            .to_owned(),
        notify_low: state
            .store
            .get("notify_low")
            .and_then(|value| value.as_bool())
            .unwrap_or(true),
        notify_level: state.store.notify_level(),
        notify_interval: state.store.notify_interval_minutes(),
        alert_mode: state.store.alert_mode().to_owned(),
        tray_taskbar_mode: state.store.tray_taskbar_mode().to_owned(),
        taskbar_style: state.store.taskbar_style().to_owned(),
        taskbar_color: state.store.taskbar_color().to_owned(),
        taskbar_device_mode: state.store.taskbar_device_mode().to_owned(),
        taskbar_selected: state.store.taskbar_selected(),
        tray_icon_style: state.store.tray_icon_style().to_owned(),
        tray_device_count: state.store.tray_device_count(),
        tray_level_mode: state.store.tray_level_mode().to_owned(),
        tray_blink_seconds: state.store.tray_blink_seconds(),
        autostart: state
            .store
            .get("autostart")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        autostart_error: state.autostart_error.clone(),
        hotkey_enabled: state
            .store
            .get("hotkey_enabled")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        hotkey: state
            .store
            .get("hotkey")
            .and_then(|value| value.as_str())
            .unwrap_or("ctrl+alt+d")
            .to_owned(),
        ui_style,
        theme_mode: match state.store.theme_mode() {
            vxe_core::config::ThemeMode::System => "system",
            vxe_core::config::ThemeMode::Schedule => "schedule",
            vxe_core::config::ThemeMode::Manual => "manual",
        }
        .to_owned(),
        theme_light_at: state
            .store
            .get("theme_light_at")
            .and_then(|value| value.as_str())
            .unwrap_or("07:00")
            .to_owned(),
        theme_dark_at: state
            .store
            .get("theme_dark_at")
            .and_then(|value| value.as_str())
            .unwrap_or("19:00")
            .to_owned(),
        hover_delay: state.store.hover_delay(),
        popup_scale: state.store.popup_scale() as f32,
        tip_scale: state.store.tip_scale() as f32,
        alert_scale: state.store.alert_scale() as f32,
        alert_sound: state.store.alert_sound(),
        alert_sound_file: state.store.alert_sound_file(),
        alert_title: state
            .store
            .get("alert_title")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned(),
        alert_subtitle: state
            .store
            .get("alert_subtitle")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned(),
        alert_pos: state.store.alert_pos(),
        tray_level_device: state.store.tray_level_device(),
        device_options: state
            .devices
            .iter()
            .filter_map(|device| {
                let id = device.get("id").and_then(|value| value.as_str())?;
                let label = device
                    .get("label")
                    .and_then(|value| value.as_str())
                    .filter(|label| !label.is_empty())
                    .unwrap_or(id);
                Some((id.to_owned(), label.to_owned()))
            })
            .collect(),
    };
    Snapshot {
        data: Rc::new(data),
        sidebar_w: if state.sidebar_collapsed {
            SIDEBAR_MIN_W
        } else {
            SIDEBAR_W
        },
        photo_cards: None,
        photo_replay: None,
        photo_editing: false,
        active_config: None,
        refresh_fx: RefreshFx::default(),
    }
}

/// Cached `&'static Theme` per theme id (the primitives take `&Theme`).
fn theme_static(id: ThemeId) -> &'static Theme {
    static DARK: OnceLock<Theme> = OnceLock::new();
    static LIGHT: OnceLock<Theme> = OnceLock::new();
    if id.is_light() {
        LIGHT.get_or_init(Theme::light)
    } else {
        DARK.get_or_init(Theme::dark)
    }
}

// ---------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------

/// Nav index (summary = 0, devices = 1, settings = 2) for the rail glider.
fn nav_index(page: MainPage) -> f32 {
    match page {
        MainPage::Summary => 0.0,
        MainPage::Devices => 1.0,
        MainPage::Settings => 2.0,
    }
}

fn sidebar(
    snap: &Snapshot,
    metrics: Metrics,
    tokens: &'static Tokens,
    state: &Entity<AppState>,
    glider_index: f32,
    rail_pillar: Option<&std::sync::Arc<RenderImage>>,
    scale: f32,
) -> Div {
    let collapsed = snap.collapsed;
    let width = snap.sidebar_w;
    let ink: Hsla = tokens.ink().into();
    let ink2: Hsla = tokens.ink2().into();
    let accent: Hsla = tokens.accent().into();
    let ctrl_line = tokens.color("ctrl-line");
    let state_brand = state.clone();
    let state_nav = state.clone();

    // Brand block: 54 px tray artwork and a single `VXE` mark.
    let icon_px = metrics.s(if collapsed { 32.4 } else { 54.0 });
    let icon = assets::app_icon_at(snap.theme, true, icon_px, scale);
    let icon_px = (icon_px * scale).round() / scale;
    let mut brand = div()
        .id("sidebar-brand")
        .absolute()
        .top(px(metrics.s(10.0)))
        .left_0()
        .w(px(metrics.s(width)))
        .h(px(metrics.s(120.0)))
        .flex()
        .items_center()
        .gap(px(metrics.s(10.8)))
        .child(
            div()
                .id("sidebar-logo")
                .occlude()
                .cursor_pointer()
                .on_click(move |_, _, cx| toggle_sidebar(&state_brand, cx))
                .flex_none()
                .size(px(metrics.s(54.0)))
                .flex()
                .items_center()
                .justify_center()
                .when_some(icon, |el, image| {
                    el.child(
                        img(ImageSource::Render(image))
                            .w(px(icon_px))
                            .h(px(icon_px))
                            .object_fit(ObjectFit::Contain),
                    )
                }),
        );
    if collapsed {
        brand = brand.justify_center().pb(px(metrics.s(8.0)));
    } else {
        brand = brand.pl(px(metrics.s(30.0))).pb(px(metrics.s(8.0))).child(
            div()
                .relative()
                .top(px(metrics.s(-3.0)))
                .child(tracked_text(
                    "VXE",
                    TextSpec::new(FONT_BODY, 18.0, FontWeight::EXTRA_BOLD).scaled(metrics),
                    TRACK_LOGO,
                    ink,
                )),
        );
    }

    let mut nav = div()
        .absolute()
        .top(px(metrics.s(NAV_TOP)))
        .left(px(metrics.s(if collapsed { 0.0 } else { 24.0 })))
        .w(px(metrics.s(if collapsed { 60.0 } else { 152.0 })))
        .flex()
        .flex_col();

    // Left-edge light rail + glider: 1 px rail/core with vertical fades, accent glow on the
    // core, a 9 px light pillar (150 % row height; the CSS 12 px blur is
    // approximated with layered gradients) and the 210 px horizontal bloom.
    // Items paint above all of it; the glider itself is decorative only.
    let rail_x = if collapsed { 0.0 } else { -24.0 };
    let glider_top = glider_index * NAV_ROW_H;
    let transparent = |color: Hsla| -> Hsla {
        let mut color = color;
        color.a = 0.0;
        color
    };
    // Three-stop vertical gradient (transparent → color → transparent) at
    // `fade_ratio`; 0.5 collapses to two halves.
    let vertical_gradient = {
        move |x: f32,
              y: f32,
              w: f32,
              h: f32,
              color: Hsla,
              fade_ratio: f32,
              out: &mut Vec<AnyElement>| {
            let clear = transparent(color);
            let fade_h = h * fade_ratio;
            let mid_h = (h - fade_h * 2.0).max(0.0);
            out.push(
                div()
                    .absolute()
                    .left(px(metrics.s(x)))
                    .top(px(metrics.s(y)))
                    .w(px(metrics.s(w)))
                    .h(px(metrics.s(fade_h)))
                    .bg(linear_gradient(
                        0.0,
                        linear_color_stop(clear, 0.0),
                        linear_color_stop(color, 1.0),
                    ))
                    .into_any_element(),
            );
            if mid_h > 0.01 {
                out.push(
                    div()
                        .absolute()
                        .left(px(metrics.s(x)))
                        .top(px(metrics.s(y + fade_h)))
                        .w(px(metrics.s(w)))
                        .h(px(metrics.s(mid_h)))
                        .bg(solid_background(color))
                        .into_any_element(),
                );
            }
            out.push(
                div()
                    .absolute()
                    .left(px(metrics.s(x)))
                    .top(px(metrics.s(y + h - fade_h)))
                    .w(px(metrics.s(w)))
                    .h(px(metrics.s(fade_h)))
                    .bg(linear_gradient(
                        0.0,
                        linear_color_stop(color, 0.0),
                        linear_color_stop(clear, 1.0),
                    ))
                    .into_any_element(),
            );
        }
    };

    let mut rail: Vec<AnyElement> = Vec::new();
    let nav_glow: Hsla = tokens.color("nav-glow").into();
    vertical_gradient(
        rail_x,
        0.0,
        1.0,
        NAV_ROW_H * 3.0,
        tokens.color("nav-line").into(),
        0.5,
        &mut rail,
    );
    // ::after — 210 px horizontal bloom fading right (56 px on the rail).
    rail.push(
        div()
            .absolute()
            .left(px(metrics.s(rail_x)))
            .top(px(metrics.s(glider_top)))
            .w(px(metrics.s(if collapsed { 56.0 } else { 210.0 })))
            .h(px(metrics.s(NAV_ROW_H)))
            .bg(linear_gradient(
                90.0,
                linear_color_stop(nav_glow, 0.0),
                linear_color_stop(nav_glow.opacity(0.0), 1.0),
            ))
            .into_any_element(),
    );
    // ::before — 9 px light pillar, 150 % row height, blurred in CSS; GPUI has no
    // element filter. Paint it as 1 px columns with a smooth cumulative alpha
    // profile (A(d) = 0.20·exp(−(d/16)^1.25) − A(64)) instead of nested 4 px
    // layers, which showed a staircase along the rail.
    let pillar_top = glider_top - 21.0;
    let pillar_h = 96.0;
    if let Some(pillar) = rail_pillar {
        rail.push(
            img(ImageSource::Render(pillar.clone()))
                .absolute()
                .left(px(metrics.s(rail_x)))
                .top(px(metrics.s(pillar_top)))
                .w(px(metrics.s(64.0)))
                .h(px(metrics.s(pillar_h)))
                .object_fit(ObjectFit::Fill)
                .into_any_element(),
        );
    }
    // Core 1 px segment + its 0 0 10px 1px accent glow.
    vertical_gradient(
        rail_x,
        glider_top,
        1.0,
        NAV_ROW_H,
        tokens.color("rail-core").into(),
        0.5,
        &mut rail,
    );
    rail.push(
        div()
            .absolute()
            .left(px(metrics.s(rail_x)))
            .top(px(metrics.s(glider_top)))
            .w(px(metrics.s(1.0)))
            .h(px(metrics.s(NAV_ROW_H)))
            .shadow(vec![
                BoxShadow::new(px(0.0), px(0.0), accent.opacity(0.55))
                    .blur_radius(px(metrics.s(10.0)))
                    .spread_radius(px(metrics.s(1.0))),
            ])
            .into_any_element(),
    );
    nav = nav.children(rail);

    let pages = [
        (MainPage::Summary, LineIconName::Gauge),
        (MainPage::Devices, LineIconName::Mouse),
        (MainPage::Settings, LineIconName::Sliders),
    ];
    let items: Vec<AnyElement> = pages
        .into_iter()
        .enumerate()
        .map(|(index, (page, icon))| {
            let active = snap.page == page;
            let color: Hsla = if active { accent } else { ink2 };
            // The accent color stays on the active item while hovering.
            let hover_color: Hsla = if active { accent } else { ink };
            #[allow(clippy::type_complexity)]
            let click: Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)> = {
                let nav_state = state_nav.clone();
                Rc::new(move |_, _, cx| {
                    set_page(&nav_state, page, cx);
                })
            };
            let item = hover_fade(
                gpui::ElementId::named_usize("sidebar-nav", index),
                vxe_ui::motion::DUR_FAST_MS,
                move |progress| {
                    let tint: Hsla = lerp_color(color.into(), hover_color.into(), progress).into();
                    let click = click.clone();
                    let mut children: Vec<AnyElement> =
                        vec![line_icon(icon, metrics.s(30.0), tint).into_any_element()];
                    if !collapsed {
                        children.push(
                            text_el(
                                page.label(),
                                TextSpec::new(FONT_BODY, 18.0, FontWeight::BOLD).scaled(metrics),
                                tint,
                            )
                            .into_any_element(),
                        );
                    }
                    let mut item = div()
                        .id(gpui::ElementId::named_usize("sidebar-nav", index))
                        .flex_none()
                        .h(px(metrics.s(NAV_ROW_H)))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(metrics.s(13.0)))
                        .text_color(tint)
                        .cursor_pointer()
                        .on_click(move |event, window, cx| (click)(event, window, cx))
                        .children(children);
                    if collapsed {
                        item = item.justify_center();
                    } else {
                        item = item.pl(px(metrics.s(16.0)));
                    }
                    item
                },
            );
            item.into_any_element()
        })
        .collect();
    nav = nav.children(items);

    let quit_parts = vxe_ui::primitives::PressParts::default();
    let quit = div()
        .id("sidebar-quit")
        .absolute()
        .bottom(px(metrics.s(16.0)))
        .left(px(metrics.s(if collapsed { 8.0 } else { 14.0 })))
        .w(px(metrics.s(if collapsed { 44.0 } else { 152.0 })))
        .h(px(metrics.s(42.0)))
        .rounded(px(metrics.s(12.0)))
        .border_1()
        .border_color(ctrl_line)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(metrics.s(10.0)))
        .text_color(ink2)
        .cursor_pointer()
        .child(quit_parts.part(
            div()
                .absolute()
                .inset_0()
                .rounded(px(metrics.s(12.0)))
                .bg(gradient_bg(tokens, "ctrl-bg", tokens.color("card"))),
        ))
        .on_click(|_, _, _| {
            crate::state::send_global_action(crate::state::AppAction::Quit);
        })
        .child(quit_parts.part(line_icon(LineIconName::Power, metrics.s(20.0), ink2)))
        .when(!collapsed, |el| {
            let spec = TextSpec::new(FONT_BODY, 18.0, FontWeight::BOLD).scaled(metrics);
            el.child(
                div()
                    .flex_none()
                    .font_family(spec.family)
                    .text_size(px(spec.size))
                    .line_height(px((spec.size * 1.25).round().max(1.0)))
                    .font_weight(spec.weight)
                    .text_color(ink2)
                    .child(quit_parts.part(SharedString::from("退出应用"))),
            )
        });
    let quit = quit_parts.button(quit, metrics);

    div()
        .relative()
        .flex_none()
        .w(px(metrics.s(width)))
        .h_full()
        .rounded_tl(px(metrics.s(24.0)))
        .rounded_bl(px(metrics.s(24.0)))
        .bg(gradient_bg(tokens, "sidebar-bg", tokens.color("card")))
        .shadow(ControlStyle::new(Theme::from_id(snap.theme), metrics).shadows("sidebar-line"))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(metrics.s(70.0)))
                .on_mouse_down(gpui::MouseButton::Left, crate::shell::drag_caption),
        )
        .child(brand)
        .child(nav)
        .child(quit)
}

// ---------------------------------------------------------------------------
// Header
// ---------------------------------------------------------------------------

fn header(
    snap: &Snapshot,
    metrics: Metrics,
    tokens: &'static Tokens,
    style: ControlStyle,
    view: &Entity<MainView>,
    theme_button_bounds: &Rc<Cell<Option<Bounds<Pixels>>>>,
    refresh_button_bounds: &Rc<Cell<Option<Bounds<Pixels>>>>,
    sun_amount: f32,
    grid_scales: [f32; 9],
    spin_deg: f32,
    content_w: f32,
) -> Div {
    let ink: Hsla = tokens.ink().into();
    let ink2: Hsla = tokens.ink2().into();
    let display = if snap.page == MainPage::Devices {
        &snap.display_devices
    } else {
        &snap.display_summary
    };
    let present = page_counts(&snap.statuses, display).0;
    let offline = snap.devices.saturating_sub(present);
    let offline_hint = if offline > 0 {
        format!("（另有 {offline} 台未连接）")
    } else {
        String::new()
    };
    let subtitle = match snap.page {
        MainPage::Summary => format!("{} · {} 台设备", date_line_today(), present),
        MainPage::Devices => {
            format!("{present} 台设备{offline_hint} · 点击“修改卡片”编辑网格")
        }
        MainPage::Settings => "刷新频率、颜色阈值与启动项".to_owned(),
    };
    let show_add = snap.page != MainPage::Settings;
    let show_grid_edit = shows_photo_edit_toggle(snap.page);
    let show_library = snap.page == MainPage::Devices && snap.ui_style != "minimal";
    // The Devices page carries two capsules side by side; collapse earlier so
    // they keep clear of the grid-edit button on the left.
    let compact_add = content_w < if show_library { 700.0 } else { 570.0 };
    let theme_bounds_prepaint = theme_button_bounds.clone();
    let theme_bounds_click = theme_button_bounds.clone();
    let refresh_bounds_prepaint = refresh_button_bounds.clone();
    let edit_view = view.clone();
    let refresh_view = view.clone();

    let actions = div()
        .occlude()
        .absolute()
        .top(style.px(20.0))
        .right_0()
        .flex()
        .items_center()
        .gap(style.px(4.0))
        .when(show_library, move |el| {
            el.child(feedback_button(style, compact_add))
        })
        .when(show_add, move |el| {
            el.child(if show_library {
                Triggers::wrap(
                    "header-library",
                    cta_button(style, compact_add, true, |_, _, cx| {
                        Triggers::open(cx, "header-library");
                    }),
                )
                .into_any_element()
            } else {
                Triggers::wrap(
                    "header-add",
                    cta_button(style, compact_add, false, |_, _, cx| {
                        Triggers::open(cx, "header-add");
                    }),
                )
                .into_any_element()
            })
        })
        .child(
            div()
                .flex_none()
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(bounds) = bounds.first() {
                        theme_bounds_prepaint.set(Some(*bounds));
                    }
                })
                .child(icon_button_with_glyph(
                    "header-theme",
                    44,
                    PillButtonVariant::Switch,
                    false,
                    move |color| {
                        theme_toggle_icon(metrics.zoom, sun_amount, color, style.color("switch-bg"))
                            .into_any_element()
                    },
                    move |event, _, _| toggle_theme(&theme_bounds_click, event),
                    style,
                )),
        )
        .child(
            div()
                .flex_none()
                .on_children_prepainted(move |bounds, _, _| {
                    if let Some(bounds) = bounds.first() {
                        refresh_bounds_prepaint.set(Some(*bounds));
                    }
                })
                .child(icon_button_with_glyph(
                    "header-refresh",
                    44,
                    PillButtonVariant::Caption,
                    false,
                    move |color| {
                        caption_refresh_icon(metrics.s(18.0), metrics.s(2.0), color, spin_deg)
                            .into_any_element()
                    },
                    move |_, _, cx| {
                        let view = refresh_view.clone();
                        view.update(cx, |view, cx| view.refresh(cx));
                    },
                    style,
                )),
        )
        .child(icon_button_with_glyph(
            "header-minimize",
            44,
            PillButtonVariant::Caption,
            false,
            move |color| {
                div()
                    .flex_none()
                    .w(style.px(18.0))
                    .h(style.px(2.5))
                    .rounded_full()
                    .bg(color)
                    .into_any_element()
            },
            |_, window, _| {
                println!("[main] minimize requested");
                window.minimize_window();
            },
            style,
        ))
        .child(icon_button_with_glyph(
            "header-close",
            44,
            PillButtonVariant::CaptionClose,
            false,
            move |color| {
                line_icon_with_stroke(LineIconName::Close, metrics.s(18.0), metrics.s(3.2), color)
                    .into_any_element()
            },
            |_, _window, _| {
                println!("[main] close requested (leave + hide)");
                crate::state::send_global_action(AppAction::Hide(SurfaceId::Main));
            },
            style,
        ));

    div()
        .relative()
        .flex_none()
        .h(px(metrics.s(HEADER_H)))
        .on_mouse_down(gpui::MouseButton::Left, crate::shell::drag_caption)
        .w_full()
        .child(
            div()
                .absolute()
                .top(style.px(29.0))
                .h(style.px(34.0))
                .flex()
                .items_center()
                .child(tracked_text(
                    snap.page.label(),
                    TextSpec::new(FONT_BODY, 32.0, FontWeight::BOLD).scaled(metrics),
                    -0.015,
                    ink,
                )),
        )
        .child(
            div()
                .absolute()
                .top(style.px(64.0))
                .h(style.px(20.0))
                .w_full()
                .flex()
                .items_center()
                .when(content_w >= 570.0, |el| {
                    el.child(
                        text_el(
                            subtitle,
                            TextSpec::new(FONT_BODY, 17.0, FontWeight::NORMAL).scaled(metrics),
                            ink2,
                        )
                        .truncate(),
                    )
                }),
        )
        .when(show_grid_edit, |el| {
            el.child(
                div()
                    .absolute()
                    .left(style.px(76.0))
                    .top(style.px(29.0))
                    .child(photo_grid_button(
                        snap.photo_editing,
                        grid_scales,
                        style,
                        edit_view,
                    )),
            )
        })
        .child(actions)
}

fn photo_grid_button(
    editing: bool,
    scales: [f32; 9],
    style: ControlStyle,
    view: Entity<MainView>,
) -> impl IntoElement {
    let ink = if editing {
        style.color("accent-fg")
    } else {
        style.color("ink-3")
    };
    let accent = style.color("accent");
    let hover_view = view.clone();
    hover_fade("header-photo-edit", 180.0, move |progress| {
        let color = if editing {
            ink
        } else {
            lerp_color(ink.into(), style.color("ink").into(), progress).into()
        };
        let view = view.clone();
        div()
            .id("header-photo-edit")
            .occlude()
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .gap(style.px(5.0))
            .h(style.px(34.0))
            .pl(style.px(7.0))
            .pr(style.px(10.0))
            .rounded(style.px(10.0))
            .border(style.px(1.0))
            .border_color(if editing {
                Hsla::default()
            } else {
                style.color("ctrl-line")
            })
            .when(editing, |el| {
                el.bg(accent).shadow(vec![
                    BoxShadow::new(px(0.0), style.px(6.0), accent.opacity(0.9))
                        .blur_radius(style.px(16.0))
                        .spread_radius(style.px(-6.0)),
                ])
            })
            .when(!editing, |el| {
                el.bg(style.background("ctrl-bg", "card-hi"))
                    .shadow(style.shadows("ctrl-shadow"))
            })
            .child(photo_grid_icon(style.metrics.s(22.0), scales, color))
            .child(text_el(
                "修改卡片",
                TextSpec::new(FONT_BODY, 13.0, FontWeight::SEMIBOLD).scaled(style.metrics),
                color,
            ))
            .on_click(move |_, _, cx| {
                view.update(cx, |view, cx| {
                    view.photo_editing = !view.photo_editing;
                    view.pending_delete = None;
                    if !view.photo_editing {
                        crate::state::send_global_action(AppAction::Hide(SurfaceId::Inspector));
                    }
                    cx.notify();
                })
            })
    })
    .with_press()
    .on_hover(move |hovered, _, cx| {
        hover_view.update(cx, |view, cx| {
            let now = now_ms();
            view.photo_grid_hover.set_hovered(*hovered, now);
            if !cx.reduce_motion() && view.photo_grid_hover.active(now) {
                view.ensure_fx_ticker(cx);
            }
        })
    })
}

pub(super) fn capsule_fill(tokens: &Tokens, capsule: crate::fluid::Capsule) -> Background {
    use crate::fluid::Capsule::*;
    match capsule {
        Scan | Devices => solid_background(tokens.accent()),
        Inspector => solid_background(tokens.color("card")),
        Background => gradient_bg(tokens, "ctrl-bg", tokens.color("card-hi")),
        Header | Library | Hero => gradient_bg(tokens, "cta-bg", tokens.color("card-hi")),
    }
}

pub(super) fn capsule_label(tokens: &Tokens, capsule: crate::fluid::Capsule, height: f32) -> Div {
    use crate::fluid::Capsule::*;
    let row = div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .font_family(FONT_BODY);
    match capsule {
        Header | Library | Hero => {
            let m = Metrics {
                zoom: height / 44.,
                ..Metrics::default()
            };
            let fg: Hsla = tokens.color("cta-fg").into();
            let header = capsule == Header;
            let library = capsule == Library;
            row.gap(px(m.s(12.)))
                .when(header || library, |el| el.pb(px(m.s(2.))))
                .child(if library {
                    div()
                        .relative()
                        .top(px(-0.5))
                        .child(line_icon_with_stroke(
                            LineIconName::ProcessList,
                            m.s(18.),
                            m.s(2.),
                            fg,
                        ))
                        .into_any_element()
                } else if header {
                    line_icon_with_stroke(LineIconName::Plus, m.s(18.), m.s(2.), fg)
                        .into_any_element()
                } else {
                    line_icon(LineIconName::Plus, m.s(18.), fg).into_any_element()
                })
                .child(text_el(
                    if library { "设备列表" } else { "添加设备" },
                    TextSpec::new(
                        FONT_BODY,
                        if header || library { 20. } else { 18. },
                        FontWeight::BOLD,
                    )
                    .scaled(m),
                    fg,
                ))
        }
        Inspector => row.child(line_icon(
            LineIconName::Sliders,
            height * 16. / 30.,
            tokens.ink2(),
        )),
        Background | Devices | Scan => {
            let m = Metrics {
                zoom: height / 34.,
                ..Metrics::default()
            };
            let (label, icon, font, ink) = match capsule {
                Background => ("自定义背景", None, 15., tokens.ink()),
                Scan => (
                    "开始扫描",
                    Some(LineIconName::Search),
                    13.,
                    tokens.accent_fg(),
                ),
                _ => (
                    "添加设备",
                    Some(LineIconName::Plus),
                    13.,
                    tokens.accent_fg(),
                ),
            };
            row.gap(px(m.s(6.)))
                .text_size(px(m.font(font)))
                .line_height(px(m.font(font)))
                .font_weight(FontWeight::BOLD)
                .text_color(ink)
                .when_some(icon, |el, icon| el.child(line_icon(icon, m.s(13.), ink)))
                .child(label)
        }
    }
}

const ISSUE_FEEDBACK_URL: &str = "https://docs.qq.com/form/page/DV3JDbWpLeWtoRVFN";

fn feedback_button(style: ControlStyle, compact: bool) -> impl IntoElement {
    let fg = style.color("cta-fg");
    let metrics = style.metrics;
    let parts = vxe_ui::primitives::PressParts::default();
    let icon = div()
        .relative()
        .top(px(-0.5))
        .child(line_icon_with_stroke(
            LineIconName::MessageText,
            metrics.s(18.0),
            metrics.s(2.0),
            fg,
        ))
        .into_any_element();
    let button = div()
        .id("header-feedback")
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .when(compact, |el| el.w(style.px(44.0)))
        .when(!compact, |el| {
            el.gap(style.px(12.0)).w(style.px(142.0))
        })
        .h(style.px(44.0))
        .mr(style.px(4.0))
        .pb(style.px(2.0))
        .rounded_full()
        .border(style.px(1.0))
        .border_color(style.color("cta-line"))
        .bg(style.background("cta-bg", "card-hi"))
        .shadow(style.shadows("cta-shadow"))
        .cursor_pointer()
        .on_click(|_, _, _| {
            let _ = vxe_win::winutil::open_url(ISSUE_FEEDBACK_URL);
        })
        .child(parts.part(icon))
        .when(!compact, |el| {
            el.child(add_label(&parts, metrics, 20.0, fg, "问题反馈"))
        });
    parts.button(button, metrics)
}

pub(crate) fn cta_button(
    style: ControlStyle,
    compact: bool,
    library: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let fg = style.color("cta-fg");
    let metrics = style.metrics;
    let parts = vxe_ui::primitives::PressParts::default();
    let key = if library {
        "header-library"
    } else {
        "header-add"
    };
    let icon = if library {
        div()
            .relative()
            .top(px(-0.5))
            .child(line_icon_with_stroke(
                LineIconName::ProcessList,
                metrics.s(18.),
                metrics.s(2.),
                fg,
            ))
            .into_any_element()
    } else {
        line_icon_with_stroke(LineIconName::Plus, metrics.s(18.), metrics.s(2.), fg)
            .into_any_element()
    };
    let button = div()
        .id(key)
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .when(compact, |el| el.w(style.px(44.0)))
        .when(!compact, |el| {
            el.gap(style.px(12.0)).w(style.px(142.0))
        })
        .h(style.px(44.0))
        .mr(style.px(4.0))
        .pb(style.px(2.0))
        .rounded_full()
        .border(style.px(1.0))
        .border_color(style.color("cta-line"))
        .bg(style.background("cta-bg", "card-hi"))
        .shadow(style.shadows("cta-shadow"))
        .cursor_pointer()
        .on_click(on_click)
        .child(parts.part(icon))
        .when(!compact, |el| {
            el.child(add_label(
                &parts,
                metrics,
                20.,
                fg,
                if library { "设备列表" } else { "添加设备" },
            ))
        });
    parts.button(button, metrics)
}

// ---------------------------------------------------------------------------
// Summary page
// ---------------------------------------------------------------------------

/// Summary hero figures, derived from the visible statuses only.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SummaryFigures {
    /// Visible (non-absent) devices.
    total: usize,
    /// `ok` + `sleep` devices.
    online: usize,
    /// Average level, rounded half-even; `None` when nothing has a reading.
    avg: Option<i64>,
    /// Lowest reading; `None` when nothing has a reading.
    min: Option<f64>,
}

impl SummaryFigures {
    fn avg_level(self) -> Option<f32> {
        self.avg.map(|value| value as f32)
    }

    /// The numeric average renders as-is, which is 0 with no readings.
    fn avg_text(self) -> String {
        format!("{}", self.avg.unwrap_or(0))
    }

    fn min_text(self) -> String {
        logic::percent(self.min)
    }
}

fn photo_summary_page(
    snap: &Snapshot,
    theme: &'static Theme,
    metrics: Metrics,
    tokens: &'static Tokens,
    textures: &GlassTextures,
    window_size: (f32, f32),
    view: &Entity<MainView>,
    flips: &HashMap<String, FlipSettle>,
    drag_source: Option<String>,
    now: f64,
) -> Div {
    let ink: Hsla = tokens.ink().into();
    let ink3: Hsla = tokens.ink3().into();
    let visible = statuses_for_display(&snap.statuses, &snap.display_summary);
    let figures = summary_figures_for(&visible);

    let page_h = page_height_design(window_size.1, metrics);
    let content_w = summary_content_width(window_size.0, metrics, snap.sidebar_w);
    let region_h = content_region_height(page_h);
    let fit = photo_grid_fit(visible.len(), content_w, region_h);

    let mut cards: Vec<AnyElement> = visible
        .iter()
        .map(|status| {
            let flip = flips
                .get(&status.id)
                .map(|settle| {
                    let t = ((now - settle.start_ms) / FLIP_SETTLE_MS).clamp(0.0, 1.0) as f32;
                    let remaining = 1.0 - EASE.sample(t);
                    (settle.dx * remaining, settle.dy * remaining)
                })
                .unwrap_or((0.0, 0.0));
            photo_summary_card(
                status,
                snap,
                theme,
                metrics,
                tokens,
                textures,
                window_size,
                fit.card_width as f32,
                fit.card_height as f32,
                view,
                flip,
                drag_source.as_deref() == Some(status.id.as_str()),
            )
            .into_any_element()
        })
        .collect();
    if cards.is_empty() {
        for index in 0..2 {
            cards.push(
                photo_empty_tile(
                    index,
                    theme,
                    metrics,
                    tokens,
                    textures,
                    window_size,
                    fit.card_width as f32,
                    fit.card_height as f32,
                )
                .into_any_element(),
            );
        }
    }

    let cols = fit.cols.max(1);
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut iter = cards.into_iter();
    loop {
        let row_cards: Vec<AnyElement> = iter.by_ref().take(cols).collect();
        if row_cards.is_empty() {
            break;
        }
        rows.push(
            div()
                .flex()
                .items_start()
                .justify_center()
                .gap(px(metrics.s(GRID_GAP)))
                .w_full()
                .h(px(metrics.s(fit.card_height as f32)))
                .children(row_cards)
                .into_any_element(),
        );
    }
    let grid = div()
        .flex()
        .flex_col()
        .gap(px(metrics.s(GRID_GAP)))
        .w(px(metrics.s(fit.grid_width as f32)))
        .h(px(metrics.s(fit.grid_height as f32)))
        .children(rows);

    let region = div()
        .relative()
        .w_full()
        .h(px(metrics.s(region_h)))
        .flex()
        .items_center()
        .justify_center()
        .child(grid);

    let hero = summary_hero(figures, snap, theme, metrics, tokens, textures, window_size);
    let head = summary_section_head(
        metrics,
        format!("设备 · {}", figures.total),
        "全部卡片自动排布 · 去「设备」页调整卡片",
        ink,
        ink3,
    );
    let footer = summary_status_line(
        metrics,
        tokens,
        snap.last_refresh.as_deref(),
        snap.refresh_seconds,
        &figures.min_text(),
    );

    summary_frame(metrics)
        .child(hero)
        .child(div().h(px(metrics.s(12.0))))
        .child(head)
        .child(div().h(px(metrics.s(12.0))))
        .child(region)
        .child(div().h(px(metrics.s(6.0))))
        .child(footer)
        .child(div().flex_1())
}

/// Page root shared by both summary designs.
fn summary_frame(metrics: Metrics) -> Div {
    div()
        .relative()
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .pt(px(metrics.s(8.0)))
}

fn hero_ring_top(spec: RingGaugeSpec) -> f32 {
    let arc = vxe_ui::primitives::ring_arc_geometry(
        spec.size,
        spec.thickness,
        spec.start_deg,
        spec.sweep_deg,
    );
    // The track touches y=0 at its crown and ends in two round caps below the orb.
    let visible_bottom = arc.start.1.max(arc.end.1) + arc.stroke_width / 2.0;
    (HERO_H - visible_bottom) / 2.0
}

#[test]
fn hero_centers_visible_arc_including_round_caps() {
    let spec = RingGaugeSpec {
        size: HERO_RING_SIZE,
        thickness: HERO_RING_THICKNESS,
        ..Default::default()
    };
    // 150°..390°: bottom cap is 43 * sin(30°) + 3.5 below the axis.
    let visible_height = 46.5 + 21.5 + 3.5;
    let top = hero_ring_top(spec);
    assert!((top - (HERO_H - top - visible_height)).abs() < 0.001);
}

/// Hero card: 816 × 116 with a 93 px ring + orb, the
/// average readout, the online/lowest stats and the add pill.
fn summary_hero(
    figures: SummaryFigures,
    snap: &Snapshot,
    theme: &'static Theme,
    metrics: Metrics,
    tokens: &'static Tokens,
    textures: &GlassTextures,
    window_size: (f32, f32),
) -> Div {
    let ink: Hsla = tokens.ink().into();
    let ink3: Hsla = tokens.ink3().into();
    let track: Hsla = tokens.color("track").into();
    let hero_level = if figures.total > 0 {
        Some(figures.avg.unwrap_or(0) as f32)
    } else {
        None
    };
    let hero_color: Hsla = match hero_level {
        Some(level) => band_rgba(Some(level), snap, tokens).into(),
        None => tokens.color("faint").into(),
    };
    let center_y = HERO_H / 2.0;
    let readout_half_height = (37.5 + 11.375 + 16.25) / 2.0;
    let tone = orb_tone(hero_level, snap);
    let ring = RingGaugeSpec {
        size: HERO_RING_SIZE,
        thickness: HERO_RING_THICKNESS,
        show_text: false,
        ..Default::default()
    };
    let online_dot = if figures.online > 0 {
        tokens.color("good")
    } else {
        tokens.color("gray")
    };
    let low_dot = band_rgba(figures.min.map(|value| value as f32), snap, tokens);

    div()
        .flex_none()
        .w_full()
        .h(px(metrics.s(HERO_H)))
        .child(glass_card(
            theme,
            metrics,
            textures,
            window_size,
            16.0,
            div()
                .relative()
                .w_full()
                .h(px(metrics.s(HERO_H)))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top(px(metrics.s(hero_ring_top(ring))))
                        .left(px(metrics.s(18.0)))
                        .size(px(metrics.s(HERO_RING_SIZE)))
                        .child(ring_gauge(
                            theme,
                            metrics,
                            figures.avg_level(),
                            hero_color,
                            track,
                            ring,
                        ))
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(battery_orb(
                                    theme,
                                    metrics,
                                    tone,
                                    hero_color,
                                    metrics.s(HERO_ORB_SIZE),
                                    vxe_ui::motion::orb_clock_ms(),
                                )),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(metrics.s(124.0)))
                        .top(px(metrics.s(center_y - readout_half_height)))
                        .h(px(metrics.s(37.5)))
                        .flex()
                        .items_baseline()
                        .gap(px(metrics.s(3.0)))
                        .child(text_el(
                            figures.avg_text(),
                            TextSpec::new(FONT_NUM, 30.0, FontWeight::BOLD).scaled(metrics),
                            ink,
                        ))
                        .child(text_el(
                            "%",
                            TextSpec::new(FONT_NUM, 14.0, FontWeight::BOLD).scaled(metrics),
                            hero_color,
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(metrics.s(124.0)))
                        .top(px(metrics.s(center_y + readout_half_height - 16.25)))
                        .h(px(metrics.s(16.25)))
                        .flex()
                        .items_center()
                        .child(text_el(
                            format!("{} / {} 台设备在线", figures.online, figures.total),
                            TextSpec::new(FONT_BODY, 13.0, FontWeight::NORMAL).scaled(metrics),
                            ink3,
                        )),
                )
                .child(hero_stat_row(
                    metrics,
                    center_y - 19.0,
                    online_dot,
                    "在线设备",
                    format!("{} 台", figures.online),
                    ink,
                    ink3,
                ))
                .child(hero_stat_row(
                    metrics,
                    center_y + 19.0,
                    low_dot,
                    "最低电量",
                    figures.min_text(),
                    ink,
                    ink3,
                ))
                .child(
                    div()
                        .absolute()
                        .top(px(metrics.s(36.0)))
                        .right(px(metrics.s(22.0)))
                        .child(Triggers::wrap(
                            "hero-add",
                            add_pill("hero-add", 152.0, metrics, tokens),
                        )),
                ),
        ))
}

fn hero_stat_row(
    metrics: Metrics,
    center_design: f32,
    dot: Rgba,
    label: &'static str,
    value: String,
    ink: Hsla,
    ink3: Hsla,
) -> Div {
    div()
        .absolute()
        .left(px(metrics.s(288.0)))
        .top(px(metrics.s(center_design - 10.0)))
        .h(px(metrics.s(20.0)))
        .flex()
        .items_center()
        .child(
            div()
                .flex_none()
                .size(px(metrics.s(6.0)))
                .rounded_full()
                .bg(dot),
        )
        .child(div().ml(px(metrics.s(7.0))).child(text_el(
            label,
            TextSpec::new(FONT_BODY, 13.0, FontWeight::NORMAL).scaled(metrics),
            ink3,
        )))
        .child(div().ml(px(metrics.s(8.0))).child(text_el(
            value,
            TextSpec::new(FONT_BODY, 16.0, FontWeight::BOLD).scaled(metrics),
            ink,
        )))
}

fn summary_section_head(
    metrics: Metrics,
    title: String,
    hint: &'static str,
    ink: Hsla,
    ink3: Hsla,
) -> Div {
    div()
        .flex_none()
        .w_full()
        .h(px(metrics.s(20.0)))
        .flex()
        .items_center()
        .child(text_el(
            title,
            TextSpec::new(FONT_BODY, 15.0, FontWeight::BOLD).scaled(metrics),
            ink,
        ))
        .child(div().ml_auto().child(text_el(
            hint,
            TextSpec::new(FONT_BODY, 13.0, FontWeight::NORMAL).scaled(metrics),
            ink3,
        )))
}

/// Bottom status line: last refresh on the left, lowest level/source on the right.
fn summary_status_line(
    metrics: Metrics,
    tokens: &'static Tokens,
    last_refresh: Option<&str>,
    refresh_seconds: u64,
    min_text: &str,
) -> Div {
    let ink3: Hsla = tokens.ink3().into();
    let (left, right) = status_line_texts(last_refresh, refresh_seconds, min_text);
    div()
        .flex_none()
        .w_full()
        .h(px(metrics.s(24.0)))
        .flex()
        .items_center()
        .child(text_el(
            left,
            TextSpec::new(FONT_BODY, 13.0, FontWeight::NORMAL).scaled(metrics),
            ink3,
        ))
        .child(div().ml_auto().child(text_el(
            right,
            TextSpec::new(FONT_BODY, 13.0, FontWeight::NORMAL).scaled(metrics),
            ink3,
        )))
}

/// Pure status-line strings (tested without GPUI).
fn status_line_texts(
    last_refresh: Option<&str>,
    refresh_seconds: u64,
    min_text: &str,
) -> (String, String) {
    (
        format!(
            "上次刷新 {} · 自动刷新 {refresh_seconds} 秒",
            last_refresh.unwrap_or("--:--:--")
        ),
        format!("最低电量 {min_text} · 数据来源：USB HID · 仅在本机处理"),
    )
}

fn add_pill(
    id: &'static str,
    width_design: f32,
    metrics: Metrics,
    tokens: &'static Tokens,
) -> impl IntoElement {
    let fg: Hsla = tokens.color("cta-fg").into();
    let parts = vxe_ui::primitives::PressParts::default();
    let button = div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(metrics.s(12.0)))
        .w(px(metrics.s(width_design)))
        .h(px(metrics.s(44.0)))
        .rounded_full()
        .border_1()
        .border_color(tokens.color("cta-line"))
        .bg(gradient_bg(tokens, "cta-bg", tokens.color("card-hi")))
        .text_color(fg)
        .cursor_pointer()
        .on_click(|_, _, cx| {
            Triggers::open(cx, "hero-add");
        })
        .child(parts.part(line_icon(LineIconName::Plus, metrics.s(18.0), fg)))
        .child(add_label(&parts, metrics, 18., fg, "添加设备"));
    parts.button(button, metrics)
}

fn add_label(
    parts: &vxe_ui::primitives::PressParts,
    metrics: Metrics,
    size: f32,
    color: Hsla,
    label: &'static str,
) -> Div {
    let spec = TextSpec::new(FONT_BODY, size, FontWeight::BOLD).scaled(metrics);
    div()
        .flex_none()
        .font_family(spec.family)
        .text_size(px(spec.size))
        .line_height(px((spec.size * 1.25).round().max(1.)))
        .font_weight(spec.weight)
        .text_color(color)
        .child(parts.part(SharedString::from(label)))
}

// ---------------------------------------------------------------------------
// Photo summary cards (auto-fit, aspect 2/3)
// ---------------------------------------------------------------------------

/// `@container`-style typography resolved from the card width in design px.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PhotoTypography {
    /// Narrow card (`max-width: 175px` on the content box): chip and power row are hidden.
    compact: bool,
    /// Content-box width (cqw base; padding is 7 % of the card width per side).
    content_w: f32,
    brand: f32,
    model: f32,
    pct: f32,
    tag: f32,
    meta_label: f32,
    meta_value: f32,
    chip: f32,
    pad_top: f32,
    pad_x: f32,
    pad_bottom: f32,
    gap_model: f32,
    gap_label: f32,
    gap_meta: f32,
    gap_batt: f32,
}

fn photo_typography(card_w: f32) -> PhotoTypography {
    let w = if card_w.is_finite() {
        card_w.max(0.0)
    } else {
        0.0
    };
    let content_w = (w * 0.86 - 3.0).max(1.0);
    let cq = |ratio: f32| content_w * ratio / 100.0;
    PhotoTypography {
        compact: content_w <= PHOTO_COMPACT_BREAKPOINT,
        content_w,
        brand: cq(11.0).clamp(22.0, 56.0),
        // Main-window `.pcard--overview` overrides.
        model: cq(5.8).clamp(14.0, 24.0),
        pct: cq(5.8).clamp(14.0, 22.0),
        tag: cq(4.4).clamp(12.0, 16.0),
        meta_label: cq(4.9).clamp(13.0, 18.0),
        meta_value: cq(6.6).clamp(15.0, 22.0),
        chip: cq(4.4).clamp(11.0, 16.0),
        pad_top: w * 0.066,
        pad_x: w * 0.07,
        pad_bottom: w * 0.062,
        gap_model: cq(0.9),
        gap_label: cq(0.7),
        gap_meta: cq(2.2),
        gap_batt: cq(1.6),
    }
}

fn photo_summary_card(
    status: &BatteryStatus,
    snap: &Snapshot,
    theme: &'static Theme,
    metrics: Metrics,
    tokens: &'static Tokens,
    textures: &GlassTextures,
    window_size: (f32, f32),
    card_w: f32,
    card_h: f32,
    view: &Entity<MainView>,
    flip: (f32, f32),
    dragged: bool,
) -> impl IntoElement {
    let ink: Hsla = tokens.ink().into();
    let ink2: Hsla = tokens.ink2().into();
    let ink3: Hsla = tokens.ink3().into();
    let fields = card_display(status, snap.good, snap.warn);
    let level = fields.level;
    let batt: Hsla = photo_band_rgba(level, status, snap, tokens).into();
    let typ = photo_typography(card_w);
    let appearance = snap
        .photo_cards
        .as_ref()
        .and_then(|cards| cards.get(&status.id));
    let brand = appearance.map_or(fields.brand.as_str(), |a| a.draft.brand.as_str());
    let model = appearance.map_or(fields.model.as_str(), |a| a.draft.name.as_str());
    let watermark =
        appearance.map_or_else(|| card_icon(status).watermark(), |a| a.draft.wm.as_str());
    let wm_size = watermark_font_size(card_w, card_h, watermark);
    let wm_color: Hsla = tokens.color("pcard-wm").into();
    let orb_size = (card_w * 0.46).min(card_h * 0.3);
    let card_id = format!("summary-photo-{}", status.id);
    let pct_text = logic::percent(level.map(f64::from));
    let bump_w = snap.refresh_fx.bump_weight();
    let pct_color = bumped_pct_color(
        if fields.low {
            tokens.color("ink-low").into()
        } else {
            ink
        },
        tokens.accent().into(),
        bump_w,
    );

    let watermark_el = vertical_watermark(watermark, wm_size, metrics, wm_color);

    let top = div()
        .flex_none()
        .flex()
        .flex_col()
        .child(
            styled_text(
                brand.to_owned(),
                typ.brand,
                FontWeight::EXTRA_BOLD,
                ink,
                metrics,
                FONT_BODY,
                1.05,
            )
            .truncate(),
        )
        .child(
            div().mt(px(metrics.s(typ.gap_model))).child(
                styled_text(
                    model.to_owned(),
                    typ.model,
                    FontWeight::NORMAL,
                    ink2,
                    metrics,
                    FONT_BODY,
                    1.25,
                )
                .truncate(),
            ),
        )
        .child(
            div()
                .relative()
                .top(px(metrics.s(bump_lift(bump_w))))
                .mt(px(metrics.s(typ.content_w * 0.026)))
                .flex()
                .items_center()
                .gap(px(metrics.s(typ.gap_batt)))
                .child(battery_glyph(metrics, typ.content_w, level, batt, ink))
                .child(styled_text(
                    pct_text.clone(),
                    typ.pct,
                    FontWeight::BOLD,
                    pct_color,
                    metrics,
                    FONT_NUM,
                    1.15,
                ))
                .when(fields.low, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .rounded_full()
                            .px(px(metrics.s(typ.content_w * 0.02)))
                            .py(px(metrics.s(typ.content_w * 0.006)))
                            .bg(tokens.color("danger-bg"))
                            .child(styled_text(
                                "低电量",
                                typ.tag,
                                FontWeight::SEMIBOLD,
                                tokens.color("ink-low").into(),
                                metrics,
                                FONT_BODY,
                                1.15,
                            )),
                    )
                }),
        );

    let stage = div().relative().flex_1().min_h(px(0.0));
    // The media layer is absolute inset 0: the orb is centred on the whole
    // card, not on the middle grid row.
    let orb_layer = appearance
        .is_none_or(|appearance| !appearance.has_picture())
        .then(|| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(photo_card_orb(
                    theme,
                    metrics,
                    orb_tone(level, snap),
                    batt,
                    metrics.s(orb_size),
                    vxe_ui::motion::orb_clock_ms(),
                ))
        });

    let bot = div()
        .relative()
        .flex_none()
        .flex()
        .items_end()
        .gap(px(metrics.s(typ.content_w * 0.02)))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(metrics.s(typ.gap_meta)))
                .when(appearance.is_none_or(|a| a.draft.link), |el| {
                    el.child(photo_meta_link_row(&fields.link, typ, metrics, ink3, ink))
                })
                .when(appearance.is_none_or(|a| a.draft.ident), |el| {
                    el.child(photo_meta_row(
                        "设备标识",
                        &fields.ident,
                        typ,
                        metrics,
                        ink3,
                        ink,
                        FONT_MONO,
                    ))
                })
                .when(
                    !typ.compact && appearance.is_none_or(|a| a.draft.power),
                    |el| {
                        el.child(photo_meta_row(
                            "供电状态",
                            fields.power,
                            typ,
                            metrics,
                            ink3,
                            ink,
                            FONT_BODY,
                        ))
                    },
                ),
        )
        .when(!typ.compact, |el| {
            el.child(photo_chip(fields.chip, typ, metrics, tokens))
        });

    let ghost: Option<PhotoGhost> = appearance.map(|appearance| PhotoGhost {
        card_w,
        card_h,
        typ,
        appearance: appearance.clone(),
        brand: brand.to_owned().into(),
        model: model.to_owned().into(),
        wm: watermark.to_owned().into(),
        pct: pct_text.clone().into(),
        link: fields.link.clone().into(),
        ident: fields.ident.clone().into(),
        power: fields.power.to_owned().into(),
        chip: fields.chip,
        level,
        low: fields.low,
        tone: orb_tone(level, snap),
        theme,
        batt,
        ink,
        ink2,
        ink3,
        wm_color,
        metrics,
        tokens,
    });

    let ghost_for_drag = ghost.clone();
    let drag_start_view = view.clone();
    let move_view = view.clone();
    let move_target = status.id.clone();
    let drop_view = view.clone();
    let drop_target = status.id.clone();
    let drag_target = status.id.clone();
    div()
        .id(card_id)
        .flex_none()
        .relative()
        .left(px(metrics.s(flip.0)))
        .top(px(metrics.s(flip.1 + drag_lift_offset(dragged))))
        .w(px(metrics.s(card_w)))
        .h(px(metrics.s(card_h)))
        .when(dragged, |el| el.opacity(0.35))
        .cursor_pointer()
        .on_click(move |_, _, _| {
            crate::state::send_global_action(summary_card_click_action());
        })
        .on_drag_move::<DeviceDrag>(move |event, _, cx| {
            let source = event.drag(cx).id.clone();
            if source == drag_target {
                return;
            }
            let view = move_view.clone();
            let target = move_target.clone();
            view.update(cx, |view, cx| {
                if view.drag_target.as_deref() != Some(target.as_str()) {
                    view.drag_target = Some(target);
                    cx.notify();
                }
            });
        })
        .on_drop(move |payload: &DeviceDrag, _, cx| {
            let source = payload.id.clone();
            let target = drop_target.clone();
            drop_view.update(cx, |view, cx| {
                view.commit_device_reorder(source, target, cx)
            });
        })
        .child(photo_card_surface(
            "summary-photo-surface",
            ControlStyle::new(*theme, metrics),
            textures,
            window_size,
            div()
                .relative()
                .w_full()
                .h(px(metrics.s(card_h)))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(metrics.s(card_w * 0.032)))
                        .flex()
                        .items_center()
                        .child(watermark_el),
                )
                .when(appearance.is_none_or(|a| a.draft.glow), |el| {
                    el.child(photo_glow(card_w, card_h, metrics, theme.id))
                })
                .when_some(
                    appearance.and_then(|a| {
                        a.picture(card_w, card_h, metrics, theme.id, snap.photo_replay)
                    }),
                    |el, picture| el.child(picture),
                )
                .when_some(orb_layer, |el, orb| el.child(orb))
                .child(
                    div()
                        .size_full()
                        .pt(px(metrics.s(typ.pad_top)))
                        .px(px(metrics.s(typ.pad_x)))
                        .pb(px(metrics.s(typ.pad_bottom)))
                        .flex()
                        .flex_col()
                        .child(top)
                        .child(stage)
                        .child(bot),
                ),
        ))
        .when_some(
            refresh_card_overlay(metrics, tokens, &snap.refresh_fx),
            |el, overlay| el.child(overlay),
        )
        .child(
            div()
                .id(gpui::ElementId::named_usize(
                    "summary-grip",
                    stable_hash(&status.id),
                ))
                .absolute()
                .top(px(metrics.s(9.0)))
                .right(px(metrics.s(9.0)))
                .size(px(metrics.s(22.0)))
                .rounded(px(metrics.s(7.0)))
                .bg(grip_background())
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|el| {
                    el.bg(Hsla::from(Rgba {
                        r: 0.498,
                        g: 0.498,
                        b: 0.498,
                        a: 0.28,
                    }))
                })
                .on_drag(
                    DeviceDrag {
                        id: status.id.clone(),
                        label: logic::display_label(&status.label),
                    },
                    move |payload, _, _, cx| {
                        drag_start_view.update(cx, |view, cx| {
                            view.drag_source = Some(payload.id.clone());
                            view.ensure_fx_ticker(cx);
                            cx.notify();
                        });
                        let label: SharedString = payload.label.clone().into();
                        let photo = ghost_for_drag.clone();
                        cx.new(move |_| DragGhost { label, photo })
                    },
                )
                .child(line_icon(LineIconName::Move, metrics.s(15.0), ink3)),
        )
}

#[derive(Clone)]
struct PhotoCardAppearance {
    draft: super::surfaces::inspector::InspectorDraft,
    media: Option<Rc<PhotoMedia>>,
    preview: bool,
}

struct PhotoSource {
    modified: Option<std::time::SystemTime>,
    len: u64,
    pixels: Arc<RgbaImage>,
}

impl PhotoSource {
    fn load(id: &str, previous: Option<&Self>) -> Option<Self> {
        use crate::services::images;

        let metadata = std::fs::metadata(images::card_image_path(id)).ok()?;
        let modified = metadata.modified().ok();
        let len = metadata.len();
        let pixels = match previous {
            Some(old) if modified.is_some() && old.modified == modified && old.len == len => {
                old.pixels.clone()
            }
            _ => Arc::new(images::read_card_picture(id)?),
        };
        Some(Self {
            modified,
            len,
            pixels,
        })
    }
}

// Match the card's own CSS transform timing, starting at incoming page mount,
// not at the navigation click. There is no explicit mount spin.
const PHOTO_ROTATE_MS: f64 = 300.0;
const PHOTO_REPLAY_FRAMES: usize = 18;
// Replay keeps one ready sample and one job per admitted card, never a frame stack.
const PHOTO_REPLAY_CARDS: usize = 8;
const PHOTO_REPLAY_SIDE: u32 = 384;
const PHOTO_STILL_SIDE: u32 = 768;

fn warm_photo_replay(
    snap: &Snapshot,
    viewport: (f32, f32),
    metrics: Metrics,
    scroll: ScrollViewState,
    start: f64,
    window: &mut Window,
    cx: &App,
) {
    let Some(cards) = &snap.photo_cards else {
        return;
    };
    let page_h = page_height_design(viewport.1, metrics);
    let content_w = summary_content_width(viewport.0, metrics, snap.sidebar_w);
    let (display, width, height, first, count) = match snap.page {
        MainPage::Summary => {
            let count = page_counts(&snap.statuses, &snap.display_summary).0;
            let fit = photo_grid_fit(count, content_w, content_region_height(page_h));
            (
                &snap.display_summary,
                fit.card_width as f32,
                fit.card_height as f32,
                0,
                count,
            )
        }
        MainPage::Devices => {
            let count = page_counts(&snap.statuses, &snap.display_devices).0;
            let available = (page_h - PHOTO_GRID_TOP - PHOTO_GRID_BOTTOM).max(120.0);
            let grid = photo_grid_geometry(content_w, available, count + 1);
            let row_height = grid.card_h + GRID_GAP;
            let top = scroll.offset / metrics.zoom;
            let first = ((top - PHOTO_GRID_TOP) / row_height).floor().max(0.0) as usize;
            let end = ((top + page_h - PHOTO_GRID_TOP) / row_height)
                .ceil()
                .max(0.0) as usize;
            (
                &snap.display_devices,
                grid.card_w,
                grid.card_h,
                first * grid.cols,
                end.saturating_sub(first) * grid.cols,
            )
        }
        MainPage::Settings => return,
    };
    let dpi_scale = window.scale_factor();
    for (media, key) in snap
        .statuses
        .iter()
        .filter(|status| is_shown(status, display))
        .skip(first)
        .take(count)
        .filter_map(|status| cards.get(&status.id))
        .filter(|card| !card.preview && card.draft.rotation != 0.0)
        .filter_map(|card| card.photo_geometry(width, height, metrics, snap.theme))
        .take(PHOTO_REPLAY_CARDS)
        .map(|(media, mut key, _)| {
            key.density *= dpi_scale;
            (media, key)
        })
    {
        let mut state = media.raster.borrow_mut();
        state.clear_replay(window);
        state.replay = Some(PhotoReplayRaster {
            key,
            start,
            input: None,
            ready: None,
        });
        media.queue_replay(0, &mut state, window, cx);
        if !state.running && state.still.as_ref().is_none_or(|(ready, _)| *ready != key) {
            state.requested = Some(key);
            media.queue_still(key, &mut state, window, cx);
        }
    }
}

fn photo_replay_start(
    page: MainPage,
    clock: Option<PageClock>,
    motion_allowed: bool,
) -> Option<f64> {
    if !motion_allowed || page == MainPage::Settings {
        return None;
    }
    clock.map(|clock| clock.start_ms + PAGE_EXIT_MS)
}

fn photo_replay_frame(start: f64, now: f64, angle: f32) -> Option<usize> {
    let elapsed = now - start;
    (angle != 0.0 && (0.0..PHOTO_ROTATE_MS).contains(&elapsed))
        .then(|| (elapsed * PHOTO_REPLAY_FRAMES as f64 / PHOTO_ROTATE_MS) as usize)
}

fn photo_replay_angle(saved: f32, frame: usize) -> f32 {
    saved * EASE.sample(frame as f32 / PHOTO_REPLAY_FRAMES as f32)
}

#[derive(Clone, Copy, PartialEq)]
struct PhotoRasterKey {
    w: f32,
    h: f32,
    density: f32,
    angle: f32,
    shadow: Option<[u8; 4]>,
}

struct PhotoRaster {
    image: Arc<RenderImage>,
    design_size: (f32, f32),
}

impl PhotoRaster {
    fn resize(source: &RgbaImage, key: PhotoRasterKey, cap: u32, extent: f32) -> (RgbaImage, f32) {
        use image::imageops::{self, FilterType};

        // Budget the rotated box, two-sided 3σ + offset padding and rounding/gutter.
        let extent = extent
            + if key.shadow.is_some() {
                2.0 * (3.0 * 12.0 + 10.0)
            } else {
                0.0
            };
        // Leave some extra samples for the non-orthogonal bilinear pass where the cap allows.
        let density = if key.angle % 90.0 != 0.0 || cap == PHOTO_REPLAY_SIDE {
            key.density * 1.25
        } else {
            key.density
        };
        let scale = density.min((cap - 8) as f32 / extent);
        let w = (key.w * scale).round().max(1.0) as u32;
        let h = (key.h * scale).round().max(1.0) as u32;
        (imageops::resize(source, w, h, FilterType::Triangle), scale)
    }

    fn bake_still(source: &RgbaImage, mut key: PhotoRasterKey) -> Self {
        use crate::services::images::rotate_arbitrary;

        // The quarter-turn canvas rotates at native resolution before fitting.
        if key.angle != 0.0 && key.angle % 90.0 == 0.0 {
            let source = rotate_arbitrary(source, key.angle);
            if key.angle.abs() == 90.0 {
                std::mem::swap(&mut key.w, &mut key.h);
            }
            key.angle = 0.0;
            let (source, scale) = Self::resize(&source, key, PHOTO_STILL_SIDE, key.w.max(key.h));
            return Self::bake(&source, key, 0.0, scale);
        }
        let (sin, cos) = key.angle.to_radians().sin_cos();
        let extent =
            (key.w * cos.abs() + key.h * sin.abs()).max(key.w * sin.abs() + key.h * cos.abs());
        let (source, scale) = Self::resize(source, key, PHOTO_STILL_SIDE, extent);
        Self::bake(&source, key, key.angle, scale)
    }

    fn bake(source: &RgbaImage, key: PhotoRasterKey, angle: f32, scale: f32) -> Self {
        use crate::services::images::{card_shadow, rotate_arbitrary};

        let rotated = rotate_arbitrary(source, angle);
        let rgba = if let Some(color) = key.shadow {
            // The filter's offset follows the CSS transform. A pre-rotated
            // still reaches here with angle zero and drops its shadow straight down.
            let (mut shadow, padding) = card_shadow(&rotated, scale, angle, color);
            image::imageops::overlay(
                &mut shadow,
                &rotated,
                i64::from(padding),
                i64::from(padding),
            );
            shadow
        } else {
            rotated
        };
        let tile = crate::services::images::card_atlas_tile(&rgba);
        let design_size = (tile.width() as f32 / scale, tile.height() as f32 / scale);
        Self {
            image: render_texture(tile),
            design_size,
        }
    }

    fn paint(&self, center: gpui::Point<Pixels>, zoom: f32, window: &mut Window) {
        let dpi = window.scale_factor();
        // Match paint_image's device snapping before computing the safe sample range.
        let snap = |value: Pixels| {
            let value = f32::from(value) * dpi;
            (value.abs() - 0.5).ceil().copysign(value)
        };
        let w = px(self.design_size.0 * zoom);
        let h = px(self.design_size.1 * zoom);
        let (left, top) = (snap(center.x - w / 2.0), snap(center.y - h / 2.0));
        let (right, bottom) = (snap(center.x + w / 2.0), snap(center.y + h / 2.0));
        let logical = |x, y| point(px(x / dpi), px(y / dpi));
        let bounds = Bounds::from_corners(logical(left, top), logical(right, bottom));
        let texels = self.image.size(0);
        let x = photo_atlas_inset(right - left, texels.width.0);
        let y = photo_atlas_inset(bottom - top, texels.height.0);
        // Retain the full tile UVs. Clip only the part of the transparent gutter
        // whose bilinear footprint can touch a neighboring (unpadded) atlas tile.
        if right - left <= 2.0 * x || bottom - top <= 2.0 * y {
            return;
        }
        // GPUI rounds masks outward; keep fractional DPI roundoff from adding a pixel.
        let mask = gpui::ContentMask {
            bounds: Bounds::from_corners(
                logical(left + x + 0.25, top + y + 0.25),
                logical(right - x - 0.25, bottom - y - 0.25),
            ),
        };
        window.with_content_mask(Some(mask), |window| {
            let _ = window.paint_image(
                bounds,
                bounds,
                Corners::default(),
                self.image.clone(),
                0,
                false,
            );
        });
    }
}

fn photo_atlas_inset(device_extent: f32, texels: i32) -> f32 {
    // The first retained pixel center is inset + 0.5, at least half a texel in.
    (device_extent / (2.0 * texels as f32) - 0.5)
        .ceil()
        .max(0.0)
}

#[derive(Default)]
struct PhotoMedia {
    source: RefCell<Option<Arc<RgbaImage>>>,
    raster: RefCell<PhotoRasterState>,
}

#[derive(Default)]
struct PhotoRasterState {
    requested: Option<PhotoRasterKey>,
    running: bool,
    still: Option<(PhotoRasterKey, PhotoRaster)>,
    replay_running: bool,
    replay: Option<PhotoReplayRaster>,
}

struct PhotoReplayRaster {
    key: PhotoRasterKey,
    start: f64,
    input: Option<(Arc<RgbaImage>, f32)>,
    ready: Option<(usize, PhotoRaster)>,
}

impl PhotoRasterState {
    fn clear_replay(&mut self, window: &mut Window) {
        if let Some((_, frame)) = self.replay.take().and_then(|replay| replay.ready) {
            let _ = window.drop_image(frame.image);
        }
    }
}

impl PhotoMedia {
    fn clear_on_next_frame(self: &Rc<Self>, window: &Window) {
        let media = self.clone();
        window.on_next_frame(move |window, _| media.set_source(None, window));
    }

    fn set_source(&self, next: Option<Arc<RgbaImage>>, window: &mut Window) {
        let mut source = self.source.borrow_mut();
        let same = match (&*source, &next) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        *source = next;
        let mut raster = self.raster.borrow_mut();
        raster.requested = None;
        raster.clear_replay(window);
        if let Some((_, still)) = raster.still.take() {
            let _ = window.drop_image(still.image);
        }
    }

    fn paint(self: &Rc<Self>, paint: PhotoPaint, window: &mut Window, cx: &App) {
        let PhotoPaint {
            key,
            replay,
            center,
            zoom,
        } = paint;
        let now = now_ms();
        let replay = replay.and_then(|start| {
            photo_replay_frame(start, now, key.angle).map(|frame| (start, frame))
        });
        let mut raster = self.raster.borrow_mut();
        raster.requested = Some(key);
        let active = replay.filter(|(start, _)| {
            raster
                .replay
                .as_ref()
                .is_some_and(|job| job.start == *start)
        });
        if let Some((start, frame)) = active {
            if raster.replay.as_ref().is_some_and(|job| job.key != key) {
                raster.clear_replay(window);
                raster.replay = Some(PhotoReplayRaster {
                    key,
                    start,
                    input: None,
                    ready: None,
                });
            }
            if let Some((_, image)) = raster.replay.as_ref().and_then(|job| job.ready.as_ref()) {
                image.paint(center, zoom, window);
            }
            // Keep the last animated sample when a worker is late, never flash
            // the saved orientation and then jump backwards into the replay.
            self.queue_replay(frame, &mut raster, window, cx);
        } else if let Some((_, image)) = raster.still.as_ref() {
            image.paint(center, zoom, window);
        }
        if !raster.running && raster.still.as_ref().is_none_or(|(ready, _)| *ready != key) {
            self.queue_still(key, &mut raster, window, cx);
        }
    }

    fn queue_still(
        self: &Rc<Self>,
        key: PhotoRasterKey,
        raster: &mut PhotoRasterState,
        window: &Window,
        cx: &App,
    ) {
        let Some(source) = self.source.borrow().clone() else {
            return;
        };
        raster.running = true;
        let media = Rc::downgrade(self);
        window
            .spawn(cx, async move |cx| {
                let input = source.clone();
                let still = cx
                    .background_executor()
                    .spawn(async move { PhotoRaster::bake_still(&input, key) })
                    .await;
                cx.update(|window, _| {
                    let Some(media) = media.upgrade() else {
                        return;
                    };
                    let mut raster = media.raster.borrow_mut();
                    raster.running = false;
                    // A pointer drag may outrun raster preparation. Publish the
                    // newest completed sample for the same source rather than
                    // freezing until release, unless we already show the target.
                    if raster.requested.is_some_and(|target| {
                        target == key
                            || raster
                                .still
                                .as_ref()
                                .is_none_or(|(shown, _)| *shown != target)
                    }) && media
                        .source
                        .borrow()
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &source))
                        && let Some((_, old)) = raster.still.replace((key, still))
                    {
                        let _ = window.drop_image(old.image);
                    }
                    window.refresh();
                })
                .ok();
            })
            .detach();
    }

    fn queue_replay(
        self: &Rc<Self>,
        frame: usize,
        raster: &mut PhotoRasterState,
        window: &Window,
        cx: &App,
    ) {
        let Some(replay) = raster.replay.as_ref() else {
            return;
        };
        if raster.replay_running
            || replay
                .ready
                .as_ref()
                .is_some_and(|(shown, _)| *shown >= frame)
        {
            return;
        }
        let Some(source) = self.source.borrow().clone() else {
            return;
        };
        let (key, start) = (replay.key, replay.start);
        let prepared = replay.input.clone();
        raster.replay_running = true;
        let media = Rc::downgrade(self);
        window
            .spawn(cx, async move |cx| {
                let input = source.clone();
                let ((input, scale), image) = cx
                    .background_executor()
                    .spawn(async move {
                        let (input, scale) = prepared.unwrap_or_else(|| {
                            let (pixels, scale) = PhotoRaster::resize(
                                &input,
                                key,
                                PHOTO_REPLAY_SIDE,
                                key.w.hypot(key.h),
                            );
                            (Arc::new(pixels), scale)
                        });
                        let angle = photo_replay_angle(key.angle, frame);
                        let image = PhotoRaster::bake(&input, key, angle, scale);
                        ((input, scale), image)
                    })
                    .await;
                cx.update(|window, _| {
                    let Some(media) = media.upgrade() else {
                        return;
                    };
                    let mut raster = media.raster.borrow_mut();
                    raster.replay_running = false;
                    if let Some(replay) = raster.replay.as_mut()
                        && (replay.key, replay.start) == (key, start)
                        && now_ms() < start + PHOTO_ROTATE_MS
                        && media
                            .source
                            .borrow()
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, &source))
                    {
                        replay.input = Some((input, scale));
                        if let Some((_, old)) = replay.ready.replace((frame, image)) {
                            let _ = window.drop_image(old.image);
                        }
                    }
                    // The page already requests a frame while the replay clock is active.
                })
                .ok();
            })
            .detach();
    }
}

struct PhotoPaint {
    key: PhotoRasterKey,
    replay: Option<f64>,
    center: gpui::Point<Pixels>,
    zoom: f32,
}

impl PhotoCardAppearance {
    fn for_preview(&self, merged_device: &Value) -> Self {
        Self {
            draft: super::surfaces::inspector::InspectorDraft::from_value(merged_device),
            media: self.media.clone(),
            preview: true,
        }
    }

    fn has_picture(&self) -> bool {
        self.media
            .as_ref()
            .is_some_and(|media| media.source.borrow().is_some())
    }

    fn photo_geometry(
        &self,
        width: f32,
        height: f32,
        metrics: Metrics,
        theme: ThemeId,
    ) -> Option<(Rc<PhotoMedia>, PhotoRasterKey, gpui::Point<Pixels>)> {
        let media = self.media.clone()?;
        let (w, h) = media.source.borrow().as_ref()?.dimensions();
        let angle = self.draft.rotation;
        let picture = logic::photo_layout::card_image_box(
            f64::from(w),
            f64::from(h),
            f64::from(width),
            f64::from(height),
            f64::from(angle),
            f64::from(self.draft.ratio),
        )?;
        let w = picture.width as f32;
        let h = picture.height as f32;
        let (dx_base, dy_base) = if angle.abs() == 90.0 { (h, w) } else { (w, h) };
        let offset = point(
            px(metrics.s(dx_base * self.draft.dx / 100.0)),
            px(metrics.s(dy_base * self.draft.dy / 100.0)),
        );
        let shadow = self.draft.shadow.then_some(if theme == ThemeId::Dark {
            [0, 0, 0, 97]
        } else {
            [30, 35, 50, 38]
        });
        // Quantize the target so subpixel layout changes can reuse the raster.
        let key = PhotoRasterKey {
            w: w.round().max(1.0),
            h: h.round().max(1.0),
            density: metrics.zoom,
            angle,
            shadow,
        };
        Some((media, key, offset))
    }

    fn picture(
        &self,
        width: f32,
        height: f32,
        metrics: Metrics,
        theme: ThemeId,
        replay: Option<f64>,
    ) -> Option<Div> {
        let (media, key, offset) = self.photo_geometry(width, height, metrics, theme)?;
        let replay = replay.filter(|_| !self.preview);
        Some(
            div().absolute().inset_0().child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        let clip = window.content_mask().bounds.intersect(&bounds);
                        if clip.size.width <= px(0.0) || clip.size.height <= px(0.0) {
                            return;
                        }
                        let key = PhotoRasterKey {
                            density: key.density * window.scale_factor(),
                            ..key
                        };
                        media.paint(
                            PhotoPaint {
                                key,
                                replay,
                                center: bounds.center() + offset,
                                zoom: metrics.zoom,
                            },
                            window,
                            cx,
                        );
                    },
                )
                .size_full(),
            ),
        )
    }
}

fn photo_glow(width: f32, height: f32, metrics: Metrics, theme: ThemeId) -> impl IntoElement {
    const RADIAL: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" preserveAspectRatio="none"><defs><radialGradient id="g"><stop offset="0" stop-color="black"/><stop offset=".72" stop-color="black" stop-opacity="0"/></radialGradient></defs><rect width="100%" height="100%" fill="url(#g)"/></svg>"##;
    let color = if theme == ThemeId::Dark {
        gpui::rgba(0x78a0dc30)
    } else {
        gpui::rgba(0x7891be27)
    };
    svg()
        .data(RADIAL)
        .absolute()
        .left(px(metrics.s(width * 0.11)))
        .top(px(metrics.s(height * 0.13)))
        .w(px(metrics.s(width * 0.78)))
        .h(px(metrics.s(height * 0.78)))
        .text_color(color)
}

/// Inline signal glyph (24 × 24 viewBox).
const SIGNAL_SVG: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" "#,
    r#"stroke="currentColor" stroke-width="2.2" stroke-linecap="round">"#,
    r#"<path d="M4.5 12.5a10.5 10.5 0 0 1 15 0"/>"#,
    r#"<path d="M8 16a6 6 0 0 1 8 0"/>"#,
    r#"<circle cx="12" cy="19.2" r="1.3" fill="currentColor" stroke="none"/></svg>"#
);

/// Link row with the `<svg class="mi__icon">` signal glyph.
fn photo_meta_link_row(
    value: &str,
    typ: PhotoTypography,
    metrics: Metrics,
    ink3: Hsla,
    ink: Hsla,
) -> Div {
    let icon = typ.meta_value;
    div()
        .flex()
        .flex_col()
        .gap(px(metrics.s(typ.gap_label)))
        .min_w(px(0.0))
        .child(styled_text(
            "连接方式",
            typ.meta_label,
            FontWeight::SEMIBOLD,
            ink3,
            metrics,
            FONT_BODY,
            1.1,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(metrics.s(icon * 0.4)))
                .min_w(px(0.0))
                .child(
                    svg()
                        .data(SIGNAL_SVG.as_bytes())
                        .flex_none()
                        .size(px(metrics.s(icon)))
                        .relative()
                        .top(px(metrics.s(-icon * 0.04)))
                        .text_color(ink),
                )
                .child(
                    styled_text(
                        value.to_owned(),
                        typ.meta_value,
                        FontWeight::BOLD,
                        ink,
                        metrics,
                        FONT_BODY,
                        1.15,
                    )
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate(),
                ),
        )
}

fn photo_meta_row(
    label: &'static str,
    value: &str,
    typ: PhotoTypography,
    metrics: Metrics,
    ink3: Hsla,
    ink: Hsla,
    family: &'static str,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(metrics.s(typ.gap_label)))
        .min_w(px(0.0))
        .child(styled_text(
            label,
            typ.meta_label,
            FontWeight::SEMIBOLD,
            ink3,
            metrics,
            FONT_BODY,
            1.1,
        ))
        .child(
            styled_text(
                value.to_owned(),
                typ.meta_value,
                FontWeight::BOLD,
                ink,
                metrics,
                family,
                1.15,
            )
            .truncate(),
        )
}

fn photo_chip(
    chip: logic::CardChip,
    typ: PhotoTypography,
    metrics: Metrics,
    tokens: &'static Tokens,
) -> Div {
    let (bg, fg) = match chip.tone {
        logic::CardTone::Live => (tokens.color("live-bg"), tokens.color("ink-good")),
        logic::CardTone::Warn => (tokens.color("danger-bg"), tokens.color("ink-low")),
    };
    div()
        .flex_none()
        .rounded_full()
        .px(px(metrics.s(typ.content_w * 0.024)))
        .py(px(metrics.s(typ.content_w * 0.01)))
        .bg(bg)
        .child(styled_text(
            chip.text,
            typ.chip,
            FontWeight::SEMIBOLD,
            fg.into(),
            metrics,
            FONT_BODY,
            1.15,
        ))
}

fn photo_empty_tile(
    index: usize,
    theme: &'static Theme,
    metrics: Metrics,
    tokens: &'static Tokens,
    textures: &GlassTextures,
    window_size: (f32, f32),
    card_w: f32,
    card_h: f32,
) -> impl IntoElement {
    let ink: Hsla = tokens.ink().into();
    let typ = photo_typography(card_w);
    let orb_size = (card_w * 0.58).min(380.0);
    div()
        .id(format!("summary-photo-empty-{index}"))
        .flex_none()
        .w(px(metrics.s(card_w)))
        .h(px(metrics.s(card_h)))
        .cursor_pointer()
        .on_click(|_, _, _| {
            crate::state::send_global_action(crate::state::AppAction::OpenAdd);
        })
        .child(photo_card_surface(
            "empty-photo-surface",
            ControlStyle::new(*theme, metrics),
            textures,
            window_size,
            div()
                .relative()
                .w_full()
                .h(px(metrics.s(card_h)))
                .overflow_hidden()
                .pt(px(metrics.s(typ.pad_top)))
                .px(px(metrics.s(typ.pad_x)))
                .pb(px(metrics.s(typ.pad_bottom)))
                .flex()
                .flex_col()
                .child(styled_text(
                    "待添加",
                    typ.brand,
                    FontWeight::EXTRA_BOLD,
                    ink,
                    metrics,
                    FONT_BODY,
                    1.1,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(0.6)
                        .child(battery_orb(
                            theme,
                            metrics,
                            OrbTone::None,
                            tokens.color("faint"),
                            metrics.s(orb_size),
                            vxe_ui::motion::orb_clock_ms(),
                        )),
                ),
        ))
        .press_feedback()
}

/// Size the SVG from photo-card container units, not from a fixed device zoom.
fn battery_glyph(
    metrics: Metrics,
    content_w: f32,
    level: Option<f32>,
    color: Hsla,
    ink: Hsla,
) -> impl IntoElement {
    photo_battery_icon(
        metrics.s(content_w * 0.068),
        metrics.s(content_w * 0.036),
        level,
        ink,
        color,
    )
}

/// Vertical watermark column (GPUI has no `writing-mode`).
fn vertical_watermark(text: &str, size_design: f32, metrics: Metrics, color: Hsla) -> AnyElement {
    let font_px = metrics.s(size_design).round().clamp(6.0, 400.0) as u32;
    if let Some((image, width, height)) =
        crate::services::vertical_text::texture(text, font_px, color)
    {
        // GPUI packs RenderImage into a sprite atlas and bilinear sampling at a
        // fractional DPI can bleed a 1px line from the neighbouring tile on the
        // right/bottom edge. The texture already carries 2px transparent padding,
        // so clip 1px off every side to hide the outer sampled row/column.
        let w = width as f32;
        let h = height as f32;
        return div()
            .relative()
            .flex_none()
            .w(px((w - 2.0).max(1.0)))
            .h(px((h - 2.0).max(1.0)))
            .overflow_hidden()
            .child(
                img(ImageSource::Render(image))
                    .absolute()
                    .left(px(-1.0))
                    .top(px(-1.0))
                    .w(px(w))
                    .h(px(h)),
            )
            .into_any_element();
    }
    let mut col = div().flex().flex_col().items_center();
    for ch in text.chars() {
        col = col.child(styled_text(
            ch.to_string(),
            size_design,
            FontWeight::EXTRA_BOLD,
            color,
            metrics,
            FONT_BODY,
            1.02,
        ));
    }
    col.into_any_element()
}

/// Font size so the vertical run fits 76 % of the card height and 22 % of its width.
fn watermark_font_size(card_w: f32, card_h: f32, text: &str) -> f32 {
    let width_cap = card_w * 0.22;
    // `fitWm`: measure the real run at 100 px, then cap to 76 % height.
    let ratio = crate::services::vertical_text::run_ratio(text).max(0.2);
    let height_cap = (card_h * 0.76) / ratio;
    width_cap.min(height_cap).max(6.0)
}

fn styled_text(
    text: impl Into<SharedString>,
    design_size: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
    family: &'static str,
    line_ratio: f32,
) -> Div {
    let size = metrics.font(design_size.max(0.0));
    div()
        .flex_none()
        .font_family(family)
        .text_size(px(size))
        .line_height(px((size * line_ratio).round().max(1.0)))
        .font_weight(weight)
        .text_color(color)
        .child(text.into())
}

// ---------------------------------------------------------------------------
// Summary data helpers (pure where possible)
// ---------------------------------------------------------------------------

/// Statuses that are really attached (absent hardware hidden, `Subsets` rule).
#[cfg(test)]
fn visible_statuses(statuses: &[BatteryStatus]) -> Vec<BatteryStatus> {
    statuses_for_display(statuses, "connected")
}

fn is_shown(status: &BatteryStatus, display: &str) -> bool {
    display == "all" || status.state != BatteryState::Absent
}

fn statuses_for_display(statuses: &[BatteryStatus], display: &str) -> Vec<BatteryStatus> {
    statuses
        .iter()
        .filter(|status| is_shown(status, display))
        .cloned()
        .collect()
}

#[cfg(test)]
fn summary_figures(statuses: &[BatteryStatus]) -> SummaryFigures {
    summary_figures_for(&visible_statuses(statuses))
}

fn summary_figures_for(visible: &[BatteryStatus]) -> SummaryFigures {
    let display: Vec<logic::DeviceStatus> = visible.iter().map(to_display).collect();
    let stats = logic::stats(&display);
    SummaryFigures {
        total: visible.len(),
        online: stats.online,
        avg: if stats.min.is_some() {
            Some(stats.avg)
        } else {
            None
        },
        min: stats.min,
    }
}

/// Card fields resolved with `ui_logic::card`.
struct CardDisplay {
    /// Display level (live reading, else the cached one).
    level: Option<f32>,
    /// True when the level is this refresh's live reading.
    live: bool,
    /// Connection chip text (device link, else `2.4G`).
    link: String,
    /// Brand name (first word of the label).
    brand: String,
    /// Model name (label without the brand prefix).
    model: String,
    /// Hardware identifier (`VID:PID`, XInput slot or the device id).
    ident: String,
    /// `充电中` / `电池供电`.
    power: &'static str,
    /// Below the `warn` threshold.
    low: bool,
    /// Bottom status chip (photo cards).
    chip: logic::CardChip,
}

fn card_display(status: &BatteryStatus, good: i32, warn: i32) -> CardDisplay {
    let display = to_display(status);
    let readout = logic::level_of(&display);
    let low = logic::card_low(Some(&display), f64::from(good), f64::from(warn));
    let config = logic::CardConfig {
        id: status.id.clone(),
        label: status.label.clone(),
        profile: status.profile.clone(),
        link: status.link.clone(),
        ..Default::default()
    };
    let (brand, model) = if status.profile.eq_ignore_ascii_case("hidpp") {
        logic::logitech_names(&status.label)
    } else {
        let brand = logic::brand_of(&status.label);
        let model = logic::name_of(&status.label, &brand);
        (brand, model)
    };
    CardDisplay {
        level: readout.level.map(|value| value as f32),
        live: readout.live,
        link: logic::card_link(&config, Some(&display)),
        brand,
        model,
        ident: card_ident(status),
        power: logic::card_power(Some(&display)),
        low,
        chip: logic::card_chip(Some(&display), readout.level, low),
    }
}

fn card_ident(status: &BatteryStatus) -> String {
    if status.vid.trim().is_empty() && status.pid.trim().is_empty() {
        if status.id.is_empty() {
            "—".to_owned()
        } else {
            status.id.clone()
        }
    } else {
        logic::device_ident(&status.vid, &status.pid, "")
    }
}

/// Device silhouette resolved with `ui_logic::card::resolve_card_icon`.
fn card_icon(status: &BatteryStatus) -> logic::DeviceIcon {
    logic::resolve_card_icon(
        logic::DeviceIcon::from_str(&status.icon),
        &status.profile,
        &status.link,
    )
}

/// Band colour token for a display level (faint when there is no reading).
fn band_rgba(level: Option<f32>, snap: &Snapshot, tokens: &'static Tokens) -> Rgba {
    let Some(level) = level.filter(|value| value.is_finite()) else {
        return tokens.color("batt-faint");
    };
    match logic::band_of(
        Some(f64::from(level)),
        f64::from(snap.good),
        f64::from(snap.warn),
    ) {
        logic::BatteryBand::Good => tokens.color("batt-good"),
        logic::BatteryBand::Mid => tokens.color("batt-mid"),
        logic::BatteryBand::Low => tokens.color("batt-low"),
    }
}

fn photo_band_rgba(
    level: Option<f32>,
    status: &BatteryStatus,
    snap: &Snapshot,
    tokens: &'static Tokens,
) -> Rgba {
    band_tone_rgba(
        level,
        &status.colors,
        snap.good,
        snap.warn,
        &snap.band_colors,
        tokens,
    )
}

/// Battery-band display colour from plain `Send` inputs (device override →
/// global palette → factory), shared by the live render and the background
/// theme pre-bake.
pub(crate) fn band_tone_rgba(
    level: Option<f32>,
    colors: &Map<String, Value>,
    good: i32,
    warn: i32,
    band_colors: &logic::BandColors,
    tokens: &'static Tokens,
) -> Rgba {
    let Some(level) = level.filter(|value| value.is_finite()) else {
        return tokens.color("batt-faint");
    };
    let band = logic::band_of(Some(f64::from(level)), f64::from(good), f64::from(warn));
    let device = super::surfaces::panels::band_colors_from(Some(colors));
    match logic::band_color(band, band_colors, &device) {
        logic::ColorKey::Green => tokens.color("batt-good"),
        logic::ColorKey::Blue => tokens.color("batt-mid"),
        logic::ColorKey::Red => tokens.color("batt-low"),
        color => palette_color(tokens, color.as_str()),
    }
}

fn orb_tone(level: Option<f32>, snap: &Snapshot) -> OrbTone {
    let Some(level) = level.filter(|value| value.is_finite()) else {
        return OrbTone::None;
    };
    match logic::band_of(
        Some(f64::from(level)),
        f64::from(snap.good),
        f64::from(snap.warn),
    ) {
        logic::BatteryBand::Good => OrbTone::Good,
        logic::BatteryBand::Mid => OrbTone::Mid,
        logic::BatteryBand::Low => OrbTone::Low,
    }
}

/// Six-colour palette token for the device accent.
fn palette_color(tokens: &'static Tokens, key: &str) -> Rgba {
    let name = match logic::ColorKey::from_str(key) {
        Some(logic::ColorKey::Blue) => "pal-blue",
        Some(logic::ColorKey::Red) => "pal-red",
        Some(logic::ColorKey::Green) => "pal-green",
        Some(logic::ColorKey::Purple) => "pal-purple",
        Some(logic::ColorKey::Amber) => "pal-amber",
        Some(logic::ColorKey::Cyan) => "pal-cyan",
        None => return tokens.accent(),
    };
    tokens.color(name)
}

/// Page height inside the shell (design px): the shell reserves the 88 px header,
/// the page-host 2 px inset and its 6 px bottom pad. The client area can be a
/// few pixels smaller than the nominal canvas (custom-chrome inset).
fn page_height_design(window_h: f32, metrics: Metrics) -> f32 {
    (window_h / metrics.zoom - HEADER_H - 2.0 - 6.0).max(360.0)
}

/// Height of the card / fit region (design px): hero + head + status line removed.
fn content_region_height(page_h: f32) -> f32 {
    (page_h - SUMMARY_CHROME_H).max(120.0)
}

/// Summary content width (design px), same rule as the devices page.
fn summary_content_width(window_w: f32, metrics: Metrics, sidebar_w: f32) -> f32 {
    (window_w / metrics.zoom - sidebar_w - 20.0 - 24.0).max(420.0)
}

/// Fit for the photo overview; empty states use the two placeholder tiles.
/// Columns stay fixed to what the default canvas picks for this device count,
/// so resizing scales the cards instead of reflowing the grid.
fn photo_grid_fit(count: usize, width: f32, height: f32) -> logic::OverviewFit {
    let items = if count == 0 { 2 } else { count };
    let gap = f64::from(GRID_GAP);
    let aspect = logic::OVERVIEW_CARD_ASPECT;
    let base = logic::overview_fit_layout(
        items as f64,
        logic::OVERVIEW_WIDTH,
        logic::OVERVIEW_HEIGHT,
        gap,
        aspect,
    );
    let cols = base.cols.max(1);
    let rows = items.div_ceil(cols);
    logic::fixed_grid_fit(cols, rows, f64::from(width), f64::from(height), gap, aspect)
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// Custom wallpaper for the next main-window bake. A wallpaper revision change
/// (save / clear / preview) discards the copy kept from the previous revision so
/// a cleared or replaced wallpaper can never fall back to it.
fn custom_source_after_revision(
    revision_changed: bool,
    cached: Option<Option<std::sync::Arc<RgbaImage>>>,
    current: Option<std::sync::Arc<RgbaImage>>,
) -> Option<std::sync::Arc<RgbaImage>> {
    let retained = if revision_changed { None } else { current };
    cached.flatten().or(retained)
}
// ---------------------------------------------------------------------------
// Devices page: pure geometry / interaction helpers
// ---------------------------------------------------------------------------

/// Drag payload for card/row reordering (id is the only load-bearing field).
#[derive(Clone)]
struct DeviceDrag {
    id: String,
    label: String,
}

/// Post-drop FLIP settle: offset from the old grid slot, eased back to zero.
#[derive(Clone, Copy)]
struct FlipSettle {
    dx: f32,
    dy: f32,
    start_ms: f64,
}

fn drag_lift_offset(active: bool) -> f32 {
    if active { -6.0 } else { 0.0 }
}

/// Card-shaped drag preview (the drag follows the pointer with the card).
#[derive(Clone)]
struct PhotoGhost {
    card_w: f32,
    card_h: f32,
    typ: PhotoTypography,
    appearance: PhotoCardAppearance,
    brand: SharedString,
    model: SharedString,
    wm: SharedString,
    pct: SharedString,
    link: SharedString,
    ident: SharedString,
    power: SharedString,
    chip: logic::CardChip,
    level: Option<f32>,
    low: bool,
    tone: OrbTone,
    theme: &'static Theme,
    batt: Hsla,
    ink: Hsla,
    ink2: Hsla,
    ink3: Hsla,
    wm_color: Hsla,
    metrics: Metrics,
    tokens: &'static Tokens,
}

impl PhotoGhost {
    fn render_card(&self) -> Div {
        let m = self.metrics;
        let typ = self.typ;
        let card_w = self.card_w;
        let card_h = self.card_h;
        let orb_size = photo_card_orb_size(card_w, card_h);
        let wm_size = watermark_font_size(card_w, card_h, &self.wm);
        let wm = vertical_watermark(&self.wm, wm_size, m, self.wm_color);
        let picture = self
            .appearance
            .picture(card_w, card_h, m, self.theme.id, None);
        let orb = picture.is_none().then(|| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(battery_orb(
                    self.theme,
                    m,
                    self.tone,
                    self.batt,
                    m.s(orb_size),
                    0.0,
                ))
        });
        div()
            .relative()
            .w(px(m.s(card_w)))
            .h(px(m.s(card_h)))
            .rounded(px(m.s(20.0)))
            .border_1()
            .border_color(self.tokens.color("card-line"))
            .bg(solid_background(self.tokens.color("menu-solid")))
            .shadow(vec![
                BoxShadow::new(
                    px(0.0),
                    px(m.s(16.0)),
                    Hsla::from(self.tokens.color("shadow-float")).opacity(0.30),
                )
                .blur_radius(px(m.s(40.0))),
            ])
            .overflow_hidden()
            .when_some(picture, |el, picture| el.child(picture))
            .when_some(orb, |el, orb| el.child(orb))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(m.s(card_w * 0.032)))
                    .flex()
                    .items_center()
                    .child(wm),
            )
            .child(
                div()
                    .size_full()
                    .pt(px(m.s(typ.pad_top)))
                    .px(px(m.s(typ.pad_x)))
                    .pb(px(m.s(typ.pad_bottom)))
                    .flex()
                    .flex_col()
                    .child(styled_text(
                        self.brand.clone(),
                        typ.brand,
                        FontWeight::EXTRA_BOLD,
                        self.ink,
                        m,
                        FONT_BODY,
                        1.05,
                    ))
                    .child(div().mt(px(m.s(typ.gap_model))).child(styled_text(
                        self.model.clone(),
                        typ.model,
                        FontWeight::NORMAL,
                        self.ink2,
                        m,
                        FONT_BODY,
                        1.25,
                    )))
                    .child(
                        div()
                            .mt(px(m.s(typ.content_w * 0.026)))
                            .flex()
                            .items_center()
                            .gap(px(m.s(typ.gap_batt)))
                            .child(battery_glyph(
                                m,
                                typ.content_w,
                                self.level,
                                self.batt,
                                self.ink,
                            ))
                            .child(styled_text(
                                self.pct.clone(),
                                typ.pct,
                                FontWeight::BOLD,
                                if self.low {
                                    self.tokens.color("ink-low").into()
                                } else {
                                    self.ink
                                },
                                m,
                                FONT_NUM,
                                1.15,
                            )),
                    )
                    .child(div().flex_1().min_h(px(0.0)))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_end()
                            .gap(px(m.s(typ.content_w * 0.02)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(m.s(typ.gap_meta)))
                                    .child(photo_meta_link_row(
                                        &self.link, typ, m, self.ink3, self.ink,
                                    ))
                                    .child(photo_meta_row(
                                        "设备标识",
                                        &self.ident,
                                        typ,
                                        m,
                                        self.ink3,
                                        self.ink,
                                        FONT_MONO,
                                    ))
                                    .when(!typ.compact, |el| {
                                        el.child(photo_meta_row(
                                            "供电状态",
                                            &self.power,
                                            typ,
                                            m,
                                            self.ink3,
                                            self.ink,
                                            FONT_BODY,
                                        ))
                                    }),
                            )
                            .when(!typ.compact, |el| {
                                el.child(photo_chip(self.chip, typ, m, self.tokens))
                            }),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(m.s(9.0)))
                    .right(px(m.s(9.0)))
                    .size(px(m.s(22.0)))
                    .rounded(px(m.s(7.0)))
                    .bg(grip_background())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(line_icon(LineIconName::Move, m.s(15.0), self.ink3)),
            )
    }
}

/// GPUI renders the dragged value in its own view; photo cards get a card ghost.
struct DragGhost {
    label: SharedString,
    photo: Option<PhotoGhost>,
}

impl Render for DragGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(photo) = &self.photo {
            // GPUI anchors the ghost at the grip origin; shift the card so the
            // grip stays under the pointer.
            let offset_x = -(photo.card_w - 9.0 - 22.0);
            let offset_y = -9.0;
            return div().relative().w(px(1.0)).h(px(1.0)).child(
                div()
                    .absolute()
                    .left(px(photo.metrics.s(offset_x)))
                    .top(px(photo.metrics.s(offset_y)))
                    .child(photo.render_card()),
            );
        }
        div()
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(Hsla::from(Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.24,
            }))
            .bg(Hsla::from(Rgba {
                r: 0.12,
                g: 0.13,
                b: 0.16,
                a: 0.92,
            }))
            .text_color(Hsla::from(Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.92,
            }))
            .text_size(px(13.0))
            .child(self.label.clone())
    }
}

/// Armed two-click delete (shared by both device pages).
#[derive(Clone, Debug, PartialEq)]
struct PendingDelete {
    id: String,
    deadline_ms: f64,
}

/// Result of one click on a delete control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeleteAction {
    Arm,
    Delete,
}

/// Two-click delete state machine.
fn delete_click(pending: Option<&PendingDelete>, id: &str, now_ms: f64) -> DeleteAction {
    match pending {
        Some(pending) if pending.id == id && now_ms < pending.deadline_ms => DeleteAction::Delete,
        _ => DeleteAction::Arm,
    }
}

/// Trimmed rename value, or `None` when empty / unchanged.
fn normalized_label(text: &str, current: &str) -> Option<String> {
    let label = text.trim();
    if label.is_empty() || label == current.trim() {
        None
    } else {
        Some(label.to_owned())
    }
}

/// `H:MM` / `HH：MM` / `HH.MM` → `HH:MM`; out-of-range input returns `None`
/// (`normalizeClock`).
fn normalize_clock(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|ch| match ch {
            '：' | '.' | '。' => ':',
            other => other,
        })
        .collect();
    let (hour, minute) = cleaned.split_once(':')?;
    let hour: u32 = hour.trim().parse().ok()?;
    let minute: u32 = minute.trim().parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(format!("{hour:02}:{minute:02}"))
}

/// Visible (attached) ids in persisted order.
fn visible_ids(statuses: &[BatteryStatus], display: &str) -> Vec<String> {
    statuses
        .iter()
        .filter(|status| is_shown(status, display))
        .map(|status| status.id.clone())
        .collect()
}

/// `(visible, hidden)` counts for the devices pages.
fn page_counts(statuses: &[BatteryStatus], display: &str) -> (usize, usize) {
    let visible = statuses
        .iter()
        .filter(|status| is_shown(status, display))
        .count();
    (visible, statuses.len().saturating_sub(visible))
}

fn summary_orbs_wanted(statuses: &[BatteryStatus], display: &str) -> bool {
    statuses.iter().any(|status| is_shown(status, display))
}

fn shows_photo_edit_toggle(page: MainPage) -> bool {
    page == MainPage::Devices
}

/// Device grid is fixed to at most four cards per row, two rows per page.
const PHOTO_GRID_COLS: usize = 4;
const PHOTO_GRID_ROWS_PER_PAGE: usize = 2;

/// Device-page grid geometry in design pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PhotoGridGeometry {
    cols: usize,
    rows: usize,
    card_w: f32,
    card_h: f32,
    grid_w: f32,
    content_h: f32,
}

/// Devices grid geometry: fixed four columns and two rows per page with a
/// fixed 2/3 card aspect (same rule as the photo overview); extra rows scroll
/// and the grid is centred in the viewport.
fn photo_grid_geometry(content_w: f32, available_h: f32, cells: usize) -> PhotoGridGeometry {
    let cols = PHOTO_GRID_COLS;
    let rows_per_page = PHOTO_GRID_ROWS_PER_PAGE;
    let content_w = if content_w.is_finite() {
        content_w.max(1.0)
    } else {
        1.0
    };
    let available_h = if available_h.is_finite() {
        available_h.max(1.0)
    } else {
        1.0
    };
    let fit = logic::fixed_grid_fit(
        cols,
        rows_per_page,
        f64::from(content_w),
        f64::from(available_h),
        f64::from(GRID_GAP),
        logic::OVERVIEW_CARD_ASPECT,
    );
    let rows = cells.max(1).div_ceil(cols);
    let card_w = fit.card_width as f32;
    let card_h = fit.card_height as f32;
    let grid_w = fit.grid_width as f32;
    let content_h =
        PHOTO_GRID_TOP + rows.max(1) as f32 * card_h + GRID_GAP * (rows as f32 - 1.0).max(0.0);
    PhotoGridGeometry {
        cols,
        rows,
        card_w,
        card_h,
        grid_w,
        content_h,
    }
}

/// Orb diameter inside a photo card (`min(46cqw, frame height)`; cqw is the
/// card content box and the frame keeps the devices 207:114 aspect).
fn photo_card_orb_size(card_w: f32, card_h: f32) -> f32 {
    let content_w = (card_w.max(0.0) * 0.86 - 3.0).max(1.0);
    let frame_h = (card_w.max(0.0) * 114.0 / 207.0).min(card_h.max(0.0));
    (content_w * 0.46).min(frame_h).max(24.0)
}

/// Move one visible id to a new index; no-op on bad indices.
fn move_visible_id(order: &mut [String], from: usize, to: usize) -> bool {
    if from >= order.len() || to >= order.len() || from == to {
        return false;
    }
    let id = order[from].clone();
    let mut list = order.to_vec();
    list.remove(from);
    list.insert(to, id);
    order.clone_from_slice(&list);
    true
}

/// `Identified` adapter so the core `reorder_subset` can move statuses.
#[derive(Clone)]
struct OrderedStatus(BatteryStatus);

impl logic::Identified for OrderedStatus {
    fn id(&self) -> &str {
        &self.0.id
    }
}

/// Reorder statuses by a visible-id order; absent slots keep their positions.
fn reorder_statuses(statuses: &[BatteryStatus], visible_order: &[String]) -> Vec<BatteryStatus> {
    let all_ids: Vec<String> = statuses.iter().map(|status| status.id.clone()).collect();
    let full_order = logic::reorder_subset(&all_ids, visible_order);
    let items: Vec<OrderedStatus> = statuses.iter().cloned().map(OrderedStatus).collect();
    logic::reorder_subset(&items, &full_order)
        .into_iter()
        .map(|item| item.0)
        .collect()
}

/// Stable element-id seed for per-device ids (ids are arbitrary strings).
fn stable_hash(id: &str) -> usize {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash as usize
}

fn grip_background() -> Hsla {
    Hsla::from(Rgba {
        r: 0.498,
        g: 0.498,
        b: 0.498,
        a: 0.14,
    })
}

// ---------------------------------------------------------------------------
// Devices page
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn photo_devices_page(
    snap: &Snapshot,
    theme: &'static Theme,
    metrics: Metrics,
    tokens: &'static Tokens,
    style: ControlStyle,
    textures: &GlassTextures,
    window_size: (f32, f32),
    view: &Entity<MainView>,
    rename_field: &Entity<TextField>,
    scroll: ScrollViewState,
    pending: Option<PendingDelete>,
    drag_target: Option<String>,
    drag_source: Option<String>,
    rename_id: Option<String>,
    lotties: &HashMap<String, LottiePlay>,
    flips: &HashMap<String, FlipSettle>,
    now: f64,
) -> Div {
    let page_h = page_height_design(window_size.1, metrics);
    let content_w = summary_content_width(window_size.0, metrics, snap.sidebar_w);
    let available_h = (page_h - PHOTO_GRID_TOP - PHOTO_GRID_BOTTOM).max(120.0);
    let (visible, hidden) = page_counts(&snap.statuses, &snap.display_devices);
    let statuses: Vec<&BatteryStatus> = snap
        .statuses
        .iter()
        .filter(|status| is_shown(status, &snap.display_devices))
        .collect();
    let cells = if visible == 0 { 2 } else { visible + 1 };
    let geometry = photo_grid_geometry(content_w, available_h, cells);

    // All configured devices are disconnected: one wide empty card
    // (`hiddenCount > 0` branch).
    if visible == 0 && hidden > 0 {
        let empty = photo_hidden_empty(
            hidden,
            theme,
            metrics,
            tokens,
            style,
            textures,
            window_size,
            content_w,
        );
        let content = div()
            .w_full()
            .pt(px(metrics.s(PHOTO_GRID_TOP)))
            .child(empty);
        return photo_scroll_area(theme, metrics, scroll, view, page_h, content);
    }

    let mut tiles: Vec<AnyElement> = Vec::new();
    if visible == 0 {
        for index in 0..2 {
            tiles.push(
                photo_add_tile(
                    index,
                    metrics,
                    tokens,
                    geometry.card_w,
                    geometry.card_h,
                )
                .into_any_element(),
            );
        }
    } else {
        for status in statuses {
            let is_pending = pending
                .as_ref()
                .is_some_and(|pending| pending.id == status.id);
            let is_target = drag_target
                .as_deref()
                .is_some_and(|target| target == status.id);
            let is_renaming = rename_id
                .as_deref()
                .is_some_and(|target| target == status.id);
            let trash_progress = lotties
                .get(&format!("trash-{}", status.id))
                .map(|play| play.sample(now))
                .unwrap_or(0.0);
            let flip = flips
                .get(&status.id)
                .map(|settle| {
                    let t = ((now - settle.start_ms) / FLIP_SETTLE_MS).clamp(0.0, 1.0) as f32;
                    let remaining = 1.0 - EASE.sample(t);
                    (settle.dx * remaining, settle.dy * remaining)
                })
                .unwrap_or((0.0, 0.0));
            tiles.push(
                photo_device_card(
                    status,
                    snap,
                    theme,
                    metrics,
                    tokens,
                    textures,
                    window_size,
                    geometry.card_w,
                    geometry.card_h,
                    view,
                    rename_field,
                    is_pending,
                    is_target,
                    is_renaming,
                    trash_progress,
                    flip,
                    drag_source.as_deref() == Some(status.id.as_str()),
                )
                .into_any_element(),
            );
        }
        tiles.push(
            photo_add_tile(0, metrics, tokens, geometry.card_w, geometry.card_h)
                .into_any_element(),
        );
    }

    let mut rows: Vec<AnyElement> = Vec::new();
    let mut remaining = tiles.into_iter();
    loop {
        let chunk: Vec<AnyElement> = remaining.by_ref().take(geometry.cols).collect();
        if chunk.is_empty() {
            break;
        }
        let mut row = div()
            .flex()
            .flex_none()
            .items_start()
            .justify_center()
            .gap(px(metrics.s(GRID_GAP)));
        for tile in chunk {
            row = row.child(tile);
        }
        rows.push(row.into_any_element());
    }

    let content = div()
        .w_full()
        .pt(px(metrics.s(PHOTO_GRID_TOP)))
        .flex()
        .justify_center()
        .child(
            div()
                .w(px(metrics.s(geometry.grid_w)))
                .flex()
                .flex_col()
                .gap(px(metrics.s(GRID_GAP)))
                .children(rows),
        );
    photo_scroll_area(theme, metrics, scroll, view, page_h, content)
}

/// Clipped photo grid + the wheel handler that drives both offset and thumb.
fn photo_scroll_area(
    theme: &'static Theme,
    metrics: Metrics,
    scroll: ScrollViewState,
    view: &Entity<MainView>,
    page_h: f32,
    content: Div,
) -> Div {
    let scroll_view_height = (page_h - PHOTO_GRID_BOTTOM).max(120.0);
    let scroll_entity = view.clone();
    div()
        .relative()
        .w_full()
        .h_full()
        .on_scroll(move |event, _, cx| {
            let delta = scroll_delta_px(event.delta);
            if delta == 0.0 {
                return;
            }
            scroll_entity.update(cx, |view, cx| {
                view.device_scroll.scroll_by(delta);
                view.schedule_scroll_hide(cx);
                cx.notify();
            });
        })
        .child(scroll_view(
            theme,
            metrics,
            scroll,
            now_ms(),
            scroll_view_height,
            content,
        ))
}

#[allow(clippy::too_many_arguments)]
fn photo_device_card(
    status: &BatteryStatus,
    snap: &Snapshot,
    theme: &'static Theme,
    metrics: Metrics,
    tokens: &'static Tokens,
    textures: &GlassTextures,
    window_size: (f32, f32),
    card_w: f32,
    card_h: f32,
    view: &Entity<MainView>,
    rename_field: &Entity<TextField>,
    pending: bool,
    drag_target: bool,
    renaming: bool,
    trash_progress: f32,
    flip: (f32, f32),
    dragged: bool,
) -> impl IntoElement {
    let ink: Hsla = tokens.ink().into();
    let ink2: Hsla = tokens.ink2().into();
    let ink3: Hsla = tokens.ink3().into();
    let accent: Hsla = tokens.accent().into();
    let fields = card_display(status, snap.good, snap.warn);
    let level = fields.level;
    let batt: Hsla = photo_band_rgba(level, status, snap, tokens).into();
    let typ = photo_typography(card_w);
    let appearance = snap
        .photo_cards
        .as_ref()
        .and_then(|cards| cards.get(&status.id));
    let brand = appearance.map_or(fields.brand.as_str(), |a| a.draft.brand.as_str());
    let model = appearance.map_or(fields.model.as_str(), |a| a.draft.name.as_str());
    let watermark =
        appearance.map_or_else(|| card_icon(status).watermark(), |a| a.draft.wm.as_str());
    let wm_size = watermark_font_size(card_w, card_h, watermark);
    let wm_color: Hsla = tokens.color("pcard-wm").into();
    let orb_size = photo_card_orb_size(card_w, card_h);
    let card_id = format!("device-photo-{}", status.id);
    let fade_key: SharedString = format!("pcard-hover-{}", status.id).into();
    let id = status.id.clone();
    let label = status.label.clone();
    let pct_text = logic::percent(level.map(f64::from));
    let bump_w = snap.refresh_fx.bump_weight();
    let pct_color = bumped_pct_color(
        if fields.low {
            tokens.color("ink-low").into()
        } else {
            ink
        },
        accent,
        bump_w,
    );
    let grip_bg = grip_background();
    let ghost: Option<PhotoGhost> = appearance.map(|appearance| PhotoGhost {
        card_w,
        card_h,
        typ,
        appearance: appearance.clone(),
        brand: brand.to_owned().into(),
        model: model.to_owned().into(),
        wm: watermark.to_owned().into(),
        pct: pct_text.clone().into(),
        link: fields.link.clone().into(),
        ident: fields.ident.clone().into(),
        power: fields.power.to_owned().into(),
        chip: fields.chip,
        level,
        low: fields.low,
        tone: orb_tone(level, snap),
        theme,
        batt,
        ink,
        ink2,
        ink3,
        wm_color,
        metrics,
        tokens,
    });
    let ghost_for_drag = ghost.clone();

    let hover_view = view.clone();
    let hover_id = id.clone();
    let drag_view = view.clone();
    let drag_source = id.clone();
    let move_target = id.clone();
    let drop_view = view.clone();
    let drop_target = id.clone();
    let pending_view = view.clone();
    let pending_id = id.clone();
    let delete_view = view.clone();
    let delete_id = id.clone();
    let config_view = view.clone();
    let config_id = id.clone();
    let delete_grace = PHOTO_DELETE_MS;
    let rename_view = view.clone();
    let rename_id = id.clone();
    let rename_label = label.clone();
    let model_tip: SharedString = model.to_owned().into();
    let tip_style = ControlStyle::new(*theme, metrics);

    // Header: brand / model (rename target) / mini battery + percent.
    // Only grid editing reserves room for the two top-right controls; normal
    // cards keep the full content width like the summary overview cards.
    let controls_reserve = if snap.photo_editing { 72.0 } else { 54.0 };
    let mut top = div()
        .relative()
        .flex_none()
        .flex()
        .flex_col()
        .pr(px(metrics.s(controls_reserve)))
        .child(
            styled_text(
                brand.to_owned(),
                typ.brand,
                FontWeight::EXTRA_BOLD,
                ink,
                metrics,
                FONT_BODY,
                1.05,
            )
            .truncate(),
        );
    if renaming {
        top = top.child(
            div()
                .mt(px(metrics.s(typ.gap_model)))
                .child(inline_rename_editor(
                    rename_field,
                    &rename_view,
                    metrics,
                    card_w - typ.pad_x * 2.0 - controls_reserve,
                )),
        );
    } else {
        top = top.child(
            div()
                .mt(px(metrics.s(typ.gap_model)))
                .id(gpui::ElementId::named_usize(
                    "device-photo-name",
                    stable_hash(&id),
                ))
                .truncate()
                .cursor_pointer()
                .tooltip(move |_, cx| {
                    cx.new(|_| SoundNameTooltip(model_tip.clone(), tip_style))
                        .into()
                })
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    rename_view.update(cx, |view, cx| {
                        view.begin_rename(rename_id.clone(), rename_label.clone(), window, cx)
                    });
                })
                .child(styled_text(
                    model.to_owned(),
                    typ.model,
                    FontWeight::NORMAL,
                    ink2,
                    metrics,
                    FONT_BODY,
                    1.25,
                )),
        );
    }
    top = top.child(
        div()
            .relative()
            .top(px(metrics.s(bump_lift(bump_w))))
            .mt(px(metrics.s(typ.content_w * 0.026)))
            .flex()
            .items_center()
            .gap(px(metrics.s(typ.gap_batt)))
            .child(battery_glyph(metrics, typ.content_w, level, batt, ink))
            .child(styled_text(
                pct_text,
                typ.pct,
                FontWeight::BOLD,
                pct_color,
                metrics,
                FONT_NUM,
                1.15,
            ))
            .when(fields.low, |el| {
                el.child(
                    div()
                        .flex_none()
                        .rounded_full()
                        .px(px(metrics.s(typ.content_w * 0.02)))
                        .py(px(metrics.s(typ.content_w * 0.006)))
                        .bg(tokens.color("danger-bg"))
                        .child(styled_text(
                            "低电量",
                            typ.tag,
                            FontWeight::SEMIBOLD,
                            tokens.color("ink-low").into(),
                            metrics,
                            FONT_BODY,
                            1.15,
                        )),
                )
            }),
    );

    let stage = div().relative().flex_1().min_h(px(0.0));
    // The media layer is absolute inset 0: the orb is centred on the whole
    // card, not on the middle grid row.
    let orb_layer = appearance
        .is_none_or(|appearance| !appearance.has_picture())
        .then(|| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(photo_card_orb(
                    theme,
                    metrics,
                    orb_tone(level, snap),
                    batt,
                    metrics.s(orb_size),
                    vxe_ui::motion::orb_clock_ms(),
                ))
        });

    let bot = div()
        .relative()
        .flex_none()
        .flex()
        .items_end()
        .gap(px(metrics.s(typ.content_w * 0.02)))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(metrics.s(typ.gap_meta)))
                .when(appearance.is_none_or(|a| a.draft.link), |el| {
                    el.child(photo_meta_link_row(&fields.link, typ, metrics, ink3, ink))
                })
                .when(appearance.is_none_or(|a| a.draft.ident), |el| {
                    el.child(photo_meta_row(
                        "设备标识",
                        &fields.ident,
                        typ,
                        metrics,
                        ink3,
                        ink,
                        FONT_MONO,
                    ))
                })
                .when(!typ.compact && appearance.is_none_or(|a| a.draft.power), |el| {
                    el.child(photo_meta_row(
                        "供电状态",
                        fields.power,
                        typ,
                        metrics,
                        ink3,
                        ink,
                        FONT_BODY,
                    ))
                }),
        )
        .when(!typ.compact, |el| {
            el.child(photo_chip(fields.chip, typ, metrics, tokens))
        });

    let watermark_el = vertical_watermark(watermark, wm_size, metrics, wm_color);

    // Top-right controls: grip (idle) / delete + config (hover) / confirm pill.
    let controls: AnyElement = if pending {
        div()
            .id(gpui::ElementId::named_usize(
                "device-photo-confirm",
                stable_hash(&id),
            ))
            .absolute()
            .top(px(metrics.s(9.0)))
            .right(px(metrics.s(9.0)))
            .h(px(metrics.s(26.0)))
            .px(px(metrics.s(10.0)))
            .rounded_full()
            .bg(tokens.color("ink-low"))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_hover(move |hovered, _, cx| notify_hover(&hover_view, &hover_id, *hovered, cx))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                pending_view.update(cx, |view, cx| {
                    view.request_device_delete(pending_id.clone(), delete_grace, cx)
                });
            })
            .child(text_el(
                "再点一次",
                TextSpec::new(FONT_BODY, 11.0, FontWeight::BOLD).scaled(metrics),
                Hsla::from(Rgba {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.96,
                }),
            ))
            .press_feedback()
            .into_any_element()
    } else if snap.photo_editing {
        let cfg_hover_view = config_view.clone();
        let cfg_hover_id = config_id.clone();
        let cfg_click_id = config_id.clone();
        let cfg_key = format!("cfg-{config_id}");
        let cfg_hidden = snap.active_config.as_ref() == Some(&cfg_key);
        let del_hover_view = delete_view.clone();
        let del_hover_id = delete_id.clone();
        let del_lottie_view = delete_view.clone();
        let del_lottie_id = delete_id.clone();
        let del_click_view = delete_view;
        let del_click_id = delete_id;
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_children_prepainted(move |bs, _, cx| {
                if let Some(b) = bs.first() {
                    Triggers::remember(cx, cfg_key.clone(), *b);
                }
            })
            .child({
                let control = div()
                    .absolute()
                    .top(px(metrics.s(9.0)))
                    .right(px(metrics.s(9.0)))
                    .size(px(metrics.s(30.0)))
                    .rounded(px(metrics.s(9.0)))
                    .border_1()
                    .border_color(tokens.color("card-line"))
                    .bg(tokens.color("card"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(tokens.ink2())
                    .child(line_icon(
                        LineIconName::Sliders,
                        metrics.s(16.0),
                        tokens.ink2(),
                    ));
                if cfg_hidden {
                    control.invisible().into_any_element()
                } else {
                    control
                        .id(gpui::ElementId::named_usize(
                            "device-photo-config",
                            stable_hash(&id),
                        ))
                        .cursor_pointer()
                        .hover(move |el| {
                            el.bg(tokens.accent()).text_color(tokens.color("accent-fg"))
                        })
                        .on_hover(move |hovered, _, cx| {
                            notify_hover(&cfg_hover_view, &cfg_hover_id, *hovered, cx)
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            Triggers::open(cx, format!("cfg-{cfg_click_id}"));
                        })
                        .press_feedback()
                        .into_any_element()
                }
            })
            .child(
                div()
                    .id(gpui::ElementId::named_usize(
                        "device-photo-delete",
                        stable_hash(&id),
                    ))
                    .absolute()
                    .top(px(metrics.s(9.0)))
                    .right(px(metrics.s(45.0)))
                    .size(px(metrics.s(30.0)))
                    .rounded(px(metrics.s(9.0)))
                    .border_1()
                    .border_color(tokens.color("card-line"))
                    .bg(tokens.color("card"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(tokens.ink2())
                    .hover(move |el| {
                        el.bg(tokens.color("danger-bg"))
                            .text_color(tokens.color("ink-low"))
                    })
                    .on_hover(move |hovered, _, cx| {
                        notify_hover(&del_hover_view, &del_hover_id, *hovered, cx);
                        let on = *hovered;
                        del_lottie_view.update(cx, |view, cx| {
                            view.set_icon_lottie(
                                &format!("trash-{del_lottie_id}"),
                                on,
                                TRASH_LOTTIE_MS,
                                cx,
                            );
                        });
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        del_click_view.update(cx, |view, cx| {
                            view.request_device_delete(del_click_id.clone(), delete_grace, cx)
                        });
                    })
                    .child({
                        let p = vxe_ui::icons::quantize_progress(trash_progress);
                        trash_icon(
                            metrics.s(16.0 * (1.0 + 0.06 * p)),
                            color_mix(tokens.color("ink-low").into(), ink2, p),
                            p,
                        )
                    })
                    .press_feedback(),
            )
            .into_any_element()
    } else {
        let grip_view = view.clone();
        let grip_id = id.clone();
        let drag_start_view = drag_view.clone();
        let drag_id = drag_source;
        let drag_label = label.clone();
        let diag_view = view.clone();
        let diag_device_id = id.clone();
        let diag_icon_color = Hsla::from(Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.88,
        });
        div()
            .absolute()
            .top(px(metrics.s(9.0)))
            .right(px(metrics.s(9.0)))
            .flex()
            .items_center()
            .gap(px(metrics.s(4.0)))
            .child(
                div()
                    .id(gpui::ElementId::named_usize(
                        "device-photo-diag",
                        stable_hash(&id),
                    ))
                    .size(px(metrics.s(25.0)))
                    .rounded(px(metrics.s(7.0)))
                    .bg(accent.opacity(0.30))
                    .border_1()
                    .border_color(accent.opacity(0.52))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |el| el.bg(accent))
                    .on_click(move |event, window, cx| {
                        cx.stop_propagation();
                        let position = event.position();
                        let anchor = (f32::from(position.x), f32::from(position.y));
                        let view = diag_view.clone();
                        let device_id = diag_device_id.clone();
                        view.update(cx, |view, cx| {
                            view.open_diag(device_id, anchor, window, cx)
                        });
                    })
                    .child(super::diag::diag_icon(
                        metrics.s(15.0),
                        diag_icon_color,
                    ))
                    .press_feedback(),
            )
            .child(
                div()
                    .id(gpui::ElementId::named_usize(
                        "device-photo-grip",
                        stable_hash(&id),
                    ))
                    .size(px(metrics.s(22.0)))
                    .rounded(px(metrics.s(7.0)))
                    .bg(grip_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |el| {
                        el.bg(Hsla::from(Rgba {
                            r: 0.498,
                            g: 0.498,
                            b: 0.498,
                            a: 0.28,
                        }))
                    })
                    .on_hover(move |hovered, _, cx| {
                        notify_hover(&grip_view, &grip_id, *hovered, cx)
                    })
                    .on_drag(
                        DeviceDrag {
                            id: drag_id,
                            label: drag_label,
                        },
                        move |payload, _, _, cx| {
                            drag_start_view.update(cx, |view, cx| {
                                view.drag_source = Some(payload.id.clone());
                                view.ensure_fx_ticker(cx);
                                cx.notify();
                            });
                            let label: SharedString = payload.label.clone().into();
                            let photo = ghost_for_drag.clone();
                            cx.new(move |_| DragGhost { label, photo })
                        },
                    )
                    .child(line_icon(LineIconName::Move, metrics.s(15.0), ink3)),
            )
            .into_any_element()
    };

    let inspector_id = id.clone();
    let import_id = id.clone();
    let card_hover_view = view.clone();
    let card_hover_id = id.clone();
    let card_lottie_view = view.clone();
    let card_lottie_id = id.clone();
    let card_drag_view = drag_view.clone();
    let card_drag_target = move_target;
    let card_drop_view = drop_view;
    let card_drop_target = drop_target;
    div()
        .id(card_id)
        .flex_none()
        .relative()
        .left(px(metrics.s(flip.0)))
        .top(px(metrics.s(flip.1 + drag_lift_offset(dragged))))
        .w(px(metrics.s(card_w)))
        .h(px(metrics.s(card_h)))
        .when(dragged, |el| el.opacity(0.35))
        .when(
            snap.photo_editing
                && snap
                    .active_config
                    .as_deref()
                    .and_then(|k| k.strip_prefix("cfg-"))
                    != Some(inspector_id.as_str()),
            |el| {
                el.cursor_pointer().on_click(move |_, _, cx| {
                    Triggers::open(cx, format!("cfg-{inspector_id}"));
                })
            },
        )
        .on_hover(move |hovered, _, cx| {
            notify_hover(&card_hover_view, &card_hover_id, *hovered, cx);
            if !*hovered {
                let key = format!("trash-{card_lottie_id}");
                card_lottie_view.update(cx, |view, cx| {
                    view.set_icon_lottie(&key, false, TRASH_LOTTIE_MS, cx);
                });
            }
        })
        .on_drag_move::<DeviceDrag>(move |event, _, cx| {
            let source = event.drag(cx).id.clone();
            if source == card_drag_target {
                return;
            }
            let view = card_drag_view.clone();
            let target = card_drag_target.clone();
            view.update(cx, |view, cx| {
                if view.drag_target.as_deref() != Some(target.as_str()) {
                    view.drag_target = Some(target);
                    cx.notify();
                }
            });
        })
        .on_drop(move |payload: &DeviceDrag, _, cx| {
            let source = payload.id.clone();
            let target = card_drop_target.clone();
            card_drop_view.update(cx, |view, cx| {
                view.commit_device_reorder(source, target, cx)
            });
        })
        .on_drop(move |paths: &gpui::ExternalPaths, _, cx| {
            if let Some(path) = paths.0.first() {
                cx.stop_propagation();
                crate::state::send_global_action(AppAction::ImportCardImage(
                    import_id.clone(),
                    path.clone(),
                ));
            }
        })
        .child(photo_card_surface(
            fade_key,
            ControlStyle::new(*theme, metrics),
            textures,
            window_size,
            div()
                .relative()
                .w_full()
                .h(px(metrics.s(card_h)))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(metrics.s(card_w * 0.032)))
                        .flex()
                        .items_center()
                        .child(watermark_el),
                )
                .when(appearance.is_none_or(|a| a.draft.glow), |el| {
                    el.child(photo_glow(card_w, card_h, metrics, theme.id))
                })
                .when_some(
                    appearance.and_then(|a| {
                        a.picture(card_w, card_h, metrics, theme.id, snap.photo_replay)
                    }),
                    |el, picture| el.child(picture),
                )
                .when_some(orb_layer, |el, orb| el.child(orb))
                .when(snap.photo_editing, |el| {
                    el.child(
                        div()
                            .absolute()
                            .inset(px(metrics.s(6.0)))
                            .rounded(px(metrics.s(14.0)))
                            .border_1()
                            .border_dashed()
                            .border_color(accent.opacity(0.55)),
                    )
                })
                .when(drag_target, |el| {
                    el.child(
                        div()
                            .absolute()
                            .inset(px(metrics.s(2.0)))
                            .rounded(px(metrics.s(18.0)))
                            .border_1()
                            .border_color(accent),
                    )
                })
                .child(
                    div()
                        .size_full()
                        .pt(px(metrics.s(typ.pad_top)))
                        .px(px(metrics.s(typ.pad_x)))
                        .pb(px(metrics.s(typ.pad_bottom)))
                        .flex()
                        .flex_col()
                        .child(top)
                        .child(stage)
                        .child(bot),
                )
                .child(controls),
        ))
        .when_some(
            refresh_card_overlay(metrics, tokens, &snap.refresh_fx),
            |el, overlay| el.child(overlay),
        )
}

/// Shared inline rename field with Esc-cancel.
fn inline_rename_editor(
    field: &Entity<TextField>,
    view: &Entity<MainView>,
    metrics: Metrics,
    width: f32,
) -> Div {
    let cancel_view = view.clone();
    div()
        .w(px(metrics.s(width.max(80.0))))
        .h(px(metrics.s(44.0)))
        .on_key_down(move |event, window, cx| {
            if event.keystroke.key == "escape" {
                let view = cancel_view.clone();
                view.update(cx, |view, cx| view.cancel_rename(window, cx));
            }
        })
        .child(field.clone())
}

/// Forward a hover transition to the shared grace-delayed hover state.
fn notify_hover(view: &Entity<MainView>, id: &str, hovered: bool, cx: &mut App) {
    let target = id.to_owned();
    view.update(cx, |view, cx| view.touch_hover(&target, hovered, cx));
}

/// Dashed “添加设备” tile filling one grid cell.
fn photo_add_tile(
    index: usize,
    metrics: Metrics,
    tokens: &'static Tokens,
    card_w: f32,
    card_h: f32,
) -> impl IntoElement {
    let ink: Hsla = tokens.ink().into();
    let ink3: Hsla = tokens.ink3().into();
    div()
        .id(gpui::ElementId::named_usize("devices-add", index))
        .flex_none()
        .w(px(metrics.s(card_w)))
        .h(px(metrics.s(card_h)))
        .rounded(px(metrics.s(20.0)))
        .border_1()
        .border_dashed()
        .border_color(tokens.color("card-line"))
        .bg(tokens.color("card"))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(metrics.s(10.0)))
        .cursor_pointer()
        .hover(move |el| el.border_color(tokens.color("card-line-hover")))
        .on_click(|_, _, _| {
            crate::state::send_global_action(crate::state::AppAction::OpenAdd);
        })
        .child(line_icon(LineIconName::Plus, metrics.s(26.0), ink3))
        .child(text_el(
            "添加设备",
            TextSpec::new(FONT_BODY, 13.0, FontWeight::BOLD).scaled(metrics),
            ink,
        ))
        .press_feedback()
}

/// All configured devices are absent (`hiddenCount > 0` wide empty card).
#[allow(clippy::too_many_arguments)]
fn photo_hidden_empty(
    hidden: usize,
    theme: &'static Theme,
    metrics: Metrics,
    tokens: &'static Tokens,
    style: ControlStyle,
    textures: &GlassTextures,
    window_size: (f32, f32),
    width: f32,
) -> impl IntoElement {
    let ink: Hsla = tokens.ink().into();
    let ink3: Hsla = tokens.ink3().into();
    let cta = pill_button(
        "devices-empty-add",
        "添加设备",
        PillButtonVariant::Primary,
        ButtonSize::Sm,
        Some(LineIconName::Plus),
        false,
        |_, _, cx| {
            Triggers::open(cx, "devices-empty-add");
        },
        style,
    );
    div()
        .flex_none()
        .w(px(metrics.s(width)))
        .h(px(metrics.s(194.0)))
        .child(glass_card(
            theme,
            metrics,
            textures,
            window_size,
            20.0,
            div()
                .w_full()
                .h(px(metrics.s(194.0)))
                .overflow_hidden()
                .pt(px(metrics.s(48.0)))
                .pl(px(metrics.s(28.0)))
                .flex()
                .flex_col()
                .items_start()
                .child(text_el(
                    "没有已连接的设备",
                    TextSpec::new(FONT_BODY, 16.0, FontWeight::BOLD).scaled(metrics),
                    ink,
                ))
                .child(div().mt(px(metrics.s(14.0))).child(text_el(
                    format!("已配置的 {hidden} 台设备现在都没连上，接上后会自动出现"),
                    TextSpec::new(FONT_BODY, 13.0, FontWeight::NORMAL).scaled(metrics),
                    ink3,
                )))
                .child(
                    div()
                        .mt(px(metrics.s(12.0)))
                        .child(Triggers::wrap("devices-empty-add", cta)),
                ),
        ))
}

// ---------------------------------------------------------------------------
// Settings page
// ---------------------------------------------------------------------------

const SETTINGS_TITLE_TOP: f32 = 22.0;
const SETTINGS_TITLE_GAP: f32 = 12.0;
const SETTINGS_CONFIG_H: f32 = 90.0;
const SETTINGS_CONFIG_MT: f32 = 12.0;

fn settings_text(
    text: impl Into<gpui::SharedString>,
    size: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    div()
        .font_family(FONT_BODY)
        .text_size(px(metrics.font(size)))
        .line_height(px(metrics.font(size).round().max(1.0)))
        .font_weight(weight)
        .text_color(color)
        .child(text.into())
}

fn settings_title(
    metrics: Metrics,
    tokens: &'static Tokens,
    text: &'static str,
    hint: Option<&'static str>,
    first: bool,
) -> Div {
    let ink: Hsla = tokens.ink().into();
    let ink3: Hsla = tokens.ink3().into();
    let mut title = div()
        .flex_none()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .pt(px(metrics.s(3.5)))
        .mb(px(metrics.s(SETTINGS_TITLE_GAP)))
        .child(settings_text(text, 20.0, FontWeight::BOLD, ink, metrics));
    if let Some(hint) = hint {
        title = title.child(div().h(px(metrics.font(14.0))).child(settings_text(
            hint,
            13.0,
            FontWeight::NORMAL,
            ink3,
            metrics,
        )));
    }
    if first {
        title
    } else {
        title.mt(px(metrics.s(SETTINGS_TITLE_TOP)))
    }
}

fn settings_card(
    theme: &'static Theme,
    metrics: Metrics,
    textures: &GlassTextures,
    window_size: (f32, f32),
    body: impl IntoElement,
) -> impl IntoElement {
    glass_card(
        theme,
        metrics,
        textures,
        window_size,
        16.0,
        div()
            .w_full()
            .pt(px(metrics.s(18.0)))
            .pr(px(metrics.s(16.0)))
            .pb(px(metrics.s(18.0)))
            .pl(px(metrics.s(24.0)))
            .flex()
            .flex_col()
            .child(body),
    )
}

fn settings_row(
    id: &'static str,
    label: &'static str,
    hint: Option<&str>,
    tone: HintTone,
    size: RowSize,
    control: impl IntoElement,
    metrics: Metrics,
    style: ControlStyle,
) -> impl IntoElement {
    let _ = metrics;
    setting_row(id, label, hint, tone, size, control, None, style)
}

fn settings_row_hover(
    id: &'static str,
    label: &'static str,
    hint: Option<&str>,
    tone: HintTone,
    size: RowSize,
    control: impl IntoElement,
    hover: Option<HoverHooks>,
    metrics: Metrics,
    style: ControlStyle,
) -> impl IntoElement {
    let _ = metrics;
    setting_row(id, label, hint, tone, size, control, hover, style)
}

fn settings_field(field: &Entity<TextField>, metrics: Metrics, width: f32) -> impl IntoElement {
    div().w(px(metrics.s(width))).child(field.clone())
}

fn settings_pill(
    id: &'static str,
    label: &'static str,
    disabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    pill_button(
        id,
        label,
        PillButtonVariant::Soft,
        ButtonSize::SettingsSm,
        None,
        disabled,
        on_click,
        style,
    )
}

fn settings_preview_button(
    id: &'static str,
    active: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    metrics: Metrics,
    style: ControlStyle,
) -> impl IntoElement {
    let tokens = style.tokens();
    let text: Hsla = if active {
        tokens.accent_fg().into()
    } else {
        tokens.ink().into()
    };
    let button = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(metrics.s(64.0)))
        .h(px(metrics.s(44.0)))
        .rounded_full()
        .border_1()
        .border_color(if active {
            tokens.accent()
        } else {
            tokens.color("ctrl-line")
        })
        .bg(if active {
            solid_background(tokens.accent())
        } else {
            style.background("ctrl-bg", "card-hi")
        })
        .shadow(style.shadows("ctrl-shadow"))
        .text_color(text)
        .cursor_pointer()
        .on_click(on_click)
        .child(settings_text(
            if active { "收起" } else { "预览" },
            14.0,
            FontWeight::BOLD,
            text,
            metrics,
        ));
    button
        .when(!active, |el| {
            el.hover(|el| el.border_color(tokens.color("ctrl-line-hover")))
        })
        .press_feedback()
}

fn settings_display_options() -> [SegmentedOption; 2] {
    [
        SegmentedOption::new("all", "显示全部"),
        SegmentedOption::new("connected", "显示已连接"),
    ]
}

const VXE_GITHUB_URL: &str = "https://github.com/xuexinxs/VXE";
const VXE_QQ_GROUP_URL: &str = "https://qm.qq.com/q/IizqHLKTuY";
const VXE_RELEASES_URL: &str = "https://github.com/xuexinxs/VXE/releases";
const ABOUT_DESCRIPTION: &str = "查看 Windows 无线外设电量的托盘工具，支持鼠标、键盘、耳机与手柄。";
const GITHUB_MARK_PATH: &str = "M165.9 397.4c0 2-2.3 3.6-5.2 3.6-3.3.3-5.6-1.3-5.6-3.6 0-2 2.3-3.6 5.2-3.6 3-.3 5.6 1.3 5.6 3.6zm-31.1-4.5c-.7 2 1.3 4.3 4.3 4.9 2.6 1 5.6 0 6.2-2s-1.3-4.3-4.3-5.2c-2.6-.7-5.5.3-6.2 2.3zm44.2-1.7c-2.9.7-4.9 2.6-4.6 4.9.3 2 2.9 3.3 5.9 2.6 2.9-.7 4.9-2.6 4.6-4.6-.3-1.9-3-3.2-5.9-2.9zM244.8 8C106.1 8 0 113.3 0 252c0 110.9 69.8 205.8 169.5 239.2 12.8 2.3 17.3-5.6 17.3-12.1 0-6.2-.3-40.4-.3-61.4 0 0-70 15-84.7-29.8 0 0-11.4-29.1-27.8-36.6 0 0-22.9-15.7 1.6-15.4 0 0 24.9 2 38.6 25.8 21.9 38.6 58.6 27.5 72.9 20.9 2.3-16 8.8-27.1 16-33.7-55.9-6.2-112.3-14.3-112.3-110.5 0-27.5 7.6-41.3 23.6-58.9-2.6-6.5-11.1-33.3 2.6-67.9 20.9-6.5 69 27 69 27 20-5.6 41.5-8.5 62.8-8.5s42.8 2.9 62.8 8.5c0 0 48.1-33.6 69-27 13.7 34.7 5.2 61.4 2.6 67.9 16 17.7 25.8 31.5 25.8 58.9 0 96.5-58.9 104.2-114.8 110.5 9.2 7.9 17 22.9 17 46.4 0 33.7-.3 75.4-.3 83.6 0 6.5 4.6 14.4 17.3 12.1C428.2 457.8 496 362.9 496 252 496 113.3 383.5 8 244.8 8zM97.2 352.9c-1.3 1-1 3.3.7 5.2 1.6 1.6 3.9 2.3 5.2 1 1.3-1 1-3.3-.7-5.2-1.6-1.6-3.9-2.3-5.2-1zm-10.8-8.1c-.7 1.3.3 2.9 2.3 3.9 1.6 1 3.6.7 4.3-.7.7-1.3-.3-2.9-2.3-3.9-2-.6-3.6-.3-4.3.7zm32.4 35.6c-1.6 1.3-1 4.3 1.3 6.2 2.3 2.3 5.2 2.6 6.5 1 1.3-1.3.7-4.3-1.3-6.2-2.2-2.3-5.2-2.6-6.5-1zm-11.4-14.7c-1.6 1-1.6 3.6 0 5.9 1.6 2.3 4.3 3.3 5.6 2.3 1.6-1.3 1.6-3.9 0-6.2-1.4-2.3-4-3.3-5.6-2z";

const QQ_LOGO_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-8.14 0 1024 1024">
<path d="M511.09761 957.257c-80.159 0-153.737-25.019-201.11-62.386-24.057 6.702-54.831 17.489-74.252 30.864-16.617 11.439-14.546 23.106-11.55 27.816 13.15 20.689 225.583 13.211 286.912 6.767v-3.061z" fill="#FAAD08"/>
<path d="M496.65061 957.257c80.157 0 153.737-25.019 201.11-62.386 24.057 6.702 54.83 17.489 74.253 30.864 16.616 11.439 14.543 23.106 11.55 27.816-13.15 20.689-225.584 13.211-286.914 6.767v-3.061z" fill="#FAAD08"/>
<path d="M497.12861 474.524c131.934-0.876 237.669-25.783 273.497-35.34 8.541-2.28 13.11-6.364 13.11-6.364 0.03-1.172 0.542-20.952 0.542-31.155C784.27761 229.833 701.12561 57.173 496.64061 57.162 292.15661 57.173 209.00061 229.832 209.00061 401.665c0 10.203 0.516 29.983 0.547 31.155 0 0 3.717 3.821 10.529 5.67 33.078 8.98 140.803 35.139 276.08 36.034h0.972z" fill="#000000"/>
<path d="M860.28261 619.782c-8.12-26.086-19.204-56.506-30.427-85.72 0 0-6.456-0.795-9.718 0.148-100.71 29.205-222.773 47.818-315.792 46.695h-0.962C410.88561 582.017 289.65061 563.617 189.27961 534.698 185.44461 533.595 177.87261 534.063 177.87261 534.063 166.64961 563.276 155.56661 593.696 147.44761 619.782 108.72961 744.168 121.27261 795.644 130.82461 796.798c20.496 2.474 79.78-93.637 79.78-93.637 0 97.66 88.324 247.617 290.576 248.996a718.01 718.01 0 0 1 5.367 0C708.80161 950.778 797.12261 800.822 797.12261 703.162c0 0 59.284 96.111 79.783 93.637 9.55-1.154 22.093-52.63-16.623-177.017" fill="#000000"/>
<path d="M434.38261 316.917c-27.9 1.24-51.745-30.106-53.24-69.956-1.518-39.877 19.858-73.207 47.764-74.454 27.875-1.224 51.703 30.109 53.218 69.974 1.527 39.877-19.853 73.2-47.742 74.436m206.67-69.956c-1.494 39.85-25.34 71.194-53.24 69.956-27.888-1.238-49.269-34.559-47.742-74.435 1.513-39.868 25.341-71.201 53.216-69.974 27.909 1.247 49.285 34.576 47.767 74.453" fill="#FFFFFF"/>
<path d="M683.94261 368.627c-7.323-17.609-81.062-37.227-172.353-37.227h-0.98c-91.29 0-165.031 19.618-172.352 37.227a6.244 6.244 0 0 0-0.535 2.505c0 1.269 0.393 2.414 1.006 3.386 6.168 9.765 88.054 58.018 171.882 58.018h0.98c83.827 0 165.71-48.25 171.881-58.016a6.352 6.352 0 0 0 1.002-3.395c0-0.897-0.2-1.736-0.531-2.498" fill="#FAAD08"/>
<path d="M467.63161 256.377c1.26 15.886-7.377 30-19.266 31.542-11.907 1.544-22.569-10.083-23.836-25.978-1.243-15.895 7.381-30.008 19.25-31.538 11.927-1.549 22.607 10.088 23.852 25.974m73.097 7.935c2.533-4.118 19.827-25.77 55.62-17.886 9.401 2.07 13.75 5.116 14.668 6.316 1.355 1.77 1.726 4.29 0.352 7.684-2.722 6.725-8.338 6.542-11.454 5.226-2.01-0.85-26.94-15.889-49.905 6.553-1.579 1.545-4.405 2.074-7.085 0.242-2.678-1.834-3.786-5.553-2.196-8.135" fill="#000000"/>
<path d="M504.33261 584.495h-0.967c-63.568 0.752-140.646-7.504-215.286-21.92-6.391 36.262-10.25 81.838-6.936 136.196 8.37 137.384 91.62 223.736 220.118 224.996H506.48461c128.498-1.26 211.748-87.612 220.12-224.996 3.314-54.362-0.547-99.938-6.94-136.203-74.654 14.423-151.745 22.684-215.332 21.927" fill="#FFFFFF"/>
<path d="M323.27461 577.016v137.468s64.957 12.705 130.031 3.91V591.59c-41.225-2.262-85.688-7.304-130.031-14.574" fill="#EB1C26"/>
<path d="M788.09761 432.536s-121.98 40.387-283.743 41.539h-0.962c-161.497-1.147-283.328-41.401-283.744-41.539l-40.854 106.952c102.186 32.31 228.837 53.135 324.598 51.926l0.96-0.002c95.768 1.216 222.4-19.61 324.6-51.924l-40.855-106.952z" fill="#EB1C26"/>
</svg>"##;

fn about_version_pill(metrics: Metrics, accent: Hsla, light: bool) -> impl IntoElement {
    let ink: Hsla = if light {
        gpui::rgb(0x1f62c4).into()
    } else {
        gpui::rgb(0x9cc4fb).into()
    };
    let accent_rgba: Rgba = accent.into();
    let bg_rest = accent_rgba.opacity(if light { 0.12 } else { 0.16 });
    let bg_hover = accent_rgba.opacity(if light { 0.20 } else { 0.26 });
    let line_rest = accent_rgba.opacity(if light { 0.30 } else { 0.34 });
    let line_hover = accent_rgba.opacity(if light { 0.52 } else { 0.58 });
    let ring_rest = accent_rgba.opacity(0.0);
    let ring_hover = accent_rgba.opacity(if light { 0.10 } else { 0.12 });
    let version = env!("VXE_VERSION");
    hover_fade("settings-about-version", 180.0, move |progress| {
        let bg: Hsla = lerp_color(bg_rest, bg_hover, progress).into();
        let line: Hsla = lerp_color(line_rest, line_hover, progress).into();
        let ring: Hsla = lerp_color(ring_rest, ring_hover, progress).into();
        div()
            .id("settings-about-version")
            .flex_none()
            .h(px(metrics.s(24.0)))
            .px(px(metrics.s(10.0)))
            .rounded_full()
            .border_1()
            .border_color(line)
            .bg(solid_background(bg))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .shadow(vec![
                BoxShadow::new(px(0.0), px(0.0), ring)
                    .spread_radius(px(metrics.s(3.0))),
            ])
            .on_click(|_, _, _| {
                let _ = vxe_win::winutil::open_url(VXE_RELEASES_URL);
            })
            .child(tracked_text(
                version,
                TextSpec::new(FONT_NUM, 12.5, FontWeight::BOLD).scaled(metrics),
                0.02,
                ink,
            ))
    })
    .with_press()
}

fn about_github_button(metrics: Metrics) -> impl IntoElement {
    let side = metrics.s(45.0);
    let icon_svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 496 512"><path fill="currentColor" d="{GITHUB_MARK_PATH}"/></svg>"#
    );
    hover_fade("settings-about-github", 300.0, move |progress| {
        let angle = 35.0 * progress;
        // 画布向四周放开，容纳绕底边旋转 35° 后向右/上/下伸出的底色块。
        let bg_svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2 -8 72 70"><rect width="45" height="45" rx="10" fill="currentColor" transform="rotate({angle:.2} 22.5 45)"/></svg>"##
        );
        let overlay = Hsla::from(Rgba {
            r: 156.0 / 255.0,
            g: 156.0 / 255.0,
            b: 156.0 / 255.0,
            a: 0.466 * progress,
        });
        let border = Hsla::from(Rgba {
            r: 156.0 / 255.0,
            g: 156.0 / 255.0,
            b: 156.0 / 255.0,
            a: 0.466,
        });
        div()
            .id("settings-about-github")
            .relative()
            .flex_none()
            .size(px(side))
            .cursor_pointer()
            .on_click(|_, _, _| {
                let _ = vxe_win::winutil::open_url(VXE_GITHUB_URL);
            })
            .child(
                div()
                    .absolute()
                    .left(px(metrics.s(-2.0)))
                    .top(px(metrics.s(-8.0)))
                    .child(
                        svg()
                            .data(bg_svg.as_bytes())
                            .w(px(metrics.s(72.0)))
                            .h(px(metrics.s(70.0)))
                            .text_color(gpui::rgb(0x181818)),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(side))
                    .rounded(px(metrics.s(10.0)))
                    .border_1()
                    .border_color(border)
                    .bg(solid_background(overlay))
                    .child(
                        svg()
                            .data(icon_svg.as_bytes())
                            .size(px(metrics.s(24.0)))
                            .text_color(gpui::rgb(0xffffff)),
                    ),
            )
    })
}

fn about_qq_button(metrics: Metrics) -> impl IntoElement {
    let side = metrics.s(45.0);
    hover_fade("settings-about-qq", 300.0, move |progress| {
        let angle = 35.0 * progress;
        let bg_svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2 -8 72 70"><rect width="45" height="45" rx="10" fill="currentColor" transform="rotate({angle:.2} 22.5 45)"/></svg>"##
        );
        let overlay = Hsla::from(Rgba {
            r: 156.0 / 255.0,
            g: 156.0 / 255.0,
            b: 156.0 / 255.0,
            a: 0.466 * progress,
        });
        let border = Hsla::from(Rgba {
            r: 156.0 / 255.0,
            g: 156.0 / 255.0,
            b: 156.0 / 255.0,
            a: 0.466,
        });
        div()
            .id("settings-about-qq")
            .relative()
            .flex_none()
            .size(px(side))
            .cursor_pointer()
            .on_click(|_, _, _| {
                let _ = vxe_win::winutil::open_url(VXE_QQ_GROUP_URL);
            })
            .child(
                div()
                    .absolute()
                    .left(px(metrics.s(-2.0)))
                    .top(px(metrics.s(-8.0)))
                    .child(
                        svg()
                            .data(bg_svg.as_bytes())
                            .w(px(metrics.s(72.0)))
                            .h(px(metrics.s(70.0)))
                            .text_color(gpui::rgb(0x181818)),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(side))
                    .rounded(px(metrics.s(10.0)))
                    .border_1()
                    .border_color(border)
                    .bg(solid_background(overlay))
                    .child(
                        svg()
                            .data(QQ_LOGO_SVG.as_bytes())
                            .size(px(metrics.s(28.0)))
                            .text_color(gpui::rgb(0xffffff)),
                    ),
            )
    })
}

fn about_action_buttons(metrics: Metrics) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(metrics.s(32.0)))
        .child(about_qq_button(metrics))
        .child(about_github_button(metrics))
}

fn settings_about_card(
    theme: &'static Theme,
    metrics: Metrics,
    tokens: &'static Tokens,
    textures: &GlassTextures,
    window_size: (f32, f32),
) -> impl IntoElement {
    let ink: Hsla = tokens.ink().into();
    let ink3: Hsla = tokens.ink3().into();
    let accent: Hsla = tokens.accent().into();
    let light = tokens.theme().is_light();
    glass_card(
        theme,
        metrics,
        textures,
        window_size,
        16.0,
        div()
            .w_full()
            .min_h(px(metrics.s(96.0)))
            .px(px(metrics.s(24.0)))
            .py(px(metrics.s(18.0)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(metrics.s(16.0)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(metrics.s(8.0)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(metrics.s(10.0)))
                            .child(tracked_text(
                                "VXE",
                                TextSpec::new(FONT_BODY, 20.0, FontWeight::BOLD).scaled(metrics),
                                0.02,
                                ink,
                            ))
                            .child(about_version_pill(metrics, accent, light)),
                    )
                    .child(
                        div()
                            .font_family(FONT_BODY)
                            .text_size(px(metrics.font(14.0)))
                            .line_height(px(metrics.s(21.0)))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(ink3)
                            .child(ABOUT_DESCRIPTION),
                    ),
            )
            .child(about_action_buttons(metrics)),
    )
}

/// Drag payload for settings taskbar device pills.
#[derive(Clone)]
struct TaskbarPillDrag {
    id: String,
    label: String,
}

fn online_device_options(statuses: &[BatteryStatus]) -> Vec<(String, String)> {
    statuses
        .iter()
        .filter(|status| matches!(status.state, BatteryState::Ok | BatteryState::Sleep))
        .map(|status| {
            let label = if status.label.is_empty() {
                status.id.clone()
            } else {
                logic::display_label(&status.label)
            };
            (status.id.clone(), label)
        })
        .collect()
}

/// All configured devices with an online flag; runtime labels win when present.
fn device_options_with_online(
    devices: &[(String, String)],
    statuses: &[BatteryStatus],
) -> Vec<(String, String, bool)> {
    devices
        .iter()
        .map(|(id, configured_label)| {
            let live = statuses.iter().find(|status| status.id == *id);
            let online = live.is_some_and(|status| {
                matches!(status.state, BatteryState::Ok | BatteryState::Sleep)
            });
            let raw = live
                .map(|status| status.label.as_str())
                .filter(|label| !label.is_empty())
                .unwrap_or(configured_label);
            let label = if raw.is_empty() {
                id.clone()
            } else {
                logic::display_label(raw)
            };
            (id.clone(), label, online)
        })
        .collect()
}

fn taskbar_empty_text(statuses: &[BatteryStatus]) -> &'static str {
    if statuses.is_empty() {
        "还没有添加设备"
    } else {
        "暂无在线设备"
    }
}

fn taskbar_selected_entries(
    selected: &[String],
    devices: &[(String, String, bool)],
) -> Vec<(String, String, bool)> {
    selected
        .iter()
        .map(|id| {
            devices
                .iter()
                .find(|(device_id, _, _)| device_id == id)
                .map(|(device_id, label, online)| (device_id.clone(), label.clone(), *online))
                .unwrap_or_else(|| (id.clone(), logic::display_label(id), false))
        })
        .collect()
}

fn taskbar_unselected_entries(
    selected: &[String],
    devices: &[(String, String, bool)],
) -> Vec<(String, String)> {
    devices
        .iter()
        .filter(|(id, _, online)| *online && !selected.iter().any(|chosen| chosen == id))
        .map(|(id, label, _)| (id.clone(), label.clone()))
        .collect()
}

fn taskbar_selected_toggle(selected: &[String], id: &str) -> Vec<String> {
    if let Some(position) = selected.iter().position(|chosen| chosen == id) {
        let mut next = selected.to_vec();
        next.remove(position);
        next
    } else {
        let mut next = selected.to_vec();
        next.push(id.to_owned());
        next
    }
}

fn taskbar_selected_move(selected: &[String], id: &str, direction: i32) -> Option<Vec<String>> {
    let from = selected.iter().position(|chosen| chosen == id)?;
    let to = from as i32 + direction;
    if to < 0 || to as usize >= selected.len() {
        return None;
    }
    let mut next = selected.to_vec();
    next.swap(from, to as usize);
    Some(next)
}

fn taskbar_selected_reorder(
    selected: &[String],
    from: &str,
    to: &str,
    after: bool,
) -> Option<Vec<String>> {
    if from == to {
        return None;
    }
    let from_pos = selected.iter().position(|chosen| chosen == from)?;
    if !selected.iter().any(|chosen| chosen == to) {
        return None;
    }
    let mut next = selected.to_vec();
    next.remove(from_pos);
    let to_pos = next.iter().position(|chosen| chosen == to)?;
    next.insert(if after { to_pos + 1 } else { to_pos }, from.to_owned());
    (next != selected).then_some(next)
}

/// 调整自选设备后切到「自选设备」：默认保持「全部设备」，只有调整过才变自选。
fn ensure_taskbar_selected_mode(store: &mut vxe_core::config::Store) {
    if store.taskbar_device_mode() == "selected" {
        return;
    }
    if let Err(error) = store.set("taskbar_device_mode", serde_json::json!("selected")) {
        eprintln!("[settings] taskbar_device_mode: {error}");
    }
}

fn taskbar_arrow_svg(direction: i32) -> String {
    let path = if direction < 0 {
        r#"<path d="M10 3.5L5.5 8 10 12.5"/>"#
    } else {
        r#"<path d="M6 3.5L10.5 8 6 12.5"/>"#
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><g stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{path}</g></svg>"#
    )
}

#[allow(clippy::too_many_arguments)]
fn taskbar_device_pills(
    snap: &Snapshot,
    state: &Entity<AppState>,
    view: &Entity<MainView>,
    metrics: Metrics,
    tokens: &'static Tokens,
    style: ControlStyle,
    drag_source: Option<&str>,
    drag_target: Option<(&str, bool)>,
) -> AnyElement {
    let ink3: Hsla = tokens.ink3().into();
    let devices = device_options_with_online(&snap.device_options, &snap.statuses);
    let selected = taskbar_selected_entries(&snap.taskbar_selected, &devices);
    let unselected = taskbar_unselected_entries(&snap.taskbar_selected, &devices);
    let any_online = devices.iter().any(|(_, _, online)| *online);
    let mut col = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(metrics.s(8.0)))
        .pt(px(metrics.s(2.0)))
        .pb(px(metrics.s(14.0)))
        .pl(px(metrics.s(4.0)))
        .pr(px(metrics.s(4.0)));
    if snap.statuses.is_empty() {
        return col
            .child(settings_text(
                taskbar_empty_text(&snap.statuses),
                13.0,
                FontWeight::NORMAL,
                ink3,
                metrics,
            ))
            .into_any_element();
    }

    // 全部设备模式下还没选过设备时不显示「已选」空态（任务栏仍在显示全部设备）。
    if snap.taskbar_device_mode == "selected" || !selected.is_empty() {
        let mut selected_block = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(metrics.s(8.0)))
            .child(settings_text(
                "已选 · 按显示顺序（拖拽或 ‹ › 调顺序，点设备名移除）",
                11.5,
                FontWeight::NORMAL,
                ink3,
                metrics,
            ));
        if selected.is_empty() {
            selected_block = selected_block.child(settings_text(
                "还未选择设备（任务栏不显示）",
                13.0,
                FontWeight::NORMAL,
                ink3,
                metrics,
            ));
        } else {
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(metrics.s(8.0)));
            for (index, (id, label, online)) in selected.iter().enumerate() {
                row = row.child(taskbar_selected_pill(
                    index,
                    selected.len(),
                    id,
                    label,
                    *online,
                    state,
                    view,
                    metrics,
                    tokens,
                    style,
                    drag_source,
                    drag_target,
                ));
            }
            selected_block = selected_block.child(row);
        }
        col = col.child(selected_block);
    }

    if !any_online {
        col = col.child(settings_text(
            taskbar_empty_text(&snap.statuses),
            13.0,
            FontWeight::NORMAL,
            ink3,
            metrics,
        ));
    } else if !unselected.is_empty() {
        let ink: Hsla = tokens.ink().into();
        let mut add_block = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(metrics.s(8.0)))
            .child(settings_text(
                "添加设备（点击加入末尾）",
                11.5,
                FontWeight::NORMAL,
                ink3,
                metrics,
            ));
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(metrics.s(8.0)));
        for (id, label) in &unselected {
            let add_state = state.clone();
            let add_id = id.clone();
            row = row.child(
                div()
                    .id(format!("settings-taskbar-add-{id}"))
                    .flex_none()
                    .h(px(metrics.s(30.0)))
                    .px(px(metrics.s(14.0)))
                    .rounded_full()
                    .border_1()
                    .border_color(tokens.color("ctrl-line"))
                    .bg(gradient_bg(tokens, "ctrl-bg", tokens.color("card")))
                    .shadow(style.shadows("ctrl-shadow"))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(move |el| el.border_color(tokens.color("ctrl-line-hover")))
                    .on_click(move |_, _, cx| {
                        let add_state = add_state.clone();
                        let add_id = add_id.clone();
                        add_state.update(cx, |app, cx| {
                            let next =
                                taskbar_selected_toggle(&app.store.taskbar_selected(), &add_id);
                            if let Err(error) =
                                app.store.set("taskbar_selected", serde_json::json!(next))
                            {
                                eprintln!("[settings] taskbar_selected: {error}");
                            }
                            ensure_taskbar_selected_mode(&mut app.store);
                            cx.notify();
                        });
                    })
                    .child(settings_text(
                        label.clone(),
                        13.0,
                        FontWeight::BOLD,
                        ink,
                        metrics,
                    ))
                    .press_feedback(),
            );
        }
        add_block = add_block.child(row);
        col = col.child(add_block);
    }
    col.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn taskbar_selected_pill(
    index: usize,
    count: usize,
    id: &str,
    label: &str,
    online: bool,
    state: &Entity<AppState>,
    view: &Entity<MainView>,
    metrics: Metrics,
    tokens: &'static Tokens,
    style: ControlStyle,
    drag_source: Option<&str>,
    drag_target: Option<(&str, bool)>,
) -> AnyElement {
    let ink: Hsla = tokens.ink().into();
    let ink3: Hsla = tokens.ink3().into();
    let accent: Hsla = tokens.accent().into();
    let dragged = drag_source == Some(id);
    let before = !dragged && matches!(drag_target, Some((target, false)) if target == id);
    let after = !dragged && matches!(drag_target, Some((target, true)) if target == id);

    let remove_state = state.clone();
    let remove_id = id.to_owned();
    let name = div()
        .id(format!("settings-taskbar-name-{id}"))
        .flex_none()
        .flex()
        .items_center()
        .pr(px(metrics.s(3.0)))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            let remove_state = remove_state.clone();
            let remove_id = remove_id.clone();
            remove_state.update(cx, |app, cx| {
                let next = taskbar_selected_toggle(&app.store.taskbar_selected(), &remove_id);
                if let Err(error) = app.store.set("taskbar_selected", serde_json::json!(next)) {
                    eprintln!("[settings] taskbar_selected: {error}");
                }
                ensure_taskbar_selected_mode(&mut app.store);
                cx.notify();
            });
        })
        .child(settings_text(
            label.to_owned(),
            13.0,
            FontWeight::BOLD,
            if online { ink } else { ink3 },
            metrics,
        ));

    let arrow = |direction: i32, disabled: bool| -> AnyElement {
        let move_state = state.clone();
        let move_id = id.to_owned();
        let icon = taskbar_arrow_svg(direction);
        let mut button = div()
            .id(format!("settings-taskbar-move-{id}-{direction}"))
            .flex_none()
            .size(px(metrics.s(20.0)))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center();
        if disabled {
            button = button.opacity(0.3).cursor_default();
        } else {
            button = button
                .cursor_pointer()
                .hover(move |el| el.bg(tokens.color("stepper-hover")))
                .on_click(move |_, _, cx| {
                    let current = move_state.read(cx).store.taskbar_selected();
                    if let Some(next) = taskbar_selected_move(&current, &move_id, direction) {
                        move_state.update(cx, |app, cx| {
                            if let Err(error) =
                                app.store.set("taskbar_selected", serde_json::json!(next))
                            {
                                eprintln!("[settings] taskbar_selected: {error}");
                            }
                            ensure_taskbar_selected_mode(&mut app.store);
                            cx.notify();
                        });
                    }
                });
        }
        button
            .child(
                svg()
                    .data(icon.as_bytes())
                    .size(px(metrics.s(11.0)))
                    .text_color(ink),
            )
            .into_any_element()
    };

    let drag_start_view = view.clone();
    let move_view = view.clone();
    let move_target_id = id.to_owned();
    let drop_view = view.clone();
    let mut pill = div()
        .id(format!("settings-taskbar-pill-{id}"))
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(metrics.s(1.0)))
        .h(px(metrics.s(30.0)))
        .pl(px(metrics.s(12.0)))
        .pr(px(metrics.s(5.0)))
        .rounded_full()
        .border_1()
        .border_color(tokens.color("seg-on-line"))
        .bg(gradient_bg(tokens, "seg-on-bg", tokens.color("card-hi")))
        .shadow(style.shadows("seg-on-shadow"))
        .cursor_pointer()
        .when(dragged, |el| el.opacity(0.4))
        .when(!online, |el| el.opacity(0.6))
        .on_drag(
            TaskbarPillDrag {
                id: id.to_owned(),
                label: label.to_owned(),
            },
            move |payload, _, _, cx| {
                drag_start_view.update(cx, |view, cx| {
                    view.taskbar_drag_source = Some(payload.id.clone());
                    view.taskbar_drag_target = None;
                    cx.notify();
                });
                let label: SharedString = payload.label.clone().into();
                cx.new(move |_| DragGhost { label, photo: None })
            },
        )
        .on_drag_move::<TaskbarPillDrag>(move |event, _, cx| {
            let source = event.drag(cx).id.clone();
            if source == move_target_id {
                return;
            }
            let after = event.event.position.x > event.bounds.center().x;
            let next = (move_target_id.clone(), after);
            move_view.update(cx, |view, cx| {
                if view.taskbar_drag_target.as_ref() != Some(&next) {
                    view.taskbar_drag_target = Some(next);
                    cx.notify();
                }
            });
        })
        .on_drop(move |payload: &TaskbarPillDrag, _, cx| {
            let source = payload.id.clone();
            drop_view.update(cx, |view, cx| {
                let target = view.taskbar_drag_target.take();
                view.taskbar_drag_source = None;
                if let Some((to, after)) = target {
                    let current = view.state.read(cx).store.taskbar_selected();
                    if let Some(next) = taskbar_selected_reorder(&current, &source, &to, after) {
                        view.state.update(cx, |app, cx| {
                            if let Err(error) =
                                app.store.set("taskbar_selected", serde_json::json!(next))
                            {
                                eprintln!("[settings] taskbar_selected: {error}");
                            }
                            ensure_taskbar_selected_mode(&mut app.store);
                            cx.notify();
                        });
                    }
                }
                cx.notify();
            });
        })
        .child(name)
        .child(arrow(-1, index == 0))
        .child(arrow(1, index + 1 >= count));
    if before {
        pill = pill.child(
            div()
                .absolute()
                .top(px(metrics.s(4.0)))
                .bottom(px(metrics.s(4.0)))
                .left(px(metrics.s(-6.0)))
                .w(px(metrics.s(2.0)))
                .rounded(px(metrics.s(2.0)))
                .bg(accent),
        );
    }
    if after {
        pill = pill.child(
            div()
                .absolute()
                .top(px(metrics.s(4.0)))
                .bottom(px(metrics.s(4.0)))
                .right(px(metrics.s(-6.0)))
                .w(px(metrics.s(2.0)))
                .rounded(px(metrics.s(2.0)))
                .bg(accent),
        );
    }
    pill.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn settings_page(
    snap: &Snapshot,
    theme: &'static Theme,
    metrics: Metrics,
    dpi: f32,
    tokens: &'static Tokens,
    style: ControlStyle,
    state: &Entity<AppState>,
    view: &Entity<MainView>,
    textures: &GlassTextures,
    window_size: (f32, f32),
    scroll: &gpui::ScrollHandle,
    focus: &gpui::FocusHandle,
    fields: &SettingsFields,
    fold_display: bool,
    fold_scale: bool,
    fold_popup_alert: bool,
    fold_tray_alert: bool,
    fold_tray_style: bool,
    fold_taskbar_style: bool,
    tray_device_expand: bool,
    taskbar_pills_expand: bool,
    taskbar_drag_source: Option<String>,
    taskbar_drag_target: Option<(String, bool)>,
    pending_scale: Option<f32>,
    hotkey_error: Option<&str>,
    hotkey_recording: bool,
    fold_progress: [f32; 6],
    tray_expand_progress: f32,
    taskbar_expand_progress: f32,
    reset_confirm: Rc<Cell<bool>>,
    sound_names: &Rc<[String]>,
) -> Div {
    let ink: Hsla = tokens.ink().into();
    let ink3: Hsla = tokens.ink3().into();
    let accent: Hsla = tokens.accent().into();
    let accent_fg: Hsla = tokens.color("accent-fg").into();
    let content_w = (window_size.0 / metrics.zoom - snap.sidebar_w - 44.0).max(1.0);
    let field_w = 364.0f32.min((content_w - 190.0).max(150.0));

    // ---- 外观与尺寸 -------------------------------------------------------
    let ui_style_state = state.clone();
    let ui_style_options = [
        SegmentedOption::new("minimal", "极简"),
        SegmentedOption::new("photo", "实物卡片"),
        SegmentedOption::new("gallery", "焦点画廊"),
    ];
    let ui_style = segmented(
        "settings-ui-style",
        &ui_style_options,
        snap.ui_style.as_str(),
        None,
        move |id: &str, _, cx| {
            let id_owned = id.to_owned();
            let style_state = ui_style_state.clone();
            persist_store(&style_state, "ui_style", serde_json::json!(id_owned), cx);
            persist_store(
                &style_state,
                "summary_gallery",
                serde_json::json!(id == "gallery"),
                cx,
            );
            if id == "minimal" {
                style_state.update(cx, |app, cx| {
                    if app.page == MainPage::Devices {
                        app.page = MainPage::Summary;
                    }
                    cx.notify();
                });
            }
        },
        |_, _, _| {},
        style,
    );
    let theme_mode_state = state.clone();
    let theme_mode_options = [
        SegmentedOption::new("manual", "手动"),
        SegmentedOption::new("system", "跟随系统"),
        SegmentedOption::new("schedule", "定时"),
    ];
    let theme_mode = segmented(
        "settings-theme-mode",
        &theme_mode_options,
        snap.theme_mode.as_str(),
        None,
        move |id: &str, _, cx| {
            persist_store(&theme_mode_state, "theme_mode", serde_json::json!(id), cx)
        },
        |_, _, _| {},
        style,
    );

    let mut appearance_children: Vec<gpui::AnyElement> = Vec::new();
    appearance_children.push(
        settings_row(
            "settings-row-ui-style",
            "界面风格",
            Some("焦点画廊仅改变总览页，设备页保留原有风格"),
            HintTone::Muted,
            RowSize::Row,
            ui_style,
            metrics,
            style,
        )
        .into_any_element(),
    );
    appearance_children.push(
        settings_row(
            "settings-row-theme-mode",
            "颜色模式",
            Some("浅色 / 深色的切换方式：手动 / 跟随 Windows / 按时间"),
            HintTone::Muted,
            RowSize::Row,
            theme_mode,
            metrics,
            style,
        )
        .into_any_element(),
    );
    if snap.theme_mode == "schedule" {
        for (id, label, hint, field) in [
            (
                "settings-row-light-at",
                "浅色时段开始",
                "每天此时刻起切换到浅色",
                &fields.light_at,
            ),
            (
                "settings-row-dark-at",
                "深色时段开始",
                "每天此时刻起切换到深色",
                &fields.dark_at,
            ),
        ] {
            appearance_children.push(
                settings_row(
                    id,
                    label,
                    Some(hint),
                    HintTone::Muted,
                    RowSize::Row,
                    settings_field(field, metrics, field_w),
                    metrics,
                    style,
                )
                .into_any_element(),
            );
        }
    }

    let display_options = settings_display_options();
    let mut display_body = div().flex().flex_col();
    for (id, label, hint, key, value) in [
        (
            "settings-display-summary",
            "总览显示设备",
            "显示全部：含未连接设备；显示已连接：只列接在本机上的",
            "display_summary",
            snap.display_summary.as_str(),
        ),
        (
            "settings-display-devices",
            "设备页显示设备",
            "显示全部：含未连接设备；显示已连接：只列接在本机上的",
            "display_devices",
            snap.display_devices.as_str(),
        ),
    ] {
        let seg_state = state.clone();
        let control = segmented(
            id,
            &display_options,
            value,
            None,
            move |id: &str, _, cx| persist_store(&seg_state, key, serde_json::json!(id), cx),
            |_, _, _| {},
            style,
        );
        display_body = display_body.child(settings_row(
            id,
            label,
            Some(hint),
            HintTone::Muted,
            RowSize::Sub,
            control,
            metrics,
            style,
        ));
    }
    let display_fold_view = view.clone();
    let display_fold = fold_section_with_progress(
        "settings-fold-display",
        "显示设备",
        fold_display,
        false,
        RowSize::Row,
        fold_progress[0],
        move |_, _, cx| {
            display_fold_view.update(cx, |view, cx| {
                view.fold_display = !view.fold_display;
                let on = view.fold_display;
                view.set_icon_lottie("fold-display", on, MENU_LOTTIE_MS, cx);
            });
        },
        display_body,
        style,
    );

    // A user-dragged main window size replaces the scale-driven default size:
    // the stepper is disabled and the save slot shows a reset button instead.
    let custom_main = snap.custom_main_size;
    let pending_value = if custom_main {
        snap.ui_scale_saved
    } else {
        pending_scale.unwrap_or(snap.ui_scale_saved)
    };
    let scale_dirty = !custom_main
        && pending_scale.is_some_and(|value| (value - snap.ui_scale_saved).abs() > 0.0001);
    let scale_step = if custom_main {
        vxe_ui::primitives::stepper_disabled(
            "settings-ui-scale",
            pending_value,
            |value| format!("{value:.2}×"),
            style,
        )
        .into_any_element()
    } else {
        let scale_view = view.clone();
        stepper(
            "settings-ui-scale",
            pending_value,
            0.5,
            2.0,
            0.05,
            |value| format!("{value:.2}×"),
            move |value: f32, _, cx| {
                scale_view.update(cx, |view, cx| {
                    view.pending_ui_scale = Some((value * 100.0).round() / 100.0);
                    cx.notify();
                });
            },
            style,
        )
        .into_any_element()
    };
    let discard_scale = view.clone();
    let mut scale_controls = div()
        .flex()
        .items_center()
        .gap(px(metrics.s(10.0)))
        .on_mouse_down_out(move |_, _, cx| {
            discard_scale.update(cx, |view, cx| {
                if view.pending_ui_scale.take().is_some() {
                    cx.notify();
                }
            });
        });
    if custom_main {
        let ink2: Hsla = tokens.ink2().into();
        let reset_view = view.clone();
        scale_controls = scale_controls.child(
            div()
                .id("settings-scale-reset")
                .flex_none()
                .w(px(metrics.s(72.0)))
                .h(px(metrics.s(34.0)))
                .rounded_full()
                .border_1()
                .border_color(tokens.color("ctrl-line"))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(metrics.s(6.0)))
                .cursor_pointer()
                .hover(|s| s.bg(tokens.color("stepper-hover")))
                .on_click(move |_, _, cx| {
                    reset_view.update(cx, |view, cx| view.reset_main_window_size(cx));
                })
                .child(line_icon(LineIconName::Refresh, metrics.s(13.0), ink2))
                .child(settings_text(
                    "重置",
                    14.0,
                    FontWeight::BOLD,
                    ink2,
                    metrics,
                ))
                .press_feedback(),
        );
    } else if scale_dirty {
        let save_view = view.clone();
        scale_controls = scale_controls.child(
            div()
                .id("settings-scale-save")
                .flex_none()
                .w(px(metrics.s(64.0)))
                .h(px(metrics.s(34.0)))
                .rounded_full()
                .bg(tokens.accent())
                .flex()
                .items_center()
                .justify_center()
                .gap(px(metrics.s(6.0)))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    save_view.update(cx, |view, cx| view.save_pending_scale(cx));
                })
                .child(line_icon(LineIconName::Check, metrics.s(13.0), accent_fg))
                .child(settings_text(
                    "保存",
                    14.0,
                    FontWeight::BOLD,
                    accent_fg,
                    metrics,
                ))
                .press_feedback(),
        );
    }
    scale_controls = scale_controls.child(scale_step);

    let popup_scale_state = state.clone();
    let popup_scale_step = stepper(
        "settings-popup-scale",
        snap.popup_scale,
        0.5,
        2.0,
        0.05,
        |value| format!("{value:.2}×"),
        move |value: f32, _, cx| {
            persist_store(
                &popup_scale_state,
                "popup_scale",
                serde_json::json!((value * 100.0).round() / 100.0),
                cx,
            );
        },
        style,
    );
    let tip_scale_state = state.clone();
    let tip_scale_step = stepper(
        "settings-tip-scale",
        snap.tip_scale,
        0.5,
        2.0,
        0.05,
        |value| format!("{value:.2}×"),
        move |value: f32, _, cx| {
            persist_store(
                &tip_scale_state,
                "tip_scale",
                serde_json::json!((value * 100.0).round() / 100.0),
                cx,
            );
        },
        style,
    );
    let (actual_scale, actual_width, actual_height) =
        crate::state::effective_main_ui_size(pending_value);
    let scale_hint = if custom_main {
        "已按拖动后的窗口尺寸显示；重置后回到此处倍率对应的大小"
    } else {
        "1× 为 832×576；总览 / 设备 / 设置共用，点「保存」生效"
    };
    let mut scale_body = div().flex().flex_col().child(settings_row(
        "settings-row-ui-scale",
        "主面板缩放",
        Some(scale_hint),
        HintTone::Muted,
        RowSize::Sub,
        scale_controls,
        metrics,
        style,
    ));
    if !custom_main && pending_value > actual_scale + 0.0001 {
        let warning: Hsla = tokens.low().into();
        scale_body = scale_body.child(
            div()
                .id("settings-scale-limit-hint")
                .flex()
                .items_center()
                .justify_center()
                .w_full()
                .mt(px(metrics.s(2.0)))
                .mb(px(metrics.s(6.0)))
                .px(px(metrics.s(12.0)))
                .py(px(metrics.s(7.0)))
                .rounded(px(metrics.s(10.0)))
                .border_1()
                .border_color(warning.opacity(0.35))
                .bg(warning.opacity(0.08))
                .child(
                    settings_text(
                        format!(
                            "当前屏幕放不下该倍率，主面板实际按 {:.2}× 显示（{}×{} 像素）",
                            actual_scale, actual_width, actual_height
                        ),
                        13.0,
                        FontWeight::NORMAL,
                        warning,
                        metrics,
                    )
                    .text_center(),
                ),
        );
    }
    let popup_preview_active = snap.scale_preview == Some(SurfaceId::Popup);
    let popup_preview_button = settings_preview_button(
        "settings-preview-popup",
        popup_preview_active,
        move |_, _, _| {
            crate::state::send_global_action(if popup_preview_active {
                AppAction::ScalePreviewHide(SurfaceId::Popup)
            } else {
                AppAction::ScalePreviewShow(SurfaceId::Popup)
            });
        },
        metrics,
        style,
    );
    let popup_controls = div()
        .flex()
        .items_center()
        .gap(px(metrics.s(10.0)))
        .child(popup_preview_button)
        .child(popup_scale_step);
    let tip_preview_active = snap.scale_preview == Some(SurfaceId::Tooltip);
    let tip_preview_button = settings_preview_button(
        "settings-preview-tip",
        tip_preview_active,
        move |_, _, _| {
            crate::state::send_global_action(if tip_preview_active {
                AppAction::ScalePreviewHide(SurfaceId::Tooltip)
            } else {
                AppAction::ScalePreviewShow(SurfaceId::Tooltip)
            });
        },
        metrics,
        style,
    );
    let tip_controls = div()
        .flex()
        .items_center()
        .gap(px(metrics.s(10.0)))
        .child(tip_preview_button)
        .child(tip_scale_step);
    let scale_body = scale_body
        .child(settings_row(
            "settings-row-popup-scale",
            "预览卡片缩放",
            Some("托盘左键弹出的电量卡片大小，点「预览」查看"),
            HintTone::Muted,
            RowSize::Sub,
            popup_controls,
            metrics,
            style,
        ))
        .child(settings_row(
            "settings-row-tip-scale",
            "悬停卡片缩放",
            Some("托盘图标悬停显示的卡片大小，点「预览」查看"),
            HintTone::Muted,
            RowSize::Sub,
            tip_controls,
            metrics,
            style,
        ));
    let scale_fold_view = view.clone();
    let scale_fold = fold_section_with_progress(
        "settings-fold-scale",
        "页面缩放",
        fold_scale,
        false,
        RowSize::Row,
        fold_progress[1],
        move |_, _, cx| {
            scale_fold_view.update(cx, |view, cx| {
                view.fold_scale = !view.fold_scale;
                let on = view.fold_scale;
                let preview = (!on)
                    .then(|| view.state.read(cx).scale_preview)
                    .flatten()
                    .filter(|id| matches!(id, SurfaceId::Popup | SurfaceId::Tooltip));
                if let Some(id) = preview {
                    crate::state::send_global_action(AppAction::ScalePreviewHide(id));
                }
                view.set_icon_lottie("fold-scale", on, MENU_LOTTIE_MS, cx);
            });
        },
        scale_body,
        style,
    );

    let background_row = settings_row(
        "settings-row-background",
        "界面背景",
        Some("各窗口共用；缩放、偏移、磨砂、暗化与旋转在弹窗里调整"),
        HintTone::Muted,
        RowSize::Row,
        Triggers::wrap(
            "settings-open-bg",
            settings_pill(
                "settings-open-bg",
                "自定义背景",
                false,
                |_, _, cx| {
                    Triggers::open(cx, "settings-open-bg");
                },
                style,
            ),
        ),
        metrics,
        style,
    );

    let card_appearance = settings_card(
        theme,
        metrics,
        textures,
        window_size,
        div()
            .flex()
            .flex_col()
            .children(appearance_children)
            .child(display_fold)
            .child(scale_fold)
            .child(background_row),
    );

    // ---- 刷新 -------------------------------------------------------------
    let refresh_state = state.clone();
    let refresh_step = stepper(
        "settings-refresh-seconds",
        snap.refresh_seconds as f32,
        15.0,
        600.0,
        15.0,
        |value| format!("{} 秒", value.round() as i64),
        move |value: f32, _, cx| {
            persist_store(
                &refresh_state,
                "refresh_seconds",
                serde_json::json!(value.round() as i64),
                cx,
            )
        },
        style,
    );
    let hover_state = state.clone();
    let hover_step = stepper(
        "settings-hover-delay",
        snap.hover_delay as f32,
        0.0,
        2.0,
        0.1,
        |value| format!("{value:.1} 秒"),
        move |value: f32, _, cx| {
            persist_store(
                &hover_state,
                "hover_delay",
                serde_json::json!((value * 10.0).round() / 10.0),
                cx,
            )
        },
        style,
    );
    let card_refresh = settings_card(
        theme,
        metrics,
        textures,
        window_size,
        div()
            .flex()
            .flex_col()
            .child(settings_row(
                "settings-row-refresh",
                "电量刷新间隔",
                Some("越短越及时，也更费电"),
                HintTone::Muted,
                RowSize::Row,
                refresh_step,
                metrics,
                style,
            ))
            .child(settings_row(
                "settings-row-hover-delay",
                "悬停提示延迟",
                Some("鼠标停在托盘图标上多久弹出"),
                HintTone::Muted,
                RowSize::Row,
                hover_step,
                metrics,
                style,
            )),
    );

    // ---- 电量区间 ---------------------------------------------------------
    let good_state = state.clone();
    let good_step = stepper(
        "settings-good-level",
        snap.good as f32,
        (snap.warn + 5) as f32,
        100.0,
        5.0,
        |value| format!("{}%", value.round() as i64),
        move |value: f32, _, cx| {
            persist_store(
                &good_state,
                "good_level",
                serde_json::json!(value.round() as i64),
                cx,
            )
        },
        style,
    );
    let warn_state = state.clone();
    let warn_step = stepper(
        "settings-warn-level",
        snap.warn as f32,
        0.0,
        (snap.good - 5).max(0) as f32,
        5.0,
        |value| format!("{}%", value.round() as i64),
        move |value: f32, _, cx| {
            persist_store(
                &warn_state,
                "warn_level",
                serde_json::json!(value.round() as i64),
                cx,
            )
        },
        style,
    );
    let card_bands = settings_card(
        theme,
        metrics,
        textures,
        window_size,
        div()
            .flex()
            .flex_col()
            .child(settings_row(
                "settings-row-good",
                "电量充足",
                Some("高于此值算电量充足"),
                HintTone::Muted,
                RowSize::Row,
                good_step,
                metrics,
                style,
            ))
            .child(settings_row(
                "settings-row-mid",
                "正常使用",
                Some("介于两值之间算正常使用"),
                HintTone::Muted,
                RowSize::Row,
                div(),
                metrics,
                style,
            ))
            .child(settings_row(
                "settings-row-warn",
                "电量不足",
                Some("低于此值算电量不足"),
                HintTone::Muted,
                RowSize::Row,
                warn_step,
                metrics,
                style,
            )),
    );

    // ---- 低电量提醒 -------------------------------------------------------
    let notify_state = state.clone();
    let notify_switch = toggle_switch(
        "settings-notify-low",
        snap.notify_low,
        false,
        move |checked: bool, _, cx| {
            persist_store(&notify_state, "notify_low", serde_json::json!(checked), cx)
        },
        style,
    );
    let level_state = state.clone();
    let level_step = stepper(
        "settings-notify-level",
        snap.notify_level as f32,
        5.0,
        50.0,
        5.0,
        |value| format!("{}%", value.round() as i64),
        move |value: f32, _, cx| {
            persist_store(
                &level_state,
                "notify_level",
                serde_json::json!(value.round() as i64),
                cx,
            )
        },
        style,
    );
    let interval_state = state.clone();
    let interval_step = stepper(
        "settings-notify-interval",
        snap.notify_interval as f32,
        0.0,
        120.0,
        5.0,
        |value| {
            if value <= 0.0 {
                "仅一次".to_owned()
            } else {
                format!("{} 分钟", value.round() as i64)
            }
        },
        move |value: f32, _, cx| {
            persist_store(
                &interval_state,
                "notify_interval_minutes",
                serde_json::json!(value.round() as i64),
                cx,
            )
        },
        style,
    );
    let tray_hidden = snap.tray_taskbar_mode == "taskbar";
    let effective_alert =
        vxe_core::taskbar::effective_alert_mode(&snap.alert_mode, &snap.tray_taskbar_mode);
    let mode_state = state.clone();
    let mut alert_mode_options = [
        SegmentedOption::new("popup", "弹窗提醒"),
        SegmentedOption::new("tray", "托盘闪烁"),
        SegmentedOption::new("both", "两者同时"),
    ];
    if tray_hidden {
        for option in &mut alert_mode_options[1..] {
            option.disabled = true;
            option.disabled_hint = Some("托盘图标隐藏时不可用".into());
        }
    }
    let mode = segmented(
        "settings-alert-mode",
        &alert_mode_options,
        effective_alert,
        None,
        {
            let view = view.clone();
            move |id: &str, _, cx| {
                if tray_hidden {
                    if id == "popup" {
                        view.update(cx, |view, cx| {
                            view.fold_popup_alert = true;
                            view.set_icon_lottie("fold-popup-alert", true, MENU_LOTTIE_MS, cx);
                            view.fold_tray_alert = false;
                            view.set_icon_lottie("fold-tray-alert", false, MENU_LOTTIE_MS, cx);
                            cx.notify();
                        });
                    }
                    return;
                }
                let saved = mode_state.update(cx, |app, cx| {
                    if let Err(error) = app.store.set("alert_mode", Value::from(id)) {
                        eprintln!("[settings] alert_mode: {error}");
                        return false;
                    }
                    cx.notify();
                    true
                });
                if !saved {
                    return;
                }
                let popup_on = id != "tray";
                let tray_on = id != "popup";
                view.update(cx, |view, cx| {
                    view.fold_popup_alert = popup_on;
                    view.set_icon_lottie("fold-popup-alert", popup_on, MENU_LOTTIE_MS, cx);
                    view.fold_tray_alert = tray_on;
                    view.set_icon_lottie("fold-tray-alert", tray_on, MENU_LOTTIE_MS, cx);
                    cx.notify();
                });
                crate::state::send_global_action(AppAction::ScalePreviewHide(SurfaceId::Alert));
            }
        },
        |_, _, _| {},
        style,
    );

    let alert_scale_state = state.clone();
    let alert_scale_step = stepper(
        "settings-alert-scale",
        snap.alert_scale,
        0.5,
        2.0,
        0.05,
        |value| format!("{value:.2}×"),
        move |value: f32, _, cx| {
            persist_store(
                &alert_scale_state,
                "alert_scale",
                serde_json::json!((value * 100.0).round() / 100.0),
                cx,
            )
        },
        style,
    );
    let sound_state = state.clone();
    let sound_switch = toggle_switch(
        "settings-alert-sound",
        snap.alert_sound,
        false,
        move |checked: bool, _, cx| {
            persist_store(&sound_state, "alert_sound", serde_json::json!(checked), cx)
        },
        style,
    );
    let sound_names = Rc::clone(sound_names);
    let sound_names_format = Rc::clone(&sound_names);
    let sound_index = sound_names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(&snap.alert_sound_file))
        .unwrap_or(0) as f32;
    let sound_state = state.clone();
    let sound_name: SharedString = sound_at(&sound_names, sound_index)
        .unwrap_or("系统提示音")
        .to_owned()
        .into();
    let sound_step = stepper_with_width(
        "settings-alert-sound-file",
        sound_index,
        f32::NAN,
        f32::NAN,
        1.0,
        move |value| {
            sound_at(&sound_names_format, value)
                .unwrap_or("系统提示音")
                .to_owned()
        },
        move |value: f32, _, cx| {
            let Some(name) = sound_at(&sound_names, value) else {
                return;
            };
            persist_store(
                &sound_state,
                "alert_sound_file",
                serde_json::json!(name),
                cx,
            );
            crate::state::send_global_action(AppAction::PreviewSound(name.to_owned()));
        },
        264.0,
        style,
    );
    let sound_step = div()
        .id("sound-file-name")
        .child(sound_step)
        .tooltip(move |_, cx| {
            cx.new(|_| SoundNameTooltip(sound_name.clone(), style))
                .into()
        });

    let title_field = settings_field(&fields.alert_title, metrics, field_w);
    let subtitle_field = settings_field(&fields.alert_subtitle, metrics, field_w);
    let pos_label = if snap.alert_pos.is_some() {
        "已自定义"
    } else {
        "底部居中"
    };
    let pos_controls = div()
        .flex()
        .items_center()
        .gap(px(metrics.s(10.0)))
        .child(
            div()
                .flex_none()
                .h(px(metrics.s(34.0)))
                .px(px(metrics.s(18.0)))
                .rounded_full()
                .border_1()
                .border_color(tokens.color("ctrl-line"))
                .bg(gradient_bg(tokens, "ctrl-bg", tokens.color("card")))
                .flex()
                .items_center()
                .justify_center()
                .child(settings_text(
                    pos_label,
                    15.0,
                    FontWeight::BOLD,
                    ink,
                    metrics,
                )),
        )
        .child(settings_pill(
            "settings-alert-pos-locate",
            "定位",
            false,
            |_, _, _| crate::state::send_global_action(AppAction::AlertPositionStart),
            style,
        ))
        .child(
            settings_pill(
                "settings-alert-pos-reset",
                "居中",
                false,
                |_, _, _| crate::state::send_global_action(AppAction::ClearAlertPos),
                style,
            )
            .into_any_element(),
        );
    let popup_body = div()
        .flex()
        .flex_col()
        .child(settings_row_hover(
            "settings-row-alert-scale",
            "提醒弹窗缩放",
            Some("只影响低电量弹窗的大小，鼠标停在这行即时预览"),
            HintTone::Muted,
            RowSize::Sub,
            alert_scale_step,
            Some(HoverHooks::new(
                |_, _| {
                    crate::state::send_global_action(AppAction::ScalePreviewShow(SurfaceId::Alert))
                },
                |_, _| {
                    crate::state::send_global_action(AppAction::ScalePreviewHide(SurfaceId::Alert))
                },
            )),
            metrics,
            style,
        ))
        .child(settings_row(
            "settings-row-alert-sound",
            "启用提示音",
            Some("内置提示音随软件打包；sound 文件夹里的同名 wav 优先"),
            HintTone::Muted,
            RowSize::Sub,
            sound_switch,
            metrics,
            style,
        ))
        .child(settings_row(
            "settings-row-alert-sound-file",
            "提示音文件",
            Some("内置 3 个提示音；放同名 wav 到 sound 文件夹可自定义覆盖"),
            HintTone::Muted,
            RowSize::Sub,
            sound_step,
            metrics,
            style,
        ))
        .child(settings_row(
            "settings-row-alert-title",
            "弹窗标题",
            Some("留空用默认；支持 {device} / {battery}"),
            HintTone::Muted,
            RowSize::Sub,
            title_field,
            metrics,
            style,
        ))
        .child(settings_row(
            "settings-row-alert-subtitle",
            "弹窗副标题",
            Some("留空用默认模板"),
            HintTone::Muted,
            RowSize::Sub,
            subtitle_field,
            metrics,
            style,
        ))
        .child(settings_row(
            "settings-row-alert-test",
            "测试弹窗",
            Some("立即弹一次示例，不改变电量状态"),
            HintTone::Muted,
            RowSize::Sub,
            settings_pill(
                "settings-test-alert",
                "测试",
                false,
                |_, _, _| crate::state::send_global_action(AppAction::TestAlert),
                style,
            ),
            metrics,
            style,
        ))
        .child(settings_row(
            "settings-row-alert-pos",
            "弹窗位置",
            Some("定位：方向键调整 · Enter 保存 · Esc 取消；居中恢复默认"),
            HintTone::Muted,
            RowSize::Sub,
            pos_controls,
            metrics,
            style,
        ));
    let popup_fold_view = view.clone();
    let popup_fold = fold_section_with_progress(
        "settings-fold-popup-alert",
        "弹窗提醒",
        fold_popup_alert,
        effective_alert == "tray",
        RowSize::Sub,
        fold_progress[2],
        move |_, _, cx| {
            popup_fold_view.update(cx, |view, cx| {
                view.fold_popup_alert = !view.fold_popup_alert;
                let on = view.fold_popup_alert;
                view.set_icon_lottie("fold-popup-alert", on, MENU_LOTTIE_MS, cx);
            });
        },
        popup_body,
        style,
    );

    let blink_state = state.clone();
    let blink_step = stepper(
        "settings-tray-blink",
        snap.tray_blink_seconds as f32,
        5.0,
        120.0,
        5.0,
        |value| format!("{} 秒", value.round() as i64),
        move |value: f32, _, cx| {
            persist_store(
                &blink_state,
                "tray_blink_seconds",
                serde_json::json!(value.round() as i64),
                cx,
            )
        },
        style,
    );
    let tray_body = div()
        .flex()
        .flex_col()
        .child(settings_row(
            "settings-row-tray-blink",
            "闪烁时长",
            Some("低电量时托盘图标变红并闪烁的持续时间"),
            HintTone::Muted,
            RowSize::Sub,
            blink_step,
            metrics,
            style,
        ))
        .child(settings_row(
            "settings-row-tray-test",
            "测试",
            Some("立即试一次托盘图标闪烁"),
            HintTone::Muted,
            RowSize::Sub,
            settings_pill(
                "settings-test-blink",
                "测试",
                false,
                |_, _, _| crate::state::send_global_action(AppAction::TestTrayBlink),
                style,
            ),
            metrics,
            style,
        ));
    let tray_fold_view = view.clone();
    let tray_fold = fold_section_with_progress(
        "settings-fold-tray-alert",
        "托盘图标提醒",
        fold_tray_alert,
        effective_alert == "popup",
        RowSize::Sub,
        fold_progress[3],
        move |_, _, cx| {
            tray_fold_view.update(cx, |view, cx| {
                view.fold_tray_alert = !view.fold_tray_alert;
                let on = view.fold_tray_alert;
                view.set_icon_lottie("fold-tray-alert", on, MENU_LOTTIE_MS, cx);
            });
        },
        tray_body,
        style,
    );

    let tray_mode_state = state.clone();
    let tray_expand_view = view.clone();
    let tray_toggle_state = state.clone();
    let tray_toggle_view = view.clone();
    let tray_level_options = [
        SegmentedOption::new("average", "设备平均值"),
        {
            let mut option = SegmentedOption::new("device", "自选设备");
            option.expandable = true;
            option
        },
        SegmentedOption::new("min", "最低电量"),
    ];
    let tray_mode = segmented_with_progress(
        "settings-tray-level",
        &tray_level_options,
        snap.tray_level_mode.as_str(),
        move |option: &SegmentedOption| {
            if option.id.as_ref() == "device" {
                tray_expand_progress
            } else {
                0.0
            }
        },
        move |id: &str, _, cx| {
            let id = id.to_owned();
            tray_mode_state.update(cx, |app, cx| {
                let _ = app.store.set("tray_level_mode", serde_json::json!(id));
                if id == "device"
                    && app.store.tray_level_device().is_empty()
                    && let Some(first) = app
                        .devices
                        .first()
                        .and_then(|device| device.get("id"))
                        .and_then(|value| value.as_str())
                {
                    let _ = app.store.set("tray_level_device", serde_json::json!(first));
                }
                cx.notify();
            });
            tray_expand_view.update(cx, |view, cx| {
                view.tray_device_expand = id == "device";
                let on = view.tray_device_expand;
                view.set_icon_lottie("seg-tray-level", on, MENU_LOTTIE_MS, cx);
            });
        },
        move |_, _, cx| {
            let id = "device";
            tray_toggle_state.update(cx, |app, cx| {
                let _ = app.store.set("tray_level_mode", serde_json::json!(id));
                cx.notify();
            });
            tray_toggle_view.update(cx, |view, cx| {
                view.tray_device_expand = !view.tray_device_expand;
                let on = view.tray_device_expand;
                view.set_icon_lottie("seg-tray-level", on, MENU_LOTTIE_MS, cx);
            });
        },
        style,
    );

    let mut tray_children: Vec<gpui::AnyElement> = Vec::new();
    tray_children.push(
        settings_row(
            "settings-row-tray-level",
            "托盘图标取值方式",
            Some("托盘图标显示哪一路电量"),
            HintTone::Muted,
            RowSize::Sub,
            tray_mode,
            metrics,
            style,
        )
        .into_any_element(),
    );
    if snap.tray_level_mode == "device" && tray_device_expand {
        let mut pills = div()
            .w_full()
            .flex()
            .flex_wrap()
            .gap(px(metrics.s(8.0)))
            .pt(px(metrics.s(0.0)))
            .pb(px(metrics.s(14.0)))
            .pl(px(metrics.s(4.0)))
            .pr(px(metrics.s(4.0)));
        if snap.device_options.is_empty() {
            pills = pills.child(text_el(
                "还没有添加设备",
                TextSpec::new(FONT_BODY, 13.0, FontWeight::NORMAL).scaled(metrics),
                ink3,
            ));
        } else {
            for (id, label) in &snap.device_options {
                let active = *id == snap.tray_level_device;
                let pill_state = state.clone();
                let device_id = id.clone();
                let pill = div()
                    .id(format!("settings-tray-device-{device_id}"))
                    .flex_none()
                    .h(px(metrics.s(30.0)))
                    .px(px(metrics.s(14.0)))
                    .rounded_full()
                    .border_1()
                    .border_color(if active {
                        tokens.color("seg-on-line")
                    } else {
                        tokens.color("ctrl-line")
                    })
                    .bg(if active {
                        gradient_bg(tokens, "seg-on-bg", tokens.color("card-hi"))
                    } else {
                        gradient_bg(tokens, "ctrl-bg", tokens.color("card"))
                    })
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        persist_store(
                            &pill_state,
                            "tray_level_device",
                            serde_json::json!(device_id),
                            cx,
                        );
                    })
                    .child(text_el(
                        label.clone(),
                        TextSpec::new(FONT_BODY, 13.0, FontWeight::BOLD).scaled(metrics),
                        ink,
                    ))
                    .press_feedback();
                pills = pills.child(pill);
            }
        }
        tray_children.push(pills.into_any_element());
    }
    let mut style_options = [
        SegmentedOption::new("bolt", "闪电"),
        SegmentedOption::new("ring", "圆环"),
        SegmentedOption::new("battery", "电池"),
        SegmentedOption::new("device", "设备"),
    ];
    for (option, kind) in style_options.iter_mut().zip([
        vxe_ui::icons::TrayStyleIcon::Bolt,
        vxe_ui::icons::TrayStyleIcon::Ring,
        vxe_ui::icons::TrayStyleIcon::Battery,
    ]) {
        option.preview = Some(vxe_ui::primitives::SegmentedPreview::Tray { kind, level: 60.0 });
    }
    let tray_style_state = state.clone();
    let tray_style = segmented(
        "settings-tray-style",
        &style_options,
        snap.tray_icon_style.as_str(),
        None,
        move |id: &str, _, cx| {
            persist_store(
                &tray_style_state,
                "tray_icon_style",
                serde_json::json!(id),
                cx,
            )
        },
        |_, _, _| {},
        style,
    );
    tray_children.push(
        settings_row(
            "settings-row-tray-style",
            "托盘图标样式",
            Some("托盘图标外观：闪电 / 圆环 / 电池 / 设备（每台设备独立图标）"),
            HintTone::Muted,
            RowSize::Sub,
            tray_style,
            metrics,
            style,
        )
        .into_any_element(),
    );
    if snap.tray_icon_style == "device" {
        let count_state = state.clone();
        let count_step = stepper(
            "settings-tray-count",
            snap.tray_device_count as f32,
            1.0,
            5.0,
            1.0,
            |value| format!("{} 台", value.round() as i64),
            move |value: f32, _, cx| {
                persist_store(
                    &count_state,
                    "tray_device_count",
                    serde_json::json!(value.round() as i64),
                    cx,
                )
            },
            style,
        );
        tray_children.push(
            settings_row(
                "settings-row-tray-count",
                "显示数量",
                Some("分设备托盘模式下最多显示的设备数（1–5 台）"),
                HintTone::Muted,
                RowSize::Sub,
                count_step,
                metrics,
                style,
            )
            .into_any_element(),
        );
    }

    // ---- 托盘-任务栏 -------------------------------------------------------
    let tray_taskbar_state = state.clone();
    let tray_fold_reset_view = view.clone();
    let taskbar_fold_reset_view = view.clone();
    let tray_taskbar_options = [
        SegmentedOption::new("tray", "托盘"),
        SegmentedOption::new("taskbar", "任务栏"),
        SegmentedOption::new("both", "两者同时"),
    ];
    let tray_taskbar = segmented(
        "settings-tray-taskbar",
        &tray_taskbar_options,
        snap.tray_taskbar_mode.as_str(),
        None,
        move |id: &str, _, cx| {
            persist_store(
                &tray_taskbar_state,
                "tray_taskbar_mode",
                serde_json::json!(id),
                cx,
            );
            let tray_on = id != "taskbar";
            let taskbar_on = id != "tray";
            tray_fold_reset_view.update(cx, |view, cx| {
                view.fold_tray_style = tray_on;
                view.set_icon_lottie("fold-tray-style", tray_on, MENU_LOTTIE_MS, cx);
            });
            taskbar_fold_reset_view.update(cx, |view, cx| {
                view.fold_taskbar_style = taskbar_on;
                view.set_icon_lottie("fold-taskbar-style", taskbar_on, MENU_LOTTIE_MS, cx);
            });
        },
        |_, _, _| {},
        style,
    );

    let tray_style_fold = fold_section_with_progress(
        "settings-fold-tray-style",
        "托盘样式",
        fold_tray_style,
        snap.tray_taskbar_mode == "taskbar",
        RowSize::Sub,
        fold_progress[4],
        {
            let fold_view = view.clone();
            move |_, _, cx| {
                fold_view.update(cx, |view, cx| {
                    view.fold_tray_style = !view.fold_tray_style;
                    let on = view.fold_tray_style;
                    view.set_icon_lottie("fold-tray-style", on, MENU_LOTTIE_MS, cx);
                });
            }
        },
        div().flex().flex_col().children(tray_children),
        style,
    );

    let taskbar_style_state = state.clone();
    let preview_side = (metrics.s(24.0) * dpi).round().max(8.0) as u32;
    let taskbar_style_options = [
        SegmentedOption::new("value", "数值").with_preview(
            vxe_ui::primitives::SegmentedPreview::Taskbar {
                kind: TaskbarStylePreview::Value,
                side_px: preview_side,
            },
        ),
        SegmentedOption::new("fill", "填充").with_preview(
            vxe_ui::primitives::SegmentedPreview::Taskbar {
                kind: TaskbarStylePreview::Fill,
                side_px: preview_side,
            },
        ),
        SegmentedOption::new("ring", "环形").with_preview(
            vxe_ui::primitives::SegmentedPreview::Taskbar {
                kind: TaskbarStylePreview::Ring,
                side_px: preview_side,
            },
        ),
    ];
    let taskbar_style = segmented(
        "settings-taskbar-style",
        &taskbar_style_options,
        snap.taskbar_style.as_str(),
        None,
        move |id: &str, _, cx| {
            persist_store(
                &taskbar_style_state,
                "taskbar_style",
                serde_json::json!(id),
                cx,
            )
        },
        |_, _, _| {},
        style,
    );

    let taskbar_color_state = state.clone();
    let taskbar_color_options = [
        SegmentedOption::new("color", "彩色"),
        SegmentedOption::new("white", "纯白"),
        SegmentedOption::new("black", "纯黑"),
    ];
    let taskbar_color = segmented(
        "settings-taskbar-color",
        &taskbar_color_options,
        snap.taskbar_color.as_str(),
        None,
        move |id: &str, _, cx| {
            persist_store(
                &taskbar_color_state,
                "taskbar_color",
                serde_json::json!(id),
                cx,
            )
        },
        |_, _, _| {},
        style,
    );

    let first_online = online_device_options(&snap.statuses)
        .first()
        .map(|(id, _)| id.clone());
    let taskbar_device_state = state.clone();
    let taskbar_select_first = first_online;
    let taskbar_expand_view = view.clone();
    let taskbar_toggle_view = view.clone();
    let taskbar_device_options = [
        SegmentedOption::new("all", "全部设备"),
        {
            let mut option = SegmentedOption::new("selected", "自选设备");
            option.expandable = true;
            option
        },
    ];
    let taskbar_device = segmented_with_progress(
        "settings-taskbar-device",
        &taskbar_device_options,
        snap.taskbar_device_mode.as_str(),
        move |option: &SegmentedOption| {
            if option.id.as_ref() == "selected" {
                taskbar_expand_progress
            } else {
                0.0
            }
        },
        move |id: &str, _, cx| {
            let id = id.to_owned();
            let first = taskbar_select_first.clone();
            taskbar_device_state.update(cx, |app, cx| {
                if let Err(error) = app.store.set("taskbar_device_mode", serde_json::json!(id)) {
                    eprintln!("[settings] taskbar_device_mode: {error}");
                }
                if id == "selected"
                    && app.store.taskbar_selected().is_empty()
                    && let Some(first) = first
                    && let Err(error) =
                        app.store.set("taskbar_selected", serde_json::json!([first]))
                {
                    eprintln!("[settings] taskbar_selected: {error}");
                }
                cx.notify();
            });
            let expanded = id == "selected";
            taskbar_expand_view.update(cx, |view, cx| {
                view.taskbar_pills_expand = expanded;
                view.set_icon_lottie("seg-taskbar-device", expanded, MENU_LOTTIE_MS, cx);
            });
        },
        move |_, _, cx| {
            // 箭头只展开/收起胶囊，不切模式：默认保持「全部设备」，调整胶囊才切「自选设备」。
            taskbar_toggle_view.update(cx, |view, cx| {
                view.taskbar_pills_expand = !view.taskbar_pills_expand;
                let on = view.taskbar_pills_expand;
                view.set_icon_lottie("seg-taskbar-device", on, MENU_LOTTIE_MS, cx);
            });
        },
        style,
    );

    let mut taskbar_children: Vec<gpui::AnyElement> = Vec::new();
    taskbar_children.push(
        settings_row(
            "settings-row-taskbar-style",
            "任务栏外观",
            Some("任务栏电量外观：数值 / 填充 / 环形"),
            HintTone::Muted,
            RowSize::Sub,
            taskbar_style,
            metrics,
            style,
        )
        .into_any_element(),
    );
    taskbar_children.push(
        settings_row(
            "settings-row-taskbar-color",
            "任务栏颜色",
            Some("任务栏电量配色：彩色（电量状态色）/ 纯白 / 纯黑"),
            HintTone::Muted,
            RowSize::Sub,
            taskbar_color,
            metrics,
            style,
        )
        .into_any_element(),
    );
    taskbar_children.push(
        settings_row(
            "settings-row-taskbar-device",
            "显示设备",
            Some("全部设备按电量从低到高；自选可排序"),
            HintTone::Muted,
            RowSize::Sub,
            taskbar_device,
            metrics,
            style,
        )
        .into_any_element(),
    );
    if taskbar_pills_expand {
        taskbar_children.push(taskbar_device_pills(
            snap,
            state,
            view,
            metrics,
            tokens,
            style,
            taskbar_drag_source.as_deref(),
            taskbar_drag_target
                .as_ref()
                .map(|(id, after)| (id.as_str(), *after)),
        ));
    }
    let taskbar_style_fold = fold_section_with_progress(
        "settings-fold-taskbar-style",
        "任务栏样式",
        fold_taskbar_style,
        snap.tray_taskbar_mode == "tray",
        RowSize::Sub,
        fold_progress[5],
        {
            let fold_view = view.clone();
            move |_, _, cx| {
                fold_view.update(cx, |view, cx| {
                    view.fold_taskbar_style = !view.fold_taskbar_style;
                    let on = view.fold_taskbar_style;
                    view.set_icon_lottie("fold-taskbar-style", on, MENU_LOTTIE_MS, cx);
                });
            }
        },
        div().flex().flex_col().children(taskbar_children),
        style,
    );

    let card_alerts = settings_card(
        theme,
        metrics,
        textures,
        window_size,
        div()
            .flex()
            .flex_col()
            .child(settings_row(
                "settings-row-notify-low",
                "低电量通知",
                Some("低于设定数值时按提醒方式通知；持续低电量按通知时间重复提醒"),
                HintTone::Muted,
                RowSize::Row,
                notify_switch,
                metrics,
                style,
            ))
            .child(settings_row(
                "settings-row-notify-level",
                "通知阈值",
                Some("电量等于或低于此值算低电量并触发提醒"),
                HintTone::Muted,
                RowSize::Row,
                level_step,
                metrics,
                style,
            ))
            .child(settings_row(
                "settings-row-notify-interval",
                "通知时间",
                Some("持续低电量时，每隔多久再提醒一次；0 = 仅提醒一次"),
                HintTone::Muted,
                RowSize::Row,
                interval_step,
                metrics,
                style,
            ))
            .child(settings_row(
                "settings-row-alert-mode",
                "提醒方式",
                Some("弹窗提醒 / 托盘图标提醒，或两者同时提醒"),
                HintTone::Muted,
                RowSize::Row,
                mode,
                metrics,
                style,
            ))
            .child(popup_fold)
            .child(tray_fold)
            .child(settings_row(
                "settings-row-tray-taskbar",
                "托盘-任务栏",
                Some("开启托盘样式、任务栏样式，或两者同时"),
                HintTone::Muted,
                RowSize::Row,
                tray_taskbar,
                metrics,
                style,
            ))
            .child(tray_style_fold)
            .child(taskbar_style_fold),
    );

    // ---- 启动与配置 -------------------------------------------------------
    let autostart_switch = toggle_switch(
        "settings-autostart",
        snap.autostart,
        false,
        |checked: bool, _, _| crate::state::send_global_action(AppAction::SetAutostart(checked)),
        style,
    );
    let card_startup = settings_card(
        theme,
        metrics,
        textures,
        window_size,
        div().flex().flex_col().child(settings_row(
            "settings-row-autostart",
            "开机自动启动",
            Some(
                snap.autostart_error
                    .as_deref()
                    .unwrap_or("登录 Windows 后静默运行在托盘"),
            ),
            if snap.autostart_error.is_some() {
                HintTone::Low
            } else {
                HintTone::Muted
            },
            RowSize::Row,
            autostart_switch,
            metrics,
            style,
        )),
    );

    // ---- 配置目录卡 -------------------------------------------------------
    let config_path = vxe_core::config::config_path().display().to_string();
    let display_path = if config_path.is_empty() {
        "正在读取配置路径…".to_owned()
    } else if config_path.chars().count() <= 56 {
        config_path.clone()
    } else {
        let tail: String = config_path
            .chars()
            .rev()
            .take(52)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("…{tail}")
    };
    let config_card = glass_card(
        theme,
        metrics,
        textures,
        window_size,
        16.0,
        div()
            .w_full()
            .h(px(metrics.s(SETTINGS_CONFIG_H)))
            .pr(px(metrics.s(18.0)))
            .pl(px(metrics.s(24.0)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(metrics.s(12.0)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(metrics.s(8.0)))
                    .min_w(px(0.0))
                    .child(settings_text(
                        "配置目录",
                        18.0,
                        FontWeight::BOLD,
                        ink,
                        metrics,
                    ))
                    .child(
                        div()
                            .overflow_hidden()
                            .max_w(px(metrics.s(520.0)))
                            .truncate()
                            .pb(px(metrics.s(2.0)))
                            .child(div()
                                .font_family(FONT_BODY)
                                .text_size(px(metrics.font(13.0)))
                                .line_height(px(metrics.font(13.0) * 1.45))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(ink3)
                                .child(display_path)),
                    ),
            )
            .child({
                let reset_view = view.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(metrics.s(10.0)))
                    .child(settings_pill(
                        "settings-reset",
                        reset_confirm_label(reset_confirm.get()),
                        false,
                        move |_, _, cx| {
                            if !reset_confirm.get() {
                                reset_confirm.set(true);
                                cx.notify(reset_view.entity_id());
                            } else {
                                reset_confirm.set(false);
                                crate::state::send_global_action(AppAction::ResetSettings);
                            }
                        },
                        style,
                    ))
                    .child(settings_pill(
                        "settings-open-config",
                        "打开目录",
                        false,
                        |_, _, _| crate::state::send_global_action(AppAction::OpenConfigDir),
                        style,
                    ))
            }),
    );

    // ---- 快捷键 -----------------------------------------------------------
    let hotkey_toggle_view = view.clone();
    let hotkey_switch = toggle_switch(
        "settings-hotkey-enabled",
        snap.hotkey_enabled,
        false,
        move |checked: bool, window, cx| {
            if checked {
                hotkey_toggle_view.update(cx, |view, cx| view.apply_hotkey(window, cx));
            } else {
                crate::state::send_global_action(AppAction::DisableHotkey);
            }
        },
        style,
    );
    let record_view = view.clone();
    let hotkey_enabled = snap.hotkey_enabled;
    let record_label = if hotkey_recording { "停止" } else { "录制" };
    let record_button = div()
        .id("settings-hotkey-record")
        .flex_none()
        .min_w(px(metrics.s(108.0)))
        .h(px(metrics.s(34.0)))
        .px(px(metrics.s(16.0)))
        .rounded_full()
        .border_1()
        .border_color(if hotkey_recording {
            tokens.accent()
        } else {
            tokens.color("ctrl-line")
        })
        .bg(if hotkey_recording {
            gradient_bg(tokens, "accent-soft", tokens.color("accent-soft"))
        } else {
            gradient_bg(tokens, "ctrl-bg", tokens.color("card"))
        })
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .opacity(if snap.hotkey_enabled { 1.0 } else { 0.45 })
        .on_click(move |_, window, cx| {
            if !hotkey_enabled {
                return;
            }
            record_view.update(cx, |view, cx| {
                view.toggle_hotkey_recording(cx);
                let focus = view.settings_focus.clone();
                focus.focus(window, cx);
            });
        })
        .child(settings_text(
            record_label,
            13.0,
            FontWeight::BOLD,
            if hotkey_recording { accent } else { ink },
            metrics,
        ));
    let record_button = if hotkey_enabled {
        record_button.press_feedback().into_any_element()
    } else {
        record_button.into_any_element()
    };
    let apply_view = view.clone();
    let apply_button = pill_button(
        "settings-hotkey-apply",
        "应用",
        PillButtonVariant::Soft,
        ButtonSize::SettingsSm,
        None,
        !snap.hotkey_enabled,
        move |_, window, cx| {
            apply_view.update(cx, |view, cx| view.apply_hotkey(window, cx));
        },
        style,
    );
    let hotkey_controls = div()
        .flex()
        .items_center()
        .gap(px(metrics.s(10.0)))
        .child(hotkey_switch)
        .child(settings_field(&fields.hotkey, metrics, 190.0))
        .child(record_button)
        .child(apply_button);
    let hotkey_hint = hotkey_error.unwrap_or("启用后按组合键直接唤起主窗");
    let hotkey_tone = if hotkey_error.is_some() {
        HintTone::Low
    } else {
        HintTone::Muted
    };
    let hotkey_row = settings_row(
        "settings-row-hotkey",
        "全局快捷键",
        Some(hotkey_hint),
        hotkey_tone,
        RowSize::Row,
        hotkey_controls,
        metrics,
        style,
    );
    let card_hotkey = settings_card(theme, metrics, textures, window_size, hotkey_row);
    let card_about = settings_about_card(theme, metrics, tokens, textures, window_size);

    // ---- Scrollable column ------------------------------------------------
    let content = div()
        .flex()
        .flex_col()
        .w_full()
        .pb(px(metrics.s(24.0)))
        .child(settings_title(metrics, tokens, "外观与尺寸", None, true))
        .child(card_appearance)
        .child(settings_title(
            metrics,
            tokens,
            "刷新",
            Some("滚轮可调"),
            false,
        ))
        .child(card_refresh)
        .child(settings_title(
            metrics,
            tokens,
            "电量区间",
            Some("滚轮可调"),
            false,
        ))
        .child(card_bands)
        .child(settings_title(metrics, tokens, "低电量提醒", None, false))
        .child(card_alerts)
        .child(settings_title(metrics, tokens, "启动与配置", None, false))
        .child(card_startup)
        .child(
            div()
                .mt(px(metrics.s(SETTINGS_CONFIG_MT)))
                .child(config_card),
        )
        .child(settings_title(metrics, tokens, "快捷键", None, false))
        .child(card_hotkey)
        .child(settings_title(metrics, tokens, "关于", None, false))
        .child(card_about);

    let scroll_view_entity = view.downgrade();
    let scroll_watch = scroll.clone();
    let key_view = view.clone();
    div()
        .relative()
        .w_full()
        .h_full()
        .track_focus(focus)
        .on_key_down(move |event, window, cx| {
            let recording = key_view.read(cx).hotkey_recording;
            if !recording {
                return;
            }
            let key = event.keystroke.key.to_ascii_lowercase();
            if key == "escape" {
                key_view.update(cx, |view, cx| view.toggle_hotkey_recording(cx));
                return;
            }
            if matches!(
                key.as_str(),
                "control" | "alt" | "shift" | "super" | "win" | "meta" | "fn"
            ) {
                return;
            }
            let accelerator = hotkey_accelerator(&event.keystroke);
            if let Some(accelerator) = accelerator {
                key_view.update(cx, |view, cx| view.capture_hotkey(accelerator, window, cx));
            }
        })
        .on_scroll(move |_, window, cx| {
            let target = scroll_view_entity.clone();
            let scroll = scroll_watch.clone();
            window.defer(cx, move |_, cx| {
                if let Some(view) = target.upgrade() {
                    view.update(cx, |view, cx| {
                        let offset = scroll.offset().y.clamp(-scroll.max_offset().y, px(0.0));
                        if view.settings_scroll_offset != offset {
                            view.settings_scroll_offset = offset;
                            if view.state.read(cx).scale_preview == Some(SurfaceId::Alert) {
                                crate::state::send_global_action(AppAction::ScalePreviewHide(
                                    SurfaceId::Alert,
                                ));
                            }
                        }
                    });
                }
            });
        })
        .child(
            div()
                .id("settings-viewport")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .child(content.flex_none()),
        )
}

/// Compose a Tauri-style accelerator (`ctrl+alt+d`) from a GPUI keystroke.
fn hotkey_accelerator(keystroke: &gpui::Keystroke) -> Option<String> {
    let key = keystroke.key.to_ascii_lowercase();
    let named = match key.as_str() {
        "space" | "up" | "down" | "left" | "right" | "enter" | "tab" | "home" | "end"
        | "pageup" | "pagedown" | "insert" | "delete" => Some(key.clone()),
        value if value.chars().count() == 1 => Some(value.to_owned()),
        value if value.starts_with('f') && value[1..].parse::<u8>().is_ok() => {
            Some(value.to_owned())
        }
        _ => None,
    }?;
    let modifiers = &keystroke.modifiers;
    let mut parts: Vec<&str> = Vec::new();
    if modifiers.control {
        parts.push("ctrl");
    }
    if modifiers.alt {
        parts.push("alt");
    }
    if modifiers.shift {
        parts.push("shift");
    }
    if modifiers.platform {
        parts.push("super");
    }
    let mut accelerator = parts.join("+");
    if !accelerator.is_empty() {
        accelerator.push('+');
    }
    accelerator.push_str(&named);
    Some(accelerator)
}

// ---------------------------------------------------------------------------
// Small shared pieces
// ---------------------------------------------------------------------------

fn render_texture(rgba: RgbaImage) -> std::sync::Arc<RenderImage> {
    let (width, height) = rgba.dimensions();
    let mut raw = rgba.into_raw();
    for pixel in raw.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let bgra = RgbaImage::from_raw(width, height, raw).expect("BGRA swap keeps the length");
    std::sync::Arc::new(RenderImage::new(vec![image::Frame::new(bgra)]))
}

fn solid_texture(color: Rgba, width: u32, height: u32) -> std::sync::Arc<RenderImage> {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    let pixel = image::Rgba([
        channel(color.r),
        channel(color.g),
        channel(color.b),
        255,
    ]);
    render_texture(RgbaImage::from_pixel(width.max(1), height.max(1), pixel))
}

/// Cheap solid-colour stand-in installed while the real glass bake runs off
/// the UI thread; replaced on the next rendered frame once bake completes.
fn placeholder_glass(theme: &'static Theme, width: u32, height: u32) -> GlassTextures {
    let tokens = theme.tokens();
    GlassTextures {
        window_bg: solid_texture(tokens.color("bg"), width, height),
        card_bg: solid_texture(tokens.color("card"), width, height),
        width,
        height,
    }
}

fn text_el(text: impl Into<SharedString>, spec: TextSpec, color: Hsla) -> Div {
    div()
        .flex_none()
        .font_family(spec.family)
        .text_size(px(spec.size))
        .line_height(px((spec.size * 1.25).round().max(1.0)))
        .font_weight(spec.weight)
        .text_color(color)
        .child(text.into())
}

fn to_display(status: &BatteryStatus) -> logic::DeviceStatus {
    logic::DeviceStatus {
        id: status.id.clone(),
        label: status.label.clone(),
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

// ---------------------------------------------------------------------------
// State helpers for click handlers
// ---------------------------------------------------------------------------

fn set_page(state: &Entity<AppState>, page: MainPage, cx: &mut App) {
    state.update(cx, |app, cx| {
        if app.set_page(page) {
            cx.notify();
            println!("[main] page -> {}", page.label());
        }
    });
}

fn toggle_sidebar(state: &Entity<AppState>, cx: &mut App) {
    state.update(cx, |app, cx| {
        app.toggle_sidebar();
        cx.notify();
        println!(
            "[main] sidebar {}",
            if app.sidebar_collapsed {
                "collapsed"
            } else {
                "expanded"
            }
        );
    });
}

/// Header theme button: request the circular reveal from the event loop.
///
/// The origin is the button centre in logical window px (the click position is
/// the fallback before the first prepaint). The event loop converts it through
/// the main HWND DPI scale and falls back to an instant toggle when the reveal
/// cannot run.
fn toggle_theme(theme_bounds: &Rc<Cell<Option<Bounds<Pixels>>>>, event: &ClickEvent) {
    let origin = theme_switch_origin(theme_bounds.get(), event);
    println!(
        "[main] theme reveal origin=({:.1},{:.1})",
        origin.0, origin.1
    );
    crate::state::send_global_action(crate::state::AppAction::ThemeReveal { origin });
}

fn theme_switch_origin(bounds: Option<Bounds<Pixels>>, event: &ClickEvent) -> (f32, f32) {
    match event {
        ClickEvent::Mouse(mouse) => (
            f32::from(mouse.up.position.x),
            f32::from(mouse.up.position.y),
        ),
        ClickEvent::Keyboard(keyboard) => {
            let center = bounds.unwrap_or(keyboard.bounds).center();
            (f32::from(center.x), f32::from(center.y))
        }
        ClickEvent::Touch(touch) => (f32::from(touch.position.x), f32::from(touch.position.y)),
    }
}

fn persist_store(
    state: &Entity<AppState>,
    key: &'static str,
    value: serde_json::Value,
    cx: &mut App,
) {
    state.update(cx, |app, cx| {
        if let Err(error) = app.store.set(key, value) {
            eprintln!("[settings] {key}: {error}");
            return;
        }
        if key.starts_with("theme") {
            app.theme_recheck = true;
        }
        cx.notify();
        if key == "ui_scale" {
            crate::state::send_global_action(AppAction::MainScaleChanged);
        }
        if let Some(surface) = match key {
            "popup_scale" => Some(SurfaceId::Popup),
            "tip_scale" => Some(SurfaceId::Tooltip),
            "alert_scale" => Some(SurfaceId::Alert),
            _ => None,
        } {
            app.send_action(AppAction::RelayoutSettingsSurface(surface));
        }
    });
}

// ---------------------------------------------------------------------------
// Wallpaper
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Minimal token gradient parsing (primitives keep their parser private)
// ---------------------------------------------------------------------------

pub(crate) fn gradient_bg(tokens: &Tokens, name: &str, fallback: Rgba) -> Background {
    tokens
        .raw(name)
        .and_then(parse_gradient)
        .map(|(angle, from, to)| {
            linear_gradient(
                angle,
                linear_color_stop(from, 0.0),
                linear_color_stop(to, 1.0),
            )
        })
        .unwrap_or_else(|| solid_background(fallback))
}

fn parse_gradient(text: &str) -> Option<(f32, Rgba, Rgba)> {
    let inner = text
        .trim()
        .strip_prefix("linear-gradient(")?
        .strip_suffix(')')?;
    let parts = split_top_level(inner, ',');
    if parts.len() < 2 {
        return None;
    }
    let (angle, start) = match parts[0]
        .trim()
        .strip_suffix("deg")
        .and_then(|value| value.trim().parse::<f32>().ok())
    {
        Some(angle) => (angle, 1),
        None => (180.0, 0),
    };
    let stops = &parts[start..];
    if stops.len() < 2 {
        return None;
    }
    Some((
        angle,
        parse_color(stops[0])?,
        parse_color(stops[stops.len() - 1])?,
    ))
}

fn parse_color(text: &str) -> Option<Rgba> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        return parse_hex(hex);
    }
    let lower = text.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let (channels, alpha) = match inner.split_once('/') {
        Some((channels, alpha)) => (channels, Some(alpha.trim())),
        None => (inner, None),
    };
    let parts: Vec<&str> = if channels.contains(',') {
        channels.split(',').map(str::trim).collect()
    } else {
        channels.split_whitespace().collect()
    };
    if parts.len() < 3 {
        return None;
    }
    let channel = |part: &str| -> Option<f32> {
        if let Some(percent) = part.strip_suffix('%') {
            Some((percent.trim().parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0))
        } else {
            Some((part.parse::<f32>().ok()? / 255.0).clamp(0.0, 1.0))
        }
    };
    let alpha = match alpha.or_else(|| parts.get(3).copied()) {
        Some(text) => {
            if let Some(percent) = text.trim().strip_suffix('%') {
                (percent.trim().parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0)
            } else {
                text.trim().parse::<f32>().ok()?.clamp(0.0, 1.0)
            }
        }
        None => 1.0,
    };
    Some(Rgba {
        r: channel(parts[0])?,
        g: channel(parts[1])?,
        b: channel(parts[2])?,
        a: alpha,
    })
}

fn parse_hex(hex: &str) -> Option<Rgba> {
    if !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let digits: Vec<u8> = hex
        .chars()
        .map(|ch| ch.to_digit(16).unwrap_or(0) as u8)
        .collect();
    let (r, g, b, a) = match digits.len() {
        3 => (digits[0] * 17, digits[1] * 17, digits[2] * 17, 0xff),
        4 => (
            digits[0] * 17,
            digits[1] * 17,
            digits[2] * 17,
            digits[3] * 17,
        ),
        6 => (
            digits[0] * 16 + digits[1],
            digits[2] * 16 + digits[3],
            digits[4] * 16 + digits[5],
            0xff,
        ),
        8 => (
            digits[0] * 16 + digits[1],
            digits[2] * 16 + digits[3],
            digits[4] * 16 + digits[5],
            digits[6] * 16 + digits[7],
        ),
        _ => return None,
    };
    Some(Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: f32::from(a) / 255.0,
    })
}

fn split_top_level(text: &str, delimiter: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ if ch == delimiter && depth == 0 => {
                parts.push(text[start..index].trim());
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

fn summary_card_click_action() -> AppAction {
    AppAction::OpenMain(Some(MainPage::Devices))
}

fn page_change_discards_pending_scale(from: MainPage, to: MainPage) -> bool {
    from == MainPage::Settings && to != MainPage::Settings
}

struct SoundNameTooltip(SharedString, ControlStyle);

impl Render for SoundNameTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(self.1.px(460.0))
            .px(self.1.px(10.0))
            .py(self.1.px(6.0))
            .rounded(self.1.px(8.0))
            .bg(self.1.color("menu-solid"))
            .text_color(self.1.color("ink"))
            .child(self.0.clone())
    }
}

fn sound_at(names: &[String], value: f32) -> Option<&str> {
    let count = names.len() as i64;
    if count == 0 {
        return None;
    }
    names
        .get((value.round() as i64).rem_euclid(count) as usize)
        .map(String::as_str)
}

fn reset_confirm_label(confirmed: bool) -> &'static str {
    if confirmed {
        "再次点击确认"
    } else {
        "恢复默认设置"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_button_requires_a_second_click() {
        assert_eq!(reset_confirm_label(false), "恢复默认设置");
        assert_eq!(reset_confirm_label(true), "再次点击确认");
    }

    #[test]
    fn summary_orbs_follow_visible_devices_without_animating_empty_pages() {
        assert!(!summary_orbs_wanted(&[], "all"));
        let absent = [status("absent", BatteryState::Absent, None, Some(70))];
        assert!(!summary_orbs_wanted(&absent, "connected"));
        assert!(summary_orbs_wanted(&absent, "all"));
        let online = [status("online", BatteryState::Ok, Some(80), None)];
        assert!(summary_orbs_wanted(&online, "connected"));
        assert!(summary_orbs_wanted(&online, "all"));
    }

    #[test]
    fn summary_card_click_opens_devices_page() {
        assert_eq!(
            summary_card_click_action(),
            AppAction::OpenMain(Some(MainPage::Devices))
        );
    }

    #[test]
    fn leaving_settings_discards_pending_scale_but_internal_settings_navigation_keeps_it() {
        assert!(page_change_discards_pending_scale(
            MainPage::Settings,
            MainPage::Summary
        ));
        assert!(!page_change_discards_pending_scale(
            MainPage::Settings,
            MainPage::Settings
        ));
        assert!(!page_change_discards_pending_scale(
            MainPage::Summary,
            MainPage::Settings
        ));
    }

    #[test]
    fn sound_picker_wraps_in_both_directions() {
        let names = ["first.wav".to_owned(), "last.wav".to_owned()];
        assert_eq!(sound_at(&names, -1.0), Some("last.wav"));
        assert_eq!(sound_at(&names, 2.0), Some("first.wav"));
    }

    #[test]
    fn drag_lift_offset_raises_only_the_active_source() {
        assert_eq!(drag_lift_offset(false), 0.0);
        assert_eq!(drag_lift_offset(true), -6.0);
    }

    #[test]
    fn revision_change_discards_stale_custom_wallpaper() {
        let old = Arc::new(RgbaImage::new(2, 2));
        let new = Arc::new(RgbaImage::new(3, 3));
        // Unchanged revision: the cached source or kept copy is reused.
        assert!(Arc::ptr_eq(
            &custom_source_after_revision(false, None, Some(old.clone())).unwrap(),
            &old
        ));
        assert!(Arc::ptr_eq(
            &custom_source_after_revision(false, Some(Some(new.clone())), Some(old.clone()))
                .unwrap(),
            &new
        ));
        // Revision changed (clear/save): the old copy is dropped.
        assert!(custom_source_after_revision(true, None, Some(old.clone())).is_none());
        assert!(custom_source_after_revision(true, Some(None), Some(old)).is_none());
        // A freshly cached source from the new revision still wins.
        assert!(Arc::ptr_eq(
            &custom_source_after_revision(true, Some(Some(new.clone())), None).unwrap(),
            &new
        ));
    }

    fn status(id: &str, state: BatteryState, level: Option<u8>, last: Option<u8>) -> BatteryStatus {
        BatteryStatus {
            id: id.to_owned(),
            label: format!("星岚 {id} 测试设备"),
            vid: "34D2".to_owned(),
            pid: "0010".to_owned(),
            state,
            level,
            charging: false,
            channels: Vec::new(),
            link: "2.4G".to_owned(),
            color: "blue".to_owned(),
            colors: serde_json::Map::new(),
            profile: String::new(),
            icon: String::new(),
            last,
        }
    }

    fn close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.02, "{actual} != {expected}");
    }

    fn ids(statuses: &[BatteryStatus]) -> Vec<&str> {
        statuses.iter().map(|status| status.id.as_str()).collect()
    }

    #[test]
    fn empty_figures_render_dashes() {
        let figures = summary_figures(&[]);
        assert_eq!(
            figures,
            SummaryFigures {
                total: 0,
                online: 0,
                avg: None,
                min: None,
            }
        );
        assert_eq!(
            figures.avg_text(),
            "0",
            "the average renders 0 with no readings"
        );
        assert_eq!(figures.min_text(), "--");
        assert_eq!(figures.avg_level(), None);

        // Absent-only lists are empty too (the hardware is not attached).
        let absent = [status("x", BatteryState::Absent, None, Some(55))];
        let figures = summary_figures(&absent);
        assert_eq!(figures.total, 0);
        assert_eq!(figures.avg_text(), "0");
    }

    #[test]
    fn absent_devices_are_filtered_from_stats() {
        let statuses = [
            status("a", BatteryState::Ok, Some(90), None),
            status("b", BatteryState::Absent, None, Some(10)),
            status("c", BatteryState::Sleep, None, Some(40)),
            status("d", BatteryState::Error, None, None),
        ];
        let figures = summary_figures(&statuses);
        assert_eq!(figures.total, 3, "absent b hidden");
        assert_eq!(figures.online, 2, "ok + sleep");
        assert_eq!(figures.min, Some(40.0), "absent 10 not counted");
        assert_eq!(figures.avg, Some(65), "(90 + 40) / 2");
        assert_eq!(figures.avg_text(), "65");
        assert_eq!(figures.min_text(), "40%");
    }

    #[test]
    fn visible_statuses_keep_persisted_order_and_sleep() {
        let statuses = [
            status("b", BatteryState::Sleep, None, Some(60)),
            status("a", BatteryState::Ok, Some(90), None),
            status("c", BatteryState::Absent, None, None),
            status("d", BatteryState::Error, None, None),
        ];
        assert_eq!(ids(&visible_statuses(&statuses)), ["b", "a", "d"]);
        assert_eq!(visible_statuses(&[]).len(), 0);
    }

    #[test]
    fn min_and_average_formatting_follow_half_even() {
        let pair = [
            status("a", BatteryState::Ok, Some(81), None),
            status("b", BatteryState::Ok, Some(80), None),
        ];
        let figures = summary_figures(&pair);
        assert_eq!(figures.avg, Some(80), "80.5 rounds half-even to 80");
        assert_eq!(figures.avg_text(), "80");
        assert_eq!(figures.min_text(), "80%");

        let odds = [
            status("a", BatteryState::Ok, Some(95), None),
            status("b", BatteryState::Ok, Some(96), None),
        ];
        assert_eq!(summary_figures(&odds).avg, Some(96));

        // Devices without any reading keep the hero empty.
        let unread = [status("a", BatteryState::Error, None, None)];
        let figures = summary_figures(&unread);
        assert_eq!(figures.total, 1);
        assert_eq!(figures.avg, None);
        assert_eq!(figures.avg_text(), "0");
        assert_eq!(figures.min_text(), "--");
    }

    #[test]
    fn card_display_fields_come_from_status_and_core() {
        let mut charging = status("a", BatteryState::Ok, Some(75), None);
        charging.charging = true;
        charging.link = "蓝牙".to_owned();
        let fields = card_display(&charging, 80, 20);
        assert_eq!(fields.level, Some(75.0));
        assert!(fields.live);
        assert_eq!(fields.link, "蓝牙");
        assert_eq!(fields.ident, "34D2:0010");
        assert_eq!(fields.power, "充电中");
        assert!(!fields.low);
        assert_eq!(
            fields.chip,
            logic::CardChip {
                tone: logic::CardTone::Live,
                text: "充电中"
            }
        );
        assert_eq!(fields.brand, "星岚");
        assert_eq!(fields.model, "a 测试设备");

        // Sleeping device: cached reading, warn chip, below the warn threshold.
        let sleeping = status("b", BatteryState::Sleep, None, Some(10));
        let fields = card_display(&sleeping, 80, 20);
        assert_eq!(fields.level, Some(10.0));
        assert!(!fields.live);
        assert_eq!(fields.power, "电池供电");
        assert!(fields.low);
        assert_eq!(fields.chip.text, "休眠");
        assert_eq!(fields.chip.tone, logic::CardTone::Warn);

        // Empty link falls back to 2.4G and a healthy reading is "实时".
        let mut plain = status("c", BatteryState::Ok, Some(50), None);
        plain.link = String::new();
        let fields = card_display(&plain, 80, 20);
        assert_eq!(fields.link, "2.4G");
        assert_eq!(fields.chip.text, "实时");
        assert_eq!(fields.chip.tone, logic::CardTone::Live);

        // Low level and read failure.
        let low = status("d", BatteryState::Ok, Some(10), None);
        assert_eq!(card_display(&low, 80, 20).chip.text, "低电量");
        let failed = status("e", BatteryState::Error, None, None);
        assert_eq!(card_display(&failed, 80, 20).chip.text, "读取失败");
    }

    #[test]
    fn photo_fit_layout_for_one_to_six_cards() {
        let cases = [
            (1usize, 1usize, 1usize, 282.666_66, 423.999_99),
            (2, 2, 1, 282.666_66, 423.999_99),
            (3, 3, 1, 262.666_67, 394.0),
            (6, 3, 2, 136.666_67, 205.0),
        ];
        for (count, cols, rows, card_w, card_h) in cases {
            let fit = photo_grid_fit(count, 816.0, 424.0);
            assert_eq!((fit.cols, fit.rows), (cols, rows), "count={count}");
            close(fit.card_width as f32, card_w);
            close(fit.card_height as f32, card_h);
            assert!(fit.grid_width <= 816.0 + 1e-6);
            assert!(fit.grid_height <= 424.0 + 1e-6);
        }
        // The empty state lays out two placeholder tiles.
        let empty = photo_grid_fit(0, 816.0, 424.0);
        assert_eq!((empty.cols, empty.rows), (2, 1));
        close(empty.card_width as f32, 282.666_66);
        // Narrow client areas shrink the cards instead of scrolling.
        let narrow = photo_grid_fit(3, 700.0, 380.0);
        assert!(narrow.card_width < 262.666_67);
        assert!(narrow.grid_width <= 700.0);
        // Resizing keeps the column count (no grid reflow).
        assert_eq!((narrow.cols, narrow.rows), (3, 1));
        let wide = photo_grid_fit(3, 1400.0, 700.0);
        assert_eq!((wide.cols, wide.rows), (3, 1));
        assert!(wide.card_width > 262.666_67);
    }

    #[test]
    fn card_typography_breakpoint_and_clamps() {
        assert!(
            photo_typography(143.0).compact,
            "content box <= 120 design px is compact"
        );
        assert!(
            !photo_typography(143.5).compact,
            "above the compact threshold keeps the chip"
        );
        assert!(
            !photo_typography(193.5).compact,
            "the 1x four-column devices card stays complete"
        );

        let small = photo_typography(200.0);
        close(small.brand, 22.0);
        close(small.model, 14.0);
        close(small.meta_label, 13.0);
        close(small.pad_x, 14.0);
        close(small.pad_top, 13.2);
        close(small.pad_bottom, 12.4);

        let mid = photo_typography(400.0);
        close(mid.brand, 341.0 * 0.11);
        close(mid.model, 341.0 * 0.058);
        close(mid.meta_value, 22.0);

        let huge = photo_typography(800.0);
        close(huge.brand, 56.0);
        close(huge.model, 24.0);
        close(huge.chip, 16.0);
    }

    #[test]
    fn status_line_uses_the_refresh_stamp_and_source() {
        let (left, right) = status_line_texts(Some("10:22:33"), 60, "45%");
        assert_eq!(left, "上次刷新 10:22:33 · 自动刷新 60 秒");
        assert_eq!(right, "最低电量 45% · 数据来源：USB HID · 仅在本机处理");
        let (left, right) = status_line_texts(None, 120, "--");
        assert_eq!(left, "上次刷新 --:--:-- · 自动刷新 120 秒");
        assert_eq!(right, "最低电量 -- · 数据来源：USB HID · 仅在本机处理");
    }

    #[test]
    fn watermark_font_size_fits_the_card() {
        let short = watermark_font_size(300.0, 400.0, "PHONE");
        let long = watermark_font_size(300.0, 400.0, "KEYBOARD");
        assert!(short > long, "longer words shrink to fit");
        assert!(long > 0.0);
        assert!(long <= 300.0 * 0.22 + 1e-3);
        let ratio = crate::services::vertical_text::run_ratio("KEYBOARD");
        assert!(long <= 400.0 * 0.76 / ratio.max(0.2) + 1e-3);
        assert!(watermark_font_size(60.0, 90.0, "KEYBOARD") >= 6.0);
        assert!(watermark_font_size(0.0, 0.0, "MOUSE") >= 6.0);
    }

    // -----------------------------------------------------------------------
    // Devices page (Step 5B)
    // -----------------------------------------------------------------------

    #[test]
    fn photo_grid_geometry_matches_the_design() {
        // Design viewport: 816 wide, 604 available, fixed four columns.
        let four = photo_grid_geometry(816.0, 604.0, 4);
        assert_eq!((four.cols, four.rows), (4, 1));
        close(four.card_w, (816.0 - 3.0 * 14.0) / 4.0);
        close(four.card_h, four.card_w * 1.5);
        close(four.grid_w, 4.0 * four.card_w + 3.0 * 14.0);
        close(four.content_h, 20.0 + four.card_h);

        let eight = photo_grid_geometry(816.0, 604.0, 8);
        assert_eq!((eight.cols, eight.rows), (4, 2));
        close(eight.card_w, four.card_w);
        close(eight.content_h, 20.0 + 2.0 * eight.card_h + 14.0);

        // Real GPUI client area (816×568 native at zoom 0.8): 796 × 586.
        let real = photo_grid_geometry(796.0, 586.0, 4);
        close(real.card_w, (796.0 - 3.0 * 14.0) / 4.0);
        close(real.card_h, real.card_w * 1.5);
        close(real.content_h, 20.0 + real.card_h);
        assert!(real.grid_w <= 796.0);
    }

    #[test]
    fn photo_grid_geometry_scales_without_reflowing() {
        // Ultra-wide: fixed four columns and two rows per page stay; the card
        // aspect is kept and the grid stays within the viewport.
        let ultra = photo_grid_geometry(1400.0, 400.0, 4);
        assert_eq!((ultra.cols, ultra.rows), (4, 1));
        close(ultra.card_h, (400.0 - 14.0) / 2.0);
        close(ultra.card_w, ultra.card_h * 2.0 / 3.0);
        assert!(ultra.grid_w <= 1400.0);
        // Narrow tall window: width-limited cards, two rows of four.
        let tall = photo_grid_geometry(700.0, 1000.0, 5);
        assert_eq!((tall.cols, tall.rows), (4, 2));
        close(tall.card_w, (700.0 - 3.0 * 14.0) / 4.0);
        close(tall.card_h, tall.card_w * 1.5);
        assert!(tall.grid_w <= 700.0);
    }

    #[test]
    fn photo_grid_geometry_fixed_columns_and_degenerate_sizes() {
        assert_eq!(photo_grid_geometry(816.0, 604.0, 1).cols, 4);
        assert_eq!(photo_grid_geometry(816.0, 604.0, 99).cols, 4);
        // Empty cell list still reserves one row.
        let empty = photo_grid_geometry(816.0, 604.0, 0);
        assert_eq!(empty.rows, 1);
        // Never produce negative/zero card sizes.
        let tiny = photo_grid_geometry(0.0, 0.0, 1);
        assert!(tiny.card_w >= 1.0);
        assert!(tiny.card_h >= 1.0);
        assert!(tiny.grid_w > 0.0);
        // NaN inputs fall back to 1 px content instead of NaN geometry.
        let nan = photo_grid_geometry(f32::NAN, f32::NAN, 1);
        assert!(nan.card_w.is_finite() && nan.card_w >= 1.0);
        assert!(nan.card_h.is_finite() && nan.card_h >= 1.0);
    }

    #[test]
    fn photo_grid_adds_rows_beyond_the_first_page() {
        let seven = photo_grid_geometry(816.0, 604.0, 7);
        assert_eq!(seven.rows, 2);
        close(seven.content_h, 20.0 + 2.0 * seven.card_h + 14.0);
        let eight = photo_grid_geometry(816.0, 604.0, 8);
        assert_eq!(eight.rows, 2, "8 cells = 2 rows of 4");
        let nine = photo_grid_geometry(816.0, 604.0, 9);
        assert_eq!(nine.rows, 3);
        close(nine.content_h, 20.0 + 3.0 * nine.card_h + 2.0 * 14.0);
    }

    #[test]
    fn photo_card_orb_stays_inside_the_media_area() {
        let orb = photo_card_orb_size(262.4, 295.0);
        close(orb, (262.4 * 0.86 - 3.0) * 0.46);
        assert!(orb < 295.0);
        // 2-column cards are taller; the width cap wins.
        assert!(photo_card_orb_size(400.75, 604.0) < 400.75);
        assert_eq!(photo_card_orb_size(10.0, 10.0), 24.0, "sane minimum");
    }

    #[test]
    fn delete_grace_matches_the_vue_timers() {
        assert_eq!(PHOTO_DELETE_MS, 3000);
    }

    #[test]
    fn two_click_delete_arms_and_confirms() {
        let armed = PendingDelete {
            id: "a".to_owned(),
            deadline_ms: 4_000.0,
        };
        assert_eq!(delete_click(None, "a", 1_000.0), DeleteAction::Arm);
        assert_eq!(
            delete_click(Some(&armed), "a", 3_999.0),
            DeleteAction::Delete,
            "second click inside the window removes"
        );
        assert_eq!(
            delete_click(Some(&armed), "b", 1_000.0),
            DeleteAction::Arm,
            "another device re-arms"
        );
        assert_eq!(
            delete_click(Some(&armed), "a", 4_000.0),
            DeleteAction::Arm,
            "expired confirm must re-arm"
        );
        assert_eq!(delete_click(Some(&armed), "a", 10_000.0), DeleteAction::Arm);
    }

    #[test]
    fn normalized_rename_labels_trim_and_skip_noops() {
        assert_eq!(
            normalized_label("  星岚 M1  ", "星岚 M1"),
            None,
            "unchanged after trim"
        );
        assert_eq!(normalized_label("   ", "old"), None);
        assert_eq!(
            normalized_label("  新名字  ", "old"),
            Some("新名字".to_owned())
        );
        assert_eq!(normalized_label("", ""), None);
    }

    #[test]
    fn page_counts_split_visible_and_hidden_devices() {
        let statuses = [
            status("a", BatteryState::Ok, Some(90), None),
            status("b", BatteryState::Absent, None, None),
            status("c", BatteryState::Sleep, Some(40), None),
            status("d", BatteryState::Absent, None, None),
        ];
        assert_eq!(page_counts(&statuses, "connected"), (2, 2));
        assert_eq!(page_counts(&[], "connected"), (0, 0));
        assert_eq!(page_counts(&statuses, "all"), (4, 0));
        assert_eq!(
            ids(&statuses_for_display(&statuses, "all")),
            ["a", "b", "c", "d"]
        );
        assert_eq!(visible_ids(&statuses, "connected"), ["a", "c"]);
        assert_eq!(visible_ids(&statuses, "all"), ["a", "b", "c", "d"]);
    }

    #[test]
    fn columns_toggle_is_devices_only() {
        assert!(shows_photo_edit_toggle(MainPage::Devices));
        assert!(!shows_photo_edit_toggle(MainPage::Summary));
        assert!(!shows_photo_edit_toggle(MainPage::Settings));
    }

    #[test]
    fn move_visible_id_reorders_and_rejects_bad_indices() {
        let mut order = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
        assert!(move_visible_id(&mut order, 0, 2));
        assert_eq!(order, ["b", "c", "a"]);
        assert!(move_visible_id(&mut order, 2, 0));
        assert_eq!(order, ["a", "b", "c"]);
        assert!(!move_visible_id(&mut order, 1, 1));
        assert!(!move_visible_id(&mut order, 0, 9));
        assert!(!move_visible_id(&mut order, 9, 0));
        assert_eq!(order, ["a", "b", "c"], "rejected moves leave the order");
    }

    #[test]
    fn reorder_statuses_keeps_absent_slots_in_place() {
        let statuses = [
            status("a", BatteryState::Ok, Some(90), None),
            status("b", BatteryState::Absent, None, None),
            status("c", BatteryState::Ok, Some(50), None),
            status("d", BatteryState::Absent, None, None),
            status("e", BatteryState::Sleep, None, Some(30)),
        ];
        let reordered =
            reorder_statuses(&statuses, &["e".to_owned(), "c".to_owned(), "a".to_owned()]);
        assert_eq!(ids(&reordered), ["e", "b", "c", "d", "a"]);
        // Readings travel with their device.
        assert_eq!(reordered[0].last, Some(30));
        assert_eq!(reordered[2].level, Some(50));

        // Unknown ids are dropped by the core subset rule.
        let partial = reorder_statuses(
            &statuses,
            &["c".to_owned(), "a".to_owned(), "zzz".to_owned()],
        );
        assert_eq!(ids(&partial), ["c", "b", "a", "d", "e"]);
        let noop = reorder_statuses(&statuses, &[]);
        assert_eq!(ids(&noop), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn card_chip_text_comes_from_core_ui_logic() {
        let mut charging = status("a", BatteryState::Ok, Some(75), None);
        charging.charging = true;
        assert_eq!(
            card_display(&charging, 80, 20).chip,
            logic::CardChip {
                tone: logic::CardTone::Live,
                text: "充电中"
            }
        );
        assert_eq!(
            logic::state_text(
                to_display(&status("b", BatteryState::Sleep, None, None)).state,
                false
            ),
            "休眠"
        );
    }

    #[test]
    fn sidebar_clock_eases_width_over_260ms() {
        let clock = SidebarClock {
            start_ms: 0.0,
            from: 180.0,
            to: 60.0,
        };
        assert!((clock.width(0.0) - 180.0).abs() < 0.01);
        assert!((clock.width(260.0) - 60.0).abs() < 0.01);
        let mid = clock.width(130.0);
        assert!(mid < 180.0 && mid > 60.0, "mid width {mid}");
        assert!(clock.active(129.0));
        assert!(!clock.active(260.0));
    }

    #[test]
    fn glider_clock_overshoots_then_settles() {
        let clock = GliderClock {
            start_ms: 0.0,
            from: 0.0,
            to: 2.0,
        };
        assert!((clock.index(0.0) - 0.0).abs() < 0.01);
        let peak = (1..500)
            .map(|ms| clock.index(f64::from(ms)))
            .fold(0.0f32, f32::max);
        assert!(peak > 2.0, "overshoot {peak}");
        assert!((clock.index(500.0) - 2.0).abs() < 0.01);
        assert!(!clock.active(500.0));
    }

    #[test]
    fn card_photo_raster_preserves_the_direction_of_a_saved_quarter_turn() {
        let source = RgbaImage::from_fn(4, 2, |x, _| {
            if x < 2 {
                image::Rgba([240, 20, 10, 255])
            } else {
                image::Rgba([10, 40, 100, 255])
            }
        });
        let key = PhotoRasterKey {
            w: 4.0,
            h: 2.0,
            density: 1.0,
            angle: -90.0,
            shadow: None,
        };
        let frame = PhotoRaster::bake(&source, key, key.angle, 1.0);
        assert_eq!(frame.design_size, (4.0, 6.0));
        let bgra = frame.image.as_bytes(0).expect("one baked frame");
        let pixel = |x: usize, y: usize| &bgra[4 * (y * 4 + x)..4 * (y * 4 + x + 1)];
        assert_eq!(
            pixel(1, 1),
            &[100, 40, 10, 255],
            "−90° moves the right half to the top"
        );
        assert_eq!(pixel(2, 4), &[10, 20, 240, 255]);
        for y in 0..6 {
            assert_eq!(pixel(0, y), &[0; 4], "left atlas guard at row {y}");
            assert_eq!(pixel(3, y), &[0; 4], "right atlas guard at row {y}");
        }
        for x in 0..4 {
            assert_eq!(pixel(x, 0), &[0; 4], "top atlas guard at column {x}");
            assert_eq!(pixel(x, 5), &[0; 4], "bottom atlas guard at column {x}");
        }
        assert_eq!(key.angle, -90.0);
    }

    #[test]
    fn card_photo_live_preview_changes_the_display_angle_without_changing_saved_appearance() {
        use super::super::surfaces::inspector::{InspectorDraft, draft_patch};
        use serde_json::json;

        let media = Rc::new(PhotoMedia::default());
        *media.source.borrow_mut() = Some(Arc::new(RgbaImage::new(120, 60)));
        let saved = json!({"card_img": "custom", "card_rot": -90, "card_dx": 10});
        let appearance = PhotoCardAppearance {
            draft: InspectorDraft::from_value(&saved),
            media: Some(media.clone()),
            preview: false,
        };
        let pending = appearance
            .for_preview(&json!({"card_img": "custom", "card_rot": 37, "card_shadow": false}));
        let (preview_media, preview_key, _) = pending
            .photo_geometry(200.0, 300.0, Metrics::main(1.0), ThemeId::Dark)
            .expect("preview uses the already-decoded photo");
        assert!(Rc::ptr_eq(&preview_media, &media));
        assert_eq!(preview_key.angle, 37.0);
        assert_eq!(preview_key.shadow, None);
        assert_eq!(appearance.draft.rotation, -90.0);
        assert_eq!(saved["card_rot"], -90);
        // Inspector commit uses this diff, not the replay's sampled angle.
        let patch = draft_patch(&appearance.draft, &pending.draft);
        assert_eq!(patch["card_rot"].as_f64(), Some(37.0));
    }

    #[test]
    fn photo_replay_starts_on_mount_and_outlives_page_fade() {
        let clock = Some(PageClock { start_ms: 1_000.0 });
        let mount = photo_replay_start(MainPage::Devices, clock, true)
            .expect("incoming photo page replays");
        assert_eq!(mount, 1_140.0);
        assert_eq!(photo_replay_start(MainPage::Summary, clock, false), None);
        assert_eq!(photo_replay_start(MainPage::Settings, clock, true), None);
        assert_eq!(photo_replay_start(MainPage::Summary, None, true), None);
        assert_eq!(photo_replay_frame(mount, 1_139.0, 90.0), None);
        assert_eq!(photo_replay_frame(mount, mount, 90.0), Some(0));
        assert_eq!(photo_replay_frame(mount, 1_340.0, -90.0), Some(12));
        assert_eq!(photo_replay_frame(mount, 1_439.0, 37.0), Some(17));
        assert_eq!(photo_replay_frame(mount, 1_440.0, 90.0), None);
        assert_eq!(photo_replay_frame(mount, mount, 0.0), None);
    }

    #[test]
    fn photo_replay_eases_along_the_saved_signed_turn() {
        for saved in [-180.0, -90.0, 37.0, 90.0, 180.0] {
            assert_eq!(photo_replay_angle(saved, 0), 0.0);
            let mut previous = 0.0;
            for frame in 1..PHOTO_REPLAY_FRAMES {
                let actual = photo_replay_angle(saved, frame);
                assert_eq!(actual.signum(), saved.signum());
                assert!(actual.abs() > previous && actual.abs() <= saved.abs());
                previous = actual.abs();
            }
            assert!((previous - saved.abs()).abs() < 0.2);
        }
    }

    #[test]
    fn photo_atlas_sampling_never_touches_a_neighboring_tile() {
        for (device_px, texels, expected) in [
            (96.0, 96, 0.0),
            (95.0, 192, 0.0),
            (360.0, 96, 2.0),
            (900.0, 384, 1.0),
        ] {
            let inset = photo_atlas_inset(device_px, texels);
            assert_eq!(inset, expected);
            let sample = (inset + 0.5) * texels as f32 / device_px;
            assert!(sample >= 0.5, "sample footprint is wholly inside the tile");
            assert!(
                sample <= 1.5,
                "clip stays inside the gutter's filter footprint"
            );
        }
    }

    #[test]
    fn photo_replay_raster_retains_detail_at_normal_density_and_caps_large_tiles() {
        let source = RgbaImage::from_fn(480, 240, |x, _| {
            let value = if x / 4 % 2 == 0 { 0 } else { 255 };
            image::Rgba([value, value, value, 255])
        });
        let mut key = PhotoRasterKey {
            w: 240.0,
            h: 120.0,
            density: 1.0,
            angle: -90.0,
            shadow: None,
        };
        let (pixels, scale) =
            PhotoRaster::resize(&source, key, PHOTO_REPLAY_SIDE, key.w.hypot(key.h));
        assert!(scale >= 1.0);
        assert!(pixels.width() >= 240);
        let low = pixels.get_pixel(1, 10)[0];
        let high = pixels.get_pixel(3, 10)[0];
        assert!(
            high.saturating_sub(low) > 150,
            "thin source detail survives replay preparation"
        );

        key.density = 4.0;
        key.shadow = Some([30, 35, 50, 38]);
        let (pixels, scale) =
            PhotoRaster::resize(&source, key, PHOTO_REPLAY_SIDE, key.w.hypot(key.h));
        let tile = PhotoRaster::bake(&pixels, key, -37.0, scale).image.size(0);
        assert!(tile.width.0.max(tile.height.0) <= PHOTO_REPLAY_SIDE as i32);
    }

    #[test]
    fn page_clock_matches_the_out_in_keyframes() {
        let clock = PageClock { start_ms: 1_000.0 };
        assert_eq!(
            clock.stage(1_000.0),
            PageStage::Exit {
                opacity: 1.0,
                offset_y: 0.0
            }
        );
        match clock.stage(1_070.0) {
            PageStage::Exit { opacity, offset_y } => {
                assert!((opacity - 0.5).abs() < 0.02, "mid-exit opacity {opacity}");
                assert!((offset_y + 2.0).abs() < 0.2, "mid-exit offset {offset_y}");
            }
            other => panic!("expected exit, got {other:?}"),
        }
        // Exit ends at 140 ms: the new page starts fully transparent, 6 px low.
        match clock.stage(1_140.0) {
            PageStage::Enter { opacity, offset_y } => {
                assert!(opacity < 0.01);
                assert!((offset_y - 6.0).abs() < 0.01);
            }
            other => panic!("expected enter, got {other:?}"),
        }
        match clock.stage(1_240.0) {
            PageStage::Enter { opacity, offset_y } => {
                assert!(opacity > 0.5, "enter front-loads: {opacity}");
                assert!(offset_y < 3.0);
            }
            other => panic!("expected enter, got {other:?}"),
        }
        assert_eq!(clock.stage(1_340.0), PageStage::Done);
    }

    #[test]
    fn taskbar_pill_ordering_helpers_keep_order_and_edges() {
        let ids = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        assert_eq!(taskbar_selected_toggle(&ids, "b"), ["a", "c"]);
        assert_eq!(taskbar_selected_toggle(&ids, "d"), ["a", "b", "c", "d"]);
        assert_eq!(taskbar_selected_move(&ids, "a", -1), None);
        assert_eq!(
            taskbar_selected_move(&ids, "a", 1),
            Some(vec!["b".to_owned(), "a".to_owned(), "c".to_owned()])
        );
        assert_eq!(taskbar_selected_move(&ids, "c", 1), None);
        assert_eq!(
            taskbar_selected_reorder(&ids, "a", "c", true),
            Some(vec!["b".to_owned(), "c".to_owned(), "a".to_owned()])
        );
        assert_eq!(
            taskbar_selected_reorder(&ids, "c", "a", false),
            Some(vec!["c".to_owned(), "a".to_owned(), "b".to_owned()])
        );
        assert_eq!(
            taskbar_selected_reorder(&ids, "a", "b", false),
            None,
            "drop in place is a no-op"
        );
        assert_eq!(taskbar_selected_reorder(&ids, "a", "a", true), None);
        assert_eq!(taskbar_selected_reorder(&ids, "a", "missing", true), None);
    }

    #[test]
    fn taskbar_device_entries_keep_online_and_order() {
        let statuses = [
            status("a", BatteryState::Ok, Some(80), None),
            status("sleep", BatteryState::Sleep, None, Some(30)),
            status("absent", BatteryState::Absent, None, Some(40)),
        ];
        let online = online_device_options(&statuses);
        let online_ids: Vec<&str> = online.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(online_ids, ["a", "sleep"]);

        let configured = [
            ("a".to_owned(), "配置 a".to_owned()),
            ("sleep".to_owned(), "配置 sleep".to_owned()),
            ("absent".to_owned(), "配置 absent".to_owned()),
        ];
        let devices = device_options_with_online(&configured, &statuses);
        assert_eq!(devices[0], ("a".to_owned(), "星岚 a 测试设备".to_owned(), true));
        assert!(devices[1].2);
        assert_eq!(
            devices[2],
            ("absent".to_owned(), "星岚 absent 测试设备".to_owned(), false)
        );

        let selected = [
            "sleep".to_owned(),
            "missing".to_owned(),
            "a".to_owned(),
            "absent".to_owned(),
        ];
        let entries = taskbar_selected_entries(&selected, &devices);
        let entry_ids: Vec<&str> = entries.iter().map(|(id, _, _)| id.as_str()).collect();
        assert_eq!(entry_ids, ["sleep", "missing", "a", "absent"]);
        assert_eq!(entries[0].1, "星岚 sleep 测试设备");
        assert!(entries[0].2);
        assert!(!entries[1].2, "不存在的已选项仍可见/可移除");
        assert!(!entries[3].2, "离线已选项保留在已选列表并标记离线");

        let chosen = ["a".to_owned()];
        let rest = taskbar_unselected_entries(&chosen, &devices);
        let rest_ids: Vec<&str> = rest.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(rest_ids, ["sleep"], "添加区只列在线且未选的设备");

        assert_eq!(taskbar_empty_text(&[]), "还没有添加设备");
        assert_eq!(taskbar_empty_text(&statuses), "暂无在线设备");
    }

    #[test]
    fn about_entry_links_and_version_are_release_ready() {
        assert_eq!(VXE_GITHUB_URL, "https://github.com/xuexinxs/VXE");
        assert_eq!(VXE_QQ_GROUP_URL, "https://qm.qq.com/q/IizqHLKTuY");
        assert_eq!(VXE_RELEASES_URL, "https://github.com/xuexinxs/VXE/releases");
        assert!(env!("VXE_VERSION").starts_with('v'));
        assert!(!ABOUT_DESCRIPTION.is_empty());
        assert!(GITHUB_MARK_PATH.starts_with("M165.9"));
        assert!(QQ_LOGO_SVG.contains("viewBox=\"-8.14 0 1024 1024\""));
        assert!(QQ_LOGO_SVG.contains("#FAAD08"));
    }
}
