//! 罗技 Logitech HID++ 2.0 电量通道。
//!
//! 覆盖 Lightspeed / Bolt / Unifying 接收器与直连设备。HID++ 的请求内容依赖上一次
//! 应答（要先用根特性 `0x0000` 查到 `0x1004` 的特性索引），还要遍历接收器槽位，
//! 所以做成硬编码模块而不是塞进 profile JSON——只有这一家这么读，通用化收益低。
//!
//! 只读电量：只发查询帧，不改设备设置。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::hid::{enum_interface_paths, hidpp_exchange};
use crate::util::clean_device_label;
use vxe_core::library::DeviceKind;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::core::{GUID, PCWSTR};

pub const PROFILE_ID: &str = "hidpp";
pub const LINK: &str = "2.4G";
pub const LABEL: &str = "罗技 HID++ 电量";

/// HID++ 长报告 ID（20 字节）。
const LONG_REPORT_ID: u8 = 0x11;
/// 根特性的索引（特性发现入口）；特性 ID 恒为 0x0000，索引固定在 0。
const ROOT_FEATURE_INDEX: u8 = 0x00;
/// Unified Battery：功能 1 给百分比。
const FEATURE_UNIFIED_BATTERY: u16 = 0x1004;
/// Battery Level Status：旧固件的电量百分比特性。
const FEATURE_BATTERY_STATUS: u16 = 0x1000;
/// Battery Voltage and Status：只给电压，**不伪造百分比**。
const FEATURE_VOLTAGE_STATUS: u16 = 0x1001;
/// Device Information：fn0 返回 4 字节 unit ID（载荷 `[1..5]`）。
const FEATURE_DEVICE_INFO: u16 = 0x0003;
/// Device Name：fn0 长度、fn1 分块 UTF-8（每块 ≤16 字节）、fn2 类型字节。
const FEATURE_DEVICE_NAME: u16 = 0x0005;
/// 固件名最大字节数（上游 Octans 上限 60）。
const NAME_MAX_LEN: usize = 60;
/// 软件 ID。G HUB 用 `0x0D`，我们避开它免得抢命令。
const SW_ID: u8 = 0x0E;
/// 接收器槽位上限；`0xFF` 表示直连设备。
const MAX_SLOT: u8 = 6;
/// 直连设备（不经接收器）的设备索引。
const DIRECT_DEVICE_INDEX: u8 = 0xFF;
/// 死端点负缓存：打不通的槽位两分钟内不再试。
const DEAD_ENDPOINT_TTL: Duration = Duration::from_secs(120);
/// 确认只报电压的设备永远出不了百分比，用长冷却避免反复探测。
const VOLTAGE_ONLY_TTL: Duration = Duration::from_secs(3600);
/// 单次问答超时。
const EXCHANGE_TIMEOUT_MS: u32 = 600;

/// 只给电压的罗技耳机：按型号曲线折算百分比。
///
/// 这些机型不走标准 `0x1001`，而是 HID++ 1.0 寄存器读（HeadsetControl 的读法）。
/// 曲线来自 G HUB 的电池模型与 battery-hub（MIT）实测数据。
struct HeadsetCurve {
    /// 型号显示名（同组共用一条电压曲线，多个 PID 合并成一条设备库条目）。
    model: &'static str,
    /// 额外搜索词（型号别名，如 G PRO 系列）。
    aliases: &'static str,
    pid: u16,
    register: u8,
    offset: u8,
    points: &'static [(i32, i32)],
}

const G533_CURVE: &[(i32, i32)] = &[
    (4200, 100),
    (3850, 50),
    (3790, 30),
    (3750, 20),
    (3680, 5),
    (3330, 0),
];
const G535_CURVE: &[(i32, i32)] = &[
    (4175, 100),
    (3817, 50),
    (3766, 30),
    (3730, 20),
    (3664, 5),
    (3310, 0),
];
const G633_CURVE: &[(i32, i32)] = &[
    (4100, 100),
    (3950, 80),
    (3850, 60),
    (3750, 40),
    (3650, 20),
    (3500, 10),
    (3450, 5),
    (3300, 0),
];
const GPRO_CURVE: &[(i32, i32)] = &[
    (4150, 100),
    (3830, 50),
    (3780, 30),
    (3740, 20),
    (3670, 5),
    (3320, 0),
];
const G733_0AFE_CURVE: &[(i32, i32)] = &[
    (3871, 100),
    (3850, 95),
    (3836, 90),
    (3825, 85),
    (3814, 80),
    (3805, 75),
    (3797, 70),
    (3790, 65),
    (3783, 60),
    (3777, 55),
    (3768, 50),
    (3755, 45),
    (3745, 40),
    (3736, 35),
    (3725, 30),
    (3709, 25),
    (3688, 20),
    (3683, 15),
    (3678, 10),
    (3626, 5),
    (3460, 0),
];
const G733_0AB5_CURVE: &[(i32, i32)] = &[
    (4175, 100),
    (4127, 95),
    (4086, 90),
    (4054, 85),
    (4001, 80),
    (3968, 75),
    (3944, 70),
    (3914, 65),
    (3875, 60),
    (3840, 55),
    (3818, 50),
    (3800, 45),
    (3783, 40),
    (3771, 35),
    (3759, 30),
    (3744, 25),
    (3725, 20),
    (3695, 15),
    (3675, 10),
    (3630, 5),
    (3341, 0),
];
const G733_0B1F_CURVE: &[(i32, i32)] = &[
    (4107, 100),
    (4063, 95),
    (4024, 90),
    (3978, 85),
    (3961, 80),
    (3934, 75),
    (3902, 70),
    (3860, 65),
    (3837, 60),
    (3819, 55),
    (3804, 50),
    (3791, 45),
    (3780, 40),
    (3769, 35),
    (3752, 30),
    (3734, 25),
    (3719, 20),
    (3693, 15),
    (3681, 10),
    (3640, 5),
    (3309, 0),
];

