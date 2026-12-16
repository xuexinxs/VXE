//! Shared application state for the GPUI app (Step 5 foundation).
//!
//! [`AppState`] owns the loaded [`Store`], the configured device list and the
//! current (pseudo) battery status snapshot. The main view observes the entity,
//! so every mutation method here returns `bool` ("did anything change") and the
//! caller is responsible for `cx.notify()` after a successful change:
//!
//! ```ignore
//! state.update(cx, |state, cx| {
//!     if state.set_page(MainPage::Devices) {
//!         cx.notify();
//!     }
//! });
//! ```
//!
//! Keeping the mutators pure makes them testable without a GPUI window; the
//! `notify` contract only lives on the entity update call sites.
//!
//! Status data starts as a Step 5 snapshot (configured devices plus the cached
//! `last_levels` readings). Step 7A adds the real refresh: [`AppState::begin_refresh`]
//! spawns a worker thread that reads HID / Bluetooth / XInput devices, and the
//! event loop calls [`AppState::poll_refresh`] every 50 ms to publish the result.
//!
//! Step 7C adds the low-battery alert pipeline: every applied refresh feeds
//! [`AppState::process_alerts_after_refresh`] (core `LowNotifyState` per device →
//! [`crate::services::alerts::AlertQueue`]), and [`AppState::poll_alert_tick`]
//! advances the 5850 ms display timeline for the 50 ms event loop.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Entity};
use serde_json::{Map, Value, json};
use vxe_core::alert_queue::{ALERT_DISPLAY_MS, AlertQueue};
use vxe_core::battery::DeviceStatus;
use vxe_core::config::{Store, StoreError, UiTheme, hardware_key_of};
use vxe_core::events::ThemeId;
use vxe_core::refresh_policy::{AlertPayload, LowNotifyState};
use vxe_core::surface::SurfaceId;
use vxe_core::tray_icon::IconStyle;
use vxe_win::passive::Hub;

use crate::services::alerts::{self, AlertMode, AlertTick};

/// Main-window pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MainPage {
    /// 总览
    #[default]
    Summary,
    /// 设备
    Devices,
    /// 设置
    Settings,
}

impl MainPage {
    /// Sidebar label (old `PAGES` map).
    pub fn label(self) -> &'static str {
        match self {
            MainPage::Summary => "总览",
            MainPage::Devices => "设备",
            MainPage::Settings => "设置",
        }
    }
}

/// Cross-surface UI actions consumed by the event loop (windows/system effects).
#[derive(Clone, Debug, PartialEq)]
pub enum AppAction {
    /// Show the main window, optionally switching page first.
    OpenMain(Option<MainPage>),
    OpenAdd,
    OpenInspector(String),
    ImportCardImage(String, std::path::PathBuf),
    Hide(SurfaceId),
    /// OS close path (taskbar close) on tool popups: close directly, skipping
    /// the retract animation used by in-app close/hide.
    CloseNow(SurfaceId),
    Quit,
    RefreshNow,
    OpenConfigDir,
    SetAutostart(bool),
    /// Restore factory settings, keeping the device list.
    ResetSettings,
    /// Show one sample low-battery capsule (`测试弹窗`).
    TestAlert,
    /// Blink the tray icon once with the configured duration/style (`测试`).
    TestTrayBlink,
    /// Preview one sound file (`提示音文件`).
    PreviewSound(String),
    /// Rebind the global hotkey; the event loop reports the result.
    RebindHotkey(String),
    DisableHotkey,
    /// Clear the saved alert centre (`弹窗位置` → `居中`).
    ClearAlertPos,
    /// Enter interactive alert positioning (`弹窗位置` → `定位`).
    AlertPositionStart,
    /// Move the capsule by a physical-pixel delta (arrow keys).
    AlertPositionMove(i32, i32),
    /// Commit the current alert centre and close the capsule.
    AlertPositionCommit,
    /// Leave positioning without saving.
    AlertPositionCancel,
    /// Show a popup/tooltip preview window (settings scale-row hover).
    ScalePreviewShow(SurfaceId),
    /// Hide the scale-row preview window.
    ScalePreviewHide(SurfaceId),
    /// Re-size the preview window after its scale setting changed.
    RelayoutSettingsSurface(SurfaceId),
    /// Re-size the main window after `ui_scale` / `ui_base` changed.
    MainScaleChanged,
    /// Circular theme reveal: `origin` is the theme button centre in main-window
    /// logical px; the event loop decides between the reveal and an instant switch.
    ThemeReveal {
        origin: (f32, f32),
    },
}

/// Process-wide action sender (single app instance). Views without an
/// `Entity<AppState>` handle can still request window/system actions.
static ACTION_TX: OnceLock<Sender<AppAction>> = OnceLock::new();

pub fn send_global_action(action: AppAction) {
    if let Some(tx) = ACTION_TX.get() {
        let _ = tx.send(action);
    }
}

/// One window enter / leave animation in flight (`window-enter` / `window-leave`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowMotionKind {
    Enter,
    Settled,
    Leave,
}

#[derive(Clone, Debug)]
pub struct WindowMotionEntry {
    pub kind: WindowMotionKind,
    pub landing: Option<Arc<gpui::RenderImage>>,
    pub flight: Option<crate::fluid::Flight>,
    pub fade_from: Option<crate::fluid::Sample>,
    pub window: Option<gpui::AnyWindowHandle>,
    pub started: Option<Instant>,
    /// Bumped per request; a deferred hide only fires while its token is current.
    pub generation: u64,
}

impl WindowMotionEntry {
    pub fn duration_ms(&self) -> u64 {
        if self.flight.is_some() {
            crate::fluid::MS
        } else {
            match self.kind {
                WindowMotionKind::Settled => 0,
                WindowMotionKind::Enter => vxe_ui::motion::DUR_ENTER_MS as u64,
                WindowMotionKind::Leave => vxe_ui::motion::DUR_EXIT_MS as u64,
            }
        }
    }
    pub fn sample(&self) -> Option<crate::fluid::Sample> {
        Some(
            self.flight?.sample(
                self.started
                    .map_or(0., |start| start.elapsed().as_secs_f32()),
                if self.kind != WindowMotionKind::Leave {
                    1.
                } else {
                    0.
                },
            ),
        )
    }
}

/// Everything the main window (and later the other surfaces) renders from.
struct SavedBackground {
    source: Option<Arc<image::RgbaImage>>,
}

pub struct AppState {
    /// Loaded configuration (writes go through [`Store::set`]).
    pub store: Store,
    /// Normalized device list (`store.devices()` snapshot).
    pub devices: Vec<Value>,
    /// Pseudo status vector derived from `devices` + `last_levels`.
    pub statuses: Vec<DeviceStatus>,
    /// Effective UI theme.
    pub theme: ThemeId,
    /// Per-surface window enter / leave animations (logical surface id).
    pub window_motion: HashMap<SurfaceId, WindowMotionEntry>,
    /// Monotonic token for [`WindowMotionEntry::generation`].
    pub motion_generation: u64,
    /// One 16 ms repaint task is driving the window transitions.
    pub motion_ticker: bool,
    /// Settings wrote a theme key; the loop re-evaluates the mode immediately.
    pub theme_recheck: bool,
    /// QA capture hook: pin the window transition at this progress (0..1).
    pub motion_freeze: Option<f32>,
    /// Active main-window page.
    pub page: MainPage,
    /// Photo-card columns (2 or 3, clamped).
    pub photo_cols: u8,
    /// Sidebar collapsed to the 60 px icon rail.
    pub sidebar_collapsed: bool,
    /// A refresh is in flight (drives the header spinner).
    pub refreshing: bool,
    /// Last `RebindHotkey` failed (occupied / invalid accelerator); shown inline
    /// on the settings hotkey row until a rebind succeeds.
    pub hotkey_rebind_error: Option<String>,
    pub autostart_error: Option<String>,
    /// Start of the last refresh (the header glyph plays once from 0).
    pub refresh_started: Option<Instant>,
    /// QA capture hook: freeze the refresh veil at this sweep progress.
    pub veil_freeze: Option<f32>,
    /// QA capture hook: pin the page transition at this elapsed time (ms).
    pub page_freeze: Option<f32>,
    /// QA capture hook: pin the sidebar collapse width at this progress (0..1).
    pub sidebar_freeze: Option<f32>,
    /// Local `HH:MM:SS` stamp of the last completed refresh.
    pub last_refresh: Option<String>,
    /// Per-device low-battery state machine (memory only, Step 7C).
    pub low_notify: HashMap<String, LowNotifyState>,
    /// Serial low-battery alert queue (cap 3, same-device merge).
    pub alerts: AlertQueue,
    /// Payload currently held by the notification capsule.
    pub current_alert: Option<AlertPayload>,
    /// One capsule is inside its 5850 ms display timeline.
    pub alert_showing: bool,
    /// Timeline origin of the showing capsule.
    pub alert_started: Option<Instant>,
    /// Interactive positioning mode (arrow keys move the capsule; the 5850 ms
    /// auto-hide is suspended until Enter/Esc).
    pub alert_position_mode: bool,
    /// Preview surface currently held open by a settings scale-row hover.
    pub scale_preview: Option<SurfaceId>,
    pub inspector_target: Option<String>,
    card_preview: Option<(String, Map<String, Value>)>,
    pub card_revision: u64,
    pub settings_reset_revision: u64,
    pub background_revision: u64,
    pub background_preview: Option<(Arc<image::RgbaImage>, vxe_ui::glass::BackgroundParams)>,
    saved_background_cache: std::cell::RefCell<Option<SavedBackground>>,
    pub panel_cache: crate::views::PanelCache,
    /// Tray-only mode blink requested by the last alert evaluation.
    pending_blink: Option<(u32, IconStyle)>,
    /// Process-wide passive listener hub (read-cached Input Report devices).
    passive: Arc<Hub>,
    /// Result channel of the in-flight refresh worker.
    refresh_rx: Option<Receiver<Vec<DeviceStatus>>>,
    action_tx: Sender<AppAction>,
    action_rx: Receiver<AppAction>,
}

