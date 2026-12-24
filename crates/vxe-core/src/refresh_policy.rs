//! 低电量提醒状态机、托盘提示文本与提醒配色（纯逻辑）。
//!
//! 包含：
//! - 低电量武装/重复提醒；
//! - 托盘提示文本；
//! - 提醒配色；
//! - 示例提醒（纯计算部分到 [`AlertPayload`]）。
//!
//! 托盘读数（平均 half-even、最低值、按设置选择来源）也在这里；
//! 读取硬件/写托盘图标的代码留在 `vxe-win`。

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::battery::{BatteryState, DeviceStatus};

/// 低电量提醒的每设备状态（仅内存，不落盘）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LowNotifyState {
    /// `true` = 还没提醒过（进入低电量区间后应立即提醒）。
    pub armed: bool,
    /// 上次提醒时间；`Repeat` 用它判断重复提醒间隔。
    pub last_alert: Option<Instant>,
}

impl Default for LowNotifyState {
    fn default() -> Self {
        Self::fresh()
    }
}

impl LowNotifyState {
    /// 新设备/重装后的初始状态：已武装、无上次提醒。
    pub fn fresh() -> Self {
        Self {
            armed: true,
            last_alert: None,
        }
    }

    /// 跑一轮状态机并更新自身；返回本轮动作。
    pub fn observe(
        &mut self,
        level: i32,
        charging: bool,
        threshold: i32,
        interval: Duration,
        now: Instant,
    ) -> LowNotifyAction {
        let elapsed = self
            .last_alert
            .map(|at| now.saturating_duration_since(at).as_secs());
        let action = low_notify_action(
            level,
            charging,
            threshold,
            interval.as_secs(),
            elapsed,
            self.armed,
        );
        match action {
            LowNotifyAction::Rearm => {
                self.armed = true;
                self.last_alert = None;
            }
            LowNotifyAction::Notify | LowNotifyAction::Repeat => {
                self.armed = false;
                self.last_alert = Some(now);
            }
            LowNotifyAction::Quiet => {}
        }
        action
    }
}

/// 单轮低电量状态机结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LowNotifyAction {
    /// 电量回到阈值 +3 以上：重新武装并清空计时。
    Rearm,
    /// 不需要提醒（充电中、高于阈值、未到重复间隔）。
    Quiet,
    /// 首次进入低电量：提醒。
    Notify,
    /// 已提醒过但间隔已到：重复提醒。
    Repeat,
}

/// 低电量状态机（旧 `low_notify_action`，`refresh.rs:48-69`）。
///
/// 优先级：
/// 1. `level >= threshold + 3` → `Rearm`（回差，避免在阈值附近抖动）；
/// 2. 充电中或 `level > threshold` → `Quiet`；
/// 3. 未武装 → `Notify`；
/// 4. 已武装过时，`interval > 0` 且距上次提醒 ≥ `interval` → `Repeat`，否则 `Quiet`。
pub fn low_notify_action(
    level: i32,
    charging: bool,
    threshold: i32,
    interval_secs: u64,
    last_alert_secs_ago: Option<u64>,
    armed: bool,
) -> LowNotifyAction {
    if level >= threshold + 3 {
        return LowNotifyAction::Rearm;
    }
    if charging || level > threshold {
        return LowNotifyAction::Quiet;
    }
    if armed {
        return LowNotifyAction::Notify;
    }
    match last_alert_secs_ago {
        Some(elapsed) if interval_secs > 0 && elapsed >= interval_secs => LowNotifyAction::Repeat,
        _ => LowNotifyAction::Quiet,
    }
}

/// 提醒窗载荷（`alert-show` 事件 + 队列内容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertPayload {
    pub device: String,
    pub battery: u8,
    pub color: Option<String>,
    /// 稳定设备 id；队列按它合并同名设备。旧载荷缺省为空。
    #[serde(default)]
    pub device_id: String,
}

impl AlertPayload {
    pub fn new(device: impl Into<String>, battery: u8, color: Option<String>) -> Self {
        Self {
            device: device.into(),
            battery,
            color,
            device_id: String::new(),
        }
    }

    /// Same payload tagged with the device id for queue merging.
    pub fn with_device_id(mut self, device_id: impl Into<String>) -> Self {
        self.device_id = device_id.into();
        self
    }

