//! 电量分档与分档配色。
//!
//! 只算「显示成什么颜色」，不做低电量判定 —— 阈值与迟滞的唯一真值在后端。

use crate::ui_logic::colors::ColorKey;
use crate::ui_logic::stats::{BatteryState, DeviceStatus};

/// 「电量充足」默认下限。
pub const DEFAULT_GOOD_LEVEL: f64 = 80.0;
/// 「电量不足」默认下限。
pub const DEFAULT_WARN_LEVEL: f64 = 20.0;

/// 电量三档，顺序固定。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BatteryBand {
    Good,
    Mid,
    Low,
}

impl BatteryBand {
    pub const ALL: [BatteryBand; 3] = [BatteryBand::Good, BatteryBand::Mid, BatteryBand::Low];

    pub fn as_str(self) -> &'static str {
        match self {
            BatteryBand::Good => "good",
            BatteryBand::Mid => "mid",
            BatteryBand::Low => "low",
        }
    }

    /// 配置/JSON 字符串 → 分档；未知值回到 `None`。
    #[allow(clippy::should_implement_trait)] // 返回 Option 的宽松解析，不是 FromStr
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "good" => Some(BatteryBand::Good),
            "mid" => Some(BatteryBand::Mid),
            "low" => Some(BatteryBand::Low),
            _ => None,
        }
    }
}

/// 三档配色（全局 `band_colors` 与设备级覆盖共用）。
///
/// `None` = 这一档没配过。TS 里全局表三档齐全、设备表是 `Partial`，
/// 统一成 `Option` 后两层都按「没配过就往下回落」处理。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct BandColors {
    pub good: Option<ColorKey>,
    pub mid: Option<ColorKey>,
    pub low: Option<ColorKey>,
}

impl BandColors {
    /// 出厂配色：绿 / 蓝 / 红。
    pub const FACTORY: BandColors = BandColors {
        good: Some(ColorKey::Green),
        mid: Some(ColorKey::Blue),
        low: Some(ColorKey::Red),
    };

    pub fn get(self, band: BatteryBand) -> Option<ColorKey> {
        match band {
            BatteryBand::Good => self.good,
            BatteryBand::Mid => self.mid,
            BatteryBand::Low => self.low,
        }
    }

    /// `Partial<Record>` 形状：只存与全局不同的档位。
    pub fn with(mut self, band: BatteryBand, color: ColorKey) -> Self {
        match band {
            BatteryBand::Good => self.good = Some(color),
            BatteryBand::Mid => self.mid = Some(color),
            BatteryBand::Low => self.low = Some(color),
        }
        self
    }
}

/// 电量落在哪一档。读不到电量（`None`/`NaN`/`±Infinity`）按「正常使用」。
pub fn band_of(level: Option<f64>, good: f64, warn: f64) -> BatteryBand {
    let Some(level) = level.filter(|v| v.is_finite()) else {
        return BatteryBand::Mid;
    };
    if level >= good {
        BatteryBand::Good
    } else if level >= warn {
        BatteryBand::Mid
    } else {
        BatteryBand::Low
    }
}

/// 用默认阈值判档。
#[cfg(test)]
pub fn band_of_default(level: Option<f64>) -> BatteryBand {
    band_of(level, DEFAULT_GOOD_LEVEL, DEFAULT_WARN_LEVEL)
}

/// 某一档的显示色：设备覆盖 → 全局 `band_colors` → 出厂色。
pub fn band_color(
    band: BatteryBand,
    band_colors: &BandColors,
    device_colors: &BandColors,
) -> ColorKey {
    if let Some(own) = device_colors.get(band) {
        return own;
    }
    if let Some(global) = band_colors.get(band) {
        return global;
    }
    BandColors::FACTORY.get(band).unwrap_or(ColorKey::Blue)
}

/// 设备有效三档色：设备覆盖 → 全局 `band_colors` → 出厂绿/蓝/红（三档齐全）。
pub fn effective_band_colors(band_colors: &BandColors, device_colors: &BandColors) -> BandColors {
    BandColors {
        good: Some(band_color(BatteryBand::Good, band_colors, device_colors)),
        mid: Some(band_color(BatteryBand::Mid, band_colors, device_colors)),
        low: Some(band_color(BatteryBand::Low, band_colors, device_colors)),
    }
}

/// 出厂配色下的分档色。
#[cfg(test)]
pub fn band_color_default(band: BatteryBand) -> ColorKey {
    band_color(band, &BandColors::FACTORY, &BandColors::default())
}

/// 电量数值直接对应的档位色；`None` 表示没有读数（调用方用灰 / 轨道色）。
pub fn level_color(
    level: Option<f64>,
    good: f64,
    warn: f64,
    band_colors: &BandColors,
    device_colors: &BandColors,
) -> Option<ColorKey> {
    level
        .filter(|v| v.is_finite())
        .map(|v| band_color(band_of(Some(v), good, warn), band_colors, device_colors))
}

/// 充电标志只在设备在线（ok / sleep）时算数；蓝牙音频没有这个标志。
pub fn is_charging_state(charging: bool, state: Option<BatteryState>) -> bool {
    charging && matches!(state, Some(BatteryState::Ok | BatteryState::Sleep))
}

/// 设备状态版的充电判定。
pub fn is_charging(status: &DeviceStatus) -> bool {
    is_charging_state(status.charging, status.state)
}