impl AppState {
    /// Load the real config and return the shared state entity.
    ///
    /// `Store::load` honours `VXE_CONFIG_DIR` through the core `OnceLock`; this
    /// function never touches the environment itself.
    pub fn load(cx: &mut App) -> Entity<Self> {
        let mut store = Store::load();
        // 首次启动/恢复默认后按主屏大小自动选择主窗缩放；用户手改后不再覆盖。
        crate::services::display::apply_auto_ui_scale(&mut store);
        cx.new(|_| Self::from_store(store))
    }

    /// Restore saved defaults without disconnecting the running action channel.
    pub fn reset_settings(&mut self) -> Result<(), vxe_core::config::StoreError> {
        self.store.reset_keep_devices()?;
        crate::services::display::apply_auto_ui_scale(&mut self.store);
        self.settings_reset_revision = self.settings_reset_revision.wrapping_add(1);
        self.theme = ThemeId::Light;
        self.theme_recheck = true;
        self.photo_cols = self.store.photo_cols();
        self.sidebar_collapsed = true;
        self.hotkey_rebind_error = None;
        self.release_saved_background();
        self.background_preview = None;
        self.background_revision = self.background_revision.wrapping_add(1);
        Ok(())
    }

    pub fn select_inspector(&mut self, id: &str, cx: &mut gpui::Context<Self>) -> bool {
        if !self
            .devices
            .iter()
            .any(|device| device.get("id").and_then(Value::as_str) == Some(id))
        {
            return false;
        }
        if self.inspector_target.as_deref() != Some(id) {
            self.clear_card_preview();
            self.inspector_target = Some(id.to_owned());
        }
        cx.notify();
        true
    }

    // ---------- Window enter / leave motion ----------

    /// Start the 200 ms enter animation for one logical surface.
    pub fn begin_window_enter(&mut self, id: SurfaceId) -> u64 {
        let generation = self.prepare_window_enter(id);
        self.activate_prepared_enter(id, generation);
        generation
    }

    pub fn prepare_window_enter(&mut self, id: SurfaceId) -> u64 {
        // Popup and tooltip share one physical window: a new show cancels the
        // sibling surface's pending leave.
        let physical = id.physical();
        self.window_motion
            .retain(|other, _| other.physical() != physical || *other == id);
        self.motion_generation = self.motion_generation.wrapping_add(1);
        self.window_motion.insert(
            id,
            WindowMotionEntry {
                kind: WindowMotionKind::Enter,
                fade_from: None,
                started: None,
                generation: self.motion_generation,
                flight: None,
                landing: None,
                window: None,
            },
        );
        self.motion_generation
    }

    // GPUI draws once inside open_window, before the native client size is known.
    pub fn awaiting_panel_bounds(&self, id: SurfaceId) -> bool {
        self.window_motion
            .get(&id)
            .is_some_and(|m| m.started.is_none() && m.window.is_none())
    }

    pub fn activate_prepared_enter(&mut self, id: SurfaceId, generation: u64) -> bool {
        let Some(entry) = self.window_motion.get_mut(&id) else {
            return false;
        };
        if entry.generation != generation || entry.started.is_some() {
            return false;
        }
        entry.started = Some(Instant::now());
        true
    }

    /// The caller hides the surface after its transition finishes.
    pub fn begin_window_leave(&mut self, id: SurfaceId) -> u64 {
        self.motion_generation = self.motion_generation.wrapping_add(1);
        self.window_motion.insert(
            id,
            WindowMotionEntry {
                kind: WindowMotionKind::Leave,
                fade_from: self
                    .window_motion
                    .get(&id)
                    .and_then(WindowMotionEntry::sample),
                started: Some(Instant::now()),
                generation: self.motion_generation,
                flight: None,
                landing: None,
                window: None,
            },
        );
        self.motion_generation
    }

    pub fn window_is_leaving(&self, id: SurfaceId) -> bool {
        self.window_motion
            .get(&id)
            .is_some_and(|entry| entry.kind == WindowMotionKind::Leave)
    }

    /// `(opacity, visual_scale, offset_y_design_px)` for one surface.
    pub fn window_frame(&self, id: SurfaceId) -> Option<(f32, f32, f32)> {
        let entry = self.window_motion.get(&id)?;
        if let Some(freeze) = self.motion_freeze {
            let t = freeze.clamp(0.0, 1.0);
            return Some(match entry.kind {
                WindowMotionKind::Settled => return None,
                WindowMotionKind::Enter => vxe_ui::motion::window_enter(t),
                WindowMotionKind::Leave => vxe_ui::motion::window_leave(t),
            });
        }
        let elapsed_ms = entry
            .started
            .map_or(0.0, |start| start.elapsed().as_secs_f32() * 1000.0);
        match entry.kind {
            WindowMotionKind::Settled => None,
            WindowMotionKind::Enter => {
                let t = (elapsed_ms / vxe_ui::motion::DUR_ENTER_MS).clamp(0.0, 1.0);
                Some(vxe_ui::motion::window_enter(t))
            }
            WindowMotionKind::Leave => {
                let t = (elapsed_ms / vxe_ui::motion::DUR_EXIT_MS).clamp(0.0, 1.0);
                Some(vxe_ui::motion::window_leave(t))
            }
        }
    }

    /// Whether any surface is still inside its enter / leave duration.
    pub fn window_motion_active(&self) -> bool {
        self.window_motion.values().any(|entry| {
            let Some(started) = entry.started else {
                return false;
            };
            let elapsed = started.elapsed().as_secs_f32() * 1000.0;
            elapsed < entry.duration_ms() as f32
        })
    }

    /// Keep the panel's canvas coordinates after its animation stops.
    pub fn prune_window_motion(&mut self) -> bool {
        if self.motion_freeze.is_some() {
            return false;
        }
        let now = Instant::now();
        let mut active = false;
        self.window_motion.retain(|_, entry| {
            let running = entry.started.is_some_and(|start| {
                now.duration_since(start).as_millis() < u128::from(entry.duration_ms())
            });
            active |= running;
            if !running
                && entry.started.is_some()
                && entry.kind == WindowMotionKind::Enter
                && entry.flight.is_some()
            {
                entry.kind = WindowMotionKind::Settled;
            }
            entry.kind != WindowMotionKind::Enter || entry.started.is_none() || running
        });
        active
    }

