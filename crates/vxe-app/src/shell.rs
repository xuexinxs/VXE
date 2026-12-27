use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Weak, mpsc::Receiver};
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, DisplayId, Entity, Pixels, TitlebarOptions,
    Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowKind as GpuiWindowKind, WindowOptions, point, px, size,
};
use image::RgbaImage;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use vxe_core::events::ThemeId;
use vxe_core::surface::{
    AnchorRule, EnterMotion, FocusPolicy, PhysicalSurface, SizeInputs, SurfaceId, WindowSpec,
    window_spec,
};
use vxe_core::taskbar::{TaskbarColor, TaskbarEffectKey, TaskbarMode, TaskbarStyle};
use vxe_core::tray_icon::IconStyle;
use vxe_win::hotkey::{self, HotkeyCombo, HotkeyEvent, HotkeyHandle};
use vxe_win::hwnd::Surface;
use vxe_win::sound;
use vxe_win::taskbar::{BrandIcon, TaskbarHandle, TaskbarUpdate};
use vxe_win::tray::{TrayHandle, TrayIconPayload, rect_looks_like_chevron};
use vxe_win::winutil;

use crate::services::refresh::{
    TrayKey, device_tray_entries, render_tray_device_icons, taskbar_is_light, tray_key,
};
use crate::state::{AppAction, AppState};
use crate::views::MainView;
use crate::views::surfaces::add::AddView;
use crate::views::surfaces::bg::BgEditorView;
use crate::views::surfaces::library::LibraryView;
use crate::views::surfaces::inspector::InspectorView;
use crate::views::surfaces::menu::MenuView;
use crate::views::surfaces::notification::NotificationView;
use crate::views::surfaces::panels::{PanelMode, PanelView};

/// 闲置多久卸载 GPU：托盘常驻优先内存（工作集回落到 ~6 MB），5 s 已覆盖误关闭后的
/// 快速重开；延长卸载等待只会抬高常驻内存，因此不做无条件延长。重开前的挂载由
/// 托盘悬停预热（`prewarming`）提前完成，避免把成本压在弹窗首帧上。
const GPU_IDLE: Duration = Duration::from_secs(5);

/// 内置壁纸：编译期嵌入，单 exe 自包含。
/// 自定义背景（`background.dat`）优先；「恢复默认」移除该文件后回落到这张。
const WALLPAPER_JPEG: &[u8] = include_bytes!("../../../src/assets/wallpaper.jpg");

/// Share the full-resolution built-in wallpaper across live views on the UI thread.
///
/// The cache owns no pixels, so the image is freed when the last view drops it.
/// Callers keep their own fallback when the asset cannot be decoded.
pub(crate) fn shared_wallpaper() -> Option<Arc<RgbaImage>> {
    thread_local! {
        static WALLPAPER: RefCell<Weak<RgbaImage>> = const { RefCell::new(Weak::new()) };
    }

    WALLPAPER.with(|cache| {
        let mut cached = cache.borrow_mut();
        if let Some(wallpaper) = cached.upgrade() {
            return Some(wallpaper);
        }

        match image::load_from_memory(WALLPAPER_JPEG) {
            Ok(image) => {
                let (width, height) = (image.width(), image.height());
                let wallpaper = Arc::new(image.to_rgba8());
                println!("[wallpaper] embedded builtin {width}x{height}");
                *cached = Arc::downgrade(&wallpaper);
                Some(wallpaper)
            }
            Err(error) => {
                println!("[wallpaper] embedded decode failed: {error}");
                None
            }
        }
    })
}


/// Root view hosted by one physical window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewKind {
    Main,
    Panel(PanelMode),
    Menu,
    Add,
    Library,
    Inspector,
    Bg,
    Notification,
}

impl ViewKind {
    /// Root view selected for a logical surface.
    pub fn for_surface(id: SurfaceId) -> Self {
        match id {
            SurfaceId::Main => ViewKind::Main,
            SurfaceId::Popup => ViewKind::Panel(PanelMode::Preview),
            SurfaceId::Tooltip => ViewKind::Panel(PanelMode::Hover),
            SurfaceId::Menu => ViewKind::Menu,
            SurfaceId::Add => ViewKind::Add,
            SurfaceId::Library => ViewKind::Library,
            SurfaceId::Inspector => ViewKind::Inspector,
            SurfaceId::Bg => ViewKind::Bg,
            SurfaceId::Alert => ViewKind::Notification,
        }
    }
}

/// Physical client placement of a window plus the DPI scale of its monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placement {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    dpi: f32,
    display_id: Option<DisplayId>,
}

impl Placement {
    /// Logical bounds handed to GPUI, derived from the physical placement so
    /// cold creation and later Win32 relayouts land on the same rectangle.
    fn logical_bounds(self) -> Bounds<Pixels> {
        let dpi = if self.dpi > 0.0 { self.dpi } else { 1.0 };
        let logical = |value: i32| px(value as f32 / dpi);
        Bounds::new(
            point(logical(self.x), logical(self.y)),
            size(logical(self.width), logical(self.height)),
        )
    }

    fn outer_rect(self, inset_w: i32, inset_h: i32) -> (i32, i32, i32, i32) {
        (self.x, self.y, self.width + inset_w, self.height + inset_h)
    }
}

fn centered_placement(width: f64, height: f64) -> Placement {
    let (screen_w, screen_h) = winutil::primary_screen_size();
    let work = winutil::monitor_and_work_area_for_point(screen_w / 2, screen_h / 2)
        .map(|(_, work)| work)
        .unwrap_or(winutil::Rect {
            left: 0,
            top: 0,
            right: screen_w,
            bottom: screen_h,
        });
    let (cx, cy) = (work.left + work.width() / 2, work.top + work.height() / 2);
    let dpi = winutil::scale_for_point(cx, cy);
    let factor = f64::from(dpi);
    let width_px = (width * factor).round().max(1.0) as i32;
    let height_px = (height * factor).round().max(1.0) as i32;
    // A window larger than the work area keeps its top-left corner visible
    // (matching `MainAnchor::placement`) instead of being centred off-screen.
    Placement {
        x: (work.left + (work.width() - width_px) / 2).max(work.left),
        y: (work.top + (work.height() - height_px) / 2).max(work.top),
        width: width_px,
        height: height_px,
        dpi,
        display_id: winutil::monitor_id_for_point(cx, cy).map(DisplayId::new),
    }
}

fn offset_placement(x: f32, y: f32, width: f64, height: f64) -> Placement {
    let (screen_w, screen_h) = winutil::primary_screen_size();
    let (work, dpi) =
        match winutil::monitor_and_work_area_for_point(screen_w / 2, screen_h / 2) {
            Some((_, work)) => {
                let (cx, cy) = (work.left + work.width() / 2, work.top + work.height() / 2);
                (work, winutil::scale_for_point(cx, cy))
            }
            None => (
                winutil::Rect {
                    left: 0,
                    top: 0,
                    right: screen_w,
                    bottom: screen_h,
                },
                1.0,
            ),
        };
    let factor = f64::from(dpi);
    let (cx, cy) = (work.left + work.width() / 2, work.top + work.height() / 2);
    Placement {
        x: (f64::from(x) * factor).round() as i32,
        y: (f64::from(y) * factor).round() as i32,
        width: (width * factor).round().max(1.0) as i32,
        height: (height * factor).round().max(1.0) as i32,
        dpi,
        display_id: winutil::monitor_id_for_point(cx, cy).map(DisplayId::new),
    }
}

struct Entry {
    id: SurfaceId,
    physical: PhysicalSurface,
    kind: ViewKind,
    spec: WindowSpec,
    handle: AnyWindowHandle,
    hwnd: isize,
    window_icons: Vec<(ThemeId, u32, vxe_win::window_icon::WindowIcons)>,
    /// Last `(theme, dpi)` actually sent to the taskbar icon; skips the 20 Hz
    /// re-apply when nothing changed.
    applied_icon: Option<(ThemeId, u32)>,
    hidden_at: Rc<Cell<Option<Instant>>>,
    first_frame_shown: Rc<Cell<bool>>,
    /// Row count used when the surface was sized (popup/tooltip preview).
    rows: usize,
    /// Logical client size the shell last placed programmatically; a stable
    /// different size in [`Shell::poll_resize`] means the user dragged the border.
    applied_client: (f64, f64),
    /// Logical client size last seen by [`Shell::poll_resize`].
    observed_client: (f64, f64),
    /// When `observed_client` last changed (resize save debounce).
    client_changed: Option<Instant>,
}

impl Entry {
    /// Record the client size a programmatic placement produced so the resize
    /// poll never mistakes it for a user drag.
    fn mark_placed(&mut self, surface: Surface) {
        let placed = logical_client_size(surface);
        self.applied_client = placed;
        self.observed_client = placed;
        self.client_changed = None;
    }

    fn sync_taskbar_icon(&mut self, theme: ThemeId) {
        if !self.spec.taskbar {
            return;
        }
        let dpi = Surface::from_raw(self.hwnd).dpi();
        if dpi == 0 {
            return;
        }
        if self.applied_icon == Some((theme, dpi))
            && self
                .window_icons
                .iter()
                .any(|(cached_theme, cached_dpi, _)| (*cached_theme, *cached_dpi) == (theme, dpi))
        {
            return;
        }
        if let Some((_, _, icons)) = self
            .window_icons
            .iter()
            .find(|(cached_theme, cached_dpi, _)| (*cached_theme, *cached_dpi) == (theme, dpi))
        {
            match vxe_win::window_icon::apply_window_icons(self.hwnd, icons) {
                Ok(()) => self.applied_icon = Some((theme, dpi)),
                Err(error) => eprintln!("[shell] cannot apply {:?} taskbar icon: {error}", self.id),
            }
            return;
        }
        match vxe_win::window_icon::load_window_icons(dpi, |side| {
            crate::views::assets::window_icon_rgba(theme, side)
        }) {
            Ok(icons) => {
                match vxe_win::window_icon::apply_window_icons(self.hwnd, &icons) {
                    Ok(()) => self.applied_icon = Some((theme, dpi)),
                    Err(error) => {
                        eprintln!("[shell] cannot set {:?} taskbar icon: {error}", self.id);
                    }
                }
                // Pre-create the opposite theme pair so toggling light/dark only
                // swaps cached HICONs instead of re-decoding PNGs on the toggle beat.
                let other = if theme.is_light() {
                    ThemeId::Dark
                } else {
                    ThemeId::Light
                };
                if !self
                    .window_icons
                    .iter()
                    .any(|(cached_theme, cached_dpi, _)| {
                        (*cached_theme, *cached_dpi) == (other, dpi)
                    })
                    && let Ok(other_icons) = vxe_win::window_icon::load_window_icons(dpi, |side| {
                        crate::views::assets::window_icon_rgba(other, side)
                    })
                {
                    self.window_icons.push((other, dpi, other_icons));
                }
                self.window_icons.push((theme, dpi, icons));
            }
            Err(error) => eprintln!("[shell] cannot set {:?} taskbar icon: {error}", self.id),
        }
    }
}

pub struct Shell {
    entries: Vec<Entry>,
    tray: Option<TrayHandle>,
    taskbar: Option<TaskbarHandle>,
    hotkey: Option<(HotkeyHandle, Receiver<HotkeyEvent>)>,
    state: Entity<AppState>,
    gpu_attached: bool,
    last_window_gone: Option<Instant>,
    /// Last tray icon key + tooltip applied, so unchanged refreshes skip GDI.
    tray_key: RefCell<Option<(TrayKey, String)>>,
    /// Last per-device tray payloads applied (device mode cache).
    tray_device_icons: RefCell<Option<Vec<TrayIconPayload>>>,
    /// Notification-area icon visibility currently applied to the tray thread.
    tray_visible: Cell<bool>,
    /// Last taskbar effect key + visibility pushed to the overlay.
    taskbar_key: RefCell<Option<(TaskbarEffectKey, bool)>>,
    /// 任务栏覆盖窗芯片悬停时的锚点矩形（屏幕物理像素）；`None` = 贴托盘图标。
    hover_chip: RefCell<Option<(i32, i32, i32, i32)>>,
    /// Pre-expansion Add window size while an Add-flow test window is open.
    diag_fit_restore: Option<(f64, f64)>,
}

