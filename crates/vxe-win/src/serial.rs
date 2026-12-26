//! USB CDC 串口电量通道（ATK N9 Pro / N9 Ultra 耳机）。
//!
//! 这类设备的接收器在系统里枚举成 COM 口设备接口，电量走 9600 8N1 的虚拟串口，
//! 不走 HID。设备本身由 USB 供电，串口通信不耗设备电池。
//!
//! 只读电量：只发一条查询帧，不改设备设置。
//!
//! 雷蛇 Kraken V3 Pro（`1532:052C`）同样走 CDC，但使用 HCI 厂商命令：
//! 发 28B `01 F3 FF 18 02 20 24` + 零，回 31B 命令完成事件；10% 档位电量在载荷第 3 字节。
//!
//! 音珀 EPOS / 森海塞尔 GSP 370 耳机（`1395:009A` / `1395:00AB`）走 921600 8N1、
//! DTR 与 RTS 同时置位的 CDC 串口：发 4B `01 9C FC 00`，在 2 秒字节流里扫描
//! `04 0E <length> 01 9C FC <status> <percent>`；无充电位，status `0x0C` 表示关机/离联。

use std::os::windows::ffi::OsStrExt;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{OPEN_EXISTING, ReadFile, WriteFile};
use windows::core::GUID;

use crate::hid::enum_interface_paths;
use crate::util::ids_of;

pub const PROFILE_ID: &str = "serial";
pub const LINK: &str = "USB 串口";
pub const LABEL: &str = "USB 串口电量";

/// `GUID_DEVINTERFACE_COMPORT` `{86E0D1E0-8089-11D0-9CE4-08003E301F73}`。
const COMPORT_INTERFACE_GUID: GUID = GUID::from_u128(0x86E0D1E0_8089_11D0_9CE4_08003E301F73);

/// 帧长；ATK 协议固定 64 字节。
const FRAME_LEN: usize = 64;

/// 查询电量：`02 <cmd=00> <sub=03>`。
///
/// sub `03` = 电量、`04` = 状态（artnway 与 battery-hub 两个来源一致）。
const QUERY_BATTERY: [u8; 3] = [0x02, 0x00, 0x03];

/// Kraken V3 Pro 的只读厂商命令：H4 事件头 + opcode `FFF3` + 目标耳机 + get battery。
const KRAKEN_QUERY: [u8; 28] = [
    0x01, 0xF3, 0xFF, 0x18, 0x02, 0x20, 0x24, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0,
];

/// Kraken 命令完成事件里的 opcode 回显，等于查询帧去掉 H4 头后的前六字节。
const KRAKEN_EVENT_PREFIX: [u8; 10] = [
    0x04, 0x0E, 0x1C, 0x01, 0xF3, 0xFF, 0x00, 0x02, 0x20, 0x24,
];

/// GSP 370 的只读查询帧：H4 事件头 + opcode `FC9C` + `00`。
const GSP370_QUERY: [u8; 4] = [0x01, 0x9C, 0xFC, 0x00];
/// GSP 370 串口波特率。
const GSP370_BAUD: u32 = 921_600;
/// 打开后等接收器/串口稳定，再清空接收缓冲的时间。
const GSP370_SETTLE_MS: u64 = 500;
/// 等应答的最长时间。
const GSP370_TIMEOUT_MS: u64 = 2000;
/// 应答字节流缓存上限（对端持续推事件时避免无限增长）。
const GSP370_MAX_STREAM: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialDevice {
    /// 设备接口路径，作为稳定身份键。
    pub addr: String,
    pub label: String,
    pub level: u8,
    pub charging: bool,
}

/// 已知走 USB CDC 电量协议的设备（VID, PID, 显示名）。
pub const KNOWN: &[(&str, &str, &str)] = &[
    ("373B", "11CB", "艾泰克 ATK N9 Pro 耳机"),
    ("373B", "11CA", "艾泰克 ATK N9 Pro 耳机（有线）"),
    ("373B", "1204", "艾泰克 ATK N9 Ultra 耳机"),
    ("373B", "1203", "艾泰克 ATK N9 Ultra 耳机（有线）"),
    ("1532", "052C", "雷蛇 Razer Kraken V3 Pro 耳机"),
    ("054C", "0E53", "索尼 Sony INZONE H9 / H7 耳机"),
    ("3206", "0861", "Havit Fuxi-H6 耳机"),
    ("3206", "0871", "Havit Edge Wireless 耳机"),
    ("3206", "0881", "Havit H898 Wireless 耳机"),
    ("1395", "009A", "森海塞尔 Sennheiser GSP 370 耳机"),
    ("1395", "00AB", "音珀 EPOS GSP 370 耳机"),
];