    /// A deferred hide may fire only while its leave request is the current one.
    pub fn is_current_motion(&self, id: SurfaceId, generation: u64) -> bool {
        self.window_motion
            .get(&id)
            .is_some_and(|entry| entry.generation == generation)
    }

    /// Remove one surface's motion entry (after the window is hidden).
    pub fn clear_window_motion(&mut self, id: SurfaceId) {
        self.window_motion.remove(&id);
    }

    /// Build the state from an already loaded store.
    ///
    /// This is the pure entry point used by tests (a store loaded from a
    /// temporary `config.json`), while [`AppState::load`] is the production one.
    fn from_store(store: Store) -> Self {
        let devices = store.devices().to_vec();
        let last_levels = last_levels(&store);
        let statuses = crate::services::refresh::pseudo_statuses(&devices, &last_levels);
        let theme = match store.ui_theme() {
            UiTheme::Light => ThemeId::Light,
            UiTheme::Dark => ThemeId::Dark,
        };
        let photo_cols = store.photo_cols();
        let sidebar_collapsed = store
            .get("sidebar_collapsed")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let (action_tx, action_rx) = mpsc::channel();
        let _ = ACTION_TX.set(action_tx.clone());
        Self {
            store,
            devices,
            statuses,
            theme,
            window_motion: HashMap::new(),
            motion_generation: 0,
            motion_ticker: false,
            theme_recheck: false,
            motion_freeze: None,
            page: MainPage::Summary,
            photo_cols,
            sidebar_collapsed,
            refreshing: false,
            hotkey_rebind_error: None,
            autostart_error: None,
            refresh_started: None,
            veil_freeze: None,
            page_freeze: None,
            sidebar_freeze: None,
            last_refresh: None,
            low_notify: HashMap::new(),
            alerts: AlertQueue::new(),
            current_alert: None,
            alert_showing: false,
            alert_started: None,
            alert_position_mode: false,
            scale_preview: None,
            inspector_target: None,
            card_preview: None,
            card_revision: 0,
            settings_reset_revision: 0,
            background_revision: 0,
            background_preview: None,
            saved_background_cache: Default::default(),
            panel_cache: Default::default(),
            pending_blink: None,
            passive: Arc::new(Hub::new()),
            refresh_rx: None,
            action_tx,
            action_rx,
        }
    }

    /// Main-window user scale (`ui_scale`, clamped by the store getter).
    pub fn ui_scale(&self) -> f32 {
        self.store.ui_scale() as f32
    }

    /// Switch page. Returns `true` when the page actually changed.
    pub fn set_page(&mut self, page: MainPage) -> bool {
        if self.page == page {
            return false;
        }
        self.page = page;
        true
    }

    /// Toggle the sidebar and persist `sidebar_collapsed`.
    ///
    /// The in-memory flag always flips; a failed disk write only logs.
    pub fn toggle_sidebar(&mut self) -> bool {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        if let Err(error) = self
            .store
            .set("sidebar_collapsed", Value::Bool(self.sidebar_collapsed))
        {
            eprintln!("[state] persist sidebar_collapsed failed: {error}");
        }
        true
    }

    /// Flip the theme (manual override) and persist `ui_theme`.    ///
    /// `theme_mode` stays untouched: the toggle is an explicit manual choice,
    /// matching the `ui.setTheme` path. Returns the new theme id.
    #[cfg(test)]
    pub fn toggle_theme(&mut self) -> ThemeId {
        let next = self.flip_theme();
        if let Err(error) = self.store.set("ui_theme", json!(next.as_str())) {
            eprintln!("[state] persist ui_theme failed: {error}");
        }
        // A manual toggle is an explicit choice: leave follow-system / schedule
        // mode (the UI store writes both keys together).
        if let Err(error) = self.store.set("theme_mode", json!("manual")) {
            eprintln!("[state] persist theme_mode failed: {error}");
        }
        next
    }