    /// 转成队列/事件使用的 JSON 值；结构体序列化不会失败，兜底 `Null`。
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// 设置页「预览提醒」示例（`refresh.rs:439-464` 的纯计算部分）。
///
/// 设备名取列表第一台（没有则「示例设备」），电量 = 通知阈值 − 5，夹在 5–99。
pub fn sample_alert(first_label: Option<&str>, notify_level: i32) -> AlertPayload {
    AlertPayload {
        device: first_label.unwrap_or("示例设备").to_string(),
        battery: (notify_level - 5).clamp(5, 99) as u8,
        color: None,
        device_id: String::new(),
    }
}

/// 托盘图标取哪台设备的电量（`tray_level_mode`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayLevelSource<'a> {
    Average,
    Min,
    Device(&'a str),
}

impl<'a> TrayLevelSource<'a> {
    /// 配置字符串 → 来源；非法值按旧逻辑回落平均值。
    pub fn from_config(mode: &'a str, device: &'a str) -> Self {
        match mode {
            "device" => TrayLevelSource::Device(device),
            "min" => TrayLevelSource::Min,
            _ => TrayLevelSource::Average,
        }
    }
}

/// 展示电量：实时读数优先，休眠/掉线退回上次读数；规则与
/// [`crate::ui_logic::stats::level_of`] 共用同一份实现。
pub fn display_level(status: &DeviceStatus) -> Option<u8> {
    let view = crate::ui_logic::stats::DeviceStatus {
        state: Some(match status.state {
            BatteryState::Ok => crate::ui_logic::stats::BatteryState::Ok,
            BatteryState::Sleep => crate::ui_logic::stats::BatteryState::Sleep,
            BatteryState::Absent => crate::ui_logic::stats::BatteryState::Absent,
            BatteryState::Error => crate::ui_logic::stats::BatteryState::Error,
        }),
        level: status.level.map(f64::from),
        last: status.last.map(f64::from),
        ..Default::default()
    };
    let level = crate::ui_logic::stats::level_of(&view).level?;
    Some(level.round().clamp(0.0, 100.0) as u8)
}

/// 所有设备展示电量的平均值；half-even（.5 取偶），与前端 `stats` 共用取整规则。
pub fn average_level(statuses: &[DeviceStatus]) -> Option<u8> {
    let levels = statuses
        .iter()
        .filter_map(display_level)
        .map(f64::from)
        .collect::<Vec<_>>();
    if levels.is_empty() {
        return None;
    }
    let mean = levels.iter().sum::<f64>() / levels.len() as f64;
    let rounded = crate::ui_logic::stats::round_half_even(mean);
    Some(rounded.clamp(0.0, 100.0) as u8)
}

/// 提醒窗强调色（旧 `refresh.rs:502-531`）：设备级 → 全局 `band_colors` → 出厂色。
///
/// 返回配置里的原样字符串（色名或用户写入的十六进制值），未配置时回落到
/// `green` / `blue` / `red`。
pub fn alert_color(
    level: u8,
    good: i32,
    warn: i32,
    device_colors: &Map<String, Value>,
    band_colors: &Map<String, Value>,
) -> String {
    let band = if i32::from(level) >= good {
        "good"
    } else if i32::from(level) >= warn {
        "mid"
    } else {
        "low"
    };
    device_colors
        .get(band)
        .and_then(Value::as_str)
        .or_else(|| band_colors.get(band).and_then(Value::as_str))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            match band {
                "good" => "green",
                "mid" => "blue",
                _ => "red",
            }
            .to_string()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(
        label: &str,
        state: BatteryState,
        level: Option<u8>,
        last: Option<u8>,
        charging: bool,
    ) -> DeviceStatus {
        DeviceStatus {
            id: label.to_string(),
            label: label.to_string(),
            vid: String::new(),
            pid: String::new(),
            state,
            level,
            charging,
            link: "2.4G".to_string(),
            color: "blue".to_string(),
            colors: Map::new(),
            profile: "vxe-v3-nk".to_string(),
            icon: String::new(),
            channels: Vec::new(),
            last,
        }
    }

    #[test]
    fn low_notify_state_table() {
        // (level, charging, interval, elapsed, armed) -> action, threshold = 20
        let cases = [
            // 回差 +3 优先，即使充电中/已武装
            (23, false, 600, None, false, LowNotifyAction::Rearm),
            (23, true, 600, Some(0), false, LowNotifyAction::Rearm),
            (22, false, 600, None, false, LowNotifyAction::Quiet),
            (100, false, 0, None, false, LowNotifyAction::Rearm),
            // 充电中/高于阈值
            (10, true, 600, Some(9999), false, LowNotifyAction::Quiet),
            (21, false, 600, Some(9999), false, LowNotifyAction::Quiet),
            (20, true, 0, None, true, LowNotifyAction::Quiet),
            // 首次进入低电量
            (20, false, 0, None, true, LowNotifyAction::Notify),
            (0, false, 600, Some(0), true, LowNotifyAction::Notify),
            // 已提醒过：间隔 0 永不重复
            (20, false, 0, Some(9999), false, LowNotifyAction::Quiet),
            (20, false, 0, None, false, LowNotifyAction::Quiet),
            // 已提醒过：到间隔才重复
            (20, false, 600, None, false, LowNotifyAction::Quiet),
            (20, false, 600, Some(599), false, LowNotifyAction::Quiet),
            (20, false, 600, Some(600), false, LowNotifyAction::Repeat),
            (20, false, 600, Some(601), false, LowNotifyAction::Repeat),
            (5, false, 60, Some(60), false, LowNotifyAction::Repeat),
        ];
        for (level, charging, interval, elapsed, armed, want) in cases {
            assert_eq!(
                low_notify_action(level, charging, 20, interval, elapsed, armed),
                want,
                "level={level} charging={charging} interval={interval} elapsed={elapsed:?} armed={armed}"
            );
        }
        // 阈值边界：threshold=5，+3 回差从 8 开始
        assert_eq!(
            low_notify_action(5, false, 5, 0, None, true),
            LowNotifyAction::Notify
        );
        assert_eq!(
            low_notify_action(8, false, 5, 0, None, false),
            LowNotifyAction::Rearm
        );
    }

    #[test]
    fn low_notify_state_machine_sequence() {
        let mut state = LowNotifyState::fresh();
        assert!(state.armed);
        assert_eq!(state.last_alert, None);

        let t0 = Instant::now();
        assert_eq!(
            state.observe(20, false, 20, Duration::ZERO, t0),
            LowNotifyAction::Notify
        );
        assert!(!state.armed);
        assert_eq!(state.last_alert, Some(t0));

        // 间隔 0：不重复
        assert_eq!(
            state.observe(20, false, 20, Duration::ZERO, t0 + Duration::from_secs(60)),
            LowNotifyAction::Quiet
        );
        assert_eq!(state.last_alert, Some(t0), "Quiet 不改计时");

        // 间隔 10 分钟，到点重复
        let interval = Duration::from_secs(600);
        let t1 = t0 + Duration::from_secs(600);
        assert_eq!(
            state.observe(19, false, 20, interval, t1),
            LowNotifyAction::Repeat
        );
        assert_eq!(state.last_alert, Some(t1));

        // 回到 +3 以上：重新武装并清空计时
        assert_eq!(
            state.observe(23, false, 20, interval, t1),
            LowNotifyAction::Rearm
        );
        assert!(state.armed);
        assert_eq!(state.last_alert, None);

        // 默认状态即 fresh
        let default = LowNotifyState::default();
        assert!(default.armed);
        assert_eq!(default.last_alert, None);
    }

    #[test]
    fn alert_color_precedence() {
        let device = serde_json::json!({
            "good": "#123456",
            "mid": "amber",
            "low": 1,
        })
        .as_object()
        .cloned()
        .unwrap();
        let global = serde_json::json!({
            "good": "purple",
            "mid": "cyan",
            "low": "green",
        })
        .as_object()
        .cloned()
        .unwrap();

        // 设备级优先；值原样返回（十六进制/色名都行）
        assert_eq!(alert_color(90, 80, 20, &device, &global), "#123456");
        assert_eq!(alert_color(50, 80, 20, &device, &global), "amber");
        // 设备值不是字符串 → 落到全局
        assert_eq!(alert_color(10, 80, 20, &device, &global), "green");
        // 设备没配 → 全局
        assert_eq!(alert_color(90, 80, 20, &Map::new(), &global), "purple");
        assert_eq!(alert_color(50, 80, 20, &Map::new(), &global), "cyan");
        // 都没配 → 出厂色
        assert_eq!(alert_color(90, 80, 20, &Map::new(), &Map::new()), "green");
        assert_eq!(alert_color(50, 80, 20, &Map::new(), &Map::new()), "blue");
        assert_eq!(alert_color(10, 80, 20, &Map::new(), &Map::new()), "red");
        // 档位边界：80 是 good，20 是 mid，19 是 low
        assert_eq!(alert_color(80, 80, 20, &Map::new(), &Map::new()), "green");
        assert_eq!(alert_color(79, 80, 20, &Map::new(), &Map::new()), "blue");
        assert_eq!(alert_color(20, 80, 20, &Map::new(), &Map::new()), "blue");
        assert_eq!(alert_color(19, 80, 20, &Map::new(), &Map::new()), "red");
    }

    #[test]
    fn average_level_half_even_and_min() {
        assert_eq!(average_level(&[]), None);

        // 81 + 80 = 161 / 2 = 80.5 → half-even 80
        let pair = [
            status("a", BatteryState::Ok, Some(81), None, false),
            status("b", BatteryState::Ok, Some(80), None, false),
        ];
        assert_eq!(average_level(&pair), Some(80));

        // 95 + 96 = 191 / 2 = 95.5 → 96（奇数进偶数）
        let pair2 = [
            status("a", BatteryState::Ok, Some(95), None, false),
            status("b", BatteryState::Ok, Some(96), None, false),
        ];
        assert_eq!(average_level(&pair2), Some(96));

        // 10 + 11 = 10.5 → 10；11 + 12 = 11.5 → 12
        assert_eq!(
            average_level(&[
                status("a", BatteryState::Ok, Some(10), None, false),
                status("b", BatteryState::Ok, Some(11), None, false),
            ]),
            Some(10)
        );
        assert_eq!(
            average_level(&[
                status("a", BatteryState::Ok, Some(11), None, false),
                status("b", BatteryState::Ok, Some(12), None, false),
            ]),
            Some(12)
        );

        // 休眠/掉线用上次读数；Ok 但本次没读数也用 last
        let mixed = [
            status("live", BatteryState::Ok, Some(90), None, false),
            status("sleep", BatteryState::Sleep, None, Some(40), false),
            status("ok-last", BatteryState::Ok, None, Some(50), false),
            // 没有 last 的 absent/error 不参与
            status("absent", BatteryState::Absent, Some(10), None, false),
            status("error", BatteryState::Error, Some(10), None, false),
        ];
        // 90 + 40 + 50 = 180 / 3 = 60
        assert_eq!(average_level(&mixed), Some(60));
        assert_eq!(
            mixed.iter().filter_map(display_level).min(),
            Some(40),
            "min 语义保留为展示电量最小值"
        );

        // 越界值仍被夹到 0..100（旧 `clamp(0, 100)`）
        let high = [
            status("a", BatteryState::Ok, Some(200), None, false),
            status("b", BatteryState::Ok, Some(100), None, false),
        ];
        assert_eq!(average_level(&high), Some(100));
    }

    #[test]
    fn sample_alert_rules() {
        // 没有设备 → 示例设备，阈值 20 → 15
        assert_eq!(
            sample_alert(None, 20),
            AlertPayload::new("示例设备", 15, None)
        );
        // 第一台设备名优先
        assert_eq!(
            sample_alert(Some("VX01 鼠标"), 20),
            AlertPayload::new("VX01 鼠标", 15, None)
        );
        assert_eq!(sample_alert(Some("VX01"), 50).battery, 45);
        // 下限 5、上限 99
        assert_eq!(sample_alert(None, 5).battery, 5);
        assert_eq!(sample_alert(None, 2).battery, 5);
        assert_eq!(sample_alert(None, 120).battery, 99);
        assert_eq!(sample_alert(None, 20).color, None);
    }

    #[test]
    fn alert_payload_serializes_for_queue() {
        let payload = AlertPayload::new("VX01", 19, Some("red".to_string()));
        let value = payload.to_value();
        assert_eq!(value["device"], serde_json::json!("VX01"));
        assert_eq!(value["battery"], serde_json::json!(19));
        assert_eq!(value["color"], serde_json::json!("red"));
        assert_eq!(
            serde_json::from_value::<AlertPayload>(value).unwrap(),
            payload
        );
    }
}
