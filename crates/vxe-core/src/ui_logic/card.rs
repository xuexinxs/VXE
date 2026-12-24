//! 实物照片卡片的展示值。
//!
//! 卡片文字全部可被 `config.devices[].card_*` 覆盖；缺省值从设备本身派生：
//! 品牌取显示名首个词、名称去掉品牌前缀、竖排字按设备类型。

use crate::ui_logic::bands::band_of;
use crate::ui_logic::stats::{BatteryState, DeviceStatus, level_of};

/// 设备剪影。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceIcon {
    Mouse,
    Keyboard,
    Headset,
    Earbuds,
    Gamepad,
}

impl DeviceIcon {
    pub const ALL: [DeviceIcon; 5] = [
        DeviceIcon::Mouse,
        DeviceIcon::Keyboard,
        DeviceIcon::Headset,
        DeviceIcon::Earbuds,
        DeviceIcon::Gamepad,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            DeviceIcon::Mouse => "mouse",
            DeviceIcon::Keyboard => "keyboard",
            DeviceIcon::Headset => "headset",
            DeviceIcon::Earbuds => "earbuds",
            DeviceIcon::Gamepad => "gamepad",
        }
    }

    /// 配置/JSON 字符串 → 图标；未知值 / 空串回到 `None`（按设备类型回退）。
    #[allow(clippy::should_implement_trait)] // 返回 Option 的宽松解析，不是 FromStr
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "mouse" => Some(DeviceIcon::Mouse),
            "keyboard" => Some(DeviceIcon::Keyboard),
            "headset" => Some(DeviceIcon::Headset),
            "earbuds" => Some(DeviceIcon::Earbuds),
            "gamepad" => Some(DeviceIcon::Gamepad),
            _ => None,
        }
    }

    /// 竖排水印文字（TS `WM_BY_ICON`）。
    pub fn watermark(self) -> &'static str {
        match self {
            DeviceIcon::Mouse => "MOUSE",
            DeviceIcon::Keyboard => "KEYBOARD",
            DeviceIcon::Headset => "HEADSET",
            DeviceIcon::Earbuds => "EARBUDS",
            DeviceIcon::Gamepad => "GAMEPAD",
        }
    }
}

/// 卡片底部三行字段的显示开关（窄卡自动隐藏）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardFields {
    pub link: bool,
    pub ident: bool,
    pub power: bool,
}

impl Default for CardFields {
    fn default() -> Self {
        Self {
            link: true,
            ident: true,
            power: true,
        }
    }
}

/// `config.devices[]` 里卡片需要的字段（其余业务字段留在配置层）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardConfig {
    pub id: String,
    pub label: String,
    /// 显式选择的图标；`None` = 没选过（按设备类型回退）。
    pub icon: Option<DeviceIcon>,
    pub profile: String,
    pub link: String,
    pub card_brand: String,
    pub card_name: String,
    pub card_wm: String,
    pub card_ratio: Option<f64>,
    pub card_dx: Option<f64>,
    pub card_dy: Option<f64>,
    pub card_rot: Option<f64>,
    pub card_shadow: Option<bool>,
    pub card_glow: Option<bool>,
    pub card_fields: Option<CardFields>,
}

/// 卡片展示值（图片变换 + 文案 + 字段开关）。
#[derive(Clone, Debug, PartialEq)]
pub struct CardView {
    pub icon: DeviceIcon,
    pub brand: String,
    pub name: String,
    pub wm: String,
    /// 图片长边占卡片长边的百分比（1–100，默认 80）。
    pub ratio: f64,
    pub dx: f64,
    pub dy: f64,
    /// 旋转角度（度）。
    pub rot: f64,
    pub shadow: bool,
    pub glow: bool,
    pub fields: CardFields,
}

/// 设备图标：显式选择优先，否则按蓝牙音频回退耳机、其余回退鼠标。
pub fn resolve_card_icon(icon: Option<DeviceIcon>, profile: &str, link: &str) -> DeviceIcon {
    if let Some(icon) = icon {
        return icon;
    }
    let profile = profile.to_lowercase();
    if profile.starts_with("bt-audio") || link.contains("音频") || link.contains("耳机") {
        return DeviceIcon::Headset;
    }
    DeviceIcon::Mouse
}