const HEADSET_CURVES: &[HeadsetCurve] = &[
    // G633 / G933
    HeadsetCurve { model: "G633 / G933", aliases: "", pid: 0x0A5C, register: 0x08, offset: 0x0A, points: G633_CURVE },
    HeadsetCurve { model: "G633 / G933", aliases: "", pid: 0x0A89, register: 0x08, offset: 0x0A, points: G633_CURVE },
    HeadsetCurve { model: "G633 / G933", aliases: "", pid: 0x0A5B, register: 0x08, offset: 0x0A, points: G633_CURVE },
    HeadsetCurve { model: "G633 / G933", aliases: "", pid: 0x0A87, register: 0x08, offset: 0x0A, points: G633_CURVE },
    // G733（G HUB 电池模型）
    HeadsetCurve { model: "G733", aliases: "", pid: 0x0AFE, register: 0x08, offset: 0x0A, points: G733_0AFE_CURVE },
    HeadsetCurve { model: "G733", aliases: "", pid: 0x0AB5, register: 0x08, offset: 0x0A, points: G733_0AB5_CURVE },
    HeadsetCurve { model: "G733", aliases: "", pid: 0x0B1F, register: 0x08, offset: 0x0A, points: G733_0B1F_CURVE },
    // G533 / G535 / G PRO 系列
    HeadsetCurve { model: "G533", aliases: "", pid: 0x0A66, register: 0x07, offset: 0x01, points: G533_CURVE },
    HeadsetCurve { model: "G535", aliases: "", pid: 0x0AC4, register: 0x05, offset: 0x0D, points: G535_CURVE },
    HeadsetCurve { model: "G PRO", aliases: "G PRO X G PRO X 2", pid: 0x0AA7, register: 0x06, offset: 0x0D, points: GPRO_CURVE },
    HeadsetCurve { model: "G PRO", aliases: "G PRO X G PRO X 2", pid: 0x0AAA, register: 0x06, offset: 0x0D, points: GPRO_CURVE },
    HeadsetCurve { model: "G PRO", aliases: "G PRO X G PRO X 2", pid: 0x0ABA, register: 0x06, offset: 0x0D, points: GPRO_CURVE },
    HeadsetCurve { model: "G PRO", aliases: "G PRO X G PRO X 2", pid: 0x0AFB, register: 0x06, offset: 0x0D, points: GPRO_CURVE },
    HeadsetCurve { model: "G PRO", aliases: "G PRO X G PRO X 2", pid: 0x0AFC, register: 0x06, offset: 0x0D, points: GPRO_CURVE },
];

/// 设备库展示的 HID++ 常见键鼠型号（运行时以固件自报名显示；目录行不绑定 PID）。
const HIDPP_CATALOG_MODELS: &[(&str, &str, DeviceKind)] = &[
    ("PRO X2 SUPERSTRIKE", "GPW5", DeviceKind::Mouse),
    ("PRO X3 SUPERSTRIKE", "PRO X3", DeviceKind::Mouse),
    ("PRO X SUPERLIGHT 2 DEX", "GPW4 鹰眼 DEX", DeviceKind::Mouse),
    ("PRO X SUPERLIGHT 2", "GPW3", DeviceKind::Mouse),
    ("PRO X SUPERLIGHT", "GPW2", DeviceKind::Mouse),
    ("G PRO Wireless", "GPW1", DeviceKind::Mouse),
    ("G304 / G305 LIGHTSPEED", "G304 G305", DeviceKind::Mouse),
    ("G502 HERO", "G502", DeviceKind::Mouse),
    ("G502 LIGHTSPEED", "G502", DeviceKind::Mouse),
    ("G502 X", "G502X", DeviceKind::Mouse),
    ("G502 X PLUS", "G502X Plus", DeviceKind::Mouse),
    ("G703", "G703", DeviceKind::Mouse),
    ("G903", "G903", DeviceKind::Mouse),
    ("G203", "G203", DeviceKind::Mouse),
    ("G303", "G303", DeviceKind::Mouse),
    ("G309", "G309", DeviceKind::Mouse),
    ("G402", "G402", DeviceKind::Mouse),
    ("G403", "G403", DeviceKind::Mouse),
    ("MX Master 4", "MX Master 4", DeviceKind::Mouse),
    ("MX Master 3S", "MX Master 3S", DeviceKind::Mouse),
    ("MX Master 3", "MX Master 3", DeviceKind::Mouse),
    ("MX Master 2S", "MX Master 2S", DeviceKind::Mouse),
    ("MX Ergo", "MX Ergo 轨迹球", DeviceKind::Mouse),
    ("MX Revolution", "MX Revolution", DeviceKind::Mouse),
    ("G913 TKL", "G913", DeviceKind::Keyboard),
    ("G515 TKL", "G515", DeviceKind::Keyboard),
    ("MX Keys S", "MX Keys S", DeviceKind::Keyboard),
    ("MK710 / M710", "MK710 M710", DeviceKind::Keyboard),
];

/// 设备库用：把 [`HEADSET_CURVES`] 按型号归组为具名通用通道型号（同组 PID 合一），
/// 再逐条列出 HID++ 常见键鼠型号（运行时真名由 0x0005 固件自报覆盖）。
pub fn named_models() -> Vec<vxe_core::library::NamedChannelModel> {
    use vxe_core::library::NamedChannelModel;
    let mut out: Vec<NamedChannelModel> = Vec::new();
    for curve in HEADSET_CURVES {
        let id = format!("046D:{:04X}", curve.pid);
        let label = format!("罗技 Logitech {} 耳机（HID++）", curve.model);
        if let Some(existing) = out.iter_mut().find(|entry| entry.label == label) {
            existing.ids.push(id);
            continue;
        }
        let aliases = if curve.aliases.is_empty() {
            String::new()
        } else {
            format!("{} ", curve.aliases)
        };
        out.push(NamedChannelModel::new(
            label,
            "罗技 Logitech",
            DeviceKind::Headset,
            LINK,
            vec![id],
            format!("Logitech {} {}HID++ 电压曲线 耳机", curve.model, aliases),
            PROFILE_ID,
        ));
    }
    for &(model, aliases, kind) in HIDPP_CATALOG_MODELS {
        let kind_name = match kind {
            DeviceKind::Keyboard => "键盘",
            _ => "鼠标",
        };
        let label = match vxe_core::ui_logic::friendly_name(model) {
            Some(display) => format!("罗技 Logitech {display}"),
            None => format!("罗技 Logitech {model} {kind_name}"),
        };
        out.push(NamedChannelModel::new(
            label,
            "罗技 Logitech",
            kind,
            LINK,
            Vec::new(),
            format!("{aliases} {model} Logitech HID++ 固件名 自动识别 真名 通用通道"),
            PROFILE_ID,
        ));
    }
    out
}
/// 接收器查询的跨进程互斥名。
///
/// 接收器槽位是共享资源：G HUB 或另一个 VXE 实例同时在查会把命令和应答搅乱。
const RECEIVER_QUERY_MUTEX: &str = "Local\\VXE.Hidpp.ReceiverQuery";
/// 拿不到互斥就放弃本次接收器查询，不排队等。
const RECEIVER_QUERY_WAIT_MS: u32 = 200;

/// 持着命名互斥的守卫；Drop 时释放并关闭句柄。
struct ReceiverQueryGuard {
    handle: HANDLE,
}

impl Drop for ReceiverQueryGuard {
    fn drop(&mut self) {
        // SAFETY: `handle` 由 `CreateMutexW` 成功创建且只在这里释放/关闭一次。
        unsafe {
            let _ = ReleaseMutex(self.handle);
            let _ = CloseHandle(self.handle);
        }
    }
}

