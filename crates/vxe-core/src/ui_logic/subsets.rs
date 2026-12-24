//! 可见子集的派生：过滤 `absent` 设备、保持持久化顺序。
//!
//! 设备页/总览页/预览小窗都会把「拔掉的设备」从卡片列表里去掉，但配置里的顺序
//! 仍要保留（拖拽写回用 `reorder_subset`）。这里给出与前端一致的两步：
//! 1. 按「显示设备」设置过滤（`all` 全留 / `connected` 只留 `is_device_present`）；
//! 2. 顺序沿用配置数组（持久化顺序），不做二次排序 —— 稳定、可预测。

use std::collections::HashMap;

use crate::ui_logic::card::is_device_present;
use crate::ui_logic::stats::DeviceStatus;

/// 「显示设备」两档（`settings.display_summary` / `display_devices`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DeviceDisplay {
    /// 含未连接。
    #[default]
    All,
    /// 只留真正接在本机上的。
    Connected,
}

impl DeviceDisplay {
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceDisplay::All => "all",
            DeviceDisplay::Connected => "connected",
        }
    }

    /// 配置/JSON 字符串 → 显示档位；未知值回到 `None`。
    #[allow(clippy::should_implement_trait)] // 返回 Option 的宽松解析，不是 FromStr
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "all" => Some(DeviceDisplay::All),
            "connected" => Some(DeviceDisplay::Connected),
            _ => None,
        }
    }

    /// TS `mode === 'all'`。
    pub fn includes_absent(self) -> bool {
        matches!(self, DeviceDisplay::All)
    }
}

/// 按「设备显示」设置过滤状态列表。
#[cfg(test)]
pub fn filter_statuses_by_display(
    statuses: &[DeviceStatus],
    mode: DeviceDisplay,
) -> Vec<DeviceStatus> {
    if mode.includes_absent() {
        return statuses.to_vec();
    }
    let mut out = Vec::with_capacity(statuses.len());
    for status in statuses {
        if is_device_present(Some(status)) {
            out.push(status.clone());
        }
    }
    out
}

/// 同上，按设备列表过滤：`status_by_id` 查不到状态时按在线处理。
pub fn filter_devices_by_display<T, F>(
    devices: &[T],
    id_of: F,
    status_by_id: &HashMap<String, DeviceStatus>,
    mode: DeviceDisplay,
) -> Vec<T>
where
    T: Clone,
    F: Fn(&T) -> &str,
{
    if mode.includes_absent() {
        return devices.to_vec();
    }
    let mut out = Vec::with_capacity(devices.len());
    for device in devices {
        if is_device_present(status_by_id.get(id_of(device))) {
            out.push(device.clone());
        }
    }
    out
}

