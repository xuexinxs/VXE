//! 状态文案、展示电量、总览统计。
//!
//! 这里只把后端给的状态翻译成文本，不重新判定低电量：通知阈值与迟滞的唯一
//! 真值仍在 Rust 电池层。

use crate::ui_logic::format::js_round;

/// 读取状态：ok 在线 / sleep 休眠 / absent 未连接 / error 读取失败。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryState {
    Ok,
    Sleep,
    Absent,
    Error,
}

impl BatteryState {
    pub const ALL: [BatteryState; 4] = [
        BatteryState::Ok,
        BatteryState::Sleep,
        BatteryState::Absent,
        BatteryState::Error,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            BatteryState::Ok => "ok",
            BatteryState::Sleep => "sleep",
            BatteryState::Absent => "absent",
            BatteryState::Error => "error",
        }
    }

    /// 配置/JSON 字符串 → 状态；未知值回到 `None`（脏数据兜底）。
    #[allow(clippy::should_implement_trait)] // 返回 Option 的宽松解析，不是 FromStr
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "ok" => Some(BatteryState::Ok),
            "sleep" => Some(BatteryState::Sleep),
            "absent" => Some(BatteryState::Absent),
            "error" => Some(BatteryState::Error),
            _ => None,
        }
    }
}

/// 一次读取的设备状态（`DeviceStatus` 的展示子集）。
///
/// `state: None` 对应 TS 里的「脏数据 / 字段缺失」：既不充电、不在线，
/// 但按「设备在」处理（`is_device_present` 只看是否明确 `absent`）。
///
/// 与后端 `battery::DeviceStatus` 的差异：本结构不依赖 serde，`level`/`last`
/// 用 `f64`（对应 JS `Number`），集成层按需做 `Option<u8> → Option<f64>` 转换。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceStatus {
    pub id: String,
    pub label: String,
    pub state: Option<BatteryState>,
    /// 本次实时读数；`None` = 这次没读到。
    pub level: Option<f64>,
    /// 上一次有效读数（休眠/掉线时展示用）。
    pub last: Option<f64>,
    pub charging: bool,
    pub link: String,
}

impl DeviceStatus {
    /// 方便测试/构造的最小状态。
    pub fn new(state: BatteryState, level: Option<f64>) -> Self {
        Self {
            state: Some(state),
            level,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn with_last(mut self, last: Option<f64>) -> Self {
        self.last = last;
        self
    }

    #[cfg(test)]
    pub fn with_charging(mut self, charging: bool) -> Self {
        self.charging = charging;
        self
    }

    #[cfg(test)]
    pub fn with_link(mut self, link: &str) -> Self {
        self.link = link.to_owned();
        self
    }
}

/// 充电中优先；其余按状态文案表，未知状态兜底 `--`。
pub fn state_text(state: Option<BatteryState>, charging: bool) -> &'static str {
    if charging && matches!(state, Some(BatteryState::Ok | BatteryState::Sleep)) {
        return "充电中";
    }
    match state {
        Some(BatteryState::Ok) => "已连接",
        Some(BatteryState::Sleep) => "休眠",
        Some(BatteryState::Absent) => "未连接",
        Some(BatteryState::Error) => "读取失败",
        None => "--",
    }
}

/// 对外展示的电量数字（不含 `%`）；没读数时 `--`（JS `Math.round` 语义）。
pub fn level_text(level: Option<f64>) -> String {
    match level {
        Some(v) if v.is_finite() => format!("{}", js_round(v) as i64),
        _ => "--".to_owned(),
    }
}

/// 一台设备要展示的电量与来源。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayLevel {
    pub level: Option<f64>,
    /// `true` = 本次实时读数；`false` = 休眠/掉线时的上次读数。
    pub live: bool,
}