/// 品牌大字：取显示名首个词（"示例 K1 键盘" → "示例"），空则回退 `VXE`。
pub fn brand_of(label: &str) -> String {
    // `split_whitespace` 已经跳过首尾空白，等价于 TS 的 `trim().split(/\s+/)`。
    match label.split_whitespace().next() {
        Some(first) if !first.is_empty() => first.to_owned(),
        _ => "VXE".to_owned(),
    }
}

/// 去掉与品牌重复的前缀（"示例 M1 鼠标" → "M1 鼠标"）；空标签给 `—`。
pub fn name_of(label: &str, brand: &str) -> String {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return "—".to_owned();
    }
    if !brand.is_empty() && trimmed.to_lowercase().starts_with(&brand.to_lowercase()) {
        // 与 TS 一致：按 brand 的字符长度切（JS 按 UTF-16 单元，这里按 UTF-8 字节，
        // 对 BMP 内字符结果相同；组合字符等极端情形见模块文档说明）。
        let rest = match trimmed.char_indices().nth(brand.chars().count()) {
            Some((idx, _)) => &trimmed[idx..],
            None => "",
        };
        let rest = rest
            .trim_start_matches(|c: char| c.is_whitespace() || c == '·' || c == '-' || c == '—');
        if !rest.is_empty() {
            return rest.to_owned();
        }
    }
    trimmed.to_owned()
}

/// 后台原始名 → 前台国内显示名（一一对应；精确匹配、忽略大小写，未命中回退原名）。
const DISPLAY_NAMES: &[(&str, &str)] = &[
    ("PRO X2 SUPERSTRIKE", "GPW5 雪豹 鼠标"),
    ("PRO X3 SUPERSTRIKE", "GPW5 Ultra 鼠标"),
    ("PRO X SUPERLIGHT 2 DEX", "GPW4 鹰眼 鼠标"),
    ("PRO X SUPERLIGHT 2", "GPW3 狗屁王三代 鼠标"),
    ("PRO X SUPERLIGHT", "GPW2 狗屁王二代 鼠标"),
    ("G PRO Wireless", "GPW1 狗屁王一代 鼠标"),
    ("G304 / G305 LIGHTSPEED", "G304 / G305 无线鼠标"),
    ("G502 HERO", "G502 主宰者 HERO 有线鼠标"),
    ("G502 LIGHTSPEED", "G502 主宰者 无线鼠标"),
    ("G502 X", "G502 X 有线鼠标"),
    ("G502 X PLUS", "G502 X PLUS 无线鼠标"),
    ("G703", "G703 无线鼠标"),
    ("G903", "G903 无线鼠标"),
    ("G203", "G203 有线游戏鼠标"),
    ("G303", "G303 游戏鼠标"),
    ("G309", "G309 小狗屁王 无线鼠标"),
    ("G402", "G402 极速游戏鼠标"),
    ("G403", "G403 无线游戏鼠标"),
    ("MX Master 4", "MX 大师 4 无线鼠标"),
    ("MX Master 3S", "MX 大师 3S 无线鼠标"),
    ("MX Master 3", "MX 大师 3 无线鼠标"),
    ("MX Master 2S", "MX 大师 2S 无线鼠标"),
    ("MX Ergo", "MX Ergo 无线轨迹球鼠标"),
    ("MX Revolution", "MX Revolution 革命者无线鼠标"),
    ("G913 TKL", "G913 TKL 无线机械键盘"),
    ("G515 TKL", "G515 TKL 无线键盘"),
    ("MX Keys S", "MX Keys S 无线键盘"),
    ("MK710 / M710", "MK710 / M710 无线键盘"),
    ("G522 LIGHTSPEED 耳机", "G522 无线游戏耳机"),
    ("G325 耳机", "G325 游戏耳机"),
    ("G735 耳机", "G735 无线耳机"),
    ("G735 耳机（HID++）", "G735 无线耳机"),
    ("G435 耳机（046D:0ADF）", "G435 轻量无线耳机"),
    ("G PRO X 2 LIGHTSPEED 耳机", "PRO X 2 无线耳机"),
    ("G733 耳机（HID++）", "G733 无线耳机"),
    ("G533 耳机（HID++）", "G533 无线耳机"),
    ("G535 耳机（HID++）", "G535 无线耳机"),
    ("G633 / G933 耳机（HID++）", "G633 / G933 游戏耳机"),
    ("G PRO 耳机（HID++）", "G PRO 系列游戏耳机"),
];