/// 尝试拿到接收器查询的跨进程互斥；拿不到返回 `None`。
fn lock_receiver_query() -> Option<ReceiverQueryGuard> {
    let name: Vec<u16> = RECEIVER_QUERY_MUTEX
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `name` 是 NUL 结尾的宽字符串，在调用期间存活。
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }.ok()?;
    // SAFETY: `handle` 有效；`WaitForSingleObject` 只读它。
    let waited = unsafe { WaitForSingleObject(handle, RECEIVER_QUERY_WAIT_MS) };
    if waited != WAIT_OBJECT_0 {
        // SAFETY: 句柄有效且这里放弃持有，由我们负责关闭。
        unsafe {
            let _ = CloseHandle(handle);
        }
        return None;
    }
    Some(ReceiverQueryGuard { handle })
}

/// HID++ 身份：0x0005 固件自报名/类型 + 0x0003 unit ID。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// 固件自报名原文（已清洗；空/乱码为 `None`）。
    pub name: Option<String>,
    /// fn2 类型字节映射；未知为 `None`。
    pub kind: Option<DeviceKind>,
    /// 4 字节 unit ID；全 0 视为无。
    pub unit: Option<[u8; 4]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidppDevice {
    /// 设备接口路径 + 槽位，作为稳定身份键。
    pub addr: String,
    pub label: String,
    pub kind: Option<DeviceKind>,
    pub unit: Option<[u8; 4]>,
    /// 直连 USB 有线（非接收器槽位、非蓝牙 HID）。
    pub wired: bool,
    pub level: u8,
    pub charging: bool,
}

/// 错误应答的判据：`[2]` 是错误特性号。
///
/// `0xFF` 是标准错误标记；`0x8F` 在部分固件上同样表示「这条命令不支持」，
/// 两种都当无响应，不能继续往下解。
fn is_error(resp: &[u8]) -> bool {
    matches!(resp.get(2), Some(0xFF) | Some(0x8F))
}

fn build_report(long: bool, dev_idx: u8, feat_idx: u8, func: u8, params: &[u8]) -> Vec<u8> {
    let mut frame = vec![0u8; if long { 20 } else { 7 }];
    frame[0] = if long { LONG_REPORT_ID } else { 0x10 };
    frame[1] = dev_idx;
    frame[2] = feat_idx;
    frame[3] = (func << 4) | SW_ID;
    let copied = params.len().min(frame.len() - 4);
    frame[4..4 + copied].copy_from_slice(&params[..copied]);
    frame
}

#[cfg(test)]
fn build_request(dev_idx: u8, feat_idx: u8, func: u8, params: &[u8]) -> Vec<u8> {
    build_report(true, dev_idx, feat_idx, func, params)
}

fn report_attempts(preference: Option<bool>) -> [bool; 2] {
    match preference {
        None => [true, false],
        Some(long) => [long, long],
    }
}

static REPORT_PREFERENCE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();

fn exchange(path: &str, request: &FrameRequest) -> Option<Vec<u8>> {
    if crate::discover::scan_should_abort() {
        return None;
    }
    let preference = REPORT_PREFERENCE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(path)
        .copied();
    for long in report_attempts(preference) {
        if crate::discover::scan_should_abort() {
            return None;
        }
        let frame = build_report(
            long,
            request.dev_idx,
            request.feat_idx,
            request.func,
            request.params,
        );
        if let Some(response) = hidpp_exchange(path, &frame, EXCHANGE_TIMEOUT_MS, long) {
            let mut preferences = lock(REPORT_PREFERENCE.get_or_init(|| Mutex::new(HashMap::new())));
            // Paths change when devices move ports; keep the table bounded.
            if preferences.len() >= 64 && !preferences.contains_key(path) {
                preferences.clear();
            }
            preferences.insert(path.to_string(), long);
            return Some(response);
        }
    }
    None
}

struct FrameRequest<'a> {
    dev_idx: u8,
    feat_idx: u8,
    func: u8,
    params: &'a [u8],
}

/// 根特性应答 → 特性索引；`0` 表示设备不支持该特性。
///
/// 应答 `[4]` 是索引；HID++ 用 `0xFF` 作为错误特性号，收到就当不支持。
fn parse_feature_index(resp: &[u8]) -> Option<u8> {
    if is_error(resp) {
        return None;
    }
    let index = *resp.get(4)?;
    (index != 0).then_some(index)
}

/// Unified Battery（`0x1004` 功能 1）应答 → (电量, 充电)。
///
/// `[4]` 是电量百分比、`[5]` 是充电状态：0 放电 / 1 充电 / 2 近满 / 3 满 /
/// 4 慢充 / 5 无效 / 6 热错。只有 1..=4 算充电中，5/6 是异常状态不算。
fn parse_unified_battery(resp: &[u8]) -> Option<(u8, bool)> {
    if is_error(resp) {
        return None;
    }
    let level = *resp.get(4)?;
    if level > 100 {
        return None;
    }
    let status = *resp.get(5)?;
    Some((level, (1..=4).contains(&status)))
}

/// Battery Level Status（`0x1000` 功能 0）应答 → (电量, 充电)。
///
/// 长报告布局：`[4]` 电量、`[6]` 状态：0 放电 / 1 充电 / 2 近满 / 3 满 /
/// 4 慢充 / 5 无效 / 6 热错。状态 3 且电量为 0 是上游记录的满电特例。
fn parse_battery_status(resp: &[u8]) -> Option<(u8, bool)> {
    if is_error(resp) {
        return None;
    }
    let level = *resp.get(4)?;
    if level > 100 {
        return None;
    }
    let status = *resp.get(6)?;
    let level = if level == 0 && status == 3 { 100 } else { level };
    Some((level, (1..=4).contains(&status)))
}

/// 电压（`0x1001`）应答 → 毫伏；只用于确认设备支持电量上报。
fn parse_voltage_mv(resp: &[u8]) -> Option<u16> {
    if is_error(resp) {
        return None;
    }
    let hi = u16::from(*resp.get(7)?);
    let lo = u16::from(*resp.get(8)?);
    Some((hi << 8) | lo)
}

fn probe_feature(path: &str, dev_idx: u8, feature: u16) -> Option<u8> {
    exchange(
        path,
        &FrameRequest {
            dev_idx,
            feat_idx: ROOT_FEATURE_INDEX,
            func: 0,
            params: &feature.to_le_bytes(),
        },
    )
    .as_deref()
    .and_then(parse_feature_index)
}

fn parse_name_length(resp: &[u8]) -> Option<usize> {
    if is_error(resp) {
        return None;
    }
    let length = usize::from(*resp.get(4)?);
    (length > 0).then_some(length.min(NAME_MAX_LEN))
}

fn parse_name_chunk(resp: &[u8], remaining: usize) -> Option<Vec<u8>> {
    if is_error(resp) {
        return None;
    }
    let payload = resp.get(4..)?;
    let take = payload.len().min(remaining);
    (take > 0).then(|| payload[..take].to_vec())
}

fn decode_firmware_name(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?;
    let cleaned = clean_device_label(text, "");
    (!cleaned.is_empty()).then_some(cleaned)
}

