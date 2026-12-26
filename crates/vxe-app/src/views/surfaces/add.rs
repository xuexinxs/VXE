//! Add-device surface (Step 6B window, Step 7B real pipeline): 459 × 586.5.
//!
//! Step 6B shipped the static add-device view; Step 7B
//! replaces the scan / test-read / save stubs with the real services:
//!
//! * 重新扫描 / the empty-state CTA start [`discover::scan_batch`] on a background
//!   thread ([`refresh::profile_dirs`], known devices from [`AppState`]) and
//!   fill a local scan list and choices from one fresh protocol/model snapshot,
//!   never the old demo lists;
//! * 试读 runs [`discover::detect`] for the selected row + drafted protocol;
//! * 测试反馈 opens the shared diagnostics popover/test window for the selected
//!   row + drafted model/protocol (reusing [`crate::views::diag`]);
//! * 保存 / 更新 dedupes against the configured devices by hardware identity,
//!   writes through [`AppState::save_device`] (Store normalization), starts a
//!   refresh and hides the window.
//!
//! All hardware work happens on worker threads and is delivered through `mpsc`
//! channels polled by a 50 ms GPUI task, so the foreground thread never blocks.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, BoxShadow, Context, Entity, FontWeight, Hsla, IntoElement, SharedString,
    Subscription, TextAlign, Window, div, px, solid_background,
};
use serde_json::{Map, Value, json};
use vxe_core::battery::DeviceSpec;
use vxe_core::battery::models::ModelChoice;
use vxe_core::battery::{BatteryState, DeviceStatus};
use vxe_core::surface::SurfaceId;
use vxe_core::ui_logic::display_label;
use vxe_core::ui_logic::{COLOR_KEYS, ColorKey};
use vxe_ui::Theme;
use vxe_ui::Tokens;
use vxe_ui::icons::{
    DeviceIconName, LineIconName, device_icon, line_icon, locked_usb_icon, menu_icon,
};
use vxe_ui::metrics::Metrics;
use vxe_ui::primitives::PressExt;
use vxe_ui::primitives::{
    ButtonSize, ControlStyle, PillButtonVariant, ScrollViewState, TextField, icon_button,
    pill_button, scroll_delta_px, scroll_view, text_field,
};
use vxe_ui::text::{FONT_BODY, TextSpec};
use vxe_win::discover::{self, DetectResult, DiscoveredDevice, ScanBatch as ScanOutcome};
use vxe_win::hidpp::BlockedReason;

use crate::fluid::Triggers;
use crate::services::refresh;
use crate::state::{AppAction, AppState};
use crate::views::{AuxiliaryBackdrop, window_motion};

// ---------------------------------------------------------------------------
// Design geometry (459 × 586.5)
// ---------------------------------------------------------------------------

/// Design width.
#[cfg(test)]
pub const ADD_WIDTH: f32 = 459.0;
/// Design height.
pub const ADD_HEIGHT: f32 = 586.5;
/// Header height (title row + gap + enlarged feedback subtitle; subtitle sits 6.4 px lower).
const ADD_HEADER_HEIGHT: f32 = 74.9;
/// Horizontal page padding.
pub const ADD_PAD_X: f32 = 22.1;
/// One device row.
pub const ADD_ROW_HEIGHT: f32 = 45.9;
/// Gap between rows.
pub const ADD_ROW_GAP: f32 = 5.1;
/// Rows per page (`PER = 4`).
pub const ADD_ROWS_PER_PAGE: usize = 4;
/// Device list top offset.
#[cfg(test)]
pub const ADD_LIST_TOP: f32 = 107.2;
/// Device list height: 4 × 45.9 + 3 × 5.1.
pub const ADD_LIST_HEIGHT: f32 = 198.9;
/// Footer row top offset (design-height bottom margin = [`ADD_PAD_X`]; header growth is taken from here).
pub const ADD_FOOTER_TOP: f32 = 530.4;
/// Footer control height.
pub const ADD_FOOTER_HEIGHT: f32 = 34.0;
/// Design-height footer bottom margin.
const ADD_FOOTER_MB: f32 = ADD_HEIGHT - ADD_FOOTER_TOP - ADD_FOOTER_HEIGHT;
/// Window corner radius.
pub const ADD_RADIUS: f32 = 15.3;
/// Popover anchor: selector card top minus the 5.1 px gap.
const PICKER_BOTTOM: f32 = 344.6 - 5.1;
/// Choice popover max height.
const PICKER_HEIGHT: f32 = 219.3;
/// Search row height (prominent search box).
const PICKER_SEARCH_H: f32 = 44.0;
/// One choice row height.
const PICKER_ROW_H: f32 = 30.6;
/// Visible choice rows (scroll viewport estimate).
const PICKER_VISIBLE_ROWS: usize = 5;

// ---------------------------------------------------------------------------
// Pure state
// ---------------------------------------------------------------------------

/// Add vs edit: already-configured rows switch the form into update mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AddMode {
    /// New device: `保存`.
    #[default]
    Add,
    /// Existing device matched by hardware: `更新`.
    Edit,
}

impl AddMode {
    /// Window header (always `添加设备`).
    pub fn header(self) -> &'static str {
        "添加设备"
    }

    /// Header subtitle prefix (accent, followed by the highlighted 「测试反馈」).
    pub fn subtitle_prefix(self) -> &'static str {
        "如未识别设备，请查阅「设备列表」，再点击-"
    }

    /// Header subtitle highlighted action word.
    pub fn subtitle_highlight(self) -> &'static str {
        "测试反馈"
    }

    /// Footer primary action label.
    pub fn save_label(self) -> &'static str {
        match self {
            AddMode::Add => "保存",
            AddMode::Edit => "更新",
        }
    }

    /// Footer hint on the left of the actions.
    pub fn footer_hint(self) -> &'static str {
        match self {
            AddMode::Add => "新增设备",
            AddMode::Edit => "已在列表 · 保存将更新该设备",
        }
    }
}

/// One normalized selector row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// Model id (`""` = 请选择型号).
    pub id: String,
    /// Visible label.
    pub label: String,
    /// Vendor / hint shown on the right.
    pub detail: String,
    /// Search aliases (`keywords`, model nicknames).
    pub keywords: String,
}

/// Build model rows: placeholder, the full model catalog, and a fallback row
/// for a current model that is not in the catalog.
pub fn model_choices(catalog: &[ModelChoice], model_id: &str, label: &str) -> Vec<Choice> {
    let mut rows = vec![Choice {
        id: String::new(),
        label: "请选择型号".to_owned(),
        detail: "型号".to_owned(),
        keywords: String::new(),
    }];
    for choice in catalog {
        let keywords = if choice.search.trim().is_empty() {
            choice.keywords.clone()
        } else if choice.keywords.trim().is_empty() {
            choice.search.clone()
        } else {
            format!("{} {}", choice.keywords.trim(), choice.search.trim())
        };
        rows.push(Choice {
            id: choice.id.clone(),
            label: choice.label.clone(),
            detail: choice.vendor.clone(),
            keywords,
        });
    }
    if !model_id.is_empty() && !rows.iter().any(|row| row.id == model_id) {
        rows.insert(
            1,
            Choice {
                id: model_id.to_owned(),
                label: if label.is_empty() {
                    model_id.to_owned()
                } else {
                    label.to_owned()
                },
                detail: "当前设备".to_owned(),
                keywords: String::new(),
            },
        );
    }
    rows
}

/// Display label for the current selection.
pub fn choice_label<'a>(choices: &'a [Choice], id: &str, fallback: &'a str) -> &'a str {
    choices
        .iter()
        .find(|choice| choice.id == id)
        .map(|choice| choice.label.as_str())
        .unwrap_or(fallback)
}

/// One vendor group in the protocol/model popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceGroup {
    /// Vendor heading (`其他` last).
    pub vendor: String,
    /// Matching choices in catalog order.
    pub items: Vec<Choice>,
}

/// Split choices into vendor groups; a query filters label / vendor / keywords.
pub fn choice_groups(choices: &[Choice], query: &str) -> Vec<ChoiceGroup> {
    let tokens = vxe_core::library::parse_tokens(query);
    let mut groups: Vec<ChoiceGroup> = Vec::new();
    for choice in choices.iter().filter(|choice| !choice.id.is_empty()) {
        if !tokens.is_empty() {
            let haystack =
                format!("{} {} {}", choice.label, choice.detail, choice.keywords).to_lowercase();
            if !tokens.iter().all(|token| haystack.contains(token.as_str())) {
                continue;
            }
        }
        let vendor = if choice.detail.is_empty() {
            "其他".to_owned()
        } else {
            choice.detail.clone()
        };
        match groups.iter_mut().find(|group| group.vendor == vendor) {
            Some(group) => group.items.push(choice.clone()),
            None => groups.push(ChoiceGroup {
                vendor,
                items: vec![choice.clone()],
            }),
        }
    }
    groups.sort_by_key(|group| group.vendor == "其他");
    groups
}

/// Old configs may store a neutral `VID:PID 2.4G 键盘` label as the name.
pub fn neutral_label(label: &str, device: &DiscoveredDevice) -> bool {
    let prefix = format!("{}:{}", device.vid, device.pid).to_lowercase();
    let trimmed = label.trim().to_lowercase();
    if prefix.len() <= 3 || !trimmed.starts_with(&prefix) {
        return false;
    }
    let rest = trimmed[prefix.len()..].trim();
    rest.is_empty()
        || [
            "2.4g", "蓝牙", "有线", "usb", "hid", "键盘", "鼠标", "耳机", "手柄",
        ]
        .iter()
        .any(|word| rest.starts_with(word))
}

/// Existing custom name wins; a legacy neutral name is replaced by the scan result.
pub fn preferred_name(existing: Option<&Value>, device: &DiscoveredDevice) -> String {
    let current = existing
        .and_then(|entry| entry.get("label"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let scanned = device.label.trim();
    if current.is_empty() {
        return scanned.to_owned();
    }
    if neutral_label(&current, device) && !scanned.is_empty() && !neutral_label(scanned, device) {
        return scanned.to_owned();
    }
    current
}

fn recognized_label_updates(
    configured: &[Value],
    scan: &[DiscoveredDevice],
) -> Vec<(String, Map<String, Value>)> {
    scan.iter()
        .filter_map(|device| {
            let existing = configured
                .iter()
                .find(|entry| same_hardware(entry, device))?;
            let id = existing.get("id")?.as_str()?;
            let current = existing
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let scanned = device.label.trim();
            if current.trim().is_empty()
                || scanned.is_empty()
                || !neutral_label(current, device)
                || neutral_label(scanned, device)
            {
                return None;
            }
            let mut fields = Map::from_iter([("label".to_owned(), Value::from(scanned))]);
            if !device.profile.is_empty() {
                fields.insert("profile".to_owned(), Value::from(device.profile.clone()));
            }
            Some((id.to_owned(), fields))
        })
        .collect()
}

/// Devices in the order they were checked.
pub fn checked_devices<'a>(
    scan: &'a [DiscoveredDevice],
    checked: &[String],
) -> Vec<&'a DiscoveredDevice> {
    checked
        .iter()
        .filter_map(|id| scan.iter().find(|device| device.id == *id))
        .collect()
}

/// Checked devices that are not configured yet (batch add candidates).
pub fn fresh_checked<'a>(
    scan: &'a [DiscoveredDevice],
    checked: &[String],
    config: &[Value],
) -> Vec<&'a DiscoveredDevice> {
    checked_devices(scan, checked)
        .into_iter()
        .filter(|device| !config.iter().any(|entry| same_hardware(entry, device)))
        .collect()
}

/// 共用 VID:PID 且候选协议不同、跨品牌或身份码未解析时需用户手选型号；
/// 扫描已按身份码自动解析出型号时不再要求手选。
fn needs_manual_model(device: &DiscoveredDevice) -> bool {
    if !device.model.trim().is_empty() {
        return false;
    }
    if device.shared_conflict {
        return true;
    }
    if device.model_candidates.len() <= 1 {
        return false;
    }
    let mut vendors = device
        .model_candidates
        .iter()
        .map(|choice| choice.vendor.trim());
    let first = vendors.next().unwrap_or_default();
    vendors.any(|vendor| vendor != first)
}

/// 跨品牌共用接收器时下拉默认项提示需要自选设备，其余保持「请选择型号」。
fn model_placeholder(device: Option<&DiscoveredDevice>) -> &'static str {
    if device.is_some_and(needs_manual_model) {
        "该协议多设备共用，请自选设备"
    } else {
        "请选择型号"
    }
}

/// 共用 VID:PID 且候选协议不同、跨品牌或身份码未解析时不自动套第一个候选；
/// 已由扫描身份码解析出型号时返回该型号，其余等价候选才取第一个。
pub fn auto_model_choice(device: &DiscoveredDevice) -> Option<&ModelChoice> {
    if needs_manual_model(device) {
        return None;
    }
    if !device.model.trim().is_empty() {
        return device
            .model_candidates
            .iter()
            .find(|choice| choice.id == device.model);
    }
    device.model_candidates.first()
}

/// Fresh checked devices that still need a model pick before batch saving.
///
/// The highlighted row blocks while its form sits on the placeholder; other
/// checked rows block when their model candidates need a manual pick
/// (protocol conflict or cross-vendor) and no pick was remembered.
pub fn unresolved_checked<'a>(
    scan: &'a [DiscoveredDevice],
    checked: &[String],
    config: &[Value],
    selected: Option<&str>,
    selected_needs_pick: bool,
    model_picks: &HashMap<String, String>,
) -> Vec<&'a DiscoveredDevice> {
    fresh_checked(scan, checked, config)
        .into_iter()
        .filter(|device| {
            if Some(device.id.as_str()) == selected {
                selected_needs_pick
            } else {
                needs_manual_model(device) && !model_picks.contains_key(&device.id)
            }
        })
        .collect()
}

/// Free palette slot (`theme.pick_device_color`): first unused, else by count.
pub fn pick_color(config: &[Value]) -> ColorKey {
    let used: Vec<&str> = config
        .iter()
        .filter_map(|device| device.get("color").and_then(Value::as_str))
        .collect();
    COLOR_KEYS
        .iter()
        .copied()
        .find(|key| !used.contains(&key.as_str()))
        .unwrap_or_else(|| COLOR_KEYS[used.len() % COLOR_KEYS.len()])
}

/// One summarized scan / configured row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddRow {
    /// Scan id (`to_device_value` id).
    pub id: String,
    /// Display label.
    pub label: String,
    /// Link chip (`2.4G` / `蓝牙` / `HID`).
    pub link: String,
    /// Right-hand state (`92%` / `已添加` / `未添加`).
    pub state: String,
    /// Device icon key.
    pub icon: &'static str,
    /// Configured protocol id.
    pub profile: String,
    /// Configured / detected model id.
    pub model: String,
    /// Accent palette key.
    pub color: String,
    /// Whether the hardware is already in `config.devices[]`.
    pub added: bool,
    /// In-place but unreadable reason (HID++ blocked entries).
    pub blocked: Option<BlockedReason>,
    /// Second-line reason summary for blocked rows (`2.4G · 046D:C54D · 原因`).
    pub detail: String,
}

/// Map a config icon key to the primitive enum (unknown → mouse).
pub fn ui_device_icon(icon: &str) -> DeviceIconName {
    match icon {
        "keyboard" => DeviceIconName::Keyboard,
        "headset" => DeviceIconName::Headset,
        "earbuds" => DeviceIconName::Earbuds,
        "gamepad" => DeviceIconName::Gamepad,
        _ => DeviceIconName::Mouse,
    }
}

/// Whether the string is one of the five device icon keys.
pub fn is_device_icon_key(icon: &str) -> bool {
    matches!(
        icon,
        "mouse" | "keyboard" | "headset" | "earbuds" | "gamepad"
    )
}

/// Successful probe text for a scanned level (`hitText`).
fn hit_text(device: &DiscoveredDevice) -> String {
    match device.level {
        Some(level) if device.charging => {
            format!("读取成功 · 电量 {level}%（充电中）")
        }
        Some(level) => format!("读取成功 · 电量 {level}%"),
        None => "读取成功".to_owned(),
    }
}

fn blocked_detail(device: &DiscoveredDevice, reason: BlockedReason) -> String {
    let link = if device.link.is_empty() {
        "2.4G"
    } else {
        device.link.as_str()
    };
    format!("{link} · {}", reason.summary())
}

fn row_state(added: bool, level: Option<u8>, status: Option<&DeviceStatus>) -> String {
    if let Some(status) = status
        && let Some(level) = status.level.or(status.last)
    {
        return format!("{level}%");
    }
    if let Some(level) = level {
        return format!("{level}%");
    }
    if added {
        return "已添加".to_owned();
    }
    match status.map(|status| status.state) {
        Some(BatteryState::Sleep) => "休眠".to_owned(),
        Some(BatteryState::Absent) => "未连接".to_owned(),
        Some(BatteryState::Error) => "读取失败".to_owned(),
        _ => "未添加".to_owned(),
    }
}