/// 后台原始名 → 国内显示名；未命中返回 `None`。
pub fn friendly_name(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    DISPLAY_NAMES
        .iter()
        .find(|(original, _)| original.eq_ignore_ascii_case(trimmed))
        .map(|(_, display)| *display)
}

/// 完整标签的前台显示名：命中映射则替换；`罗技 Logitech <型号>` 保留品牌前缀只换型号。
pub fn display_label(label: &str) -> String {
    let trimmed = label.trim();
    if let Some(display) = friendly_name(trimmed) {
        return display.to_owned();
    }
    if let Some(rest) = trimmed.strip_prefix("罗技 Logitech ")
        && let Some(display) = friendly_name(rest)
    {
        return format!("罗技 Logitech {display}");
    }
    trimmed.to_owned()
}

/// HID++ 罗技设备：品牌行固定「罗技 Logitech」，型号行取国内映射后的标签。
pub fn logitech_names(label: &str) -> (String, String) {
    const BRAND: &str = "罗技 Logitech";
    let model = name_of(label, BRAND);
    let model = friendly_name(&model).map(str::to_owned).unwrap_or(model);
    (BRAND.to_owned(), model)
}

fn non_empty_trimmed(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// 合并单卡配置与派生默认值。
pub fn card_view(device: &CardConfig) -> CardView {
    let icon = resolve_card_icon(device.icon, &device.profile, &device.link);
    let brand = non_empty_trimmed(&device.card_brand).unwrap_or_else(|| brand_of(&device.label));
    let name =
        non_empty_trimmed(&device.card_name).unwrap_or_else(|| name_of(&device.label, &brand));
    let wm = non_empty_trimmed(&device.card_wm).unwrap_or_else(|| icon.watermark().to_owned());
    CardView {
        icon,
        brand,
        name,
        wm,
        ratio: device.card_ratio.filter(|v| v.is_finite()).unwrap_or(80.0),
        dx: device.card_dx.filter(|v| v.is_finite()).unwrap_or(0.0),
        dy: device.card_dy.filter(|v| v.is_finite()).unwrap_or(0.0),
        rot: device.card_rot.filter(|v| v.is_finite()).unwrap_or(0.0),
        shadow: device.card_shadow.unwrap_or(true),
        glow: device.card_glow.unwrap_or(true),
        fields: device.card_fields.unwrap_or_default(),
    }
}

/// 卡片上显示的连接方式：设备配置优先 → 状态里的 link → `2.4G`。
pub fn card_link(device: &CardConfig, status: Option<&DeviceStatus>) -> String {
    if !device.link.is_empty() {
        return device.link.clone();
    }
    match status.map(|s| s.link.as_str()) {
        Some(link) if !link.is_empty() => link.to_owned(),
        _ => "2.4G".to_owned(),
    }
}

/// 卡片上显示的供电状态。
pub fn card_power(status: Option<&DeviceStatus>) -> &'static str {
    match status {
        Some(status)
            if status.charging
                && matches!(status.state, Some(BatteryState::Ok | BatteryState::Sleep)) =>
        {
            "充电中"
        }
        _ => "电池供电",
    }
}

/// 状态胶囊的色调。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardTone {
    Live,
    Warn,
}

impl CardTone {
    pub fn as_str(self) -> &'static str {
        match self {
            CardTone::Live => "live",
            CardTone::Warn => "warn",
        }
    }
}

/// 卡片右下角的状态胶囊：`live` 绿字，`warn` 告警色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardChip {
    pub tone: CardTone,
    pub text: &'static str,
}

/// 照片卡状态文案：`state` 优先，历史读数只决定数字。
pub fn card_chip(status: Option<&DeviceStatus>, level: Option<f64>, low: bool) -> CardChip {
    let state = status.and_then(|s| s.state);
    let charging = status.map(|s| s.charging).unwrap_or(false)
        && matches!(state, Some(BatteryState::Ok | BatteryState::Sleep));
    if charging {
        return CardChip {
            tone: CardTone::Live,
            text: "充电中",
        };
    }
    match state {
        Some(BatteryState::Sleep) => {
            return CardChip {
                tone: CardTone::Warn,
                text: "休眠",
            };
        }
        Some(BatteryState::Absent) => {
            return CardChip {
                tone: CardTone::Warn,
                text: "未连接",
            };
        }
        Some(BatteryState::Error) => {
            return CardChip {
                tone: CardTone::Warn,
                text: "读取失败",
            };
        }
        _ => {}
    }
    if level.is_none() {
        return CardChip {
            tone: CardTone::Warn,
            text: "未读数",
        };
    }
    if low {
        return CardChip {
            tone: CardTone::Warn,
            text: "低电量",
        };
    }
    CardChip {
        tone: CardTone::Live,
        text: "实时",
    }
}

