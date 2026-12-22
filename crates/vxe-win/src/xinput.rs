//! XInput 手柄电量（Xbox 手柄等）。
//!
//! XInput 的 `XInputGetBatteryInformation` 只给 4 档（空/低/中/满），
//! 按 GearPower 惯例映射为 5/20/50/100。手柄无名字，按槽位命名。

use windows::Win32::UI::Input::XboxController::{
    BATTERY_DEVTYPE, XINPUT_BATTERY_INFORMATION, XINPUT_STATE, XInputGetBatteryInformation,
    XInputGetState,
};

pub const PROFILE_ID: &str = "xinput";
pub const LINK: &str = "手柄";
pub const LABEL: &str = "XInput 手柄电量";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadDevice {
    pub index: u32,
    pub label: String,
    pub level: u8,
}

fn level_of(raw: u32) -> Option<u8> {
    // BATTERY_LEVEL_* 是 i32 枚举；0..3 = 空/低/中/满
    match raw {
        0 => Some(5),   // EMPTY
        1 => Some(20),  // LOW
        2 => Some(50),  // MEDIUM
        3 => Some(100), // FULL
        _ => None,
    }
}

/// 四个 XInput 槽位里在线且读到电量的手柄。
pub fn read_all() -> Vec<PadDevice> {
    let mut out = Vec::new();
    for index in 0..4u32 {
        let Some(level) = read_level(index) else {
            continue;
        };
        out.push(PadDevice {
            index,
            label: format!("Xbox 手柄 {}", index + 1),
            level,
        });
    }
    out
}

/// 是否有任意 XInput 槽位在线（接收器空插、手柄关机时返回 false）。
fn any_online() -> bool {
    (0..4u32).any(|index| unsafe {
        let mut state = XINPUT_STATE::default();
        XInputGetState(index, &mut state) == 0
    })
}

/// 手柄当前的连接方式由设备配置决定：手柄离线时按无线处理；
/// 在线时优先有线，其次无线接收器（2.4G），再判断蓝牙。
pub fn connection_link(dev: &vxe_core::battery::DeviceSpec) -> &'static str {
    if !any_online() {
        return "无线";
    }
    let wired_vid = dev.wired_vid.trim();
    let wired_pid = dev.wired_pid.trim();
    if !wired_vid.is_empty()
        && if wired_pid.is_empty() {
            crate::hid::present_usb_vendor(wired_vid)
        } else {
            crate::hid::present_usb_device(wired_vid, wired_pid)
        }
    {
        return "有线";
    }
    let wireless_vid = dev.wireless_vid.trim();
    let wireless_pid = dev.wireless_pid.trim();
    if !wireless_vid.is_empty()
        && if wireless_pid.is_empty() {
            crate::hid::present_usb_vendor(wireless_vid)
        } else {
            crate::hid::present_usb_device(wireless_vid, wireless_pid)
        }
    {
        return "2.4G";
    }
    let needles: Vec<&str> = dev
        .bt_match
        .split(',')
        .map(str::trim)
        .filter(|needle| !needle.is_empty())
        .collect();
    if !needles.is_empty() && crate::hid::present_bluetooth_name_contains(&needles) {
        return "蓝牙";
    }
    "无线"
}

/// 单槽位电量；手柄不在线或电量未知返回 `None`。
pub fn read_level(index: u32) -> Option<u8> {
    if index > 3 {
        return None;
    }
    unsafe {
        let mut state = XINPUT_STATE::default();
        // 返回 Win32 错误码：0 = 成功（手柄在线）
        if XInputGetState(index, &mut state) != 0 {
            return None;
        }
        let mut info = XINPUT_BATTERY_INFORMATION::default();
        // devType 0 = BATTERY_DEVTYPE（手柄）
        if XInputGetBatteryInformation(index, BATTERY_DEVTYPE(0), &mut info) != 0 {
            return None;
        }
        // 档位 0..3 = 空/低/中/满；255（UNKNOWN）等落 None。
        level_of(info.BatteryLevel.0 as u32)
    }
}

/// 诊断用：只用 XInput API 查询目标槽位，记录返回码与档位。
pub fn diagnose_target(index: u32) -> crate::diag::TargetProbe {
    use crate::diag::TargetProbe;
    if index > 3 {
        return TargetProbe::offline(format!("XInput 槽位 {index} 超出 0..3（配置槽位无效/手柄已移除）"));
    }
    unsafe {
        let mut state = XINPUT_STATE::default();
        let code = XInputGetState(index, &mut state);
        if code != 0 {
            return TargetProbe::offline(format!(
                "XInputGetState({index}) 返回错误码 {code}（槽位未连接/离线）"
            ));
        }
        let mut info = XINPUT_BATTERY_INFORMATION::default();
        let battery_code = XInputGetBatteryInformation(index, BATTERY_DEVTYPE(0), &mut info);
        if battery_code != 0 {
            return TargetProbe::present(
                Err(format!(
                    "XInputGetBatteryInformation({index}) 返回错误码 {battery_code}"
                )),
                "槽位在线，但 XInput 电池信息 API 失败",
            );
        }
        let raw = info.BatteryLevel.0 as u32;
        match level_of(raw) {
            Some(level) => TargetProbe::present(
                Ok(Some((level, false))),
                format!("XInput API 返回档位原始值 {raw} → {level}%"),
            ),
            None => TargetProbe::present(
                Ok(None),
                format!("XInput 槽位在线，但电量档位为未知原始值 {raw}"),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PROFILE_ID, level_of};

    #[test]
    fn battery_levels_map_to_gear_power_steps() {
        assert_eq!(level_of(0), Some(5));
        assert_eq!(level_of(1), Some(20));
        assert_eq!(level_of(2), Some(50));
        assert_eq!(level_of(3), Some(100));
        // BATTERY_LEVEL_UNKNOWN / 越界值都不报电量。
        assert_eq!(level_of(4), None);
        assert_eq!(level_of(255), None);
    }

    #[test]
    fn profile_id_matches_the_core_constant_contract() {
        // passive/refresh 按 profile id 分流；改值必须同步 vxe-core 的调用方。
        assert_eq!(PROFILE_ID, "xinput");
    }
}