/// Summarize scan results; `existing` marks already-configured hardware.
pub fn scan_rows(
    devices: &[DiscoveredDevice],
    statuses: &[DeviceStatus],
    config: &[Value],
) -> Vec<AddRow> {
    devices
        .iter()
        .map(|device| {
            let existing = config.iter().find(|entry| same_hardware(entry, device));
            let status = existing.and_then(|entry| {
                let id = entry.get("id").and_then(Value::as_str)?;
                statuses.iter().find(|status| status.id == id)
            });
            AddRow {
                id: device.id.clone(),
                label: if device.label.trim().is_empty() {
                    format!("{}:{}", device.vid, device.pid)
                } else {
                    display_label(&device.label)
                },
                link: if device.link.is_empty() {
                    "HID".to_owned()
                } else {
                    device.link.clone()
                },
                state: if device.blocked.is_some() {
                    "读不到".to_owned()
                } else {
                    row_state(existing.is_some(), device.level, status)
                },
                icon: {
                    let icon = ui_device_icon(&device.icon);
                    known_icon(icon)
                },
                profile: device.profile.clone(),
                model: device.model.clone(),
                color: device.color.clone(),
                added: existing.is_some(),
                blocked: device.blocked,
                detail: device
                    .blocked
                    .map(|reason| blocked_detail(device, reason))
                    .unwrap_or_default(),
            }
        })
        .collect()
}

fn known_icon(icon: DeviceIconName) -> &'static str {
    match icon {
        DeviceIconName::Mouse => "mouse",
        DeviceIconName::Keyboard => "keyboard",
        DeviceIconName::Headset => "headset",
        DeviceIconName::Earbuds => "earbuds",
        DeviceIconName::Gamepad => "gamepad",
    }
}

/// Summarize the configured devices (pre-scan list, `PER = 4`).
pub fn configured_rows(devices: &[Value], statuses: &[DeviceStatus]) -> Vec<AddRow> {
    devices
        .iter()
        .map(|device| {
            let text = |key: &str| {
                device
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let id = text("id");
            let status = statuses.iter().find(|status| status.id == id);
            let icon = known_icon(ui_device_icon(&text("icon")));
            AddRow {
                label: {
                    let live = status
                        .map(|status| status.label.trim())
                        .filter(|label| !label.is_empty());
                    let raw = if let Some(label) = live {
                        label.to_owned()
                    } else {
                        let label = text("label");
                        if label.is_empty() { id.clone() } else { label }
                    };
                    display_label(&raw)
                },
                link: {
                    let link = text("link");
                    if link.is_empty() {
                        "HID".to_owned()
                    } else {
                        link
                    }
                },
                state: row_state(true, None, status),
                icon,
                profile: text("profile"),
                model: text("model"),
                color: text("color"),
                added: true,
                id,
                blocked: None,
                detail: String::new(),
            }
        })
        .collect()
}

/// Device identity (`isSameDevice`): BT address first, then
/// receiver instance + model, then VID + wireless/wired PID, then id/key.
pub fn same_hardware(existing: &Value, candidate: &DiscoveredDevice) -> bool {
    let norm = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_lowercase()
    };
    let text = |key: &str| norm(existing.get(key));
    let addr = candidate.bt_addr.trim().to_lowercase();
    if !addr.is_empty() {
        return text("bt_addr") == addr;
    }
    let instance = candidate.instance.trim().to_lowercase();
    let model = candidate.model.trim().to_lowercase();
    let existing_instance = text("instance");
    let existing_model = text("model");
    if !instance.is_empty() && !existing_instance.is_empty() {
        if instance != existing_instance {
            return false;
        }
        if !model.is_empty() && !existing_model.is_empty() && model != existing_model {
            return false;
        }
        return true;
    }
    if !model.is_empty() && !existing_model.is_empty() && model != existing_model {
        return false;
    }
    let vid = candidate.vid.trim().to_lowercase();
    let pids: Vec<String> = [candidate.pid.trim(), candidate.wired_pid.trim()]
        .into_iter()
        .filter(|pid| !pid.is_empty())
        .map(str::to_lowercase)
        .collect();
    if !vid.is_empty() && !pids.is_empty() {
        if text("vid") != vid {
            return false;
        }
        let existing_pids: Vec<String> = ["pid", "wired_pid"]
            .into_iter()
            .map(text)
            .filter(|pid| !pid.is_empty())
            .collect();
        return pids.iter().any(|pid| existing_pids.contains(pid));
    }
    let id = candidate.id.trim().to_lowercase();
    !id.is_empty() && (text("id") == id || text("key") == id)
}

/// 连接元数据：有线 VID/PID、名称匹配、无线接收器、蓝牙关键词。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ConnectionFields {
    wired_vid: String,
    wired_pid: String,
    wired_match: String,
    wireless_vid: String,
    wireless_pid: String,
    bt_match: String,
}

impl ConnectionFields {
    fn from_device(device: &DiscoveredDevice) -> Self {
        Self {
            wired_vid: device.wired_vid.clone(),
            wired_pid: device.wired_pid.clone(),
            wired_match: device.wired_match.clone(),
            wireless_vid: device.wireless_vid.clone(),
            wireless_pid: device.wireless_pid.clone(),
            bt_match: device.bt_match.clone(),
        }
    }

    fn from_model_choice(choice: &ModelChoice) -> Self {
        Self {
            wired_vid: choice.wired_vid.clone(),
            wired_pid: choice.wired_pid.clone(),
            wired_match: choice.wired_match.clone(),
            wireless_vid: choice.wireless_vid.clone(),
            wireless_pid: choice.wireless_pid.clone(),
            bt_match: choice.bt_match.clone(),
        }
    }

    /// 编辑已有设备：配置里非空的连接字段优先，扫描空串不会把它清掉。
    fn with_existing_preferred(mut self, existing: Option<&Value>) -> Self {
        let Some(entry) = existing else {
            return self;
        };
        let text = |key: &str| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        for (slot, key) in [
            (&mut self.wired_vid, "wired_vid"),
            (&mut self.wired_pid, "wired_pid"),
            (&mut self.wired_match, "wired_match"),
            (&mut self.wireless_vid, "wireless_vid"),
            (&mut self.wireless_pid, "wireless_pid"),
            (&mut self.bt_match, "bt_match"),
        ] {
            let value = text(key);
            if !value.is_empty() {
                *slot = value;
            }
        }
        self
    }
}

/// 系统通道 profile：由设备发现/读取通道直接提供电量，不走 HID 型号协议表。
const SYSTEM_CHANNEL_PROFILES: [&str; 10] = [
    "wgi",
    "xinput",
    "serial",
    "hidbatt",
    "stdhid",
    "hidpp",
    "gatt",
    "bleadv",
    "rfcomm",
    "bt-audio",
];

/// 识别系统通道 profile（忽略大小写与首尾空白），返回规范小写 id。
pub(crate) fn system_channel_profile(profile: &str) -> Option<&'static str> {
    let profile = profile.trim();
    SYSTEM_CHANNEL_PROFILES
        .iter()
        .copied()
        .find(|known| profile.eq_ignore_ascii_case(known))
}

/// 是否为系统通道 profile（忽略大小写）。
pub(crate) fn is_system_channel_profile(profile: &str) -> bool {
    system_channel_profile(profile).is_some()
}

/// 扫描/配置里的设备是否属于系统通道行。
pub(crate) fn is_system_channel_device(device: &DiscoveredDevice) -> bool {
    system_channel_profile(&device.profile).is_some()
}

/// 选中设备时归一后的协议 / 型号 / 连接方式 / 连接元数据。
#[derive(Clone, Debug, PartialEq, Eq)]
struct SelectedRouting {
    protocol: String,
    model: String,
    link: String,
    connection: ConnectionFields,
}

/// 归一当前选中设备的表单路由。
///
/// 系统通道行由设备自己的通道 profile 与 link 决定读取路径；旧配置里残留
/// 的 HID 型号 profile / link / 连接字段不得继续生效。
fn resolve_selected_routing(
    device: &DiscoveredDevice,
    existing: Option<&Value>,
) -> SelectedRouting {
    let text = |entry: &Value, key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let channel = system_channel_profile(&device.profile);
    let (protocol, model, link) = match (channel, existing) {
        (Some(channel), Some(entry)) => (
            channel.to_owned(),
            text(entry, "model"),
            device.link.clone(),
        ),
        (Some(channel), None) => (channel.to_owned(), device.model.clone(), device.link.clone()),
        (None, Some(entry)) => {
            let current = text(entry, "label");
            let protocol = if neutral_label(&current, device) && !device.profile.is_empty() {
                device.profile.clone()
            } else {
                entry
                    .get("profile")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .filter(|profile| !profile.is_empty())
                    .unwrap_or_else(|| device.profile.clone())
            };
            (protocol, text(entry, "model"), text(entry, "link"))
        }
        (None, None) => (
            device.profile.clone(),
            device.model.clone(),
            device.link.clone(),
        ),
    };
    let connection = if channel.is_some() {
        ConnectionFields::from_device(device)
    } else {
        ConnectionFields::from_device(device).with_existing_preferred(existing)
    };
    SelectedRouting {
        protocol,
        model,
        link,
        connection,
    }
}

/// 把选中的型号写入表单字段；系统通道行只允许更新型号（合法 icon 由调用方处理），
/// 不得覆盖读取协议、连接方式或连接元数据。
fn apply_model_choice_fields(
    system_channel: bool,
    protocol: &mut String,
    model: &mut String,
    link: &mut String,
    connection: &mut ConnectionFields,
    choice: &ModelChoice,
) {
    *model = choice.id.clone();
    if system_channel {
        return;
    }
    if !choice.link.is_empty() {
        *link = choice.link.clone();
    }
    if !choice.profile.is_empty() {
        *protocol = choice.profile.clone();
    }
    *connection = ConnectionFields::from_model_choice(choice);
}

/// Draft values written by the footer form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddForm {
    /// Name field (blank = keep the detected label).
    pub name: String,
    /// Protocol id (`""` = 不指定).
    pub protocol: String,
    /// Model id (`""` = 自动).
    pub model: String,
    /// Link override (`""` = keep the detected link).
    pub link: String,
    /// Accent palette key.
    pub color: String,
    /// Device icon key.
    pub icon: String,
    pub wired_vid: String,
    pub wired_pid: String,
    pub wired_match: String,
    pub wireless_vid: String,
    pub wireless_pid: String,
    pub bt_match: String,
}

impl Default for AddForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            protocol: String::new(),
            model: String::new(),
            link: String::new(),
            color: "blue".to_owned(),
            icon: "mouse".to_owned(),
            wired_vid: String::new(),
            wired_pid: String::new(),
            wired_match: String::new(),
            wireless_vid: String::new(),
            wireless_pid: String::new(),
            bt_match: String::new(),
        }
    }
}

/// Validate the add form before it reaches the store.
pub fn validate_form(device: &DiscoveredDevice, form: &AddForm) -> Result<(), String> {
    if device.vid.trim().is_empty()
        && device.pid.trim().is_empty()
        && device.bt_addr.trim().is_empty()
        && device.instance.trim().is_empty()
    {
        return Err("设备没有可用的硬件标识".to_owned());
    }
    if device.model_candidates.len() > 1 && form.model.trim().is_empty() {
        return Err("请先为共用接收器的设备选择型号".to_owned());
    }
    if form.name.chars().count() > 64 {
        return Err("设备名称太长（最多 64 字）".to_owned());
    }
    Ok(())
}

/// Full JSON written for a new device (same shape as `to_device_value` plus form).
pub fn build_device_value(device: &DiscoveredDevice, form: &AddForm) -> Value {
    let label = if form.name.trim().is_empty() {
        device.label.clone()
    } else {
        form.name.trim().to_owned()
    };
    json!({
        "id": device.id.clone(),
        "key": device.id.clone(),
        "label": label,
        "vid": device.vid.clone(),
        "pid": device.pid.clone(),
        "wired_vid": form.wired_vid.clone(),
        "wired_pid": form.wired_pid.clone(),
        "wired_match": form.wired_match.clone(),
        "wireless_vid": form.wireless_vid.clone(),
        "wireless_pid": form.wireless_pid.clone(),
        "bt_match": form.bt_match.clone(),
        "profile": form.protocol.clone(),
        "link": if form.link.trim().is_empty() {
            device.link.clone()
        } else {
            form.link.clone()
        },
        "bt_addr": device.bt_addr.clone(),
        "icon": form.icon.clone(),
        "color": form.color.clone(),
        "colors": {},
        "model": form.model.clone(),
        "instance": device.instance.clone(),
    })
}

