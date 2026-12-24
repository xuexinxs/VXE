//! Card-inspector surface (Step 6B window, Step 7B persistence): 400 × 630.
//!
//! The first
//! configured device (or the current target) is the edit target. Step 7B wires
//! the picture pipeline and the save path:
//!
//! * 选择图片 opens the Win32 file dialog ([`images::pick_image_path`]), shrinks
//!   the file to a 1024 px long edge (PNG/JPEG) on a worker thread and stages it;
//! * 清除图片 stages a delete; both changes only touch disk in 保存;
//! * 保存 writes `card-images/<id>.dat` (data URL), patches the changed card
//!   fields into `config.devices[]` through [`AppState::save_device_fields`] and
//!   hides the window; 取消 / the title-bar close hide without writing.

use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, FontWeight, Hsla, IntoElement, Rgba,
    ScrollHandle, SharedString, Subscription, Window, canvas, div, fill, point, px, size,
    solid_background,
};
use serde_json::{Map, Value, json};
use vxe_core::surface::SurfaceId;
use vxe_core::ui_logic::{
    BandColors, BatteryBand, COLOR_KEYS, CardConfig, CardFields, ColorKey, DeviceIcon, band_color,
    card_view,
};
use vxe_ui::Theme;
use vxe_ui::Tokens;
use vxe_ui::icons::LineIconName;
use vxe_ui::metrics::Metrics;
use vxe_ui::primitives::PressExt;
use vxe_ui::primitives::{
    ButtonSize, ControlStyle, PillButtonVariant, TextField, icon_button, pill_button,
    pill_button_fill, slider, text_field, toggle_switch,
};
use vxe_ui::text::{FONT_BODY, FONT_NUM, TextSpec};

use crate::services::images::{self, PreparedImage};
use crate::state::{AppAction, AppState};
use crate::views::{AuxiliaryBackdrop, window_motion};

// ---------------------------------------------------------------------------
// Design geometry (400 × 630)
// ---------------------------------------------------------------------------

/// Design width.
#[cfg(test)]
pub const INSPECTOR_WIDTH: f32 = 400.0;
/// Design height.
#[cfg(test)]
pub const INSPECTOR_HEIGHT: f32 = 630.0;
/// Window corner radius.
pub const INSPECTOR_RADIUS: f32 = 18.0;
/// Header height.
pub const INSPECTOR_HEADER_H: f32 = 86.0;
/// Scrollable body viewport: `630 − 78` (no footer).
#[cfg(test)]
pub const INSPECTOR_BODY_H: f32 = 544.0;
/// Thumbnail block height.
pub const INSPECTOR_THUMB_H: f32 = 112.0;
/// Scroll thumb hide delay.
const SCROLL_HIDE_MS: u64 = 950;

fn inspector_scroll_thumb(
    viewport: f32,
    max: f32,
    offset: f32,
) -> vxe_ui::primitives::ScrollThumbGeometry {
    vxe_ui::primitives::scroll_thumb_geometry(viewport, viewport + max, offset)
}

/// Rotation presets shown as the segmented control (`0/90/180/270`).
#[cfg(test)]
pub const ROTATIONS: [u16; 4] = [0, 90, 180, 270];

/// Ratio slider lower bound (`1 %`).
pub const RATIO_MIN: f32 = 1.0;
/// Ratio slider upper bound (`100 %`).
pub const RATIO_MAX: f32 = 100.0;
/// Offset slider bounds (`-40..40`).
pub const OFFSET_LIMIT: f32 = 40.0;

// ---------------------------------------------------------------------------
// Pure draft
// ---------------------------------------------------------------------------

/// Local edit draft (never written back in Step 6).
#[derive(Clone, Debug, PartialEq)]
pub struct InspectorDraft {
    /// Card brand text.
    pub brand: String,
    /// Device name text (the editable field).
    pub name: String,
    /// Vertical watermark text.
    pub wm: String,
    /// Image long-edge ratio in percent.
    pub ratio: f32,
    /// Horizontal offset.
    pub dx: f32,
    /// Vertical offset.
    pub dy: f32,
    /// Rotation in degrees (range slider, `-180..=180`).
    pub rotation: f32,
    /// Picture shadow toggle.
    pub shadow: bool,
    /// Bottom glow toggle.
    pub glow: bool,
    /// `显示字段 · 连接方式`.
    pub link: bool,
    /// `显示字段 · 设备标识`.
    pub ident: bool,
    /// `显示字段 · 供电状态`.
    pub power: bool,
    /// Accent palette key.
    pub color: ColorKey,
    /// Per-band battery colour overrides (`None` = follow the global palette).
    pub colors: BandColors,
    /// Device silhouette.
    pub icon: DeviceIcon,
    /// Whether a custom card image is configured.
    pub has_image: bool,
}

impl Default for InspectorDraft {
    fn default() -> Self {
        Self {
            brand: String::new(),
            name: String::new(),
            wm: String::new(),
            ratio: 80.0,
            dx: 0.0,
            dy: 0.0,
            rotation: 0.0,
            shadow: true,
            glow: true,
            link: true,
            ident: true,
            power: true,
            color: ColorKey::Blue,
            colors: BandColors::default(),
            icon: DeviceIcon::Mouse,
            has_image: false,
        }
    }
}

/// Clamp the image ratio to `1..=100` percent (integer, NaN → 80).
pub fn clamp_ratio(value: f32) -> f32 {
    if value.is_finite() {
        value.round().clamp(RATIO_MIN, RATIO_MAX)
    } else {
        80.0
    }
}

/// Clamp a card offset to `-40..=40` (integer, NaN → 0).
pub fn clamp_offset(value: f32) -> f32 {
    if value.is_finite() {
        value.round().clamp(-OFFSET_LIMIT, OFFSET_LIMIT)
    } else {
        0.0
    }
}

/// Snap a free angle into the nearest `0/90/180/270` preset.
#[cfg(test)]
pub fn snap_rotation(deg: f32) -> u16 {
    if !deg.is_finite() {
        return 0;
    }
    let steps = ((deg / 90.0).round() as i64).rem_euclid(4);
    (steps * 90) as u16
}

/// Clamp a free rotation angle into `-180..=180` degrees (integer, NaN → 0).
pub fn clamp_rotation(deg: f32) -> f32 {
    if deg.is_finite() {
        deg.round().clamp(-180.0, 180.0)
    } else {
        0.0
    }
}