fn kind_from_device_type(device_type: u8) -> Option<DeviceKind> {
    match device_type {
        0 | 2 => Some(DeviceKind::Keyboard),
        3 | 4 | 5 => Some(DeviceKind::Mouse),
        8 => Some(DeviceKind::Headset),
        12 => Some(DeviceKind::Gamepad),
        _ => None,
    }
}

fn parse_kind(resp: &[u8]) -> Option<DeviceKind> {
    if is_error(resp) {
        return None;
    }
    kind_from_device_type(*resp.get(4)?)
}

fn parse_unit_id(resp: &[u8]) -> Option<[u8; 4]> {
    if is_error(resp) {
        return None;
    }
    let payload = resp.get(4..)?;
    let unit: [u8; 4] = payload.get(1..5)?.try_into().ok()?;
    (unit != [0; 4]).then_some(unit)
}

fn assemble_name(length: usize, mut fetch: impl FnMut(u8) -> Option<Vec<u8>>) -> Vec<u8> {
    let mut raw = Vec::with_capacity(length);
    while raw.len() < length {
        let Some(mut chunk) = fetch(raw.len() as u8) else {
            break;
        };
        if chunk.is_empty() {
            break;
        }
        chunk.truncate(length - raw.len());
        raw.extend_from_slice(&chunk);
    }
    raw
}

/// 读 0x0005 固件名/类型 + 0x0003 unit ID；设备不支持或读不到时为 `None`。
fn read_identity(path: &str, dev_idx: u8) -> Option<Identity> {
    let mut name = None;
    let mut kind = None;
    if let Some(index) = probe_feature(path, dev_idx, FEATURE_DEVICE_NAME) {
        let length = exchange(
            path,
            &FrameRequest {
                dev_idx,
                feat_idx: index,
                func: 0,
                params: &[],
            },
        )
        .as_deref()
        .and_then(parse_name_length);
        if let Some(length) = length {
            let raw = assemble_name(length, |offset| {
                exchange(
                    path,
                    &FrameRequest {
                        dev_idx,
                        feat_idx: index,
                        func: 1,
                        params: &[offset],
                    },
                )
                .as_deref()
                .and_then(|resp| parse_name_chunk(resp, length - usize::from(offset)))
            });
            name = decode_firmware_name(&raw);
        }
        kind = exchange(
            path,
            &FrameRequest {
                dev_idx,
                feat_idx: index,
                func: 2,
                params: &[],
            },
        )
        .as_deref()
        .and_then(parse_kind);
    }
    let unit = probe_feature(path, dev_idx, FEATURE_DEVICE_INFO).and_then(|index| {
        exchange(
            path,
            &FrameRequest {
                dev_idx,
                feat_idx: index,
                func: 0,
                params: &[],
            },
        )
        .as_deref()
        .and_then(parse_unit_id)
    });
    (name.is_some() || kind.is_some() || unit.is_some()).then_some(Identity { name, kind, unit })
}

/// 按槽位缓存身份探测结果，避免每次刷新重复读名。
fn identity_of(path: &str, dev_idx: u8) -> Option<Identity> {
    let key = format!("{path}#{dev_idx}");
    if let Some(state) = lock(slots()).get(&key)
        && state.identity_probed
    {
        return state.identity.clone();
    }
    let identity = read_identity(path, dev_idx);
    if let Some(state) = lock(slots()).get_mut(&key) {
        state.identity = identity.clone();
        state.identity_probed = true;
    }
    identity
}

/// 槽位缓存：每个 (路径, 槽位) 记下已发现的特性索引，避免每次刷新重做特性发现。
struct SlotState {
    /// `0x1004` 的特性索引；`None` 表示已确认不支持。
    unified_index: Option<u8>,
    /// 旧固件 `0x1000` 的索引；只在 `0x1004` 不支持时使用。
    status_index: Option<u8>,
    /// HID++ 1.0 老 Unifying 设备的电池寄存器（0x0D / 0x07）；`Some` 表示走寄存器读。
    old_register: Option<u8>,
    /// 上次成功读到的结果。
    last: Option<(u8, bool)>,
    /// 0x0005/0x0003 身份探测结果（按槽位缓存；不重复发命令）。
    identity: Option<Identity>,
    identity_probed: bool,
}

static SLOTS: OnceLock<Mutex<HashMap<String, SlotState>>> = OnceLock::new();
static DEAD: OnceLock<Mutex<HashMap<String, DeadSlot>>> = OnceLock::new();

/// 死端点记录：打不通的时刻 + 冷却时长。
struct DeadSlot {
    at: Instant,
    ttl: Duration,
}

fn slots() -> &'static Mutex<HashMap<String, SlotState>> {
    SLOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn dead() -> &'static Mutex<HashMap<String, DeadSlot>> {
    DEAD.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock<T>(mutex: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 该槽位是否在死端点冷却期内；顺带清掉已过期的条目。
fn is_dead(key: &str) -> bool {
    let mut guard = lock(dead());
    guard.retain(|_, slot| slot.at.elapsed() < slot.ttl);
    guard.contains_key(key)
}

fn mark_dead(key: &str) {
    mark_dead_for(key, DEAD_ENDPOINT_TTL);
}

/// 记下打不通的槽位与它的冷却时长；按 TTL 清理过期条目并与 SLOTS 同样限制 256 条。
fn mark_dead_for(key: &str, ttl: Duration) {
    let mut guard = lock(dead());
    guard.retain(|_, slot| slot.at.elapsed() < slot.ttl);
    if guard.len() >= 256 && !guard.contains_key(key) {
        guard.clear();
    }
    guard.insert(
        key.to_string(),
        DeadSlot {
            at: Instant::now(),
            ttl,
        },
    );
}

fn clear_dead(key: &str) {
    lock(dead()).remove(key);
}

/// HID++ 接口类：`{FF00 设备的厂商集合}`——罗技用标准 HID 接口，
/// 这里按 VID 过滤即可，集合由 `enum_interface_paths` 枚举 HID 接口拿到。
const HID_INTERFACE_GUID: GUID = GUID::from_u128(0x4D1E55B2_F16F_11CF_88CB_001111000030);

/// 罗技 VID。
const LOGITECH_VID: &str = "046D";

fn vid_of(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    if let Some(at) = lower.find("vid_") {
        return lower.get(at + 4..at + 8).map(str::to_ascii_uppercase);
    }
    // 蓝牙 HID 路径形如 `..._VID&0002046D_PID&...`：前 4 位是 usage page，
    // 后 4 位才是 vendor。旧实现只认 `vid_`，蓝牙设备会整类漏掉。
    let at = lower.find("vid&")? + 4;
    lower.get(at + 4..at + 8).map(str::to_ascii_uppercase)
}

fn pid_of(path: &str) -> Option<u16> {
    let lower = path.to_ascii_lowercase();
    let at = lower
        .find("pid_")
        .or_else(|| lower.find("pid&"))
        .map(|at| at + 4)?;
    u16::from_str_radix(lower.get(at..at + 4)?, 16).ok()
}

fn headset_curve_of(path: &str) -> Option<&'static HeadsetCurve> {
    let pid = pid_of(path)?;
    HEADSET_CURVES.iter().find(|entry| entry.pid == pid)
}

