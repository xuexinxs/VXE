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

use serde::{Deserialize, Serialize};

use crate::hid::{
    enum_interface_paths, hidpp_exchange_detailed, instance_of, interface_report_caps,
    HidppIoFailure,
};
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
/// GPW5U（PRO X3 SUPERSTRIKE）接收器 PID：单设备直通，只查槽位 1。
const GPW5U_RECEIVER_PID: u16 = 0xC54F;
/// GPW5U 有线 PID：只用直连槽位 `0xFF`。
const GPW5U_WIRED_PID: u16 = 0xC0A9;
/// GPW5U 的 HID++ 2.0 挂在厂商页 `0xFF43` 的 0301（短报告 7B）与 0302（长报告 20B）集合。
const GPW5U_USAGE_PAGE: u16 = 0xFF43;
const GPW5U_SHORT_USAGE: u16 = 0x0301;
const GPW5U_LONG_USAGE: u16 = 0x0302;
const GPW5U_SHORT_LEN: u16 = 7;
const GPW5U_LONG_LEN: u16 = 20;
/// 已知接收器 PID - 其中 Lightspeed/Bolt 长报告优先，Unifying/Nano 短报告优先。
const KNOWN_RECEIVER_PIDS: &[u16] = &[
    0xC517, 0xC518, 0xC51A, 0xC51B, 0xC521, 0xC525, 0xC526, 0xC52B, 0xC52E, 0xC52F, 0xC531,
    0xC532, 0xC534, 0xC537, 0xC539, 0xC53A, 0xC53F, 0xC541, 0xC542, 0xC543, 0xC545, 0xC547,
    0xC548, 0xC54D, 0xC54F,
];
/// Unifying / Nano 接收器常只在 7B 短接口应答，有短集合时优先短报告并跳过长集合。
const SHORT_PREFERRED_PIDS: &[u16] = &[
    0xC517, 0xC518, 0xC51A, 0xC51B, 0xC521, 0xC525, 0xC526, 0xC52B, 0xC52E, 0xC52F, 0xC531,
    0xC532, 0xC534, 0xC537, 0xC542,
];
/// 已知有线直连鼠标 PID（只探直连 0xFF，不遍历接收器槽位）。
const KNOWN_WIRED_PIDS: &[u16] = &[0xC0A8, 0xC0A9];
/// 已知纯 HID++ 2.0 接收器/有线设备：无 HID++ 1.0 老寄存器回退，空槽不白等短集合。
const MODERN_HIDPP2_PIDS: &[u16] = &[
    0xC0A8, 0xC0A9, 0xC539, 0xC53A, 0xC53F, 0xC541, 0xC543, 0xC545, 0xC547, 0xC54D, 0xC54F,
];
/// 死端点负缓存：打不通的槽位两分钟内不再试。
const DEAD_ENDPOINT_TTL: Duration = Duration::from_secs(120);
/// 确认只报电压的设备永远出不了百分比，用长冷却避免反复探测。
const VOLTAGE_ONLY_TTL: Duration = Duration::from_secs(3600);
/// 单次问答超时：已知偏好时同格式重试 2 次共 0.35s，覆盖 100~300ms 唤醒且空槽不阻塞。
const EXCHANGE_TIMEOUT_MS: u32 = 175;
/// HID++ 1.0 老寄存器读超时。
const OLD_REGISTER_TIMEOUT_MS: u32 = 250;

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
    ("PRO X3 SUPERSTRIKE", "GPW5U GPW5 Ultra PRO X3", DeviceKind::Mouse),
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

/// 接口在场但读不到电量的原因分档（仅由 HID++ 问答链路产生）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlockedReason {
    /// HID++ 读写句柄打开失败（共享冲突等），带 Win32 错误码。
    OpenFailed { win32: u32 },
    /// 接口已打开但查询帧未写满。
    WriteFailed,
    /// 查询帧已写出，等待窗口内未收到匹配应答。
    ReadTimeout,
}

impl BlockedReason {
    fn rank(self) -> u8 {
        match self {
            BlockedReason::OpenFailed { .. } => 3,
            BlockedReason::WriteFailed => 2,
            BlockedReason::ReadTimeout => 1,
        }
    }

    /// 行内原因摘要与弹层摘要用文案（带 Win32 错误码）。
    pub fn summary(self) -> String {
        match self {
            BlockedReason::OpenFailed { win32 } => {
                format!("接口被其他程序占用（Win32 {win32}）")
            }
            BlockedReason::WriteFailed => "写查询帧失败".to_string(),
            BlockedReason::ReadTimeout => "读超时".to_string(),
        }
    }

    /// 试读状态行文案。
    pub fn probe_text(self) -> String {
        match self {
            BlockedReason::OpenFailed { .. } => "读不到 · 接口被占用".to_string(),
            BlockedReason::WriteFailed => "读不到 · 写帧失败".to_string(),
            BlockedReason::ReadTimeout => "读不到 · 读超时".to_string(),
        }
    }
}

fn merge_blocked(current: Option<BlockedReason>, next: BlockedReason) -> Option<BlockedReason> {
    match current {
        None => Some(next),
        Some(previous) if next.rank() > previous.rank() => Some(next),
        Some(previous) => Some(previous),
    }
}