fn text_of(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn number_of(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

fn bool_of(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

fn fields_of(value: &Value) -> CardFields {
    let Some(fields) = value.get("card_fields") else {
        return CardFields::default();
    };
    CardFields {
        link: fields.get("link").and_then(Value::as_bool).unwrap_or(true),
        ident: fields.get("ident").and_then(Value::as_bool).unwrap_or(true),
        power: fields.get("power").and_then(Value::as_bool).unwrap_or(true),
    }
}

impl InspectorDraft {
    /// Build the draft from one `config.devices[]` entry (clamped).
    pub fn from_value(value: &Value) -> Self {
        let config = CardConfig {
            id: text_of(value, "id"),
            label: text_of(value, "label"),
            icon: DeviceIcon::from_str(&text_of(value, "icon")),
            profile: text_of(value, "profile"),
            link: text_of(value, "link"),
            card_brand: text_of(value, "card_brand"),
            card_name: text_of(value, "card_name"),
            card_wm: text_of(value, "card_wm"),
            card_ratio: number_of(value, "card_ratio"),
            card_dx: number_of(value, "card_dx"),
            card_dy: number_of(value, "card_dy"),
            card_rot: number_of(value, "card_rot"),
            card_shadow: bool_of(value, "card_shadow"),
            card_glow: bool_of(value, "card_glow"),
            card_fields: Some(fields_of(value)),
        };
        let view = card_view(&config);
        Self {
            brand: view.brand,
            name: view.name,
            wm: view.wm,
            ratio: clamp_ratio(view.ratio as f32),
            dx: clamp_offset(view.dx as f32),
            dy: clamp_offset(view.dy as f32),
            rotation: clamp_rotation(view.rot as f32),
            shadow: view.shadow,
            glow: view.glow,
            link: view.fields.link,
            ident: view.fields.ident,
            power: view.fields.power,
            color: ColorKey::from_str(&text_of(value, "color")).unwrap_or(ColorKey::Blue),
            colors: super::panels::band_colors_from(value.get("colors").and_then(Value::as_object)),
            icon: view.icon,
            has_image: text_of(value, "card_img") == "custom",
        }
    }

    /// Set the image ratio; returns `true` when the draft changed.
    pub fn set_ratio(&mut self, value: f32) -> bool {
        let next = clamp_ratio(value);
        if (next - self.ratio).abs() < f32::EPSILON {
            return false;
        }
        self.ratio = next;
        true
    }

    /// Set the horizontal offset.
    pub fn set_dx(&mut self, value: f32) -> bool {
        let next = clamp_offset(value);
        if (next - self.dx).abs() < f32::EPSILON {
            return false;
        }
        self.dx = next;
        true
    }

    /// Set the vertical offset.
    pub fn set_dy(&mut self, value: f32) -> bool {
        let next = clamp_offset(value);
        if (next - self.dy).abs() < f32::EPSILON {
            return false;
        }
        self.dy = next;
        true
    }

    /// Set the free rotation angle (`-180..=180` degrees).
    pub fn set_rotation(&mut self, deg: f32) -> bool {
        let next = clamp_rotation(deg);
        if (next - self.rotation).abs() < f32::EPSILON {
            return false;
        }
        self.rotation = next;
        true
    }

    /// Centre the image (both offsets zero).
    pub fn center(&mut self) -> bool {
        let changed = self.dx != 0.0 || self.dy != 0.0;
        self.dx = 0.0;
        self.dy = 0.0;
        changed
    }

    /// Pick a display-field toggle.
    pub fn set_field(&mut self, field: DisplayField, value: bool) -> bool {
        let slot = match field {
            DisplayField::Link => &mut self.link,
            DisplayField::Ident => &mut self.ident,
            DisplayField::Power => &mut self.power,
        };
        if *slot == value {
            return false;
        }
        *slot = value;
        true
    }

    /// Field values in the `link/ident/power` order used by the logs.
    pub fn fields(&self) -> [bool; 3] {
        [self.link, self.ident, self.power]
    }
}

/// Which bottom-line field a toggle controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DisplayField {
    /// 连接方式.
    Link,
    /// 设备标识.
    Ident,
    /// 供电状态.
    Power,
}

impl DisplayField {
    /// Label shown in the settings row.
    pub fn label(self) -> &'static str {
        match self {
            DisplayField::Link => "连接方式",
            DisplayField::Ident => "设备标识",
            DisplayField::Power => "供电状态",
        }
    }
}

/// Patch of the card fields that actually changed since the window opened.
///
/// Only changed keys are written, mirroring the inspector's
/// commit-on-change behaviour (an untouched `card_brand` keeps following the
/// configured label instead of being frozen to its derived value).
pub fn draft_patch(initial: &InspectorDraft, current: &InspectorDraft) -> Map<String, Value> {
    let mut fields = Map::new();
    if initial.brand != current.brand {
        fields.insert("card_brand".to_owned(), Value::from(current.brand.clone()));
    }
    if initial.name != current.name {
        fields.insert("card_name".to_owned(), Value::from(current.name.clone()));
    }
    if initial.wm != current.wm {
        fields.insert("card_wm".to_owned(), Value::from(current.wm.clone()));
    }
    if initial.ratio != current.ratio {
        fields.insert("card_ratio".to_owned(), Value::from(current.ratio as f64));
    }
    if initial.dx != current.dx {
        fields.insert("card_dx".to_owned(), Value::from(current.dx as f64));
    }
    if initial.dy != current.dy {
        fields.insert("card_dy".to_owned(), Value::from(current.dy as f64));
    }
    if initial.rotation != current.rotation {
        fields.insert(
            "card_rot".to_owned(),
            Value::from(f64::from(current.rotation)),
        );
    }
    if initial.shadow != current.shadow {
        fields.insert("card_shadow".to_owned(), Value::Bool(current.shadow));
    }
    if initial.glow != current.glow {
        fields.insert("card_glow".to_owned(), Value::Bool(current.glow));
    }
    if initial.fields() != current.fields() {
        fields.insert(
            "card_fields".to_owned(),
            json!({
                "link": current.link,
                "ident": current.ident,
                "power": current.power,
            }),
        );
    }
    if initial.color != current.color {
        fields.insert(
            "color".to_owned(),
            Value::from(current.color.as_str().to_owned()),
        );
    }
    if initial.colors != current.colors {
        let mut colors = Map::new();
        for band in BatteryBand::ALL {
            if let Some(key) = current.colors.get(band) {
                colors.insert(band.as_str().to_owned(), Value::from(key.as_str()));
            }
        }
        fields.insert("colors".to_owned(), Value::Object(colors));
    }
    if initial.icon != current.icon {
        fields.insert(
            "icon".to_owned(),
            Value::from(current.icon.as_str().to_owned()),
        );
    }
    fields
}

fn inspector_device<'a>(devices: &'a [Value], target: Option<&str>) -> Option<&'a Value> {
    match target {
        Some(id) => devices
            .iter()
            .find(|device| device.get("id").and_then(Value::as_str) == Some(id)),
        None => devices.first(),
    }
}