/// 已知只报电压的耳机：读一次寄存器并折算百分比。
fn read_headset_voltage(path: &str, curve: &HeadsetCurve) -> Option<(u8, bool)> {
    let mut frame = vec![0u8; 20];
    frame[0] = LONG_REPORT_ID;
    frame[1] = DIRECT_DEVICE_INDEX;
    frame[2] = curve.register;
    frame[3] = curve.offset;
    let response = hidpp_exchange(path, &frame, EXCHANGE_TIMEOUT_MS, true)?;
    let (mv, charging) = parse_headset_voltage(&response, curve.register, curve.offset)?;
    let level = voltage_level(mv, curve.points)?;
    Some((level, charging))
}

fn parse_headset_voltage(response: &[u8], register: u8, offset: u8) -> Option<(i32, bool)> {
    if response.len() < 7
        || response[0] != LONG_REPORT_ID
        || response[2] != register
        || response[3] != offset
    {
        return None;
    }
    let mv = i32::from(response[4]) << 8 | i32::from(response[5]);
    Some((mv, response[6] == 0x03))
}

/// 电压→百分比：曲线按 mV 降序；低于最低点视为离线（不给出数值）。
fn voltage_level(mv: i32, points: &[(i32, i32)]) -> Option<u8> {
    let (Some(&(top_mv, top_level)), Some(&(bottom_mv, _))) =
        (points.first(), points.last())
    else {
        return None;
    };
    if mv < bottom_mv {
        return None;
    }
    if mv >= top_mv {
        return Some(top_level as u8);
    }
    for pair in points.windows(2) {
        let [(high_mv, high_level), (low_mv, low_level)] = pair else {
            continue;
        };
        if (*low_mv..=*high_mv).contains(&mv) {
            let fraction = f64::from(mv - low_mv) / f64::from(high_mv - low_mv);
            let level = f64::from(*low_level)
                + fraction * f64::from(high_level - low_level);
            return Some(level.round().clamp(0.0, 100.0) as u8);
        }
    }
    None
}

/// HID++ 1.0 电池寄存器应答解析：0x0D 百分比+状态；0x07 档位+充电标志。
fn old_register_reading(resp: &[u8], register: u8) -> Option<(u8, bool)> {
    if resp.len() < 7 || resp[0] != 0x10 || resp[2] != 0x81 || resp[3] != register {
        return None;
    }
    let (p0, p1, p2) = (resp[4], resp[5], resp[6]);
    match register {
        0x0D => {
            let status = p2 & 0xF0;
            let full = status == 0x90;
            let charging = status == 0x50 || full;
            let level = if full {
                100
            } else if p0 <= 100 {
                p0
            } else {
                return None;
            };
            Some((level, charging))
        }
        0x07 => {
            let full = (p1 & 0x22) == 0x22;
            let level = if full {
                100
            } else {
                match p0 {
                    7 => 90,
                    5 => 50,
                    3 => 20,
                    1 => 5,
                    _ => return None,
                }
            };
            Some((level, (p1 & 0x21) == 0x21 || full))
        }
        _ => None,
    }
}

fn read_old_register(path: &str, dev_idx: u8, register: u8) -> Option<(u8, bool)> {
    let resp = crate::hid::hidpp_old_register(path, dev_idx, register, 400)?;
    old_register_reading(&resp, register)
}

fn try_old_register(path: &str, dev_idx: u8) -> Option<(u8, (u8, bool))> {
    for register in [0x0Du8, 0x07u8] {
        let resp = crate::hid::hidpp_old_register(path, dev_idx, register, 400)?;
        if resp.len() >= 6 && resp[2] == 0x8F {
            if resp[5] == 0x02 {
                continue;
            }
            return None;
        }
        if let Some(reading) = old_register_reading(&resp, register) {
            return Some((register, reading));
        }
    }
    None
}

/// 向一个槽位读电量；`None` 表示该槽位没有设备、不支持电量、或暂时打不通。
fn read_slot(path: &str, dev_idx: u8) -> Option<(u8, bool)> {
    if crate::discover::scan_should_abort() {
        return None;
    }
    let key = format!("{path}#{dev_idx}");
    if is_dead(&key) {
        return None;
    }

    // 直连的“电压-only”耳机走 HID++ 1.0 寄存器读，按型号曲线折算。
    if dev_idx == DIRECT_DEVICE_INDEX
        && let Some(curve) = headset_curve_of(path)
    {
        let reading = read_headset_voltage(path, curve);
        if reading.is_none() {
            mark_dead_for(&key, DEAD_ENDPOINT_TTL);
        } else {
            clear_dead(&key);
        }
        return reading;
    }

    // 1) 特性发现（带缓存）。
    let cached = {
        let guard = lock(slots());
        guard
            .get(&key)
            .map(|state| (state.unified_index, state.status_index, state.old_register))
    };
    if let Some((None, None, Some(register))) = cached {
        let reading = read_old_register(path, dev_idx, register);
        if reading.is_none() {
            mark_dead(&key);
            return None;
        }
        clear_dead(&key);
        if let Some(state) = lock(slots()).get_mut(&key) {
            state.last = reading;
        }
        return reading;
    }
    let (unified_index, status_index) = match cached {
        Some((unified, status, _)) if unified.is_some() || status.is_some() => (unified, status),
        _ => {
            let discover = |feature: u16| {
                exchange(
                    path,
                    &FrameRequest {
                        dev_idx,
                        feat_idx: ROOT_FEATURE_INDEX,
                        func: 0,
                        params: &feature.to_le_bytes(),
                    },
                )
                .as_deref()
                .and_then(parse_feature_index)
            };
            let unified = discover(FEATURE_UNIFIED_BATTERY);
            let status = if unified.is_none() {
                discover(FEATURE_BATTERY_STATUS)
            } else {
                None
            };
            // 查不到 `0x1004`/`0x1000` 时再试 `0x1001`：查到索引后实际读一次电压，
            // 用来区分「只报电压」和「完全没有电池特性」。两者都不出百分比。
            let voltage_only = unified.is_none()
                && status.is_none()
                && discover(FEATURE_VOLTAGE_STATUS).is_some_and(|index| {
                    exchange(
                        path,
                        &FrameRequest {
                            dev_idx,
                            feat_idx: index,
                            func: 0,
                            params: &[],
                        },
                    )
                    .as_deref()
                    .and_then(parse_voltage_mv)
                    .is_some()
                });
            {
                let mut guard = lock(slots());
                // Unplugged devices leave old path keys behind; cap the table.
                if guard.len() >= 256 && !guard.contains_key(&key) {
                    guard.clear();
                }
                guard.insert(
                    key.clone(),
                    SlotState {
                        unified_index: unified,
                        status_index: status,
                        old_register: None,
                        last: None,
                        identity: None,
                        identity_probed: false,
                    },
                );
            }
            if unified.is_none() && status.is_none() {
                // HID++ 1.0 老 Unifying 设备没有特性表，回退读电池寄存器 0x0D / 0x07。
                if let Some((register, reading)) = try_old_register(path, dev_idx) {
                    let mut guard = lock(slots());
                    if guard.len() >= 256 && !guard.contains_key(&key) {
                        guard.clear();
                    }
                    guard.insert(
                        key.clone(),
                        SlotState {
                            unified_index: None,
                            status_index: None,
                            old_register: Some(register),
                            last: Some(reading),
                            identity: None,
                            identity_probed: false,
                        },
                    );
                    drop(guard);
                    clear_dead(&key);
                    return Some(reading);
                }
                // 只报电压的设备不伪造百分比；确认只报电压的设备用长冷却避免反复探测，
                // 没应答的只是暂时打不通，走常规两分钟退避。
                mark_dead_for(
                    &key,
                    if voltage_only {
                        VOLTAGE_ONLY_TTL
                    } else {
                        DEAD_ENDPOINT_TTL
                    },
                );
                return None;
            }
            (unified, status)
        }
    };

    let reading = match unified_index {
        Some(index) => {
            let Some(resp) = exchange(
                path,
                &FrameRequest {
                    dev_idx,
                    feat_idx: index,
                    func: 1,
                    params: &[],
                },
            ) else {
                mark_dead(&key);
                return None;
            };
            parse_unified_battery(&resp)
        }
        None => {
            let index = status_index?;
            let Some(resp) = exchange(
                path,
                &FrameRequest {
                    dev_idx,
                    feat_idx: index,
                    func: 0,
                    params: &[],
                },
            ) else {
                mark_dead(&key);
                return None;
            };
            parse_battery_status(&resp)
        }
    };
    let Some(reading) = reading else {
        mark_dead(&key);
        return None;
    };
    clear_dead(&key);
    if let Some(state) = lock(slots()).get_mut(&key) {
        state.last = Some(reading);
    }
    Some(reading)
}