/// 展示用电量：实时优先，休眠/掉线退回上次读数。
pub fn level_of(device: &DeviceStatus) -> DisplayLevel {
    if device.state == Some(BatteryState::Ok)
        && let Some(level) = device.level.filter(|v| v.is_finite())
    {
        return DisplayLevel {
            level: Some(level),
            live: true,
        };
    }
    if let Some(last) = device.last.filter(|v| v.is_finite()) {
        return DisplayLevel {
            level: Some(last),
            live: false,
        };
    }
    DisplayLevel {
        level: None,
        live: false,
    }
}

/// 总览 Hero 用的统计。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DeviceStats {
    pub total: usize,
    pub online: usize,
    /// 参与统计的最低电量；没读数时为 `None`。
    pub min: Option<f64>,
    /// 平均电量（half-even 取整）；没读数时为 0。
    pub avg: i64,
}

/// Python `round()` 的 half-even：恰好 `.5` 时取偶数（80.5 → 80，2.5 → 2，-1.5 → -2）。
pub fn round_half_even(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let floor = value.floor();
    let diff = value - floor;
    if diff < 0.5 {
        floor
    } else if diff > 0.5 {
        floor + 1.0
    } else if floor % 2.0 == 0.0 {
        floor
    } else {
        floor + 1.0
    }
}

