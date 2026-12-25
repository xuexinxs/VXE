//! 电池读取的纯逻辑层：设备描述、状态类型与结果描述。
//!
//! 这里只放不碰 Win32 的纯逻辑；真正读 HID / 蓝牙 / 手柄的代码在 `vxe-win`。

pub mod decode;
pub mod models;
pub mod profiles;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// 蓝牙音频的协议 id（与 `bt::PROFILE_ID` 同值，Win32 侧模块保留自己的常量）。
pub const AUDIO_PROFILE_ID: &str = "bt-audio";
/// 蓝牙连接方式的显示名（与 `bt::LINK` 同值）。
pub const AUDIO_LINK: &str = "蓝牙";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BatteryState {
    Ok,
    Sleep,
    Absent,
    #[default]
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DeviceSpec {
    pub id: String,
    pub key: String,
    pub label: String,
    pub vid: String,
    pub pid: String,
    /// 有线连接时的 VID；空 = 与 `vid` 相同。
    pub wired_vid: String,
    pub wired_pid: String,
    /// 通过设备名称识别有线接入（用于没有固定 VID/PID 的 USB 音频设备）。
    pub wired_match: String,
    /// 无线接收器的 VID/PID（用于没有固定 HID 身份的 XInput 等设备识别 2.4G）。
    pub wireless_vid: String,
    pub wireless_pid: String,
    /// 蓝牙连接时匹配的 PnP 设备名称关键词，多个关键词用逗号分隔。
    pub bt_match: String,
    pub profile: String,
    pub link: String,
    pub bt_addr: String,
    pub color: String,
    pub colors: Map<String, Value>,
    pub icon: String,
    /// 型号目录 id（身份）；空 = 旧配置/未识别。
    pub model: String,
    /// 接收器/设备实例键（同 VID:PID 的两颗接收器靠它分开）。
    pub instance: String,
}

impl DeviceSpec {
    pub fn from_json(value: &Value) -> Self {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let id = text("id");
        let key = text("key");
        let colors = value
            .get("colors")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let vid = text("vid");
        let is_wgi_channel = |value: &str| {
            value
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("wgi:"))
        };
        // WGI 通道由 id/key 槽位识别：旧配置里残留或误选的 HID profile 不得把它带回 HID 分支。
        let wgi_channel = is_wgi_channel(&id) || is_wgi_channel(&key);
        // XInput 只由伪 VID 识别：旧配置里残留或误选的 HID profile 不得把它带回 HID 分支。
        let profile = if wgi_channel {
            "wgi".to_string()
        } else if vid.eq_ignore_ascii_case("XINPUT") {
            "xinput".to_string()
        } else {
            text("profile")
        };
        Self {
            id: if id.is_empty() { key.clone() } else { id },
            key,
            label: text("label"),
            vid,
            pid: text("pid"),
            wired_vid: text("wired_vid"),
            wired_pid: text("wired_pid"),
            wired_match: text("wired_match"),
            wireless_vid: text("wireless_vid"),
            wireless_pid: text("wireless_pid"),
            bt_match: text("bt_match"),
            profile,
            link: if text("link").is_empty() {
                "2.4G".to_string()
            } else {
                text("link")
            },
            bt_addr: text("bt_addr"),
            color: if text("color").is_empty() {
                "blue".to_string()
            } else {
                text("color")
            },
            colors,
            icon: text("icon"),
            model: text("model"),
            instance: text("instance"),
        }
    }
}

/// 一路电量明细（TWS 的左耳 / 右耳 / 充电盒）。
///
/// 主 `level` 仍是聚合值（左右耳取小），托盘图标与低电量告警只看它；
/// 这一组只给详情面板用，所以加字段不影响任何现有消费方。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ChannelLevel {
    /// 明细标签，如「左耳」「右耳」「充电盒」。
    pub label: String,
    pub level: u8,
    pub charging: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceStatus {
    pub id: String,
    pub label: String,
    pub vid: String,
    pub pid: String,
    pub state: BatteryState,
    pub level: Option<u8>,
    pub charging: bool,
    pub link: String,
    pub color: String,
    pub colors: Map<String, Value>,
    pub profile: String,
    pub icon: String,
    pub last: Option<u8>,
    /// 多路电量明细；单路设备为空。
    #[serde(default)]
    pub channels: Vec<ChannelLevel>,
}

#[derive(Debug, Clone, Default)]
pub struct ReadResult {
    pub state: BatteryState,
    pub level: Option<u8>,
    pub charging: bool,
}

pub fn is_audio(dev: &DeviceSpec) -> bool {
    dev.profile.eq_ignore_ascii_case(AUDIO_PROFILE_ID)
        // 旧配置没有写 profile，只有 link=蓝牙；仍按经典蓝牙音频处理。
        || (dev.profile.trim().is_empty() && dev.link == AUDIO_LINK)
}