    /// Same flip, but the config tmp+rename write happens on a background
    /// thread: a synchronous disk write here stalled the UI message pump and
    /// surfaced the Windows busy cursor on every theme toggle.
    pub fn toggle_theme_deferred(&mut self, cx: &mut gpui::Context<Self>) -> ThemeId {
        let next = self.flip_theme();
        self.store.set_no_save("ui_theme", json!(next.as_str()));
        self.store.set_no_save("theme_mode", json!("manual"));
        let snapshot = match self.store.snapshot() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                eprintln!("[state] serialize theme config failed: {error}");
                return next;
            }
        };
        cx.spawn(async move |_, cx| {
            let _ = cx
                .background_executor()
                .spawn(async move {
                    if let Err(error) = Store::write_snapshot(&snapshot.0, &snapshot.1) {
                        eprintln!("[state] deferred theme persist failed: {error}");
                    }
                })
                .await;
        })
        .detach();
        next
    }

    fn flip_theme(&mut self) -> ThemeId {
        let next = if self.theme == ThemeId::Light {
            ThemeId::Dark
        } else {
            ThemeId::Light
        };
        self.theme = next;
        next
    }

    /// Evaluate the theme mode (manual / system / schedule) and switch when it
    /// differs. Mirrors the old 5 s backend loop: the resolved theme is written
    /// back to ui_theme. Returns true when the effective theme changed.
    pub fn apply_resolved_theme(&mut self) -> bool {
        use vxe_core::theme_schedule::{parse_minutes, resolve_theme};
        let mode = self.store.theme_mode();
        let system_light = if mode == vxe_core::config::ThemeMode::System {
            vxe_win::winutil::system_apps_light().unwrap_or(false)
        } else {
            false
        };
        let light_at = self
            .store
            .get("theme_light_at")
            .and_then(Value::as_str)
            .and_then(parse_minutes);
        let dark_at = self
            .store
            .get("theme_dark_at")
            .and_then(Value::as_str)
            .and_then(parse_minutes);
        let want = resolve_theme(
            mode,
            self.theme,
            system_light,
            light_at,
            dark_at,
            now_minutes() as u32,
        );
        if want == self.theme {
            return false;
        }
        self.theme = want;
        if let Err(error) = self.store.set("ui_theme", json!(want.as_str())) {
            eprintln!("[state] persist ui_theme failed: {error}");
        }
        true
    }

    /// Set the photo-card column count (clamped to 2..=3) and persist it.
    pub fn set_photo_cols(&mut self, cols: u8) -> bool {
        let next = cols.clamp(2, 3);
        if next == self.photo_cols {
            return false;
        }
        self.photo_cols = next;
        if let Err(error) = self.store.set("photo_cols", Value::from(next)) {
            eprintln!("[state] persist photo_cols failed: {error}");
        }
        true
    }

    // ---------- Step 7B: device / background persistence ----------

    /// Persist one add-device form result and refresh the local snapshot.
    ///
    /// `existing_id` is the configured device matched by hardware identity (the
    /// caller dedupes with `add::same_hardware`); `None` appends a new device
    /// through [`Store::add_device`], which normalizes the id and rejects a
    /// hardware duplicate. A successful manual add clears the `removed_devices`
    /// tombstone, matching the old Tauri `add_discovered_device` command.
    pub fn save_device(
        &mut self,
        value: Value,
        existing_id: Option<&str>,
    ) -> Result<Value, String> {
        let saved = match existing_id {
            Some(id) => {
                let mut fields = value
                    .as_object()
                    .cloned()
                    .ok_or_else(|| "设备配置必须是 JSON 对象".to_owned())?;
                fields.remove("id");
                fields.remove("key");
                self.store
                    .update_device(id, fields)
                    .map_err(|error| error.to_string())?;
                self.store
                    .devices()
                    .iter()
                    .find(|device| device.get("id").and_then(Value::as_str) == Some(id))
                    .cloned()
                    .ok_or_else(|| format!("设备 {id} 不在配置里"))?
            }
            None => {
                let added = self.store.add_device(value).map_err(|error| match error {
                    StoreError::DuplicateDevice => "该设备已在列表中，不能重复添加".to_owned(),
                    other => other.to_string(),
                })?;
                // 手动添加解除墓碑，允许用户把删过的设备加回来。
                if let Err(error) = self.store.unmark_removed(&hardware_key_of(&added)) {
                    eprintln!("[state] unmark_removed failed: {error}");
                }
                added
            }
        };
        self.reload_devices();
        Ok(saved)
    }

    pub fn set_card_preview(&mut self, id: &str, fields: Map<String, Value>) -> bool {
        if self.inspector_target.as_deref() != Some(id) {
            return false;
        }
        if fields.is_empty() {
            return self.clear_card_preview();
        }
        if self
            .card_preview
            .as_ref()
            .is_some_and(|(target, current)| target == id && *current == fields)
        {
            return false;
        }
        self.card_preview = Some((id.to_owned(), fields));
        true
    }

    pub fn clear_card_preview(&mut self) -> bool {
        self.card_preview.take().is_some()
    }

    pub fn card_device_for_display<'a>(&self, saved: &'a Value) -> std::borrow::Cow<'a, Value> {
        if let Some((target, fields)) = &self.card_preview
            && self.inspector_target.as_ref() == Some(target)
            && saved.get("id").and_then(Value::as_str) == Some(target)
            && let Some(saved_fields) = saved.as_object()
        {
            let mut display = saved_fields.clone();
            display.extend(fields.clone());
            return std::borrow::Cow::Owned(Value::Object(display));
        }
        std::borrow::Cow::Borrowed(saved)
    }

    /// Write arbitrary `config.devices[]` fields for one device (inspector card
    /// settings) and refresh the in-memory snapshot.
    pub fn save_device_fields(
        &mut self,
        id: &str,
        fields: Map<String, Value>,
    ) -> Result<(), String> {
        self.store
            .update_device(id, fields)
            .map_err(|error| error.to_string())?;
        self.devices = self.store.devices().to_vec();
        sync_device_appearance(&self.devices, &mut self.statuses);
        self.card_revision = self.card_revision.wrapping_add(1);
        if let Some(label) = self
            .devices
            .iter()
            .find(|device| device.get("id").and_then(Value::as_str) == Some(id))
            .and_then(|device| device.get("label"))
            .and_then(Value::as_str)
            && let Some(status) = self.statuses.iter_mut().find(|status| status.id == id)
        {
            status.label = label.to_owned();
        }
        Ok(())
    }

    pub(crate) fn release_saved_background(&self) {
        self.saved_background_cache.borrow_mut().take();
        self.panel_cache.clear();
    }

    pub fn load_saved_background(&self) -> Option<Arc<image::RgbaImage>> {
        if let Some(cached) = self.saved_background_cache.borrow().as_ref() {
            return cached.source.clone();
        }
        let source = self.decode_saved_background();
        *self.saved_background_cache.borrow_mut() = Some(SavedBackground {
            source: source.clone(),
        });
        source
    }

    fn decode_saved_background(&self) -> Option<Arc<image::RgbaImage>> {
        let source = crate::services::images::read_background_preview()?;
        let rotation = self
            .store
            .get("bg_rot")
            .and_then(Value::as_f64)
            .unwrap_or_default() as i32;
        Some(Arc::new(match rotation.rem_euclid(360) {
            90 => image::imageops::rotate90(&source),
            180 => image::imageops::rotate180(&source),
            270 => image::imageops::rotate270(&source),
            _ => source,
        }))
    }

    pub fn background_layer<'a>(
        &'a self,
        saved: Option<&'a image::RgbaImage>,
        dark: bool,
        extent: (f32, f32),
    ) -> (
        Option<&'a image::RgbaImage>,
        vxe_ui::glass::BackgroundParams,
    ) {
        self.resolve_background_layer(saved, dark, Some(extent))
    }

    fn resolve_background_layer<'a>(
        &'a self,
        saved: Option<&'a image::RgbaImage>,
        dark: bool,
        main_extent: Option<(f32, f32)>,
    ) -> (
        Option<&'a image::RgbaImage>,
        vxe_ui::glass::BackgroundParams,
    ) {
        if let Some((source, mut params)) = self
            .background_preview
            .as_ref()
            .map(|(source, params)| (source, *params))
        {
            params.wallpaper.fill_dark = dark;
            if let Some(extent) = main_extent {
                params.wallpaper = params.wallpaper.project_pan(extent);
            } else {
                params.wallpaper.ratio = 1.0;
                params.wallpaper.dx = 0.0;
                params.wallpaper.dy = 0.0;
            }
            return (Some(source.as_ref()), params);
        }
        let store = &self.store;
        let mut wallpaper = vxe_ui::wallpaper::WallpaperParams::custom(
            1.0,
            0.0,
            0.0,
            store.bg_blur() as f32,
            store.bg_dim().round() as u8,
            dark,
        );
        if let Some(extent) = main_extent {
            wallpaper.ratio = store.bg_ratio() as f32;
            (wallpaper.dx, wallpaper.dy) = store.background_offsets(extent);
            wallpaper = wallpaper.project_pan(extent);
        }
        let params = vxe_ui::glass::BackgroundParams {
            wallpaper,
            custom: saved.is_some(),
        };
        (saved, params)
    }

    pub(crate) fn centered_background_layer<'a>(
        &'a self,
        saved: Option<&'a image::RgbaImage>,
        dark: bool,
    ) -> (
        Option<&'a image::RgbaImage>,
        vxe_ui::glass::BackgroundParams,
    ) {
        self.resolve_background_layer(saved, dark, None)
    }

    pub fn clear_background_preview(&mut self) -> bool {
        if self.background_preview.take().is_none() {
            return false;
        }
        self.background_revision = self.background_revision.wrapping_add(1);
        true
    }

    /// Persist the background editor keys (`bg_ratio` … `bg_rot`).
    ///
    /// One `Store::set` per key, exactly like the old `commit_background`
    /// command; the `.dat` image itself is written by `services::images`.
    pub fn save_background_settings(&mut self, keys: &[(&str, f64)]) -> Result<(), String> {
        self.release_saved_background();
        for (key, value) in keys {
            self.store
                .set(key, Value::from(*value))
                .map_err(|error| error.to_string())?;
        }
        self.background_preview = None;
        self.background_revision = self.background_revision.wrapping_add(1);
        Ok(())
    }

    /// Re-derive the visible device / pseudo-status snapshots after a config write.
    fn reload_devices(&mut self) {
        self.card_revision = self.card_revision.wrapping_add(1);
        self.devices = self.store.devices().to_vec();
        let levels = last_levels(&self.store);
        self.statuses = crate::services::refresh::pseudo_statuses(&self.devices, &levels);
    }

    /// Start a real device refresh on a worker thread.
    ///
    /// The worker clones the configured device JSON and shares the passive
    /// listener hub, then sends one `Vec<DeviceStatus>` through an `mpsc`
    /// channel. [`AppState::poll_refresh`] picks it up without blocking; a
    /// second call while a refresh is still in flight is ignored. Returns
    /// `true` when a new worker was spawned.
    pub fn begin_refresh(&mut self) -> bool {
        if self.refresh_rx.is_some() {
            return false;
        }
        let devices = self.devices.clone();
        let hub = Arc::clone(&self.passive);
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("vxe-refresh".to_owned())
            .spawn(move || {
                let (statuses, _errors) =
                    crate::services::refresh::read_devices(&devices, Some(&hub));
                // A dropped receiver means the app quit; ignore the send error.
                let _ = sender.send(statuses);
            });
        match spawned {
            Ok(_worker) => {
                self.refresh_rx = Some(receiver);
                self.refreshing = true;
                self.refresh_started = Some(Instant::now());
                true
            }
            Err(error) => {
                eprintln!("[state] refresh worker unavailable: {error}");
                self.refreshing = false;
                false
            }
        }
    }

    /// Non-blocking poll of the refresh worker.
    ///
    /// Returns `true` when the visible state changed (result applied, or the
    /// worker vanished) so the caller can `cx.notify()` and repaint the tray.
    pub fn poll_refresh(&mut self) -> bool {
        let Some(receiver) = self.refresh_rx.as_ref() else {
            return false;
        };
        match receiver.try_recv() {
            Ok(statuses) => {
                self.refresh_rx = None;
                self.apply_refresh(statuses);
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                // The worker panicked before sending; the readers are supposed
                // to catch that, so this is only a last-resort spinner reset.
                self.refresh_rx = None;
                self.refreshing = false;
                true
            }
        }
    }

    /// Apply a completed status snapshot: replace the visible statuses, merge
    /// the live readings into `last_levels` (only `Ok` levels are persisted,
    /// the rest fall back to the cache) and stamp `last_refresh`.
    ///
    /// Also used by tests to inject a snapshot without a worker thread.
    pub fn apply_refresh(&mut self, mut statuses: Vec<DeviceStatus>) -> bool {
        let mut levels = last_levels(&self.store);
        if crate::services::refresh::merge_last_levels(&self.devices, &mut statuses, &mut levels) {
            // `Store::set` writes `config.json` atomically, so no extra save.
            if let Err(error) = self.store.set("last_levels", Value::Object(levels)) {
                eprintln!("[state] persist last_levels failed: {error}");
            }
        }
        sync_device_appearance(&self.devices, &mut statuses);
        self.statuses = statuses;
        self.refreshing = false;
        self.last_refresh = Some(now_stamp());
        self.process_alerts_after_refresh();
        true
    }

    // ---------- Step 7C: low-battery alerts ----------

    /// Run the low-battery state machine over the latest statuses.
    ///
    /// Called from [`AppState::apply_refresh`]. Queue modes (`popup` / `both`)
    /// enqueue the payloads for the 5850 ms capsule timeline; `tray` schedules
    /// one blink and skips the window entirely. Returns `true` when a payload
    /// was queued or a blink is pending.
    pub fn process_alerts_after_refresh(&mut self) -> bool {
        let statuses = self.statuses.clone();
        let payloads = alerts::process_refresh(self, &statuses);
        if payloads.is_empty() {
            return false;
        }
        let mode = AlertMode::parse(self.store.alert_mode());
        let blink = (
            self.store.tray_blink_seconds() as u32,
            IconStyle::parse(self.store.tray_icon_style()),
        );
        let count = payloads.len();
        for payload in payloads {
            if mode.shows_popup() {
                alerts::enqueue(&mut self.alerts, payload);
            } else {
                self.pending_blink = Some(blink);
            }
        }
        if mode.shows_popup() {
            println!(
                "[alert] queued {count} payload(s), {} waiting",
                self.alerts.len()
            );
        } else {
            println!("[alert] tray-only low-battery {count} payload(s)");
        }
        true
    }

    /// Advance the alert display timeline by one event-loop beat.
    ///
    /// Returns the window / tray commands the caller (main loop) must perform:
    /// a queued alert starts here (`Show`), the 5850 ms window ends with `Hide`
    /// followed by the next queued payload, and `tray` mode turns the pending
    /// blink into a `Blink` command.
    pub fn poll_alert_tick(&mut self, now: Instant) -> Vec<AlertTick> {
        let mut ticks = Vec::new();
        if let Some((seconds, style)) = self.pending_blink.take() {
            ticks.push(AlertTick::Blink { seconds, style });
        }
        if self.alert_position_mode {
            // Interactive positioning owns the capsule: no auto-hide, no queue
            // advance until Enter (commit) or Esc (cancel).
            return ticks;
        }
        if self.alert_showing {
            let due = self.alert_started.is_none_or(|started| {
                now.saturating_duration_since(started) >= Duration::from_millis(ALERT_DISPLAY_MS)
            });
            if !due {
                return ticks;
            }
            ticks.push(AlertTick::Hide);
            self.alert_showing = false;
            self.current_alert = None;
        } else if self.alerts.is_empty() {
            return ticks;
        }
        if let Some((payload, tick)) = alerts::next_tick(&mut self.alerts) {
            self.current_alert = Some(payload);
            self.alert_showing = true;
            self.alert_started = Some(now);
            ticks.push(tick);
        }
        ticks
    }

    pub fn send_action(&self, action: AppAction) {
        let _ = self.action_tx.send(action);
    }

    pub fn poll_action(&mut self) -> Option<AppAction> {
        self.action_rx.try_recv().ok()
    }
}