impl Shell {
    pub fn new(
        tray: Option<TrayHandle>,
        taskbar: Option<TaskbarHandle>,
        state: Entity<AppState>,
        gpu_attached: bool,
    ) -> Self {
        Self {
            entries: Vec::new(),
            tray,
            taskbar,
            hotkey: None,
            state,
            gpu_attached,
            last_window_gone: None,
            tray_key: RefCell::new(None),
            tray_device_icons: RefCell::new(None),
            tray_visible: Cell::new(true),
            taskbar_key: RefCell::new(None),
            hover_chip: RefCell::new(None),
            diag_fit_restore: None,
        }
    }

    pub fn gpu_attached(&self) -> bool {
        self.gpu_attached
    }

    pub fn on_attached(&mut self) {
        self.gpu_attached = true;
        self.last_window_gone = None;
    }

    pub fn on_detached(&mut self, cx: &App) {
        self.gpu_attached = false;
        self.state.read(cx).release_saved_background();
        crate::views::assets::release_rasters();
        crate::services::vertical_text::release_caches();
        // Hand idle pages back to the OS so the tray process reflects its live
        // set rather than the peak of the last window session.
        unsafe extern "system" {
            fn SetProcessWorkingSetSize(process: isize, min: usize, max: usize) -> i32;
        }
        unsafe {
            SetProcessWorkingSetSize(-1, usize::MAX, usize::MAX);
        }
        println!("[shell] gpu detached (headless)");
    }

    /// Raw main HWND plus its current visibility (theme reveal target).
    pub fn surface_handle(&self, id: SurfaceId) -> Option<(isize, bool)> {
        let entry = self.entries.iter().find(|entry| entry.id == id)?;
        Some((entry.hwnd, Surface::from_raw(entry.hwnd).is_visible()))
    }

    /// Refresh the icons of all taskbar windows for the current theme and their own DPI.
    pub fn sync_taskbar_icons(&mut self, theme: ThemeId) {
        sync_taskbar_icons(&mut self.entries, theme);
    }