fn blocked_from_io(error: HidppIoFailure) -> BlockedReason {
    match error {
        HidppIoFailure::OpenFailed { win32 } if win32 != 0 => BlockedReason::OpenFailed { win32 },
        HidppIoFailure::OpenFailed { .. } => BlockedReason::ReadTimeout,
        HidppIoFailure::WriteFailed => BlockedReason::WriteFailed,
        HidppIoFailure::ReadTimeout => BlockedReason::ReadTimeout,
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct SlotTrace {
    failure: Option<BlockedReason>,
}

impl SlotTrace {
    fn record(&mut self, reason: BlockedReason) {
        self.failure = merge_blocked(self.failure, reason);
    }

    fn record_io(&mut self, error: HidppIoFailure) {
        self.record(blocked_from_io(error));
    }

    fn has_failure(&self) -> bool {
        self.failure.is_some()
    }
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
    /// 正常读取的电量；`blocked` 为 `Some` 时无读数。
    pub level: Option<u8>,
    pub charging: bool,
    /// 在场但读不到电量时的原因；正常条目为 `None`。
    pub blocked: Option<BlockedReason>,
    /// 接口路径里的 VID/PID（大写），供阻塞条目解析型号与摘要。
    pub vid: String,
    pub pid: String,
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

fn remember_report_preference(path: &str, long: bool) {
    let mut preferences = lock(REPORT_PREFERENCE.get_or_init(|| Mutex::new(HashMap::new())));
    // Paths change when devices move ports; keep the table bounded.
    if preferences.len() >= 64 && !preferences.contains_key(path) {
        preferences.clear();
    }
    preferences.insert(path.to_string(), long);
}

fn exchange_detailed(path: &str, request: &FrameRequest) -> Result<Vec<u8>, BlockedReason> {
    if crate::discover::scan_should_abort() {
        return Err(BlockedReason::ReadTimeout);
    }
    let preference = REPORT_PREFERENCE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(path)
        .copied();
    let mut failure: Option<BlockedReason> = None;
    for long in report_attempts(preference) {
        if crate::discover::scan_should_abort() {
            break;
        }
        let frame = build_report(
            long,
            request.dev_idx,
            request.feat_idx,
            request.func,
            request.params,
        );
        match hidpp_exchange_detailed(path, &frame, EXCHANGE_TIMEOUT_MS, long) {
            Ok(response) => {
                remember_report_preference(path, long);
                return Ok(response);
            }
            Err(error) => failure = merge_blocked(failure, blocked_from_io(error)),
        }
    }
    Err(failure.unwrap_or(BlockedReason::ReadTimeout))
}

fn exchange_with(path: &str, request: &FrameRequest, trace: &mut SlotTrace) -> Option<Vec<u8>> {
    match exchange_detailed(path, request) {
        Ok(response) => Some(response),
        Err(reason) => {
            trace.record(reason);
            None
        }
    }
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
/// 载荷从 `[4]` 起为 `[percent, level_flags, charging_status, external_power]`：
/// `[4]` 电量、`[5]` 档位标志、`[6]` 充电状态、`[7]` 外部供电（0 无 / 1 有线 / 2 无线）。
/// 状态 1 充电、2 慢充算充电；3 满电只在外部供电为 1/2 且电量为 100 或 0 时算充电；
/// 4 充电错误及其余状态不算充电。
fn parse_unified_battery(resp: &[u8]) -> Option<(u8, bool)> {
    if is_error(resp) {
        return None;
    }
    let level = *resp.get(4)?;
    if level > 100 {
        return None;
    }
    let status = *resp.get(6)?;
    let external_power = resp.get(7).copied().unwrap_or(0);
    let charging = match status {
        1 | 2 => true,
        3 => matches!(external_power, 1 | 2) && matches!(level, 0 | 100),
        _ => false,
    };
    Some((level, charging))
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

fn probe_feature_state_with(
    path: &str,
    dev_idx: u8,
    feature: u16,
    trace: &mut SlotTrace,
) -> FeatureProbe {
    let Some(response) = exchange_with(
        path,
        &FrameRequest {
            dev_idx,
            feat_idx: ROOT_FEATURE_INDEX,
            func: 0,
            params: &feature.to_be_bytes(),
        },
        trace,
    ) else {
        return FeatureProbe::Silent;
    };
    match parse_feature_index(&response) {
        Some(index) => FeatureProbe::Found(index),
        None => FeatureProbe::Unsupported,
    }
}

fn probe_feature_with(
    path: &str,
    dev_idx: u8,
    feature: u16,
    trace: &mut SlotTrace,
) -> Option<u8> {
    match probe_feature_state_with(path, dev_idx, feature, trace) {
        FeatureProbe::Found(index) => Some(index),
        FeatureProbe::Unsupported | FeatureProbe::Silent => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeatureProbe {
    Found(u8),
    Unsupported,
    Silent,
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

/// 分块名读取可能失败（部分固件带 offset 的 fn1 回 ERROR，只支持空参整名）；
/// 空参回退读到更完整/更长名字时优先采用。
fn choose_firmware_name(chunked: Option<String>, fallback: Option<String>) -> Option<String> {
    match (chunked, fallback) {
        (Some(current), Some(alternative)) if alternative.len() > current.len() => {
            Some(alternative)
        }
        (Some(current), _) => Some(current),
        (None, Some(alternative)) => Some(alternative),
        (None, None) => None,
    }
}

/// 读 0x0005 固件名/类型 + 0x0003 unit ID；设备不支持或读不到时为 `None`。
fn read_identity_with(path: &str, dev_idx: u8, trace: &mut SlotTrace) -> Option<Identity> {
    let mut name = None;
    let mut kind = None;
    if let Some(index) = probe_feature_with(path, dev_idx, FEATURE_DEVICE_NAME, trace) {
        let length = exchange_with(
            path,
            &FrameRequest {
                dev_idx,
                feat_idx: index,
                func: 0,
                params: &[],
            },
            trace,
        )
        .as_deref()
        .and_then(parse_name_length);
        if let Some(length) = length {
            let raw = assemble_name(length, |offset| {
                exchange_with(
                    path,
                    &FrameRequest {
                        dev_idx,
                        feat_idx: index,
                        func: 1,
                        params: &[offset],
                    },
                    trace,
                )
                .as_deref()
                .and_then(|resp| parse_name_chunk(resp, length - usize::from(offset)))
            });
            let mut decoded = decode_firmware_name(&raw);
            if raw.len() < length || decoded.is_none() {
                let fallback = exchange_with(
                    path,
                    &FrameRequest {
                        dev_idx,
                        feat_idx: index,
                        func: 1,
                        params: &[],
                    },
                    trace,
                )
                .as_deref()
                .and_then(|resp| parse_name_chunk(resp, length))
                .and_then(|bytes| decode_firmware_name(&bytes));
                decoded = choose_firmware_name(decoded, fallback);
            }
            name = decoded;
        }
        kind = exchange_with(
            path,
            &FrameRequest {
                dev_idx,
                feat_idx: index,
                func: 2,
                params: &[],
            },
            trace,
        )
        .as_deref()
        .and_then(parse_kind);
    }
    let unit = probe_feature_with(path, dev_idx, FEATURE_DEVICE_INFO, trace).and_then(|index| {
        exchange_with(
            path,
            &FrameRequest {
                dev_idx,
                feat_idx: index,
                func: 0,
                params: &[],
            },
            trace,
        )
        .as_deref()
        .and_then(parse_unit_id)
    });
    (name.is_some() || kind.is_some() || unit.is_some()).then_some(Identity { name, kind, unit })
}

/// 按槽位缓存身份探测结果，避免每次刷新重复读名。
///
/// 打开/写/超时等传输失败不写入身份缓存，驱动退出后下一次扫描可立刻恢复。
fn identity_of(path: &str, dev_idx: u8) -> Option<Identity> {
    let key = format!("{path}#{dev_idx}");
    if let Some(state) = lock(slots()).get(&key)
        && state.identity_probed
    {
        return state.identity.clone();
    }
    let mut trace = SlotTrace::default();
    let identity = read_identity_with(path, dev_idx, &mut trace);
    if !trace.has_failure()
        && let Some(state) = lock(slots()).get_mut(&key)
    {
        state.identity = identity.clone();
        state.identity_probed = true;
    }
    identity
}

/// 只读身份缓存（阻塞条目补充固件名，不重新发起 HID++ 问答）。
fn cached_identity_of(path: &str, dev_idx: u8) -> Option<Identity> {
    let key = format!("{path}#{dev_idx}");
    lock(slots())
        .get(&key)
        .filter(|state| state.identity_probed)
        .and_then(|state| state.identity.clone())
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

/// 死端点记录：打不通的时刻 + 冷却时长 + 原因（供阻塞条目复现）。
struct DeadSlot {
    at: Instant,
    ttl: Duration,
    reason: Option<BlockedReason>,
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
#[cfg(test)]
fn is_dead(key: &str) -> bool {
    dead_entry(key).is_some()
}

/// 死端点缓存查询：`None` = 未命中；`Some(reason)` = 命中并带上次原因。
fn dead_entry(key: &str) -> Option<Option<BlockedReason>> {
    let mut guard = lock(dead());
    guard.retain(|_, slot| slot.at.elapsed() < slot.ttl);
    guard.get(key).map(|slot| slot.reason)
}

/// 记下打不通的槽位与它的冷却时长；按 TTL 清理过期条目并与 SLOTS 同样限制 256 条。
#[cfg(test)]
fn mark_dead_for(key: &str, ttl: Duration) {
    mark_dead_reason(key, ttl, None);
}

fn mark_dead_reason(key: &str, ttl: Duration, reason: Option<BlockedReason>) {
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
            reason,
        },
    );
}

/// 只有超时/无应答才进冷却；打开/写失败下次扫描立刻重试，避免驱动退出后被冷却掩盖。
fn should_cache_dead(reason: Option<BlockedReason>) -> bool {
    !matches!(
        reason,
        Some(BlockedReason::OpenFailed { .. } | BlockedReason::WriteFailed)
    )
}

fn mark_failed_slot(key: &str, ttl: Duration, reason: Option<BlockedReason>) {
    if should_cache_dead(reason) {
        mark_dead_reason(key, ttl, reason);
    }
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
fn read_headset_voltage(
    path: &str,
    curve: &HeadsetCurve,
    trace: &mut SlotTrace,
) -> Option<(u8, bool)> {
    let mut frame = vec![0u8; 20];
    frame[0] = LONG_REPORT_ID;
    frame[1] = DIRECT_DEVICE_INDEX;
    frame[2] = curve.register;
    frame[3] = curve.offset;
    let response = match hidpp_exchange_detailed(path, &frame, EXCHANGE_TIMEOUT_MS, true) {
        Ok(response) => response,
        Err(error) => {
            trace.record_io(error);
            return None;
        }
    };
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
            // HID++ 1.0 老 Unifying 档位：7/6/5/4/3/2/1 → 90/50/50/20/20/5/5；
            // 0x21/0x24/0x25 充电，0x22/0x26 满电（0x23 为充电错误）。
            let full = matches!(p1, 0x22 | 0x26);
            let charging = full || matches!(p1, 0x21 | 0x24 | 0x25);
            let level = if full {
                Some(100)
            } else {
                match p0 {
                    7 => Some(90),
                    6 | 5 => Some(50),
                    4 | 3 => Some(20),
                    2 | 1 => Some(5),
                    _ => None,
                }
            };
            match level {
                Some(level) => Some((level, charging)),
                // 未知档位但正在充电：保留 0 以便上层沿用上次电量。
                None if charging => Some((0, true)),
                None => None,
            }
        }
        _ => None,
    }
}

fn read_old_register(
    path: &str,
    dev_idx: u8,
    register: u8,
    trace: &mut SlotTrace,
) -> Option<(u8, bool)> {
    let resp = match crate::hid::hidpp_old_register_detailed(
        path,
        dev_idx,
        register,
        OLD_REGISTER_TIMEOUT_MS,
    ) {
        Ok(resp) => resp,
        Err(error) => {
            trace.record_io(error);
            return None;
        }
    };
    old_register_reading(&resp, register)
}

fn try_old_register(
    path: &str,
    dev_idx: u8,
    trace: &mut SlotTrace,
) -> Option<(u8, (u8, bool))> {
    for register in [0x0Du8, 0x07u8] {
        let resp = match crate::hid::hidpp_old_register_detailed(
            path,
            dev_idx,
            register,
            OLD_REGISTER_TIMEOUT_MS,
        ) {
            Ok(resp) => resp,
            Err(error) => {
                trace.record_io(error);
                return None;
            }
        };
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SlotOutcome {
    reading: Option<(u8, bool)>,
    reason: Option<BlockedReason>,
}

impl SlotOutcome {
    fn ok(reading: (u8, bool)) -> Self {
        Self {
            reading: Some(reading),
            reason: None,
        }
    }

    fn missed(reason: Option<BlockedReason>) -> Self {
        Self {
            reading: None,
            reason,
        }
    }
}

fn keep_last_level(reading: (u8, bool), last: Option<(u8, bool)>) -> (u8, bool) {
    if reading.0 == 0
        && reading.1
        && let Some((level, _)) = last.filter(|(level, _)| *level > 0)
    {
        return (level, true);
    }
    reading
}

fn retain_last_level(key: &str, reading: (u8, bool)) -> (u8, bool) {
    if reading.0 != 0 || !reading.1 {
        return reading;
    }
    let last = lock(slots()).get(key).and_then(|state| state.last);
    keep_last_level(reading, last)
}

/// 向一个槽位读电量；无读数时带回分档失败原因（不支持/空槽可为 `None`）。
fn read_slot(channel: &HidppChannel, dev_idx: u8) -> SlotOutcome {
    if crate::discover::scan_should_abort() {
        return SlotOutcome::missed(None);
    }
    let key = format!("{}#{dev_idx}", channel.path);
    if let Some(reason) = dead_entry(&key) {
        return SlotOutcome::missed(reason);
    }
    let path = channel.path.as_str();
    let legacy_path = channel.legacy_path.as_deref().unwrap_or(path);
    let mut trace = SlotTrace::default();

    // 直连的“电压-only”耳机走 HID++ 1.0 寄存器读，按型号曲线折算。
    if dev_idx == DIRECT_DEVICE_INDEX
        && let Some(curve) = headset_curve_of(path)
    {
        let reading = read_headset_voltage(path, curve, &mut trace);
        if reading.is_none() {
            mark_failed_slot(&key, DEAD_ENDPOINT_TTL, trace.failure);
            return SlotOutcome::missed(trace.failure);
        }
        clear_dead(&key);
        return SlotOutcome::ok(reading.expect("checked above"));
    }

    // 1) 特性发现（带缓存）。
    let cached = {
        let guard = lock(slots());
        guard
            .get(&key)
            .map(|state| (state.unified_index, state.status_index, state.old_register))
    };
    if let Some((None, None, Some(register))) = cached {
        let reading = read_old_register(legacy_path, dev_idx, register, &mut trace);
        let Some(reading) = reading else {
            mark_failed_slot(&key, DEAD_ENDPOINT_TTL, trace.failure);
            return SlotOutcome::missed(trace.failure);
        };
        let reading = retain_last_level(&key, reading);
        clear_dead(&key);
        if let Some(state) = lock(slots()).get_mut(&key)
            && reading.0 > 0
        {
            state.last = Some(reading);
        }
        return SlotOutcome::ok(reading);
    }
    let (unified_index, status_index) = match cached {
        Some((unified, status, _)) if unified.is_some() || status.is_some() => (unified, status),
        _ => {
            // 先只探 `0x1004`：完全无应答即空槽/休眠，跳过其余特性与老寄存器以免白等。
            // 有应答（错误帧/不支持）才继续 `0x1000`/`0x1001` 与 HID++ 1.0 老寄存器回退。
            let (unified, status, voltage_only) =
                match probe_feature_state_with(path, dev_idx, FEATURE_UNIFIED_BATTERY, &mut trace)
                {
                    FeatureProbe::Found(index) => (Some(index), None, false),
                    FeatureProbe::Unsupported => {
                        match probe_feature_state_with(
                            path,
                            dev_idx,
                            FEATURE_BATTERY_STATUS,
                            &mut trace,
                        ) {
                            FeatureProbe::Found(index) => (None, Some(index), false),
                            FeatureProbe::Unsupported => {
                                match probe_feature_state_with(
                                    path,
                                    dev_idx,
                                    FEATURE_VOLTAGE_STATUS,
                                    &mut trace,
                                ) {
                                    FeatureProbe::Found(index) => {
                                        let confirmed = exchange_with(
                                            path,
                                            &FrameRequest {
                                                dev_idx,
                                                feat_idx: index,
                                                func: 0,
                                                params: &[],
                                            },
                                            &mut trace,
                                        )
                                        .as_deref()
                                        .and_then(parse_voltage_mv)
                                        .is_some();
                                        (None, None, confirmed)
                                    }
                                    _ => (None, None, false),
                                }
                            }
                            FeatureProbe::Silent => (None, None, false),
                        }
                    }
                    FeatureProbe::Silent => (None, None, false),
                };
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
                // HID++ 1.0 老 Unifying 设备没有特性表，回退短集合读寄存器 0x0D / 0x07；
                // 已知纯 HID++2 接收器/有线设备跳过，避免空槽/拒绝时白等。
                if should_try_old_register(channel)
                    && let Some((register, reading)) =
                        try_old_register(legacy_path, dev_idx, &mut trace)
                {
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
                            last: (reading.0 > 0).then_some(reading),
                            identity: None,
                            identity_probed: false,
                        },
                    );
                    drop(guard);
                    clear_dead(&key);
                    return SlotOutcome::ok(reading);
                }
                // 只报电压的设备不伪造百分比；确认只报电压的设备用长冷却避免反复探测，
                // 没应答的只是暂时打不通，走常规两分钟退避。
                let ttl = if voltage_only {
                    VOLTAGE_ONLY_TTL
                } else {
                    DEAD_ENDPOINT_TTL
                };
                mark_failed_slot(&key, ttl, trace.failure);
                return SlotOutcome::missed(trace.failure);
            }
            (unified, status)
        }
    };

    let reading = match unified_index {
        Some(index) => {
            let Some(resp) = exchange_with(
                path,
                &FrameRequest {
                    dev_idx,
                    feat_idx: index,
                    func: 1,
                    params: &[],
                },
                &mut trace,
            ) else {
                mark_failed_slot(&key, DEAD_ENDPOINT_TTL, trace.failure);
                return SlotOutcome::missed(trace.failure);
            };
            parse_unified_battery(&resp)
        }
        None => {
            let Some(index) = status_index else {
                return SlotOutcome::missed(None);
            };
            let Some(resp) = exchange_with(
                path,
                &FrameRequest {
                    dev_idx,
                    feat_idx: index,
                    func: 0,
                    params: &[],
                },
                &mut trace,
            ) else {
                mark_failed_slot(&key, DEAD_ENDPOINT_TTL, trace.failure);
                return SlotOutcome::missed(trace.failure);
            };
            parse_battery_status(&resp)
        }
    };
    let Some(reading) = reading else {
        mark_failed_slot(&key, DEAD_ENDPOINT_TTL, trace.failure);
        return SlotOutcome::missed(trace.failure);
    };
    let reading = retain_last_level(&key, reading);
    clear_dead(&key);
    if let Some(state) = lock(slots()).get_mut(&key)
        && reading.0 > 0
    {
        state.last = Some(reading);
    }
    SlotOutcome::ok(reading)
}

/// GPW5U 的 FF43 HID++ 2.0 集合类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gpw5uReport {
    /// `FF43:0302`：20 字节长报告（`0x11`）。
    Long,
    /// `FF43:0301`：7 字节短报告（`0x10`）。
    Short,
}

fn is_gpw5u_pid(pid: Option<u16>) -> bool {
    matches!(pid, Some(GPW5U_RECEIVER_PID) | Some(GPW5U_WIRED_PID))
}

/// 从 `HidP_GetCaps` 读到的能力判断是否 GPW5U 的 HID++ 2.0 集合。
///
/// 只接受 `FF43:0302`（in/out 20 字节）与 `FF43:0301`（in/out 7 字节）；
/// 同 PID 的 `0001`/`000C` 等传统集合一律返回 `None`。
fn gpw5u_report_kind(caps: (u16, u16, u16, u16, u16)) -> Option<Gpw5uReport> {
    let (usage_page, usage, in_len, out_len, _feat_len) = caps;
    if usage_page != GPW5U_USAGE_PAGE {
        return None;
    }
    match (usage, in_len, out_len) {
        (GPW5U_LONG_USAGE, GPW5U_LONG_LEN, GPW5U_LONG_LEN) => Some(Gpw5uReport::Long),
        (GPW5U_SHORT_USAGE, GPW5U_SHORT_LEN, GPW5U_SHORT_LEN) => Some(Gpw5uReport::Short),
        _ => None,
    }
}

/// 按设备实例选路：同一实例同时有 0302 与 0301 时只保留 0302（长报告）；
/// 只有 0301 时才用 0301。返回顺序为候选首次出现的顺序。
#[cfg(test)]
fn pick_gpw5u_report_paths(
    candidates: Vec<(String, String, Gpw5uReport)>,
) -> Vec<(String, Gpw5uReport)> {
    let mut chosen: Vec<(String, String, Gpw5uReport)> = Vec::new();
    for (path, instance, report) in candidates {
        if let Some(existing) = chosen.iter_mut().find(|entry| entry.1 == instance) {
            if existing.2 == Gpw5uReport::Short && report == Gpw5uReport::Long {
                existing.0 = path;
                existing.2 = report;
            }
            continue;
        }
        chosen.push((path, instance, report));
    }
    chosen
        .into_iter()
        .map(|(path, _, report)| (path, report))
        .collect()
}

/// 标准 FF00 HID++ 集合分类：usage 0001 短报告(≥7B)、0002 长报告(≥20B)。
fn ff00_collection_format(caps: (u16, u16, u16, u16, u16)) -> Option<Gpw5uReport> {
    let (usage_page, usage, in_len, out_len, _) = caps;
    if usage_page != 0xFF00 {
        return None;
    }
    match usage {
        0x0001 if in_len >= GPW5U_SHORT_LEN && out_len >= GPW5U_SHORT_LEN => {
            Some(Gpw5uReport::Short)
        }
        0x0002 if in_len >= GPW5U_LONG_LEN && out_len >= GPW5U_LONG_LEN => {
            Some(Gpw5uReport::Long)
        }
        _ => None,
    }
}

/// 046D 集合筛选：GPW5U 只认 FF43 透传；其他罗技设备只认标准 FF00:0001/0002。
fn classify_hidpp_collection(
    pid: Option<u16>,
    caps: (u16, u16, u16, u16, u16),
) -> Option<(Gpw5uReport, bool)> {
    if is_gpw5u_pid(pid) {
        gpw5u_report_kind(caps).map(|report| (report, true))
    } else {
        ff00_collection_format(caps).map(|report| (report, false))
    }
}

/// 一个物理 HID++ 实例的问答通道。
#[derive(Debug, Clone, PartialEq, Eq)]
struct HidppChannel {
    instance: String,
    /// 实际问答路径：长报告集合优先，只剩短集合时才用短路径。
    path: String,
    /// 设备地址/实例使用的路径：普通设备保留枚举首见路径兼容旧配置；GPW5U 用选中的 FF43 路径。
    addr_path: String,
    /// FF00:0001 短集合路径；仅 HID++ 1.0 老寄存器回退使用。
    legacy_path: Option<String>,
    format: Gpw5uReport,
    pid: Option<u16>,
    gpw5u: bool,
}

impl HidppChannel {
    fn report_len(&self) -> u16 {
        match self.format {
            Gpw5uReport::Long => GPW5U_LONG_LEN,
            Gpw5uReport::Short => GPW5U_SHORT_LEN,
        }
    }

    fn collection_label(&self) -> String {
        if self.gpw5u {
            match self.format {
                Gpw5uReport::Long => format!("FF43:0302 · {}B", GPW5U_LONG_LEN),
                Gpw5uReport::Short => format!("FF43:0301 · {}B", GPW5U_SHORT_LEN),
            }
        } else {
            match self.format {
                Gpw5uReport::Long => format!("FF00:0002 · {}B", GPW5U_LONG_LEN),
                Gpw5uReport::Short => format!("FF00:0001 · {}B", GPW5U_SHORT_LEN),
            }
        }
    }
}

/// 按 caps 长度得到的报告格式偏好：默认长报告优先（20B 长集合），
/// Unifying/Nano 等只在短接口应答的接收器优先 7B 短集合。
fn preferred_collection_format(pid: Option<u16>) -> Gpw5uReport {
    if pid.is_some_and(|pid| SHORT_PREFERRED_PIDS.contains(&pid)) {
        Gpw5uReport::Short
    } else {
        Gpw5uReport::Long
    }
}

/// 从枚举路径筛出 HID++ 集合并按物理实例合并；同实例优先长报告集合。
fn pick_hidpp_channels(
    paths: &[String],
    caps_of: &mut dyn FnMut(&str) -> Option<(u16, u16, u16, u16, u16)>,
) -> Vec<HidppChannel> {
    let mut channels: Vec<HidppChannel> = Vec::new();
    for path in paths {
        if crate::discover::scan_should_abort() {
            break;
        }
        if vid_of(path).as_deref() != Some(LOGITECH_VID) {
            continue;
        }
        let pid = pid_of(path);
        let Some(caps) = caps_of(path) else {
            continue;
        };
        let Some((format, gpw5u)) = classify_hidpp_collection(pid, caps) else {
            continue;
        };
        let instance = instance_of(path);
        if let Some(channel) = channels
            .iter_mut()
            .find(|channel| channel.instance == instance)
        {
            if !gpw5u && format == Gpw5uReport::Short {
                channel.legacy_path = Some(path.clone());
            }
            // 长报告优先；Unifying/Nano 这类只在短接口应答的接收器短报告优先。
            let preferred = preferred_collection_format(pid);
            if format == preferred && channel.format != preferred {
                channel.path = path.clone();
                channel.format = format;
            }
            if gpw5u {
                channel.gpw5u = true;
                if channel.format == Gpw5uReport::Long {
                    channel.addr_path = channel.path.clone();
                }
            }
            continue;
        }
        channels.push(HidppChannel {
            instance,
            path: path.clone(),
            addr_path: path.clone(),
            legacy_path: (!gpw5u && format == Gpw5uReport::Short).then(|| path.clone()),
            format,
            pid,
            gpw5u,
        });
    }
    channels
}

fn hidpp_channels(paths: &[String]) -> Vec<HidppChannel> {
    pick_hidpp_channels(paths, &mut interface_report_caps)
}

/// 按 caps 长度得到的报告格式偏好：20B 长集合用长报告，7B 短集合用短报告。
fn initial_report_preference(format: Gpw5uReport) -> bool {
    format == Gpw5uReport::Long
}

fn should_try_old_register(channel: &HidppChannel) -> bool {
    !channel.gpw5u
        && channel.legacy_path.is_some()
        && !channel
            .pid
            .is_some_and(|pid| MODERN_HIDPP2_PIDS.contains(&pid))
}

static DEAD_COLLECTION_SIGNATURE: OnceLock<Mutex<Option<Vec<String>>>> = OnceLock::new();

/// 记住上次枚举到的 HID++ 集合签名；热插拔/有线无线切换导致集合变化时清 DEAD 缓存。
fn refresh_dead_cache_on_collection_change(channels: &[HidppChannel]) {
    let mut keys: Vec<String> = Vec::new();
    for channel in channels {
        keys.push(channel.path.clone());
        keys.push(channel.addr_path.clone());
        if let Some(legacy) = &channel.legacy_path {
            keys.push(legacy.clone());
        }
    }
    keys.sort();
    keys.dedup();
    let mut guard = lock(DEAD_COLLECTION_SIGNATURE.get_or_init(|| Mutex::new(None)));
    if guard.as_deref() != Some(keys.as_slice()) {
        if guard.is_some() {
            lock(dead()).clear();
        }
        *guard = Some(keys);
    }
}

/// 一个接口的槽位查询计划。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SlotPlan {
    /// 直连设备槽位（`0xFF`，不占接收器互斥）。
    direct: Option<u8>,
    /// 接收器槽位（共享资源，查询前要拿跨进程互斥）。
    receiver: Vec<u8>,
}

impl SlotPlan {
    #[cfg(test)]
    fn slots(&self) -> Vec<u8> {
        self.direct
            .into_iter()
            .chain(self.receiver.iter().copied())
            .collect()
    }
}

/// 已知接收器只探槽位 1..=6（C54F 单设备直通只查槽位 1），不浪费直连 0xFF；
/// 已知有线直连（C0A8/C0A9）只探直连 0xFF；未知罗技设备保持直连 + 接收器槽位。
fn slot_plan(pid: Option<u16>) -> SlotPlan {
    match pid {
        Some(GPW5U_RECEIVER_PID) => SlotPlan {
            direct: None,
            receiver: vec![1],
        },
        Some(pid) if pid == GPW5U_WIRED_PID || KNOWN_WIRED_PIDS.contains(&pid) => SlotPlan {
            direct: Some(DIRECT_DEVICE_INDEX),
            receiver: Vec::new(),
        },
        Some(pid) if KNOWN_RECEIVER_PIDS.contains(&pid) => SlotPlan {
            direct: None,
            receiver: (1..=MAX_SLOT).collect(),
        },
        _ => SlotPlan {
            direct: Some(DIRECT_DEVICE_INDEX),
            receiver: (1..=MAX_SLOT).collect(),
        },
    }
}

fn choose_blocked(
    plan: &SlotPlan,
    failures: &[(u8, BlockedReason)],
) -> Option<(u8, BlockedReason)> {
    if failures.is_empty() {
        return None;
    }
    let merged = failures.iter().fold(None, |acc, (_, reason)| {
        merge_blocked(acc, *reason)
    })?;
    let mut order: Vec<u8> = Vec::new();
    if let Some(direct) = plan.direct {
        order.push(direct);
    }
    order.extend(plan.receiver.iter().copied());
    let position = |dev_idx: &u8| {
        order
            .iter()
            .position(|candidate| candidate == dev_idx)
            .unwrap_or(usize::MAX)
    };
    let chosen = failures
        .iter()
        .filter(|(_, reason)| reason.rank() == merged.rank())
        .min_by_key(|(dev_idx, _)| position(dev_idx))
        .or_else(|| failures.iter().min_by_key(|(dev_idx, _)| position(dev_idx)))?;
    Some((chosen.0, merged))
}

fn read_planned_path(channel: &HidppChannel, emit: &mut dyn FnMut(HidppDevice)) {
    let plan = slot_plan(channel.pid);
    let mut any_reading = false;
    let mut failures: Vec<(u8, BlockedReason)> = Vec::new();
    // 直连设备不占接收器槽位，不用 Mutex。
    if let Some(dev_idx) = plan.direct {
        let outcome = read_slot(channel, dev_idx);
        match outcome.reading {
            Some((level, charging)) => {
                any_reading = true;
                emit(device_of(channel, dev_idx, level, charging));
            }
            None => {
                if let Some(reason) = outcome.reason {
                    failures.push((dev_idx, reason));
                }
            }
        }
    }
    if !plan.receiver.is_empty() {
        // 接收器槽位是共享资源：拿不到跨进程互斥就跳过，别和 G HUB 抢。
        let Some(_guard) = lock_receiver_query() else {
            return;
        };
        for dev_idx in &plan.receiver {
            if crate::discover::scan_should_abort() {
                break;
            }
            let outcome = read_slot(channel, *dev_idx);
            match outcome.reading {
                Some((level, charging)) => {
                    any_reading = true;
                    emit(device_of(channel, *dev_idx, level, charging));
                }
                None => {
                    if let Some(reason) = outcome.reason {
                        failures.push((*dev_idx, reason));
                    }
                }
            }
        }
    }
    if !any_reading
        && !crate::discover::scan_should_abort()
        && let Some((dev_idx, reason)) = choose_blocked(&plan, &failures)
    {
        emit(blocked_device_of(channel, dev_idx, reason));
    }
}

/// 扫描全部在场的罗技 HID++ 设备，每找到一个即回调（扫描超时时可保留已找到结果）。
///
/// 只对 FF00:0001/0002 集合问答（GPW5U 保留 FF43 透传），同实例优先长报告集合；
/// 接收器按 PID 计划探槽位（已知接收器不探 0xFF，有线直连只探 0xFF）；
/// 打不通的槽位进死端点缓存两分钟；接口集合变化（热插拔/有线无线切换）时清 DEAD 缓存。
pub fn scan_with(mut emit: impl FnMut(HidppDevice)) {
    let paths = enum_interface_paths(&HID_INTERFACE_GUID);
    let channels = hidpp_channels(&paths);
    refresh_dead_cache_on_collection_change(&channels);
    for channel in &channels {
        if crate::discover::scan_should_abort() {
            break;
        }
        // 按 caps 长度预置报告格式偏好（20B 长集合用 0x11 长报告，7B 短集合用 0x10 短报告）。
        remember_report_preference(&channel.path, initial_report_preference(channel.format));
        read_planned_path(channel, &mut emit);
    }
}

/// 当前在场的罗技 HID++ 设备。
pub fn read_all() -> Vec<HidppDevice> {
    let mut out = Vec::new();
    scan_with(|device| out.push(device));
    out
}

/// HID++ 诊断探测结果（供诊断阶段逐步展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HidppDiagOutcome {
    Reading { level: u8, charging: bool },
    Blocked(BlockedReason),
    Unavailable { detail: String },
    Offline { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidppDiagProbe {
    pub path: String,
    pub collection: String,
    pub report_len: u16,
    pub slot: u8,
    pub outcome: HidppDiagOutcome,
}

impl HidppDiagProbe {
    fn offline(path: &str, slot: u8, detail: impl Into<String>) -> Self {
        Self {
            path: path.to_string(),
            collection: String::new(),
            report_len: 0,
            slot,
            outcome: HidppDiagOutcome::Offline {
                detail: detail.into(),
            },
        }
    }
}

/// 诊断用：枚举目标路径、确认 HID++ 集合、只查询目标槽位。
pub fn diagnose_probe(addr: &str) -> HidppDiagProbe {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return HidppDiagProbe::offline(
            "",
            0,
            "配置缺少 HID++ 设备标识（instance 期望 路径#槽位）",
        );
    }
    let Some((path, slot_text)) = trimmed.rsplit_once('#') else {
        return HidppDiagProbe::offline(
            trimmed,
            0,
            "HID++ 实例缺少槽位（期望 路径#槽位）",
        );
    };
    let Ok(slot) = slot_text.parse::<u8>() else {
        return HidppDiagProbe::offline(trimmed, 0, "HID++ 实例槽位不是有效数字");
    };
    let present = enum_interface_paths(&HID_INTERFACE_GUID)
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(path));
    if !present {
        return HidppDiagProbe::offline(
            path,
            slot,
            "当前未枚举到配置的 HID 路径（接收器/设备离线或实例变化；保守不测其他路径）",
        );
    }
    if vid_of(path).as_deref() != Some(LOGITECH_VID) {
        return HidppDiagProbe {
            path: path.to_string(),
            collection: String::new(),
            report_len: 0,
            slot,
            outcome: HidppDiagOutcome::Unavailable {
                detail: "HID 路径在场，但不是罗技设备（接口 VID 不是 046D）".to_string(),
            },
        };
    }
    let paths = enum_interface_paths(&HID_INTERFACE_GUID);
    let channels = hidpp_channels(&paths);
    let Some(channel) = channels.iter().find(|channel| {
        channel.path.eq_ignore_ascii_case(path)
            || channel.addr_path.eq_ignore_ascii_case(path)
            || channel
                .legacy_path
                .as_deref()
                .is_some_and(|legacy| legacy.eq_ignore_ascii_case(path))
    }) else {
        return HidppDiagProbe {
            path: path.to_string(),
            collection: String::new(),
            report_len: 0,
            slot,
            outcome: HidppDiagOutcome::Unavailable {
                detail: "目标路径在场，但不是可用的 HID++ FF00/FF43 问答集合".to_string(),
            },
        };
    };
    let base = HidppDiagProbe {
        path: channel.path.clone(),
        collection: channel.collection_label(),
        report_len: channel.report_len(),
        slot,
        outcome: HidppDiagOutcome::Unavailable {
            detail: String::new(),
        },
    };
    let key = format!("{}#{slot}", channel.path);
    clear_dead(&key);
    let guard = if slot == DIRECT_DEVICE_INDEX {
        None
    } else {
        match lock_receiver_query() {
            Some(guard) => Some(guard),
            None => {
                return HidppDiagProbe {
                    outcome: HidppDiagOutcome::Unavailable {
                        detail: "HID++ 接收器查询跨进程互斥被占用（G HUB 或其他程序正在查询）"
                            .to_string(),
                    },
                    ..base
                };
            }
        }
    };
    let outcome = read_slot(channel, slot);
    drop(guard);
    let outcome = match outcome.reading {
        Some((level, charging)) => HidppDiagOutcome::Reading { level, charging },
        None => match outcome.reason {
            Some(reason) => HidppDiagOutcome::Blocked(reason),
            None => HidppDiagOutcome::Unavailable {
                detail: format!(
                    "HID++ 目标路径在场，但槽位 {slot} 本次未读到电量（设备未响应、错误应答或不支持电量特性）"
                ),
            },
        },
    };
    HidppDiagProbe { outcome, ..base }
}

/// 诊断用：只查询目标路径的目标槽位（地址形如 `路径#槽位`）。
pub fn diagnose_target(addr: &str) -> crate::diag::TargetProbe {
    use crate::diag::TargetProbe;
    let probe = diagnose_probe(addr);
    match probe.outcome {
        HidppDiagOutcome::Offline { detail } => TargetProbe::offline(detail),
        HidppDiagOutcome::Reading { level, charging } => TargetProbe::present(
            Ok(Some((level, charging))),
            format!(
                "HID++ API 读取槽位 {} 成功：电量 {level}%，充电={}（仅查询目标槽位）",
                probe.slot,
                if charging { "是" } else { "否" }
            ),
        ),
        HidppDiagOutcome::Blocked(reason) => TargetProbe::present(
            Err(format!("HID++ 槽位 {} 读取失败：{}", probe.slot, reason.summary())),
            format!(
                "HID++ 目标路径在场，但槽位 {} 本次未读到电量（{}）",
                probe.slot,
                reason.summary()
            ),
        ),
        HidppDiagOutcome::Unavailable { detail } => TargetProbe::present(
            Err(detail.clone()),
            format!("HID++ 目标路径在场，但槽位 {} 本次未读到电量：{detail}", probe.slot),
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

fn usable_logitech_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || crate::util::is_garbled(trimmed)
        || crate::util::is_generic_device_name(trimmed)
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.starts_with("罗技 Logitech") || trimmed.starts_with("罗技 ") || trimmed.starts_with("罗技")
    {
        return Some(trimmed.to_owned());
    }
    if lower == "logitech" {
        return None;
    }
    if lower.starts_with("logitech ") {
        let rest = trimmed[9..].trim();
        if rest.is_empty() {
            return None;
        }
        return Some(format!("罗技 Logitech {rest}"));
    }
    Some(format!("罗技 Logitech {trimmed}"))
}

fn fallback_id_label(vid: &str, pid: &str) -> String {
    match (vid.is_empty(), pid.is_empty()) {
        (false, false) => format!("罗技 Logitech {vid}:{pid} 设备"),
        (false, true) => format!("罗技 Logitech {vid} 设备"),
        _ => "罗技 Logitech 设备".to_string(),
    }
}

fn fallback_label_from_sources(
    pnp: Option<&str>,
    product: Option<&str>,
    model: Option<&str>,
    vid: &str,
    pid: &str,
) -> String {
    pnp.and_then(usable_logitech_name)
        .or_else(|| product.and_then(usable_logitech_name))
        .or_else(|| model.and_then(usable_logitech_name))
        .unwrap_or_else(|| fallback_id_label(vid, pid))
}

fn guess_kind_from_name(label: &str) -> Option<DeviceKind> {
    let lower = label.to_lowercase();
    if lower.contains("键盘") || lower.contains("keyboard") {
        Some(DeviceKind::Keyboard)
    } else if lower.contains("耳机")
        || lower.contains("耳塞")
        || lower.contains("headset")
        || lower.contains("earbuds")
    {
        Some(DeviceKind::Headset)
    } else if lower.contains("手柄") || lower.contains("gamepad") || lower.contains("controller") {
        Some(DeviceKind::Gamepad)
    } else if lower.contains("鼠标") || lower.contains("mouse") {
        Some(DeviceKind::Mouse)
    } else {
        None
    }
}

fn model_hint_for_ids(vid: &str, pid: &str) -> Option<(String, DeviceKind)> {
    if vid.is_empty() || pid.is_empty() {
        return None;
    }
    static MODELS: OnceLock<HashMap<String, vxe_core::battery::models::Model>> = OnceLock::new();
    let table = MODELS.get_or_init(|| {
        let (profiles, _) = vxe_core::battery::profiles::load(&[]);
        vxe_core::battery::models::load(&profiles)
    });
    let pick = vxe_core::battery::models::pick(vid, pid, "", None, "", table);
    let model = pick.selected.or_else(|| pick.candidates.first().copied())?;
    Some((model.label.clone(), DeviceKind::from_icon(&model.icon)))
}

fn fallback_name_for(channel: &HidppChannel) -> (String, Option<DeviceKind>) {
    let vid = vid_of(&channel.path).unwrap_or_default();
    let pid = pid_of(&channel.path)
        .map(|pid| format!("{pid:04X}"))
        .unwrap_or_default();
    let pnp = crate::hid::pnp_name_for_hid_path(&channel.path).or_else(|| {
        (channel.addr_path != channel.path)
            .then(|| crate::hid::pnp_name_for_hid_path(&channel.addr_path))
            .flatten()
    });
    let product = crate::hid::interface_product_string(&channel.path).or_else(|| {
        (channel.addr_path != channel.path)
            .then(|| crate::hid::interface_product_string(&channel.addr_path))
            .flatten()
    });
    let model = model_hint_for_ids(&vid, &pid);
    let label = fallback_label_from_sources(
        pnp.as_deref(),
        product.as_deref(),
        model.as_ref().map(|(label, _)| label.as_str()),
        &vid,
        &pid,
    );
    let kind = model
        .map(|(_, kind)| kind)
        .or_else(|| guess_kind_from_name(&label));
    (label, kind)
}

fn device_of(channel: &HidppChannel, dev_idx: u8, level: u8, charging: bool) -> HidppDevice {
    let addr = format!("{}#{dev_idx}", channel.addr_path);
    let wired = dev_idx == DIRECT_DEVICE_INDEX && !channel.path.to_ascii_lowercase().contains("vid&");
    let vid = vid_of(&channel.path).unwrap_or_default();
    let pid = pid_of(&channel.path)
        .map(|pid| format!("{pid:04X}"))
        .unwrap_or_default();
    if dev_idx == DIRECT_DEVICE_INDEX
        && let Some(curve) = headset_curve_of(&channel.path)
    {
        return HidppDevice {
            addr,
            label: format!("罗技 Logitech {} 耳机（HID++）", curve.model),
            kind: Some(DeviceKind::Headset),
            unit: None,
            wired,
            level: Some(level),
            charging,
            blocked: None,
            vid,
            pid,
        };
    }
    let identity = identity_of(&channel.path, dev_idx);
    let name = identity
        .as_ref()
        .and_then(|identity| identity.name.as_deref())
        .map(|name| clean_device_label(name, ""))
        .filter(|name| !name.is_empty());
    let label = name.unwrap_or_else(|| fallback_name_for(channel).0);
    HidppDevice {
        addr,
        label,
        kind: identity.as_ref().and_then(|identity| identity.kind),
        unit: identity.as_ref().and_then(|identity| identity.unit),
        wired,
        level: Some(level),
        charging,
        blocked: None,
        vid,
        pid,
    }
}

fn blocked_device_of(channel: &HidppChannel, dev_idx: u8, reason: BlockedReason) -> HidppDevice {
    let addr = format!("{}#{dev_idx}", channel.addr_path);
    let wired = dev_idx == DIRECT_DEVICE_INDEX && !channel.path.to_ascii_lowercase().contains("vid&");
    let vid = vid_of(&channel.path).unwrap_or_default();
    let pid = pid_of(&channel.path)
        .map(|pid| format!("{pid:04X}"))
        .unwrap_or_default();
    if dev_idx == DIRECT_DEVICE_INDEX
        && let Some(curve) = headset_curve_of(&channel.path)
    {
        return HidppDevice {
            addr,
            label: format!("罗技 Logitech {} 耳机（HID++）", curve.model),
            kind: Some(DeviceKind::Headset),
            unit: None,
            wired,
            level: None,
            charging: false,
            blocked: Some(reason),
            vid,
            pid,
        };
    }
    let identity = cached_identity_of(&channel.path, dev_idx);
    let name = identity
        .as_ref()
        .and_then(|identity| identity.name.as_deref())
        .map(|name| clean_device_label(name, ""))
        .filter(|name| !name.is_empty());
    let (label, fallback_kind) = match name {
        Some(name) => (
            name,
            identity
                .as_ref()
                .and_then(|identity| identity.kind)
                .or(Some(DeviceKind::Mouse)),
        ),
        None => {
            let (fallback, kind) = fallback_name_for(channel);
            (
                fallback,
                identity
                    .as_ref()
                    .and_then(|identity| identity.kind)
                    .or(kind),
            )
        }
    };
    HidppDevice {
        addr,
        label,
        kind: fallback_kind,
        unit: identity.as_ref().and_then(|identity| identity.unit),
        wired,
        level: None,
        charging: false,
        blocked: Some(reason),
        vid,
        pid,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BlockedReason, DIRECT_DEVICE_INDEX, DeviceKind, FEATURE_BATTERY_STATUS,
        FEATURE_UNIFIED_BATTERY, FEATURE_VOLTAGE_STATUS, G533_CURVE, Gpw5uReport, HidppDevice,
        HidppIoFailure, LONG_REPORT_ID, MAX_SLOT, NAME_MAX_LEN, SW_ID, assemble_name,
        blocked_from_io, build_report, build_request, choose_blocked, choose_firmware_name,
        classify_hidpp_collection, decode_firmware_name, dedupe_units, fallback_label_from_sources,
        ff00_collection_format, gpw5u_report_kind, initial_report_preference, keep_last_level,
        kind_from_device_type, merge_blocked, model_hint_for_ids, old_register_reading, parse_battery_status,
        parse_feature_index, parse_headset_voltage, parse_kind, parse_name_chunk, parse_name_length,
        parse_unit_id, parse_unified_battery, parse_voltage_mv, pick_gpw5u_report_paths,
        pick_hidpp_channels, preferred_collection_format, report_attempts, should_cache_dead,
        should_try_old_register, slot_plan, vid_of, voltage_level,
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
            level: Some(80),
            charging: false,
            blocked: None,
            vid: "046D".to_owned(),
            pid: "0000".to_owned(),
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
                parse_unified_battery(&[0x11, 1, marker, 0x1E, 50, 4, 1]),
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
    fn feature_discovery_request_carries_big_endian_id() {
        let frame = build_request(0xFF, 0x00, 0, &FEATURE_UNIFIED_BATTERY.to_be_bytes());
        assert_eq!(&frame[4..6], &[0x10, 0x04]);
        let frame = build_request(0xFF, 0x00, 0, &FEATURE_BATTERY_STATUS.to_be_bytes());
        assert_eq!(&frame[4..6], &[0x10, 0x00]);
        let frame = build_request(0xFF, 0x00, 0, &FEATURE_VOLTAGE_STATUS.to_be_bytes());
        assert_eq!(&frame[4..6], &[0x10, 0x01]);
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
        // 应答载荷从 [4] 起为 [percent, level_flags, charging_status, external_power]。
        // 放电。
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 55, 4, 0]),
            Some((55, false))
        );
        // 充电中 / 慢充都算充电，外部供电字节可缺省。
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 55, 4, 1]),
            Some((55, true))
        );
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 40, 4, 2, 0]),
            Some((40, true))
        );
        // 4 = 充电错误，不算充电。
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 40, 4, 4]),
            Some((40, false))
        );
        // 3 = 满电：只有外部供电 1/2 且电量 100（或 0）才算充电。
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 100, 8, 3, 1]),
            Some((100, true))
        );
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 100, 8, 3, 2]),
            Some((100, true))
        );
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 100, 8, 3, 0]),
            Some((100, false))
        );
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 97, 8, 3, 1]),
            Some((97, false))
        );
        // 长度不足 7 字节（没有充电状态字节）。
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 55, 4]),
            None
        );
        // 电量越界。
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 101, 4, 1]),
            None
        );
        // 错误应答。
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0xFF, 0, 55, 4, 1]),
            None
        );
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x8F, 0, 55, 4, 1]),
            None
        );
    }

    #[test]
    fn gpw5u_report_kind_accepts_only_proven_ff43_collections() {
        // 0302 长报告：20/20。
        assert_eq!(
            gpw5u_report_kind((0xFF43, 0x0302, 20, 20, 0)),
            Some(Gpw5uReport::Long)
        );
        // 0301 短报告：7/7。
        assert_eq!(
            gpw5u_report_kind((0xFF43, 0x0301, 7, 7, 0)),
            Some(Gpw5uReport::Short)
        );
        // 长度不符、usage 不符、非 FF43 页（例如 0001/000C 或 FF00）都拒绝。
        for caps in [
            (0xFF43, 0x0302, 7, 7, 0),
            (0xFF43, 0x0302, 20, 0, 0),
            (0xFF43, 0x0301, 20, 20, 0),
            (0xFF43, 0x0301, 7, 8, 0),
            (0xFF00, 0x0302, 20, 20, 0),
            (0x0001, 0x0002, 20, 20, 0),
            (0x000C, 0x0001, 20, 20, 0),
        ] {
            assert_eq!(gpw5u_report_kind(caps), None, "{caps:?}");
        }
    }

    #[test]
    fn gpw5u_prefers_long_collection_per_instance() {
        let picked = pick_gpw5u_report_paths(vec![
            ("short-a".to_owned(), "inst-a".to_owned(), Gpw5uReport::Short),
            ("long-a".to_owned(), "inst-a".to_owned(), Gpw5uReport::Long),
            ("short-b".to_owned(), "inst-b".to_owned(), Gpw5uReport::Short),
            ("long-c".to_owned(), "inst-c".to_owned(), Gpw5uReport::Long),
        ]);
        assert_eq!(
            picked,
            vec![
                ("long-a".to_owned(), Gpw5uReport::Long),
                ("short-b".to_owned(), Gpw5uReport::Short),
                ("long-c".to_owned(), Gpw5uReport::Long),
            ]
        );
        // 长集合先出现时不会被后来的短集合替换。
        let picked = pick_gpw5u_report_paths(vec![
            ("long-a".to_owned(), "inst-a".to_owned(), Gpw5uReport::Long),
            ("short-a".to_owned(), "inst-a".to_owned(), Gpw5uReport::Short),
        ]);
        assert_eq!(picked, vec![("long-a".to_owned(), Gpw5uReport::Long)]);
    }

    #[test]
    fn gpw5u_slot_plan_only_touches_passthrough_slots() {
        // C54F 接收器：不探直连 0xFF，只查槽位 1。
        let receiver = slot_plan(Some(0xC54F));
        assert_eq!(receiver.direct, None);
        assert_eq!(receiver.slots(), vec![1]);
        // C0A9 有线：只查直连 0xFF，不查接收器槽位。
        let wired = slot_plan(Some(0xC0A9));
        assert_eq!(wired.direct, Some(0xFF));
        assert_eq!(wired.slots(), vec![DIRECT_DEVICE_INDEX]);
        // C54D 是已知接收器：只探槽位 1..=6，不浪费直连 0xFF。
        let c54d = slot_plan(Some(0xC54D));
        assert_eq!(c54d.direct, None);
        assert_eq!(c54d.slots(), (1..=MAX_SLOT).collect::<Vec<_>>());
        // C0A8 有线直连：只查 0xFF。
        let c0a8 = slot_plan(Some(0xC0A8));
        assert_eq!(c0a8.direct, Some(0xFF));
        assert_eq!(c0a8.slots(), vec![DIRECT_DEVICE_INDEX]);
        // 未知罗技设备保持直连 0xFF + 槽位 1..=6。
        let ordinary = slot_plan(Some(0x1234));
        assert_eq!(ordinary.direct, Some(0xFF));
        assert_eq!(
            ordinary.slots(),
            std::iter::once(DIRECT_DEVICE_INDEX)
                .chain(1..=MAX_SLOT)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn ff00_collections_filter_by_usage_and_length_and_prefer_long_report() {
        assert_eq!(
            ff00_collection_format((0xFF00, 0x0001, 7, 7, 0)),
            Some(Gpw5uReport::Short)
        );
        assert_eq!(
            ff00_collection_format((0xFF00, 0x0002, 20, 20, 0)),
            Some(Gpw5uReport::Long)
        );
        // 长度不符或非 FF00 的集合不进入 HID++ 问答。
        for caps in [
            (0xFF00, 0x0002, 7, 7, 0),
            (0xFF00, 0x0001, 20, 0, 0),
            (0x0001, 0x0002, 20, 20, 0),
            (0x000C, 0x0001, 7, 7, 0),
            (0xFF43, 0x0302, 20, 20, 0),
        ] {
            assert_eq!(ff00_collection_format(caps), None, "{caps:?}");
        }
        // GPW5U 只认 FF43 透传；普通罗技设备只认 FF00。
        assert_eq!(
            classify_hidpp_collection(Some(0xC54F), (0xFF00, 0x0002, 20, 20, 0)),
            None
        );
        assert_eq!(
            classify_hidpp_collection(Some(0xC54D), (0xFF43, 0x0302, 20, 20, 0)),
            None
        );
        assert_eq!(
            classify_hidpp_collection(Some(0xC54D), (0xFF00, 0x0002, 20, 20, 0)),
            Some((Gpw5uReport::Long, false))
        );
        assert_eq!(
            classify_hidpp_collection(Some(0xC54F), (0xFF43, 0x0302, 20, 20, 0)),
            Some((Gpw5uReport::Long, true))
        );
        assert!(initial_report_preference(Gpw5uReport::Long));
        assert!(!initial_report_preference(Gpw5uReport::Short));
        assert_eq!(
            preferred_collection_format(Some(0xC54D)),
            Gpw5uReport::Long
        );
        assert_eq!(
            preferred_collection_format(Some(0xC52B)),
            Gpw5uReport::Short
        );
    }

    #[test]
    fn hidpp_channels_keep_only_hidpp_collections_and_group_long_first() {
        let paths: Vec<String> = vec![
            r"\\?\hid#vid_046d&pid_c54d&mi_02&col01#8&1a2b3c&0&0000#{guid}".to_owned(),
            r"\\?\hid#vid_046d&pid_c54d&mi_01&col01#8&1a2b3c&0&0000#{guid}".to_owned(),
            r"\\?\hid#vid_046d&pid_c54d&mi_02&col02#8&1a2b3c&0&0000#{guid}".to_owned(),
            r"\\?\hid#vid_046d&pid_c0a8&col01#9&4d5e6f&0&0000#{guid}".to_owned(),
            r"\\?\hid#vid_046d&pid_c0a8&col02#9&4d5e6f&0&0000#{guid}".to_owned(),
            r"\\?\hid#vid_046d&pid_c54f&mi_02&col01#a&7b8c9d&0&0000#{guid}".to_owned(),
            r"\\?\hid#vid_046d&pid_c54f&mi_02&col02#a&7b8c9d&0&0000#{guid}".to_owned(),
            r"\\?\hid#vid_046d&pid_c54f&mi_02&col03#a&7b8c9d&0&0000#{guid}".to_owned(),
            r"\\?\hid#vid_1234&pid_c54d&mi_02&col02#b&8c9d0e&0&0000#{guid}".to_owned(),
        ];
        let caps = |path: &str| {
            if path.contains("vid_1234") {
                return Some((0xFF00, 0x0002, 20, 20, 0));
            }
            if path.contains("pid_c54d") && path.contains("col01") && path.contains("mi_01") {
                return Some((0x0001, 0x0002, 10, 0, 0));
            }
            if path.contains("pid_c54d") && path.contains("col01") {
                return Some((0xFF00, 0x0001, 7, 7, 0));
            }
            if path.contains("pid_c54d") && path.contains("col02") {
                return Some((0xFF00, 0x0002, 20, 20, 0));
            }
            if path.contains("pid_c0a8") && path.contains("col01") {
                return Some((0xFF00, 0x0001, 7, 7, 0));
            }
            if path.contains("pid_c0a8") && path.contains("col02") {
                return Some((0xFF00, 0x0002, 20, 20, 0));
            }
            if path.contains("pid_c54f") && path.contains("col01") {
                return Some((0xFF00, 0x0002, 20, 20, 0)); // GPW5U 同 PID 传统集合被拒
            }
            if path.contains("pid_c54f") && path.contains("col02") {
                return Some((0xFF43, 0x0301, 7, 7, 0));
            }
            if path.contains("pid_c54f") && path.contains("col03") {
                return Some((0xFF43, 0x0302, 20, 20, 0));
            }
            None
        };
        let channels = pick_hidpp_channels(&paths, &mut |path| caps(path));
        assert_eq!(channels.len(), 3, "{channels:?}");

        let c54d = channels
            .iter()
            .find(|channel| channel.pid == Some(0xC54D))
            .expect("C54D channel");
        assert_eq!(c54d.format, Gpw5uReport::Long);
        assert!(c54d.path.contains("col02"), "long collection preferred: {c54d:?}");
        assert!(c54d.addr_path.contains("col01"), "first-seen path kept for address: {c54d:?}");
        assert!(c54d.legacy_path.as_deref().is_some_and(|path| path.contains("col01")));
        assert!(!c54d.gpw5u);
        assert!(!should_try_old_register(c54d));

        let c0a8 = channels
            .iter()
            .find(|channel| channel.pid == Some(0xC0A8))
            .expect("C0A8 channel");
        assert_eq!(c0a8.format, Gpw5uReport::Long);
        assert!(c0a8.path.contains("col02"));
        assert!(c0a8.legacy_path.as_deref().is_some_and(|path| path.contains("col01")));
        assert!(!should_try_old_register(c0a8));

        let c54f = channels
            .iter()
            .find(|channel| channel.pid == Some(0xC54F))
            .expect("C54F channel");
        assert!(c54f.gpw5u);
        assert_eq!(c54f.format, Gpw5uReport::Long);
        assert!(c54f.path.contains("col03"));
        assert!(c54f.addr_path.contains("col03"));
        assert_eq!(c54f.legacy_path, None);
        assert!(!should_try_old_register(c54f));
    }

    #[test]
    fn unifying_receiver_keeps_legacy_short_collection_for_old_registers() {
        let paths = vec![
            r"\\?\hid#vid_046d&pid_c52b&mi_02&col01#c&9d0e1f&0&0000#{guid}".to_owned(),
            r"\\?\hid#vid_046d&pid_c52b&mi_02&col02#c&9d0e1f&0&0000#{guid}".to_owned(),
        ];
        let caps = |path: &str| {
            if path.contains("col01") {
                Some((0xFF00, 0x0001, 7, 7, 0))
            } else {
                Some((0xFF00, 0x0002, 20, 20, 0))
            }
        };
        let channels = pick_hidpp_channels(&paths, &mut |path| caps(path));
        assert_eq!(channels.len(), 1);
        let channel = &channels[0];
        assert_eq!(channel.format, Gpw5uReport::Short);
        assert!(channel.path.contains("col01"));
        assert!(channel.legacy_path.as_deref().is_some_and(|path| path.contains("col01")));
        assert!(should_try_old_register(channel));
    }

    #[test]
    fn firmware_name_chooses_longer_empty_param_fallback() {
        let reply = [
            0x11, 1, 0x0A, 0x14, b'P', b'R', b'O', b' ', b'X', b'2',
        ];
        let chunk = parse_name_chunk(&reply, 6).expect("full name reply");
        assert_eq!(decode_firmware_name(&chunk).as_deref(), Some("PRO X2"));
        assert_eq!(
            choose_firmware_name(
                Some("PRO X2 SUPERSTRIK".to_owned()),
                Some("PRO X2 SUPERSTRIKE".to_owned())
            )
            .as_deref(),
            Some("PRO X2 SUPERSTRIKE")
        );
        assert_eq!(
            choose_firmware_name(
                Some("PRO X2 SUPERSTRIKE".to_owned()),
                Some("PRO X2".to_owned())
            )
            .as_deref(),
            Some("PRO X2 SUPERSTRIKE")
        );
        assert_eq!(
            choose_firmware_name(None, Some("PRO X2 SUPERSTRIKE".to_owned())).as_deref(),
            Some("PRO X2 SUPERSTRIKE")
        );
        assert_eq!(
            choose_firmware_name(Some("G305".to_owned()), None).as_deref(),
            Some("G305")
        );
        assert_eq!(choose_firmware_name(None, None), None);
    }

    #[test]
    fn gpw5_catalog_label_and_unified_battery_reading() {
        let models = super::named_models();
        let gpw5 = models
            .iter()
            .find(|model| model.label == "罗技 Logitech GPW5 雪豹 鼠标")
            .expect("GPW5 型号条目");
        assert!(gpw5.keywords.to_lowercase().contains("gpw5"));
        assert_eq!(
            vxe_core::ui_logic::display_label("PRO X2 SUPERSTRIKE"),
            "GPW5 雪豹 鼠标"
        );
        // GPW5 走 FF00 HID++ 2.0 0x1004 fn1：[4] 电量、[6] 充电状态、[7] 外部供电。
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 76, 4, 0, 0]),
            Some((76, false))
        );
        assert_eq!(
            parse_unified_battery(&[0x11, 1, 0x0A, 0x1E, 76, 4, 1, 1]),
            Some((76, true))
        );
    }

    #[test]
    fn logitech_gpw5u_catalog_alias_is_searchable() {
        let models = super::named_models();
        let gpw5u = models
            .iter()
            .find(|model| model.label == "罗技 Logitech GPW5 Ultra 鼠标")
            .expect("GPW5U 型号条目");
        assert!(gpw5u.keywords.to_lowercase().contains("gpw5u"));
        assert!(gpw5u.keywords.to_lowercase().contains("pro x3"));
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
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 6, 0x00, 0x00], 0x07),
            Some((50, false))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 4, 0x00, 0x00], 0x07),
            Some((20, false))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 2, 0x00, 0x00], 0x07),
            Some((5, false))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 7, 0x22, 0x00], 0x07),
            Some((100, true))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 1, 0x26, 0x00], 0x07),
            Some((100, true))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 7, 0x24, 0x00], 0x07),
            Some((90, true))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 7, 0x25, 0x00], 0x07),
            Some((90, true))
        );
        // 0x23 是充电错误：既不算充电也不算满电。
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 7, 0x23, 0x00], 0x07),
            Some((90, false))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 0, 0x21, 0x00], 0x07),
            Some((0, true))
        );
        assert_eq!(
            old_register_reading(&[0x10, 1, 0x81, 0x07, 0, 0x00, 0x00], 0x07),
            None
        );
    }

    #[test]
    fn zero_charging_keeps_last_known_level() {
        assert_eq!(keep_last_level((0, true), Some((55, true))), (55, true));
        assert_eq!(keep_last_level((0, true), Some((55, false))), (55, true));
        assert_eq!(keep_last_level((0, true), Some((0, true))), (0, true));
        assert_eq!(keep_last_level((0, true), None), (0, true));
        assert_eq!(keep_last_level((0, false), Some((55, false))), (0, false));
        assert_eq!(keep_last_level((40, true), Some((55, false))), (40, true));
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
    fn blocked_reason_buckets_and_copy() {
        assert_eq!(
            BlockedReason::OpenFailed { win32: 32 }.summary(),
            "接口被其他程序占用（Win32 32）"
        );
        assert_eq!(BlockedReason::WriteFailed.summary(), "写查询帧失败");
        assert_eq!(BlockedReason::ReadTimeout.summary(), "读超时");
        assert_eq!(
            BlockedReason::OpenFailed { win32: 32 }.probe_text(),
            "读不到 · 接口被占用"
        );
        assert_eq!(BlockedReason::WriteFailed.probe_text(), "读不到 · 写帧失败");
        assert_eq!(BlockedReason::ReadTimeout.probe_text(), "读不到 · 读超时");
        // 只有明确打开失败才出现「接口被其他程序占用」；写失败/纯超时不套用。
        assert!(BlockedReason::WriteFailed.summary().contains("写"));
        assert_eq!(BlockedReason::ReadTimeout.summary(), "读超时");

        assert_eq!(blocked_from_io(HidppIoFailure::OpenFailed { win32: 32 }), BlockedReason::OpenFailed { win32: 32 });
        assert_eq!(blocked_from_io(HidppIoFailure::OpenFailed { win32: 0 }), BlockedReason::ReadTimeout);
        assert_eq!(blocked_from_io(HidppIoFailure::WriteFailed), BlockedReason::WriteFailed);
        assert_eq!(blocked_from_io(HidppIoFailure::ReadTimeout), BlockedReason::ReadTimeout);

        // 优先级：打开失败 > 写失败 > 读超时；同档保留先出现的 Win32 码。
        let mut merged = merge_blocked(None, BlockedReason::ReadTimeout);
        merged = merge_blocked(merged, BlockedReason::WriteFailed);
        merged = merge_blocked(merged, BlockedReason::OpenFailed { win32: 32 });
        assert_eq!(merged, Some(BlockedReason::OpenFailed { win32: 32 }));
        let merged = merge_blocked(Some(BlockedReason::OpenFailed { win32: 5 }), BlockedReason::OpenFailed { win32: 32 });
        assert_eq!(merged, Some(BlockedReason::OpenFailed { win32: 5 }));
    }

    #[test]
    fn dead_cache_policy_avoids_masking_recovery() {
        assert!(should_cache_dead(Some(BlockedReason::ReadTimeout)));
        assert!(should_cache_dead(None));
        assert!(!should_cache_dead(Some(BlockedReason::OpenFailed { win32: 32 })));
        assert!(!should_cache_dead(Some(BlockedReason::WriteFailed)));

        let key = "test-blocked-reason";
        super::mark_dead_reason(
            key,
            std::time::Duration::from_secs(60),
            Some(BlockedReason::OpenFailed { win32: 32 }),
        );
        assert_eq!(
            super::dead_entry(key),
            Some(Some(BlockedReason::OpenFailed { win32: 32 }))
        );
        super::clear_dead(key);
        assert_eq!(super::dead_entry(key), None);
    }

    #[test]
    fn choose_blocked_picks_one_slot_with_merged_reason() {
        let receiver = slot_plan(Some(0xC54D));
        // 整条接收器通道全失败：打开失败优先，并选计划序最前（槽位 1）。
        let chosen = choose_blocked(
            &receiver,
            &[
                (2, BlockedReason::ReadTimeout),
                (1, BlockedReason::OpenFailed { win32: 32 }),
            ],
        );
        assert_eq!(chosen, Some((1, BlockedReason::OpenFailed { win32: 32 })));

        // 纯超时也只用「读超时」，不冒充占用；同档取计划序最前。
        let chosen = choose_blocked(
            &receiver,
            &[
                (3, BlockedReason::ReadTimeout),
                (1, BlockedReason::ReadTimeout),
            ],
        );
        assert_eq!(chosen, Some((1, BlockedReason::ReadTimeout)));

        // 有线直连通道只保留 0xFF。
        let wired = slot_plan(Some(0xC0A8));
        assert_eq!(
            choose_blocked(&wired, &[(DIRECT_DEVICE_INDEX, BlockedReason::WriteFailed)]),
            Some((DIRECT_DEVICE_INDEX, BlockedReason::WriteFailed))
        );
        assert_eq!(choose_blocked(&wired, &[]), None);
    }

    #[test]
    fn fallback_label_prefers_system_name_and_never_degrades_to_generic() {
        assert_eq!(
            fallback_label_from_sources(
                Some("Logitech G PRO X SUPERLIGHT 2"),
                Some("USB Receiver"),
                Some("罗技 Logitech GPW5 雪豹 鼠标"),
                "046D",
                "C54D"
            ),
            "罗技 Logitech G PRO X SUPERLIGHT 2"
        );
        // 通用 PnP 名（本地化/英文）跳过，用 HID 产品串。
        assert_eq!(
            fallback_label_from_sources(
                Some("符合 HID 标准的供应商定义设备"),
                Some("PRO X2 SUPERSTRIKE"),
                None,
                "046D",
                "C54D"
            ),
            "罗技 Logitech PRO X2 SUPERSTRIKE"
        );
        // 产品串也拿不到时用型号库名称。
        assert_eq!(
            fallback_label_from_sources(
                Some("HID-compliant mouse"),
                Some("USB Input Device"),
                Some("罗技 Logitech G522 LIGHTSPEED 耳机"),
                "046D",
                "0B18"
            ),
            "罗技 Logitech G522 LIGHTSPEED 耳机"
        );
        // 都缺失时仍给出 VID:PID 具体名，而不是「罗技设备 N」。
        let fallback = fallback_label_from_sources(None, None, None, "046D", "C54D");
        assert_eq!(fallback, "罗技 Logitech 046D:C54D 设备");
        assert!(!fallback.starts_with("罗技设备 "));
        assert_eq!(
            model_hint_for_ids("046D", "0B18").map(|(label, _)| label),
            Some("罗技 Logitech G522 LIGHTSPEED 耳机".to_owned())
        );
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
