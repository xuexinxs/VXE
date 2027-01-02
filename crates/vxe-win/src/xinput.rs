//! XInput 手柄电量（Xbox 手柄等）。
//!
//! XInput 的 `XInputGetBatteryInformation` 只给 4 档（空/低/中/满），
//! 按 GearPower 惯例映射为 5/20/50/100。手柄无名字，按槽位命名。

use std::sync::OnceLock;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Input::XboxController::{
    BATTERY_DEVTYPE, XINPUT_BATTERY_INFORMATION, XINPUT_STATE, XInputGetBatteryInformation,
    XInputGetState,
};
use windows::core::{PCSTR, w};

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

/// 飞智接收器与 LEADJOY 光剑 Saber Plus 由专用 HID 读取，跳过 XInput 重复卡。
pub fn should_skip_xinput_identity(vendor_id: u16, product_id: u16) -> bool {
    vendor_id == 0x37D7 || (vendor_id == 0x4131 && product_id == 0x3519)
}

/// XInputGetCapabilitiesEx（XInput1_4.dll 序号 108）返回的 32 字节结构中，
/// 偏移 20/22 为小端 VID/PID；失败安全返回 None。
pub(crate) fn ids_from_caps(caps: &[u8]) -> Option<(u16, u16)> {
    (caps.len() >= 24).then(|| {
        (
            u16::from_le_bytes([caps[20], caps[21]]),
            u16::from_le_bytes([caps[22], caps[23]]),
        )
    })
}

fn xinput_module() -> Option<HMODULE> {
    static MODULE: OnceLock<Option<usize>> = OnceLock::new();
    MODULE
        .get_or_init(|| unsafe {
            let name = w!("XInput1_4.dll");
            let handle = GetModuleHandleW(name).or_else(|_| LoadLibraryW(name)).ok()?;
            Some(handle.0 as usize)
        })
        .map(|raw| HMODULE(raw as *mut core::ffi::c_void))
}

type CapabilitiesEx = unsafe extern "system" fn(u32, u32, u32, *mut u8) -> u32;

fn capabilities_ex() -> Option<CapabilitiesEx> {
    static PROC: OnceLock<Option<CapabilitiesEx>> = OnceLock::new();
    *PROC.get_or_init(|| {
        let module = xinput_module()?;
        let proc = unsafe { GetProcAddress(module, PCSTR(108 as *const u8)) }?;
        Some(unsafe { std::mem::transmute(proc) })
    })
}

fn slot_identity(index: u32) -> Option<(u16, u16)> {
    let func = capabilities_ex()?;
    let mut caps = [0u8; 32];
    let code = unsafe { func(1, index, 0, caps.as_mut_ptr()) };
    (code == 0).then(|| ids_from_caps(&caps)).flatten()
}

/// 四个 XInput 槽位里在线且读到电量的手柄。
pub fn read_all() -> Vec<PadDevice> {
    let mut out = Vec::new();
    for index in 0..4u32 {
        if slot_identity(index)
            .is_some_and(|(vid, pid)| should_skip_xinput_identity(vid, pid))
        {
            continue;
        }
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
pub fn any_online() -> bool {
    active_slots() > 0
}

/// 当前在线的 XInput 槽位数量（0..=4）。
pub fn active_slots() -> usize {
    (0..4u32)
        .filter(|&index| unsafe {
        let mut state = XINPUT_STATE::default();
        XInputGetState(index, &mut state) == 0
    })
        .count()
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
    use super::{
        PROFILE_ID, ids_from_caps, level_of, should_skip_xinput_identity,
    };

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
    fn flydigi_and_leadjoy_xinput_slots_are_deduplicated() {
        assert!(should_skip_xinput_identity(0x37D7, 0x2401));
        assert!(should_skip_xinput_identity(0x37D7, 0x2501));
        assert!(should_skip_xinput_identity(0x4131, 0x3519));
        assert!(!should_skip_xinput_identity(0x4131, 0x3518));
        assert!(!should_skip_xinput_identity(0x045E, 0x0B13));
        let mut caps = [0u8; 32];
        caps[20..24].copy_from_slice(&[0xD7, 0x37, 0x01, 0x24]);
        assert_eq!(ids_from_caps(&caps), Some((0x37D7, 0x2401)));
        assert_eq!(ids_from_caps(&caps[..23]), None);
    }

    #[test]
    fn profile_id_matches_the_core_constant_contract() {
        // passive/refresh 按 profile id 分流；改值必须同步 vxe-core 的调用方。
        assert_eq!(PROFILE_ID, "xinput");
    }
}