    /// The main view entity (theme pre-bake / reveal orchestration).
    pub fn main_view(&self, cx: &App) -> Option<Entity<MainView>> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == SurfaceId::Main)?;
        let handle = entry.handle.downcast::<MainView>()?;
        handle.entity(cx).ok()
    }

    /// Theme currently baked by the main view (the reveal paint gate).
    pub fn main_baked_theme(&self, cx: &App) -> Option<ThemeId> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == SurfaceId::Main)?;
        let handle = entry.handle.downcast::<MainView>()?;
        handle.read(cx).ok().and_then(|view| view.baked_theme())
    }

    /// Send a rasterized 64×64 RGBA frame to the tray thread.
    pub fn set_tray_icon(&self, rgba: &[u8]) -> bool {
        self.tray.as_ref().is_some_and(|tray| tray.set_icon(rgba))
    }

    /// Replace the tray hover text (`NIF_TIP`).
    pub fn set_tray_tooltip(&self, text: &str) -> bool {
        self.tray
            .as_ref()
            .is_some_and(|tray| tray.set_tooltip(text))
    }

    /// Recompute the tray icon + tooltip from the current statuses and settings.
    ///
    /// The icon comes from the core rasterizer with the 5% level bucket and the
    /// configured good/warn tiers; a neutral blue icon means no readable device.
    /// Unchanged keys skip the GDI round-trip. Returns `true` when a tray command
    /// was applied.
    pub fn refresh_tray(&self, state: &AppState) -> bool {
        let visible = state.store.tray_taskbar_mode() != "taskbar";
        let mut acted = false;
        if self.tray_visible.get() != visible {
            if let Some(tray) = &self.tray {
                tray.set_visible(visible);
            }
            self.tray_visible.set(visible);
            acted = true;
        }
        if !visible {
            // 隐藏时清缓存，恢复显示后强制重推当前 icon/tip。
            let had_key = self.tray_key.borrow_mut().take().is_some();
            let had_devices = self.tray_device_icons.borrow_mut().take().is_some();
            return acted || had_key || had_devices;
        }
        if state.store.tray_icon_style() == "device" {
            // The single-icon cache must not short-circuit after returning
            // from device mode.
            *self.tray_key.borrow_mut() = None;
            let entries = device_tray_entries(
                &state.devices,
                &state.statuses,
                state.store.tray_device_count(),
            );
            let warn = state.store.warn_level().clamp(0, 100) as u8;
            let payloads = render_tray_device_icons(&entries, taskbar_is_light(), warn);
            if self.tray_device_icons.borrow().as_ref() == Some(&payloads) {
                return acted;
            }
            let ok = self
                .tray
                .as_ref()
                .is_some_and(|tray| tray.set_icons(&payloads));
            if ok {
                println!(
                    "[shell] tray device icons={} visible={}",
                    payloads.len(),
                    payloads.iter().filter(|icon| icon.visible).count()
                );
                *self.tray_device_icons.borrow_mut() = Some(payloads);
                acted = true;
            }
            return ok || acted;
        }
        if self.tray_device_icons.borrow().is_some() {
            *self.tray_device_icons.borrow_mut() = None;
            *self.tray_key.borrow_mut() = None;
        }
        let (key, tooltip) = tray_key(&state.store, &state.statuses);
        let (icon_changed, tip_changed) = match self.tray_key.borrow().as_ref() {
            Some((cached, cached_tip)) => (*cached != key, cached_tip != &tooltip),
            None => (true, true),
        };
        if !icon_changed && !tip_changed {
            return acted;
        }
        let icon_ok = !icon_changed || self.set_tray_icon(&key.icon());
        let tip_ok = !tip_changed || self.set_tray_tooltip(&tooltip);
        println!(
            "[shell] tray style={} level={} neutral={} icon={} tooltip={}",
            key.style.as_str(),
            key.level,
            key.neutral,
            icon_ok,
            tooltip
        );
        let ok = icon_ok && tip_ok;
        if ok {
            // Only remember a successful apply; a failed NIM_MODIFY must be
            // retried on the next refresh instead of being cached as done.
            *self.tray_key.borrow_mut() = Some((key, tooltip));
            acted = true;
        }
        ok || acted
    }

    /// Recompute the taskbar battery effect from settings, statuses, theme and
    /// taskbar DPI. Unchanged [`TaskbarEffectKey`] + visibility skips the push.
    pub fn refresh_taskbar_effect(&self, state: &AppState) {
        let Some(taskbar) = &self.taskbar else {
            return;
        };
        let mode = TaskbarMode::parse(state.store.tray_taskbar_mode());
        let style = TaskbarStyle::parse(state.store.taskbar_style());
        let color = TaskbarColor::parse(state.store.taskbar_color());
        let items = if mode == TaskbarMode::Tray {
            Vec::new()
        } else {
            vxe_core::taskbar::effect_items(&state.store, &state.statuses)
        };
        let selected_empty = state.store.taskbar_device_mode() == "selected" && items.is_empty();
        let visible = mode != TaskbarMode::Tray && !selected_empty;
        let empty = visible && items.is_empty();
        let (scale, scale_percent) = if visible {
            let scale = taskbar_scale();
            (
                scale,
                (scale * 100.0).round().clamp(10.0, 1000.0) as u32,
            )
        } else {
            (1.0, 100)
        };
        let offset = state.store.taskbar_offset();
        let good = state.store.good_level().clamp(0, 100) as u8;
        let warn = state.store.warn_level().clamp(0, 100) as u8;
        let key = TaskbarEffectKey {
            style,
            color,
            good,
            warn,
            scale_percent,
            items: items.clone(),
            empty,
            offset,
        };
        let signature = (key, visible);
        if self.taskbar_key.borrow().as_ref() == Some(&signature) {
            return;
        }
        let brand = if empty {
            taskbar_brand(scale)
        } else {
            None
        };
        let update = TaskbarUpdate {
            visible,
            empty,
            style,
            color,
            scale_percent,
            offset,
            good,
            warn,
            items,
            brand,
        };
        if taskbar.set_update(update) {
            *self.taskbar_key.borrow_mut() = Some(signature);
        }
    }

    /// Destroy the taskbar overlay before the app exits.
    pub fn shutdown_taskbar(&mut self) {
        if let Some(handle) = self.taskbar.take() {
            handle.shutdown();
        }
    }

    /// Show the low-battery capsule (Step 7C).
    ///
    /// A hidden capsule still hosts the previous [`NotificationView`], whose
    /// 5850 ms timeline has already settled; dropping it before reopening gives
    /// the next queued payload a fresh animation. A visible capsule is reused.
    pub fn show_alert(&mut self, cx: &mut App) {
        let stale = self
            .entries
            .iter()
            .position(|entry| entry.id == SurfaceId::Alert && entry.hidden_at.get().is_some());
        if let Some(index) = stale {
            let entry = self.entries.remove(index);
            println!("[shell] dropped stale alert hwnd=0x{:X}", entry.hwnd);
            let _ = entry
                .handle
                .update(cx, |_, window, _| window.remove_window());
        }
        self.open(cx, SurfaceId::Alert, 1, None);
    }

    /// First-frame signal of the alert capsule: `Some(true)` = painted and
    /// visible, `Some(false)` = window still opening, `None` = no alert window.
    pub fn alert_first_frame(&self) -> Option<bool> {
        self.entries
            .iter()
            .find(|entry| entry.id == SurfaceId::Alert)
            .map(|entry| {
                entry.first_frame_shown.get() && Surface::from_raw(entry.hwnd).is_visible()
            })
    }

    /// Hide the capsule once its 5850 ms display window ends.
    ///
    /// The window is destroyed instead of parked hidden: the alert spec disables
    /// the 5 s reaper, and a lingering hidden window would also keep the GPU
    /// attached. The next queued payload then gets a fresh
    /// [`NotificationView`] timeline.
    pub fn hide_alert(&mut self, cx: &mut App) {
        self.hide(SurfaceId::Alert);
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == SurfaceId::Alert)
        {
            let entry = self.entries.remove(index);
            println!("[shell] closed alert hwnd=0x{:X}", entry.hwnd);
            let _ = entry
                .handle
                .update(cx, |_, window, _| window.remove_window());
        }
    }

    /// Start the tray low-battery blink with the configured icon style.
    pub fn blink_tray(&self, seconds: u32, style: IconStyle) -> bool {
        self.tray
            .as_ref()
            .is_some_and(|tray| tray.blink_with_style(seconds, style))
    }

    /// Enter interactive alert positioning: the capsule becomes focusable and
    /// click-through is disabled until the caller commits / cancels.
    pub fn enter_alert_position(&mut self, _cx: &mut App) {
        let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.id == SurfaceId::Alert)
        else {
            println!("[alert] position mode: no alert window");
            return;
        };
        let surface = Surface::from_raw(entry.hwnd);
        surface.set_no_activate(false);
        surface.set_click_through(false);
        surface.show(true);
        println!("[alert] position mode on hwnd=0x{:X}", entry.hwnd);
    }

    /// Move the alert window by a physical-pixel delta (keyboard positioning).
    pub fn alert_move_by(&mut self, dx: i32, dy: i32) {
        let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.id == SurfaceId::Alert)
        else {
            return;
        };
        let surface = Surface::from_raw(entry.hwnd);
        if let Some(rect) = surface.outer_rect() {
            surface.move_resize(
                rect.left + dx,
                rect.top + dy,
                rect.right - rect.left,
                rect.bottom - rect.top,
            );
        }
    }

    /// Persist the current alert centre (physical px) and close the capsule.
    pub fn save_alert_position(&mut self, cx: &mut App) {
        if let Some((left, top, right, bottom)) = self.surface_rect(SurfaceId::Alert) {
            let center = ((left + right) / 2, (top + bottom) / 2);
            self.state.update(cx, |app, _| {
                let _ = app
                    .store
                    .set("alert_pos", serde_json::json!([center.0, center.1]));
            });
            println!("[alert] position saved {center:?}");
        }
        self.hide_alert(cx);
    }

    /// Close the capsule without saving the current position.
    pub fn cancel_alert_position(&mut self, cx: &mut App) {
        println!("[alert] position cancelled");
        self.hide_alert(cx);
    }

    /// Play the configured alert sound (external `sound/` first, embedded wav fallback).
    pub fn play_alert_sound(&self, requested: &str) -> bool {
        sound::play_requested(&alert_sound_dirs(), requested)
    }

    /// Rebind the global hotkey to `accelerator`; keeps the old one on conflict.
    pub fn rebind_hotkey(&mut self, accelerator: &str) -> bool {
        let Some(combo) = HotkeyCombo::parse(accelerator) else {
            return false;
        };
        if let Some((handle, _)) = &self.hotkey {
            return handle.rebind(combo);
        }
        match hotkey::start(combo) {
            Ok(binding) => {
                self.hotkey = Some(binding);
                true
            }
            Err(error) => {
                eprintln!("[shell] hotkey registration failed: {error}");
                false
            }
        }
    }

    pub fn release_hotkey(&mut self) {
        if let Some((handle, _)) = self.hotkey.take() {
            handle.shutdown();
        }
    }

    pub fn take_hotkey_event(&self) -> bool {
        self.hotkey
            .as_ref()
            .is_some_and(|(_, rx)| rx.try_recv().is_ok())
    }

    /// Show or create a surface. `position` overrides anchoring (debug grids).
    ///
    /// `Main` hosts [`MainView`], the overlay / menu / add / inspector / bg
    /// surfaces host their Step 6 views, and the alert surface hosts the
    /// low-battery notification capsule. Reusing a physical surface whose GPUI
    /// window was destroyed (e.g. the header close button) transparently creates
    /// a fresh one.
    pub fn open(&mut self, cx: &mut App, id: SurfaceId, rows: usize, position: Option<(f32, f32)>) {
        self.open_surface(cx, id, rows, position, None);
    }

    pub fn open_trigger(&mut self, cx: &mut App, key: String) {
        let id = match crate::fluid::Capsule::from_key(&key) {
            crate::fluid::Capsule::Library => SurfaceId::Library,
            crate::fluid::Capsule::Background => SurfaceId::Bg,
            crate::fluid::Capsule::Inspector => {
                let Some(device) = key.strip_prefix("cfg-") else {
                    return;
                };
                if !self
                    .state
                    .update(cx, |app, cx| app.select_inspector(device, cx))
                {
                    return;
                }
                SurfaceId::Inspector
            }
            _ => SurfaceId::Add,
        };
        cx.default_global::<crate::fluid::Triggers>().pending = Some(key);
        self.open(cx, id, 1, None);
    }

    /// 打开（或更新）悬停卡。`anchor` 为触发悬停的托盘图标或任务栏芯片矩形；
    /// `device` 为 `Some(id)` 时卡片只显示该设备（任务栏芯片悬停），`None` 显示全部。
    pub fn open_hover(
        &mut self,
        cx: &mut App,
        rows: usize,
        anchor: (i32, i32, i32, i32),
        device: Option<&str>,
    ) {
        let chip = device.map(|_| anchor);
        let chip_changed = *self.hover_chip.borrow() != chip;
        *self.hover_chip.borrow_mut() = chip;
        let device = device.map(str::to_owned);
        let device_changed = self.state.update(cx, |app, cx| {
            if app.hover_device == device {
                return false;
            }
            app.hover_device = device;
            cx.notify();
            true
        });
        let visible = self.surface_visible(SurfaceId::Tooltip)
            && !self.state.read(cx).window_is_leaving(SurfaceId::Tooltip);
        if visible {
            if chip_changed || device_changed {
                self.resize_surface(cx, SurfaceId::Tooltip, Some(rows));
            }
            return;
        }
        self.open_surface(cx, SurfaceId::Tooltip, rows, None, Some(anchor));
    }

    /// 悬停卡完全关闭后清除芯片锚点（下次托盘悬停回落贴托盘图标）。
    pub fn clear_hover_anchor(&mut self) {
        *self.hover_chip.borrow_mut() = None;
    }

    pub fn flight(&self, cx: &App, id: SurfaceId, closing: bool) -> Option<crate::fluid::Flight> {
        if !crate::fluid::panel(id) || cx.reduce_motion() {
            return None;
        }
        let entry = self.entries.iter().find(|e| e.id == id)?;
        let motion = self.state.read(cx).window_motion.get(&id);
        let source = || {
            let triggers = cx.try_global::<crate::fluid::Triggers>()?;
            let key = triggers.active.get(&id)?;
            let b = triggers.source(id)?;
            if crate::fluid::trigger_surface(key) == SurfaceId::Add {
                let entry = self.entries.iter().find(|entry| {
                    entry.id == SurfaceId::Add && entry.hidden_at.get().is_none()
                })?;
                let surface = Surface::from_raw(entry.hwnd);
                if !surface.is_visible() || surface.is_minimized() {
                    return None;
                }
                // 与主窗同约定：用 outer 原点折算（飞行窗内容的 client 偏移会补回对齐）。
                let rect = surface.outer_rect()?;
                return Some(trigger_source_rect(
                    (rect.left, rect.top),
                    surface.scale_factor(),
                    b,
                ));
            }
            let main = self.beside_main_anchor(0)?;
            Some(trigger_source_rect(
                (main.main.left, main.main.top),
                main.dpi,
                b,
            ))
        };
        if closing
            && let Some(m) = motion
            && let Some(mut f) = m.flight
        {
            if m.kind == crate::state::WindowMotionKind::Settled {
                let rect = Surface::from_raw(entry.hwnd).outer_rect()?;
                f = f.return_from([rect.left, rect.top], source()?);
            }
            f.spring = m.sample()?.spring;
            return Some(f);
        }
        let source = source()?;
        let surface = Surface::from_raw(entry.hwnd);
        let rect = surface.outer_rect()?;
        let (iw, ih) = surface.frame_inset()?;
        let panel = [
            rect.left as f32,
            rect.top as f32,
            (rect.right - rect.left - iw) as f32,
            (rect.bottom - rect.top - ih) as f32,
        ];
        if panel[2] < source[2] || panel[3] < source[3] {
            return None;
        }
        Some(crate::fluid::Flight {
            capsule: crate::fluid::Capsule::from_key(
                cx.global::<crate::fluid::Triggers>().active.get(&id)?,
            ),
            hwnd: entry.hwnd,
            retained_canvas: None,
            source,
            panel,
            radius: if id == SurfaceId::Inspector {
                source[3] * 0.3
            } else {
                source[3] / 2.
            },
            spring: if closing {
                crate::fluid::Spring::open()
            } else {
                Default::default()
            },
        })
    }

    fn open_surface(
        &mut self,
        cx: &mut App,
        id: SurfaceId,
        rows: usize,
        position: Option<(f32, f32)>,
        hover_anchor: Option<(i32, i32, i32, i32)>,
    ) {
        let spec = window_spec(id);
        let kind = ViewKind::for_surface(id);
        let state = self.state.clone();
        let app = state.read(cx);
        let store = &app.store;
        let activate = spec.focus == FocusPolicy::Always
            || (spec.focus == FocusPolicy::UnlessHold && app.scale_preview != Some(id));
        let scale = scale_for_surface(
            id,
            app.ui_scale() as f64,
            store.popup_scale(),
            store.tip_scale(),
            store.alert_scale(),
        )
        .unwrap_or(1.0);
        let minimal = crate::views::minimal_style::is_minimal(store);
        let saved = if spec.is_normal() {
            store.window_size(id.api_label())
        } else {
            None
        };
        let ui_scale = f64::from(app.ui_scale());
        let (width, height) = self.resolved_surface_size(
            spec,
            SizeInputs::new(rows, scale).with_minimal(minimal),
            ui_scale,
            saved,
        );
        let held = app.scale_preview == Some(id);

        let main_anchor = match (position, spec.anchor) {
            (None, AnchorRule::BesideMain { gap }) => self.beside_main_anchor(gap.round() as i32),
            (None, AnchorRule::Center) if matches!(id, SurfaceId::Add | SurfaceId::Library) => {
                self.beside_main_anchor(0)
            }
            _ => None,
        };
        let placement =
            self.initial_placement(cx, spec, width, height, position, held);
        let bounds = main_anchor.map_or_else(
            || placement.logical_bounds(),
            |anchor| {
                let (x, y, w, h) = anchor.placement(width, height, (0, 0));
                let logical = |value: i32| px(value as f32 / anchor.dpi);
                Bounds::new(point(logical(x), logical(y)), size(logical(w), logical(h)))
            },
        );
        if crate::fluid::panel(id) {
            let triggers = cx.default_global::<crate::fluid::Triggers>();
            let key = triggers.pending.take();
            if self.surface_visible(id)
                && !state.read(cx).window_is_leaving(id)
                && let Some(entry) = self.entries.iter().find(|e| e.id == id)
            {
                Surface::from_raw(entry.hwnd).show(activate);
                return;
            }
            let triggers = cx.default_global::<crate::fluid::Triggers>();
            triggers.release(id);
            if let Some(key) = key
                && !cx.reduce_motion()
            {
                let triggers = cx.default_global::<crate::fluid::Triggers>();
                triggers.active.insert(id, key);
            }
        }
        let existing = self
            .entries
            .iter()
            .position(|entry| entry.physical == spec.physical);
        if let Some(index) = existing {
            let alive = self.entries[index].handle.update(cx, |_, _, _| ()).is_ok();
            if alive {
                let entry = &mut self.entries[index];
                // A cold window whose show was cancelled may not have painted
                // the current enter frame. Recreate it rather than reusing its gate.
                let cancelled_cold_open = !entry.first_frame_shown.get()
                    && (entry.hidden_at.get().is_some() || state.read(cx).window_is_leaving(id));
                if entry.kind == kind && !cancelled_cold_open && !crate::fluid::panel(id) {
                    entry.hidden_at.set(None);
                    entry.id = id;
                    let surface = Surface::from_raw(entry.hwnd);

                    if matches!(spec.anchor, AnchorRule::Tray { .. }) {
                        let (inset_w, inset_h) = surface.frame_inset().unwrap_or((0, 0));
                        let (x, y, w, h) = placement.outer_rect(inset_w, inset_h);
                        surface.move_resize(x, y, w, h);
                        let _ = entry
                            .handle
                            .update(cx, |_, window, cx| window.bounds_changed(cx));
                        entry.rows = rows;
                    }
                    let show_start = Instant::now();
                    // Reused windows already contain a painted frame: replay the
                    // enter immediately. The alert capsule has no window-level
                    // motion (its 5850 ms pill timeline owns the entry).
                    if entry.first_frame_shown.get() && spec.enter == EnterMotion::Window {
                        let animate = should_enter(spec, cx.reduce_motion());
                        state.update(cx, |app, cx| {
                            if animate {
                                app.begin_window_enter(id);
                                if let Some(motion) = app.window_motion.get_mut(&id) {
                                    motion.window = Some(entry.handle);
                                }
                            } else {
                                app.clear_window_motion(id);
                            }
                            cx.notify();
                        });
                        if animate {
                            crate::services::window_motion::start_ticker(cx, &state);
                        }
                    }
                    entry.sync_taskbar_icon(state.read(cx).theme);
                    surface.show(activate);
                    println!(
                        "[shell] shown {:?} hwnd=0x{:X} show_ms={:.1}",
                        id,
                        entry.hwnd,
                        show_start.elapsed().as_secs_f64() * 1000.0
                    );
                    return;
                }
            }
            let stale = self.entries.remove(index);
            if alive {
                let _ = stale
                    .handle
                    .update(cx, |_, window, _| window.remove_window());
            }
            println!(
                "[shell] dropped stale {:?} hwnd=0x{:X} (alive={alive})",
                stale.id, stale.hwnd
            );
        }

        let create_start = Instant::now();
        let animate = should_enter(spec, cx.reduce_motion());
        let enter_gate = state.update(cx, |app, _| {
            if matches!(id, SurfaceId::Tooltip | SurfaceId::Popup) {
                app.clear_window_motion(SurfaceId::Tooltip);
                app.clear_window_motion(SurfaceId::Popup);
            }
            if animate {
                Some(app.prepare_window_enter(id))
            } else {
                app.clear_window_motion(id);
                None
            }
        });
        // Keep the native window hidden while GPUI builds its root view.
        let hwnd_cell = Rc::new(Cell::new(0isize));
        let ready = Rc::new(Cell::new(false));
        let display_id = main_anchor
            .map(|anchor| anchor.display_id)
            .or(placement.display_id);
        let expected_viewport = Rc::new(Cell::new((
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        )));
        let handle = open_root(
            cx,
            spec,
            kind,
            creation_bounds(bounds),
            display_id,
            hwnd_cell.clone(),
            ready.clone(),
            state.clone(),
            rows,
            expected_viewport.clone(),
        );
        if id == SurfaceId::Main || id == SurfaceId::Alert || crate::fluid::panel(id) {
            // Let GPUI release native resources before the HWND is destroyed.
            // Taskbar-close on the tool popups (Add / Inspector / Bg) closes
            // directly instead of playing the retract motion.
            let direct = crate::fluid::panel(id);
            let _ = handle.update(cx, |_, window, cx| {
                window.on_window_should_close(cx, move |_, _| {
                    if direct {
                        crate::state::send_global_action(AppAction::CloseNow(id));
                    } else {
                        crate::state::send_global_action(AppAction::Hide(id));
                    }
                    false
                });
            });
        }
        let hwnd = hwnd_cell.get();
        assert_ne!(hwnd, 0, "GPUI window has no Win32 handle");
        let surface = Surface::from_raw(hwnd);
        surface.hide_shape();
        // Strip any native edge styles before measuring the inset. GPUI owns
        // the visible outline, including the Tooltip's separate arrow; the four
        // Normal windows keep WS_THICKFRAME for native resize borders.
        if spec.is_normal() {
            surface.remove_standard_frame_resizable();
            if let Some((min_w, min_h)) = min_surface_size(id, ui_scale) {
                surface.install_resize_frame((min_w as f32, min_h as f32), RESIZE_HIT_INSET);
            }
        } else {
            surface.remove_standard_frame();
        }
        surface.set_no_activate(spec.no_activate);
        surface.set_click_through(spec.click_through);
        surface.set_topmost(spec.topmost());
        // Keep the design client size: raw SetWindowPos takes outer pixels, so add the
        // measured non-client inset (GPUI border offset) instead of shrinking the client.
        let (inset_w, inset_h) = surface.frame_inset().unwrap_or((0, 0));
        println!(
            "[shell] created {:?} kind={kind:?} hwnd=0x{:X} ex=0x{:X} open_ms={:.1} (gated)",
            id,
            hwnd,
            surface.ex_style(),
            create_start.elapsed().as_secs_f64() * 1000.0
        );
        let hidden_at = Rc::new(Cell::new(None));
        let first_frame_shown = Rc::new(Cell::new(false));
        let mut entry = Entry {
            id,
            physical: spec.physical,
            kind,
            spec,
            handle,
            hwnd,
            window_icons: Vec::new(),
            applied_icon: None,
            hidden_at: hidden_at.clone(),
            first_frame_shown: first_frame_shown.clone(),
            rows,
            applied_client: (0.0, 0.0),
            observed_client: (0.0, 0.0),
            client_changed: None,
        };
        let (x, y, w, h) = if let Some(anchor) = main_anchor {
            let (x, y, w, h) = anchor.placement(width, height, (inset_w, inset_h));
            (x, y, w + inset_w, h + inset_h)
        } else {
            placement.outer_rect(inset_w, inset_h)
        };
        surface.sync_resize(x, y, w, h);
        // The OS may clamp to the minimum track size by a couple of pixels;
        // record the actual logical client size for the main-view render gate.
        let placed_client = logical_client_size(surface);
        expected_viewport.set((placed_client.0 as f32, placed_client.1 as f32));
        // WM_SIZE may run while GPUI's App is already borrowed.
        let _ = handle.update(cx, |_, window, cx| window.bounds_changed(cx));
        entry.mark_placed(surface);
        // The final placement determines DPI. Set icons before the taskbar sees the window.
        entry.sync_taskbar_icon(state.read(cx).theme);
        self.entries.push(entry);
        let mut reveal_key = None;
        if animate {
            let flight = self.flight(cx, id, false);
            if crate::fluid::panel(id) {
                // Keep the source visible while the new HWND is clipped for its first paint.
                reveal_key = cx
                    .default_global::<crate::fluid::Triggers>()
                    .active
                    .remove(&id)
                    .filter(|_| flight.is_some());
            }
            if let Some(f) = flight {
                let _ = handle.update(cx, |_, window, cx| {
                    f.set_bounds(f.canvas(), window, cx);
                    vxe_win::hwnd::Surface::from_raw(f.hwnd).thumbnail_clip(f.panel_clip());
                });
            }
            state.update(cx, |app, _| {
                if let Some(entry) = app.window_motion.get_mut(&id) {
                    entry.window = Some(handle);
                    entry.flight = flight;
                }
            });
        }
        self.last_window_gone = None;
        surface.show(activate);
        // A clipped window may not receive a desktop-initiated paint, even if
        // activation was requested. Wake the first draw without changing focus.
        surface.invalidate();
        state.update(cx, |_, cx| cx.notify());
        cx.spawn(async move |cx| {
            if id != SurfaceId::Main {
                let ready = ready.clone();
                cx.update(|cx| {
                    let _ = handle.update(cx, |_, window, _| {
                        window.on_next_frame(move |window, _| {
                            window.on_next_frame(move |_, _| ready.set(true));
                        });
                        window.refresh();
                    });
                });
            }
            let deadline = Instant::now() + Duration::from_millis(3000);
            while !ready.get() && Instant::now() < deadline {
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
            }
            cx.update(|cx| {
                // A closed/replaced GPUI window must not act on its old HWND
                // or touch a newer window's motion generation.
                if handle.update(cx, |_, _, _| ()).is_err() {
                    crate::services::window_motion::cancel_prepared_enter(
                        cx, &state, id, enter_gate,
                    );
                    return;
                }
                if !ready.get() {
                    eprintln!("[shell] {id:?} render readiness timed out");
                    surface.hide();
                    hidden_at.set(Some(Instant::now()));
                    crate::services::window_motion::cancel_prepared_enter(
                        cx, &state, id, enter_gate,
                    );
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                    return;
                }
                if let Some(rect) = hover_anchor
                    && state.read(cx).scale_preview != Some(id)
                    && !qa_tray_hover()
                    && !winutil::cursor_pos().is_some_and(|pos| point_in_rect(rect, pos))
                {
                    surface.hide();
                    hidden_at.set(Some(Instant::now()));
                }
                if hidden_at.get().is_some() || state.read(cx).window_is_leaving(id) {
                    crate::services::window_motion::cancel_prepared_enter(
                        cx, &state, id, enter_gate,
                    );
                    return;
                }

                // The prepared frame is already painted. Drop the clip and
                // start its clock without a second show/activation call.
                surface.clear_shape();
                if let Some(key) = reveal_key
                    && !cx.reduce_motion()
                {
                    cx.default_global::<crate::fluid::Triggers>()
                        .active
                        .insert(id, key);
                }
                first_frame_shown.set(true);
                crate::services::window_motion::release_prepared_enter(cx, &state, id, enter_gate);
                println!(
                    "[shell] {id:?} revealed (+{:.1} ms)",
                    create_start.elapsed().as_secs_f64() * 1000.0
                );
            });
        })
        .detach();
    }

    /// Whether a logical surface is currently visible (not hidden / reaped).
    pub fn surface_visible(&self, id: SurfaceId) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.id == id && entry.hidden_at.get().is_none())
    }

    pub fn popup_focused(&self) -> Option<bool> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == SurfaceId::Popup && entry.hidden_at.get().is_none())?;
        if !entry.first_frame_shown.get() || !Surface::from_raw(entry.hwnd).is_visible() {
            return None;
        }
        // SAFETY: GetForegroundWindow takes no arguments and the HWND is only compared.
        let foreground = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        Some(foreground.0 as isize == entry.hwnd)
    }

    /// Outer screen rect of a visible surface (physical pixels).
    pub fn motion_window(&self, id: SurfaceId) -> Option<AnyWindowHandle> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.handle)
    }

    pub fn surface_rect(&self, id: SurfaceId) -> Option<(i32, i32, i32, i32)> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == id && entry.hidden_at.get().is_none())?;
        let rect = Surface::from_raw(entry.hwnd).outer_rect()?;
        Some((rect.left, rect.top, rect.right, rect.bottom))
    }

    pub fn relayout_surface(&mut self, cx: &mut App, id: SurfaceId) {
        self.resize_surface(cx, id, None);
    }

    pub fn refresh_tray_card_sizes(
        &mut self,
        cx: &mut App,
        popup_rows: usize,
        tooltip_rows: usize,
    ) {
        for (id, rows) in [
            (SurfaceId::Popup, popup_rows),
            (SurfaceId::Tooltip, tooltip_rows),
        ] {
            self.resize_surface(cx, id, Some(rows));
        }
    }

    fn resize_surface(&mut self, cx: &mut App, id: SurfaceId, rows: Option<usize>) {
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == id && entry.hidden_at.get().is_none())
        else {
            return;
        };
        let app = self.state.read(cx);
        let store = &app.store;
        let entry = &self.entries[index];
        let ui_scale = f64::from(app.ui_scale());
        let scale = match scale_for_surface(
            id,
            ui_scale,
            store.popup_scale(),
            store.tip_scale(),
            store.alert_scale(),
        ) {
            Some(scale) => scale,
            // Editor windows have fixed logical sizes; they still relayout so
            // saved-size resets and DPI changes land on the default geometry.
            None if entry.spec.is_normal() => 1.0,
            None => return,
        };
        let row_count = rows.unwrap_or(entry.rows);
        let minimal = crate::views::minimal_style::is_minimal(store);
        let saved = if entry.spec.is_normal() {
            store.window_size(id.api_label())
        } else {
            None
        };
        let (width, height) = self.resolved_surface_size(
            entry.spec,
            SizeInputs::new(row_count, scale).with_minimal(minimal),
            ui_scale,
            saved,
        );
        self.entries[index].rows = row_count;
        self.apply_surface_size(cx, id, width, height);
    }

    /// Move/resize a surface to `(width, height)` logical px, keeping its centre
    /// and clamping it to the monitor work area.
    fn apply_surface_size(&mut self, cx: &mut App, id: SurfaceId, width: f64, height: f64) {
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == id && entry.hidden_at.get().is_none())
        else {
            return;
        };
        let app = self.state.read(cx);
        let ui_scale = f64::from(app.ui_scale());
        let tray = self
            .tray_placement(
                self.entries[index].spec,
                width,
                height,
                app.scale_preview == Some(id),
            )
            .map(|placement| (placement.x, placement.y, placement.width, placement.height));
        let entry = &mut self.entries[index];
        let surface = Surface::from_raw(entry.hwnd);
        if entry.spec.is_normal()
            && let Some((min_w, min_h)) = min_surface_size(id, ui_scale)
        {
            surface.set_min_logical_size((min_w as f32, min_h as f32));
        }
        if let Some(rect) = surface.outer_rect() {
            let (inset_w, inset_h) = surface.frame_inset().unwrap_or((0, 0));
            let dpi = f64::from(surface.scale_factor());
            if let Some((x, y, w, h)) = tray {
                if (x, y, w + inset_w, h + inset_h)
                    != (rect.left, rect.top, rect.width(), rect.height())
                {
                    surface.move_resize(x, y, w + inset_w, h + inset_h);
                    let _ = entry
                        .handle
                        .update(cx, |_, window, cx| window.bounds_changed(cx));
                }
                entry.mark_placed(surface);
                return;
            }
            let w = (width * dpi).round() as i32 + inset_w;
            let h = (height * dpi).round() as i32 + inset_h;
            if (w, h) == (rect.width(), rect.height()) {
                entry.mark_placed(surface);
                return;
            }
            let (x, y, _, _) =
                centered_resize((rect.left, rect.top, rect.right, rect.bottom), w, h);
            let (center_x, center_y) =
                ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
            let (x, y) = winutil::monitor_and_work_area_for_point(center_x, center_y).map_or(
                (x, y),
                |(_, work)| {
                    (
                        x.clamp(work.left, (work.right - w).max(work.left)),
                        y.clamp(work.top, (work.bottom - h).max(work.top)),
                    )
                },
            );
            surface.move_resize(x, y, w, h);
            let _ = entry
                .handle
                .update(cx, |_, window, cx| window.bounds_changed(cx));
            entry.mark_placed(surface);
        }
    }

    /// Add-flow 「测试反馈」 reuses the device-page test window size: expand the
    /// Add window to host that modal while the session is open, then restore.
    pub fn sync_diag_fit(&mut self, cx: &mut App) {
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id == SurfaceId::Add)
        else {
            self.diag_fit_restore = None;
            return;
        };
        if self.entries[index].hidden_at.get().is_some() {
            return;
        }
        let (active, settled, ui_scale) = {
            let app = self.state.read(cx);
            let active = app
                .diag
                .session
                .as_ref()
                .is_some_and(|session| session.origin == crate::state::DiagOrigin::Add);
            let settled = app.window_motion.get(&SurfaceId::Add).is_none_or(|motion| {
                motion.kind == crate::state::WindowMotionKind::Settled && motion.flight.is_none()
            });
            (active, settled, app.ui_scale())
        };
        if !settled {
            return;
        }
        if active {
            let (modal_w, modal_h) = crate::views::diag::device_page_test_modal_size(ui_scale);
            let current = self.entries[index].applied_client;
            if self.diag_fit_restore.is_none() {
                self.diag_fit_restore = Some(current);
            }
            // 会话期间添加窗只显示测试模态本身（透明窗口），尺寸与设备页测试窗一致。
            let fit = (f64::from(modal_w), f64::from(modal_h));
            if (current.0 - fit.0).abs() > 0.5 || (current.1 - fit.1).abs() > 0.5 {
                self.apply_surface_size(cx, SurfaceId::Add, fit.0, fit.1);
            }
        } else if let Some(restore) = self.diag_fit_restore.take() {
            let current = self.entries[index].applied_client;
            if (current.0 - restore.0).abs() > 0.5 || (current.1 - restore.1).abs() > 0.5 {
                self.apply_surface_size(cx, SurfaceId::Add, restore.0, restore.1);
            }
        }
    }

    /// Save user-dragged window sizes once they settle.
    ///
    /// Called from the 50 ms UI loop. Programmatic placements update each
    /// entry's `applied_client`, so only a stable size that differs from it
    /// (a native border drag) is written to `window_sizes`.
    pub fn poll_resize(&mut self, cx: &mut App) {
        let now = Instant::now();
        let mut settled: Vec<(SurfaceId, (f64, f64))> = Vec::new();
        let diag_expanded = self.diag_fit_restore.is_some();
        for entry in &mut self.entries {
            if !entry.spec.is_normal() || entry.hidden_at.get().is_some() {
                continue;
            }
            if diag_expanded && entry.id == SurfaceId::Add {
                continue;
            }
            let surface = Surface::from_raw(entry.hwnd);
            let current = logical_client_size(surface);
            if current.0 < 1.0 || current.1 < 1.0 {
                continue;
            }
            let flight = self
                .state
                .read(cx)
                .window_motion
                .get(&entry.id)
                .and_then(|motion| motion.flight);
            if let Some(size) = poll_resize_state(
                &mut entry.applied_client,
                &mut entry.observed_client,
                &mut entry.client_changed,
                flight,
                current,
                surface.scale_factor(),
                now,
            ) {
                let round = |value: f64| (value * 100.0).round() / 100.0;
                settled.push((entry.id, (round(size.0), round(size.1))));
            }
        }
        if settled.is_empty() {
            return;
        }
        self.state.update(cx, |app, cx| {
            let mut changed = false;
            for (id, size) in &settled {
                changed |= app.set_window_size(id.api_label(), Some(*size));
                println!(
                    "[shell] saved {:?} window size {}x{}",
                    id, size.0, size.1
                );
            }
            if changed {
                cx.notify();
            }
        });
    }

    /// Logical work-area size used to clamp a saved size for `id`; the two
    /// editor windows beside the main window follow the main window's monitor.
    fn available_logical_size(&self, id: SurfaceId) -> (f64, f64) {
        if matches!(id, SurfaceId::Inspector | SurfaceId::Bg)
            && let Some(anchor) = self.beside_main_anchor(0)
        {
            return work_area_logical(anchor.work, anchor.dpi);
        }
        primary_work_area_logical().unwrap_or((f64::INFINITY, f64::INFINITY))
    }

    /// Logical client size for a surface: its saved `window_sizes` entry clamped
    /// between the minimum and the work area, or the default `window_spec` rule.
    fn resolved_surface_size(
        &self,
        spec: WindowSpec,
        inputs: SizeInputs,
        ui_scale: f64,
        saved: Option<(f64, f64)>,
    ) -> (f64, f64) {
        resolve_surface_size(
            spec,
            spec.resolve_size(inputs),
            ui_scale,
            saved,
            self.available_logical_size(spec.id),
        )
    }

    /// Tray icon rect (physical pixels), used by the hover service.
    pub fn tray_rect(&self) -> Option<(i32, i32, i32, i32)> {
        self.tray.as_ref().and_then(|tray| tray.icon_rect())
    }

    pub fn hide(&mut self, id: SurfaceId) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            Surface::from_raw(entry.hwnd).hide();
            entry.hidden_at.set(Some(Instant::now()));
            println!("[shell] hidden {:?} hwnd=0x{:X}", id, entry.hwnd);
        }
    }

    pub fn close_surface(&mut self, cx: &mut App, id: SurfaceId) {
        self.hide(id);
        if let Some(index) = self.entries.iter().position(|entry| entry.id == id) {
            let entry = self.entries.remove(index);
            let _ = entry
                .handle
                .update(cx, |_, window, _| window.remove_window());
        }
    }

    pub fn hide_all(&mut self) {
        let ids: Vec<SurfaceId> = self.entries.iter().map(|entry| entry.id).collect();
        for id in ids {
            self.hide(id);
        }
    }

    pub fn close_all(&mut self, cx: &mut App) {
        for entry in self.entries.drain(..) {
            let _ = entry
                .handle
                .update(cx, |_, window, _| window.remove_window());
        }
        if self.last_window_gone.is_none() {
            self.last_window_gone = Some(Instant::now());
        }
    }

    /// Destroy closed / hidden windows and report whether the GPU should detach.
    ///
    /// A window can disappear through its own chrome (the main header close
    /// button calls `Window::remove_window`), so entries whose root view is gone
    /// are pruned before the hidden-window reaper runs.
    pub fn reap(&mut self, cx: &mut App) -> bool {
        let now = Instant::now();
        let mut dead = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.handle.update(cx, |_, _, _| ()).is_err() {
                dead.push(index);
            }
        }
        for index in dead.into_iter().rev() {
            let entry = self.entries.remove(index);
            println!(
                "[shell] window closed {:?} hwnd=0x{:X}",
                entry.id, entry.hwnd
            );
        }

        let mut remove = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let Some(hidden_at) = entry.hidden_at.get() else {
                continue;
            };
            let Some(secs) = entry.spec.reaped_after_secs else {
                continue;
            };
            if reap_due(hidden_at, now, secs) {
                remove.push(index);
            }
        }
        for index in remove.into_iter().rev() {
            let entry = self.entries.remove(index);
            println!("[shell] reap {:?} hwnd=0x{:X}", entry.id, entry.hwnd);
            let _ = entry
                .handle
                .update(cx, |_, window, _| window.remove_window());
        }
        if self.entries.is_empty() {
            let gone = *self.last_window_gone.get_or_insert(now);
            if self.gpu_attached && now.duration_since(gone) >= GPU_IDLE {
                return true;
            }
        } else {
            self.last_window_gone = None;
        }
        false
    }

    pub fn shutdown(&mut self) {
        if let Some(tray) = self.tray.take() {
            tray.shutdown();
        }
        self.release_hotkey();
    }

    fn beside_main_anchor(&self, gap: i32) -> Option<MainAnchor> {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        };
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        use windows::Win32::UI::WindowsAndMessaging::{IsIconic, USER_DEFAULT_SCREEN_DPI};

        let main = self
            .entries
            .iter()
            .find(|entry| entry.id == SurfaceId::Main && entry.hidden_at.get().is_none())?;
        let surface = Surface::from_raw(main.hwnd);
        let hwnd = HWND(main.hwnd as *mut _);
        // SAFETY: The HWND is borrowed from the shell's live window entry.
        if !surface.is_visible() || unsafe { IsIconic(hwnd).as_bool() } {
            return None;
        }
        let rect = surface.outer_rect()?;
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: The HWND is borrowed and the monitor info buffer has its required size.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if !unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() } {
            return None;
        }
        let (mut dpi_x, mut dpi_y) = (0, 0);
        // SAFETY: The monitor comes from Win32 and both out pointers are writable.
        unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.ok()?;
        Some(MainAnchor {
            main: winutil::Rect {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            },
            work: winutil::Rect {
                left: info.rcWork.left,
                top: info.rcWork.top,
                right: info.rcWork.right,
                bottom: info.rcWork.bottom,
            },
            dpi: dpi_x as f32 / USER_DEFAULT_SCREEN_DPI as f32,
            gap,
            // GPUI's Windows display IDs are the native HMONITOR values.
            display_id: DisplayId::new(monitor.0 as u64),
        })
    }

    fn initial_placement(
        &self,
        cx: &mut App,
        spec: WindowSpec,
        width: f64,
        height: f64,
        override_position: Option<(f32, f32)>,
        held: bool,
    ) -> Placement {
        if let Some((x, y)) = override_position {
            return offset_placement(x, y, width, height);
        }
        match spec.anchor {
            AnchorRule::Tray { .. } => self
                .tray_placement(spec, width, height, held)
                .or_else(|| self.overflow_tray_placement(spec, width, height))
                .unwrap_or_else(|| centered_placement(width, height)),
            AnchorRule::Alert => self.alert_placement(cx, width, height),
            _ => centered_placement(width, height),
        }
    }

    fn tray_placement(
        &self,
        spec: WindowSpec,
        width: f64,
        height: f64,
        held: bool,
    ) -> Option<Placement> {
        let AnchorRule::Tray { gap } = spec.anchor else {
            return None;
        };
        let chip_anchor = if spec.id == SurfaceId::Tooltip {
            *self.hover_chip.borrow()
        } else {
            None
        };
        let anchor = if let Some(rect) = chip_anchor {
            rect
        } else if held {
            self.tray_rect().or_else(winutil::notification_area_rect)?
        } else {
            let (r, _, _) = self.tray_anchor_rect()?;
            (r.left, r.top, r.right, r.bottom)
        };
        let (left, top, right, bottom) = anchor;
        let (cx, cy) = ((left + right) / 2, (top + bottom) / 2);
        let (monitor, work) = winutil::monitor_and_work_area_for_point(cx, cy)?;
        let dpi = winutil::scale_for_point(cx, cy);
        let factor = f64::from(dpi);
        let (w, h, gap) = (
            (width * factor).round().max(1.0) as i32,
            (height * factor).round().max(1.0) as i32,
            (gap * factor).round() as i32,
        );
        let (x, y) = winutil::anchor_for_rect(
            winutil::Rect {
                left,
                top,
                right,
                bottom,
            },
            w,
            h,
            gap,
            monitor,
            work,
        );
        Some(Placement {
            x,
            y,
            width: w,
            height: h,
            dpi,
            display_id: winutil::monitor_id_for_point(cx, cy).map(DisplayId::new),
        })
    }

    /// Overflow / chevron tray rect: anchor to the cursor inside the
    /// notification area instead of the tray button (plan R7).
    fn overflow_tray_placement(
        &self,
        spec: WindowSpec,
        width: f64,
        height: f64,
    ) -> Option<Placement> {
        let AnchorRule::Tray { gap } = spec.anchor else {
            return None;
        };
        let cursor = if std::env::var_os("VXE_QA_HOVER").is_some() {
            self.tray_rect().map(|rect| ((rect.0 + rect.2) / 2, (rect.1 + rect.3) / 2))
        } else {
            winutil::cursor_pos()
        }?;
        let (monitor, work) = winutil::monitor_and_work_area_for_point(cursor.0, cursor.1)?;
        let dpi = winutil::scale_for_point(cursor.0, cursor.1);
        let factor = f64::from(dpi);
        let (w, h, gap) = (
            (width * factor).round().max(1.0) as i32,
            (height * factor).round().max(1.0) as i32,
            (gap * factor).round() as i32,
        );
        let (x, y) = winutil::anchor_for_cursor(cursor, w, h, gap, monitor, work);
        Some(Placement {
            x,
            y,
            width: w,
            height: h,
            dpi,
            display_id: winutil::monitor_id_for_point(cursor.0, cursor.1).map(DisplayId::new),
        })
    }

    fn alert_placement(&self, cx: &mut App, width: f64, height: f64) -> Placement {
        let (screen_w, screen_h) = winutil::primary_screen_size();
        let (monitor, work) = winutil::monitor_and_work_area_for_point(screen_w / 2, screen_h / 2)
            .unwrap_or_else(|| {
                let full = winutil::Rect {
                    left: 0,
                    top: 0,
                    right: screen_w,
                    bottom: screen_h,
                };
                (full, full)
            });
        let (cx_px, cy_px) = (work.left + work.width() / 2, work.top + work.height() / 2);
        let dpi = winutil::scale_for_point(cx_px, cy_px);
        let factor = f64::from(dpi);
        let pw = (width * factor).round().max(1.0) as i32;
        let ph = (height * factor).round().max(1.0) as i32;
        let saved = self.state.read(cx).store.alert_pos();
        let (x, y) = match saved {
            // `alert_pos` stores the physical window centre; clamp the
            // frame into the work area like `saved_alert_position`.
            Some((cx, cy)) => {
                let max_x = (work.right - pw).max(work.left);
                let max_y = (work.bottom - ph).max(work.top);
                (
                    (cx - pw / 2).clamp(work.left, max_x),
                    (cy - ph / 2).clamp(work.top, max_y),
                )
            }
            None => (
                work.left + (work.width() - pw) / 2,
                work.bottom - ph + (20.0 * factor).round() as i32,
            ),
        };
        Placement {
            x,
            y,
            width: pw,
            height: ph,
            dpi,
            display_id: winutil::monitor_id_for_point(monitor.left + monitor.width() / 2, monitor.top + monitor.height() / 2)
                .map(DisplayId::new),
        }
    }

    fn tray_anchor_rect(&self) -> Option<(winutil::Rect, winutil::Rect, winutil::Rect)> {
        let tray = self.tray.as_ref()?;
        let (left, top, right, bottom) = tray.icon_rect()?;
        let width = right - left;
        let height = bottom - top;
        if rect_looks_like_chevron(width, height) {
            return None;
        }
        let rect = winutil::Rect {
            left,
            top,
            right,
            bottom,
        };
        let (monitor, work) =
            winutil::monitor_and_work_area_for_point((left + right) / 2, (top + bottom) / 2)?;
        Some((rect, monitor, work))
    }
}

