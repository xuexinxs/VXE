//! Minimal-style palette and style resolution shared by all surfaces.

use gpui::{Hsla, Rgba};
use vxe_core::config::Store;
use vxe_core::events::ThemeId;

/// Normalized UI style: `"minimal"` / `"photo"` / `"gallery"`.
pub fn store_ui_style(store: &Store) -> &'static str {
    match store.get("ui_style").and_then(serde_json::Value::as_str) {
        Some("minimal") => "minimal",
        Some("photo") => "photo",
        Some("gallery") => "gallery",
        _ => {
            if store
                .get("summary_gallery")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                "gallery"
            } else {
                "photo"
            }
        }
    }
}

pub fn is_minimal(store: &Store) -> bool {
    store_ui_style(store) == "minimal"
}

pub fn sync_button_motion(minimal: bool) {
    vxe_ui::motion::set_instant_buttons(minimal);
}

#[derive(Clone, Copy)]
pub struct Pal {
    pub bg: Hsla,
    pub surface: Hsla,
    pub surface2: Hsla,
    pub surface3: Hsla,
    pub knob: Hsla,
    pub line: Hsla,
    pub hover: Hsla,
    pub ink: Hsla,
    pub ink2: Hsla,
    pub ink3: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub good: Hsla,
    pub mid: Hsla,
    pub low: Hsla,
    pub sleep: Hsla,
    pub on_accent: Hsla,
}

fn rgb(hex: u32) -> Hsla {
    Rgba {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

fn rgba(hex: u32, alpha: f32) -> Hsla {
    Rgba {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a: alpha,
    }
    .into()
}

pub fn pal(theme: ThemeId) -> Pal {
    if theme.is_light() {
        Pal {
            bg: rgb(0xf4f5f7),
            surface: rgb(0xffffff),
            surface2: rgb(0xeef0f3),
            surface3: rgb(0xe3e6eb),
            knob: rgb(0xffffff),
            line: rgba(0x0f172a, 0.08),
            hover: rgba(0x0f172a, 0.045),
            ink: rgb(0x14171c),
            ink2: rgb(0x565d69),
            ink3: rgb(0x8b929e),
            accent: rgb(0x2f6fe4),
            accent_soft: rgba(0x2f6fe4, 0.10),
            good: rgb(0x1e9e5c),
            mid: rgb(0x2f6fe4),
            low: rgb(0xd64a4a),
            sleep: rgb(0xb37a12),
            on_accent: rgb(0xffffff),
        }
    } else {
        Pal {
            bg: rgb(0x111214),
            surface: rgb(0x17191c),
            surface2: rgb(0x1e2024),
            surface3: rgb(0x282b31),
            knob: rgb(0x2c3037),
            line: rgba(0xffffff, 0.075),
            hover: rgba(0xffffff, 0.05),
            ink: rgb(0xf1f3f6),
            ink2: rgb(0xa4aab5),
            ink3: rgb(0x747b87),
            accent: rgb(0x5b9df5),
            accent_soft: rgba(0x5b9df5, 0.13),
            good: rgb(0x43c785),
            mid: rgb(0x5b9df5),
            low: rgb(0xef6b6b),
            sleep: rgb(0xd9a441),
            on_accent: rgb(0xffffff),
        }
    }
}

use vxe_core::battery::{BatteryState, DeviceStatus};
use vxe_core::ui_logic as logic;
use vxe_ui::icons::DeviceIconName;

/// Device silhouette for a status row.
pub fn device_icon_of(status: &DeviceStatus) -> DeviceIconName {
    use logic::DeviceIcon as D;
    use DeviceIconName as N;
    let icon = logic::resolve_card_icon(
        logic::DeviceIcon::from_str(&status.icon),
        &status.profile,
        &status.link,
    );
    match icon {
        D::Mouse => N::Mouse,
        D::Keyboard => N::Keyboard,
        D::Headset => N::Headset,
        D::Earbuds => N::Earbuds,
        D::Gamepad => N::Gamepad,
    }
}

pub fn is_charging(status: &DeviceStatus) -> bool {
    status.charging && matches!(status.state, BatteryState::Ok | BatteryState::Sleep)
}

/// 已连接状态文案：优先写实际连接方式（有线 / 2.4G / 蓝牙）。
pub fn connection_label(status: &DeviceStatus) -> &'static str {
    let link = status.link.trim().to_ascii_lowercase();
    if link.contains("有线") {
        "有线已连接"
    } else if link.contains("2.4") {
        "2.4G已连接"
    } else if link.contains("蓝牙") {
        "蓝牙已连接"
    } else {
        "无线已连接"
    }
}

/// `(dot color, label, charging)` for one device status.
pub fn status_visual(status: &DeviceStatus, pal: Pal) -> (Hsla, &'static str, bool) {
    let charging = is_charging(status);
    match status.state {
        BatteryState::Ok if charging => (pal.good, connection_label(status), true),
        BatteryState::Ok => (pal.good, connection_label(status), false),
        BatteryState::Sleep if charging => (pal.good, connection_label(status), true),
        BatteryState::Sleep => (pal.sleep, "休眠", false),
        BatteryState::Absent => (pal.ink3, "未连接", false),
        BatteryState::Error => (pal.low, "读取失败", false),
    }
}

pub fn band_color(level: Option<f32>, good: i32, warn: i32, pal: Pal) -> Hsla {
    let Some(level) = level else {
        return pal.ink3;
    };
    match logic::band_of(Some(f64::from(level)), f64::from(good), f64::from(warn)) {
        logic::BatteryBand::Good => pal.good,
        logic::BatteryBand::Mid => pal.mid,
        logic::BatteryBand::Low => pal.low,
    }
}

/// 调色板色名 → 极简主题下的显示色（绿/蓝/红跟随 Pal，其余用固定调色板）。
pub fn palette_hsla(key: logic::ColorKey, pal: Pal) -> Hsla {
    match key {
        logic::ColorKey::Green => pal.good,
        logic::ColorKey::Blue => pal.mid,
        logic::ColorKey::Red => pal.low,
        logic::ColorKey::Purple => rgb(0x9d7cff),
        logic::ColorKey::Amber => rgb(0xffb020),
        logic::ColorKey::Cyan => rgb(0x2dd4bf),
    }
}

/// 设备电量档位色：设备覆盖 → 全局 `band_colors` → 出厂绿/蓝/红。
pub fn device_band_color(
    level: Option<f32>,
    good: i32,
    warn: i32,
    band_colors: &logic::BandColors,
    device_colors: &logic::BandColors,
    pal: Pal,
) -> Hsla {
    let Some(level) = level else {
        return pal.ink3;
    };
    let band = logic::band_of(Some(f64::from(level)), f64::from(good), f64::from(warn));
    palette_hsla(logic::band_color(band, band_colors, device_colors), pal)
}

pub fn is_low(level: Option<f32>, good: i32, warn: i32) -> bool {
    matches!(
        level.map(|value| logic::band_of(Some(f64::from(value)), f64::from(good), f64::from(warn))),
        Some(logic::BatteryBand::Low)
    )
}