/// 照片卡片/总览的可见设备 id，顺序沿用配置数组（持久化顺序）。
///
/// 卡片按 id 去找状态与图片，所以这里只回传 id，调用方再按 id 取实体。
#[cfg(test)]
pub fn photo_card_ids(
    config_ids: &[String],
    status_by_id: &HashMap<String, DeviceStatus>,
    mode: DeviceDisplay,
) -> Vec<String> {
    filter_devices_by_display(config_ids, String::as_str, status_by_id, mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_logic::stats::BatteryState;

    fn status(id: &str, state: BatteryState) -> DeviceStatus {
        DeviceStatus {
            id: id.to_owned(),
            state: Some(state),
            ..DeviceStatus::default()
        }
    }

    fn status_map(entries: &[(&str, BatteryState)]) -> HashMap<String, DeviceStatus> {
        entries
            .iter()
            .map(|(id, state)| ((*id).to_owned(), status(id, *state)))
            .collect()
    }

    fn config_ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn filter_statuses_table() {
        let statuses = vec![
            status("a", BatteryState::Ok),
            status("b", BatteryState::Absent),
            status("c", BatteryState::Sleep),
            status("d", BatteryState::Error),
            DeviceStatus {
                id: "e".to_owned(),
                state: None,
                ..DeviceStatus::default()
            },
        ];
        let all: Vec<String> = filter_statuses_by_display(&statuses, DeviceDisplay::All)
            .into_iter()
            .map(|status| status.id)
            .collect();
        assert_eq!(all, ["a", "b", "c", "d", "e"]);

        let connected: Vec<String> =
            filter_statuses_by_display(&statuses, DeviceDisplay::Connected)
                .into_iter()
                .map(|status| status.id)
                .collect();
        assert_eq!(connected, ["a", "c", "d", "e"]);

        assert!(filter_statuses_by_display(&[], DeviceDisplay::Connected).is_empty());
    }

    #[test]
    fn filter_devices_keeps_persisted_order() {
        let ids = config_ids(&["mouse", "keyboard", "gamepad", "headset"]);
        let map = status_map(&[
            ("mouse", BatteryState::Ok),
            ("keyboard", BatteryState::Absent),
            ("gamepad", BatteryState::Error),
            // headset 没有状态 → 按在线保留
        ]);
        assert_eq!(
            filter_devices_by_display(&ids, String::as_str, &map, DeviceDisplay::All),
            ids
        );
        assert_eq!(
            filter_devices_by_display(&ids, String::as_str, &map, DeviceDisplay::Connected),
            config_ids(&["mouse", "gamepad", "headset"])
        );
    }

    #[test]
    fn photo_card_ids_table() {
        let ids = config_ids(&["a", "b", "c", "d"]);
        let map = status_map(&[
            ("a", BatteryState::Sleep),
            ("b", BatteryState::Absent),
            ("c", BatteryState::Ok),
            ("d", BatteryState::Absent),
        ]);
        assert_eq!(
            photo_card_ids(&ids, &map, DeviceDisplay::Connected),
            config_ids(&["a", "c"]),
            "休眠保留、absent 排除"
        );
        assert_eq!(
            photo_card_ids(&ids, &map, DeviceDisplay::All),
            config_ids(&["a", "b", "c", "d"]),
            "all 保留全部并维持配置顺序"
        );
        // 空配置
        assert!(photo_card_ids(&[], &map, DeviceDisplay::Connected).is_empty());
        // 状态表为空 → 全部保留（首帧不闪空）
        assert_eq!(
            photo_card_ids(&ids, &HashMap::new(), DeviceDisplay::Connected),
            ids
        );
    }

    #[test]
    fn display_mode_round_trip() {
        for mode in [DeviceDisplay::All, DeviceDisplay::Connected] {
            assert_eq!(DeviceDisplay::from_str(mode.as_str()), Some(mode));
        }
        assert_eq!(DeviceDisplay::from_str("none"), None);
        assert_eq!(DeviceDisplay::default(), DeviceDisplay::All);
        assert!(DeviceDisplay::All.includes_absent());
        assert!(!DeviceDisplay::Connected.includes_absent());
    }

    #[test]
    fn photo_cards_follow_reorder() {
        use crate::ui_logic::order::reorder_subset;
        // 完整配置 [a,b,c,d]，可见 [a,c]（b、d 拔掉）；把 c 拖到 a 前面
        let ids = config_ids(&["a", "b", "c", "d"]);
        let map = status_map(&[
            ("a", BatteryState::Ok),
            ("c", BatteryState::Ok),
            ("b", BatteryState::Absent),
            ("d", BatteryState::Absent),
        ]);
        let visible = photo_card_ids(&ids, &map, DeviceDisplay::Connected);
        assert_eq!(visible, config_ids(&["a", "c"]));

        let reordered = reorder_subset(&visible, &["c", "a"]);
        assert_eq!(reordered, config_ids(&["c", "a"]));

        // 写回完整列表后隐藏项仍在原槽位
        let merged = reorder_subset(&ids, &["c", "a"]);
        assert_eq!(merged, config_ids(&["c", "b", "a", "d"]));
        // 可见子集顺序也跟着变
        assert_eq!(
            photo_card_ids(&merged, &map, DeviceDisplay::Connected),
            config_ids(&["c", "a"])
        );
    }
}