/// 当前在场的罗技 HID++ 设备。
///
/// 先探直连 `0xFF`，再遍历接收器槽位 1–6；打不通的槽位进死端点缓存两分钟，
/// 避免每次刷新都去戳一遍（既慢又耗设备电）。
pub fn read_all() -> Vec<HidppDevice> {
    let mut out = Vec::new();
    for path in enum_interface_paths(&HID_INTERFACE_GUID) {
        if crate::discover::scan_should_abort() {
            break;
        }
        if vid_of(&path).as_deref() != Some(LOGITECH_VID) {
            continue;
        }
        // 直连设备不占接收器槽位，不用互斥。
        if let Some((level, charging)) = read_slot(&path, DIRECT_DEVICE_INDEX) {
            out.push(device_of(&path, DIRECT_DEVICE_INDEX, level, charging));
        }
        // 接收器槽位是共享资源：拿不到跨进程互斥就跳过，别和 G HUB 抢。
        let Some(_guard) = lock_receiver_query() else {
            continue;
        };
        for dev_idx in 1..=MAX_SLOT {
            if crate::discover::scan_should_abort() {
                break;
            }
            let Some((level, charging)) = read_slot(&path, dev_idx) else {
                continue;
            };
            out.push(device_of(&path, dev_idx, level, charging));
        }
    }
    out
}

/// 诊断用：只查询目标路径的目标槽位（地址形如 `路径#槽位`）。
pub fn diagnose_target(addr: &str) -> crate::diag::TargetProbe {
    use crate::diag::TargetProbe;
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return TargetProbe::offline("配置缺少 HID++ 设备标识（instance 期望 路径#槽位）");
    }
    let Some((path, slot_text)) = trimmed.rsplit_once('#') else {
        return TargetProbe::offline("HID++ 实例缺少槽位（期望 路径#槽位）");
    };
    let Ok(slot) = slot_text.parse::<u8>() else {
        return TargetProbe::offline("HID++ 实例槽位不是有效数字");
    };
    let present = enum_interface_paths(&HID_INTERFACE_GUID)
        .into_iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(path));
    if !present {
        return TargetProbe::offline(
            "当前未枚举到配置的 HID 路径（接收器/设备离线或实例变化；保守不测其他路径）",
        );
    }
    if vid_of(path).as_deref() != Some(LOGITECH_VID) {
        return TargetProbe::present(
            Err("接口 VID 不是罗技（046D），不属于 HID++ 通道".to_string()),
            "HID 路径在场，但不是罗技设备",
        );
    }
    let key = format!("{path}#{slot}");
    clear_dead(&key);
    let guard = if slot == DIRECT_DEVICE_INDEX {
        None
    } else {
        match lock_receiver_query() {
            Some(guard) => Some(guard),
            None => {
                return TargetProbe::present(
                    Err("HID++ 接收器查询跨进程互斥被占用（G HUB 或其他程序正在查询）".to_string()),
                    "目标路径在场，但未取得接收器查询互斥",
                );
            }
        }
    };
    let reading = read_slot(path, slot);
    drop(guard);
    match reading {
        Some((level, charging)) => TargetProbe::present(
            Ok(Some((level, charging))),
            format!(
                "HID++ API 读取槽位 {slot} 成功：电量 {level}%，充电={}（仅查询目标槽位）",
                if charging { "是" } else { "否" }
            ),
        ),
        None => TargetProbe::present(
            Err(format!(
                "HID++ 槽位 {slot} 读取失败/无有效应答（设备未响应、错误应答或不支持电量特性；已忽略死端点缓存）"
            )),
            format!("HID++ 目标路径在场，但槽位 {slot} 本次未读到电量"),
        ),
    }
}

/// 同一物理设备可能同时由有线直连与接收器槽位枚举出来；按 0x0003 unit ID
/// 去重，优先保留接收器条目作为稳定配置实例（拔线后仍在线），运行时再按读数合并。
pub fn dedupe_units(devices: Vec<HidppDevice>) -> Vec<HidppDevice> {
    let mut out: Vec<HidppDevice> = Vec::with_capacity(devices.len());
    for device in devices {
        if let Some(unit) = device.unit
            && let Some(existing) = out.iter_mut().find(|existing| existing.unit == Some(unit))
        {
            if !device.wired && existing.wired {
                *existing = device;
            }
            continue;
        }
        out.push(device);
    }
    out
}