fn sync_taskbar_icons(entries: &mut [Entry], theme: ThemeId) {
    for entry in entries {
        entry.sync_taskbar_icon(theme);
    }
}

#[cfg(test)]
fn is_overlay(physical: PhysicalSurface) -> bool {
    matches!(physical, PhysicalSurface::Overlay)
}

/// Sound search root for the low-battery effect (`sound/` is appended by
/// [`sound::search_dirs`]): the program dir beside the exe.
pub(crate) fn alert_sound_dirs() -> Vec<PathBuf> {
    sound::search_dirs(Some(&vxe_core::config::program_dir()), None, None)
}

fn taskbar_scale() -> f32 {
    if let Some(rect) = winutil::taskbar_rect() {
        winutil::scale_for_point((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2)
    } else {
        winutil::system_scale_factor()
    }
}

type TaskbarBrandCache = std::sync::Mutex<std::collections::HashMap<(ThemeId, u32), Option<BrandIcon>>>;

fn taskbar_brand(scale: f32) -> Option<BrandIcon> {
    static CACHE: std::sync::OnceLock<TaskbarBrandCache> = std::sync::OnceLock::new();
    let side = (18.0 * scale).round().clamp(1.0, 256.0) as u32;
    let key = (ThemeId::Dark, side);
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(hit) = guard.get(&key) {
        return hit.clone();
    }
    let icon = crate::views::assets::window_icon_rgba(ThemeId::Dark, side)
        .map(|rgba| BrandIcon { side, rgba });
    guard.insert(key, icon.clone());
    icon
}

pub(crate) fn qa_tray_hover() -> bool {
    cfg!(debug_assertions) && std::env::var_os("VXE_QA_HOVER").is_some()
}

pub(crate) fn point_in_rect(
    (left, top, right, bottom): (i32, i32, i32, i32),
    (x, y): (i32, i32),
) -> bool {
    x >= left && x < right && y >= top && y < bottom
}

fn should_enter(spec: WindowSpec, reduced_motion: bool) -> bool {
    spec.enter == EnterMotion::Window && !reduced_motion
}

fn reap_due(hidden_at: Instant, now: Instant, secs: u32) -> bool {
    now.duration_since(hidden_at) >= Duration::from_secs(secs as u64)
}

/// Create the GPUI window for one physical surface and return its type-erased handle.
#[allow(clippy::too_many_arguments)]
fn open_root(
    cx: &mut App,
    spec: WindowSpec,
    kind: ViewKind,
    bounds: Bounds<gpui::Pixels>,
    display_id: Option<DisplayId>,
    hwnd_cell: Rc<Cell<isize>>,
    ready: Rc<Cell<bool>>,
    state: Entity<AppState>,
    rows: usize,
    expected_viewport: Rc<Cell<(f32, f32)>>,
) -> AnyWindowHandle {
    let ui_scale = state.read(cx).ui_scale() as f64;
    let min_size = min_surface_size(spec.id, ui_scale).map(|(width, height)| {
        size(px(width as f32), px(height as f32))
    });
    let options = WindowOptions {
        display_id,
        ..window_options(spec, bounds, min_size)
    };
    match kind {
        ViewKind::Main => {
            let state = state;
            cx.open_window(options, move |window, cx| {
                hwnd_cell.set(raw_hwnd(window));
                let expected_viewport = expected_viewport.clone();
                cx.new(|cx| {
                    MainView::new(state, window, cx, ready, expected_viewport)
                })
            })
            .expect("open main surface")
            .into()
        }
        ViewKind::Panel(mode) => cx
            .open_window(options, move |window, cx| {
                hwnd_cell.set(raw_hwnd(window));
                cx.new(|cx| PanelView::new(state, mode, rows, window, cx))
            })
            .expect("open preview panel")
            .into(),
        ViewKind::Menu => cx
            .open_window(options, move |window, cx| {
                hwnd_cell.set(raw_hwnd(window));
                cx.new(|cx| MenuView::new(state, window, cx))
            })
            .expect("open menu surface")
            .into(),
        ViewKind::Add => cx
            .open_window(options, move |window, cx| {
                hwnd_cell.set(raw_hwnd(window));
                cx.new(|cx| AddView::new(state, window, cx))
            })
            .expect("open add surface")
            .into(),
        ViewKind::Library => cx
            .open_window(options, move |window, cx| {
                hwnd_cell.set(raw_hwnd(window));
                cx.new(|cx| LibraryView::new(state, window, cx))
            })
            .expect("open library surface")
            .into(),
        ViewKind::Inspector => cx
            .open_window(options, move |window, cx| {
                hwnd_cell.set(raw_hwnd(window));
                cx.new(|cx| InspectorView::new(state, window, cx))
            })
            .expect("open inspector surface")
            .into(),
        ViewKind::Bg => cx
            .open_window(options, move |window, cx| {
                hwnd_cell.set(raw_hwnd(window));
                cx.new(|cx| BgEditorView::new(state, window, cx))
            })
            .expect("open bg surface")
            .into(),
        ViewKind::Notification => cx
            .open_window(options, move |window, cx| {
                hwnd_cell.set(raw_hwnd(window));
                cx.new(|cx| NotificationView::new(state, window, cx))
            })
            .expect("open notification surface")
            .into(),
    }
}

fn window_options(
    spec: WindowSpec,
    bounds: Bounds<gpui::Pixels>,
    min_size: Option<gpui::Size<Pixels>>,
) -> WindowOptions {
    let kind = if spec.is_popup() {
        GpuiWindowKind::PopUp
    } else {
        GpuiWindowKind::Normal
    };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("VXE".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        focus: false,
        show: false,
        kind,
        is_movable: false,
        // The four Normal surfaces (main + add/inspector/bg editors) can be
        // resized freely; tool popups keep content-driven sizes.
        is_resizable: spec.is_normal(),
        window_min_size: min_size,
        is_minimizable: spec.id == SurfaceId::Main,
        window_background: WindowBackgroundAppearance::Transparent,
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    }
}

/// Debounce before a user-dragged size is written to `config.json`.
const RESIZE_SAVE_DEBOUNCE: Duration = Duration::from_millis(200);

/// How far inside the visible border the native resize hit band reaches
/// (logical px). The outer native frame is covered as well.
const RESIZE_HIT_INSET: f32 = 8.0;

/// Minimum logical client size for the resizable surfaces.
/// Editor windows use their fixed design logical px; the main window scales
/// with the effective `ui_scale` like its default size (`832×576 × scale`).
pub(crate) fn min_surface_size(id: SurfaceId, ui_scale: f64) -> Option<(f64, f64)> {
    match id {
        SurfaceId::Main => Some((520.0 * ui_scale, 380.0 * ui_scale)),
        SurfaceId::Add => Some((320.0, 380.0)),
        SurfaceId::Library => Some((620.0, 460.0)),
        SurfaceId::Inspector | SurfaceId::Bg => Some((280.0, 380.0)),
        _ => None,
    }
}

/// Clamp a logical client size between the surface minimum and the work area.
pub(crate) fn clamp_surface_size(
    (width, height): (f64, f64),
    min: (f64, f64),
    avail: (f64, f64),
) -> (f64, f64) {
    let axis = |value: f64, min: f64, avail: f64| value.clamp(min, avail.max(min));
    (axis(width, min.0, avail.0), axis(height, min.1, avail.1))
}

/// Saved `window_sizes` entry (clamped) or the default `window_spec` size.
/// Only the Normal surfaces (main + add/inspector/bg) accept saved sizes.
fn resolve_surface_size(
    spec: WindowSpec,
    default: (f64, f64),
    ui_scale: f64,
    saved: Option<(f64, f64)>,
    avail: (f64, f64),
) -> (f64, f64) {
    if !spec.is_normal() {
        return default;
    }
    let Some(saved) = saved else {
        return default;
    };
    let Some(min) = min_surface_size(spec.id, ui_scale) else {
        return default;
    };
    clamp_surface_size(saved, min, avail)
}

/// Logical work-area extent (2 physical px margin, like the main scale fit).
fn work_area_logical(work: winutil::Rect, dpi: f32) -> (f64, f64) {
    let dpi = f64::from(dpi).max(0.1);
    (
        (work.width().saturating_sub(2)).max(1) as f64 / dpi,
        (work.height().saturating_sub(2)).max(1) as f64 / dpi,
    )
}

fn primary_work_area_logical() -> Option<(f64, f64)> {
    let (screen_w, screen_h) = winutil::primary_screen_size();
    let (_, work) = winutil::monitor_and_work_area_for_point(screen_w / 2, screen_h / 2)?;
    let dpi = winutil::scale_for_point(screen_w / 2, screen_h / 2);
    Some(work_area_logical(work, dpi))
}

/// Client area size in logical px (physical client px ÷ monitor DPI).
fn logical_client_size(surface: Surface) -> (f64, f64) {
    let dpi = f64::from(surface.scale_factor()).max(0.1);
    surface
        .client_size()
        .map(|(width, height)| (f64::from(width) / dpi, f64::from(height) / dpi))
        .unwrap_or((0.0, 0.0))
}

/// 触发点 bounds（窗口 client 逻辑 px）→ 屏幕物理 px 矩形。
fn trigger_source_rect(origin: (i32, i32), dpi: f32, bounds: Bounds<Pixels>) -> [f32; 4] {
    [
        origin.0 as f32 + f32::from(bounds.origin.x) * dpi,
        origin.1 as f32 + f32::from(bounds.origin.y) * dpi,
        f32::from(bounds.size.width) * dpi,
        f32::from(bounds.size.height) * dpi,
    ]
}

/// One step of the resize-save state machine.
///
/// A fluid enter/leave transition parks the HWND on the union canvas (clipped
/// to the panel), so the observed client rect is an animation canvas, not a
/// drag: keep the baseline pinned to the final panel size and never save it.
/// Without a flight (after the enter settle normalises the HWND onto the panel)
/// only a stable client size that differs from the baseline is a user drag.
fn poll_resize_state(
    applied: &mut (f64, f64),
    observed: &mut (f64, f64),
    changed_at: &mut Option<Instant>,
    flight: Option<crate::fluid::Flight>,
    current: (f64, f64),
    dpi: f32,
    now: Instant,
) -> Option<(f64, f64)> {
    if let Some(flight) = flight {
        let dpi = f64::from(dpi).max(0.1);
        *applied = (
            f64::from(flight.panel[2]) / dpi,
            f64::from(flight.panel[3]) / dpi,
        );
        *observed = current;
        *changed_at = None;
        return None;
    }
    let moved = (current.0 - observed.0).abs() > 0.25 || (current.1 - observed.1).abs() > 0.25;
    if moved {
        *observed = current;
        *changed_at = Some(now);
        return None;
    }
    let since = now.saturating_duration_since((*changed_at)?);
    if since < RESIZE_SAVE_DEBOUNCE {
        return None;
    }
    *changed_at = None;
    let differs = (current.0 - applied.0).abs() > 1.0 || (current.1 - applied.1).abs() > 1.0;
    if !differs {
        return None;
    }
    *applied = current;
    Some(current)
}

struct CaptionDrag {
    window: gpui::AnyWindowHandle,
    anchor: gpui::Point<Pixels>,
}

#[derive(Default)]
struct CaptionDragState(Option<CaptionDrag>);
impl gpui::Global for CaptionDragState {}

pub(crate) fn drag_caption(event: &gpui::MouseDownEvent, window: &mut Window, cx: &mut App) {
    cx.set_global(CaptionDragState(Some(CaptionDrag {
        window: Window::window_handle(window),
        anchor: event.position,
    })));
}

pub(crate) fn track_caption_drag(window: &mut Window) {
    window.on_mouse_event(|event: &gpui::MouseMoveEvent, phase, window, cx| {
        if phase != gpui::DispatchPhase::Capture {
            return;
        }
        let Some(drag) = cx
            .try_global::<CaptionDragState>()
            .and_then(|state| state.0.as_ref())
        else {
            return;
        };
        if drag.window != Window::window_handle(window) {
            return;
        }
        if event.pressed_button != Some(gpui::MouseButton::Left) {
            cx.global_mut::<CaptionDragState>().0 = None;
            return;
        }
        let delta = event.position - drag.anchor;
        let scale = window.scale_factor();
        Surface::from_raw(raw_hwnd(window)).move_by(
            (f32::from(delta.x) * scale).round() as i32,
            (f32::from(delta.y) * scale).round() as i32,
        );
    });
    window.on_mouse_event(|event: &gpui::MouseUpEvent, phase, window, cx| {
        if phase == gpui::DispatchPhase::Capture
            && event.button == gpui::MouseButton::Left
            && cx
                .try_global::<CaptionDragState>()
                .and_then(|state| state.0.as_ref())
                .is_some_and(|drag| drag.window == Window::window_handle(window))
        {
            cx.global_mut::<CaptionDragState>().0 = None;
        }
    });
}

fn raw_hwnd(window: &Window) -> isize {
    match HasWindowHandle::window_handle(window)
        .expect("window handle")
        .as_raw()
    {
        RawWindowHandle::Win32(handle) => handle.hwnd.get(),
        other => panic!("unexpected raw window handle: {other:?}"),
    }
}

/// GPUI rejects bounds whose centre is outside a monitor and replaces them with
/// a 1536×1095 default window, so cold creation must use the final target rect.
fn creation_bounds(target: Bounds<Pixels>) -> Bounds<Pixels> {
    target
}

fn scale_for_surface(id: SurfaceId, ui: f64, popup: f64, tip: f64, alert: f64) -> Option<f64> {
    match id {
        SurfaceId::Main => Some(ui),
        SurfaceId::Popup => Some(popup),
        SurfaceId::Tooltip => Some(tip),
        SurfaceId::Alert => Some(alert),
        _ => None,
    }
}

fn centered_resize(rect: (i32, i32, i32, i32), width: i32, height: i32) -> (i32, i32, i32, i32) {
    let cx = (rect.0 + rect.2) / 2;
    let cy = (rect.1 + rect.3) / 2;
    let x = cx - width / 2;
    let y = cy - height / 2;
    (x, y, x + width, y + height)
}

#[derive(Clone, Copy)]
struct MainAnchor {
    main: winutil::Rect,
    work: winutil::Rect,
    dpi: f32,
    gap: i32,
    display_id: DisplayId,
}

impl MainAnchor {
    fn placement(
        self,
        width: f64,
        height: f64,
        (inset_w, inset_h): (i32, i32),
    ) -> (i32, i32, i32, i32) {
        let dpi = f64::from(self.dpi);
        let w = ((width * dpi).round() as i32).min((self.work.width() - inset_w).max(1));
        let h = ((height * dpi).round() as i32)
            .min((self.work.bottom - self.work.top - inset_h).max(1));
        let (x, y) = if self.gap == 0 {
            let center = |a: i32, b: i32, lo: i32, hi: i32, len: i32| {
                ((a + b - len) / 2).clamp(lo, (hi - len).max(lo))
            };
            (
                center(
                    self.main.left,
                    self.main.right,
                    self.work.left,
                    self.work.right,
                    w + inset_w,
                ),
                center(
                    self.main.top,
                    self.main.bottom,
                    self.work.top,
                    self.work.bottom,
                    h + inset_h,
                ),
            )
        } else {
            beside_main(self.main, self.work, (w + inset_w, h + inset_h), self.gap)
        };
        (x, y, w, h)
    }
}

fn beside_main(
    main: winutil::Rect,
    work: winutil::Rect,
    (width, height): (i32, i32),
    gap: i32,
) -> (i32, i32) {
    let right = main.right + gap;
    let left = main.left - gap - width;
    let max_x = (work.right - width).max(work.left);
    let max_y = (work.bottom - height).max(work.top);
    let x = if right > max_x && left >= work.left {
        left
    } else {
        right
    };
    let y = main.top + (main.bottom - main.top - height) / 2;
    (x.clamp(work.left, max_x), y.clamp(work.top, max_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_source_uses_owning_window_origin_and_dpi() {
        let bounds = Bounds::new(
            gpui::point(gpui::px(10.), gpui::px(20.)),
            gpui::size(gpui::px(93.), gpui::px(29.)),
        );
        assert_eq!(
            trigger_source_rect((200, 150), 1.5, bounds),
            [215., 180., 139.5, 43.5]
        );
    }

    #[test]
    fn inspector_opens_beside_main_within_its_monitor_work_area() {
        let rect = |left, top, right, bottom| winutil::Rect {
            left,
            top,
            right,
            bottom,
        };
        let work = rect(0, 0, 1920, 1040);
        let cases = [
            (
                "right",
                rect(400, 300, 1200, 900),
                work,
                (400, 630),
                (1212, 285),
            ),
            (
                "left",
                rect(900, 300, 1700, 900),
                work,
                (400, 630),
                (488, 285),
            ),
            (
                "neither side",
                rect(220, 300, 1750, 900),
                work,
                (400, 630),
                (1520, 285),
            ),
            (
                "bottom edge",
                rect(400, 780, 1200, 1020),
                work,
                (400, 630),
                (1212, 410),
            ),
            (
                "top taskbar on a monitor to the left",
                rect(-1690, 48, -890, 848),
                rect(-1920, 48, 0, 1080),
                (600, 945),
                (-878, 48),
            ),
        ];
        for (name, main, work, size, expected) in cases {
            assert_eq!(beside_main(main, work, size, 12), expected, "{name}");
        }
    }

    #[test]
    fn inspector_uses_monitor_dpi_and_caps_the_outer_frame_to_the_work_area() {
        let mut anchor = MainAnchor {
            main: winutil::Rect {
                left: -1690,
                top: 90,
                right: -890,
                bottom: 540,
            },
            work: winutil::Rect {
                left: -1920,
                top: 42,
                right: 0,
                bottom: 1080,
            },
            dpi: 1.5,
            gap: 12,
            display_id: DisplayId::new(0),
        };
        assert_eq!(anchor.placement(400.0, 630.0, (4, 8)), (-878, 42, 600, 945));
        anchor.work.bottom = 680;
        assert_eq!(anchor.placement(400.0, 630.0, (4, 8)), (-878, 42, 600, 630));
    }

    #[test]
    fn shared_wallpaper_reuses_pixels_only_while_owned() {
        let first = shared_wallpaper().expect("the built-in wallpaper asset should decode");
        let second = shared_wallpaper().expect("a live wallpaper should be available");
        assert!(
            Arc::ptr_eq(&first, &second),
            "live views must share one image"
        );

        let weak = Arc::downgrade(&first);
        drop(first);
        drop(second);
        assert!(
            weak.upgrade().is_none(),
            "the cache must not own the pixels"
        );
    }

    #[test]
    fn main_and_tray_windows_share_enter_policy_but_alert_keeps_its_timeline() {
        for id in [SurfaceId::Main, SurfaceId::Popup, SurfaceId::Tooltip] {
            assert!(should_enter(window_spec(id), false), "{id:?}");
            assert!(!should_enter(window_spec(id), true), "{id:?}");
        }
        assert!(!should_enter(window_spec(SurfaceId::Alert), false));
    }

    #[test]
    fn icon_sync_skips_unavailable_and_non_taskbar_windows_and_caches_per_window() {
        use windows::Win32::Foundation::{HWND, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, ICON_BIG, ICON_SMALL, SendMessageW, WM_GETICON,
            WS_EX_NOACTIVATE, WS_POPUP,
        };
        use windows::core::w;

        struct HiddenWindow(HWND);
        impl HiddenWindow {
            fn new() -> Self {
                // SAFETY: STATIC is a system class; the window starts hidden and cannot activate.
                let hwnd = unsafe {
                    CreateWindowExW(
                        WS_EX_NOACTIVATE,
                        w!("STATIC"),
                        w!(""),
                        WS_POPUP,
                        0,
                        0,
                        100,
                        100,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .expect("create hidden icon test window");
                Self(hwnd)
            }

            fn icons(&self) -> [isize; 2] {
                [ICON_BIG, ICON_SMALL].map(|kind| {
                    // SAFETY: This test owns the HWND on the current thread.
                    unsafe { SendMessageW(self.0, WM_GETICON, Some(WPARAM(kind as usize)), None) }.0
                })
            }
        }
        impl Drop for HiddenWindow {
            fn drop(&mut self) {
                // SAFETY: This test owns the HWND on the current thread.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        let entry = |id, hwnd| {
            let spec = window_spec(id);
            Entry {
                id,
                physical: spec.physical,
                kind: ViewKind::for_surface(id),
                spec,
                // Icon sync only uses the HWND, not the GPUI window handle.
                handle: gpui::WindowHandle::<MainView>::new(gpui::WindowId::default()).into(),
                hwnd,
                window_icons: Vec::new(),
                applied_icon: None,
                hidden_at: Rc::new(Cell::new(None)),
                first_frame_shown: Rc::new(Cell::new(false)),
                rows: 1,
                applied_client: (0.0, 0.0),
                observed_client: (0.0, 0.0),
                client_changed: None,
            }
        };
        // Drop the native windows before the entries that own the icons.
        let mut entries = vec![entry(SurfaceId::Main, 0)];
        let cases = [
            (SurfaceId::Main, true),
            (SurfaceId::Menu, false),
            (SurfaceId::Add, true),
            (SurfaceId::Library, true),
            (SurfaceId::Popup, false),
            (SurfaceId::Inspector, true),
            (SurfaceId::Tooltip, false),
            (SurfaceId::Bg, true),
            (SurfaceId::Alert, false),
        ];
        let windows = cases.map(|_| HiddenWindow::new());
        entries.extend(
            cases
                .into_iter()
                .zip(&windows)
                .map(|((id, _), window)| entry(id, window.0.0 as isize)),
        );

        sync_taskbar_icons(&mut entries, ThemeId::Light);
        let light = windows.each_ref().map(HiddenWindow::icons);
        for ((id, taskbar), icons) in cases.into_iter().zip(light) {
            assert_eq!(icons.map(|icon| icon != 0), [taskbar; 2], "{id:?}");
        }
        assert!(
            entries[0].window_icons.is_empty(),
            "zero-DPI entry must stay uncached"
        );

        // Simulate a monitor change by making Add's cached DPI stale.
        let add = entries
            .iter_mut()
            .find(|entry| entry.id == SurfaceId::Add)
            .unwrap();
        for cached in &mut add.window_icons {
            cached.1 += 1;
        }
        sync_taskbar_icons(&mut entries, ThemeId::Light);
        let resized = windows.each_ref().map(HiddenWindow::icons);
        for (i, (id, _)) in cases.into_iter().enumerate() {
            assert_eq!(
                resized[i] != light[i],
                id == SurfaceId::Add,
                "DPI change for {id:?}"
            );
        }

        sync_taskbar_icons(&mut entries, ThemeId::Dark);
        let dark = windows.each_ref().map(HiddenWindow::icons);
        for (i, (id, taskbar)) in cases.into_iter().enumerate() {
            assert_eq!(dark[i] != resized[i], taskbar, "theme change for {id:?}");
        }
    }

    #[test]
    fn native_window_starts_hidden_until_the_shell_can_clip_it() {
        let bounds = Bounds::new(point(px(544.), px(272.)), size(px(832.), px(576.)));
        for id in [SurfaceId::Main, SurfaceId::Popup, SurfaceId::Alert] {
            assert!(!window_options(window_spec(id), bounds, None).show, "{id:?}");
        }
    }

    #[test]
    fn normal_windows_resize_with_minimums_but_popups_stay_content_sized() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)));
        for id in [
            SurfaceId::Main,
            SurfaceId::Add,
            SurfaceId::Library,
            SurfaceId::Inspector,
            SurfaceId::Bg,
        ] {
            let options = window_options(window_spec(id), bounds, None);
            assert!(options.is_resizable, "{id:?}");
        }
        for id in [
            SurfaceId::Popup,
            SurfaceId::Tooltip,
            SurfaceId::Alert,
            SurfaceId::Menu,
        ] {
            let options = window_options(window_spec(id), bounds, None);
            assert!(!options.is_resizable, "{id:?}");
            assert!(options.window_min_size.is_none(), "{id:?}");
        }
        assert_eq!(min_surface_size(SurfaceId::Main, 1.0), Some((520.0, 380.0)));
        assert_eq!(min_surface_size(SurfaceId::Main, 1.25), Some((650.0, 475.0)));
        let add_min = min_surface_size(SurfaceId::Add, 1.0).unwrap();
        assert_eq!(add_min, (320.0, 380.0));
        assert_eq!(
            min_surface_size(SurfaceId::Library, 1.0),
            Some((620.0, 460.0))
        );
        let inspector_min = min_surface_size(SurfaceId::Inspector, 2.0).unwrap();
        assert_eq!(inspector_min, (280.0, 380.0));
        assert_eq!(min_surface_size(SurfaceId::Bg, 1.0), Some((280.0, 380.0)));
        for id in [SurfaceId::Popup, SurfaceId::Tooltip, SurfaceId::Alert, SurfaceId::Menu] {
            assert_eq!(min_surface_size(id, 1.0), None, "{id:?}");
        }
        let min = min_surface_size(SurfaceId::Main, 1.0).map(|(w, h)| size(px(w as f32), px(h as f32)));
        let options = window_options(window_spec(SurfaceId::Main), bounds, min);
        assert_eq!(
            options.window_min_size.map(|s| (f32::from(s.width), f32::from(s.height))),
            Some((520.0, 380.0))
        );
    }

    #[test]
    fn saved_sizes_clamp_between_minimum_and_work_area() {
        let min = (640.0, 480.0);
        let avail = (959.0, 499.0);
        assert_eq!(clamp_surface_size((900.0, 620.0), min, (1920.0, 1040.0)), (900.0, 620.0));
        // Below the minimum is lifted.
        assert_eq!(clamp_surface_size((300.0, 100.0), min, avail), min);
        // Above the work area is capped (200% 1920×1080 work area).
        assert_eq!(clamp_surface_size((2000.0, 900.0), min, avail), (959.0, 499.0));
        // A work area smaller than the minimum keeps the minimum (window may overlay).
        assert_eq!(clamp_surface_size((900.0, 620.0), min, (500.0, 300.0)), min);
        assert_eq!(
            clamp_surface_size((900.5, 620.5), min, (1920.0, 1040.0)),
            (900.5, 620.5)
        );
        assert_eq!(clamp_surface_size((900.5, 620.5), min, avail), (900.5, 499.0));
    }

    #[test]
    fn saved_window_sizes_override_defaults_only_for_normal_surfaces() {
        let inputs = SizeInputs::new(0, 1.0);
        let avail = (1920.0, 1040.0);
        // No saved size: every surface keeps its existing default rule.
        for id in SurfaceId::ALL {
            let spec = window_spec(id);
            let default = spec.resolve_size(inputs);
            assert_eq!(
                resolve_surface_size(spec, default, 1.0, None, avail),
                default,
                "{id:?}"
            );
        }
        // Main keeps its saved logical size when it fits the work area.
        let main = window_spec(SurfaceId::Main);
        assert_eq!(
            resolve_surface_size(main, main.resolve_size(inputs), 1.0, Some((900.0, 620.0)), avail),
            (900.0, 620.0)
        );
        // The same saved size shrinks to the 200% work area instead of opening off-screen.
        assert_eq!(
            resolve_surface_size(main, main.resolve_size(inputs), 1.0, Some((1200.0, 700.0)), (959.0, 499.0)),
            (959.0, 499.0)
        );
        // The main minimum scales with ui_scale.
        assert_eq!(
            resolve_surface_size(main, main.resolve_size(inputs), 1.5, Some((600.0, 400.0)), avail),
            (780.0, 570.0)
        );
        // Editor windows keep their saved size; popups ignore saved values.
        let add = window_spec(SurfaceId::Add);
        assert_eq!(
            resolve_surface_size(add, add.resolve_size(inputs), 1.0, Some((520.0, 700.0)), avail),
            (520.0, 700.0)
        );
        let tooltip = window_spec(SurfaceId::Tooltip);
        assert_eq!(
            resolve_surface_size(tooltip, tooltip.resolve_size(inputs), 1.0, Some((520.0, 700.0)), avail),
            tooltip.resolve_size(inputs)
        );
    }

    #[test]
    fn placement_round_trips_logical_bounds_at_200_percent() {
        let placement = Placement {
            x: 2,
            y: -142,
            width: 1914,
            height: 1325,
            dpi: 2.0,
            display_id: None,
        };
        let bounds = placement.logical_bounds();
        assert_eq!(f32::from(bounds.origin.x), 1.0);
        assert_eq!(f32::from(bounds.origin.y), -71.0);
        assert_eq!(f32::from(bounds.size.width), 957.0);
        assert_eq!(f32::from(bounds.size.height), 662.5);
        // Win32 `SetWindowPos` needs the physical client size plus the inset.
        assert_eq!(placement.outer_rect(0, 0), (2, -142, 1914, 1325));
        assert_eq!(placement.outer_rect(4, 8), (2, -142, 1918, 1333));
    }

    #[test]
    fn creation_bounds_uses_the_final_target_size_on_screen() {
        let target = Bounds::new(point(px(544.), px(272.)), size(px(832.), px(576.)));
        let got = creation_bounds(target);
        assert_eq!(got.origin.x, px(544.));
        assert_eq!(got.origin.y, px(272.));
        assert_eq!(got.size.width, px(832.));
        assert_eq!(got.size.height, px(576.));
    }

    #[test]
    fn relayout_scale_uses_ui_scale_for_main() {
        assert_eq!(
            scale_for_surface(SurfaceId::Main, 1.4, 1.1, 1.2, 1.3),
            Some(1.4)
        );
        assert_eq!(
            scale_for_surface(SurfaceId::Popup, 1.4, 1.1, 1.2, 1.3),
            Some(1.1)
        );
        assert_eq!(
            scale_for_surface(SurfaceId::Tooltip, 1.4, 1.1, 1.2, 1.3),
            Some(1.2)
        );
        assert_eq!(
            scale_for_surface(SurfaceId::Alert, 1.4, 1.1, 1.2, 1.3),
            Some(1.3)
        );
        assert_eq!(scale_for_surface(SurfaceId::Bg, 1.4, 1.1, 1.2, 1.3), None);
    }

    #[test]
    fn centered_resize_keeps_the_window_centre() {
        assert_eq!(
            centered_resize((544, 272, 1376, 848), 1200, 800),
            (360, 160, 1560, 960)
        );
    }

    #[test]
    fn reap_after_spec_seconds() {
        let base = Instant::now();
        assert!(!reap_due(base, base + Duration::from_secs(4), 5));
        assert!(reap_due(base, base + Duration::from_secs(5), 5));
        assert!(!reap_due(base, base + Duration::from_secs(1), 2));
        assert!(reap_due(base, base + Duration::from_secs(2), 2));
    }

    #[test]
    fn overlay_is_the_shared_physical_surface() {
        assert!(is_overlay(PhysicalSurface::Overlay));
        assert!(!is_overlay(PhysicalSurface::Main));
        assert_eq!(SurfaceId::Popup.physical(), PhysicalSurface::Overlay);
        assert_eq!(SurfaceId::Tooltip.physical(), PhysicalSurface::Overlay);
    }

    #[test]
    fn main_hosts_the_real_view() {
        assert_eq!(ViewKind::for_surface(SurfaceId::Main), ViewKind::Main);
        assert_eq!(
            ViewKind::for_surface(SurfaceId::Popup),
            ViewKind::Panel(PanelMode::Preview)
        );
        assert_eq!(
            ViewKind::for_surface(SurfaceId::Tooltip),
            ViewKind::Panel(PanelMode::Hover)
        );
        assert_eq!(ViewKind::for_surface(SurfaceId::Menu), ViewKind::Menu);
        assert_eq!(ViewKind::for_surface(SurfaceId::Add), ViewKind::Add);
        assert_eq!(ViewKind::for_surface(SurfaceId::Library), ViewKind::Library);
        assert_eq!(
            ViewKind::for_surface(SurfaceId::Inspector),
            ViewKind::Inspector
        );
        assert_eq!(ViewKind::for_surface(SurfaceId::Bg), ViewKind::Bg);
        assert_eq!(
            ViewKind::for_surface(SurfaceId::Alert),
            ViewKind::Notification,
            "the alert surface hosts the notification capsule"
        );
    }

    #[test]
    fn new_views_keep_the_fixed_surface_specs() {
        let cases = [
            (SurfaceId::Add, (459.0, 586.5)),
            (SurfaceId::Library, (860.0, 690.0)),
            (SurfaceId::Inspector, (400.0, 630.0)),
            (SurfaceId::Bg, (400.0, 630.0)),
        ];
        for (id, want) in cases {
            let spec = window_spec(id);
            let got = spec.resolve_size(SizeInputs::new(1, 1.25));
            assert_eq!(got, want, "{id:?}");
            assert!(spec.is_normal(), "{id:?}");
            assert!(spec.taskbar, "{id:?}");
            assert_eq!(spec.reaped_after_secs, Some(5), "{id:?}");
            assert_eq!(spec.physical, id.physical(), "{id:?}");
        }
        assert_eq!(
            window_spec(SurfaceId::Inspector).anchor,
            AnchorRule::BesideMain { gap: 12.0 }
        );
        assert_eq!(
            window_spec(SurfaceId::Bg).anchor,
            AnchorRule::BesideMain { gap: 12.0 }
        );
        assert_eq!(window_spec(SurfaceId::Add).anchor, AnchorRule::Center);
        assert_eq!(window_spec(SurfaceId::Library).anchor, AnchorRule::Center);
    }

    #[test]
    fn poll_resize_ignores_transition_canvas_and_saves_the_panel_drag() {
        let t0 = Instant::now();
        let mut applied = (400.0, 630.0);
        let mut observed = applied;
        let mut changed_at = None;
        let flight = crate::fluid::Flight {
            capsule: crate::fluid::Capsule::Background,
            hwnd: 0,
            retained_canvas: None,
            source: [100.0, 100.0, 80.0, 30.0],
            // Physical px at dpi 1.25 → 360×560 logical panel.
            panel: [500.0, 200.0, 450.0, 700.0],
            spring: crate::fluid::Spring::open(),
            radius: 14.0,
        };
        macro_rules! step {
            ($flight:expr, $current:expr, $at_ms:expr) => {
                poll_resize_state(
                    &mut applied,
                    &mut observed,
                    &mut changed_at,
                    $flight,
                    $current,
                    1.25,
                    t0 + Duration::from_millis($at_ms),
                )
            };
        }
        // Transition canvas client size never saves and pins the baseline to
        // the final panel size.
        assert_eq!(step!(Some(flight), (900.0, 700.0), 0), None);
        assert_eq!(changed_at, None);
        assert_eq!(applied, (360.0, 560.0));
        assert_eq!(step!(Some(flight), (900.0, 700.0), 1000), None);
        assert_eq!(changed_at, None);
        // Settled window matches the panel: no save.
        assert_eq!(step!(None, (360.0, 560.0), 2000), None);
        assert_eq!(step!(None, (360.0, 560.0), 3000), None);
        assert_eq!(observed, (360.0, 560.0));
        // Real edge drag: stable for 200 ms then saved once.
        assert_eq!(step!(None, (500.0, 620.0), 4000), None);
        assert_eq!(step!(None, (500.0, 620.0), 4100), None, "debounce");
        assert_eq!(step!(None, (500.0, 620.0), 4201), Some((500.0, 620.0)));
        assert_eq!(step!(None, (500.0, 620.0), 5000), None, "saved once");
    }
}