/// 在线 = ok 或 sleep（休眠仍算在线）。
pub fn online_state(state: Option<BatteryState>) -> bool {
    matches!(state, Some(BatteryState::Ok | BatteryState::Sleep))
}

/// 设备状态版的在线判定。
pub fn online(status: &DeviceStatus) -> bool {
    online_state(status.state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_of_boundaries() {
        // (level, good, warn, want)
        let cases = [
            (Some(100.0), 80.0, 20.0, BatteryBand::Good),
            (Some(80.0), 80.0, 20.0, BatteryBand::Good),
            (Some(79.9), 80.0, 20.0, BatteryBand::Mid),
            (Some(20.0), 80.0, 20.0, BatteryBand::Mid),
            (Some(19.9), 80.0, 20.0, BatteryBand::Low),
            (Some(0.0), 80.0, 20.0, BatteryBand::Low),
            (Some(-5.0), 80.0, 20.0, BatteryBand::Low),
            (Some(f64::NAN), 80.0, 20.0, BatteryBand::Mid),
            // Number.isFinite(Infinity) 为假 → 同样按 mid
            (Some(f64::INFINITY), 80.0, 20.0, BatteryBand::Mid),
            (Some(f64::NEG_INFINITY), 80.0, 20.0, BatteryBand::Mid),
            (None, 80.0, 20.0, BatteryBand::Mid),
            // 自定义阈值
            (Some(50.0), 50.0, 10.0, BatteryBand::Good),
            (Some(10.0), 50.0, 10.0, BatteryBand::Mid),
            (Some(9.99), 50.0, 10.0, BatteryBand::Low),
            // 阈值相等：先判 good
            (Some(20.0), 20.0, 20.0, BatteryBand::Good),
            (Some(19.0), 20.0, 20.0, BatteryBand::Low),
        ];
        for (level, good, warn, want) in cases {
            assert_eq!(band_of(level, good, warn), want, "{level:?}/{good}/{warn}");
        }
        assert_eq!(band_of_default(Some(80.0)), BatteryBand::Good);
        assert_eq!(band_of_default(Some(79.0)), BatteryBand::Mid);
    }

    #[test]
    fn band_color_precedence() {
        // 设备覆盖优先
        let device = BandColors::default().with(BatteryBand::Low, ColorKey::Amber);
        assert_eq!(
            band_color(BatteryBand::Low, &BandColors::FACTORY, &device),
            ColorKey::Amber
        );
        // 全局覆盖次之
        let global = BandColors::default().with(BatteryBand::Good, ColorKey::Cyan);
        assert_eq!(
            band_color(BatteryBand::Good, &global, &BandColors::default()),
            ColorKey::Cyan
        );
        // 没配过 → 出厂色
        assert_eq!(
            band_color(BatteryBand::Good, &global, &BandColors::default()),
            ColorKey::Cyan
        );
        assert_eq!(
            band_color(
                BatteryBand::Mid,
                &BandColors::default(),
                &BandColors::default()
            ),
            ColorKey::Blue
        );
        assert_eq!(
            band_color(
                BatteryBand::Low,
                &BandColors::default(),
                &BandColors::default()
            ),
            ColorKey::Red
        );
        assert_eq!(
            band_color(
                BatteryBand::Mid,
                &BandColors::FACTORY,
                &BandColors::default()
            ),
            ColorKey::Blue
        );
        assert_eq!(band_color_default(BatteryBand::Good), ColorKey::Green);
    }

    #[test]
    fn level_color_table() {
        let factory = BandColors::FACTORY;
        let none = BandColors::default();
        assert_eq!(
            level_color(Some(90.0), 80.0, 20.0, &factory, &none),
            Some(ColorKey::Green)
        );
        assert_eq!(
            level_color(Some(50.0), 80.0, 20.0, &factory, &none),
            Some(ColorKey::Blue)
        );
        assert_eq!(
            level_color(Some(5.0), 80.0, 20.0, &factory, &none),
            Some(ColorKey::Red)
        );
        assert_eq!(level_color(None, 80.0, 20.0, &factory, &none), None);
        assert_eq!(
            level_color(Some(f64::NAN), 80.0, 20.0, &factory, &none),
            None
        );
        assert_eq!(
            level_color(Some(f64::INFINITY), 80.0, 20.0, &factory, &none),
            None
        );
    }

    #[test]
    fn charging_and_online_table() {
        let cases = [
            (true, Some(BatteryState::Ok), true),
            (true, Some(BatteryState::Sleep), true),
            (true, Some(BatteryState::Absent), false),
            (true, Some(BatteryState::Error), false),
            (true, None, false),
            (false, Some(BatteryState::Ok), false),
        ];
        for (charging, state, want) in cases {
            assert_eq!(
                is_charging_state(charging, state),
                want,
                "{charging}/{state:?}"
            );
            let device = DeviceStatus {
                state,
                charging,
                ..DeviceStatus::default()
            };
            assert_eq!(is_charging(&device), want);
        }
    }

    #[test]
    fn band_string_round_trip() {
        for band in BatteryBand::ALL {
            assert_eq!(BatteryBand::from_str(band.as_str()), Some(band));
        }
        assert_eq!(BatteryBand::from_str("warn"), None);
        assert_eq!(BatteryBand::from_str(""), None);
    }
}