/// 低电量标记：与三档配色同一判据（低于 warn 档）。
pub fn card_low(status: Option<&DeviceStatus>, good: f64, warn: f64) -> bool {
    let Some(status) = status else {
        return false;
    };
    match level_of(status).level {
        Some(level) => band_of(Some(level), good, warn) == crate::ui_logic::bands::BatteryBand::Low,
        None => false,
    }
}

/// 设备当前是否接在本机上（卡片是否该出现在列表里）。
///
/// 只有明确 `absent` 才当作不存在；`sleep`/`error` 都保留；还没有状态时按在线处理。
pub fn is_device_present(status: Option<&DeviceStatus>) -> bool {
    !matches!(status.and_then(|s| s.state), Some(BatteryState::Absent))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: BatteryState, level: Option<f64>) -> DeviceStatus {
        DeviceStatus::new(state, level)
    }

    /// (state, charging, level, low, want tone, want text)
    type ChipCase = (
        Option<BatteryState>,
        bool,
        Option<f64>,
        bool,
        CardTone,
        &'static str,
    );

    #[test]
    fn icon_round_trip_and_resolution() {
        for icon in DeviceIcon::ALL {
            assert_eq!(DeviceIcon::from_str(icon.as_str()), Some(icon));
            assert!(!icon.watermark().is_empty());
        }
        let cases = [
            (Some(DeviceIcon::Keyboard), "hid", "", DeviceIcon::Keyboard),
            (None, "bt-audio-a2dp", "", DeviceIcon::Headset),
            (None, "BT-AUDIO-HFP", "", DeviceIcon::Headset),
            (None, "hid", "蓝牙音频", DeviceIcon::Headset),
            (None, "hid", "2.4G 耳机", DeviceIcon::Headset),
            (None, "hid", "2.4G", DeviceIcon::Mouse),
            (None, "", "", DeviceIcon::Mouse),
        ];
        for (icon, profile, link, want) in cases {
            assert_eq!(
                resolve_card_icon(icon, profile, link),
                want,
                "{icon:?}/{profile}/{link}"
            );
        }
    }

    #[test]
    fn brand_of_table() {
        let cases = [
            ("示例 K1 键盘", "示例"),
            ("VXE S1 鼠标", "VXE"),
            ("单", "单"),
            ("", "VXE"),
            ("   ", "VXE"),
            ("  VXE  S1 ", "VXE"),
        ];
        for (label, want) in cases {
            assert_eq!(brand_of(label), want, "{label:?}");
        }
    }

    #[test]
    fn name_of_table() {
        let cases = [
            ("示例 K1 键盘", "示例", "K1 键盘"),
            ("示例 M1 鼠标", "示例", "M1 鼠标"),
            ("示例K1", "示例", "K1"),
            ("示例 · K1", "示例", "K1"),
            ("示例—K1", "示例", "K1"),
            ("示例", "示例", "示例"),
            ("VXE 鼠标", "vxe", "鼠标"),
            ("Totally", "VXE", "Totally"),
            ("   ", "VXE", "—"),
            ("", "示例", "—"),
        ];
        for (label, brand, want) in cases {
            assert_eq!(name_of(label, brand), want, "{label:?}/{brand}");
        }
    }

    #[test]
    fn logitech_names_keep_brand_and_show_firmware_name() {
        assert_eq!(
            logitech_names("PRO X2 SUPERSTRIKE"),
            ("罗技 Logitech".to_owned(), "GPW5 雪豹 鼠标".to_owned())
        );
        assert_eq!(
            logitech_names("罗技 Logitech G735 耳机（HID++）"),
            ("罗技 Logitech".to_owned(), "G735 无线耳机".to_owned())
        );
        assert_eq!(
            logitech_names("罗技设备 1"),
            ("罗技 Logitech".to_owned(), "罗技设备 1".to_owned())
        );
        assert_eq!(
            logitech_names(" 我的鼠标 "),
            ("罗技 Logitech".to_owned(), "我的鼠标".to_owned())
        );
        // 未命中原名回退；完整标签保留品牌前缀只替换型号。
        assert_eq!(friendly_name("pro x2 super-strike"), None);
        assert_eq!(display_label("PRO X2 SUPERSTRIKE"), "GPW5 雪豹 鼠标");
        assert_eq!(
            display_label("罗技 Logitech G522 LIGHTSPEED 耳机"),
            "罗技 Logitech G522 无线游戏耳机"
        );
        assert_eq!(display_label("自定义设备名"), "自定义设备名");
    }

    #[test]
    fn card_view_defaults() {
        let device = CardConfig {
            label: "示例 K1 键盘".to_owned(),
            ..CardConfig::default()
        };
        let view = card_view(&device);
        assert_eq!(view.icon, DeviceIcon::Mouse);
        assert_eq!(view.brand, "示例");
        assert_eq!(view.name, "K1 键盘");
        assert_eq!(view.wm, "MOUSE");
        assert_eq!(view.ratio, 80.0);
        assert_eq!(view.dx, 0.0);
        assert_eq!(view.dy, 0.0);
        assert_eq!(view.rot, 0.0);
        assert!(view.shadow);
        assert!(view.glow);
        assert_eq!(view.fields, CardFields::default());

        // 非有限值同样回退默认
        let nan = CardConfig {
            label: "示例 M1 鼠标".to_owned(),
            card_ratio: Some(f64::NAN),
            card_dx: Some(f64::INFINITY),
            card_dy: Some(f64::NEG_INFINITY),
            card_rot: Some(f64::NAN),
            ..CardConfig::default()
        };
        let view = card_view(&nan);
        assert_eq!(view.ratio, 80.0);
        assert_eq!(view.dx, 0.0);
        assert_eq!(view.dy, 0.0);
        assert_eq!(view.rot, 0.0);
    }

    #[test]
    fn card_view_overrides() {
        let device = CardConfig {
            label: "示例 M1 鼠标".to_owned(),
            icon: Some(DeviceIcon::Headset),
            card_brand: "自定brand".to_owned(),
            card_name: " 自定名称 ".to_owned(),
            card_wm: "   ".to_owned(),
            card_ratio: Some(42.5),
            card_dx: Some(-12.0),
            card_dy: Some(30.0),
            card_rot: Some(90.0),
            card_shadow: Some(false),
            card_glow: Some(false),
            card_fields: Some(CardFields {
                link: false,
                ident: true,
                power: false,
            }),
            ..CardConfig::default()
        };
        let view = card_view(&device);
        assert_eq!(view.icon, DeviceIcon::Headset);
        assert_eq!(view.brand, "自定brand");
        assert_eq!(view.name, "自定名称");
        assert_eq!(view.wm, "HEADSET");
        assert_eq!(view.ratio, 42.5);
        assert_eq!(view.dx, -12.0);
        assert_eq!(view.dy, 30.0);
        assert_eq!(view.rot, 90.0);
        assert!(!view.shadow);
        assert!(!view.glow);
        assert!(!view.fields.link);
        assert!(view.fields.ident);
        assert!(!view.fields.power);

        // 空字符串的 card_* 与「没配」等价
        let blank = CardConfig {
            label: "示例 K1 键盘".to_owned(),
            card_brand: "   ".to_owned(),
            card_name: "".to_owned(),
            ..CardConfig::default()
        };
        let view = card_view(&blank);
        assert_eq!(view.brand, "示例");
        assert_eq!(view.name, "K1 键盘");
    }

    #[test]
    fn card_link_table() {
        let with_link = CardConfig {
            link: "2.4G".to_owned(),
            ..CardConfig::default()
        };
        let no_link = CardConfig::default();
        let status_bt = status(BatteryState::Ok, Some(50.0)).with_link("蓝牙");
        let status_blank = status(BatteryState::Ok, Some(50.0));

        assert_eq!(card_link(&with_link, None), "2.4G");
        assert_eq!(card_link(&with_link, Some(&status_bt)), "2.4G");
        assert_eq!(card_link(&no_link, Some(&status_bt)), "蓝牙");
        assert_eq!(card_link(&no_link, Some(&status_blank)), "2.4G");
        assert_eq!(card_link(&no_link, None), "2.4G");
    }

    #[test]
    fn card_power_table() {
        assert_eq!(card_power(None), "电池供电");
        assert_eq!(
            card_power(Some(
                &status(BatteryState::Ok, Some(50.0)).with_charging(true)
            )),
            "充电中"
        );
        assert_eq!(
            card_power(Some(
                &status(BatteryState::Sleep, Some(50.0)).with_charging(true)
            )),
            "充电中"
        );
        assert_eq!(
            card_power(Some(
                &status(BatteryState::Absent, Some(50.0)).with_charging(true)
            )),
            "电池供电"
        );
        assert_eq!(
            card_power(Some(
                &status(BatteryState::Error, Some(50.0)).with_charging(true)
            )),
            "电池供电"
        );
        assert_eq!(
            card_power(Some(&status(BatteryState::Ok, Some(50.0)))),
            "电池供电"
        );
        assert_eq!(card_power(Some(&DeviceStatus::default())), "电池供电");
    }

    #[test]
    fn card_chip_table() {
        let cases: [ChipCase; 10] = [
            (
                Some(BatteryState::Ok),
                true,
                Some(50.0),
                false,
                CardTone::Live,
                "充电中",
            ),
            (
                Some(BatteryState::Sleep),
                true,
                Some(50.0),
                false,
                CardTone::Live,
                "充电中",
            ),
            (
                Some(BatteryState::Sleep),
                false,
                Some(50.0),
                false,
                CardTone::Warn,
                "休眠",
            ),
            (
                Some(BatteryState::Absent),
                false,
                Some(50.0),
                false,
                CardTone::Warn,
                "未连接",
            ),
            (
                Some(BatteryState::Error),
                false,
                Some(50.0),
                false,
                CardTone::Warn,
                "读取失败",
            ),
            (
                Some(BatteryState::Ok),
                false,
                None,
                false,
                CardTone::Warn,
                "未读数",
            ),
            (
                Some(BatteryState::Ok),
                false,
                Some(10.0),
                true,
                CardTone::Warn,
                "低电量",
            ),
            (
                Some(BatteryState::Ok),
                false,
                Some(80.0),
                false,
                CardTone::Live,
                "实时",
            ),
            (None, false, None, false, CardTone::Warn, "未读数"),
            (None, false, Some(90.0), false, CardTone::Live, "实时"),
        ];
        for (state, charging, level, low, tone, text) in cases {
            let device = DeviceStatus {
                state,
                charging,
                ..DeviceStatus::default()
            };
            let chip = card_chip(Some(&device), level, low);
            assert_eq!(
                chip,
                CardChip { tone, text },
                "{state:?}/{charging}/{level:?}/{low}"
            );
        }
        let chip = card_chip(None, Some(50.0), false);
        assert_eq!(
            chip,
            CardChip {
                tone: CardTone::Live,
                text: "实时"
            }
        );
    }

    #[test]
    fn card_low_table() {
        assert!(!card_low(None, 80.0, 20.0));
        assert!(card_low(
            Some(&status(BatteryState::Ok, Some(10.0))),
            80.0,
            20.0
        ));
        assert!(!card_low(
            Some(&status(BatteryState::Ok, Some(20.0))),
            80.0,
            20.0
        ));
        assert!(!card_low(
            Some(&status(BatteryState::Ok, Some(80.0))),
            80.0,
            20.0
        ));
        assert!(!card_low(Some(&status(BatteryState::Ok, None)), 80.0, 20.0));
        // 休眠时按上次读数判低电量
        let sleeping = status(BatteryState::Sleep, None).with_last(Some(5.0));
        assert!(card_low(Some(&sleeping), 80.0, 20.0));
    }

    #[test]
    fn presence_table() {
        assert!(!is_device_present(Some(&status(
            BatteryState::Absent,
            None
        ))));
        assert!(is_device_present(Some(&status(
            BatteryState::Ok,
            Some(50.0)
        ))));
        assert!(is_device_present(Some(&status(BatteryState::Sleep, None))));
        assert!(is_device_present(Some(&status(BatteryState::Error, None))));
        assert!(is_device_present(None), "没有状态时按在线处理");
        assert!(
            is_device_present(Some(&DeviceStatus::default())),
            "脏数据保留"
        );
    }
}