/// Fields merged into an already-configured device (`更新`).
pub fn update_fields(device: &DiscoveredDevice, form: &AddForm) -> Map<String, Value> {
    let mut fields = Map::new();
    let label = if form.name.trim().is_empty() {
        device.label.clone()
    } else {
        form.name.trim().to_owned()
    };
    for (key, value) in [
        ("label", Value::from(label)),
        ("profile", Value::from(form.protocol.clone())),
        ("model", Value::from(form.model.clone())),
        ("instance", Value::from(device.instance.clone())),
        ("color", Value::from(form.color.clone())),
        ("icon", Value::from(form.icon.clone())),
        (
            "link",
            Value::from(if form.link.trim().is_empty() {
                device.link.clone()
            } else {
                form.link.clone()
            }),
        ),
        ("wired_vid", Value::from(form.wired_vid.clone())),
        ("wired_pid", Value::from(form.wired_pid.clone())),
        ("wired_match", Value::from(form.wired_match.clone())),
        ("wireless_vid", Value::from(form.wireless_vid.clone())),
        ("wireless_pid", Value::from(form.wireless_pid.clone())),
        ("bt_match", Value::from(form.bt_match.clone())),
    ] {
        fields.insert(key.to_owned(), value);
    }
    fields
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

/// The add-device root view.
pub struct AddView {
    state: Entity<AppState>,
    mode: AddMode,
    scanning: bool,
    detecting: bool,
    /// A scan pass has completed (even with zero rows) → list shows scan results.
    scan_ready: bool,
    /// First scan finished: reset selection/check to none (no auto-check).
    auto_check_pending: bool,
    scan: Vec<DiscoveredDevice>,
    /// Full model catalog from the last scan (`discover::ScanBatch::models`).
    models: Vec<ModelChoice>,
    selected: Option<String>,
    /// Devices checked for batch add, in check order (`checkedIds`).
    checked: Vec<String>,
    /// Per-device picked model id (device id → model id), so a batch add keeps
    /// each device's own choice after the highlight moves on.
    model_picks: HashMap<String, String>,
    picker_open: bool,
    picker_auto_scroll: bool,
    picker_leading_pad: f32,
    /// 最近一次居中时的 (dpi, 视口高) 位模式；窗口尺寸或 DPI 变化时重新居中。
    picker_center_key: Option<(u32, u32)>,
    picker_search: String,
    offset: usize,
    protocol: String,
    model: String,
    link: String,
    color: ColorKey,
    icon: DeviceIconName,
    draft_name: String,
    connection: ConnectionFields,
    probe: Option<(bool, String)>,
    status: Option<String>,
    picker_scroll: ScrollViewState,
    /// Menu-toggle Lottie (hamburger ↔ X) for the model trigger.
    menu_play: vxe_ui::motion::LottiePlay,
    /// A 16 ms repaint loop is driving `menu_play`.
    menu_ticker: bool,
    scan_rx: Option<Receiver<ScanOutcome>>,
    detect_rx: Option<Receiver<DetectResult>>,
    name_field: Entity<TextField>,
    picker_search_field: Entity<TextField>,
    diag_model_field: Entity<TextField>,
    backdrop: AuxiliaryBackdrop,
    resize_gate: crate::views::ResizeBakeGate,
    _state_observation: Subscription,
}

impl AddView {
    /// Build the view bound to the shared state.
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observation = cx.observe(&state, |_view, _state, cx| cx.notify());
        let theme = Theme::from_id(state.read(cx).theme);
        let style = ControlStyle::new(theme, Metrics::default());
        let weak = cx.weak_entity();
        let name_field = cx.new(|cx| {
            text_field(
                window,
                cx,
                "设备名称",
                move |text, _, cx| {
                    if let Some(view) = weak.upgrade() {
                        view.update(cx, |view, cx| {
                            view.draft_name = text.to_owned();
                            cx.notify();
                        });
                    }
                },
                |_, _, _| {},
                style,
            )
        });
        name_field.update(cx, |field, cx| {
            field.input().update(cx, |input, cx| {
                input.set_text_align(TextAlign::Center, cx);
            });
        });
        let search_weak = cx.weak_entity();
        let picker_search_field = cx.new(|cx| {
            text_field(
                window,
                cx,
                "搜索型号 / 厂家 / 别名…",
                move |text, _, cx| {
                    if let Some(view) = search_weak.upgrade() {
                        view.update(cx, |view, cx| {
                            view.picker_search = text.to_owned();
                            view.picker_scroll.offset = 0.0;
                            view.picker_leading_pad = 0.0;
                            view.picker_center_key = None;
                            cx.notify();
                        });
                    }
                },
                |_, _, _| {},
                style,
            )
            .with_bare()
        });
        let diag_field_weak = cx.weak_entity();
        let diag_model_field = cx.new(|cx| {
            text_field(
                window,
                cx,
                "实际型号（可选，如 迈从 A7 V2）",
                move |text, _window, cx| {
                    if let Some(view) = diag_field_weak.upgrade() {
                        view.update(cx, |view, cx| view.set_diag_model_text(text, cx));
                    }
                },
                |_, _, _| {},
                style,
            )
            .with_centered_accent(cx)
        });
        let view = Self {
            state,
            mode: AddMode::Add,
            scanning: false,
            detecting: false,
            scan_ready: false,
            auto_check_pending: false,
            scan: Vec::new(),
            models: Vec::new(),
            selected: None,
            checked: Vec::new(),
            model_picks: HashMap::new(),
            picker_open: false,
            picker_auto_scroll: false,
            picker_leading_pad: 0.0,
            picker_center_key: None,
            picker_search: String::new(),
            offset: 0,
            protocol: String::new(),
            model: String::new(),
            link: String::new(),
            color: ColorKey::Blue,
            icon: DeviceIconName::Mouse,
            draft_name: String::new(),
            connection: ConnectionFields::default(),
            probe: None,
            status: None,
            picker_scroll: ScrollViewState::new(PICKER_VISIBLE_ROWS as f32 * PICKER_ROW_H),
            menu_play: vxe_ui::motion::LottiePlay::new(false, vxe_ui::motion::MENU_LOTTIE_MS),
            menu_ticker: false,
            scan_rx: None,
            detect_rx: None,
            name_field,
            picker_search_field,
            diag_model_field,
            backdrop: AuxiliaryBackdrop::default(),
            resize_gate: crate::views::ResizeBakeGate::new(),
            _state_observation: observation,
        };
        // The window scans as soon as it opens (`add-open`); do the same on
        // the first frame so the configured pre-scan list becomes interactable.
        cx.spawn(async move |view, cx| {
            // Debug QA hook: `VXE_GPUI_NO_SCAN=1` keeps the initial empty state
            // (static parity captures against the `add-empty` golden).
            if cfg!(debug_assertions) && std::env::var_os("VXE_GPUI_NO_SCAN").is_some() {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_millis(30))
                .await;
            let _ = view.update(cx, |view, cx| view.start_scan(cx));
        })
        .detach();
        view
    }

    fn selected_device(&self) -> Option<&DiscoveredDevice> {
        let id = self.selected.as_deref()?;
        self.scan.iter().find(|device| device.id == id)
    }

    fn configured(&self, cx: &Context<Self>) -> Vec<Value> {
        self.state.read(cx).devices.clone()
    }

    fn existing_id(&self, cx: &Context<Self>) -> Option<String> {
        let device = self.selected_device()?;
        self.configured(cx)
            .iter()
            .find(|entry| same_hardware(entry, device))
            .and_then(|entry| entry.get("id").and_then(Value::as_str))
            .map(str::to_owned)
    }

    /// Full model rows: placeholder + the whole model catalog (+ current fallback).
    fn model_rows(&self) -> Vec<Choice> {
        let label = self.current_model_label();
        let mut rows = model_choices(&self.models, &self.model, &label);
        rows[0].label = model_placeholder(self.selected_device()).to_owned();
        rows
    }

    /// Display label of the selected model (catalog first, then scan candidates).
    fn current_model_label(&self) -> String {
        if self.model.trim().is_empty() {
            return String::new();
        }
        if let Some(model) = self.models.iter().find(|model| model.id == self.model) {
            return model.label.clone();
        }
        if let Some(device) = self.selected_device() {
            if let Some(choice) = device
                .model_candidates
                .iter()
                .find(|choice| choice.id == self.model)
            {
                return choice.label.clone();
            }
            if device.model == self.model && !device.model_label.trim().is_empty() {
                return device.model_label.clone();
            }
        }
        self.model.clone()
    }

    /// Find one model choice by id: scan candidates first, then the catalog.
    fn find_model_choice(&self, device: Option<&DiscoveredDevice>, id: &str) -> Option<ModelChoice> {
        if id.is_empty() {
            return None;
        }
        device
            .and_then(|device| device.model_candidates.iter().find(|choice| choice.id == id))
            .or_else(|| self.models.iter().find(|choice| choice.id == id))
            .cloned()
    }

    /// A model must be picked before saving/testing (`modelNeedsPick`).
    fn model_needs_pick(&self) -> bool {
        self.model.trim().is_empty()
    }

    /// Rows shown in the list: scan results once available, else configured.
    fn list_rows(&self, cx: &Context<Self>) -> (Vec<AddRow>, Vec<Value>) {
        let app = self.state.read(cx);
        let config = app.devices.clone();
        let statuses = app.statuses.clone();
        if self.scan_ready {
            (scan_rows(&self.scan, &statuses, &config), config)
        } else {
            (configured_rows(&config, &statuses), config)
        }
    }

    fn start_scan(&mut self, cx: &mut Context<Self>) {
        if self.scanning || self.detecting {
            return;
        }
        self.scanning = true;
        self.scan_ready = false;
        self.auto_check_pending = false;
        self.status = None;
        self.probe = None;
        self.picker_open = false;
        self.picker_auto_scroll = false;
        self.picker_leading_pad = 0.0;
        self.selected = None;
        self.checked.clear();
        self.model_picks.clear();
        self.mode = AddMode::Add;
        self.offset = 0;
        self.draft_name.clear();
        self.protocol.clear();
        self.model.clear();
        self.link.clear();
        self.connection = ConnectionFields::default();
        self.picker_search.clear();
        println!("[add] scan requested");
        cx.notify();

        let known: Vec<DeviceSpec> = self
            .state
            .read(cx)
            .devices
            .iter()
            .map(DeviceSpec::from_json)
            .collect();
        let dirs = refresh::profile_dirs();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("vxe-add-scan".to_owned())
            .spawn(move || {
                let _ = sender.send(discover::scan_batch(&dirs, &known));
            });
        match spawned {
            Ok(_) => {
                self.scan_rx = Some(receiver);
                self.pump(cx);
            }
            Err(error) => {
                self.scanning = false;
                self.status = Some(format!("扫描线程不可用：{error}"));
                cx.notify();
            }
        }
    }

    fn run_detect(&mut self, cx: &mut Context<Self>) {
        if self.scanning || self.detecting {
            return;
        }
        let Some(device) = self.selected_device().cloned() else {
            self.status = Some("先选择一台设备再试读".to_owned());
            cx.notify();
            return;
        };
        let form = self.form();
        let spec = DeviceSpec::from_json(&build_device_value(&device, &form));
        let protocol = form.protocol.clone();
        let dirs = refresh::profile_dirs();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("vxe-add-detect".to_owned())
            .spawn(move || {
                let _ = sender.send(discover::detect(&spec, &protocol, &dirs));
            });
        match spawned {
            Ok(_) => {
                self.detecting = true;
                self.probe = None;
                self.status = None;
                self.detect_rx = Some(receiver);
                println!(
                    "[add] test-read device={} protocol={}",
                    device.id, form.protocol
                );
                self.pump(cx);
            }
            Err(error) => {
                self.status = Some(format!("试读线程不可用：{error}"));
                cx.notify();
            }
        }
    }

    fn probe_picking_disabled(&self) -> bool {
        self.scanning || self.detecting
    }

    fn selected_blocked(&self) -> bool {
        self.selected_device()
            .is_some_and(|device| device.blocked.is_some())
    }

    /// Poll every worker channel until none is left; never blocks the UI thread.
    fn pump(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let keep = view
                    .update(cx, |view, cx| {
                        let changed = view.apply_workers(cx);
                        if changed {
                            cx.notify();
                        }
                        view.has_workers()
                    })
                    .unwrap_or_default();
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn has_workers(&self) -> bool {
        self.scan_rx.is_some() || self.detect_rx.is_some()
    }

    fn apply_workers(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if let Some(receiver) = self.scan_rx.take() {
            match receiver.try_recv() {
                Ok(outcome) => {
                    let ScanOutcome { devices, models } = outcome;
                    self.state.update(cx, |app, cx| {
                        let mut changed = false;
                        for (id, fields) in recognized_label_updates(&app.devices, &devices) {
                            match app.save_device_fields(&id, fields) {
                                Ok(()) => changed = true,
                                Err(error) => {
                                    eprintln!("[add] recognized label save failed: {error}")
                                }
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                    });
                    self.scanning = false;
                    self.scan_ready = true;
                    self.scan = devices;
                    self.auto_check_pending = !self.scan.is_empty();
                    self.models = models;
                    self.probe = None;
                    self.status = if self.scan.is_empty() {
                        Some("没有找到可读电量的设备".to_owned())
                    } else {
                        None
                    };
                    println!(
                        "[add] scan finished {} rows, {} models",
                        self.scan.len(),
                        self.models.len()
                    );
                    changed = true;
                }
                Err(TryRecvError::Empty) => self.scan_rx = Some(receiver),
                Err(TryRecvError::Disconnected) => {
                    self.scanning = false;
                    self.status = Some("扫描线程异常结束".to_owned());
                    changed = true;
                }
            }
        }
        if let Some(receiver) = self.detect_rx.take() {
            match receiver.try_recv() {
                Ok(result) => {
                    self.detecting = false;
                    self.probe = Some((result.ok, result.text));
                    changed = true;
                }
                Err(TryRecvError::Empty) => self.detect_rx = Some(receiver),
                Err(TryRecvError::Disconnected) => {
                    self.detecting = false;
                    self.status = Some("试读线程异常结束".to_owned());
                    changed = true;
                }
            }
        }
        changed
    }

    fn form(&self) -> AddForm {
        AddForm {
            name: self.draft_name.clone(),
            protocol: self.protocol.clone(),
            model: self.model.clone(),
            link: self.link.clone(),
            color: self.color.as_str().to_owned(),
            icon: self.icon.as_str().to_owned(),
            wired_vid: self.connection.wired_vid.clone(),
            wired_pid: self.connection.wired_pid.clone(),
            wired_match: self.connection.wired_match.clone(),
            wireless_vid: self.connection.wireless_vid.clone(),
            wireless_pid: self.connection.wireless_pid.clone(),
            bt_match: self.connection.bt_match.clone(),
        }
    }

    fn clear_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        self.mode = AddMode::Add;
        self.protocol.clear();
        self.model.clear();
        self.link.clear();
        self.draft_name.clear();
        self.connection = ConnectionFields::default();
        self.probe = None;
        self.status = None;
        self.name_field
            .update(cx, |field, cx| field.set_value("", window, cx));
    }

    /// Make `device` the form owner (`selectDevice`).
    fn select_device(
        &mut self,
        device: &DiscoveredDevice,
        existing: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = |entry: &Value, key: &str| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let (label, color, mut icon) = match existing {
            Some(entry) => (
                preferred_name(Some(entry), device),
                text(entry, "color"),
                text(entry, "icon"),
            ),
            None => (
                preferred_name(None, device),
                device.color.clone(),
                device.icon.clone(),
            ),
        };
        let system_channel = is_system_channel_device(device);
        let SelectedRouting {
            mut protocol,
            mut model,
            mut link,
            mut connection,
        } = resolve_selected_routing(device, existing);
        // 共用 VID:PID 的设备记住上次点选的型号；选中别的再切回来不丢。
        if existing.is_none()
            && let Some(pick) = self
                .model_picks
                .get(&device.id)
                .and_then(|id| {
                    device
                        .model_candidates
                        .iter()
                        .find(|choice| &choice.id == id)
                        .or_else(|| self.models.iter().find(|model| &model.id == id))
                })
                .cloned()
        {
            if is_device_icon_key(&pick.icon) {
                icon = pick.icon.clone();
            }
            apply_model_choice_fields(
                system_channel,
                &mut protocol,
                &mut model,
                &mut link,
                &mut connection,
                &pick,
            );
        }
        self.selected = Some(device.id.clone());
        self.mode = if existing.is_some() {
            AddMode::Edit
        } else {
            AddMode::Add
        };
        self.draft_name = label;
        self.color = ColorKey::from_str(&color).unwrap_or_else(|| pick_color(&self.configured(cx)));
        self.icon = ui_device_icon(&icon);
        self.protocol = protocol;
        self.model = model;
        self.link = link;
        self.connection = connection;
        // 共用 VID:PID 且候选协议不同：等用户点选型号；协议等价时默认取第一台。
        if self.model.trim().is_empty()
            && let Some(first) = auto_model_choice(device)
        {
            self.apply_model_choice(first);
            // 编辑已有设备时，已有配置的非空连接字段不被型号默认值清掉；
            // 系统通道行保持设备通道自己的连接元数据。
            if !system_channel {
                self.connection = self
                    .connection
                    .clone()
                    .with_existing_preferred(existing);
            }
            // 自动识别出型号时，旧复合协议名（如 "VXE V3 NK / R1 Nearlink 鼠标"）改成具体型号名。
            let current = self.draft_name.trim();
            if current.is_empty()
                || neutral_label(current, device)
                || current == device.profile_label
                || current == device.model_label
            {
                self.draft_name = first.label.clone();
            }
        } else if let Some(choice) = device
            .model_candidates
            .iter()
            .chain(self.models.iter())
            .find(|choice| choice.id == self.model)
        {
            let current = self.draft_name.trim();
            if current.is_empty()
                || neutral_label(current, device)
                || current == device.profile_label
            {
                self.draft_name = choice.label.clone();
            }
        }
        self.probe = device.level.map(|_| (true, hit_text(device)));
        self.status = None;
        self.picker_open = false;
        self.picker_auto_scroll = false;
        self.picker_leading_pad = 0.0;
        let name = self.draft_name.clone();
        self.name_field.update(cx, |field, cx| {
            field.set_value(name, window, cx);
        });
        println!(
            "[add] select {} name={} existing={} profile={} model={}",
            device.id,
            self.draft_name,
            existing.is_some(),
            self.protocol,
            self.model
        );
        if existing.is_none() && !self.model.trim().is_empty() {
            self.model_picks
                .insert(device.id.clone(), self.model.clone());
        }
        cx.notify();
    }

    /// Apply the form side effects of a picked model (name / icon / link /
    /// default protocol), the model branch of `choose_choice`.
    fn apply_model_choice(&mut self, choice: &vxe_core::battery::models::ModelChoice) {
        let system_channel = self.selected_device().is_some_and(is_system_channel_device)
            || is_system_channel_profile(&self.protocol);
        if is_device_icon_key(&choice.icon) {
            self.icon = ui_device_icon(&choice.icon);
        }
        apply_model_choice_fields(
            system_channel,
            &mut self.protocol,
            &mut self.model,
            &mut self.link,
            &mut self.connection,
            choice,
        );
    }

    fn toggle_row(&mut self, row: AddRow, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(position) = self.checked.iter().position(|id| id == &row.id) {
            self.checked.remove(position);
            if self.selected.as_deref() == Some(row.id.as_str()) {
                if let Some(last) = self.checked.last().cloned() {
                    if let Some(device) = self.scan.iter().find(|device| device.id == last).cloned()
                    {
                        let config = self.configured(cx);
                        let existing = config
                            .iter()
                            .find(|entry| same_hardware(entry, &device))
                            .cloned();
                        self.select_device(&device, existing.as_ref(), window, cx);
                    }
                } else {
                    self.clear_form(window, cx);
                }
            }
            self.status = None;
            println!("[add] uncheck {}", row.id);
            cx.notify();
            return;
        }
        self.checked.push(row.id.clone());
        let Some(device) = self.scan.iter().find(|device| device.id == row.id).cloned() else {
            return;
        };
        let config = self.configured(cx);
        let existing = config
            .iter()
            .find(|entry| same_hardware(entry, &device))
            .cloned();
        self.select_device(&device, existing.as_ref(), window, cx);
        println!("[add] check {} ({} checked)", row.id, self.checked.len());
    }

    /// 把表单重置为本次扫描的识别结果 (`resetRecognized`).
    fn reset_recognized(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self.selected_device().cloned() else {
            return;
        };
        self.draft_name = device.label.clone();
        self.protocol = system_channel_profile(&device.profile)
            .map(str::to_owned)
            .unwrap_or_else(|| device.profile.clone());
        self.model = device.model.clone();
        self.link = device.link.clone();
        self.connection = ConnectionFields::from_device(&device);
        // 与 `select_device` 一致：共用 VID:PID 且协议冲突时不自动取第一个候选。
        if self.model.trim().is_empty()
            && let Some(first) = auto_model_choice(&device)
        {
            self.apply_model_choice(first);
            self.draft_name = first.label.clone();
        }
        if self.mode == AddMode::Add && !self.model.trim().is_empty() {
            self.model_picks.insert(device.id.clone(), self.model.clone());
        }
        self.color =
            ColorKey::from_str(&device.color).unwrap_or_else(|| pick_color(&self.configured(cx)));
        self.icon = ui_device_icon(&device.icon);
        self.probe = device.level.map(|_| (true, hit_text(&device)));
        self.status = None;
        let name = self.draft_name.clone();
        self.name_field.update(cx, |field, cx| {
            field.set_value(name, window, cx);
        });
        println!("[add] reset recognized values for {}", device.id);
        cx.notify();
    }

    /// Apply a picked model from the popover (whole catalog + device candidates).
    fn choose_choice(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.draft_name.trim().to_owned();
        let device = self.selected_device().cloned();
        let previous = self.current_model_label();
        let mut suggested_name: Option<String> = None;
        if id.is_empty() {
            self.model.clear();
        } else if let Some(choice) = self.find_model_choice(device.as_ref(), &id) {
            let auto = before.is_empty()
                || device
                    .as_ref()
                    .is_some_and(|device| neutral_label(&before, device))
                || device.as_ref().is_some_and(|device| {
                    before == device.profile_label || before == device.model_label
                })
                || before == previous;
            if auto {
                self.draft_name = choice.label.clone();
                suggested_name = Some(choice.label.clone());
            }
            self.apply_model_choice(&choice);
        } else {
            self.model = id.clone();
        }
        if let Some(name) = suggested_name {
            self.name_field.update(cx, |field, cx| {
                field.set_value(name, window, cx);
            });
        }
        if self.mode == AddMode::Add
            && let Some(device) = &device
        {
            if self.model.trim().is_empty() {
                self.model_picks.remove(&device.id);
            } else {
                self.model_picks.insert(device.id.clone(), self.model.clone());
            }
        }
        self.picker_open = false;
        self.picker_auto_scroll = false;
        self.picker_leading_pad = 0.0;
        self.picker_search.clear();
        self.probe = None;
        self.status = None;
        println!("[add] picker -> {}", id);
        cx.notify();
    }

    fn set_diag_model_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.state.update(cx, |app, _| {
            app.set_diag_actual_model(text);
        });
        cx.notify();
    }

    /// 打开「测试反馈」：目标 = 当前选中设备 + 表单里的名称 / 型号 / 协议 / 连接方式。
    fn open_test_feedback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self.selected_device().cloned() else {
            return;
        };
        let form = self.form();
        let value = build_device_value(&device, &form);
        let spec = DeviceSpec::from_json(&value);
        let label = value
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(&device.label)
            .to_owned();
        let model_label = self.current_model_label();
        let blocked = device.blocked;
        self.picker_open = false;
        self.picker_auto_scroll = false;
        self.picker_leading_pad = 0.0;
        self.picker_search.clear();
        let opened = self.state.update(cx, |app, cx| {
            let opened =
                app.open_add_diag_popover(spec, &label, &model_label, blocked, (0.0, 0.0));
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

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.probe_picking_disabled() {
            self.status = Some("请等待当前任务结束".to_owned());
            cx.notify();
            return;
        }
        let Some(device) = self.selected_device().cloned() else {
            self.status = Some("先选择一台要保存的设备".to_owned());
            cx.notify();
            return;
        };
        // 批量添加：当前高亮设备用表单值，其余按勾选顺序保留识别结果。
        if self.checked.len() > 1 {
            let config = self.configured(cx);
            let fresh = fresh_checked(&self.scan, &self.checked, &config);
            if fresh.is_empty() {
                self.status = Some("选中的设备都已添加，无需重复添加".to_owned());
                cx.notify();
                return;
            }
            if !unresolved_checked(
                &self.scan,
                &self.checked,
                &config,
                self.selected.as_deref(),
                self.model_needs_pick() && !self.selected_blocked(),
                &self.model_picks,
            )
            .is_empty()
            {
                self.status = Some("请先为共用接收器的设备选择型号".to_owned());
                cx.notify();
                return;
            }
            let form = self.form();
            let mut ok = 0usize;
            let mut last_error = String::new();
            for fresh_device in &fresh {
                let use_form = self.selected.as_deref() == Some(fresh_device.id.as_str());
                let item_form = if use_form {
                    form.clone()
                } else {
                    let mut name = fresh_device.label.clone();
                    let system_channel = is_system_channel_device(fresh_device);
                    let mut protocol = system_channel_profile(&fresh_device.profile)
                        .map(str::to_owned)
                        .unwrap_or_else(|| fresh_device.profile.clone());
                    let mut model = fresh_device.model.clone();
                    let mut link = fresh_device.link.clone();
                    let mut icon = match fresh_device.icon.as_str() {
                        "keyboard" | "headset" | "earbuds" | "gamepad" => {
                            fresh_device.icon.clone()
                        }
                        _ => "mouse".to_owned(),
                    };
                    let mut connection = ConnectionFields::from_device(fresh_device);
                    // 共用接收器的设备：优先用记住/点选的型号；协议等价时才兜底
                    // 第一个候选。协议冲突且没选过的设备已由 unresolved_checked 拦住。
                    if model.trim().is_empty()
                        && let Some(choice) = self
                            .model_picks
                            .get(&fresh_device.id)
                            .and_then(|id| {
                                fresh_device
                                    .model_candidates
                                    .iter()
                                    .find(|choice| &choice.id == id)
                                    .or_else(|| self.models.iter().find(|model| &model.id == id))
                            })
                            .or_else(|| auto_model_choice(fresh_device))
                    {
                        if is_device_icon_key(&choice.icon) {
                            icon = choice.icon.clone();
                        }
                        apply_model_choice_fields(
                            system_channel,
                            &mut protocol,
                            &mut model,
                            &mut link,
                            &mut connection,
                            choice,
                        );
                        if !system_channel {
                            let current = name.trim();
                            if current.is_empty()
                                || neutral_label(current, fresh_device)
                                || current == fresh_device.profile_label
                                || current == fresh_device.model_label
                            {
                                name = choice.label.clone();
                            }
                        }
                    }
                    AddForm {
                        name,
                        protocol,
                        model,
                        link,
                        color: ColorKey::from_str(&fresh_device.color)
                            .map(|color| color.as_str().to_owned())
                            .unwrap_or_else(|| pick_color(&config).as_str().to_owned()),
                        icon,
                        wired_vid: connection.wired_vid,
                        wired_pid: connection.wired_pid,
                        wired_match: connection.wired_match,
                        wireless_vid: connection.wireless_vid,
                        wireless_pid: connection.wireless_pid,
                        bt_match: connection.bt_match,
                    }
                };
                let value = build_device_value(fresh_device, &item_form);
                match self.state.update(cx, |app, _| app.save_device(value, None)) {
                    Ok(_) => ok += 1,
                    Err(message) => last_error = message,
                }
            }
            let total = fresh.len();
            if ok == total {
                println!("[add] batch saved {ok} devices");
                self.checked.clear();
                self.state.update(cx, |app, _| app.begin_refresh());
                self.status = None;
                crate::state::send_global_action(AppAction::RefreshNow);
                crate::state::send_global_action(AppAction::Hide(
                    vxe_core::surface::SurfaceId::Add,
                ));
            } else {
                self.status = Some(if ok > 0 {
                    format!("已添加 {ok} 台，{} 台失败：{last_error}", total - ok)
                } else {
                    last_error
                });
            }
            cx.notify();
            return;
        }
        if self.model_needs_pick() && !self.selected_blocked() {
            self.status = Some("请先选择设备型号".to_owned());
            cx.notify();
            return;
        }
        let form = self.form();
        if let Err(message) = validate_form(&device, &form) {
            self.status = Some(message);
            cx.notify();
            return;
        }
        let existing = self.existing_id(cx);
        let value = if existing.is_some() {
            Value::Object(update_fields(&device, &form))
        } else {
            build_device_value(&device, &form)
        };
        let result = self
            .state
            .update(cx, |app, _| app.save_device(value, existing.as_deref()));
        match result {
            Ok(saved) => {
                let id = saved
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("-")
                    .to_owned();
                println!(
                    "[add] saved device={} label={} profile={} model={}",
                    id,
                    saved.get("label").and_then(Value::as_str).unwrap_or("-"),
                    form.protocol,
                    form.model
                );
                self.state.update(cx, |app, _| {
                    app.begin_refresh();
                });
                self.status = None;
                crate::state::send_global_action(AppAction::RefreshNow);
                crate::state::send_global_action(AppAction::Hide(
                    vxe_core::surface::SurfaceId::Add,
                ));
            }
            Err(message) => {
                eprintln!("[add] save failed: {message}");
                self.status = Some(format!("保存失败：{message}"));
            }
        }
        cx.notify();
    }
}

impl Render for AddView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.state.read(cx).awaiting_panel_bounds(SurfaceId::Add) {
            return div().size_full();
        }
        let (theme, motion, minimal) = {
            let app = self.state.read(cx);
            let minimal = crate::views::minimal_style::is_minimal(&app.store);
            crate::views::minimal_style::sync_button_motion(minimal);
            let theme = if minimal {
                Theme::minimal(app.theme)
            } else {
                Theme::from_id(app.theme)
            };
            (
                theme,
                window_motion::panel_frame(app, SurfaceId::Add, window),
                minimal,
            )
        };
        let tokens = theme.tokens;
        let metrics = window_motion::metrics(Metrics::default(), &motion);
        let style = ControlStyle::new(theme, metrics);
        let settled = self.resize_gate.settled(motion.panel_size(window), cx);
        let (backdrop, label) = if minimal {
            let pal = crate::views::minimal_style::pal(theme.id);
            (
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(metrics.s(ADD_RADIUS)))
                    .bg(pal.surface),
                None,
            )
        } else {
            self.backdrop.panel_texture(
                theme,
                window,
                self.state.read(cx),
                motion,
                ADD_RADIUS,
                settled,
            )
        };
        let window_size = motion.panel_size(window);
        // Extra height beyond the 459×586.5 design grows the device list; a
        // shorter window scrolls the form between the fixed header and footer.
        let panel_height = window_size.1;
        let extra_h = (panel_height - ADD_HEIGHT).max(0.0);
        let list_h = ADD_LIST_HEIGHT + extra_h;
        let rows_per_page = add_rows_per_page(panel_height);
        let footer_mb = (panel_height - (ADD_FOOTER_TOP + ADD_FOOTER_HEIGHT)).clamp(8.0, ADD_FOOTER_MB);
        let ink: Hsla = tokens.ink().into();
        let ink2: Hsla = tokens.ink2().into();
        let ink3: Hsla = tokens.ink3().into();
        let accent: Hsla = tokens.accent().into();
        let entity = cx.entity();

        // Menu-toggle Lottie follows the picker overlay (700 ms hamburger ↔ X).
        // The add surface has no shared animation ticker, so a local 16 ms loop
        // drives the morph while it runs.
        let now = now_ms();
        self.menu_play.set_target(self.picker_open, now);
        if self.menu_play.is_animating(now) && !self.menu_ticker {
            self.menu_ticker = true;
            cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    let Ok(keep) = view.update(cx, |view, cx| {
                        let now = now_ms();
                        view.menu_play.set_target(view.picker_open, now);
                        cx.notify();
                        if view.menu_play.is_animating(now) {
                            true
                        } else {
                            view.menu_ticker = false;
                            false
                        }
                    }) else {
                        break;
                    };
                    if !keep {
                        break;
                    }
                }
            })
            .detach();
        }
        let menu_progress = self.menu_play.sample(now);

        // 扫描完成后初始一律「全部不选中 / 不勾选」；点击条目才选中并反相勾选。
        if std::mem::take(&mut self.auto_check_pending) {
            self.checked.clear();
            self.model_picks.clear();
            self.clear_form(window, cx);
            println!("[add] default: nothing selected or checked");
        }

        let (rows, _config) = self.list_rows(cx);
        let total = rows.len();
        if total <= rows_per_page {
            self.offset = 0;
        } else {
            self.offset = self.offset.min(total - rows_per_page);
        }
        let page: Vec<AddRow> = rows
            .iter()
            .skip(self.offset)
            .take(rows_per_page)
            .cloned()
            .collect();

        // ----- header -----------------------------------------------------
        // 设备页「设备列表」胶囊的直接复用：同一个 cta_button，按 28.9 / 44 缩放适配标题行。
        let library_style = ControlStyle {
            metrics: Metrics {
                zoom: metrics.zoom * (28.9 / 44.0),
                ..metrics
            },
            ..style
        };
        let library_button = Triggers::wrap(
            "add-library",
            // 固定成胶囊本体尺寸：复用 cta_button 时它自带的右侧 4 设计 px 外边距
            // 会撑大 Trigger 记录的源 bounds，使飞行/回落胶囊比按钮宽 2.63px、中心
            // 右偏，展开与收起与按钮对不齐。
            div()
                .occlude()
                .w(library_style.px(142.0))
                .h(library_style.px(44.0))
                .child(crate::views::main::cta_button(
                    library_style,
                    false,
                    true,
                    |_, _, cx| {
                        Triggers::open(cx, "add-library");
                    },
                )),
        );
        let header = div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(metrics.s(ADD_HEADER_HEIGHT)))
            .when(!motion.transitioning(), |el| {
                el.on_mouse_down(gpui::MouseButton::Left, crate::shell::drag_caption)
            })
            .child(
                div()
                    .absolute()
                    .top(px(metrics.s(17.0)))
                    .left(px(metrics.s(ADD_PAD_X)))
                    .flex()
                    .items_center()
                    .gap(px(metrics.s(12.75)))
                    .child(text_el(
                        self.mode.header(),
                        TextSpec::new(FONT_BODY, 17.85, FontWeight::BOLD),
                        ink,
                    ))
                    .child(library_button),
            )
            .child(
                div()
                    .absolute()
                    .top(px(metrics.s(52.4)))
                    .left(px(metrics.s(20.0)))
                    .right(px(metrics.s(20.0)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(text_el(
                        self.mode.subtitle_prefix(),
                        TextSpec::new(FONT_BODY, 16.0, FontWeight::BOLD),
                        accent,
                    ))
                    .child(text_el(
                        self.mode.subtitle_highlight(),
                        TextSpec::new(FONT_BODY, 16.0, FontWeight::BOLD),
                        accent,
                    )),
            )
            .child(
                div()
                    .absolute()
                    .top(px(metrics.s(17.0)))
                    .right(px(metrics.s(8.5)))
                    .occlude()
                    .child(icon_button(
                        "add-close",
                        LineIconName::Close,
                        31,
                        PillButtonVariant::Ghost,
                        false,
                        |_, _, _| {
                            crate::state::send_global_action(AppAction::Hide(
                                vxe_core::surface::SurfaceId::Add,
                            ))
                        },
                        style,
                    )),
            );

        let busy = self.scanning || self.detecting;
        let rescan_color = if busy { ink3 } else { accent };
        let rescan_entity = entity.clone();
        let rescan = div()
            .id("add-rescan")
            .h(px(metrics.s(16.0)))
            .flex()
            .items_center()
            .text_color(rescan_color)
            .font_family(FONT_BODY)
            .text_size(px(12.75))
            .font_weight(FontWeight::BOLD)
            .when(busy, |el| el.opacity(0.5))
            .when(!busy, |el| {
                el.cursor_pointer()
                    .hover(move |el| el.text_color(ink))
                    .on_click(move |_, _, cx| {
                        rescan_entity.update(cx, |view, cx| view.start_scan(cx));
                    })
            })
            .child(if self.scanning {
                "扫描中…"
            } else {
                "重新扫描"
            });
        let section_head = div().child(text_el(
            "本机设备",
            TextSpec::new(FONT_BODY, 12.75, FontWeight::BOLD),
            ink,
        ));
        let section_row = div()
            .flex_none()
            .w_full()
            .h(px(metrics.s(16.0)))
            .mt(px(metrics.s(11.9)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(metrics.s(12.0)))
            .child(section_head)
            .child(rescan);

        // ----- list -------------------------------------------------------
        let list = if self.scanning || page.is_empty() {
            let (title, detail) = if self.scanning {
                (
                    "正在扫描…",
                    "扫描本机 HID 与蓝牙设备，匹配电量协议；选中设备后可试读或测试反馈。",
                )
            } else {
                ("没有找到可读电量的设备", "蓝牙设备要先配对并连上再扫描。")
            };
            let empty_entity = entity.clone();
            div()
                .id("add-empty-list")
                .flex_none()
                .w_full()
                .mt(px(metrics.s(4.4)))
                .h(px(metrics.s(list_h)))
                .rounded(px(metrics.s(tokens.r_tile())))
                .border_1()
                .border_color(tokens.color("card-line"))
                .bg(solid_background(tokens.color("card")))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(metrics.s(6.8)))
                .px(px(metrics.s(15.3)))
                .child(text_el(
                    title,
                    TextSpec::new(FONT_BODY, 12.75, FontWeight::BOLD),
                    ink,
                ))
                .child(
                    div()
                        .max_w(px(metrics.s(260.0)))
                        .text_center()
                        .child(text_el(
                            detail,
                            TextSpec::new(FONT_BODY, 11.475, FontWeight::NORMAL),
                            tokens.color("muted").into(),
                        )),
                )
                .child(
                    div()
                        .id("add-empty-scan")
                        .opacity(if self.scanning { 0.5 } else { 1.0 })
                        .when(!self.scanning, |el| {
                            el.child(pill_button(
                                "add-rescan-cta",
                                "重新扫描",
                                PillButtonVariant::Primary,
                                ButtonSize::Sm,
                                Some(LineIconName::Refresh),
                                false,
                                move |_, _, cx| {
                                    empty_entity.update(cx, |view, cx| view.start_scan(cx));
                                },
                                style,
                            ))
                        })
                        .when(self.scanning, |el| {
                            el.child(pill_button(
                                "add-rescan-cta",
                                "扫描中…",
                                PillButtonVariant::Primary,
                                ButtonSize::Sm,
                                Some(LineIconName::Refresh),
                                true,
                                |_, _, _| {},
                                style,
                            ))
                        }),
                )
        } else {
            let mut children = Vec::new();
            for row in &page {
                children.push(
                    device_row_element(
                        row,
                        self.selected.as_deref(),
                        &self.checked,
                        entity.clone(),
                        style,
                        tokens,
                        ink,
                        ink2,
                        ink3,
                        accent,
                    )
                    .into_any_element(),
                );
            }
            let list_entity = entity.clone();
            let page_total = total;
            div()
                .id("add-list")
                .flex_none()
                .w_full()
                .mt(px(metrics.s(4.4)))
                .h(px(metrics.s(list_h)))
                .flex()
                .flex_col()
                .gap(px(metrics.s(ADD_ROW_GAP)))
                .on_scroll(move |event, _, cx| {
                    let delta = scroll_delta_px(event.delta);
                    if delta == 0.0 || page_total <= rows_per_page {
                        return;
                    }
                    cx.stop_propagation();
                    let step = if delta < 0.0 { -1i32 } else { 1i32 };
                    list_entity.update(cx, |view, cx| {
                        let next = (view.offset as i32 + step)
                            .clamp(0, (page_total - rows_per_page) as i32);
                        if next as usize != view.offset {
                            view.offset = next as usize;
                            cx.notify();
                        }
                    });
                })
                .children(children)
        };

        // ----- model selector row ----------------------------------------
        let choices = self.model_rows();
        let current_label = choice_label(&choices, self.model.as_str(), "自动");
        let placeholder = self.model.trim().is_empty();

        let probe_text = if self.detecting {
            "正在试读…".to_owned()
        } else if self.selected.is_none() {
            "先选择设备".to_owned()
        } else if self.model_needs_pick() && !self.selected_blocked() {
            "请选择型号".to_owned()
        } else {
            self.probe
                .as_ref()
                .map(|(_, text)| text.clone())
                .unwrap_or_else(|| "未试读".to_owned())
        };
        let probe_color = if self.detecting {
            ink3
        } else if let Some((ok, _)) = &self.probe {
            if *ok {
                tokens.color("ink-good").into()
            } else {
                tokens.color("pal-red").into()
            }
        } else {
            ink3
        };

        let feedback_entity = entity.clone();
        let can_feedback = self.selected.is_some();
        let test_feedback = div()
            .id("add-test-feedback")
            .flex_none()
            .font_family(FONT_BODY)
            .text_size(px(metrics.s(12.75)))
            .font_weight(FontWeight::BOLD)
            .text_color(if can_feedback { accent } else { ink3 })
            .when(can_feedback, |el| {
                el.cursor_pointer()
                    .hover(move |el| el.text_color(ink))
                    .on_click(move |_, window, cx| {
                        feedback_entity.update(cx, |view, cx| view.open_test_feedback(window, cx));
                    })
            })
            .when(!can_feedback, |el| el.opacity(0.55))
            .child("测试反馈");
        let status_row = div()
            .id("add-status-row")
            .flex_none()
            .w_full()
            .mt(px(metrics.s(9.3)))
            .h(px(metrics.s(22.0)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(metrics.s(12.0)))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(metrics.s(15.3)))
                    .child(text_el(
                        "设备型号",
                        TextSpec::new(FONT_BODY, 12.75, FontWeight::BOLD),
                        ink,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(metrics.s(6.8)))
                    .child(test_feedback)
                    .child(
                        div()
                            .flex_none()
                            .size(px(metrics.s(5.95)))
                            .rounded_full()
                            .bg(probe_color),
                    )
                    .child(div().min_w(px(0.0)).max_w(px(metrics.s(150.0))).truncate().child(
                        text_el(
                            probe_text,
                            TextSpec::new(FONT_BODY, 12.75, FontWeight::BOLD),
                            probe_color,
                        ),
                    )),
            );

        let selector_entity = entity.clone();
        // 原型 `pselect__trigger`：独立胶囊触发钮，展开标识贴在胶囊右缘
        //（`margin-left: auto`），点整颗胶囊双向切换。
        let selector = div()
            .id("add-selector")
            .flex_1()
            .min_w(px(0.0))
            .h(px(metrics.s(28.9)))
            // 左侧留出与右侧箭头等宽的空白，文字才能相对胶囊真正居中。
            .pl(px(metrics.s(32.3)))
            .pr(px(metrics.s(10.2)))
            .rounded_full()
            .border_1()
            .border_color(tokens.color("ctrl-line"))
            .flex()
            .items_center()
            .gap(px(metrics.s(6.8)))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                let mut opening = false;
                selector_entity.update(cx, |view, cx| {
                    if view.picker_open {
                        view.picker_open = false;
                        view.picker_auto_scroll = false;
                        view.picker_leading_pad = 0.0;
                        view.picker_search.clear();
                    } else {
                        view.picker_open = true;
                        view.picker_auto_scroll = true;
                        view.picker_leading_pad = 0.0;
                        view.picker_search.clear();
                        view.picker_scroll =
                            ScrollViewState::new(PICKER_VISIBLE_ROWS as f32 * PICKER_ROW_H);
                        opening = true;
                    }
                    cx.notify();
                });
                if opening {
                    let field = selector_entity.read(cx).picker_search_field.clone();
                    field.update(cx, |field, cx| {
                        field.set_value("", window, cx);
                        field.focus(window, cx);
                    });
                }
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .min_w(px(0.0))
                            .truncate()
                            .text_center()
                            .child(text_el(
                                current_label.to_owned(),
                                TextSpec::new(FONT_BODY, 13.0, FontWeight::BOLD),
                                if placeholder { accent } else { ink },
                            )),
                    ),
            )
            .child(menu_icon(metrics.s(15.3), ink3, menu_progress))
            .press_feedback();

        let detect_entity = entity.clone();
        let test_read = pill_button(
            "add-test-read",
            if self.detecting {
                "试读中…"
            } else {
                "试读"
            },
            PillButtonVariant::Soft,
            ButtonSize::Md,
            None,
            self.probe_picking_disabled()
                || self.selected.is_none()
                || (self.model_needs_pick() && !self.selected_blocked()),
            move |_, _, cx| {
                detect_entity.update(cx, |view, cx| view.run_detect(cx));
            },
            style,
        );

        let selector_card = div()
            .flex_none()
            .w_full()
            .mt(px(metrics.s(7.2)))
            .h(px(metrics.s(44.0)))
            .px(px(metrics.s(8.0)))
            .flex()
            .items_center()
            .gap(px(metrics.s(6.8)))
            .rounded(px(metrics.s(10.2)))
            .border_1()
            .border_color(tokens.color("card-line"))
            .bg(solid_background(tokens.color("card")))
            .child(selector)
            .child(test_read);

        let name_label = div().child(text_el(
            "名称",
            TextSpec::new(FONT_BODY, 12.75, FontWeight::BOLD),
            ink,
        ));
        let reset_link = self.existing_id(cx).is_some().then(|| {
            let reset_entity = entity.clone();
            div()
                .id("add-reset-recognized")
                .cursor_pointer()
                .text_color(accent)
                .font_family(FONT_BODY)
                .text_size(px(12.75))
                .font_weight(FontWeight::BOLD)
                .hover(move |el| el.text_color(ink))
                .on_click(move |_, window, cx| {
                    reset_entity.update(cx, |view, cx| view.reset_recognized(window, cx));
                })
                .child("重置为识别结果")
        });
        let name_row = div()
            .flex_none()
            .w_full()
            .mt(px(metrics.s(13.2)))
            .h(px(metrics.s(16.0)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(metrics.s(12.0)))
            .child(name_label)
            .children(reset_link);
        let name_box = div()
            .flex_none()
            .w_full()
            .mt(px(metrics.s(13.2)))
            .h(px(metrics.s(44.0)))
            .child(self.name_field.clone());

        let icon_row = field_row(
            "图标",
            icon_grid(self.icon, entity.clone(), tokens, metrics),
            ink,
            metrics,
        )
        .mt(px(metrics.s(13.2)));

        let save_entity = entity.clone();
        let footer_status = self.status.clone();
        let bulk_add = self.checked.len() > 1;
        let config_snapshot = self.configured(cx);
        let fresh_count = fresh_checked(&self.scan, &self.checked, &config_snapshot).len();
        let unresolved = unresolved_checked(
            &self.scan,
            &self.checked,
            &config_snapshot,
            self.selected.as_deref(),
            self.model_needs_pick() && !self.selected_blocked(),
            &self.model_picks,
        )
        .len();
        let page_hint = {
            let mut parts: Vec<String> = Vec::new();
            if total > rows_per_page {
                parts.push(format!(
                    "滚轮翻页 · {}-{} / {total}",
                    self.offset + 1,
                    (self.offset + rows_per_page).min(total)
                ));
            }
            if !self.checked.is_empty() {
                parts.push(format!("已选 {} 台", self.checked.len()));
            }
            parts.join(" · ")
        };
        let footer_hint = footer_status.clone().unwrap_or_else(|| {
            if bulk_add {
                format!("已选 {} 台 · 表单只编辑当前高亮设备", self.checked.len())
            } else if page_hint.is_empty() {
                if self.selected_blocked() {
                    format!("{} · 电量暂读不到", self.mode.footer_hint())
                } else {
                    self.mode.footer_hint().to_owned()
                }
            } else {
                page_hint
            }
        });
        let footer_color = if footer_status.is_some() {
            tokens.color("pal-red").into()
        } else {
            ink2
        };
        let save_label = if bulk_add {
            if fresh_count > 0 {
                format!("添加 {fresh_count} 台")
            } else {
                "无可添加".to_owned()
            }
        } else {
            self.mode.save_label().to_owned()
        };
        let save_disabled = self.probe_picking_disabled()
            || self.selected.is_none()
            || if bulk_add {
                fresh_count == 0 || unresolved > 0
            } else {
                self.model_needs_pick() && !self.selected_blocked()
            };
        let footer = div()
            .w_full()
            .h(px(metrics.s(ADD_FOOTER_HEIGHT)))
            .flex()
            .items_center()
            .gap(px(metrics.s(10.2)))
            .child(div().flex_1().min_w(px(0.0)).truncate().child(text_el(
                footer_hint,
                TextSpec::new(FONT_BODY, 11.9, FontWeight::NORMAL),
                footer_color,
            )))
            .child(pill_button(
                "add-cancel",
                "取消",
                PillButtonVariant::Dark,
                ButtonSize::Sm,
                None,
                false,
                |_, _, _| {
                    crate::state::send_global_action(AppAction::Hide(
                        vxe_core::surface::SurfaceId::Add,
                    ))
                },
                style,
            ))
            .child(pill_button(
                "add-save",
                save_label,
                PillButtonVariant::Primary,
                ButtonSize::Sm,
                Some(LineIconName::Check),
                save_disabled,
                move |_, _, cx| {
                    save_entity.update(cx, |view, cx| view.save(cx));
                },
                style,
            ));

        // ----- choice popover --------------------------------------------
        // Taller windows keep the picker just above the selector card; shorter
        // windows anchor it above the pinned footer and cap its height.
        let picker_bottom_offset = if panel_height >= ADD_HEIGHT {
            ADD_HEIGHT - PICKER_BOTTOM
        } else {
            60.0
        };
        let max_panel_h =
            (panel_height - picker_bottom_offset - 8.0).max(PICKER_SEARCH_H + PICKER_ROW_H);
        let mut picker_layer: Vec<AnyElement> = Vec::new();
        if self.picker_open {
            let rows_choices = self.model_rows();
            let selected_value = self.model.clone();
            let searching = !self.picker_search.trim().is_empty();
            let groups = choice_groups(&rows_choices, &self.picker_search);
            let empty_row = rows_choices
                .iter()
                .find(|choice| choice.id.is_empty())
                .cloned();
            let show_empty = !searching && empty_row.is_some();
            let mut content_rows = usize::from(show_empty);
            for group in &groups {
                content_rows += 1 + group.items.len();
            }
            if groups.is_empty() {
                content_rows += 1;
            }
            let max_body_h = (max_panel_h - PICKER_SEARCH_H).min(PICKER_HEIGHT - PICKER_SEARCH_H);
            let body_h = ((content_rows as f32 * PICKER_ROW_H) + 10.2)
                .clamp(PICKER_ROW_H, max_body_h.max(PICKER_ROW_H));
            let dpi = window.scale_factor();
            let row_h = snap_device_px(metrics.s(PICKER_ROW_H), dpi);
            let base_pad = snap_device_px(metrics.s(5.1), dpi);
            let viewport_h = snap_device_px(metrics.s(body_h), dpi);
            let center_key = (dpi.to_bits(), viewport_h.to_bits());
            let wants_center = self.picker_auto_scroll
                || self.picker_center_key.is_some_and(|key| key != center_key);
            if wants_center {
                self.picker_auto_scroll = false;
                self.picker_leading_pad = 0.0;
                self.picker_center_key = None;
                let mut active_index = None;
                if !searching && !selected_value.is_empty() {
                    let mut row_index = usize::from(show_empty);
                    for group in &groups {
                        if active_index.is_none()
                            && let Some(position) =
                                group.items.iter().position(|item| item.id == selected_value)
                        {
                            active_index = Some(row_index + 1 + position);
                        }
                        row_index += 1 + group.items.len();
                    }
                }
                if let Some(active_index) = active_index {
                    let (pad, offset) =
                        picker_center_offset(active_index, row_h, base_pad, viewport_h);
                    self.picker_leading_pad = pad;
                    let content_h = base_pad * 2.0 + content_rows as f32 * row_h + pad;
                    self.picker_scroll.offset = offset.clamp(0.0, (content_h - viewport_h).max(0.0));
                    self.picker_center_key = Some(center_key);
                }
            }
            let top_pad = 5.1 + self.picker_leading_pad;
            self.picker_scroll.viewport_height = viewport_h;
            self.picker_scroll.content_height =
                base_pad * 2.0 + content_rows as f32 * row_h + self.picker_leading_pad;
            self.picker_scroll.clamp_offset();

            let backdrop_entity = entity.clone();
            let dismiss = div()
                .id("add-picker-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .on_click(move |_, _, cx| {
                    // 遮罩在卡片之上，同一点击也会落到下方 selector 的 on_click；
                    // 不停止传播的话会先关再开，视觉上就是「点图标收不起」。
                    cx.stop_propagation();
                    backdrop_entity.update(cx, |view, cx| {
                        view.picker_open = false;
                        view.picker_auto_scroll = false;
                        view.picker_leading_pad = 0.0;
                        view.picker_search.clear();
                        cx.notify();
                    });
                });

            let mut body_children: Vec<AnyElement> = Vec::new();

            // 固定首行：请选择型号（仅无搜索词时出现）。
            if let Some(choice) = empty_row.filter(|_| show_empty) {
                let click_entity = entity.clone();
                let id = choice.id.clone();
                body_children.push(
                    div()
                        .id("add-choice-none")
                        .h(px(metrics.s(PICKER_ROW_H)))
                        .px(px(metrics.s(8.5)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(metrics.s(7.0)))
                        .when(selected_value.is_empty(), |el| {
                            el.bg(solid_background(tokens.color("accent-soft")))
                        })
                        .cursor_pointer()
                        .hover(move |el| el.bg(solid_background(tokens.color("card-hi"))))
                        .on_click(move |_, window, cx| {
                            click_entity.update(cx, |view, cx| {
                                view.choose_choice(id.clone(), window, cx)
                            });
                        })
                        .child(text_el(
                            choice.label.clone(),
                            TextSpec::new(FONT_BODY, 12.75, FontWeight::BOLD),
                            accent,
                        ))
                        .press_feedback()
                        .into_any_element(),
                );
            }

            for group in &groups {
                body_children.push(
                    div()
                        .id(format!("add-group-{}", group.vendor))
                        .h(px(metrics.s(PICKER_ROW_H)))
                        .px(px(metrics.s(8.5)))
                        .flex()
                        .items_center()
                        .gap(px(metrics.s(6.8)))
                        .rounded(px(metrics.s(7.0)))
                        .text_color(ink3)
                        .child(text_el(
                            "▾",
                            TextSpec::new(FONT_BODY, 9.35, FontWeight::NORMAL),
                            ink3,
                        ))
                        .child(div().flex_1().min_w(px(0.0)).truncate().child(text_el(
                            group.vendor.clone(),
                            TextSpec::new(FONT_BODY, 11.475, FontWeight::BOLD),
                            ink3,
                        )))
                        .child(text_el(
                            group.items.len().to_string(),
                            TextSpec::new(FONT_BODY, 10.5, FontWeight::NORMAL),
                            ink3,
                        ))
                        .into_any_element(),
                );
                for choice in &group.items {
                    let active = choice.id == selected_value;
                    let click_entity = entity.clone();
                    let id = choice.id.clone();
                    body_children.push(
                        div()
                            .id(format!("add-choice-{id}"))
                            .h(px(metrics.s(PICKER_ROW_H)))
                            .px(px(metrics.s(10.2)))
                            .flex()
                            .items_center()
                            .rounded(px(metrics.s(7.0)))
                            .when(active, |el| {
                                el.bg(solid_background(tokens.color("accent-soft")))
                            })
                            .cursor_pointer()
                            .hover(move |el| el.bg(solid_background(tokens.color("card-hi"))))
                            .on_click(move |_, window, cx| {
                                click_entity.update(cx, |view, cx| {
                                    view.choose_choice(id.clone(), window, cx)
                                });
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .justify_center()
                                    .child(
                                        div()
                                            .min_w(px(0.0))
                                            .truncate()
                                            .text_center()
                                            .child(text_el(
                                                choice.label.clone(),
                                                TextSpec::new(FONT_BODY, 12.75, FontWeight::SEMIBOLD),
                                                if active { accent } else { ink },
                                            )),
                                    ),
                            )
                            .press_feedback()
                            .into_any_element(),
                    );
                }
            }

            if groups.is_empty() {
                body_children.push(
                    div()
                        .py(px(metrics.s(11.9)))
                        .text_center()
                        .child(text_el(
                            "没有匹配的型号",
                            TextSpec::new(FONT_BODY, 11.475, FontWeight::NORMAL),
                            ink3,
                        ))
                        .into_any_element(),
                );
            }

            let content = div()
                .w_full()
                .flex()
                .flex_col()
                .px(px(metrics.s(5.1)))
                .pt(px(metrics.s(top_pad)))
                .pb(px(metrics.s(5.1)))
                .children(body_children);
            let scroll = scroll_view(
                &theme,
                metrics,
                self.picker_scroll,
                now_ms(),
                body_h,
                content,
            );
            let wheel_entity = entity.clone();
            let scroll_area = div()
                .flex_1()
                .min_h(px(0.0))
                .on_scroll(move |event, _, cx| {
                    let delta = scroll_delta_px(event.delta);
                    if delta == 0.0 {
                        return;
                    }
                    wheel_entity.update(cx, |view, cx| {
                        view.picker_scroll.scroll_by(delta);
                        view.picker_scroll.mark_scrolled(now_ms());
                        cx.notify();
                    });
                })
                .child(scroll);

            let search_row = div()
                .flex_none()
                .h(px(metrics.s(PICKER_SEARCH_H)))
                .px(px(metrics.s(8.0)))
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(metrics.s(32.0)))
                        .px(px(metrics.s(10.2)))
                        .flex()
                        .items_center()
                        .gap(px(metrics.s(6.8)))
                        .rounded(px(metrics.s(10.0)))
                        .border_1()
                        .border_color(accent.opacity(0.55))
                        .child(line_icon(LineIconName::Search, metrics.s(13.0), accent))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .h_full()
                                .child(self.picker_search_field.clone()),
                        ),
                );

            let panel_h = PICKER_SEARCH_H + body_h;
            let panel = div()
                .absolute()
                .bottom(px(metrics.s(picker_bottom_offset)))
                .left(px(metrics.s(ADD_PAD_X)))
                .right(px(metrics.s(ADD_PAD_X)))
                .h(px(metrics.s(panel_h)))
                .rounded(px(metrics.s(tokens.r_tile())))
                .border_1()
                .border_color(tokens.color("card-line"))
                .bg(solid_background(tokens.color("menu-solid")))
                .flex()
                .flex_col()
                .overflow_hidden()
                .occlude()
                .shadow(vec![
                    BoxShadow::new(
                        px(0.0),
                        px(metrics.s(22.0)),
                        Hsla::from(tokens.color("shadow-float")).opacity(0.26),
                    )
                    .blur_radius(px(metrics.s(56.0))),
                ])
                .child(search_row)
                .child(
                    div()
                        .flex_none()
                        .min_h(px(0.0))
                        .h(px(metrics.s(body_h)))
                        .child(scroll_area),
                );
            picker_layer.push(dismiss.into_any_element());
            picker_layer.push(panel.into_any_element());
        }

        let form = div()
            .w_full()
            .flex()
            .flex_col()
            .px(px(metrics.s(ADD_PAD_X)))
            .child(section_row)
            .child(list)
            .child(status_row)
            .child(selector_card)
            .child(name_row)
            .child(name_box)
            .child(icon_row);
        let footer_wrap = div()
            .flex_none()
            .w_full()
            .px(px(metrics.s(ADD_PAD_X)))
            .pt(px(metrics.s(13.3)))
            .pb(px(metrics.s(footer_mb)))
            .child(footer);
        let column = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id("add-form-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_y_scroll()
                    .child(form),
            )
            .child(footer_wrap);

        self.diag_model_field
            .update(cx, |field, cx| field.set_style(style, cx));
        let diag_layer = {
            let app = self.state.read(cx);
            crate::views::diag::render_layers(
                &self.state,
                &self.diag_model_field,
                app,
                &theme,
                tokens,
                metrics,
                window_size,
                crate::state::DiagOrigin::Add,
            )
        };
        let diag_session_active = self
            .state
            .read(cx)
            .diag
            .session
            .as_ref()
            .is_some_and(|session| session.origin == crate::state::DiagOrigin::Add);
        let panel = motion
            .panel(window, window_size, ADD_RADIUS)
            .font_family(FONT_BODY);
        // 测试会话独占添加窗：只渲染测试模态本身，不再垫添加窗背景。
        let panel = if diag_session_active {
            panel.when_some(diag_layer, |el, layer| el.child(layer))
        } else {
            panel
                .when(tokens.theme().is_light(), |el| {
                    el.border_1().border_color(tokens.color("card-line"))
                })
                .when(tokens.theme().is_light(), |el| {
                    el.bg(tokens.color("bg").opacity(motion.texture_opacity()))
                })
                .child(backdrop)
                .child(motion.group(0, column))
                .when_some(diag_layer, |el, layer| el.child(layer))
                .children(picker_layer)
        };
        window_motion::wrap_panel(self.state.read(cx), SurfaceId::Add, panel, &motion, metrics)
            .children(label)
    }
}