pub fn describe(result: &ReadResult) -> (bool, String) {
    match (result.state, result.level) {
        (BatteryState::Ok, Some(level)) => {
            let extra = if result.charging {
                "（充电中）"
            } else {
                ""
            };
            (true, format!("读取成功 · 电量 {level}%{extra}"))
        }
        (BatteryState::Sleep, _) => (false, "休眠".to_string()),
        (BatteryState::Absent, _) => (
            false,
            "没读到该设备的电量（蓝牙耳机要先配对并连上）".to_string(),
        ),
        (BatteryState::Error, _) => (false, "读取失败".to_string()),
        _ => (false, "未识别".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn device_spec_from_json_defaults_and_fallbacks() {
        let spec = DeviceSpec::from_json(&json!({
            "key": " K1 ",
            "label": " 鼠标 ",
            "vid": "373B",
            "colors": {"low": "red"}
        }));
        assert_eq!(spec.id, "K1", "id 缺失时回落到 key，且去空白");
        assert_eq!(spec.label, "鼠标");
        assert_eq!(spec.link, "2.4G");
        assert_eq!(spec.color, "blue");
        assert_eq!(spec.colors["low"], json!("red"));
        assert!(spec.profile.is_empty());
        assert!(spec.instance.is_empty());
    }

    #[test]
    fn device_spec_from_json_prefers_explicit_id_and_keeps_fields() {
        let spec = DeviceSpec::from_json(&json!({
            "id": "d1",
            "key": "K1",
            "link": "蓝牙",
            "color": "red",
            "bt_addr": "AA:BB:CC:DD:EE:FF",
            "model": "atk-a9-air",
            "instance": "inst-1"
        }));
        assert_eq!(spec.id, "d1");
        assert_eq!(spec.key, "K1");
        assert_eq!(spec.link, "蓝牙");
        assert_eq!(spec.color, "red");
        assert_eq!(spec.bt_addr, "AA:BB:CC:DD:EE:FF");
        assert_eq!(spec.model, "atk-a9-air");
        assert_eq!(spec.instance, "inst-1");
    }

    #[test]
    fn device_spec_from_json_reads_connection_fields() {
        // 北通 鲲鹏 40 的连接字段示例：有线 20DD:5127 / 2.4G 20BC:5127 / 蓝牙名称关键词。
        let spec = DeviceSpec::from_json(&json!({
            "id": "kp40",
            "label": "北通 鲲鹏 40 手柄",
            "vid": "XINPUT",
            "pid": "0",
            "link": "手柄",
            "wired_vid": "20DD",
            "wired_pid": "5127",
            "wireless_vid": "20BC",
            "wireless_pid": "5127",
            "bt_match": "Xbox Wireless Controller,鲲鹏 40"
        }));
        assert_eq!(spec.profile, "xinput");
        assert_eq!(spec.wired_vid, "20DD");
        assert_eq!(spec.wired_pid, "5127");
        assert_eq!(spec.wireless_vid, "20BC");
        assert_eq!(spec.wireless_pid, "5127");
        assert_eq!(spec.bt_match, "Xbox Wireless Controller,鲲鹏 40");
        let l8 = DeviceSpec::from_json(&json!({
            "id": "l8",
            "vid": "369B",
            "pid": "0054",
            "wired_pid": "0053",
            "profile": "iton-l8-air",
            "wired_match": "L8 Air"
        }));
        assert_eq!(l8.wired_pid, "0053");
        assert_eq!(l8.wired_match, "L8 Air");
        assert!(l8.wired_vid.is_empty());
    }

    #[test]
    fn xinput_vid_overrides_stale_hid_profile() {
        let spec = DeviceSpec::from_json(&json!({
            "id": "xinput0",
            "vid": "XINPUT",
            "pid": "0",
            "profile": "flydigi-vader4",
            "link": "手柄"
        }));
        assert_eq!(spec.profile, "xinput");
        let lowercase = DeviceSpec::from_json(&json!({
            "id": "xinput1",
            "vid": "xinput",
            "pid": "1"
        }));
        assert_eq!(lowercase.profile, "xinput");
        let hid = DeviceSpec::from_json(&json!({
            "vid": "04B4",
            "pid": "2412",
            "profile": "flydigi-vader4"
        }));
        assert_eq!(hid.profile, "flydigi-vader4");
    }

    #[test]
    fn device_spec_from_json_wgi_channel_overrides_stale_hid_profile() {
        let spec = DeviceSpec::from_json(&json!({
            "id": "wgi:0",
            "key": "wgi:0",
            "vid": "",
            "pid": "0",
            "profile": "eightbitdo-passive",
            "model": "eightbitdo-ultimate-24g",
            "link": "2.4G"
        }));
        assert_eq!(spec.profile, "wgi");
        assert_eq!(spec.pid, "0", "槽位 pid 必须保留");
        assert_eq!(spec.model, "eightbitdo-ultimate-24g");
        assert_eq!(spec.link, "2.4G");

        // 只有 key 带槽位、大小写混杂或带首尾空白时也必须归一。
        let key_only = DeviceSpec::from_json(&json!({
            "key": " WGI:1 ",
            "pid": "1",
            "profile": "eightbitdo-passive"
        }));
        assert_eq!(key_only.id, "WGI:1");
        assert_eq!(key_only.key, "WGI:1");
        assert_eq!(key_only.profile, "wgi");
        assert_eq!(key_only.pid, "1");

        // 非 wgi: 槽位不得被误改，原 profile 保留。
        let hid = DeviceSpec::from_json(&json!({
            "id": "hid-0",
            "key": "wgi-other",
            "vid": "34D2",
            "pid": "0010",
            "profile": "eightbitdo-passive"
        }));
        assert_eq!(hid.profile, "eightbitdo-passive");
        let no_colon = DeviceSpec::from_json(&json!({
            "id": "wgi0",
            "profile": "eightbitdo-passive"
        }));
        assert_eq!(no_colon.profile, "eightbitdo-passive");
    }

    #[test]
    fn is_audio_matches_audio_profile_or_legacy_link() {
        let mut spec = DeviceSpec::default();
        assert!(!is_audio(&spec));
        spec.profile = "BT-AUDIO".to_string();
        assert!(is_audio(&spec), "协议 id 不区分大小写");
        spec.profile = "vxe-v3-nk".to_string();
        assert!(!is_audio(&spec));
        // 旧配置：profile 为空且 link=蓝牙 仍按经典蓝牙音频处理。
        spec.profile.clear();
        spec.link = AUDIO_LINK.to_string();
        assert!(is_audio(&spec));
        // 专用蓝牙通道 profile 即使 link=蓝牙 也不能被音频表截走。
        for profile in ["gatt", "bleadv", "rfcomm"] {
            spec.profile = profile.to_string();
            assert!(!is_audio(&spec), "{profile} 不应走经典蓝牙音频表");
        }
    }

    #[test]
    fn describe_covers_all_states() {
        let (ok, text) = describe(&ReadResult {
            state: BatteryState::Ok,
            level: Some(66),
            charging: true,
        });
        assert!(ok);
        assert_eq!(text, "读取成功 · 电量 66%（充电中）");

        for state in [
            BatteryState::Sleep,
            BatteryState::Absent,
            BatteryState::Error,
        ] {
            let (ok, text) = describe(&ReadResult {
                state,
                level: None,
                charging: false,
            });
            assert!(!ok);
            assert!(!text.is_empty());
        }
    }

    #[test]
    fn channels_round_trip_and_default_to_empty() {
        let status = DeviceStatus {
            id: "tws".into(),
            label: "AirPods".into(),
            vid: String::new(),
            pid: String::new(),
            state: BatteryState::Ok,
            level: Some(60),
            charging: false,
            link: "蓝牙".into(),
            color: "blue".into(),
            colors: Map::new(),
            profile: "bleadv".into(),
            icon: "earbuds".into(),
            last: None,
            channels: vec![
                ChannelLevel { label: "左耳".into(), level: 60, charging: false },
                ChannelLevel { label: "右耳".into(), level: 80, charging: false },
                ChannelLevel { label: "充电盒".into(), level: 100, charging: true },
            ],
        };
        let raw = serde_json::to_value(&status).unwrap();
        assert_eq!(raw["channels"][0]["label"], json!("左耳"));
        let back: DeviceStatus = serde_json::from_value(raw).unwrap();
        assert_eq!(back.channels, status.channels);

        // 旧配置/旧状态没有 channels 字段时回落为空，不影响单路设备。
        let legacy = json!({
            "id": "m1", "label": "鼠标", "vid": "373B", "pid": "10C9",
            "state": "ok", "level": 50, "charging": false, "link": "2.4G",
            "color": "blue", "colors": {}, "profile": "vxe-v3-nk",
            "icon": "mouse", "last": null
        });
        let back: DeviceStatus = serde_json::from_value(legacy).unwrap();
        assert!(back.channels.is_empty());
    }

    #[test]
    fn battery_state_and_status_serialize() {
        assert_eq!(serde_json::to_string(&BatteryState::Ok).unwrap(), "\"ok\"");
        assert_eq!(
            serde_json::to_string(&BatteryState::Absent).unwrap(),
            "\"absent\""
        );
        assert_eq!(BatteryState::default(), BatteryState::Error);

        let status = DeviceStatus {
            id: "d1".into(),
            label: "鼠标".into(),
            vid: "373B".into(),
            pid: "111F".into(),
            state: BatteryState::Sleep,
            level: None,
            charging: false,
            link: "2.4G".into(),
            color: "blue".into(),
            colors: Map::new(),
            profile: "vxe-v3-nk".into(),
            icon: "mouse".into(),
            last: Some(40),
            channels: Vec::new(),
        };
        let raw = serde_json::to_value(&status).unwrap();
        assert_eq!(raw["state"], json!("sleep"));
        assert_eq!(raw["level"], Value::Null);
        let back: DeviceStatus = serde_json::from_value(raw).unwrap();
        assert_eq!(back.state, BatteryState::Sleep);
        assert_eq!(back.last, Some(40));
    }
}