fn palette_token(key: ColorKey) -> &'static str {
    match key {
        ColorKey::Blue => "pal-blue",
        ColorKey::Red => "pal-red",
        ColorKey::Green => "pal-green",
        ColorKey::Purple => "pal-purple",
        ColorKey::Amber => "pal-amber",
        ColorKey::Cyan => "pal-cyan",
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

/// The card-settings root view.
pub struct InspectorView {
    state: Entity<AppState>,
    target: Option<String>,
    draft: InspectorDraft,
    initial: InspectorDraft,
    image_status: Option<String>,
    image_busy: bool,
    image_rx: Option<Receiver<Result<PreparedImage, String>>>,
    name_field: Entity<TextField>,
    wm_field: Entity<TextField>,
    scroll: ScrollHandle,
    scroll_generation: u64,
    scroll_active_until_ms: f64,
    backdrop: AuxiliaryBackdrop,
    resize_gate: crate::views::ResizeBakeGate,
    _state_observation: Subscription,
}

impl InspectorView {
    /// Build the view; the first configured device becomes the target.
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observation = cx.observe(&state, |_view, _state, cx| cx.notify());
        let theme = Theme::from_id(state.read(cx).theme);
        let style = ControlStyle::new(theme, Metrics::default());
        let (target, mut draft) = {
            let app = state.read(cx);
            match inspector_device(&app.devices, app.inspector_target.as_deref()) {
                Some(device) => (
                    device.get("id").and_then(Value::as_str).map(str::to_owned),
                    InspectorDraft::from_value(device),
                ),
                None => (None, InspectorDraft::default()),
            }
        };
        if let Some(id) = &target {
            draft.has_image = images::card_image_exists(id);
        }
        let weak = cx.weak_entity();
        let weak_blur = weak.clone();
        let weak_wm = weak.clone();
        let weak_wm_blur = weak.clone();
        let name_field = cx.new(|cx| {
            text_field(
                window,
                cx,
                "设备名称",
                move |text, _, cx| {
                    if let Some(view) = weak.upgrade() {
                        view.update(cx, |view, cx| {
                            view.draft.name = text.to_owned();
                            cx.notify();
                        });
                    }
                },
                move |_, _, cx| {
                    if let Some(view) = weak_blur.upgrade() {
                        view.update(cx, |view, cx| view.commit_now(cx));
                    }
                },
                style,
            )
        });
        name_field.update(cx, |field, cx| {
            field.set_value(draft.name.clone(), window, cx);
        });
        let wm_field = cx.new(|cx| {
            text_field(
                window,
                cx,
                "竖排文字",
                move |text, _, cx| {
                    if let Some(view) = weak_wm.upgrade() {
                        view.update(cx, |view, cx| {
                            view.draft.wm = text.to_owned();
                            cx.notify();
                        });
                    }
                },
                move |_, _, cx| {
                    if let Some(view) = weak_wm_blur.upgrade() {
                        view.update(cx, |view, cx| view.commit_now(cx));
                    }
                },
                style,
            )
        });
        wm_field.update(cx, |field, cx| {
            field.set_value(draft.wm.clone(), window, cx);
        });
        println!(
            "[inspector] view target={} device={}",
            target.as_deref().unwrap_or("-"),
            draft.name
        );
        Self {
            state,
            target,
            initial: draft.clone(),
            draft,
            image_status: None,
            image_busy: false,
            image_rx: None,
            name_field,
            wm_field,
            scroll: ScrollHandle::new(),
            scroll_generation: 0,
            scroll_active_until_ms: 0.0,
            backdrop: AuxiliaryBackdrop::default(),
            resize_gate: crate::views::ResizeBakeGate::new(),
            _state_observation: observation,
        }
    }

    fn pick_image(&mut self, cx: &mut Context<Self>) {
        if self.image_busy {
            return;
        }
        let Some(id) = self.target.clone() else {
            self.image_status = Some("暂无设备 · 无法选择图片".to_owned());
            cx.notify();
            return;
        };
        self.image_busy = true;
        let selection = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择图片".into()),
        });
        cx.notify();
        cx.spawn(async move |view, cx| {
            let selected = selection.await;
            let _ = view.update(cx, |view, cx| {
                if view.target.as_deref() != Some(id.as_str()) {
                    return;
                }
                view.image_busy = false;
                match selected {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            view.read_image(path, &id, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => view.image_status = Some(format!("无法选择图片：{error}")),
                    Err(error) => view.image_status = Some(format!("图片选择已中断：{error}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn read_image(&mut self, path: std::path::PathBuf, id: &str, cx: &mut Context<Self>) {
        println!(
            "[inspector] image picked device={id} path={}",
            path.display()
        );
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("vxe-card-image".to_owned())
            .spawn(move || {
                let _ = sender.send(images::prepare_card_image_from_path(&path));
            });
        match spawned {
            Ok(_) => {
                self.image_busy = true;
                self.image_status = Some("正在读取图片…".to_owned());
                self.image_rx = Some(receiver);
                self.pump(cx);
            }
            Err(error) => {
                self.image_status = Some(format!("图片线程不可用：{error}"));
            }
        }
        cx.notify();
    }

    /// Poll the picture worker without blocking the UI thread.
    fn pump(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let keep = view
                    .update(cx, |view, cx| {
                        if view.apply_image_worker(cx) {
                            cx.notify();
                        }
                        view.image_rx.is_some()
                    })
                    .unwrap_or_default();
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply_image_worker(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(receiver) = self.image_rx.take() else {
            return false;
        };
        match receiver.try_recv() {
            Ok(Ok(image)) => {
                self.image_busy = false;
                self.draft.has_image = true;
                // The picked picture is written immediately.
                let Some(id) = self.target.clone() else {
                    return true;
                };
                match images::write_card_image(&id, &image) {
                    Ok(path) => {
                        println!(
                            "[inspector] card image written {} ({}×{})",
                            path.display(),
                            image.width,
                            image.height
                        );
                        self.commit_fields(cx, [("card_img", Value::from("custom"))]);
                        self.image_status = None;
                    }
                    Err(message) => {
                        self.image_status = Some(format!("图片保存失败：{message}"));
                    }
                }
                true
            }
            Ok(Err(message)) => {
                self.image_busy = false;
                self.image_status = Some(format!("图片读取失败：{message}"));
                true
            }
            Err(TryRecvError::Empty) => {
                self.image_rx = Some(receiver);
                false
            }
            Err(TryRecvError::Disconnected) => {
                self.image_busy = false;
                self.image_status = Some("图片线程异常结束".to_owned());
                true
            }
        }
    }

    /// Patch extra fields onto the device through the shared save path.
    fn commit_fields(
        &mut self,
        cx: &mut Context<Self>,
        fields: impl IntoIterator<Item = (&'static str, Value)>,
    ) {
        let Some(id) = self.target.clone() else {
            return;
        };
        let mut map = Map::new();
        for (key, value) in fields {
            map.insert(key.to_owned(), value);
        }
        if map.is_empty() {
            return;
        }
        if let Err(message) = self.state.update(cx, |app, cx| {
            app.save_device_fields(&id, map)?;
            cx.notify();
            Ok::<(), String>(())
        }) {
            eprintln!("[inspector] live save failed device={id}: {message}");
        }
    }

    /// Commit the draft diff to the store immediately (on slider release /
    /// toggle / text blur; there is no footer).
    fn commit_now(&mut self, cx: &mut Context<Self>) {
        let fields = draft_patch(&self.initial, &self.draft);
        let Some(id) = self.target.clone() else {
            return;
        };
        match self.state.update(cx, |app, cx| {
            if !fields.is_empty() {
                app.save_device_fields(&id, fields)?;
            }
            app.set_card_preview(&id, Map::new());
            cx.notify();
            Ok::<(), String>(())
        }) {
            Ok(()) => self.initial = self.draft.clone(),
            Err(message) => eprintln!("[inspector] live save failed device={id}: {message}"),
        }
    }

    fn preview_draft(&self, cx: &mut Context<Self>) {
        let Some(id) = self.target.as_deref() else {
            return;
        };
        let fields = draft_patch(&self.initial, &self.draft);
        self.state.update(cx, |app, cx| {
            if app.set_card_preview(id, fields) {
                cx.notify();
            }
        });
    }

    /// `恢复默认`: reset every card-view field, then commit.
    fn restore_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.image_busy {
            return;
        }
        self.stage_clear(cx);
        if self.image_status.is_some() {
            return;
        }
        self.draft = InspectorDraft::default();
        let name = self.draft.name.clone();
        let wm = self.draft.wm.clone();
        self.name_field
            .update(cx, |field, cx| field.set_value(name, window, cx));
        self.wm_field
            .update(cx, |field, cx| field.set_value(wm, window, cx));
        self.commit_now(cx);
        cx.notify();
    }

    fn stage_clear(&mut self, cx: &mut Context<Self>) {
        if self.image_busy {
            return;
        }
        self.draft.has_image = false;
        let Some(id) = self.target.clone() else {
            return;
        };
        match images::clear_card_image(&id) {
            Ok(removed) => {
                println!("[inspector] card image cleared device={id} removed={removed}");
                self.commit_fields(cx, [("card_img", Value::from(""))]);
                self.image_status = None;
            }
            Err(message) => {
                self.image_status = Some(format!("图片清除失败：{message}"));
            }
        }
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        // No footer: every edit and the picture writes
        // happen immediately; closing the window just closes it.
        self.commit_now(cx);
        crate::state::send_global_action(AppAction::Hide(vxe_core::surface::SurfaceId::Inspector));
        cx.notify();
    }
}


impl InspectorView {
    fn render_minimal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let (theme_id, motion) = {
            let app = self.state.read(cx);
            (
                app.theme,
                window_motion::panel_frame(app, SurfaceId::Inspector, window),
            )
        };
        let pal = crate::views::minimal_style::pal(theme_id);
        let metrics = window_motion::metrics(Metrics::default(), &motion);
        let ink: Hsla = pal.ink;
        let ink2: Hsla = pal.ink2;
        let ink3: Hsla = pal.ink3;
        let card = div()
            .relative()
            .size_full()
            .rounded(px(metrics.s(16.0)))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.line)
            .font_family(FONT_BODY)
            .flex()
            .flex_col()
            .p(px(metrics.s(22.0)))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text_el(
                        "卡片设置",
                        TextSpec::new(FONT_BODY, 18.0, FontWeight::BOLD),
                        ink,
                    ))
                    .child(
                        div()
                            .id("min-inspector-close")
                            .flex_none()
                            .size(px(metrics.s(30.0)))
                            .rounded(px(metrics.s(8.0)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover))
                            .on_click(|_, _, _| {
                                crate::state::send_global_action(AppAction::Hide(
                                    SurfaceId::Inspector,
                                ))
                            })
                            .child(vxe_ui::icons::line_icon(
                                vxe_ui::icons::LineIconName::Close,
                                metrics.s(14.0),
                                ink2,
                            )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(metrics.s(8.0)))
                    .child(vxe_ui::icons::line_icon(
                        vxe_ui::icons::LineIconName::Sliders,
                        metrics.s(28.0),
                        ink3,
                    ))
                    .child(text_el(
                        "极简风格不提供卡片外观编辑",
                        TextSpec::new(FONT_BODY, 15.0, FontWeight::SEMIBOLD),
                        ink,
                    ))
                    .child(text_el(
                        "设备卡片固定显示图标、电量与连接状态。",
                        TextSpec::new(FONT_BODY, 12.5, FontWeight::NORMAL),
                        ink3,
                    )),
            );
        window_motion::wrap_panel(
            self.state.read(cx),
            SurfaceId::Inspector,
            card,
            &motion,
            metrics,
        )
    }
}

impl Render for InspectorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .state
            .read(cx)
            .awaiting_panel_bounds(SurfaceId::Inspector)
        {
            return div().size_full();
        }
        let minimal = {
            let app = self.state.read(cx);
            let minimal = crate::views::minimal_style::is_minimal(&app.store);
            crate::views::minimal_style::sync_button_motion(minimal);
            minimal
        };
        if minimal {
            return self.render_minimal(window, cx);
        }
        let (theme, devices, motion, requested_target, channels) = {
            let app = self.state.read(cx);
            let target = app.inspector_target.as_deref().or(self.target.as_deref());
            let channels = target
                .and_then(|target| app.statuses.iter().find(|status| status.id == target))
                .map(|status| status.channels.clone())
                .unwrap_or_default();
            (
                Theme::from_id(app.theme),
                app.devices.clone(),
                window_motion::panel_frame(app, SurfaceId::Inspector, window),
                app.inspector_target.clone(),
                channels,
            )
        };
        let tokens = theme.tokens;
        let metrics = window_motion::metrics(Metrics::default(), &motion);
        let style = ControlStyle::new(theme, metrics);
        let settled = self.resize_gate.settled(motion.panel_size(window), cx);
        let (backdrop, label) = self.backdrop.panel_texture(
            theme,
            window,
            self.state.read(cx),
            motion,
            INSPECTOR_RADIUS,
            settled,
        );
        let window_size = motion.panel_size(window);
        let ink: Hsla = tokens.ink().into();
        let ink2: Hsla = tokens.ink2().into();
        let ink3: Hsla = tokens.ink3().into();
        let line = tokens.color("card-line");
        let entity = cx.entity();
        let close_view = entity.clone();

        let device = inspector_device(
            &devices,
            requested_target.as_deref().or(self.target.as_deref()),
        )
        .cloned();
        let id = device
            .as_ref()
            .and_then(|d| d.get("id"))
            .and_then(Value::as_str);
        if self.target.as_deref() != id {
            self.target = id.map(str::to_owned);
            self.draft = device
                .as_ref()
                .map(InspectorDraft::from_value)
                .unwrap_or_default();
            self.draft.has_image = id.is_some_and(images::card_image_exists);
            self.initial = self.draft.clone();
            self.image_rx = None;
            self.image_busy = false;
            self.image_status = None;
            self.name_field.update(cx, |field, cx| {
                field.set_value(self.draft.name.clone(), window, cx)
            });
            self.wm_field.update(cx, |field, cx| {
                field.set_value(self.draft.wm.clone(), window, cx)
            });
        }
        let subtitle = device
            .as_ref()
            .map(|device| text_of(device, "label"))
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| "请选择一张卡片进行设置".to_owned());
        if let Some(device) = &device
            && let Some(id) = device.get("id").and_then(Value::as_str)
        {
            self.target = Some(id.to_owned());
        }

        let header = div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(metrics.s(INSPECTOR_HEADER_H)))
            .when(device.is_some() && !motion.transitioning(), |el| {
                el.on_mouse_down(gpui::MouseButton::Left, crate::shell::drag_caption)
            })
            .px(px(metrics.s(22.0)))
            .pt(px(metrics.s(20.0)))
            .pb(px(metrics.s(16.0)))
            .flex()
            .items_center()
            .gap(px(metrics.s(10.0)))
            .border_b_1()
            .border_color(tokens.color("line"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.0))
                    .child(text_el(
                        "卡片设置",
                        TextSpec::new(FONT_BODY, 21.0, FontWeight::BOLD),
                        ink,
                    ))
                    .child(div().mt(px(metrics.s(4.0))).truncate().child(text_el(
                        subtitle,
                        TextSpec::new(FONT_BODY, 14.5, FontWeight::NORMAL),
                        ink2,
                    ))),
            )
            .child(div().flex_1())
            .child(div().flex_none().occlude().child(icon_button(
                "inspector-close",
                LineIconName::Close,
                32,
                PillButtonVariant::Ghost,
                false,
                move |_, _, cx| close_view.update(cx, |view, cx| view.save(cx)),
                style,
            )));

        let body: AnyElement = if device.is_some() {
            let mut sections: Vec<AnyElement> = Vec::new();

            if !channels.is_empty() {
                let mut rows = div().flex().flex_col().gap(px(metrics.s(8.0)));
                for channel in &channels {
                    let value = format!(
                        "{}%{}",
                        channel.level,
                        if channel.charging {
                            " · 充电中"
                        } else {
                            ""
                        }
                    );
                    rows = rows.child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(metrics.s(8.0)))
                            .child(text_el(
                                channel.label.clone(),
                                TextSpec::new(FONT_BODY, 14.0, FontWeight::NORMAL),
                                ink2,
                            ))
                            .child(div().flex_1())
                            .child(text_el(
                                value,
                                TextSpec::new(FONT_NUM, 14.0, FontWeight::NORMAL),
                                ink,
                            )),
                    );
                }
                sections.push(section("分路电量", rows, tokens, metrics, ink).into_any_element());
            }

            // ----- 卡片图片 ------------------------------------------------
            let thumb_entity = entity.clone();
            let thumb = div()
                .id("inspector-thumb")
                .w_full()
                .h(px(metrics.s(INSPECTOR_THUMB_H)))
                .rounded(px(metrics.s(12.0)))
                .border_1()
                .border_color(tokens.color("card-line"))
                .bg(solid_background(tokens.color("card")))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    thumb_entity.update(cx, |view, cx| view.pick_image(cx));
                })
                .child(checkerboard(metrics))
                .child(text_el(
                    if self.draft.has_image {
                        "自选图片已配置"
                    } else {
                        "暂无图片"
                    },
                    TextSpec::new(FONT_BODY, 13.0, FontWeight::NORMAL),
                    ink3,
                ))
                .press_feedback();
            let pick_entity = entity.clone();
            let image_body = div()
                .flex()
                .flex_col()
                .gap(px(metrics.s(12.0)))
                .child(thumb)
                .child(pill_button_fill(
                    "inspector-pick-image",
                    if self.image_busy {
                        "正在读取…"
                    } else {
                        "选择图片"
                    },
                    PillButtonVariant::Primary,
                    ButtonSize::Md,
                    None,
                    self.image_busy || device.is_none(),
                    move |_, _, cx| {
                        pick_entity.update(cx, |view, cx| view.pick_image(cx));
                    },
                    style,
                ))
                .when(self.draft.has_image, |el| {
                    let clear_entity = entity.clone();
                    el.child(pill_button_fill(
                        "inspector-clear-image",
                        "清除自选图片",
                        PillButtonVariant::Soft,
                        ButtonSize::Sm,
                        None,
                        false,
                        move |_, _, cx| {
                            clear_entity.update(cx, |view, cx| view.stage_clear(cx));
                        },
                        style,
                    ))
                })
                .when_some(self.image_status.clone(), |el, status| {
                    el.child(div().w_full().flex().justify_center().child(text_el(
                        status,
                        TextSpec::new(FONT_BODY, 12.0, FontWeight::NORMAL),
                        ink2,
                    )))
                });
            sections.push(section("卡片图片", image_body, tokens, metrics, ink).into_any_element());

            // ----- 位置与大小 ----------------------------------------------
            let preset_entity0 = entity.clone();
            let preset_entity90 = entity.clone();
            let preset_entity180 = entity.clone();
            let position = div()
                .flex()
                .flex_col()
                .gap(px(metrics.s(4.0)))
                .child(slider_row(
                    "大小比例",
                    format!("{}%", self.draft.ratio.round() as i64),
                    "inspector-ratio",
                    self.draft.ratio,
                    RATIO_MIN,
                    RATIO_MAX,
                    1.0,
                    entity.clone(),
                    style,
                    |view, value| view.draft.set_ratio(value),
                ))
                .child(slider_row(
                    "水平偏移",
                    format!("{}", self.draft.dx.round() as i64),
                    "inspector-dx",
                    self.draft.dx,
                    -OFFSET_LIMIT,
                    OFFSET_LIMIT,
                    1.0,
                    entity.clone(),
                    style,
                    |view, value| view.draft.set_dx(value),
                ))
                .child(slider_row(
                    "垂直偏移",
                    format!("{}", self.draft.dy.round() as i64),
                    "inspector-dy",
                    self.draft.dy,
                    -OFFSET_LIMIT,
                    OFFSET_LIMIT,
                    1.0,
                    entity.clone(),
                    style,
                    |view, value| view.draft.set_dy(value),
                ))
                .child(div().child(pill_button_fill(
                    "inspector-center",
                    "图片居中",
                    PillButtonVariant::Soft,
                    ButtonSize::Sm,
                    None,
                    false,
                    {
                        let center_entity = entity.clone();
                        move |_, _, cx| {
                            center_entity.update(cx, |view, cx| {
                                if view.draft.center() {
                                    println!(
                                        "[inspector] centre image device={}",
                                        view.target.as_deref().unwrap_or("-")
                                    );
                                    view.commit_now(cx);
                                    cx.notify();
                                }
                            });
                        }
                    },
                    style,
                )))
                .child(slider_row(
                    "旋转角度",
                    format!("{}°", self.draft.rotation.round() as i64),
                    "inspector-rotation",
                    self.draft.rotation,
                    -180.0,
                    180.0,
                    1.0,
                    entity.clone(),
                    style,
                    |view, value| view.draft.set_rotation(value),
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(metrics.s(8.0)))
                        .child(rotation_preset(
                            "inspector-rot-0",
                            "0°",
                            0.0,
                            preset_entity0,
                            style,
                        ))
                        .child(rotation_preset(
                            "inspector-rot-90",
                            "90°",
                            90.0,
                            preset_entity90,
                            style,
                        ))
                        .child(rotation_preset(
                            "inspector-rot-180",
                            "180°",
                            180.0,
                            preset_entity180,
                            style,
                        )),
                )
                .child(
                    div()
                        .mt(px(metrics.s(2.0)))
                        .flex()
                        .justify_between()
                        .child(image_toggle(
                            "inspector-shadow",
                            "图片投影",
                            self.draft.shadow,
                            entity.clone(),
                            style,
                            |view, value| {
                                view.draft.shadow = value;
                            },
                        ))
                        .child(image_toggle(
                            "inspector-glow",
                            "底部光晕",
                            self.draft.glow,
                            entity.clone(),
                            style,
                            |view, value| {
                                view.draft.glow = value;
                            },
                        )),
                );
            sections.push(section("位置与大小", position, tokens, metrics, ink).into_any_element());

            // ----- 卡片文字 ------------------------------------------------
            let text_body = div()
                .flex()
                .flex_col()
                .gap(px(metrics.s(8.0)))
                .child(self.name_field.clone())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(metrics.s(4.0)))
                        .child(text_el(
                            "竖排文字",
                            TextSpec::new(FONT_BODY, 15.0, FontWeight::BOLD),
                            ink,
                        ))
                        .child(self.wm_field.clone()),
                );
            sections.push(section("卡片文字", text_body, tokens, metrics, ink).into_any_element());

            // ----- 显示字段 ------------------------------------------------
            let fields_body = div()
                .flex()
                .flex_col()
                .child(display_toggle(
                    "inspector-field-link",
                    self.draft.link,
                    entity.clone(),
                    style,
                    DisplayField::Link,
                ))
                .child(display_toggle(
                    "inspector-field-ident",
                    self.draft.ident,
                    entity.clone(),
                    style,
                    DisplayField::Ident,
                ))
                .child(display_toggle(
                    "inspector-field-power",
                    self.draft.power,
                    entity.clone(),
                    style,
                    DisplayField::Power,
                ));
            sections
                .push(section("显示字段", fields_body, tokens, metrics, ink).into_any_element());

            // ----- 设备颜色 ------------------------------------------------
            let global_colors = super::panels::band_colors_from(
                self.state
                    .read(cx)
                    .store
                    .get("band_colors")
                    .and_then(Value::as_object),
            );
            let mut bands_body = div().flex().flex_col().gap(px(metrics.s(10.0)));
            for (band, label) in [
                (BatteryBand::Good, "电量充足"),
                (BatteryBand::Mid, "正常使用"),
                (BatteryBand::Low, "电量不足"),
            ] {
                let selected = band_color(band, &global_colors, &self.draft.colors);
                bands_body = bands_body.child(band_color_row(
                    band,
                    label,
                    selected,
                    entity.clone(),
                    tokens,
                    metrics,
                ));
            }
            sections.push(
                section("设备颜色", bands_body, tokens, metrics, ink).into_any_element(),
            );

            // ----- 恢复默认 ------------------------------------------------
            let reset_entity = entity.clone();
            sections.push(
                div()
                    .pt(px(metrics.s(16.0)))
                    .flex()
                    .child(pill_button_fill(
                        "inspector-reset",
                        "恢复默认",
                        PillButtonVariant::Soft,
                        ButtonSize::Sm,
                        None,
                        false,
                        move |_, window, cx| {
                            reset_entity
                                .update(cx, |view, cx| view.restore_defaults(window, cx));
                        },
                        style,
                    ))
                    .into_any_element(),
            );

            div()
                .w_full()
                .px(px(metrics.s(22.0)))
                .pt(px(metrics.s(8.0)))
                .pb(px(metrics.s(24.0)))
                .flex()
                .flex_col()
                .children(sections)
                .into_any_element()
        } else {
            div()
                .size_full()
                .px(px(metrics.s(22.0)))
                .flex()
                .items_center()
                .justify_center()
                .child(text_el(
                    "暂无设备 · 请先在主面板添加设备",
                    TextSpec::new(FONT_BODY, 14.0, FontWeight::NORMAL),
                    ink3,
                ))
                .into_any_element()
        };

        // The scroll body fills the window below the header at any height.
        let body_height = (window_size.1 / metrics.zoom - INSPECTOR_HEADER_H).max(0.0);
        let thumb_scroll = self.scroll.clone();
        let thumb_color = tokens.color("thumb");
        let show_thumb = now_ms() < self.scroll_active_until_ms;
        let body_area = div()
            .absolute()
            .top(px(metrics.s(INSPECTOR_HEADER_H)))
            .left_0()
            .right_0()
            .h(px(metrics.s(body_height)))
            .on_scroll({
                let entity = entity.clone();
                move |event, _, cx| {
                    if event.delta.pixel_delta(px(20.0)).y == px(0.0) {
                        return;
                    }
                    entity.update(cx, |view, cx| {
                        view.scroll_active_until_ms = now_ms() + SCROLL_HIDE_MS as f64;
                        view.scroll_generation = view.scroll_generation.wrapping_add(1);
                        let generation = view.scroll_generation;
                        cx.notify();
                        cx.spawn(async move |view, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(SCROLL_HIDE_MS))
                                .await;
                            let _ = view.update(cx, |view, cx| {
                                if view.scroll_generation == generation {
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    });
                }
            })
            .child(
                div()
                    .id("inspector-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(div().w_full().flex_none().child(body)),
            )
            .when(show_thumb, |el| {
                el.child(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, _| {
                            let bounds = thumb_scroll.bounds();
                            let thumb = inspector_scroll_thumb(
                                f32::from(bounds.size.height),
                                f32::from(thumb_scroll.max_offset().y),
                                -f32::from(thumb_scroll.offset().y),
                            );
                            if thumb.visible {
                                let width = px(metrics.s(thumb.thumb_width));
                                let gutter = px(metrics.s(thumb.track_width));
                                let origin = point(
                                    bounds.right() - (gutter + width) * 0.5,
                                    bounds.top() + px(thumb.thumb_offset),
                                );
                                window.paint_quad(
                                    fill(
                                        Bounds::new(origin, size(width, px(thumb.thumb_height))),
                                        thumb_color,
                                    )
                                    .corner_radii(width * 0.5),
                                );
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
            });

        window_motion::wrap_panel(
            self.state.read(cx),
            SurfaceId::Inspector,
            motion
                .panel(window, window_size, INSPECTOR_RADIUS)
                .when(tokens.theme().is_light(), |el| {
                    el.border_1().border_color(line)
                })
                .font_family(FONT_BODY)
                .when(tokens.theme().is_light(), |el| {
                    el.bg(tokens.color("bg").opacity(motion.texture_opacity()))
                })
                .child(backdrop)
                .child(motion.group(0, header))
                .child(motion.group(1, body_area)),
            &motion,
            metrics,
        )
        .children(label)
    }
}

// ---------------------------------------------------------------------------
// Element helpers
// ---------------------------------------------------------------------------

fn text_el(text: impl Into<SharedString>, spec: TextSpec, color: Hsla) -> impl IntoElement {
    let text: SharedString = text.into();
    div()
        .font_family(spec.family)
        .text_size(px(spec.size))
        .font_weight(spec.weight)
        .text_color(color)
        .child(text)
}

/// 8 px checkerboard fill behind the thumbnail (`.thumb`
/// `repeating-conic-gradient` at `16px`).
fn checkerboard(metrics: Metrics) -> Div {
    const TILE: f32 = 8.0;
    let cols = (400.0 / TILE).ceil() as i32;
    let rows = (INSPECTOR_THUMB_H / TILE).ceil() as i32;
    let tint: Hsla = Rgba {
        r: 140.0 / 255.0,
        g: 150.0 / 255.0,
        b: 170.0 / 255.0,
        a: 0.12,
    }
    .into();
    let mut board = div().absolute().inset_0().overflow_hidden();
    for row in 0..rows {
        for col in 0..cols {
            if (row + col) % 2 == 0 {
                board = board.child(
                    div()
                        .absolute()
                        .left(px(metrics.s(TILE * col as f32)))
                        .top(px(metrics.s(TILE * row as f32)))
                        .size(px(metrics.s(TILE)))
                        .bg(tint),
                );
            }
        }
    }
    board
}

fn section(
    title: &'static str,
    body: impl IntoElement,
    tokens: &'static Tokens,
    metrics: Metrics,
    ink: Hsla,
) -> Div {
    div()
        .py(px(metrics.s(10.0)))
        .border_b_1()
        .border_color(tokens.color("line"))
        .flex()
        .flex_col()
        .gap(px(metrics.s(8.0)))
        .child(div().line_height(px(metrics.s(20.0))).child(text_el(
            title,
            TextSpec::new(FONT_BODY, 17.0, FontWeight::BOLD),
            ink,
        )))
        .child(body)
}

/// Compact label + control row (tighter than the settings-page `setting_row`).
fn compact_row(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    control: impl IntoElement,
    style: ControlStyle,
) -> impl IntoElement {
    let tokens = style.tokens();
    let metrics = style.metrics;
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(metrics.s(12.0)))
        .h(px(metrics.s(32.0)))
        .child(text_el(
            label,
            TextSpec::new(FONT_BODY, 15.0, FontWeight::BOLD),
            tokens.ink().into(),
        ))
        .child(control)
}

#[allow(clippy::too_many_arguments)]
fn slider_row(
    label: &'static str,
    value_text: String,
    id: &'static str,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    entity: Entity<InspectorView>,
    style: ControlStyle,
    apply: impl Fn(&mut InspectorView, f32) -> bool + 'static,
) -> impl IntoElement {
    let tokens = style.tokens();
    let metrics = style.metrics;
    let ink: Hsla = tokens.ink().into();
    let apply = Rc::new(apply);
    let preview_entity = entity.clone();
    let preview_apply = apply.clone();
    let commit_entity = entity;
    let commit_apply = apply;
    let preview = move |next: f32, _window: &mut Window, cx: &mut App| {
        preview_entity.update(cx, |view, cx| {
            (preview_apply)(view, next);
            view.preview_draft(cx);
            cx.notify();
        });
    };
    let commit = move |next: f32, _window: &mut Window, cx: &mut App| {
        commit_entity.update(cx, |view, cx| {
            (commit_apply)(view, next);
            view.commit_now(cx);
            cx.notify();
        });
    };
    div()
        .flex()
        .flex_col()
        .gap(px(metrics.s(5.0)))
        .child(
            div()
                .flex()
                .justify_between()
                .child(text_el(
                    label,
                    TextSpec::new(FONT_BODY, 15.0, FontWeight::BOLD),
                    ink,
                ))
                .child(text_el(
                    value_text,
                    TextSpec::new(FONT_NUM, 15.0, FontWeight::BOLD),
                    ink,
                )),
        )
        .child(slider(id, value, min, max, step, preview, commit, style))
}

fn rotation_preset(
    id: &'static str,
    label: &'static str,
    degrees: f32,
    entity: Entity<InspectorView>,
    style: ControlStyle,
) -> impl IntoElement {
    pill_button(
        id,
        label,
        PillButtonVariant::Soft,
        ButtonSize::Sm,
        None,
        false,
        move |_, _, cx| {
            entity.update(cx, |view, cx| {
                if view.draft.set_rotation(degrees) {
                    println!("[inspector] rotation={degrees}°");
                    view.commit_now(cx);
                    cx.notify();
                }
            });
        },
        style,
    )
}

fn image_toggle(
    id: &'static str,
    label: &'static str,
    checked: bool,
    entity: Entity<InspectorView>,
    style: ControlStyle,
    apply: impl Fn(&mut InspectorView, bool) + 'static,
) -> impl IntoElement {
    let control = toggle_switch(
        id,
        checked,
        false,
        move |value: bool, _, cx| {
            entity.update(cx, |view, cx| {
                apply(view, value);
                view.commit_now(cx);
                cx.notify();
            });
        },
        style,
    );
    compact_row(format!("{id}-row"), label, control, style)
}

fn display_toggle(
    id: &'static str,
    checked: bool,
    entity: Entity<InspectorView>,
    style: ControlStyle,
    field: DisplayField,
) -> impl IntoElement {
    let control = toggle_switch(
        id,
        checked,
        false,
        move |value: bool, _, cx| {
            entity.update(cx, |view, cx| {
                if view.draft.set_field(field, value) {
                    println!("[inspector] field {}={value}", field.label());
                    view.commit_now(cx);
                    cx.notify();
                }
            });
        },
        style,
    );
    compact_row(format!("{id}-row"), field.label(), control, style)
}

/// One battery band: label + six palette swatches. Picking a colour commits
/// immediately and overrides the global palette for this device only.
fn band_color_row(
    band: BatteryBand,
    label: &'static str,
    selected: ColorKey,
    entity: Entity<InspectorView>,
    tokens: &'static Tokens,
    metrics: Metrics,
) -> impl IntoElement {
    let cells = COLOR_KEYS.iter().map(|key| {
        let key = *key;
        let active = key == selected;
        let click_entity = entity.clone();
        let dot: Hsla = tokens.color(palette_token(key)).into();
        div()
            .id(format!("inspector-band-{}-{}", band.as_str(), key.as_str()))
            .flex_none()
            .size(px(metrics.s(28.9)))
            .rounded(px(metrics.s(tokens.r_ctrl())))
            .border_1()
            .border_color(if active {
                tokens.accent()
            } else {
                tokens.color("ctrl-line").into()
            })
            .bg(solid_background(if active {
                tokens.color("accent-soft")
            } else {
                tokens.color("ctrl-bg")
            }))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                click_entity.update(cx, |view, cx| {
                    view.draft.colors = view.draft.colors.with(band, key);
                    println!("[inspector] band {}={}", band.as_str(), key.as_str());
                    view.commit_now(cx);
                    // Normalization drops factory-equal overrides; mirror the
                    // saved truth so the selection keeps following the global.
                    if let Some(id) = view.target.clone()
                        && let Some(device) = view.state.read(cx).devices.iter().find(|d| {
                            d.get("id").and_then(Value::as_str) == Some(id.as_str())
                        })
                    {
                        view.draft.colors = super::panels::band_colors_from(
                            device.get("colors").and_then(Value::as_object),
                        );
                        view.initial.colors = view.draft.colors;
                    }
                    cx.notify();
                });
            })
            .child(
                div()
                    .size(px(metrics.s(if active { 13.6 } else { 11.05 })))
                    .rounded_full()
                    .bg(dot),
            )
            .press_feedback()
    });
    // Label stays left-aligned; the swatch row is centred in the window.
    div()
        .w_full()
        .relative()
        .h(px(metrics.s(29.0)))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .flex()
                .items_center()
                .child(text_el(
                    label,
                    TextSpec::new(FONT_BODY, 15.0, FontWeight::BOLD),
                    tokens.ink().into(),
                )),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(metrics.s(5.1)))
                        .children(cells),
                ),
        )
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn inspector_scroll_thumb_reaches_bottom_for_taller_content() {
        let thumb = inspector_scroll_thumb(544.0, 1170.0 - 544.0, 1170.0 - 544.0);
        assert_eq!(thumb.max_offset, 626.0);
        assert!((thumb.thumb_height + thumb.thumb_offset - 544.0).abs() < 0.001);
    }

    #[test]
    fn inspector_geometry_is_400_by_630() {
        assert_eq!((INSPECTOR_WIDTH, INSPECTOR_HEIGHT), (400.0, 630.0));
        assert_eq!(INSPECTOR_HEADER_H + INSPECTOR_BODY_H, 630.0);
        assert_eq!(INSPECTOR_THUMB_H, 112.0);
        assert_eq!(ROTATIONS, [0, 90, 180, 270]);
    }

    #[test]
    fn draft_clamps_ratio_offsets_and_rotation() {
        assert_eq!(clamp_ratio(0.0), 1.0);
        assert_eq!(clamp_ratio(250.0), 100.0);
        assert_eq!(clamp_ratio(42.4), 42.0);
        assert_eq!(clamp_ratio(f32::NAN), 80.0);

        assert_eq!(clamp_offset(-99.0), -40.0);
        assert_eq!(clamp_offset(99.0), 40.0);
        assert_eq!(clamp_offset(f32::INFINITY), 0.0);

        assert_eq!(snap_rotation(0.0), 0);
        assert_eq!(snap_rotation(45.0), 90);
        assert_eq!(snap_rotation(-90.0), 270);
        assert_eq!(snap_rotation(359.0), 0);
        assert_eq!(snap_rotation(180.0), 180);
        assert_eq!(snap_rotation(f32::NAN), 0);

        let mut draft = InspectorDraft::default();
        assert!(draft.set_ratio(0.0));
        assert_eq!(draft.ratio, 1.0);
        assert!(!draft.set_ratio(1.0));
        assert!(draft.set_dx(-99.0));
        assert_eq!(draft.dx, -40.0);
        assert!(draft.set_dy(80.0));
        assert_eq!(draft.dy, 40.0);
        assert!(draft.set_rotation(95.0));
        assert_eq!(draft.rotation, 95.0);
        assert!(draft.center());
        assert_eq!((draft.dx, draft.dy), (0.0, 0.0));
        assert!(!draft.center());
    }

    #[test]
    fn draft_reads_config_and_keeps_defaults() {
        let empty = InspectorDraft::from_value(&json!({"id": "x", "label": "示例 M1 鼠标"}));
        assert_eq!(empty.brand, "示例");
        assert_eq!(empty.name, "M1 鼠标");
        assert_eq!(empty.ratio, 80.0);
        assert_eq!(empty.rotation, 0.0);
        assert!(empty.shadow && empty.glow && empty.link && empty.ident && empty.power);
        assert_eq!(empty.icon, DeviceIcon::Mouse);
        assert_eq!(empty.color, ColorKey::Blue);
        assert_eq!(empty.colors, BandColors::default());
        assert!(!empty.has_image);

        let mut custom = InspectorDraft::from_value(&json!({
            "id": "x",
            "label": "示例 K1 键盘",
            "icon": "keyboard",
            "color": "purple",
            "card_img": "custom",
            "card_name": "K1 定制",
            "card_ratio": 45.0,
            "card_dx": -80,
            "card_dy": 20,
            "card_rot": 45,
            "card_shadow": false,
            "card_fields": {"link": false, "ident": true, "power": false}
        }));
        assert_eq!(custom.name, "K1 定制");
        assert_eq!(custom.icon, DeviceIcon::Keyboard);
        assert_eq!(custom.color, ColorKey::Purple);
        assert!(custom.has_image);
        assert_eq!(custom.ratio, 45.0);
        assert_eq!(custom.dx, -40.0);
        assert_eq!(custom.dy, 20.0);
        assert_eq!(custom.rotation, 45.0, "free angle is kept");
        assert!(!custom.shadow);
        assert_eq!(custom.fields(), [false, true, false]);
        assert!(custom.set_field(DisplayField::Link, true));
        assert!(!custom.set_field(DisplayField::Link, true));
    }

    #[test]
    fn inspector_never_redirects_a_missing_explicit_target() {
        let devices = vec![json!({"id": "a"}), json!({"id": "b"})];
        assert_eq!(inspector_device(&devices, Some("b")), Some(&devices[1]));
        assert_eq!(inspector_device(&devices, None), Some(&devices[0]));
        assert!(inspector_device(&devices, Some("missing")).is_none());
        assert!(inspector_device(&[], None).is_none());
        assert_eq!(COLOR_KEYS.len(), 6);
    }

    #[test]
    fn draft_patch_writes_only_changed_card_fields() {
        let initial = InspectorDraft::from_value(&json!({"id": "x", "label": "示例 M1 鼠标"}));
        let mut current = initial.clone();
        assert!(draft_patch(&initial, &current).is_empty());

        current.set_ratio(45.0);
        current.set_dx(-4.0);
        current.icon = DeviceIcon::Keyboard;
        current.set_field(DisplayField::Power, false);
        current.color = ColorKey::Purple;
        let patch = draft_patch(&initial, &current);
        assert_eq!(patch.len(), 5);
        assert_eq!(patch["card_ratio"], 45.0);
        assert_eq!(patch["card_dx"], -4.0);
        assert_eq!(patch["icon"], "keyboard");
        assert_eq!(patch["color"], "purple");
        assert_eq!(patch["card_fields"]["power"], false);
        assert_eq!(patch["card_fields"]["link"], true);
        assert!(
            !patch.contains_key("card_name"),
            "untouched name is not frozen"
        );

        current.name = "改名".to_owned();
        let patch = draft_patch(&initial, &current);
        assert_eq!(patch["card_name"], "改名");
    }

    #[test]
    fn draft_reads_and_patches_band_color_overrides() {
        let initial = InspectorDraft::from_value(&json!({
            "id": "x",
            "label": "示例 M1 鼠标",
            "colors": {"low": "amber"}
        }));
        assert_eq!(initial.colors.low, Some(ColorKey::Amber));
        assert_eq!(initial.colors.good, None);
        assert!(draft_patch(&initial, &initial.clone()).is_empty());

        let mut current = initial.clone();
        current.colors = current.colors.with(BatteryBand::Good, ColorKey::Cyan);
        let patch = draft_patch(&initial, &current);
        assert_eq!(patch.len(), 1);
        assert_eq!(patch["colors"]["good"], "cyan");
        assert_eq!(patch["colors"]["low"], "amber");
        assert!(patch["colors"].get("mid").is_none());
    }
}