// ---------------------------------------------------------------------------
// Element helpers
// ---------------------------------------------------------------------------

/// 让当前项垂直居中的滚动量；靠前的项滚动量为负时改用顶部留白补足。
fn picker_center_offset(
    active_index: usize,
    row_h: f32,
    base_pad: f32,
    viewport_h: f32,
) -> (f32, f32) {
    let center_top = (viewport_h - row_h) * 0.5;
    let natural_top = base_pad + active_index as f32 * row_h;
    let offset = natural_top - center_top;
    if offset < 0.0 {
        (-offset, 0.0)
    } else {
        (0.0, offset)
    }
}

/// GPUI/Taffy 会把每个布局长度按物理像素取整；滚动定位要与实际行高一致。
fn snap_device_px(logical: f32, scale_factor: f32) -> f32 {
    let value = logical * scale_factor;
    (value.abs() - 0.5).ceil().copysign(value) / scale_factor.max(f32::EPSILON)
}

fn text_el(text: impl Into<SharedString>, spec: TextSpec, color: Hsla) -> impl IntoElement {
    let text: SharedString = text.into();
    div()
        .font_family(spec.family)
        .text_size(px(spec.size))
        .font_weight(spec.weight)
        .text_color(color)
        .child(text)
}

/// CSS `color-mix(in srgb, tint weight, base)` approximation (premultiplied alpha).
fn mix_rgba(base: gpui::Rgba, tint: gpui::Rgba, weight: f32) -> gpui::Rgba {
    let w = weight.clamp(0.0, 1.0);
    let a = w * tint.a + (1.0 - w) * base.a;
    if a <= f32::EPSILON {
        return gpui::Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        };
    }
    let channel = |t: f32, b: f32| (w * tint.a * t + (1.0 - w) * base.a * b) / a;
    gpui::Rgba {
        r: channel(tint.r, base.r),
        g: channel(tint.g, base.g),
        b: channel(tint.b, base.b),
        a,
    }
}