/// 设备库用：把 [`KNOWN`] 导出为具名通用通道型号（USB 串口电量）。
pub fn named_models() -> Vec<vxe_core::library::NamedChannelModel> {
    use vxe_core::library::{DeviceKind, NamedChannelModel};
    KNOWN
        .iter()
        .map(|(vid, pid, label)| {
            let (vendor, keywords) = match *vid {
                "373B" => {
                    let wired = label.ends_with("（有线）");
                    let base = label
                        .split('（')
                        .next()
                        .unwrap_or(label)
                        .trim_start_matches("艾泰克 ATK ")
                        .trim_end_matches(" 耳机");
                    let keywords = if wired {
                        format!("ATK {base} USB 串口 有线 耳机")
                    } else {
                        format!("ATK {base} USB 串口 耳机")
                    };
                    ("艾泰克 ATK", keywords)
                }
                "1532" => (
                    "雷蛇 Razer",
                    "Razer Kraken V3 Pro USB CDC HCI 串口 耳机".to_owned(),
                ),
                "054C" => ("索尼 Sony", "Sony INZONE H9 H7 USB 串口 耳机".to_owned()),
                "3206" => ("Havit", "Havit Fuxi EH496W Edge H898 USB 串口 耳机".to_owned()),
                "1395" => (
                    "EPOS",
                    "EPOS 音珀 Sennheiser GSP 370 USB 串口 耳机".to_owned(),
                ),
                _ => ("其他", label.to_string()),
            };
            let display = if let Some(stem) = label.strip_suffix("（有线）") {
                format!("{stem}（USB 串口 · 有线）")
            } else {
                format!("{label}（USB 串口）")
            };
            NamedChannelModel::new(
                display,
                vendor,
                DeviceKind::Headset,
                "USB",
                vec![format!("{vid}:{pid}")],
                keywords,
                PROFILE_ID,
            )
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SerialProtocol {
    Atk,
    Kraken,
    InzoneH9,
    Gsp370,
}

impl SerialProtocol {
    fn for_ids(vid: &str, pid: &str) -> Option<Self> {
        match (vid, pid) {
            ("1532", "052C") => Some(Self::Kraken),
            ("373B", "11CB" | "11CA" | "1204" | "1203") => Some(Self::Atk),
            ("3206", "0861" | "0871" | "0881") => Some(Self::Atk),
            ("054C", "0E53") => Some(Self::InzoneH9),
            // 1395 是森海塞尔/音珀共用厂商号，只按 GSP 370 的两个 PID 精确匹配。
            ("1395", "009A" | "00AB") => Some(Self::Gsp370),
            _ => None,
        }
    }

    fn frame_len(self) -> usize {
        match self {
            Self::Atk => FRAME_LEN,
            Self::Kraken => KRAKEN_QUERY.len(),
            Self::InzoneH9 => 12,
            Self::Gsp370 => GSP370_QUERY.len(),
        }
    }

    /// Razer 的 CDC 通道要求 DTR 置位后才回应；GSP 370 要求 DTR 与 RTS 同时置位。
    fn needs_dtr(self) -> bool {
        matches!(self, Self::Kraken | Self::Gsp370)
    }
}

/// 从设备接口路径里取 `vid_xxxx&pid_xxxx`（大小写不敏感）。
/// 应答 → (电量, 充电)。`data[1]` 低 7 位是百分比、bit7 是充电位。
///
/// 长度不够或百分比越界都返回 `None`——串口会回噪声帧，不能当成有效读数。
fn parse_level(frame: &[u8]) -> Option<(u8, bool)> {
    let byte = *frame.get(1)?;
    let level = byte & 0x7F;
    if level > 100 {
        return None;
    }
    Some((level, byte & 0x80 != 0))
}

/// Kraken 应答 → (电量, 充电)。
///
/// HCI 事件可能先到半截，因此在字节流里扫 `KRAKEN_EVENT_PREFIX`；载荷第 0 字节
/// bit 2 是充电位，第 3 字节是百分比（上游抓包为 10% 步进，但值本身已是百分数）。
fn parse_kraken_reply(stream: &[u8]) -> Option<(u8, bool)> {
    let at = stream
        .windows(KRAKEN_EVENT_PREFIX.len())
        .position(|window| window == KRAKEN_EVENT_PREFIX)?;
    let payload_at = at + KRAKEN_EVENT_PREFIX.len();
    let flags = *stream.get(payload_at)?;
    let level = *stream.get(payload_at + 3)?;
    if level > 100 {
        return None;
    }
    Some((level, flags & 0x04 != 0))
}

/// GSP 370 字节流扫描结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gsp370Scan {
    /// 收全的合法电量帧（GSP 370 无充电位，充电固定 `false`）。
    Reading(u8),
    /// 收到完整应答但无有效读数：`status=0x0C`（关机/离联）或非法状态/长度/越界百分比。
    NoReading,
    /// 找到候选帧头但帧未收全，继续等更多字节（不是失败）。
    Incomplete,
    /// 已收字节里还没有候选帧。
    NoFrame,
}

/// 在 GSP 370 已收字节流里扫描 `04 0E <length> 01 9C FC <status> [<percent>]`。
///
/// 流里可能夹着接收器自身事件（`04 E9 00`、`04 E8 00`）和其他命令应答，所以按字节
/// 窗口扫描而不是固定偏移，也不假设固定包长；`length` 是帧头后剩余字节数
/// （`01 9C FC <status> [<percent>]`）。
fn scan_gsp370_reply(stream: &[u8]) -> Gsp370Scan {
    let mut i = 0;
    while i + 5 < stream.len() {
        if stream[i] == 0x04
            && stream[i + 1] == 0x0E
            && stream[i + 3] == 0x01
            && stream[i + 4] == 0x9C
            && stream[i + 5] == 0xFC
        {
            let length = stream[i + 2] as usize;
            if length < 4 {
                // 长度不足 4 的候选帧不可能含 `01 9C FC <status>`，按噪声跳过继续找。
                i += 1;
                continue;
            }
            if i + 3 + length > stream.len() {
                // 帧头匹配但载荷未收全：等待更多字节，不能当失败也不能提前读数。
                return Gsp370Scan::Incomplete;
            }
            let status = stream[i + 6];
            if status == 0x0C {
                // 0x0C = 耳机关机或超出范围；不能把无电量当成 0%。
                return Gsp370Scan::NoReading;
            }
            if status == 0x00 && length == 5 && stream[i + 7] <= 100 {
                return Gsp370Scan::Reading(stream[i + 7]);
            }
            return Gsp370Scan::NoReading;
        }
        i += 1;
    }
    Gsp370Scan::NoFrame
}

/// 扫描结果 → 对外读数 `(电量, 充电)`；无充电位，充电固定 `false`。
fn gsp370_reading(scan: Gsp370Scan) -> Option<(u8, bool)> {
    match scan {
        Gsp370Scan::Reading(level) => Some((level, false)),
        _ => None,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Dcb {
    dcblength: u32,
    baudrate: u32,
    fflags: u32,
    wreserved: u16,
    xonlim: u16,
    xofflim: u16,
    bytesize: u8,
    parity: u8,
    stopbits: u8,
    xonchar: i8,
    xoffchar: i8,
    errorchar: i8,
    eofchar: i8,
    evtchar: i8,
    wreserved1: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CommTimeouts {
    read_interval_timeout: u32,
    read_total_timeout_multiplier: u32,
    read_total_timeout_constant: u32,
    write_total_timeout_multiplier: u32,
    write_total_timeout_constant: u32,
}

// `SetCommState` / `SetCommTimeouts` 不在 `windows` 0.62 的
// `Win32_Devices_SerialCommunication` 里（该模块只有 ComDB 系列），
// 所以按 kernel32 的公开 ABI 自行声明；`CreateFileW` 同理（`Win32_Security` 未启用）。
//
// SAFETY: 声明与 kernel32 的文档化 ABI 一致（`system` 调用约定，`HANDLE` 是指针大小的
// 不透明值），本模块传入的参数都在各自结构体的合法范围内。
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        lpfilename: *const u16,
        dwdesiredaccess: u32,
        dwsharemode: u32,
        lpsecurityattributes: *const core::ffi::c_void,
        dwcreationdisposition: u32,
        dwflagsandattributes: u32,
        htemplatefile: HANDLE,
    ) -> HANDLE;
    fn SetCommState(hfile: HANDLE, lpdcb: *const Dcb) -> i32;
    fn SetCommTimeouts(hfile: HANDLE, lpcommtimeouts: *const CommTimeouts) -> i32;
    fn EscapeCommFunction(hfile: HANDLE, dwfunc: u32) -> i32;
    fn CloseHandle(hobject: HANDLE) -> i32;
    fn PurgeComm(hfile: HANDLE, dwflags: u32) -> i32;
}

/// `EscapeCommFunction` 的 `SETDTR` 操作码。
const SET_DTR: u32 = 5;

/// 9600 8N1、无流控。
fn dcb_9600_8n1() -> Dcb {
    Dcb {
        dcblength: std::mem::size_of::<Dcb>() as u32,
        baudrate: 9600,
        // 只置 fBinary(0x1)：不要奇偶校验、不要软件流控、不要 RTS/CTS。
        fflags: 0x1,
        bytesize: 8,
        // NOPARITY = 0，ONESTOPBIT = 0。
        parity: 0,
        stopbits: 0,
        ..Default::default()
    }
}

/// 单次读最多等 1.2 秒；串口没有「设备休眠不回话」的概念，超时就当读不到。
fn timeouts() -> CommTimeouts {
    CommTimeouts {
        read_interval_timeout: 50,
        read_total_timeout_multiplier: 0,
        read_total_timeout_constant: 1200,
        write_total_timeout_multiplier: 0,
        write_total_timeout_constant: 1200,
    }
}

fn open_serial_with(path: &str, dcb: Dcb, limits: CommTimeouts) -> Option<HANDLE> {
    let wide: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` 是 NUL 结尾的宽串且在整个调用期间存活；安全属性参数文档上可选（NULL）。
    // 串口必须独占（share = 0），否则别的进程占着就开不了。
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            0,
            core::ptr::null(),
            OPEN_EXISTING.0,
            0,
            HANDLE(core::ptr::null_mut()),
        )
    };
    if handle.is_invalid() {
        return None;
    }
    // SAFETY: `handle` 刚成功打开，`dcb` / `limits` 是完整的按值结构体指针。
    let configured =
        unsafe { SetCommState(handle, &dcb) != 0 && SetCommTimeouts(handle, &limits) != 0 };
    if !configured {
        // SAFETY: `handle` 有效且只在这里关闭一次。
        unsafe { CloseHandle(handle) };
        return None;
    }
    Some(handle)
}

/// 打开一个串口设备接口并配好 9600 8N1；失败返回 `None`。
fn open_serial(path: &str) -> Option<HANDLE> {
    open_serial_with(path, dcb_9600_8n1(), timeouts())
}

// ---- 音珀 EPOS / 森海塞尔 GSP 370（1395:009A / 00AB，921600 串口字节流） ----

/// GSP 370：921600 8N1、无校验无流控、DTR 与 RTS 同时置位（复用 INZONE 的 DCB 布局）。
fn dcb_gsp370() -> Dcb {
    dcb_inzone(GSP370_BAUD)
}

/// 单次读最多等 100 ms（对应上游 `ReadTimeout=100`），写最多等 1 秒。
fn timeouts_gsp370() -> CommTimeouts {
    CommTimeouts {
        read_interval_timeout: 50,
        read_total_timeout_multiplier: 0,
        read_total_timeout_constant: 100,
        write_total_timeout_multiplier: 0,
        write_total_timeout_constant: 1000,
    }
}

fn gsp370_read_chunk(handle: HANDLE, stream: &mut Vec<u8>) -> bool {
    let mut buffer = [0u8; 256];
    let mut got = 0u32;
    // SAFETY: `handle` 是有效串口句柄，`buffer` 是 256 字节可写缓冲；超时由 COMMTIMEOUTS 兜底。
    let ok = unsafe { ReadFile(handle, Some(&mut buffer), Some(&mut got), None) };
    if ok.is_err() {
        return false;
    }
    if got > 0 {
        let room = GSP370_MAX_STREAM.saturating_sub(stream.len());
        let take = (got as usize).min(room);
        stream.extend_from_slice(&buffer[..take]);
    }
    true
}

/// 打开串口 → 等 500 ms 稳定 → 清空接收缓冲 → 写 `01 9C FC 00` → 2 秒内流式读并扫描。
///
/// 端口被占用（如 EPOS Gaming Suite 正在运行）或应答无效时安静返回 `None`。
fn query_gsp370(path: &str) -> Option<(u8, bool)> {
    let handle = open_serial_with(path, dcb_gsp370(), timeouts_gsp370())?;
    // 打开后等串口/接收器稳定，并丢弃这期间收到的杂字节。
    std::thread::sleep(Duration::from_millis(GSP370_SETTLE_MS));
    // SAFETY: `handle` 有效；PURGE_RXCLEAR(0x0008) 是文档化 kernel32 操作，清空接收缓冲。
    let _ = unsafe { PurgeComm(handle, 0x0008) };

    let mut written = 0u32;
    // SAFETY: `handle` 有效，`GSP370_QUERY` 是完整可读的 4 字节缓冲。
    let wrote = unsafe { WriteFile(handle, Some(&GSP370_QUERY), Some(&mut written), None) };
    if wrote.is_err() || written as usize != GSP370_QUERY.len() {
        // SAFETY: `handle` 有效且只在这里关闭一次。
        unsafe { CloseHandle(handle) };
        return None;
    }

    let deadline = Instant::now() + Duration::from_millis(GSP370_TIMEOUT_MS);
    let mut stream = Vec::new();
    let result = loop {
        let scan = scan_gsp370_reply(&stream);
        if let Some(reading) = gsp370_reading(scan) {
            break Some(reading);
        }
        if scan == Gsp370Scan::NoReading {
            // 完整应答但无读数（关机/离联或非法状态/长度/越界百分比），不用再等。
            break None;
        }
        if Instant::now() >= deadline || stream.len() >= GSP370_MAX_STREAM {
            break None;
        }
        // `gsp370_read_chunk` 失败表示串口读错误/设备掉线，按本次无读数处理。
        if !gsp370_read_chunk(handle, &mut stream) {
            break None;
        }
    };
    // SAFETY: `handle` 有效且只在这里关闭一次。
    unsafe { CloseHandle(handle) };
    result
}

// ---- Sony INZONE H9 / H7 第一代接收器（054C:0E53，串口 HCI 事件） ----

fn dcb_inzone(baud: u32) -> Dcb {
    Dcb {
        dcblength: std::mem::size_of::<Dcb>() as u32,
        baudrate: baud,
        // fBinary + fDtrControl=ENABLE(bit4) + fRtsControl=ENABLE(bits12..13)
        fflags: 0x1 | 0x10 | 0x1000,
        bytesize: 8,
        parity: 0,
        stopbits: 0,
        ..Default::default()
    }
}

fn timeouts_inzone() -> CommTimeouts {
    CommTimeouts {
        read_interval_timeout: 5,
        read_total_timeout_multiplier: 0,
        read_total_timeout_constant: 50,
        write_total_timeout_multiplier: 0,
        write_total_timeout_constant: 250,
    }
}

fn inzone_request(cmd: u8, id: u8, transaction: u8) -> [u8; 12] {
    let mut frame = [0x01, 0x00, 0xFC, 0x08, 0x96, 0xC3, cmd, id, 0x01, transaction, 0x00, 0x00];
    frame[11] = frame[4..=10]
        .iter()
        .fold(0u8, |acc, &byte| acc.wrapping_add(byte));
    frame
}

fn inzone_find_event<'a>(
    stream: &'a [u8],
    event_type: u8,
    id: u8,
    length: usize,
    transaction: u8,
) -> Option<&'a [u8]> {
    if length < 12 || stream.len() < length {
        return None;
    }
    for p in stream.windows(length) {
        if p[0] != 0x04
            || p[1] != 0xFF
            || p[2] != (length as u8).wrapping_sub(3)
            || p[3] != 0
            || p[4] != 0x96
            || p[5] != 0xC3
            || p[6] != event_type
            || p[7] != id
        {
            continue;
        }
        let transaction_ok = (p[8] == 0x10 && p[10] == 0 && (p[9] == 1 || p[9] == transaction))
            || (id == 4 && p[8] == 0xA0);
        if !transaction_ok || (id != 2 && p[11] > 1) || (id == 4 && p[12] > 100) {
            continue;
        }
        let sum = p[4..length - 1]
            .iter()
            .fold(0u8, |acc, &byte| acc.wrapping_add(byte));
        if sum == p[length - 1] {
            return Some(p);
        }
    }
    None
}

fn inzone_write(handle: HANDLE, frame: &[u8]) -> bool {
    let mut written = 0u32;
    // SAFETY: `handle` 是有效串口句柄，`frame` 是完整可读缓冲。
    let ok = unsafe { WriteFile(handle, Some(frame), Some(&mut written), None) };
    ok.is_ok() && written as usize == frame.len()
}

fn inzone_read_chunk(handle: HANDLE, stream: &mut Vec<u8>) -> bool {
    let mut buffer = [0u8; 128];
    let mut got = 0u32;
    // SAFETY: `handle` 是有效串口句柄，`buffer` 是 128 字节可写缓冲。
    let ok = unsafe { ReadFile(handle, Some(&mut buffer), Some(&mut got), None) };
    if ok.is_err() {
        return false;
    }
    if got > 0 {
        stream.extend_from_slice(&buffer[..got as usize]);
        if stream.len() > 256 {
            let keep = stream.len() - 17;
            stream.drain(..keep);
        }
    }
    true
}

fn inzone_link(handle: HANDLE) -> Option<bool> {
    let request = inzone_request(0x21, 1, 1);
    if !inzone_write(handle, &request) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(600);
    let mut stream = Vec::new();
    while Instant::now() < deadline {
        if !inzone_read_chunk(handle, &mut stream) {
            return None;
        }
        if let Some(p) = inzone_find_event(&stream, 0x12, 1, 13, 1) {
            return Some(p[11] == 1);
        }
    }
    None
}

fn inzone_status(handle: HANDLE) {
    let request = inzone_request(0x41, 2, 1);
    if !inzone_write(handle, &request) {
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(600);
    let mut stream = Vec::new();
    while Instant::now() < deadline {
        if !inzone_read_chunk(handle, &mut stream) {
            return;
        }
        if inzone_find_event(&stream, 0x14, 2, 18, 1).is_some() {
            return;
        }
    }
}

fn inzone_battery(handle: HANDLE, transaction: u8) -> Option<(u8, bool)> {
    let request = inzone_request(0x41, 4, transaction);
    if !inzone_write(handle, &request) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(600);
    let mut stream = Vec::new();
    while Instant::now() < deadline {
        if !inzone_read_chunk(handle, &mut stream) {
            return None;
        }
        if let Some(p) = inzone_find_event(&stream, 0x14, 4, 14, transaction) {
            return Some((p[12], p[11] == 1));
        }
    }
    None
}

fn query_inzone(path: &str) -> Option<(u8, bool)> {
    for baud in [115_200u32, 460_800] {
        let Some(handle) = open_serial_with(path, dcb_inzone(baud), timeouts_inzone()) else {
            continue;
        };
        // SAFETY: `handle` 有效；清除收/发缓冲是文档化 kernel32 操作。
        let _ = unsafe { PurgeComm(handle, 0x0008 | 0x0004) };
        std::thread::sleep(Duration::from_millis(250));
        let link = inzone_link(handle);
        let responded = link.is_some();
        let mut reading = None;
        if link == Some(true) {
            inzone_status(handle);
            reading = inzone_battery(handle, 1).or_else(|| inzone_battery(handle, 2));
        }
        // SAFETY: `handle` 有效且只在这里关闭一次。
        unsafe { CloseHandle(handle) };
        if reading.is_some() || responded {
            return reading;
        }
    }
    None
}

/// 发查询帧、读一帧；`None` 表示没读到或帧不合法。
fn query(path: &str, protocol: SerialProtocol) -> Option<(u8, bool)> {
    if protocol == SerialProtocol::InzoneH9 {
        return query_inzone(path);
    }
    if protocol == SerialProtocol::Gsp370 {
        // GSP 370 是变长字节流，不能走下面的单帧 64B 读取分支。
        return query_gsp370(path);
    }
    let handle = open_serial(path)?;
    if protocol.needs_dtr() {
        // SAFETY: `handle` 已成功打开；`SET_DTR` 是文档化的 kernel32 操作码。
        if unsafe { EscapeCommFunction(handle, SET_DTR) } == 0 {
            // SAFETY: `handle` 有效且只在这里关闭一次。
            unsafe { CloseHandle(handle) };
            return None;
        }
    }
    let len = protocol.frame_len();
    let mut frame = vec![0u8; len];
    match protocol {
        SerialProtocol::Atk => frame[..QUERY_BATTERY.len()].copy_from_slice(&QUERY_BATTERY),
        SerialProtocol::Kraken => frame.copy_from_slice(&KRAKEN_QUERY),
        // InzoneH9 / Gsp370 已在函数开头提前返回。
        _ => return None,
    }

    let mut written = 0u32;
    // SAFETY: `handle` 有效，`frame` 是按协议长度分配的可读缓冲。
    let ok = unsafe { WriteFile(handle, Some(&frame[..]), Some(&mut written), None) };
    if ok.is_err() || written as usize != len {
        // SAFETY: `handle` 有效且只在这里关闭一次。
        unsafe { CloseHandle(handle) };
        return None;
    }

    // Kraken 的 HCI 事件比查询帧长，缓冲取两者最大值。
    let mut reply = [0u8; 64];
    let mut read = 0u32;
    // SAFETY: `handle` 有效，`reply` 是 64 字节可写缓冲；超时由 COMMTIMEOUTS 兜底。
    let ok = unsafe { ReadFile(handle, Some(&mut reply[..]), Some(&mut read), None) };
    // SAFETY: `handle` 有效且只在这里关闭一次。
    unsafe { CloseHandle(handle) };
    if ok.is_err() || (read as usize) < 2 {
        return None;
    }
    let reply = &reply[..read as usize];
    match protocol {
        SerialProtocol::Atk => parse_level(reply),
        SerialProtocol::Kraken => parse_kraken_reply(reply),
        _ => None,
    }
}

/// 当前在场且读到电量的串口设备。
pub fn read_all() -> Vec<SerialDevice> {
    let mut out = Vec::new();
    for path in enum_interface_paths(&COMPORT_INTERFACE_GUID) {
        let Some((vid, pid)) = ids_of(&path) else {
            continue;
        };
        let Some((_, _, label)) = KNOWN.iter().find(|(v, p, _)| *v == vid && *p == pid) else {
            continue;
        };
        let Some(protocol) = SerialProtocol::for_ids(&vid, &pid) else {
            continue;
        };
        let Some((level, charging)) = query(&path, protocol) else {
            continue;
        };
        out.push(SerialDevice {
            addr: path,
            label: (*label).to_string(),
            level,
            charging,
        });
    }
    out
}

/// 诊断用：只检查目标 COM 接口路径并按已知协议查询它，不发往其他串口。
pub fn diagnose_target(addr: &str) -> crate::diag::TargetProbe {
    use crate::diag::TargetProbe;
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return TargetProbe::offline("配置缺少串口设备路径（instance）");
    }
    let present = enum_interface_paths(&COMPORT_INTERFACE_GUID)
        .into_iter()
        .any(|path| path.eq_ignore_ascii_case(trimmed));
    if !present {
        return TargetProbe::offline(
            "当前未枚举到配置的 COM 接口路径（设备离线/换口/实例变化；保守不测其他串口）",
        );
    }
    let Some((vid, pid)) = ids_of(trimmed) else {
        return TargetProbe::present(
            Err("串口接口路径无法解析 VID/PID（非 USB CDC 电量串口）".to_string()),
            "COM 接口在场，但无法识别设备协议",
        );
    };
    let Some((_, _, label)) = KNOWN.iter().find(|(v, p, _)| *v == vid && *p == pid) else {
        return TargetProbe::present(
            Err(format!("{vid}:{pid} 不在 USB 串口已知设备表")),
            "COM 接口在场，但不在已支持的串口电量通道",
        );
    };
    let Some(protocol) = SerialProtocol::for_ids(&vid, &pid) else {
        return TargetProbe::present(
            Err(format!("{vid}:{pid} 无对应的串口查询协议")),
            "COM 接口在场，但协议未实现",
        );
    };
    match query(trimmed, protocol) {
        Some((level, charging)) => TargetProbe::present(
            Ok(Some((level, charging))),
            format!(
                "USB 串口 API 查询成功：{label}（{vid}:{pid}）电量 {level}%，充电={}",
                if charging { "是" } else { "否" }
            ),
        ),
        None => TargetProbe::present(
            Err("串口 API query 返回 None（打开/配置串口、写入查询帧、读取回包或解析失败之一；系统通道不记录原始收发帧）".to_string()),
            format!("COM 接口在场（{label}），但本次查询失败"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Dcb, GSP370_QUERY, Gsp370Scan, KRAKEN_EVENT_PREFIX, KRAKEN_QUERY, PROFILE_ID,
        SerialProtocol, dcb_gsp370, gsp370_reading, inzone_find_event, inzone_request,
        named_models, parse_kraken_reply, parse_level, scan_gsp370_reply, timeouts_gsp370,
    };
    use crate::util::ids_of;

    #[test]
    fn inzone_serial_frames_and_events() {
        assert_eq!(SerialProtocol::for_ids("054C", "0E53"), Some(SerialProtocol::InzoneH9));
        let request = inzone_request(0x41, 4, 1);
        assert_eq!(&request[..10], &[1, 0, 0xFC, 8, 0x96, 0xC3, 0x41, 4, 1, 1]);
        let sum = request[4..=10].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        assert_eq!(request[11], sum);

        // 链接事件：04 FF 0A 00 96 C3 12 01 10 01 00 01 sum → connected = 1
        let mut link = vec![0x04, 0xFF, 0x0A, 0x00, 0x96, 0xC3, 0x12, 0x01, 0x10, 0x01, 0x00, 0x01, 0];
        link[12] = link[4..=11].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        let p = inzone_find_event(&link, 0x12, 1, 13, 1).expect("link frame");
        assert_eq!(p[11], 1);
        link[12] ^= 1;
        assert!(inzone_find_event(&link, 0x12, 1, 13, 1).is_none());

        // 电量事件：04 FF 0B 00 96 C3 14 04 10 01 00 01 5A sum → 90% charging
        let mut battery = vec![0x04, 0xFF, 0x0B, 0x00, 0x96, 0xC3, 0x14, 0x04, 0x10, 0x01, 0x00, 0x01, 90, 0];
        battery[13] = battery[4..=12].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        let p = inzone_find_event(&battery, 0x14, 4, 14, 1).expect("battery frame");
        assert_eq!((p[12], p[11]), (90, 1));
        let mut prefixed = vec![0xFF, 0x01];
        prefixed.extend_from_slice(&battery);
        assert!(inzone_find_event(&prefixed, 0x14, 4, 14, 1).is_some());
        battery[12] = 101;
        // 重新计算校验，仍因电量越界被拒
        battery[13] = battery[4..=12].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        assert!(inzone_find_event(&battery, 0x14, 4, 14, 1).is_none());
    }

    #[test]
    fn profile_id_matches_the_core_constant_contract() {
        assert_eq!(PROFILE_ID, "serial");
    }

    #[test]
    fn ids_of_parses_usb_interface_paths() {
        assert_eq!(
            ids_of(r"\\?\usb#vid_373b&pid_11cb#5&2f3a1b#{86e0d1e0-8089-11d0-9ce4-08003e301f73}"),
            Some(("373B".to_string(), "11CB".to_string()))
        );
        // 大小写不敏感。
        assert_eq!(
            ids_of(r"\\?\USB#VID_1532&PID_052C#abc"),
            Some(("1532".to_string(), "052C".to_string()))
        );
        // 没有 vid_/pid_ 的路径（如根集线器）返回 None。
        assert_eq!(ids_of(r"\\?\pci#ven_8086&dev_1234#0"), None);
    }

    #[test]
    fn serial_protocols_select_frame_length_and_dtr() {
        assert_eq!(SerialProtocol::for_ids("373B", "11CB"), Some(SerialProtocol::Atk));
        assert_eq!(SerialProtocol::for_ids("3206", "0861"), Some(SerialProtocol::Atk));
        assert_eq!(SerialProtocol::for_ids("1532", "052C"), Some(SerialProtocol::Kraken));
        assert_eq!(SerialProtocol::for_ids("1532", "0000"), None);
        assert_eq!(SerialProtocol::Atk.frame_len(), 64);
        assert_eq!(SerialProtocol::Kraken.frame_len(), 28);
        assert!(!SerialProtocol::Atk.needs_dtr());
        assert!(SerialProtocol::Kraken.needs_dtr());
    }

    #[test]
    fn kraken_read_only_query_and_reply_parse() {
        assert_eq!(KRAKEN_QUERY.len(), 28);
        assert_eq!(&KRAKEN_QUERY[..7], &[0x01, 0xF3, 0xFF, 0x18, 0x02, 0x20, 0x24]);
        assert!(KRAKEN_QUERY[7..].iter().all(|byte| *byte == 0));

        let reply = [
            0x04, 0x0E, 0x1C, 0x01, 0xF3, 0xFF, 0x00, 0x02, 0x20, 0x24, 0x01, 0x0E, 0xB6, 0x1E,
        ];
        assert_eq!(parse_kraken_reply(&reply), Some((30, false)));
        let mut charging = reply;
        charging[10] = 0x05;
        assert_eq!(parse_kraken_reply(&charging), Some((30, true)));
        // Windows 可能把 HCI 事件首字节分两次交付，扫描前缀而不是固定偏移。
        let mut split = vec![0xFF, 0x01];
        split.extend_from_slice(&reply);
        assert_eq!(parse_kraken_reply(&split), Some((30, false)));
        // 链路事件、短帧、错误 opcode 和越界档位都不算电量。
        assert_eq!(parse_kraken_reply(&[0x04, 0xFF, 0x01, 0xE8]), None);
        assert_eq!(parse_kraken_reply(&reply[..KRAKEN_EVENT_PREFIX.len() + 1]), None);
        let mut wrong = reply;
        wrong[5] = 0xF2;
        assert_eq!(parse_kraken_reply(&wrong), None);
        let mut bad_level = reply;
        bad_level[13] = 101;
        assert_eq!(parse_kraken_reply(&bad_level), None);
    }

    #[test]
    fn parse_level_splits_percent_and_charging_bit() {
        // 0x4B = 75%，未充电。
        assert_eq!(parse_level(&[0x02, 0x4B, 0x00]), Some((75, false)));
        // 0xCB = 75% + bit7 → 充电中。
        assert_eq!(parse_level(&[0x02, 0xCB, 0x00]), Some((75, true)));
        // 100% 边界。
        assert_eq!(parse_level(&[0x02, 0x64]), Some((100, false)));
        // 低 7 位超过 100（串口噪声帧）不算有效读数。
        assert_eq!(parse_level(&[0x02, 0x7F]), None);
        // 帧太短。
        assert_eq!(parse_level(&[0x02]), None);
        assert_eq!(parse_level(&[]), None);
    }

    #[test]
    fn gsp370_scan_handles_reading_asleep_and_partial_frames() {
        // 正常读数：04 0E 05 01 9C FC 00 50 → 80%，无充电位（固定 false）。
        let battery = [0x04, 0x0E, 0x05, 0x01, 0x9C, 0xFC, 0x00, 0x50];
        let scan = scan_gsp370_reply(&battery);
        assert_eq!(scan, Gsp370Scan::Reading(80));
        assert_eq!(gsp370_reading(scan), Some((80, false)));

        // 100% 边界合法。
        let full = [0x04, 0x0E, 0x05, 0x01, 0x9C, 0xFC, 0x00, 0x64];
        assert_eq!(gsp370_reading(scan_gsp370_reply(&full)), Some((100, false)));

        // 关机/离联：04 0E 04 01 9C FC 0C → 完整应答但无电量（不得伪造 0%）。
        let asleep = [0x04, 0x0E, 0x04, 0x01, 0x9C, 0xFC, 0x0C];
        assert_eq!(scan_gsp370_reply(&asleep), Gsp370Scan::NoReading);
        assert_eq!(gsp370_reading(scan_gsp370_reply(&asleep)), None);

        // 未收全：缺 percent 字节 → 继续等待，不能误判为 80%。
        let partial = [0x04, 0x0E, 0x05, 0x01, 0x9C, 0xFC, 0x00];
        assert_eq!(scan_gsp370_reply(&partial), Gsp370Scan::Incomplete);
        assert_eq!(gsp370_reading(scan_gsp370_reply(&partial)), None);

        // 流式分段：先只有帧头 + 部分载荷，再补齐剩余字节。
        let mut split = vec![0x04, 0xE9, 0x00];
        split.extend_from_slice(&battery[..6]);
        assert_eq!(scan_gsp370_reply(&split), Gsp370Scan::Incomplete);
        split.extend_from_slice(&battery[6..]);
        assert_eq!(gsp370_reading(scan_gsp370_reply(&split)), Some((80, false)));

        // 非法 status / 越界 percent / 非法 length → 无有效读数。
        let bad_status = [0x04, 0x0E, 0x05, 0x01, 0x9C, 0xFC, 0x01, 0x50];
        assert_eq!(scan_gsp370_reply(&bad_status), Gsp370Scan::NoReading);
        assert_eq!(gsp370_reading(scan_gsp370_reply(&bad_status)), None);
        let over = [0x04, 0x0E, 0x05, 0x01, 0x9C, 0xFC, 0x00, 101];
        assert_eq!(scan_gsp370_reply(&over), Gsp370Scan::NoReading);
        let bad_len = [0x04, 0x0E, 0x04, 0x01, 0x9C, 0xFC, 0x00];
        assert_eq!(scan_gsp370_reply(&bad_len), Gsp370Scan::NoReading);

        // 无候选帧 / 空流。
        assert_eq!(
            scan_gsp370_reply(&[0x04, 0xE9, 0x00, 0x04, 0xE8, 0x00]),
            Gsp370Scan::NoFrame
        );
        assert_eq!(scan_gsp370_reply(&[]), Gsp370Scan::NoFrame);
    }

    #[test]
    fn gsp370_skips_events_garbage_and_bad_length_before_reply() {
        // 前置垃圾 + 接收器自身事件 04 E9 00 / 04 E8 00 + 长度不足 4 的伪候选帧，
        // 仍应继续扫描并找到后面的真实电量帧。
        let mut mixed = vec![0xFF, 0x04, 0xE9, 0x00, 0x12, 0x04, 0xE8, 0x00];
        mixed.extend_from_slice(&[0x04, 0x0E, 0x03, 0x01, 0x9C, 0xFC, 0x00]);
        mixed.extend_from_slice(&[0x04, 0x0E, 0x05, 0x01, 0x9C, 0xFC, 0x00, 0x50]);
        assert_eq!(scan_gsp370_reply(&mixed), Gsp370Scan::Reading(80));

        // 正常应答前有 04 E9 00 / 04 E8 00 与另一命令的应答。
        let mut with_other = vec![0x04, 0xE9, 0x00, 0x04, 0xE8, 0x00];
        with_other.extend_from_slice(&[0x04, 0x0E, 0x05, 0x01, 0xAB, 0xCD, 0x00, 0x7F]);
        with_other.extend_from_slice(&[0x04, 0x0E, 0x05, 0x01, 0x9C, 0xFC, 0x00, 0x3C]);
        assert_eq!(scan_gsp370_reply(&with_other), Gsp370Scan::Reading(60));

        // 只有事件与噪声时不会误报读数。
        assert_eq!(
            scan_gsp370_reply(&[0xFF, 0x04, 0xE9, 0x00, 0x04, 0xE8, 0x00, 0x00]),
            Gsp370Scan::NoFrame
        );
    }

    #[test]
    fn gsp370_protocol_baud_dcb_and_named_models() {
        // 1395 只按 GSP 370 的两个 PID 命中；其他 1395 设备（如 H3PRO/GSP 670）不走串口。
        assert_eq!(
            SerialProtocol::for_ids("1395", "009A"),
            Some(SerialProtocol::Gsp370)
        );
        assert_eq!(
            SerialProtocol::for_ids("1395", "00AB"),
            Some(SerialProtocol::Gsp370)
        );
        assert_eq!(SerialProtocol::for_ids("1395", "0303"), None);
        assert_eq!(SerialProtocol::for_ids("1395", "0101"), None);
        assert_eq!(SerialProtocol::for_ids("1395", "0000"), None);
        assert_eq!(SerialProtocol::Gsp370.frame_len(), 4);
        assert!(SerialProtocol::Gsp370.needs_dtr());
        assert_eq!(GSP370_QUERY, [0x01, 0x9C, 0xFC, 0x00]);

        // 921600 8N1、无校验无流控、DTR 与 RTS 同时置位。
        let dcb = dcb_gsp370();
        assert_eq!(dcb.dcblength as usize, std::mem::size_of::<Dcb>());
        assert_eq!(dcb.baudrate, 921_600);
        assert_eq!(dcb.fflags, 0x1 | 0x10 | 0x1000);
        assert_eq!(dcb.bytesize, 8);
        assert_eq!(dcb.parity, 0);
        assert_eq!(dcb.stopbits, 0);
        let limits = timeouts_gsp370();
        assert!(limits.read_total_timeout_constant <= 100);
        assert_eq!(limits.write_total_timeout_constant, 1000);

        // 具名通用通道：两个 GSP 370 条目都带（USB 串口）后缀，归入内置 EPOS 品牌。
        let named = named_models();
        let sennheiser = named
            .iter()
            .find(|model| model.label == "森海塞尔 Sennheiser GSP 370 耳机（USB 串口）")
            .expect("Sennheiser GSP 370 named model");
        assert_eq!(sennheiser.vendor, "EPOS");
        assert_eq!(sennheiser.ids, vec!["1395:009A".to_owned()]);
        assert_eq!(sennheiser.keywords, "EPOS 音珀 Sennheiser GSP 370 USB 串口 耳机");
        let epos = named
            .iter()
            .find(|model| model.label == "音珀 EPOS GSP 370 耳机（USB 串口）")
            .expect("EPOS GSP 370 named model");
        assert_eq!(epos.vendor, "EPOS");
        assert_eq!(epos.ids, vec!["1395:00AB".to_owned()]);
    }
}
