//! 任务栏电量效果的纯逻辑：配置枚举、显示设备选择/排序、悬停文案与提醒降级。

use std::collections::HashMap;

use crate::battery::{BatteryState, DeviceStatus};
use crate::config::{Store, band_colors_from_value};
use crate::refresh_policy::display_level;
use crate::ui_logic::{BandColors, effective_band_colors};

/// 托盘-任务栏三档：哪一组下属设置生效。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TaskbarMode {
    Tray,
    Taskbar,
    #[default]
    Both,
}

impl TaskbarMode {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "tray" => Self::Tray,
            "taskbar" => Self::Taskbar,
            _ => Self::Both,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tray => "tray",
            Self::Taskbar => "taskbar",
            Self::Both => "both",
        }
    }
}

/// 任务栏电量外观：数值 / 填充 / 环形。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TaskbarStyle {
    #[default]
    Value,
    Fill,
    Ring,
}

impl TaskbarStyle {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "fill" => Self::Fill,
            "ring" => Self::Ring,
            _ => Self::Value,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::Fill => "fill",
            Self::Ring => "ring",
        }
    }
}

/// 任务栏电量配色：彩色（电量状态色）/ 纯白 / 纯黑。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TaskbarColor {
    #[default]
    Color,
    White,
    Black,
}

impl TaskbarColor {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "white" => Self::White,
            "black" => Self::Black,
            _ => Self::Color,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Color => "color",
            Self::White => "white",
            Self::Black => "black",
        }
    }

    /// 纯白/纯黑的固定主色；彩色返回 `None`（按电量状态着色）。
    #[must_use]
    pub fn fixed_rgb(self) -> Option<[u8; 3]> {
        match self {
            Self::Color => None,
            Self::White => Some([255, 255, 255]),
            Self::Black => Some([0, 0, 0]),
        }
    }
}

/// 任务栏显示设备：全部在线设备 / 自选设备。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TaskbarDeviceMode {
    #[default]
    All,
    Selected,
}

impl TaskbarDeviceMode {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "selected" => Self::Selected,
            _ => Self::All,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Selected => "selected",
        }
    }
}

/// 托盘图标隐藏（`tray_taskbar_mode = taskbar`）时托盘闪烁不可用，
/// 提醒方式按弹窗处理；已保存的 `alert_mode` 不改写，只在读生效值时换算。
#[must_use]
pub fn effective_alert_mode(alert_mode: &str, tray_taskbar_mode: &str) -> &'static str {
    if TaskbarMode::parse(tray_taskbar_mode) == TaskbarMode::Taskbar {
        return "popup";
    }
    match alert_mode {
        "tray" => "tray",
        "both" => "both",
        _ => "popup",
    }
}

/// 任务栏上的一台设备（图标 + 电量 + 连接方式）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TaskbarItem {
    pub id: String,
    pub label: String,
    /// 设备图标种类名（`mouse` / `keyboard` / `headset` / `earbuds` / `gamepad`，空 = 鼠标）。
    pub icon: String,
    /// 展示电量：实时优先，休眠/掉线退回上次读数；`None` = 没有读数。
    pub level: Option<u8>,
    pub charging: bool,
    pub link: String,
    /// 该设备生效的三档颜色（设备覆盖 → 全局 `band_colors` → 出厂绿/蓝/红）。
    pub colors: BandColors,
}

/// 重绘去抖键：样式 / 颜色 / 阈值 / DPI / 内容 / 空态任一变化才需要重绘。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TaskbarEffectKey {
    pub style: TaskbarStyle,
    pub color: TaskbarColor,
    /// 电量档位阈值（good/warn）；改阈值会改变彩色档位，必须触发重绘。
    pub good: u8,
    pub warn: u8,
    /// DPI 百分比（96 DPI = 100）。
    pub scale_percent: u32,
    pub items: Vec<TaskbarItem>,
    /// 全部设备且无在线设备 → 显示「暂无在线设备」空态。
    pub empty: bool,
    /// 用户拖动偏移（逻辑 px，相对默认贴托盘位置）。
    pub offset: i32,
}

fn online(status: &DeviceStatus) -> bool {
    matches!(status.state, BatteryState::Ok | BatteryState::Sleep)
}

fn item_of(status: &DeviceStatus, global: &BandColors) -> TaskbarItem {
    let device = band_colors_from_value(Some(&status.colors));
    TaskbarItem {
        id: status.id.clone(),
        label: status.label.clone(),
        icon: status.icon.clone(),
        level: display_level(status),
        charging: status.charging,
        link: status.link.clone(),
        colors: effective_band_colors(global, &device),
    }
}