#[allow(clippy::too_many_arguments)]
fn device_row_element(
    row: &AddRow,
    selected: Option<&str>,
    checked: &[String],
    entity: Entity<AddView>,
    style: ControlStyle,
    tokens: &'static Tokens,
    ink: Hsla,
    ink2: Hsla,
    ink3: Hsla,
    accent: Hsla,
) -> impl IntoElement {
    let metrics = style.metrics;
    let active = selected == Some(row.id.as_str());
    let is_checked = checked.iter().any(|id| id == &row.id);
    let row_for_click = row.clone();
    let click_entity = entity.clone();
    let blocked = row.blocked.is_some();
    let amber_rgba = tokens.color("amber");
    let amber_text: Hsla = tokens.color("amber-text").into();
    let hover_line = tokens.color("card-line-hover");
    let check_bg = if is_checked {
        accent
    } else {
        tokens.color("card").into()
    };
    let check_line = if is_checked {
        accent
    } else {
        tokens.ink3().into()
    };
    let state_color = if blocked {
        amber_text
    } else if row.state.ends_with('%') {
        tokens.color("green-text").into()
    } else if row.added {
        ink3
    } else {
        accent
    };
    let border_color = if active {
        tokens.accent()
    } else if blocked {
        gpui::Rgba {
            a: amber_rgba.a * 0.42,
            ..amber_rgba
        }
    } else {
        tokens.color("card-line")
    };
    let fill = if blocked {
        if active {
            mix_rgba(tokens.color("accent-soft"), amber_rgba, 0.10)
        } else {
            mix_rgba(tokens.color("card"), amber_rgba, 0.08)
        }
    } else if active {
        tokens.color("accent-soft")
    } else {
        tokens.color("card")
    };

    div()
        .id(format!("add-row-{}", row.id))
        .h(px(metrics.s(ADD_ROW_HEIGHT)))
        .px(px(metrics.s(10.2)))
        .pr(px(metrics.s(11.9)))
        .flex()
        .items_center()
        .gap(px(metrics.s(8.5)))
        .rounded(px(metrics.s(tokens.r_tile())))
        .border_1()
        .border_color(border_color)
        .bg(solid_background(fill))
        .cursor_pointer()
        .hover(move |el| el.border_color(if blocked { border_color } else { hover_line }))
        .on_click(move |_, window, cx| {
            click_entity.update(cx, |view, cx| {
                view.toggle_row(row_for_click.clone(), window, cx)
            });
        })
        .child(
            div()
                .flex_none()
                .size(px(metrics.s(15.3)))
                .rounded(px(metrics.s(5.1)))
                .border_1()
                .border_color(check_line)
                .bg(check_bg)
                .flex()
                .items_center()
                .justify_center()
                .when(is_checked, |el| {
                    el.child(line_icon(
                        LineIconName::Check,
                        metrics.s(10.2),
                        Hsla::from(tokens.accent_fg()),
                    ))
                }),
        )
        .child(
            div()
                .flex_none()
                .size(px(metrics.s(25.5)))
                .flex()
                .items_center()
                .justify_center()
                .child(if blocked {
                    locked_usb_icon(metrics.s(20.0), amber_text).into_any_element()
                } else {
                    device_icon(ui_device_icon(row.icon), metrics.s(20.0), ink).into_any_element()
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .justify_center()
                .when(blocked, |el| {
                    el.flex_col()
                        .gap(px(metrics.s(1.0)))
                        .relative()
                        .top(px(metrics.s(-1.5)))
                })
                .when(blocked, |el| {
                    el.child(
                        div()
                            .min_w(px(0.0))
                            .truncate()
                            .text_center()
                            // 裁剪盒上下各扩 2 px，避免紧行高 + overflow hidden 裁掉 CJK 字形下缘。
                            .py(px(2.0))
                            .my(px(-2.0))
                            .child(text_el(
                                row.label.clone(),
                                TextSpec::new(FONT_BODY, 15.0, FontWeight::BOLD),
                                ink,
                            )),
                    )
                    .child(
                        div()
                            .min_w(px(0.0))
                            .truncate()
                            .text_center()
                            .py(px(2.0))
                            .my(px(-2.0))
                            .child(text_el(
                                row.detail.clone(),
                                TextSpec::new(FONT_BODY, 11.9, FontWeight::NORMAL),
                                amber_text,
                            )),
                    )
                })
                .when(!blocked, |el| {
                    el.child(
                        div()
                            .min_w(px(0.0))
                            .truncate()
                            .text_center()
                            // 裁剪盒上下各扩 2 px，避免紧行高 + overflow hidden 裁掉 CJK 字形下缘。
                            .py(px(2.0))
                            .my(px(-2.0))
                            .child(text_el(
                                row.label.clone(),
                                TextSpec::new(FONT_BODY, 15.0, FontWeight::BOLD),
                                ink,
                            )),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .h(px(metrics.s(18.7)))
                .px(px(metrics.s(6.8)))
                .rounded_full()
                .border_1()
                .border_color(tokens.color("card-line"))
                .bg(solid_background(tokens.color("card")))
                .flex()
                .items_center()
                .child(text_el(
                    row.link.clone(),
                    TextSpec::new(FONT_BODY, 10.2, FontWeight::BOLD),
                    ink2,
                )),
        )
        .child(
            div()
                .flex_none()
                .min_w(px(metrics.s(39.1)))
                .flex()
                .justify_end()
                .child(text_el(
                    row.state.clone(),
                    TextSpec::new(FONT_BODY, 11.9, FontWeight::BOLD),
                    state_color,
                )),
        )
        .press_feedback()
}

/// Device-list rows visible for a panel height: four design rows plus any
/// extra window height, capped so the list stays a manageable page.
fn add_rows_per_page(panel_h: f32) -> usize {
    let extra = (panel_h - ADD_HEIGHT).max(0.0);
    let list_h = ADD_LIST_HEIGHT + extra;
    let rows = ((list_h + ADD_ROW_GAP) / (ADD_ROW_HEIGHT + ADD_ROW_GAP)).floor();
    if rows.is_finite() {
        (rows as usize).clamp(ADD_ROWS_PER_PAGE, 12)
    } else {
        ADD_ROWS_PER_PAGE
    }
}

fn field_row(
    label: &'static str,
    control: impl IntoElement,
    ink: Hsla,
    metrics: Metrics,
) -> gpui::Div {
    div()
        .relative()
        .w_full()
        .h(px(metrics.s(28.9)))
        // 控件相对整个窗口居中（窗口中心 = 行中心），不受左侧标签列影响。
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(control),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .h_full()
                .flex()
                .items_center()
                .child(text_el(
                    label,
                    TextSpec::new(FONT_BODY, 12.75, FontWeight::BOLD),
                    ink,
                )),
        )
}

fn icon_grid(
    selected: DeviceIconName,
    entity: Entity<AddView>,
    tokens: &'static Tokens,
    metrics: Metrics,
) -> impl IntoElement {
    let color: Hsla = tokens.ink().into();
    let cells = DeviceIconName::ALL.iter().map(|name| {
        let name = *name;
        let active = name == selected;
        let click_entity = entity.clone();
        div()
            .id(format!("add-icon-{}", name.as_str()))
            .flex_none()
            .size(px(metrics.s(28.9)))
            .rounded(px(metrics.s(tokens.r_ctrl())))
            .border_1()
            .border_color(if active {
                tokens.accent()
            } else {
                tokens.color("ctrl-line")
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
                    view.icon = name;
                    println!("[add] icon={}", name.as_str());
                    cx.notify();
                });
            })
            .child(device_icon(name, metrics.s(20.0), color))
            .press_feedback()
    });
    div()
        .flex()
        .items_center()
        .gap(px(metrics.s(5.1)))
        .children(cells)
}

/// Palette entry used by the probe-adopted rows (index-cycled hex string).
#[cfg(test)]
pub fn pick_hex(index: usize) -> String {
    vxe_core::config::PALETTE[index % vxe_core::config::PALETTE.len()].to_owned()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use vxe_core::battery::models::ModelChoice;

    fn approx(left: f32, right: f32) {
        assert!((left - right).abs() < 1e-4, "{left} != {right}");
    }

    fn device(id: &str, vid: &str, pid: &str) -> DiscoveredDevice {
        DiscoveredDevice {
            id: id.to_owned(),
            label: format!("示例 {id}"),
            vid: vid.to_owned(),
            pid: pid.to_owned(),
            wired_vid: String::new(),
            wired_pid: String::new(),
            wired_match: String::new(),
            wireless_vid: String::new(),
            wireless_pid: String::new(),
            bt_match: String::new(),
            link: "2.4G".to_owned(),
            bt_addr: String::new(),
            icon: "keyboard".to_owned(),
            color: "purple".to_owned(),
            profile: "p1".to_owned(),
            profile_label: "P1".to_owned(),
            model: String::new(),
            model_label: String::new(),
            model_candidates: Vec::new(),
            shared_conflict: false,
            instance: String::new(),
            hit: true,
            level: None,
            charging: false,
            blocked: None,
        }
    }

    fn status(id: &str, level: Option<u8>) -> DeviceStatus {
        DeviceStatus {
            id: id.to_owned(),
            label: id.to_owned(),
            vid: String::new(),
            pid: String::new(),
            state: BatteryState::Ok,
            level,
            charging: false,
            link: "2.4G".to_owned(),
            color: "blue".to_owned(),
            colors: Default::default(),
            profile: String::new(),
            icon: String::new(),
            last: level,
            channels: Vec::new(),
        }
    }

    #[test]
    fn add_geometry_keeps_design_dimensions() {
        assert_eq!((ADD_WIDTH, ADD_HEIGHT), (459.0, 586.5));
        assert_eq!((ADD_ROW_HEIGHT, ADD_ROW_GAP), (45.9, 5.1));
        assert_eq!(ADD_ROWS_PER_PAGE, 4);
        let rows = ADD_ROWS_PER_PAGE as f32 * ADD_ROW_HEIGHT
            + (ADD_ROWS_PER_PAGE - 1) as f32 * ADD_ROW_GAP;
        approx(rows, ADD_LIST_HEIGHT);
        approx(ADD_LIST_TOP + ADD_LIST_HEIGHT, 306.1);
        approx(ADD_FOOTER_MB, 22.1);
        approx(ADD_FOOTER_MB, ADD_PAD_X);
        const { assert!(ADD_FOOTER_TOP + ADD_FOOTER_HEIGHT + 15.0 <= ADD_HEIGHT) };
    }

    #[test]
    fn device_list_rows_grow_with_taller_windows_and_never_shrink_below_design() {
        // Default design height keeps four rows.
        assert_eq!(add_rows_per_page(ADD_HEIGHT), ADD_ROWS_PER_PAGE);
        // Shorter windows keep the four-row page; the form scrolls instead.
        assert_eq!(add_rows_per_page(460.0), ADD_ROWS_PER_PAGE);
        assert_eq!(add_rows_per_page(300.0), ADD_ROWS_PER_PAGE);
        // ~100 extra px fits one more row (5 rows = 5×45.9 + 4×5.1 = 249.9).
        assert_eq!(add_rows_per_page(ADD_HEIGHT + 60.0), 5);
        assert_eq!(add_rows_per_page(ADD_HEIGHT + 120.0), 6);
        // Very tall windows cap the page so pagination stays manageable.
        assert_eq!(add_rows_per_page(4000.0), 12);
    }

    #[test]
    fn mode_labels_follow_add_and_update() {
        assert_eq!(AddMode::default(), AddMode::Add);
        assert_eq!(AddMode::Add.header(), "添加设备");
        assert_eq!(AddMode::Edit.header(), "添加设备");
        assert_eq!(AddMode::Add.save_label(), "保存");
        assert_eq!(AddMode::Edit.save_label(), "更新");
        assert_ne!(AddMode::Add.footer_hint(), AddMode::Edit.footer_hint());
        assert_eq!(
            AddMode::Add.subtitle_prefix(),
            "如未识别设备，请查阅「设备列表」，再点击-"
        );
        assert_eq!(AddMode::Add.subtitle_highlight(), "测试反馈");
    }

    #[test]
    fn model_choices_come_from_the_full_catalog() {
        let catalog = vec![
            ModelChoice {
                id: "k98".to_owned(),
                label: "凌豹 K98".to_owned(),
                vendor: "凌豹".to_owned(),
                keywords: "机械键盘".to_owned(),
                profile: "k98-profile".to_owned(),
                icon: "keyboard".to_owned(),
                link: "2.4G".to_owned(),
                wired_vid: String::new(),
                wired_pid: String::new(),
                wired_match: String::new(),
                wireless_vid: String::new(),
                wireless_pid: String::new(),
                bt_match: String::new(),
                search: "CAFE:1234 k98-profile".to_owned(),
            },
            ModelChoice {
                id: "vxe-r1".to_owned(),
                label: "威界 VXE R1 鼠标".to_owned(),
                vendor: "威界 VXE".to_owned(),
                keywords: "蜻蜓".to_owned(),
                profile: "vxe-v3-nk".to_owned(),
                icon: "mouse".to_owned(),
                link: "2.4G".to_owned(),
                wired_vid: String::new(),
                wired_pid: String::new(),
                wired_match: String::new(),
                wireless_vid: String::new(),
                wireless_pid: String::new(),
                bt_match: String::new(),
                search: String::new(),
            },
        ];
        let rows = model_choices(&catalog, "k98", "凌豹 K98");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].id, "");
        assert_eq!(rows[0].label, "请选择型号");
        assert_eq!(rows[1].id, "k98");
        assert_eq!(rows[2].id, "vxe-r1");
        assert_eq!(choice_label(&rows, "vxe-r1", "?"), "威界 VXE R1 鼠标");
        assert_eq!(choice_label(&rows, "", "?"), "请选择型号");
        // 搜索附加文本（VID:PID / 协议）也能命中，与设备库搜索对齐。
        assert_eq!(choice_groups(&rows, "cafe:1234")[0].items[0].id, "k98");
        assert_eq!(choice_groups(&rows, "k98-profile")[0].items[0].id, "k98");

        // Unknown ids are still displayable as the current value.
        let extra = model_choices(&catalog, "other", "自定义型号");
        assert_eq!(extra.len(), 4);
        assert_eq!(extra[1].id, "other");
        assert_eq!(extra[1].label, "自定义型号");
        assert_eq!(extra[1].detail, "当前设备");
        assert_eq!(extra[2].id, "k98");
        assert_eq!(extra[3].id, "vxe-r1");
    }

    #[test]
    fn scan_rows_mark_configured_hardware() {
        let scan = vec![
            device("newdev", "34D2", "0010"),
            device("old", "1111", "2222"),
        ];
        let config = vec![json!({"id": "cfg", "label": "旧设备", "vid": "1111", "pid": "2222"})];
        let statuses = vec![status("cfg", Some(77))];
        let rows = scan_rows(&scan, &statuses, &config);
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].added);
        assert_eq!(rows[0].state, "未添加");
        assert!(rows[1].added);
        assert_eq!(rows[1].state, "77%");
        assert_eq!(rows[0].icon, "keyboard");

        let configured = configured_rows(&config, &statuses);
        assert_eq!(configured.len(), 1);
        assert!(configured[0].added);
        assert_eq!(configured[0].state, "77%");
    }

    #[test]
    fn scan_rows_show_blocked_reason_and_never_fake_level() {
        let mut open = device("hidpp#1", "046D", "C54D");
        open.label = "罗技 Logitech GPW5 雪豹 鼠标".to_owned();
        open.blocked = Some(BlockedReason::OpenFailed { win32: 32 });
        let mut timeout = device("hidpp#2", "046D", "C54D");
        timeout.link = "2.4G".to_owned();
        timeout.blocked = Some(BlockedReason::ReadTimeout);
        let mut write_fail = device("hidpp#3", "046D", "C54D");
        write_fail.blocked = Some(BlockedReason::WriteFailed);

        let config = vec![json!({"id": "hidpp#1", "vid": "046D", "pid": "C54D"})];
        let statuses = vec![status("hidpp#1", Some(88))];
        let rows = scan_rows(&[open, timeout, write_fail], &statuses, &config);
        assert_eq!(rows[0].state, "读不到");
        assert_eq!(rows[0].detail, "2.4G · 接口被其他程序占用（Win32 32）");
        assert!(rows[0].added);
        assert_eq!(rows[1].state, "读不到");
        assert_eq!(rows[1].detail, "2.4G · 读超时");
        assert_eq!(rows[2].state, "读不到");
        assert_eq!(rows[2].detail, "2.4G · 写查询帧失败");
    }

    #[test]
    fn same_hardware_dedupes_by_identity() {
        let mut candidate = device("x", "34D2", "0010");
        assert!(same_hardware(
            &json!({"vid": "34d2", "pid": "0010"}),
            &candidate
        ));
        assert!(!same_hardware(
            &json!({"vid": "34D2", "pid": "9999"}),
            &candidate
        ));
        // Wired PID matches the wireless one.
        candidate.wired_pid = "00AA".to_owned();
        assert!(same_hardware(
            &json!({"vid": "34D2", "wired_pid": "00AA"}),
            &candidate
        ));
        candidate.wired_pid.clear();
        // Instance wins over ids.
        candidate.instance = "path-1".to_owned();
        assert!(!same_hardware(
            &json!({"vid": "34D2", "pid": "0010", "instance": "path-2"}),
            &candidate
        ));
        assert!(same_hardware(
            &json!({"vid": "34D2", "pid": "0010", "instance": "path-1"}),
            &candidate
        ));
        // Bluetooth addresses match before everything else.
        let mut bt = device("bt", "", "");
        bt.bt_addr = "AA:BB:CC:DD:EE:FF".to_owned();
        assert!(same_hardware(&json!({"bt_addr": "aa:bb:cc:dd:ee:ff"}), &bt));
        assert!(!same_hardware(&json!({"bt_addr": "11:22"}), &bt));
    }

    #[test]
    fn add_form_validation_and_payload() {
        let mut candidate = device("abcd", "34D2", "0010");
        let mut form = AddForm {
            name: String::new(),
            protocol: "p1".to_owned(),
            model: String::new(),
            link: String::new(),
            color: "purple".to_owned(),
            icon: "keyboard".to_owned(),
            ..AddForm::default()
        };
        assert!(validate_form(&candidate, &form).is_ok());

        candidate.model_candidates = vec![
            ModelChoice {
                id: "a".to_owned(),
                label: "A".to_owned(),
                vendor: "V".to_owned(),
                keywords: String::new(),
                profile: "p1".to_owned(),
                icon: "keyboard".to_owned(),
                link: "2.4G".to_owned(),
                wired_vid: String::new(),
                wired_pid: String::new(),
                wired_match: String::new(),
                wireless_vid: String::new(),
                wireless_pid: String::new(),
                bt_match: String::new(),
                search: String::new(),
            },
            ModelChoice {
                id: "b".to_owned(),
                label: "B".to_owned(),
                vendor: "V".to_owned(),
                keywords: String::new(),
                profile: "p2".to_owned(),
                icon: "keyboard".to_owned(),
                link: "2.4G".to_owned(),
                wired_vid: String::new(),
                wired_pid: String::new(),
                wired_match: String::new(),
                wireless_vid: String::new(),
                wireless_pid: String::new(),
                bt_match: String::new(),
                search: String::new(),
            },
        ];
        assert!(validate_form(&candidate, &form).is_err());
        form.model = "b".to_owned();
        assert!(validate_form(&candidate, &form).is_ok());

        form.name = "自定名称".to_owned();
        let value = build_device_value(&candidate, &form);
        assert_eq!(value["label"], "自定名称");
        assert_eq!(value["profile"], "p1");
        assert_eq!(value["model"], "b");
        assert_eq!(value["color"], "purple");
        assert_eq!(value["icon"], "keyboard");
        assert_eq!(value["id"], "abcd");

        let fields = update_fields(&candidate, &form);
        assert_eq!(fields["label"], "自定名称");
        assert_eq!(fields["model"], "b");
        assert_eq!(fields["color"], "purple");
        assert!(!fields.contains_key("id"));

        let mut blind = device("blind", "", "");
        assert!(validate_form(&blind, &form).is_err());
        blind.bt_addr = "AA:BB".to_owned();
        assert!(validate_form(&blind, &form).is_ok());

        // 通道设备（HID++ / USB 串口等）没有 VID/PID，靠稳定实例路径识别。
        let mut channel = device("path#1", "", "");
        assert!(validate_form(&channel, &form).is_err());
        channel.instance = "path#1".to_owned();
        assert!(validate_form(&channel, &form).is_ok());
    }

    #[test]
    fn free_palette_slot_prefers_unused_colours() {
        assert_eq!(pick_color(&[]), ColorKey::Blue);
        let used = vec![
            json!({"color": "blue"}),
            json!({"color": "red"}),
            json!({"color": "green"}),
        ];
        assert_eq!(pick_color(&used), ColorKey::Purple);
        let all: Vec<Value> = COLOR_KEYS
            .iter()
            .map(|key| json!({"color": key.as_str()}))
            .collect();
        assert_eq!(
            pick_color(&all),
            ColorKey::Blue,
            "wraps by configured count"
        );
        assert_eq!(pick_hex(7), vxe_core::config::PALETTE[1]);
    }

    #[test]
    fn shared_cross_brand_model_placeholder_names_the_shared_receiver() {
        let choice = |id: &str, label: &str, vendor: &str| ModelChoice {
            id: id.to_owned(),
            label: label.to_owned(),
            vendor: vendor.to_owned(),
            keywords: String::new(),
            profile: "vxe-v3-nk".to_owned(),
            icon: "mouse".to_owned(),
            link: "2.4G".to_owned(),
            wired_vid: String::new(),
            wired_pid: String::new(),
            wired_match: String::new(),
            wireless_vid: String::new(),
            wireless_pid: String::new(),
            bt_match: String::new(),
            search: String::new(),
        };
        let mut shared = device("shared", "373B", "10C9");
        shared.model_candidates = vec![
            choice("atk-u2", "ATK U2", "艾泰克 ATK"),
            choice("vxe-r1", "VXE R1", "威界 VXE"),
        ];
        assert_eq!(
            model_placeholder(Some(&shared)),
            "该协议多设备共用，请自选设备"
        );

        // 同品牌共用（前行者 X87 / X87 Pro）自动取首个，不显示共用提示。
        let mut same_brand = device("same", "0C45", "FEFE");
        same_brand.model_candidates = vec![
            choice("x87", "EWEADN X87", "前行者 EWEADN"),
            choice("x87-pro", "EWEADN X87 Pro", "前行者 EWEADN"),
        ];
        assert_eq!(model_placeholder(Some(&same_brand)), "请选择型号");
        assert_eq!(model_placeholder(None), "请选择型号");

        // 协议冲突的共用接收器同样显示共用提示。
        let mut conflict = same_brand.clone();
        conflict.shared_conflict = true;
        assert_eq!(
            model_placeholder(Some(&conflict)),
            "该协议多设备共用，请自选设备"
        );

        // 身份码已自动解析出型号（即使候选跨品牌/曾标记冲突）不再要求手选。
        let mut resolved = shared.clone();
        resolved.model = "vxe-r1".to_owned();
        resolved.shared_conflict = true;
        assert_eq!(model_placeholder(Some(&resolved)), "请选择型号");
        assert_eq!(
            auto_model_choice(&resolved).map(|choice| choice.id.as_str()),
            Some("vxe-r1")
        );
        assert_eq!(
            unresolved_checked(
                &[resolved],
                &["shared".to_owned()],
                &[],
                Some("plain"),
                false,
                &HashMap::new(),
            )
            .len(),
            0
        );
    }

    #[test]
    fn choice_groups_filter_by_label_vendor_and_keywords() {
        let choices = vec![
            Choice {
                id: String::new(),
                label: "不指定".to_owned(),
                detail: "自动".to_owned(),
                keywords: String::new(),
            },
            Choice {
                id: "vxe-v3".to_owned(),
                label: "VXE V3".to_owned(),
                detail: "VXE".to_owned(),
                keywords: "威界".to_owned(),
            },
            Choice {
                id: "k98".to_owned(),
                label: "凌豹 K98".to_owned(),
                detail: "凌豹".to_owned(),
                keywords: "机械键盘".to_owned(),
            },
            Choice {
                id: "other".to_owned(),
                label: "Other".to_owned(),
                detail: String::new(),
                keywords: String::new(),
            },
        ];
        let groups = choice_groups(&choices, "");
        // 「其他」 last, catalog order preserved, empty id excluded.
        assert_eq!(
            groups
                .iter()
                .map(|group| group.vendor.as_str())
                .collect::<Vec<_>>(),
            vec!["VXE", "凌豹", "其他"]
        );
        assert_eq!(groups[0].items.len(), 1);

        let alias = choice_groups(&choices, "威界");
        assert_eq!(alias.len(), 1);
        assert_eq!(alias[0].items[0].id, "vxe-v3");

        let by_label = choice_groups(&choices, "k98");
        assert_eq!(by_label.len(), 1);
        assert_eq!(by_label[0].items[0].id, "k98");

        let by_vendor = choice_groups(&choices, "凌豹");
        assert_eq!(by_vendor[0].items[0].id, "k98");

        // 多词：与设备库搜索一致，按 AND 匹配标签 / 厂家 / 关键词。
        let multi = choice_groups(&choices, "VXE 威界");
        assert_eq!(multi.len(), 1);
        assert_eq!(multi[0].items[0].id, "vxe-v3");
        assert_eq!(choice_groups(&choices, "凌豹  K98").len(), 1);
        assert!(choice_groups(&choices, "没有这个").is_empty());
        assert!(
            choice_groups(&choices, "")
                .iter()
                .all(|group| group.items.iter().all(|item| !item.id.is_empty()))
        );
    }

    #[test]
    fn batch_helpers_keep_check_order_and_skip_existing() {
        let scan = vec![
            device("a", "1111", "0001"),
            device("b", "2222", "0002"),
            device("c", "3333", "0003"),
        ];
        let config = vec![json!({"id": "b-cfg", "vid": "2222", "pid": "0002"})];
        let checked = vec!["c".to_owned(), "a".to_owned(), "b".to_owned()];
        let ordered: Vec<&str> = checked_devices(&scan, &checked)
            .iter()
            .map(|device| device.id.as_str())
            .collect();
        assert_eq!(ordered, vec!["c", "a", "b"]);
        let fresh: Vec<&str> = fresh_checked(&scan, &checked, &config)
            .iter()
            .map(|device| device.id.as_str())
            .collect();
        assert_eq!(fresh, vec!["c", "a"]);

        let mut ambiguous = device("amb", "4444", "0004");
        ambiguous.model_candidates = vec![
            ModelChoice {
                id: "x".to_owned(),
                label: "X".to_owned(),
                vendor: "V".to_owned(),
                keywords: String::new(),
                profile: "p".to_owned(),
                icon: "mouse".to_owned(),
                link: "2.4G".to_owned(),
                wired_vid: String::new(),
                wired_pid: String::new(),
                wired_match: String::new(),
                wireless_vid: String::new(),
                wireless_pid: String::new(),
                bt_match: String::new(),
                search: String::new(),
            },
            ModelChoice {
                id: "y".to_owned(),
                label: "Y".to_owned(),
                vendor: "V".to_owned(),
                keywords: String::new(),
                profile: "p".to_owned(),
                icon: "mouse".to_owned(),
                link: "2.4G".to_owned(),
                wired_vid: String::new(),
                wired_pid: String::new(),
                wired_match: String::new(),
                wireless_vid: String::new(),
                wireless_pid: String::new(),
                bt_match: String::new(),
                search: String::new(),
            },
        ];
        let scan2 = vec![ambiguous, device("plain", "5555", "0005")];
        let checked2 = vec!["amb".to_owned(), "plain".to_owned()];
        let no_picks = HashMap::new();
        // Only the highlighted row can block; ambiguous non-selected rows fall
        // back to their remembered pick / first candidate at save time.
        assert_eq!(
            unresolved_checked(
                &scan2,
                &checked2,
                &[],
                Some("amb"),
                true,
                &no_picks
            )
            .len(),
            1
        );
        assert_eq!(
            unresolved_checked(
                &scan2,
                &checked2,
                &[],
                Some("plain"),
                true,
                &no_picks
            )
            .len(),
            1
        );
        // A selected row that already has a model no longer blocks.
        assert_eq!(
            unresolved_checked(
                &scan2,
                &checked2,
                &[],
                Some("plain"),
                false,
                &no_picks
            )
            .len(),
            0
        );

        // 候选协议不同（shared_conflict）：未高亮的勾选行也必须已有型号记录。
        let mut conflict = device("conflict", "6666", "0006");
        conflict.model_candidates = scan2[0].model_candidates.clone();
        conflict.shared_conflict = true;
        assert_eq!(auto_model_choice(&conflict), None);
        let scan3 = vec![conflict, device("plain2", "7777", "0007")];
        let checked3 = vec!["conflict".to_owned(), "plain2".to_owned()];
        assert_eq!(
            unresolved_checked(
                &scan3,
                &checked3,
                &[],
                Some("plain2"),
                false,
                &no_picks
            )
            .len(),
            1
        );
        let picks = HashMap::from([("conflict".to_owned(), "y".to_owned())]);
        assert_eq!(
            unresolved_checked(
                &scan3,
                &checked3,
                &[],
                Some("plain2"),
                false,
                &picks
            )
            .len(),
            0
        );
        // 协议等价的共用 ID 不设门槛，仍自动取第一个候选。
        let mut equivalent = device("equiv", "8888", "0008");
        equivalent.model_candidates = scan2[0].model_candidates.clone();
        assert_eq!(auto_model_choice(&equivalent).map(|c| c.id.as_str()), Some("x"));

        // 跨品牌候选（如 373B:10C9 的 ATK 烈空 U2 与 VXE R1/V3）：不自动选第一个，
        // 未高亮的批量勾选行没有型号记录也必须拦截。
        let mut cross = device("cross", "9999", "0009");
        cross.model_candidates = vec![
            ModelChoice {
                id: "atk-u2".to_owned(),
                label: "ATK U2".to_owned(),
                vendor: "艾泰克 ATK".to_owned(),
                keywords: String::new(),
                profile: "vxe-v3-nk".to_owned(),
                icon: "mouse".to_owned(),
                link: "2.4G".to_owned(),
                wired_vid: String::new(),
                wired_pid: String::new(),
                wired_match: String::new(),
                wireless_vid: String::new(),
                wireless_pid: String::new(),
                bt_match: String::new(),
                search: String::new(),
            },
            ModelChoice {
                id: "vxe-r1".to_owned(),
                label: "VXE R1".to_owned(),
                vendor: "威界 VXE".to_owned(),
                keywords: String::new(),
                profile: "vxe-v3-nk".to_owned(),
                icon: "mouse".to_owned(),
                link: "2.4G".to_owned(),
                wired_vid: String::new(),
                wired_pid: String::new(),
                wired_match: String::new(),
                wireless_vid: String::new(),
                wireless_pid: String::new(),
                bt_match: String::new(),
                search: String::new(),
            },
        ];
        assert_eq!(auto_model_choice(&cross), None);
        let scan4 = vec![cross.clone(), device("plain3", "AAAA", "000A")];
        let checked4 = vec!["cross".to_owned(), "plain3".to_owned()];
        assert_eq!(
            unresolved_checked(
                &scan4,
                &checked4,
                &[],
                Some("plain3"),
                false,
                &no_picks
            )
            .len(),
            1
        );
        let cross_picks = HashMap::from([("cross".to_owned(), "vxe-r1".to_owned())]);
        assert_eq!(
            unresolved_checked(
                &scan4,
                &checked4,
                &[],
                Some("plain3"),
                false,
                &cross_picks
            )
            .len(),
            0
        );
    }

    #[test]
    fn picker_center_keeps_active_row_centered() {
        let row_h = 31.0;
        let viewport_h = 175.0;
        let base_pad = 5.0;
        // 深行：滚动后当前行顶落到视口中心上方半行处。
        let (pad, offset) = picker_center_offset(196, row_h, base_pad, viewport_h);
        assert_eq!(pad, 0.0);
        approx(
            base_pad + 196.0 * row_h - offset,
            (viewport_h - row_h) * 0.5,
        );
        // 靠前的行：滚动量不足时改用顶部留白，结果同样居中。
        let (pad, offset) = picker_center_offset(2, row_h, base_pad, viewport_h);
        assert_eq!(offset, 0.0);
        approx(
            base_pad + pad + 2.0 * row_h,
            (viewport_h - row_h) * 0.5,
        );
    }

    #[test]
    fn device_px_snapping_matches_taffy_layout() {
        approx(snap_device_px(30.6, 1.0), 31.0);
        approx(snap_device_px(45.9, 1.0), 46.0);
        approx(snap_device_px(5.1, 1.0), 5.0);
        approx(snap_device_px(30.6, 1.25), 30.4);
        approx(snap_device_px(5.1, 1.25), 4.8);
    }

    #[test]
    fn hit_text_matches_the_vue_probe_rule() {
        let mut device = device("hit", "34D2", "0010");
        assert_eq!(hit_text(&device), "读取成功");
        device.level = Some(0);
        assert_eq!(hit_text(&device), "读取成功 · 电量 0%");
        device.charging = true;
        assert_eq!(hit_text(&device), "读取成功 · 电量 0%（充电中）");
    }

    #[test]
    fn scan_adopts_its_recognized_name_and_preserves_other_devices() {
        let mut recognized = device("vxe", "34D2", "0010");
        recognized.profile = "vxe-r1".to_owned();
        let configured = vec![
            json!({"id":"old", "vid":"34D2", "pid":"0010", "label":"34D2:0010"}),
            json!({"id":"other", "vid":"ABCD", "pid":"0010", "label":"我的鼠标"}),
        ];
        let updates = recognized_label_updates(&configured, &[recognized]);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].0, "old");
        assert_eq!(updates[0].1["label"], "示例 vxe");
        assert_eq!(updates[0].1["profile"], "vxe-r1");
    }

    #[test]
    fn preferred_names_and_link_overrides_follow_the_vue_rules() {
        let device = device("vxe", "34D2", "0010");

        assert!(neutral_label("34D2:0010 2.4G 键盘", &device));
        assert!(neutral_label("34d2:0010", &device));
        assert!(!neutral_label("我的鼠标", &device));

        assert_eq!(
            preferred_name(Some(&json!({"label": "34D2:0010 2.4G 鼠标"})), &device),
            "示例 vxe"
        );
        assert_eq!(
            preferred_name(Some(&json!({"label": "手写名称"})), &device),
            "手写名称"
        );
        assert_eq!(preferred_name(None, &device), "示例 vxe");

        let form = AddForm {
            name: String::new(),
            protocol: "p1".to_owned(),
            model: String::new(),
            link: String::new(),
            color: "blue".to_owned(),
            icon: "mouse".to_owned(),
            ..AddForm::default()
        };
        let value = build_device_value(&device, &form);
        assert_eq!(value["link"], "2.4G");
        let form = AddForm {
            link: "蓝牙".to_owned(),
            ..form
        };
        assert_eq!(build_device_value(&device, &form)["link"], "蓝牙");
        assert!(is_device_icon_key("headset"));
        assert!(!is_device_icon_key("unknown"));
    }

    #[test]
    fn connection_fields_are_written_and_existing_values_win() {
        let mut candidate = device("conn", "34D2", "0010");
        candidate.wired_vid = "34D3".to_owned();
        candidate.wired_pid = "00AA".to_owned();
        candidate.wired_match = "Demo Wired".to_owned();
        candidate.wireless_vid = "34D2".to_owned();
        candidate.wireless_pid = "0010".to_owned();
        candidate.bt_match = "Demo BT".to_owned();
        let form = AddForm {
            protocol: "p1".to_owned(),
            icon: "mouse".to_owned(),
            wired_vid: candidate.wired_vid.clone(),
            wired_pid: candidate.wired_pid.clone(),
            wired_match: candidate.wired_match.clone(),
            wireless_vid: candidate.wireless_vid.clone(),
            wireless_pid: candidate.wireless_pid.clone(),
            bt_match: candidate.bt_match.clone(),
            ..AddForm::default()
        };
        let built = build_device_value(&candidate, &form);
        for key in [
            "wired_vid",
            "wired_pid",
            "wired_match",
            "wireless_vid",
            "wireless_pid",
            "bt_match",
        ] {
            assert_eq!(built[key], form_field(&form, key), "{key}");
        }
        let fields = update_fields(&candidate, &form);
        for key in [
            "wired_vid",
            "wired_pid",
            "wired_match",
            "wireless_vid",
            "wireless_pid",
            "bt_match",
        ] {
            assert_eq!(fields[key], form_field(&form, key), "{key}");
        }
        // 写出的配置能被 DeviceSpec 完整读回（刷新/xinput/hid 消费方）。
        let spec = DeviceSpec::from_json(&built);
        assert_eq!(spec.wired_vid, "34D3");
        assert_eq!(spec.wired_pid, "00AA");
        assert_eq!(spec.wired_match, "Demo Wired");
        assert_eq!(spec.wireless_vid, "34D2");
        assert_eq!(spec.wireless_pid, "0010");
        assert_eq!(spec.bt_match, "Demo BT");

        // 编辑已有设备：配置的非空连接字段优先；扫描空串不清空。
        let existing = json!({
            "wired_vid": "20DD",
            "wired_pid": "5127",
            "wired_match": "KP40",
            "wireless_vid": "20BC",
            "wireless_pid": "5127",
            "bt_match": "鲲鹏 40",
        });
        let mut empty = device("empty", "34D2", "0010");
        empty.wired_vid = "  ".to_owned();
        let merged =
            ConnectionFields::from_device(&empty).with_existing_preferred(Some(&existing));
        assert_eq!(merged.wired_vid, "20DD");
        assert_eq!(merged.wired_pid, "5127");
        assert_eq!(merged.wired_match, "KP40");
        assert_eq!(merged.wireless_vid, "20BC");
        assert_eq!(merged.wireless_pid, "5127");
        assert_eq!(merged.bt_match, "鲲鹏 40");

        // 扫描带值但配置为空时用扫描值补上。
        let partial = json!({"wired_vid": "20DD", "wired_pid": ""});
        let merged = ConnectionFields::from_device(&candidate).with_existing_preferred(Some(&partial));
        assert_eq!(merged.wired_vid, "20DD", "已有非空值优先");
        assert_eq!(merged.wired_pid, "00AA", "已有空值由扫描补齐");

        // 选中型号的 ModelChoice 元数据用于更新连接字段。
        let choice = ModelChoice {
            id: "demo".to_owned(),
            label: "Demo".to_owned(),
            vendor: "V".to_owned(),
            keywords: String::new(),
            profile: "xinput".to_owned(),
            icon: "gamepad".to_owned(),
            link: "手柄".to_owned(),
            wired_vid: "20DD".to_owned(),
            wired_pid: "5127".to_owned(),
            wired_match: "KP40".to_owned(),
            wireless_vid: "20BC".to_owned(),
            wireless_pid: "5127".to_owned(),
            bt_match: "鲲鹏 40".to_owned(),
            search: String::new(),
        };
        let applied = ConnectionFields::from_model_choice(&choice);
        assert_eq!(applied.wired_vid, "20DD");
        assert_eq!(applied.wired_pid, "5127");
        assert_eq!(applied.bt_match, "鲲鹏 40");
    }

    fn form_field(form: &AddForm, key: &str) -> String {
        match key {
            "wired_vid" => form.wired_vid.clone(),
            "wired_pid" => form.wired_pid.clone(),
            "wired_match" => form.wired_match.clone(),
            "wireless_vid" => form.wireless_vid.clone(),
            "wireless_pid" => form.wireless_pid.clone(),
            "bt_match" => form.bt_match.clone(),
            _ => unreachable!("unknown form field {key}"),
        }
    }

    #[test]
    fn system_channel_profiles_are_case_insensitive() {
        for profile in [
            "wgi",
            "xinput",
            "serial",
            "hidbatt",
            "stdhid",
            "hidpp",
            "gatt",
            "bleadv",
            "rfcomm",
            "bt-audio",
        ] {
            assert_eq!(system_channel_profile(profile), Some(profile));
            assert_eq!(
                system_channel_profile(&profile.to_uppercase()),
                Some(profile)
            );
            assert_eq!(
                system_channel_profile(&format!("  {profile} ")),
                Some(profile)
            );
            assert!(is_system_channel_profile(profile));
        }
        for profile in ["eightbitdo-passive", "VXE-V3-NK", "", "wgi-other", "hid"] {
            assert_eq!(system_channel_profile(profile), None, "{profile}");
            assert!(!is_system_channel_profile(profile), "{profile}");
        }
    }

    #[test]
    fn system_channel_model_choice_keeps_protocol_link_and_connection() {
        let mut wgi = device("wgi:0", "", "0");
        wgi.profile = "wgi".to_owned();
        wgi.profile_label = "Windows 手柄电量".to_owned();
        wgi.link = "手柄".to_owned();
        wgi.icon = "gamepad".to_owned();
        wgi.instance = "wgi:0".to_owned();

        let choice = ModelChoice {
            id: "eightbitdo-ultimate-24g".to_owned(),
            label: "八位堂 8BitDo Ultimate 2.4G 手柄".to_owned(),
            vendor: "八位堂 8BitDo".to_owned(),
            keywords: String::new(),
            profile: "eightbitdo-passive".to_owned(),
            icon: "gamepad".to_owned(),
            link: "2.4G".to_owned(),
            wired_vid: "34D2".to_owned(),
            wired_pid: "0010".to_owned(),
            wired_match: "8BitDo Ultimate".to_owned(),
            wireless_vid: String::new(),
            wireless_pid: String::new(),
            bt_match: "8BitDo".to_owned(),
            search: String::new(),
        };

        let system_channel = is_system_channel_device(&wgi);
        assert!(system_channel);
        assert!(wgi.model_candidates.is_empty());
        assert_eq!(auto_model_choice(&wgi), None);
        let mut routing = resolve_selected_routing(&wgi, None);
        assert_eq!(routing.protocol, "wgi");
        assert_eq!(routing.link, "手柄");
        assert_eq!(routing.connection, ConnectionFields::default());

        apply_model_choice_fields(
            system_channel,
            &mut routing.protocol,
            &mut routing.model,
            &mut routing.link,
            &mut routing.connection,
            &choice,
        );
        assert_eq!(routing.model, "eightbitdo-ultimate-24g");
        assert_eq!(routing.protocol, "wgi");
        assert_eq!(routing.link, "手柄");
        assert_eq!(routing.connection, ConnectionFields::default());
        assert!(is_device_icon_key(&choice.icon));

        let form = AddForm {
            protocol: routing.protocol.clone(),
            model: routing.model.clone(),
            link: routing.link.clone(),
            icon: choice.icon.clone(),
            ..AddForm::default()
        };
        let value = build_device_value(&wgi, &form);
        assert_eq!(value["profile"], "wgi");
        assert_eq!(value["link"], "手柄");
        assert_eq!(value["model"], "eightbitdo-ultimate-24g");
        let spec = DeviceSpec::from_json(&value);
        assert_eq!(spec.profile, "wgi");
        assert_eq!(spec.pid, "0");
        assert_eq!(spec.model, "eightbitdo-ultimate-24g");

        // HID 设备保持原行为：型号带的协议 / link / 连接元数据照常覆盖表单。
        let mut hid = device("hid", "34D2", "0010");
        hid.profile = "p1".to_owned();
        hid.link = "USB".to_owned();
        let hid_channel = is_system_channel_device(&hid);
        assert!(!hid_channel);
        let mut hid_routing = resolve_selected_routing(&hid, None);
        apply_model_choice_fields(
            hid_channel,
            &mut hid_routing.protocol,
            &mut hid_routing.model,
            &mut hid_routing.link,
            &mut hid_routing.connection,
            &choice,
        );
        assert_eq!(hid_routing.model, "eightbitdo-ultimate-24g");
        assert_eq!(hid_routing.protocol, "eightbitdo-passive");
        assert_eq!(hid_routing.link, "2.4G");
        assert_eq!(
            hid_routing.connection,
            ConnectionFields::from_model_choice(&choice)
        );
        assert_eq!(hid_routing.connection.wired_vid, "34D2");
    }

    #[test]
    fn stale_wgi_config_reselect_saves_as_wgi_channel() {
        let mut wgi = device("wgi:0", "", "0");
        wgi.profile = "wgi".to_owned();
        wgi.profile_label = "Windows 手柄电量".to_owned();
        wgi.link = "手柄".to_owned();
        wgi.icon = "gamepad".to_owned();
        wgi.instance = "wgi:0".to_owned();
        let existing = json!({
            "id": "wgi:0",
            "key": "wgi:0",
            "label": "八位堂猎户座X-Pro",
            "vid": "",
            "pid": "0",
            "profile": "eightbitdo-passive",
            "model": "eightbitdo-ultimate-24g",
            "link": "2.4G",
            "icon": "gamepad",
            "wired_vid": "34D2",
            "wired_pid": "0010",
            "bt_match": "8BitDo"
        });

        // select_device 的路由归一：旧配置残留的 HID profile/link/连接字段被通道默认值替代。
        let routing = resolve_selected_routing(&wgi, Some(&existing));
        assert_eq!(routing.protocol, "wgi");
        assert_eq!(routing.link, "手柄");
        assert_eq!(routing.model, "eightbitdo-ultimate-24g");
        assert_eq!(routing.connection, ConnectionFields::default());

        let form = AddForm {
            name: "八位堂猎户座X-Pro".to_owned(),
            protocol: routing.protocol.clone(),
            model: routing.model.clone(),
            link: routing.link.clone(),
            color: "blue".to_owned(),
            icon: "gamepad".to_owned(),
            wired_vid: routing.connection.wired_vid.clone(),
            wired_pid: routing.connection.wired_pid.clone(),
            wired_match: routing.connection.wired_match.clone(),
            wireless_vid: routing.connection.wireless_vid.clone(),
            wireless_pid: routing.connection.wireless_pid.clone(),
            bt_match: routing.connection.bt_match.clone(),
        };

        let added = build_device_value(&wgi, &form);
        assert_eq!(added["profile"], "wgi");
        assert_eq!(added["link"], "手柄");
        assert_eq!(added["model"], "eightbitdo-ultimate-24g");
        assert_eq!(added["wired_vid"], "");
        assert_eq!(added["bt_match"], "");
        let added_spec = DeviceSpec::from_json(&added);
        assert_eq!(added_spec.profile, "wgi");
        assert_eq!(added_spec.pid, "0");
        assert_eq!(added_spec.link, "手柄");

        let fields = update_fields(&wgi, &form);
        assert_eq!(fields["profile"], "wgi");
        assert_eq!(fields["link"], "手柄");
        assert_eq!(fields["model"], "eightbitdo-ultimate-24g");
        assert_eq!(fields["wired_vid"], "");
        assert_eq!(fields["bt_match"], "");
        let mut merged = existing.clone();
        let object = merged.as_object_mut().expect("existing config object");
        for (key, value) in &fields {
            object.insert(key.clone(), value.clone());
        }
        let merged_spec = DeviceSpec::from_json(&merged);
        assert_eq!(merged_spec.profile, "wgi");
        assert_eq!(merged_spec.pid, "0");
        assert_eq!(merged_spec.link, "手柄");
    }
}