fn device_of(path: &str, dev_idx: u8, level: u8, charging: bool) -> HidppDevice {
    let addr = format!("{path}#{dev_idx}");
    let wired = dev_idx == DIRECT_DEVICE_INDEX && !path.to_ascii_lowercase().contains("vid&");
    if dev_idx == DIRECT_DEVICE_INDEX
        && let Some(curve) = headset_curve_of(path)
    {
        return HidppDevice {
            addr,
            label: format!("罗技 Logitech {} 耳机（HID++）", curve.model),
            kind: Some(DeviceKind::Headset),
            unit: None,
            wired,
            level,
            charging,
        };
    }
    let identity = identity_of(path, dev_idx);
    let fallback = format!("罗技设备 {dev_idx}");
    let label = match identity
        .as_ref()
        .and_then(|identity| identity.name.as_deref())
    {
        Some(name) => clean_device_label(name, &fallback),
        None => fallback,
    };
    HidppDevice {
        addr,
        label,
        kind: identity.as_ref().and_then(|identity| identity.kind),
        unit: identity.as_ref().and_then(|identity| identity.unit),
        wired,
        level,
        charging,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DeviceKind, FEATURE_BATTERY_STATUS, FEATURE_UNIFIED_BATTERY, FEATURE_VOLTAGE_STATUS,
        G533_CURVE, HidppDevice, LONG_REPORT_ID, NAME_MAX_LEN, SW_ID, assemble_name,
        build_report, build_request, decode_firmware_name, dedupe_units, kind_from_device_type,
        old_register_reading, parse_battery_status, parse_feature_index, parse_headset_voltage,
        parse_kind, parse_name_chunk, parse_name_length, parse_unit_id, parse_unified_battery,
        parse_voltage_mv, report_attempts, vid_of, voltage_level,
    };

    fn device(
        addr: &str,
        label: &str,
        unit: Option<[u8; 4]>,
        wired: bool,
    ) -> HidppDevice {
        HidppDevice {
            addr: addr.to_owned(),
            label: label.to_owned(),
            kind: None,
            unit,
            wired,
            level: 80,
            charging: false,
        }
    }

    #[test]
    fn firmware_name_reads_length_and_chunks() {
        assert_eq!(parse_name_length(&[0x11, 1, 0x0A, 0x14, 18]), Some(18));
        assert_eq!(
            parse_name_length(&[0x11, 1, 0x0A, 0x14, 200]),
            Some(NAME_MAX_LEN)
        );
        assert_eq!(parse_name_length(&[0x11, 1, 0x0A, 0x14, 0]), None);
        assert_eq!(parse_name_length(&[0x11, 1, 0xFF, 0, 18]), None);
        let resp = [0x11, 1, 0x0A, 0x14, b'P', b'R', b'O', b' '];
        assert_eq!(parse_name_chunk(&resp, 16), Some(b"PRO ".to_vec()));
        assert_eq!(parse_name_chunk(&resp, 3), Some(b"PRO".to_vec()));
        assert_eq!(parse_name_chunk(&[0x11, 1, 0x8F, 0], 3), None);
        let raw = assemble_name(18, |offset| match offset {
            0 => Some(b"PRO X2 SUPER".to_vec()),
            12 => Some(b"STRIKE".to_vec()),
            _ => None,
        });
        assert_eq!(
            decode_firmware_name(&raw).as_deref(),
            Some("PRO X2 SUPERSTRIKE")
        );
        assert_eq!(assemble_name(40, |_| Some(vec![b'A'; 16])).len(), 40);
        assert_eq!(decode_firmware_name(b"PRO \xFF\xFE"), None);
        assert_eq!(decode_firmware_name(b"  "), None);
        assert_eq!(decode_firmware_name("鼠标\x01".as_bytes()), None);
    }

    #[test]
    fn identity_kind_mapping_and_unit_id() {
        assert_eq!(kind_from_device_type(0), Some(DeviceKind::Keyboard));
        assert_eq!(kind_from_device_type(2), Some(DeviceKind::Keyboard));
        for device_type in 3..=5 {
            assert_eq!(
                kind_from_device_type(device_type),
                Some(DeviceKind::Mouse),
                "type {device_type}"
            );
        }
        assert_eq!(kind_from_device_type(8), Some(DeviceKind::Headset));
        assert_eq!(kind_from_device_type(12), Some(DeviceKind::Gamepad));
        assert_eq!(kind_from_device_type(1), None);
        assert_eq!(
            parse_kind(&[0x11, 1, 0x0A, 0x24, 5]),
            Some(DeviceKind::Mouse)
        );
        assert_eq!(parse_kind(&[0x11, 1, 0xFF, 0x24, 5]), None);
        assert_eq!(
            parse_unit_id(&[0x11, 1, 0x03, 0x04, 0, 0x12, 0x34, 0x56, 0x78]),
            Some([0x12, 0x34, 0x56, 0x78])
        );
        assert_eq!(parse_unit_id(&[0x11, 1, 0x03, 0x04, 0, 0, 0, 0, 0]), None);
        assert_eq!(parse_unit_id(&[0x11, 1, 0x03, 0x04, 0, 0x12]), None);
    }

    #[test]
    fn dedupe_units_keeps_receiver_as_stable_identity() {
        let unit = Some([1, 2, 3, 4]);
        let devices = vec![
            device("wired#255", "PRO X2 SUPERSTRIKE", unit, true),
            device("receiver#1", "PRO X2 SUPERSTRIKE", unit, false),
            device("receiver#2", "G305", Some([9, 9, 9, 9]), false),
            device("receiver#3", "罗技设备 3", None, false),
        ];
        let out = dedupe_units(devices);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].addr, "receiver#1");
        assert_eq!(out[1].addr, "receiver#2");
        assert_eq!(out[2].addr, "receiver#3");
        let receiver_first = dedupe_units(vec![
            device("receiver#1", "A", unit, false),
            device("wired#255", "B", unit, true),
        ]);
        assert_eq!(receiver_first.len(), 1);
        assert_eq!(receiver_first[0].label, "A");
    }

    #[test]
    fn legacy_battery_status_reads_percentage_and_charging_state() {
        for (status, charging) in [(0, false), (1, true), (2, true), (3, true), (4, true), (5, false)] {
            let mut frame = vec![0u8; 9];
            frame[1] = 0x0A;
            frame[4] = 72;
            frame[6] = status;
            assert_eq!(parse_battery_status(&frame), Some((72, charging)), "status {status}");
        }
        assert_eq!(FEATURE_BATTERY_STATUS, 0x1000);
        let mut frame = vec![0u8; 9];
        frame[1] = 0x0A;
        frame[4] = 101;
        assert_eq!(parse_battery_status(&frame), None);
        frame[4] = 0;
        frame[6] = 3;
        assert_eq!(parse_battery_status(&frame), Some((100, true)));
        frame[2] = 0xFF;
        assert_eq!(parse_battery_status(&frame), None);
        assert_eq!(parse_battery_status(&[0x11, 0x0A, 0, 0, 50, 0]), None);
    }

    #[test]
    fn report_length_probing_caches_the_successful_transport() {
        assert_eq!(report_attempts(None), [true, false]);
        assert_eq!(report_attempts(Some(true)), [true, true]);
        assert_eq!(report_attempts(Some(false)), [false, false]);
        let frame = build_report(false, 0xFF, 0, 0, &[]);
        assert_eq!(frame.len(), 7);
        assert_eq!(&frame[..4], &[0x10, 0xFF, 0, SW_ID]);
        assert_eq!(build_report(true, 0xFF, 0, 0, &[]).len(), 20);
    }

    #[test]
    fn treats_both_error_markers_as_no_response() {
        // `0xFF` 是标准错误特性号，`0x8F` 在部分固件上同样是「不支持」。
        for marker in [0xFFu8, 0x8F] {
            assert_eq!(
                parse_feature_index(&[0x11, 1, marker, 0, 0x0A]),
                None,
                "marker {marker:#04X}"
            );
            assert_eq!(
                parse_unified_battery(&[0x11, 1, marker, 0x1E, 50, 0]),
                None,
                "marker {marker:#04X}"
            );
            assert_eq!(
                parse_voltage_mv(&[0x11, 1, marker, 0, 0, 0, 0, 0x0F, 0xA0]),
                None,
                "marker {marker:#04X}"
            );
        }
    }

    #[test]
    fn builds_request_frame_layout() {
        let frame = build_request(0x02, 0x0A, 1, &[]);
        assert_eq!(frame.len(), 20);
        assert_eq!(frame[0], LONG_REPORT_ID);
        assert_eq!(frame[1], 0x02);
        assert_eq!(frame[2], 0x0A);
        // (func << 4) | swId
        assert_eq!(frame[3], (1 << 4) | SW_ID);
        // swId 必须避开 G HUB 的 0x0D。
        assert_ne!(SW_ID, 0x0D);
    }

    #[test]
    fn feature_discovery_request_carries_little_endian_id() {
        let frame = build_request(0xFF, 0x00, 0, &FEATURE_UNIFIED_BATTERY.to_le_bytes());
        assert_eq!(frame[4], 0x04);
        assert_eq!(frame[5], 0x10);
        let frame = build_request(0xFF, 0x00, 0, &FEATURE_VOLTAGE_STATUS.to_le_bytes());
        assert_eq!(frame[4], 0x01);
        assert_eq!(frame[5], 0x10);
    }

    #[test]
    fn parses_feature_index() {
        assert_eq!(parse_feature_index(&[0x11, 1, 0, 0, 0x0A]), Some(0x0A));
        // 索引 0 = 不支持。
        assert_eq!(parse_feature_index(&[0x11, 1, 0, 0, 0x00]), None);
        // 错误应答。
        assert_eq!(parse_feature_index(&[0x11, 1, 0xFF, 0, 0x0A]), None);
        // 太短。
        assert_eq!(parse_feature_index(&[0x11, 1, 0, 0]), None);
    }

    #[test]
    fn parses_unified_battery_levels_and_charging() {
        // 放电。
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 75, 0]),
            Some((75, false))
        );
        // 充电中 / 近满 / 满 / 慢充 都算充电。
        for status in 1..=4u8 {
            assert_eq!(
                parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 50, status]),
                Some((50, true)),
                "status {status}"
            );
        }
        // 5 无效、6 热错：不算充电。
        for status in [5u8, 6] {
            assert_eq!(
                parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 50, status]),
                Some((50, false)),
                "status {status}"
            );
        }
        // 电量越界。
        assert_eq!(parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 200, 0]), None);
        // 错误应答。
        assert_eq!(parse_unified_battery(&[0x11, 1, 0xFF, 0, 50, 0]), None);
    }

    #[test]
    fn parses_voltage_as_big_endian_millivolts() {
        assert_eq!(
            parse_voltage_mv(&[0x11, 1, 0x0A, 0x1E, 0, 0, 0, 0x0F, 0xA0]),
            Some(4000)
        );
        assert_eq!(parse_voltage_mv(&[0x11, 1, 0xFF, 0, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn vid_from_usb_and_bluetooth_hid_paths() {
        assert_eq!(
            vid_of(r"\\?\hid#vid_046d&pid_c548#7&1f2e3d4c&0&0000"),
            Some("046D".to_string())
        );
        // 蓝牙 HID：`_VID&0002046D`——前 4 位是 usage page，后 4 位才是 vendor。
        assert_eq!(
            vid_of(r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002046d_pid&b023&col01#9&2a1b3c4d&0&0000"),
            Some("046D".to_string())
        );
        assert_eq!(vid_of(r"\\?\hid#vid_1234&pid_5678"), Some("1234".to_string()));
    }

    #[test]
    fn old_register_readings_parse_0d_and_07() {
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x0D, 60, 0, 0x30], 0x0D),
            Some((60, false))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x0D, 50, 0, 0x50], 0x0D),
            Some((50, true))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x0D, 0, 0, 0x90], 0x0D),
            Some((100, true))
        );
        // 0% 放电是真实耗尽读数，与上游 battery-hub 一致接受。
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x0D, 0, 0, 0x30], 0x0D),
            Some((0, false))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 5, 0x00, 0x00], 0x07),
            Some((50, false))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 7, 0x21, 0x00], 0x07),
            Some((90, true))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 5, 0x00, 0x00], 0x0D),
            None
        );
    }

    #[test]
    fn logitech_headset_voltage_maps_to_percent() {
        let reply = [0x11, 0xFF, 0x08, 0x0A, 0x0F, 0xA0, 0x03];
        assert_eq!(
            parse_headset_voltage(&reply, 0x08, 0x0A),
            Some((4000, true))
        );
        assert_eq!(parse_headset_voltage(&reply, 0x07, 0x01), None);
        assert_eq!(
            parse_headset_voltage(&[0x11, 0xFF, 0xFF, 0x00, 0x0F, 0xA0, 0x03], 0x08, 0x0A),
            None
        );
        assert_eq!(voltage_level(4000, G533_CURVE), Some(71));
        assert_eq!(voltage_level(5000, G533_CURVE), Some(100));
        assert_eq!(voltage_level(3000, G533_CURVE), None);
    }

    #[test]
    fn dead_cache_prunes_expired_and_stays_bounded() {
        let expired = "test-dead-expired";
        super::mark_dead_for(expired, std::time::Duration::ZERO);
        assert!(!super::is_dead(expired), "TTL=0 的条目读时即被清理");
        for i in 0..256 {
            super::mark_dead_for(
                &format!("test-dead-{i}"),
                std::time::Duration::from_secs(60),
            );
        }
        super::mark_dead_for("test-dead-overflow", std::time::Duration::from_secs(60));
        assert!(
            super::is_dead("test-dead-overflow"),
            "达到 256 条上限后清空并保留新条目"
        );
        for i in 0..256 {
            super::clear_dead(&format!("test-dead-{i}"));
        }
        super::clear_dead("test-dead-overflow");
    }
}