/// 当前设置下任务栏效果要显示的设备。
///
/// - 全部设备：在线设备按展示电量从低到高；无读数排后，同电量保持配置顺序。
/// - 自选设备：严格按 `taskbar_selected` 顺序，过滤不在线/不存在的 id；
///   结果为空表示不显示（不回落全部）。全部设备模式结果为空 = 空态。
#[must_use]
pub fn effect_items(store: &Store, statuses: &[DeviceStatus]) -> Vec<TaskbarItem> {
    let global = store.band_colors();
    match TaskbarDeviceMode::parse(store.taskbar_device_mode()) {
        TaskbarDeviceMode::All => {
            let mut items: Vec<TaskbarItem> = statuses
                .iter()
                .filter(|status| online(status))
                .map(|status| item_of(status, &global))
                .collect();
            items.sort_by_key(|item| match item.level {
                Some(level) => (0u8, level),
                None => (1u8, 0u8),
            });
            items
        }
        TaskbarDeviceMode::Selected => {
            let by_id: HashMap<&str, &DeviceStatus> = statuses
                .iter()
                .filter(|status| online(status))
                .map(|status| (status.id.as_str(), status))
                .collect();
            store
                .taskbar_selected()
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).map(|status| item_of(status, &global)))
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;
    use crate::ui_logic::ColorKey;

    fn store_with(raw: serde_json::Value) -> (PathBuf, Store) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vxe-taskbar-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(&path, raw.to_string()).unwrap();
        let store = Store::load_at(&path);
        (path, store)
    }

    fn status(
        id: &str,
        state: BatteryState,
        level: Option<u8>,
        last: Option<u8>,
        charging: bool,
    ) -> DeviceStatus {
        DeviceStatus {
            id: id.to_owned(),
            label: format!("设备{id}"),
            vid: String::new(),
            pid: String::new(),
            state,
            level,
            charging,
            link: "2.4G".to_owned(),
            color: String::new(),
            colors: Default::default(),
            profile: String::new(),
            icon: if id == "k" {
                "keyboard".to_owned()
            } else {
                String::new()
            },
            last,
            channels: Vec::new(),
        }
    }

    #[test]
    fn enums_round_trip_and_fall_back_on_dirty_values() {
        for (raw, mode) in [
            ("both", TaskbarMode::Both),
            ("tray", TaskbarMode::Tray),
            ("taskbar", TaskbarMode::Taskbar),
            ("TRAY", TaskbarMode::Both),
            ("", TaskbarMode::Both),
        ] {
            assert_eq!(TaskbarMode::parse(raw), mode, "{raw}");
        }
        for mode in [TaskbarMode::Both, TaskbarMode::Tray, TaskbarMode::Taskbar] {
            assert_eq!(TaskbarMode::parse(mode.as_str()), mode);
        }
        for (raw, style) in [
            ("value", TaskbarStyle::Value),
            ("fill", TaskbarStyle::Fill),
            ("ring", TaskbarStyle::Ring),
            ("sparkle", TaskbarStyle::Value),
        ] {
            assert_eq!(TaskbarStyle::parse(raw), style, "{raw}");
        }
        for style in [TaskbarStyle::Value, TaskbarStyle::Fill, TaskbarStyle::Ring] {
            assert_eq!(TaskbarStyle::parse(style.as_str()), style);
        }
        for (raw, color) in [
            ("color", TaskbarColor::Color),
            ("white", TaskbarColor::White),
            ("black", TaskbarColor::Black),
            ("WHITE", TaskbarColor::Color),
            ("", TaskbarColor::Color),
        ] {
            assert_eq!(TaskbarColor::parse(raw), color, "{raw}");
        }
        for color in [TaskbarColor::Color, TaskbarColor::White, TaskbarColor::Black] {
            assert_eq!(TaskbarColor::parse(color.as_str()), color);
        }
        assert_eq!(TaskbarColor::Color.fixed_rgb(), None);
        assert_eq!(TaskbarColor::White.fixed_rgb(), Some([255, 255, 255]));
        assert_eq!(TaskbarColor::Black.fixed_rgb(), Some([0, 0, 0]));
        for (raw, mode) in [
            ("all", TaskbarDeviceMode::All),
            ("selected", TaskbarDeviceMode::Selected),
            ("SELECTED", TaskbarDeviceMode::All),
        ] {
            assert_eq!(TaskbarDeviceMode::parse(raw), mode, "{raw}");
        }
        for mode in [TaskbarDeviceMode::All, TaskbarDeviceMode::Selected] {
            assert_eq!(TaskbarDeviceMode::parse(mode.as_str()), mode);
        }
    }

    #[test]
    fn effective_alert_mode_forces_popup_when_tray_is_hidden() {
        for alert in ["popup", "tray", "both", "junk"] {
            assert_eq!(effective_alert_mode(alert, "taskbar"), "popup", "{alert}");
        }
        assert_eq!(effective_alert_mode("tray", "both"), "tray");
        assert_eq!(effective_alert_mode("both", "tray"), "both");
        assert_eq!(effective_alert_mode("popup", "both"), "popup");
        assert_eq!(effective_alert_mode("junk", "both"), "popup");
        assert_eq!(effective_alert_mode("tray", "junk"), "tray");
    }

    #[test]
    fn effect_items_all_sorts_online_by_display_level() {
        let (path, store) = store_with(json!({"taskbar_device_mode": "all"}));
        let statuses = [
            status("a", BatteryState::Ok, Some(50), None, false),
            status("sleep", BatteryState::Sleep, None, Some(30), true),
            status("k", BatteryState::Ok, Some(10), None, false),
            status("absent", BatteryState::Absent, None, Some(5), false),
            status("error", BatteryState::Error, Some(1), None, false),
            status("none", BatteryState::Ok, None, None, false),
            status("tie", BatteryState::Ok, Some(50), None, false),
        ];
        let items = effect_items(&store, &statuses);
        let ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["k", "sleep", "a", "tie", "none"]);
        let sleep = &items[1];
        assert_eq!(sleep.level, Some(30), "休眠退回上次读数");
        assert!(sleep.charging);
        assert_eq!(items[0].icon, "keyboard");
        assert_eq!(items[2].label, "设备a");
        assert_eq!(items[2].link, "2.4G");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn effect_items_carry_effective_device_colors() {
        let (path, store) = store_with(json!({
            "taskbar_device_mode": "all",
            "band_colors": {"low": "cyan"}
        }));
        let mut a = status("a", BatteryState::Ok, Some(50), None, false);
        a.colors = json!({"mid": "amber"}).as_object().cloned().unwrap();
        let b = status("b", BatteryState::Ok, Some(10), None, false);
        let items = effect_items(&store, &[a, b]);
        let find = |id: &str| items.iter().find(|item| item.id == id).unwrap();
        assert_eq!(find("a").colors.mid, Some(ColorKey::Amber), "设备覆盖优先");
        assert_eq!(find("a").colors.good, Some(ColorKey::Green), "未覆盖回落出厂");
        assert_eq!(find("b").colors.low, Some(ColorKey::Cyan), "全局 band_colors 生效");
        assert_eq!(find("b").colors.mid, Some(ColorKey::Blue), "全局未配回落出厂");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn effect_items_selected_keeps_order_filters_and_does_not_fall_back() {
        let (path, store) = store_with(json!({
            "taskbar_device_mode": "selected",
            "taskbar_selected": ["b", "missing", "offline", "a", "sleep"]
        }));
        let statuses = [
            status("a", BatteryState::Ok, Some(50), None, false),
            status("b", BatteryState::Ok, Some(80), None, false),
            status("sleep", BatteryState::Sleep, None, Some(30), false),
            status("offline", BatteryState::Absent, None, Some(40), false),
        ];
        let items = effect_items(&store, &statuses);
        let ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["b", "a", "sleep"]);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();

        let (empty_path, empty_store) = store_with(json!({
            "taskbar_device_mode": "selected",
            "taskbar_selected": []
        }));
        assert!(effect_items(&empty_store, &statuses).is_empty());
        fs::remove_dir_all(empty_path.parent().unwrap()).unwrap();

        let (none_path, none_store) = store_with(json!({
            "taskbar_device_mode": "selected",
            "taskbar_selected": ["offline"]
        }));
        assert!(effect_items(&none_store, &statuses).is_empty());
        fs::remove_dir_all(none_path.parent().unwrap()).unwrap();
    }

    #[test]
    fn effect_key_changes_when_color_thresholds_change() {
        let base = TaskbarEffectKey {
            style: TaskbarStyle::Fill,
            color: TaskbarColor::Color,
            good: 80,
            warn: 20,
            scale_percent: 100,
            items: Vec::new(),
            empty: true,
            offset: 0,
        };
        let mut shifted_good = base.clone();
        shifted_good.good = 70;
        assert_ne!(base, shifted_good, "good 阈值变化必须让去抖键失效");
        let mut shifted_warn = base.clone();
        shifted_warn.warn = 10;
        assert_ne!(base, shifted_warn, "warn 阈值变化必须让去抖键失效");
    }
}