fn sync_device_appearance(devices: &[Value], statuses: &mut [DeviceStatus]) {
    for status in statuses {
        if let Some(device) = devices
            .iter()
            .find(|device| device.get("id").and_then(Value::as_str) == Some(status.id.as_str()))
        {
            let spec = vxe_core::battery::DeviceSpec::from_json(device);
            status.color = spec.color;
            status.colors = spec.colors;
            status.icon = spec.icon;
        }
    }
}

/// Cached levels map (`last_levels` in `config.json`).
fn last_levels(store: &Store) -> Map<String, Value> {
    store
        .get("last_levels")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Local time (std has no timezone; the project targets Windows only)
// ---------------------------------------------------------------------------

/// Windows local time parts `(year, month, day, hour, minute, second)`.
#[cfg(windows)]
pub(crate) fn local_now_parts() -> (i32, u32, u32, u32, u32, u32) {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        _day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        _milliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTime);
    }

    let mut st = SystemTime {
        year: 0,
        month: 0,
        _day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        _milliseconds: 0,
    };
    // SAFETY: the pointer targets this stack frame's SYSTEMTIME (8 × u16),
    // which is exactly the Win32 layout GetLocalTime writes.
    unsafe { GetLocalTime(&mut st) };
    (
        i32::from(st.year),
        u32::from(st.month),
        u32::from(st.day),
        u32::from(st.hour),
        u32::from(st.minute),
        u32::from(st.second),
    )
}

/// Non-Windows fallback (CI only): UTC civil date from the Unix clock.
#[cfg(not(windows))]
fn local_now_parts() -> (i32, u32, u32, u32, u32, u32) {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (
        year as i32,
        month as u32,
        day as u32,
        (rest / 3_600) as u32,
        ((rest % 3_600) / 60) as u32,
        (rest % 60) as u32,
    )
}

/// Current local time as `HH:MM:SS` (header/footer stamp).
fn now_stamp() -> String {
    let (_, _, _, hour, minute, second) = local_now_parts();
    format!("{hour:02}:{minute:02}:{second:02}")
}

/// Local time as minutes since midnight (schedule theme mode).
pub fn now_minutes() -> i32 {
    let (_, _, _, hour, minute, _) = local_now_parts();
    (hour * 60 + minute) as i32
}