/// 在线数 / 总数 / 最低 / 平均。
pub fn stats(devices: &[DeviceStatus]) -> DeviceStats {
    let levels: Vec<f64> = devices
        .iter()
        .filter_map(|device| level_of(device).level)
        .collect();
    let online = devices
        .iter()
        .filter(|device| crate::ui_logic::bands::online(device))
        .count();
    if levels.is_empty() {
        return DeviceStats {
            total: devices.len(),
            online,
            min: None,
            avg: 0,
        };
    }
    let sum: f64 = levels.iter().copied().sum();
    let mut min = levels[0];
    for level in &levels[1..] {
        if *level < min {
            min = *level;
        }
    }
    DeviceStats {
        total: devices.len(),
        online,
        min: Some(min),
        avg: round_half_even(sum / levels.len() as f64) as i64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_logic::bands::online;

    #[test]
    fn state_text_table() {
        let cases = [
            (Some(BatteryState::Ok), false, "已连接"),
            (Some(BatteryState::Ok), true, "充电中"),
            (Some(BatteryState::Sleep), false, "休眠"),
            (Some(BatteryState::Sleep), true, "充电中"),
            (Some(BatteryState::Absent), false, "未连接"),
            (Some(BatteryState::Absent), true, "未连接"),
            (Some(BatteryState::Error), false, "读取失败"),
            (Some(BatteryState::Error), true, "读取失败"),
            (None, false, "--"),
            (None, true, "--"),
        ];
        for (state, charging, want) in cases {
            assert_eq!(state_text(state, charging), want, "{state:?}/{charging}");
        }
    }

    #[test]
    fn level_text_table() {
        let cases = [
            (Some(85.0), "85"),
            (Some(84.5), "85"),
            (Some(84.4), "84"),
            (Some(0.0), "0"),
            (None, "--"),
            (Some(f64::NAN), "--"),
            (Some(f64::INFINITY), "--"),
        ];
        for (level, want) in cases {
            assert_eq!(level_text(level), want, "{level:?}");
        }
    }

    #[test]
    fn level_of_table() {
        let live = DeviceStatus::new(BatteryState::Ok, Some(90.0)).with_last(Some(50.0));
        assert_eq!(
            level_of(&live),
            DisplayLevel {
                level: Some(90.0),
                live: true
            }
        );

        let sleeping = DeviceStatus::new(BatteryState::Sleep, Some(90.0)).with_last(Some(50.0));
        assert_eq!(
            level_of(&sleeping),
            DisplayLevel {
                level: Some(50.0),
                live: false
            }
        );

        let absent = DeviceStatus::new(BatteryState::Absent, Some(90.0)).with_last(Some(50.0));
        assert_eq!(
            level_of(&absent),
            DisplayLevel {
                level: Some(50.0),
                live: false
            }
        );

        let error_no_last = DeviceStatus::new(BatteryState::Error, Some(77.0));
        assert_eq!(
            level_of(&error_no_last),
            DisplayLevel {
                level: None,
                live: false
            }
        );

        // ok 但这次没读到（NaN）→ 退回上次读数
        let ok_nan = DeviceStatus::new(BatteryState::Ok, Some(f64::NAN)).with_last(Some(42.0));
        assert_eq!(
            level_of(&ok_nan),
            DisplayLevel {
                level: Some(42.0),
                live: false
            }
        );

        let empty = DeviceStatus::default();
        assert_eq!(level_of(&empty).level, None);
        assert!(!level_of(&empty).live);
    }

    #[test]
    fn half_even_table() {
        let cases = [
            (0.0, 0.0),
            (0.5, 0.0),
            (1.5, 2.0),
            (2.5, 2.0),
            (3.5, 4.0),
            (4.5, 4.0),
            (79.5, 80.0),
            (80.5, 80.0),
            (100.5, 100.0),
            (-0.5, 0.0),
            (-1.5, -2.0),
            (-2.5, -2.0),
            (80.4, 80.0),
            (80.6, 81.0),
        ];
        for (input, want) in cases {
            assert_eq!(round_half_even(input), want, "round_half_even({input})");
        }
        assert!(round_half_even(f64::NAN).is_nan());
    }

    #[test]
    fn stats_table() {
        let empty: [DeviceStatus; 0] = [];
        assert_eq!(
            stats(&empty),
            DeviceStats {
                total: 0,
                online: 0,
                min: None,
                avg: 0
            }
        );

        // 全部 absent 且没有历史读数
        let all_absent = [
            DeviceStatus::new(BatteryState::Absent, None),
            DeviceStatus::new(BatteryState::Absent, None),
        ];
        assert_eq!(
            stats(&all_absent),
            DeviceStats {
                total: 2,
                online: 0,
                min: None,
                avg: 0
            }
        );

        // 81 + 80 = 161 / 2 = 80.5 → half-even 80（不是 81）
        let pair = [
            DeviceStatus::new(BatteryState::Ok, Some(81.0)),
            DeviceStatus::new(BatteryState::Ok, Some(80.0)),
        ];
        assert_eq!(
            stats(&pair),
            DeviceStats {
                total: 2,
                online: 2,
                min: Some(80.0),
                avg: 80
            }
        );

        // sleep 算在线；使用 last 读数参与统计
        let mixed = [
            DeviceStatus::new(BatteryState::Ok, Some(90.0)),
            DeviceStatus::new(BatteryState::Sleep, None).with_last(Some(40.0)),
            DeviceStatus::new(BatteryState::Absent, None).with_last(Some(10.0)),
            DeviceStatus::new(BatteryState::Error, None),
        ];
        let got = stats(&mixed);
        assert_eq!(got.total, 4);
        assert_eq!(got.online, 2);
        assert_eq!(got.min, Some(10.0));
        assert_eq!(got.avg, 47); // 140 / 3 = 46.666…

        // 95 + 96 = 191 / 2 = 95.5 → 96（奇数进偶数）
        let pair2 = [
            DeviceStatus::new(BatteryState::Ok, Some(95.0)),
            DeviceStatus::new(BatteryState::Ok, Some(96.0)),
        ];
        assert_eq!(stats(&pair2).avg, 96);
    }

    #[test]
    fn online_counts_only_ok_and_sleep() {
        for (state, want) in [
            (BatteryState::Ok, true),
            (BatteryState::Sleep, true),
            (BatteryState::Absent, false),
            (BatteryState::Error, false),
        ] {
            let device = DeviceStatus::new(state, Some(50.0));
            assert_eq!(online(&device), want, "{state:?}");
        }
        assert!(!online(&DeviceStatus::default()));
    }
}