/// `M月D日 星期X` for the summary subtitle.
pub fn date_line_today() -> String {
    let (year, month, day, _, _, _) = local_now_parts();
    vxe_core::ui_logic::date_line_ymd(i64::from(year), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use vxe_core::battery::BatteryState;

    fn temp_config(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vxe-state-{name}-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.json")
    }

    fn state_at(path: &PathBuf) -> AppState {
        AppState::from_store(Store::load_at(path))
    }

    fn status(id: &str, state: BatteryState, level: Option<u8>, last: Option<u8>) -> DeviceStatus {
        DeviceStatus {
            id: id.to_owned(),
            label: id.to_owned(),
            vid: String::new(),
            pid: String::new(),
            state,
            level,
            charging: false,
            link: "2.4G".to_owned(),
            color: "blue".to_owned(),
            colors: Map::new(),
            profile: String::new(),
            icon: String::new(),
            last,
            channels: Vec::new(),
        }
    }

    #[test]
    fn only_main_uses_saved_and_live_wallpaper_framing() {
        use vxe_ui::{glass::BackgroundParams, wallpaper::WallpaperParams};

        let path = temp_config("wallpaper-framing");
        let mut app = state_at(&path);
        for (key, value) in [
            ("bg_ratio", 2.0),
            ("bg_dx_px", 250.0),
            ("bg_dy_px", -90.0),
            ("bg_blur", 14.0),
            ("bg_dim", 20.0),
        ] {
            app.store.set(key, Value::from(value)).unwrap();
        }
        let saved = image::RgbaImage::new(2, 2);
        let (_, main) = app.background_layer(Some(&saved), false, (1000.0, 500.0));
        assert_eq!(
            (main.wallpaper.ratio, main.wallpaper.dx, main.wallpaper.dy),
            (2.0, 25.0, -18.0)
        );
        let (_, other) = app.centered_background_layer(Some(&saved), false);
        assert_eq!(
            (
                other.wallpaper.ratio,
                other.wallpaper.dx,
                other.wallpaper.dy
            ),
            (1.0, 0.0, 0.0)
        );
        assert_eq!((other.wallpaper.bg_blur, other.wallpaper.dim), (14.0, 20));
        let live = Arc::new(image::RgbaImage::new(3, 5));
        app.background_preview = Some((
            live.clone(),
            BackgroundParams {
                wallpaper: WallpaperParams::custom(3.0, -120.0, 360.0, 6.0, 10, false),
                custom: true,
            },
        ));
        let (source, other) = app.centered_background_layer(Some(&saved), true);
        assert!(std::ptr::eq(source.unwrap(), live.as_ref()));
        assert_eq!(
            (
                other.wallpaper.ratio,
                other.wallpaper.dx,
                other.wallpaper.dy
            ),
            (1.0, 0.0, 0.0)
        );
        assert_eq!(
            (
                other.wallpaper.bg_blur,
                other.wallpaper.dim,
                other.wallpaper.fill_dark
            ),
            (6.0, 10, true)
        );
        let (_, main) = app.background_layer(Some(&saved), true, (1000.0, 500.0));
        assert_eq!(
            (main.wallpaper.ratio, main.wallpaper.dx, main.wallpaper.dy),
            (3.0, -12.0, 72.0)
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn restore_defaults_keeps_devices_and_existing_action_sender() {
        let path = temp_config("reset-settings");
        let mut app = state_at(&path);
        app.store
            .save_devices(vec![serde_json::json!({"id": "mouse"})])
            .unwrap();
        app.store
            .set("refresh_seconds", serde_json::json!(30))
            .unwrap();
        app.set_photo_cols(2);
        app.toggle_sidebar();
        let sender = app.action_tx.clone();
        app.reset_settings().unwrap();
        assert!(app.sidebar_collapsed);
        assert_eq!(app.photo_cols, 3);
        sender.send(AppAction::OpenConfigDir).unwrap();
        assert_eq!(app.poll_action(), Some(AppAction::OpenConfigDir));
        let saved = Store::load_at(path);
        assert_eq!(saved.get("photo_cols"), Some(&json!(3)));
        assert_eq!(saved.refresh_seconds(), 120);
        assert_eq!(saved.devices()[0]["id"], "mouse");
    }

    #[test]
    fn add_panel_keeps_animating_beyond_the_short_fade() {
        let mut state = state_at(&temp_config("fluid-enter"));
        state.begin_window_enter(SurfaceId::Add);
        let entry = state.window_motion.get_mut(&SurfaceId::Add).unwrap();
        entry.flight = Some(crate::fluid::Flight {
            capsule: crate::fluid::Capsule::Header,
            hwnd: 0,
            retained_canvas: None,
            source: [0., 0., 142., 44.],
            panel: [200., 200., 459., 587.],
            radius: 22.,
            spring: Default::default(),
        });
        entry.started = Some(Instant::now() - std::time::Duration::from_millis(300));
        assert!(state.prune_window_motion());
    }

    #[test]
    fn returning_popup_keeps_the_capsule_visible_through_landing() {
        let mut app = state_at(&temp_config("capsule-handoff"));
        let id = SurfaceId::Add;
        app.begin_window_leave(id);
        app.window_motion.get_mut(&id).unwrap().flight = Some(crate::fluid::Flight {
            capsule: crate::fluid::Capsule::Hero,
            hwnd: 0,
            retained_canvas: None,
            source: [870., 45., 142., 44.],
            panel: [250., 160., 459., 587.],
            spring: crate::fluid::Spring::open(),
            radius: 22.,
        });
        for ms in [200, 470, 560, 620, 720] {
            app.window_motion.get_mut(&id).unwrap().started =
                Some(Instant::now() - std::time::Duration::from_millis(ms));
            let frame = crate::views::window_motion::frame(&app, id);
            assert_eq!(frame.alpha, 1., "{ms}ms");
            if ms >= 560 {
                assert!(frame.label_opacity() > 0.99);
                assert!(frame.capsule_opacity() > 0.99);
            }
            if ms == 720 {
                let sample = frame.sample().unwrap();
                assert_eq!(sample.rect, sample.source);
                assert_eq!(frame.texture_opacity(), 0.);
            }
        }
    }

    #[test]
    fn settled_panel_keeps_its_canvas_and_stops_requesting_frames() {
        let mut state = state_at(&temp_config("settled-canvas"));
        let id = SurfaceId::Bg;
        state.begin_window_enter(id);
        let motion = state.window_motion.get_mut(&id).unwrap();
        motion.flight = Some(crate::fluid::Flight {
            capsule: crate::fluid::Capsule::Background,
            hwnd: 0,
            retained_canvas: None,
            source: [1241., 574., 102., 28.],
            panel: [1388., 245., 400., 630.],
            radius: 14.,
            spring: Default::default(),
        });
        motion.started = Some(Instant::now() - std::time::Duration::from_secs(1));
        let last = motion.sample().unwrap();
        assert!(!state.prune_window_motion());
        let frame = crate::views::window_motion::frame(&state, id);
        assert_eq!(frame.sample(), Some(last));
        assert!(!frame.transitioning());
        assert!(!state.window_motion_active());
        assert!(!state.prune_window_motion());
        assert_eq!(
            crate::views::window_motion::frame(&state, id).sample(),
            Some(last)
        );
        // A missing trigger must fade the panel in place, not at the canvas origin.
        state.begin_window_leave(id);
        let frame = crate::views::window_motion::frame(&state, id);
        assert_eq!(frame.sample(), Some(last));
        assert!(state.window_is_leaving(id));
        assert!(state.window_motion[&id].duration_ms() < crate::fluid::MS);
    }

    #[test]
    fn cold_popup_stays_transparent_until_the_reveal_gate_releases_it() {
        let path = temp_config("cold-enter");
        let mut state = state_at(&path);
        let gate = state.prepare_window_enter(SurfaceId::Add);
        assert!(state.awaiting_panel_bounds(SurfaceId::Add));
        assert_eq!(state.window_frame(SurfaceId::Add), Some((0.0, 0.99, 5.0)));
        assert!(!state.prune_window_motion());
        assert_eq!(state.window_frame(SurfaceId::Add), Some((0.0, 0.99, 5.0)));
        assert!(state.activate_prepared_enter(SurfaceId::Add, gate));
        assert!(!state.awaiting_panel_bounds(SurfaceId::Add));
        assert!(state.window_motion_active());
    }

    #[test]
    fn stale_reveal_cannot_restart_a_reopened_popup() {
        let path = temp_config("cold-reopen");
        let mut state = state_at(&path);
        let gate = state.prepare_window_enter(SurfaceId::Inspector);
        state.begin_window_leave(SurfaceId::Inspector);
        assert!(!state.activate_prepared_enter(SurfaceId::Inspector, gate));
        assert!(state.window_is_leaving(SurfaceId::Inspector));
    }

    #[test]
    fn window_motion_frames_and_shared_surface_cancel() {
        let path = temp_config("motion");
        let mut state = state_at(&path);
        state.begin_window_enter(SurfaceId::Popup);
        let (alpha, scale, dy) = state.window_frame(SurfaceId::Popup).expect("enter frame");
        assert!(alpha < 0.5, "enter starts transparent");
        assert!((0.99..1.0).contains(&scale));
        assert!(dy > 4.0, "enter starts 5 px low");
        state.motion_freeze = Some(1.0);
        assert_eq!(
            state.window_frame(SurfaceId::Popup).unwrap(),
            (1.0, 1.0, 0.0)
        );
        state.begin_window_leave(SurfaceId::Popup);
        let leave = state.window_frame(SurfaceId::Popup).unwrap();
        assert_eq!(leave, (0.0, 0.995, 3.0), "frozen at the end of leave");
        // Opening the tooltip (same physical overlay) cancels the popup leave.
        state.begin_window_enter(SurfaceId::Tooltip);
        assert!(!state.window_motion.contains_key(&SurfaceId::Popup));
        assert!(state.window_motion.contains_key(&SurfaceId::Tooltip));
        state.motion_freeze = None;
        assert!(state.window_motion_active());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn defaults_match_the_shipped_config() {
        let path = temp_config("defaults");
        let state = state_at(&path);
        assert_eq!(state.page, MainPage::Summary);
        assert_eq!(state.photo_cols, 3);
        assert!(state.sidebar_collapsed);
        assert_eq!(state.theme, ThemeId::Light, "ui_theme defaults to light");
        assert!(state.devices.is_empty());
        assert!(state.statuses.is_empty());
        assert!(!state.refreshing);
        assert!(state.last_refresh.is_none());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn config_drives_theme_style_and_devices() {
        let path = temp_config("config");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "ui_theme": "dark",
                "photo_cols": 3,
                "sidebar_collapsed": true,
                "last_levels": {"a": 66},
                "devices": [
                    {"id": "a", "label": "A 鼠标", "vid": "1234", "pid": "5678"},
                    {"id": "b", "label": "B 耳机", "bt_addr": "AA:BB:CC:DD:EE:FF"}
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let state = state_at(&path);
        assert_eq!(state.theme, ThemeId::Dark);
        assert_eq!(state.photo_cols, 3);
        assert!(state.sidebar_collapsed);
        assert_eq!(state.devices.len(), 2);
        assert_eq!(state.statuses.len(), 2);

        let first = &state.statuses[0];
        assert_eq!(first.state, BatteryState::Ok, "cached level = connected");
        assert_eq!(first.last, Some(66));
        assert_eq!(first.level, None, "no live reading in the Step 5 stub");
        let second = &state.statuses[1];
        assert_eq!(second.state, BatteryState::Sleep);
        assert_eq!(second.last, None);
        assert_eq!(second.link, "2.4G");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn invalid_photo_columns_fall_back_without_rewriting_config() {
        let path = temp_config("invalid-photo-cols");
        for invalid in [json!(null), json!("3"), json!(3.5)] {
            let saved = json!({"photo_cols": invalid});
            std::fs::write(&path, saved.to_string()).unwrap();
            assert_eq!(state_at(&path).photo_cols, 3, "saved config: {saved}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), saved.to_string());
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn page_columns_and_sidebar_mutators() {
        let path = temp_config("mutators");
        let mut state = state_at(&path);

        assert!(state.set_page(MainPage::Devices));
        assert!(!state.set_page(MainPage::Devices));

        assert!(!state.set_photo_cols(4), "clamped to the current 3 columns");
        assert!(state.set_photo_cols(1));
        assert_eq!(state.photo_cols, 2, "clamped up to 2");
        assert!(!state.set_photo_cols(2));
        assert!(state.set_photo_cols(4));
        assert_eq!(state.photo_cols, 3, "clamped down to 3");

        assert!(state.sidebar_collapsed);
        assert!(state.toggle_sidebar());
        assert!(!state.sidebar_collapsed);

        // Default ui_theme is light; the first toggle persists dark.
        assert_eq!(state.toggle_theme(), ThemeId::Dark);
        assert_eq!(state.store.ui_theme(), UiTheme::Dark);
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["ui_theme"], "dark");
        assert_eq!(saved["photo_cols"], 3);
        assert_eq!(saved["sidebar_collapsed"], false);
        assert!(!state_at(&path).sidebar_collapsed);
        assert_eq!(state.toggle_theme(), ThemeId::Light);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn apply_refresh_merges_levels_and_persists() {
        let path = temp_config("refresh");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "last_levels": {"a": 88, "keep": 12},
                "devices": [
                    {"id": "a", "label": "A", "vid": "1", "pid": "2"},
                    {"id": "b", "label": "B", "vid": "3", "pid": "4"},
                    {"id": "bt", "label": "耳机", "link": "蓝牙"}
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut state = state_at(&path);
        assert!(state.last_refresh.is_none());

        let statuses = vec![
            status("a", BatteryState::Ok, Some(91), None),
            status("b", BatteryState::Ok, Some(42), None),
            status("bt", BatteryState::Absent, None, Some(30)),
        ];
        assert!(state.apply_refresh(statuses));
        assert!(!state.refreshing);
        let stamp = state.last_refresh.as_deref().expect("stamp");
        assert_eq!(stamp.len(), 8, "HH:MM:SS");
        assert_eq!(stamp.as_bytes()[2], b':');
        assert_eq!(state.statuses.len(), 3);
        assert_eq!(state.statuses[0].last, Some(91));
        assert_eq!(state.statuses[1].last, Some(42));
        assert_eq!(state.statuses[2].last, None, "audio drops the stale cache");

        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["last_levels"]["a"], 91);
        assert_eq!(saved["last_levels"]["b"], 42);
        assert_eq!(saved["last_levels"]["keep"], 12, "unrelated cache kept");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn poll_refresh_reads_the_channel_non_blocking() {
        let path = temp_config("poll");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "devices": [{"id": "a", "label": "A", "vid": "1", "pid": "2"}]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut state = state_at(&path);

        // Nothing in flight → no-op.
        assert!(!state.poll_refresh());

        let (sender, receiver) = mpsc::channel();
        state.refresh_rx = Some(receiver);
        state.refreshing = true;
        assert!(!state.poll_refresh(), "empty channel keeps refreshing");

        sender
            .send(vec![status("a", BatteryState::Ok, Some(55), None)])
            .unwrap();
        assert!(state.poll_refresh());
        assert!(!state.refreshing);
        assert!(state.refresh_rx.is_none());
        assert_eq!(state.statuses[0].level, Some(55));
        assert_eq!(state.statuses[0].last, Some(55));
        assert!(state.last_refresh.is_some());
        assert!(!state.poll_refresh(), "receiver consumed");

        // A vanished worker resets the spinner without touching statuses.
        let (sender, receiver) = mpsc::channel::<Vec<DeviceStatus>>();
        state.refresh_rx = Some(receiver);
        state.refreshing = true;
        drop(sender);
        assert!(state.poll_refresh());
        assert!(!state.refreshing);
        assert_eq!(state.statuses[0].level, Some(55));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn begin_refresh_spawns_one_worker_and_completes() {
        let path = temp_config("worker");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "devices": [{"id": "a", "label": "A", "vid": "1", "pid": "2"}]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut state = state_at(&path);

        assert!(state.begin_refresh());
        assert!(state.refreshing);
        assert!(!state.begin_refresh(), "one worker at a time");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while state.refreshing && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
            state.poll_refresh();
        }
        assert!(!state.refreshing, "worker finished");
        assert_eq!(state.statuses.len(), 1);
        assert_eq!(state.statuses[0].id, "a");
        assert!(
            state.statuses[0].state == BatteryState::Error,
            "unprofiled fake device reports Error, got {:?}",
            state.statuses[0].state
        );
        assert!(state.last_refresh.is_some());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn main_page_labels() {
        assert_eq!(MainPage::default(), MainPage::Summary);
        assert_eq!(MainPage::Devices.label(), "设备");
        assert_eq!(MainPage::Settings.label(), "设置");
        assert_eq!(MainPage::Summary.label(), "总览");
    }

    #[test]
    fn save_device_appends_updates_and_rejects_duplicates() {
        let path = temp_config("save-device");
        let mut state = state_at(&path);
        let saved = state
            .save_device(
                json!({"id": "abcd1234", "label": "示例 M1", "vid": "34D2", "pid": "0010"}),
                None,
            )
            .unwrap();
        assert_eq!(saved["id"], "abcd1234");
        assert_eq!(state.devices.len(), 1);
        assert_eq!(state.statuses.len(), 1);

        // Same hardware without a matched id → Store dedupe error, not a dup row.
        let duplicate = state.save_device(
            json!({"id": "other", "label": "重复", "vid": "34D2", "pid": "0010"}),
            None,
        );
        assert!(duplicate.is_err());
        assert_eq!(state.devices.len(), 1);

        // Matched device → in-place update, id preserved.
        state
            .save_device(
                json!({"id": "ignored", "label": "改名", "vid": "34D2", "pid": "0010"}),
                Some("abcd1234"),
            )
            .unwrap();
        assert_eq!(state.devices.len(), 1);
        assert_eq!(state.devices[0]["id"], "abcd1234");
        assert_eq!(state.devices[0]["label"], "改名");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn card_preview_updates_only_its_target_without_saving() {
        let path = temp_config("card-preview");
        std::fs::write(
            &path,
            r#"{"devices":[{"id":"a","card_dx":2},{"id":"b","card_dx":3}]}"#,
        )
        .unwrap();
        let mut state = state_at(&path);
        state.inspector_target = Some("a".into());
        let changes = Map::from_iter([("card_dx".into(), json!(17))]);
        assert!(state.set_card_preview("a", changes));
        assert_eq!(
            state.card_device_for_display(&state.devices[0])["card_dx"],
            17
        );
        assert_eq!(
            state.card_device_for_display(&state.devices[1])["card_dx"],
            3
        );
        assert_eq!(Store::load_at(path).devices()[0]["card_dx"], 2);
        state.inspector_target = Some("b".into());
        assert_eq!(
            state.card_device_for_display(&state.devices[0])["card_dx"],
            2
        );
    }

    #[test]
    fn save_device_fields_and_background_keys_hit_the_store() {
        let path = temp_config("save-fields");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "devices": [{"id": "a", "label": "A", "vid": "1", "pid": "2"}]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut state = state_at(&path);
        let mut fields = Map::new();
        fields.insert("card_name".to_owned(), json!("A 定制"));
        fields.insert("color".to_owned(), json!("purple"));
        state.save_device_fields("a", fields).unwrap();
        assert_eq!(state.devices[0]["card_name"], "A 定制");
        assert_eq!(state.devices[0]["color"], "purple");

        state
            .save_background_settings(&[
                ("bg_ratio", 1.75),
                ("bg_dx", -12.0),
                ("bg_dy", 8.0),
                ("bg_blur", 4.0),
                ("bg_dim", 20.0),
                ("bg_rot", 90.0),
            ])
            .unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["bg_ratio"], 1.75);
        assert_eq!(saved["bg_rot"].as_f64(), Some(90.0));
        assert_eq!(saved["devices"][0]["card_name"], "A 定制");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn test_popup_is_queued_without_replacing_real_alert_or_blinking() {
        let path = temp_config("test-popup");
        let mut state = state_at(&path);
        state.store.set("alert_mode", json!("both")).unwrap();
        alerts::enqueue(&mut state.alerts, AlertPayload::new("设备", 10, None));
        alerts::enqueue_test(&mut state.alerts, Some(String::new()));
        let t = Instant::now();
        assert!(
            matches!(state.poll_alert_tick(t).as_slice(), [AlertTick::Show(p)] if p.battery == 10)
        );
        assert!(
            matches!(state.poll_alert_tick(t + Duration::from_millis(ALERT_DISPLAY_MS)).as_slice(),
            [AlertTick::Hide, AlertTick::ShowTest { payload, sound: Some(file) }]
                if payload.device == "设备" && payload.battery == 20 && file.is_empty())
        );
    }

    #[test]
    fn cosmetic_edit_keeps_live_reading_and_survives_stale_worker_result() {
        let path = temp_config("appearance");
        let mut state = state_at(&path);
        state
            .store
            .save_devices(vec![json!({"id": "a", "label": "A"})])
            .unwrap();
        state.reload_devices();
        let mut reading = status("a", BatteryState::Ok, Some(73), None);
        reading.charging = true;
        state.apply_refresh(vec![reading.clone()]);
        state
            .save_device_fields(
                "a",
                Map::from_iter([
                    ("icon".to_owned(), json!("keyboard")),
                    ("color".to_owned(), json!("purple")),
                ]),
            )
            .unwrap();
        assert_eq!(state.statuses[0].level, Some(73));
        assert!(state.statuses[0].charging);
        reading.level = Some(79);
        state.apply_refresh(vec![reading]);
        assert_eq!(state.statuses[0].level, Some(79));
        assert_eq!(state.statuses[0].icon, "keyboard");
        assert_eq!(state.statuses[0].color, "purple");
        assert_eq!(Store::load_at(&path).devices()[0]["icon"], "keyboard");
    }

    #[test]
    fn alert_tick_shows_once_and_hides_at_the_display_window() {
        let path = temp_config("alert-tick");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "notify_low": true,
                "notify_level": 20,
                "alert_mode": "popup",
                "alert_sound": false,
                "devices": [{"id": "a", "label": "A 鼠标", "vid": "1", "pid": "2"}]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut state = state_at(&path);
        assert!(state.apply_refresh(vec![status("a", BatteryState::Ok, Some(10), None)]));
        assert_eq!(state.alerts.len(), 1, "low reading queued");
        assert!(state.current_alert.is_none());
        assert!(!state.alert_showing);

        let t0 = Instant::now();
        let ticks = state.poll_alert_tick(t0);
        assert_eq!(ticks.len(), 1);
        match &ticks[0] {
            AlertTick::Show(payload) => {
                assert_eq!(payload.device, "a");
                assert_eq!(payload.battery, 10);
                assert_eq!(payload.color.as_deref(), Some("red"));
            }
            other => panic!("expected Show, got {other:?}"),
        }
        assert!(state.alert_showing);
        assert_eq!(state.current_alert.as_ref().map(|p| p.battery), Some(10));
        assert_eq!(state.alerts.len(), 0, "showing payload left the queue");

        // Inside the 5850 ms timeline nothing else is emitted.
        assert!(
            state
                .poll_alert_tick(t0 + Duration::from_millis(ALERT_DISPLAY_MS - 1))
                .is_empty()
        );
        // At the deadline the capsule hides; the queue is empty so no next Show.
        assert_eq!(
            state.poll_alert_tick(t0 + Duration::from_millis(ALERT_DISPLAY_MS)),
            vec![AlertTick::Hide]
        );
        assert!(!state.alert_showing);
        assert!(state.current_alert.is_none());
        // No duplicate alert on the next tick.
        assert!(
            state
                .poll_alert_tick(t0 + Duration::from_millis(ALERT_DISPLAY_MS + 60))
                .is_empty()
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn alert_tick_advances_to_the_next_queued_payload() {
        let path = temp_config("alert-next");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "notify_low": true,
                "notify_level": 20,
                "alert_mode": "popup",
                "devices": [
                    {"id": "a", "label": "A", "vid": "1", "pid": "2"},
                    {"id": "b", "label": "B", "vid": "3", "pid": "4"}
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut state = state_at(&path);
        assert!(state.apply_refresh(vec![
            status("a", BatteryState::Ok, Some(10), None),
            status("b", BatteryState::Ok, Some(15), None),
        ]));
        assert_eq!(state.alerts.len(), 2, "two devices queued in order");

        let t0 = Instant::now();
        let first = state.poll_alert_tick(t0);
        assert_eq!(first.len(), 1);
        assert!(matches!(&first[0], AlertTick::Show(p) if p.device == "a"));
        assert_eq!(state.alerts.len(), 1, "second payload still waiting");

        // Display window ends: hide, then immediately show the next payload.
        let next = state.poll_alert_tick(t0 + Duration::from_millis(ALERT_DISPLAY_MS));
        assert_eq!(next.len(), 2);
        assert_eq!(next[0], AlertTick::Hide);
        assert!(matches!(&next[1], AlertTick::Show(p) if p.device == "b" && p.battery == 15));
        assert_eq!(
            state.current_alert.as_ref().map(|p| p.device.as_str()),
            Some("b")
        );
        assert!(state.alert_showing);
        assert_eq!(
            state.alert_started,
            Some(t0 + Duration::from_millis(ALERT_DISPLAY_MS))
        );
        assert!(state.alerts.is_empty());

        let done = state.poll_alert_tick(t0 + Duration::from_millis(ALERT_DISPLAY_MS * 2));
        assert_eq!(done, vec![AlertTick::Hide]);
        assert!(!state.alert_showing);
        assert!(state.current_alert.is_none());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn tray_mode_blinks_without_a_capsule() {
        let path = temp_config("alert-tray");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "notify_low": true,
                "notify_level": 20,
                "alert_mode": "tray",
                "tray_blink_seconds": 30,
                "tray_icon_style": "ring",
                "devices": [{"id": "a", "label": "A", "vid": "1", "pid": "2"}]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut state = state_at(&path);
        assert!(state.apply_refresh(vec![status("a", BatteryState::Ok, Some(15), None)]));
        assert!(state.alerts.is_empty(), "tray mode never queues a capsule");
        assert!(state.current_alert.is_none());
        assert!(!state.alert_showing);

        let ticks = state.poll_alert_tick(Instant::now());
        assert_eq!(
            ticks,
            vec![AlertTick::Blink {
                seconds: 30,
                style: IconStyle::Ring,
            }]
        );
        assert!(
            state.poll_alert_tick(Instant::now()).is_empty(),
            "one blink per evaluation"
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
