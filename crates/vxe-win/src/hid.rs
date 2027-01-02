//! HID enumeration and battery reads.
//!
//! The read logic is profile driven: [`vxe_core::battery::profiles`] says which usage
//! page to look at, which report to send, where the level / charging bytes live and
//! how to sample. This module owns only the Win32 plumbing (SetupAPI enumeration,
//! `CreateFileW` + overlapped `WriteFile`/`ReadFile`, `HidD_GetFeature`).
//!
//! Porting notes (intended behaviour):
//! * `require_pid_hit` keeps its inverted meaning: `false` tries the exact
//!   `pid`/`wired_pid` interfaces first and only then falls back to "same VID".
//! * `pick = mode_nonzero` only aggregates samples `> 0`; an all-zero sample set is
//!   reported as `sleep`, not `0%`.
//! * The whole device read runs on a detached thread with a `recv_timeout` deadline
//!   (`sampling.total_timeout_s`); timing out yields `sleep` and does not block the
//!   caller.
//! * A profile reply of exactly 0 bytes still counts as one full buffer
//!   (`nbytes = n or len(buf)`).
//! * `round()` uses banker's rounding (`f64::round_ties_even`), matching Python.
//!
//! Deliberate differences from the original implementation:
//! * `HidDevice` carries `product` / `manufacturer` (the original `list_hid` did
//!   not read strings); they are only filled by [`list_hid_detailed`], never on the read path.
//! * After `CancelIoEx` we wait (bounded) for the cancelled I/O to finish before the
//!   buffer and handle are released; the original freed them immediately, a
//!   use-after-free risk.
//! * `mode_nonzero` ties break to the smallest value; the original left the tie
//!   order unspecified ("不要依赖").

use std::collections::HashMap;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceInterfaceDetailW,
    SetupDiGetDevicePropertyW, SetupDiGetDeviceRegistryPropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_Parent, DEVPROPTYPE,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HidD_FreePreparsedData, HidD_GetFeature, HidD_GetInputReport,
    HidD_GetManufacturerString, HidD_GetPreparsedData, HidD_GetProductString, HidD_SetFeature,
    HidD_SetOutputReport, HidP_GetCaps, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{ResetEvent, WaitForSingleObject};
use windows::core::{GUID, PCWSTR};

use vxe_core::battery::decode;
use vxe_core::battery::profiles::{
    Access, Anchor, ByteTransform, ChargingRule, LevelEncoding, MatchRule, Pick, Profile, Step,
    StepAction, StepCondition, Transport, WriteMode,
};
use vxe_core::battery::{BatteryState, DeviceSpec, ReadResult};

use crate::diag::{self, IoStatus};
use crate::util::{crc16_modbus, crc16_xmodem};

thread_local! {
    /// Deadline for the current `read_by_profile` worker thread. Protocol loops
    /// check it through [`read_should_abort`] so a timed-out read stops instead
    /// of lingering in the background.
    static READ_DEADLINE: std::cell::Cell<Option<Instant>> =
        const { std::cell::Cell::new(None) };
}

fn read_should_abort() -> bool {
    if diag::should_abort() {
        return true;
    }
    READ_DEADLINE.with(|deadline| {
        deadline
            .get()
            .is_some_and(|at| Instant::now() >= at)
    })
}

fn handle_key(handle: HANDLE) -> isize {
    handle.0 as isize
}

fn last_error_code() -> Option<u32> {
    // SAFETY: GetLastError is a thread-local query with no pointer arguments.
    let code = unsafe { windows::Win32::Foundation::GetLastError().0 };
    (code != 0).then_some(code)
}

/// HID device interface class `{4D1E55B2-F16F-11CF-88CB-001111000030}`。
pub(crate) const HID_INTERFACE_GUID: GUID = GUID::from_u128(0x4D1E55B2_F16F_11CF_88CB_001111000030);

/// `HRESULT_FROM_WIN32(ERROR_IO_PENDING)` — the overlapped call was accepted.
const HRESULT_ERROR_IO_PENDING: i32 = 0x8007_03E5u32 as i32;

/// `cbSize = 8` for `SP_DEVICE_INTERFACE_DETAIL_DATA_W` is the DWORD-aligned size
/// used by 64-bit Windows (`size_of` also yields 8 there; the constant documents
/// the intent and keeps the 32-bit build aligned too).
const DETAIL_DATA_CB_SIZE: u32 = 8;

/// Extra room allocated beyond `requiredsize` (`create_string_buffer(req + 16)`).
const DETAIL_DATA_SLACK: usize = 16;

/// Longest device-internal I/O wait after `CancelIoEx` before giving up.
const CANCEL_WAIT_MS: u32 = 2_000;

/// `HidD_GetProductString` / `HidD_GetManufacturerString` buffer, in UTF-16 units.
const HID_STRING_CHARS: usize = 128;

/// Fallback when a profile carries a nonsense `total_timeout_s`.
const DEFAULT_TOTAL_TIMEOUT_S: f64 = 4.5;

// `CreateFileW` and `CreateEventW` live behind the `Win32_Security` feature of the
// `windows` crate, which this crate does not enable. Both are plain kernel32
// exports whose security-attribute argument is documented as optional (NULL), so
// they are declared here rather than widening the crate features.
//
// SAFETY: the declarations mirror the documented kernel32 ABI exactly (calling
// convention `system`, `HANDLE` is a pointer-sized opaque value, all pointer and
// length arguments are passed through unchanged), so calling them with the
// arguments used below is sound. Callers stay inside this module.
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
    fn CreateEventW(
        lpeventattributes: *const core::ffi::c_void,
        bmanualreset: i32,
        binitialstate: i32,
        lpname: *const u16,
    ) -> HANDLE;
}

/// One HID interface as exposed to the rest of the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidDevice {
    pub path: String,
    pub vid: String,
    pub pid: String,
    pub usage_page: u16,
    pub usage: u16,
    /// `HidP_GetCaps` 的 `FeatureReportByteLength`（扫描候选按 feature 长度过滤）。
    pub feat_len: u16,
    pub product: String,
    pub manufacturer: String,
    pub is_bluetooth: bool,
    /// 路径里的 `mi_XX` 接口号；非复合设备为 None。
    pub interface_no: Option<u8>,
    /// 路径里的 `colXX` 集合号；没有时为 None。
    pub collection_no: Option<u8>,
    /// 接收器/设备的稳定实例键（同一接收器的多个 collection 共用一个值）。
    pub instance: String,
}

/// An interface plus the report lengths taken from `HidP_GetCaps`.
///
/// The frozen [`HidDevice`] shape has no room for them, but sampling needs them as
/// the fallback when a profile leaves `out_len` / `in_len` unset (`d.in_len`).
#[derive(Debug, Clone)]
struct Interface {
    dev: HidDevice,
    in_len: u16,
    out_len: u16,
    feat_len: u16,
}

/// Owned Win32 handle; closes itself exactly once.
struct Handle(HANDLE);

impl Handle {
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        diag::handle_closed(handle_key(self.0));
        // SAFETY: the handle is owned by this guard and is closed exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

// ---------------------------------------------------------------------------
// Path parsing (`_grab` / `is_bluetooth`)
// ---------------------------------------------------------------------------

/// USB paths look like `vid_045e&pid_00b1`; BTHENUM paths look like
/// `VID&0002045e_PID&02fd` — the real id is the last 4 hex digits of the 4..8 digit
/// run. `low_path` must already be lower-cased.
fn grab(low_path: &str, tag: &str) -> String {
    let bytes = low_path.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut index = 0usize;
    while index + 4 <= bytes.len() {
        let head = &bytes[index..index + 3];
        if (head == b"vid" || head == b"pid")
            && (bytes[index + 3] == b'_' || bytes[index + 3] == b'&')
        {
            let start = index + 4;
            let mut end = start;
            while end < bytes.len()
                && end - start < 8
                && matches!(bytes[end], b'0'..=b'9' | b'a'..=b'f')
            {
                end += 1;
            }
            if end - start >= 4 {
                if head == tag_bytes {
                    return low_path[end - 4..end].to_ascii_uppercase();
                }
                // The regex equivalent consumed this run; continue after it.
                index = end;
                continue;
            }
            // Fewer than four hex digits: no match at this offset.
            index += 1;
            continue;
        }
        index += 1;
    }
    String::new()
}

/// True when the device instance path says the interface arrives over Bluetooth.
fn is_bluetooth_path(low_path: &str) -> bool {
    low_path.contains("bthenum")
        || low_path.contains("bluetooth")
        || low_path.contains("00001812-0000-1000-8000-00805f9b34fb")
        || low_path.contains("00001124-0000-1000-8000-00805f9b34fb")
}

/// `(vid, pid, is_bluetooth)` for one interface path.
pub(crate) fn parse_ids(path: &str) -> (String, String, bool) {
    let low = path.to_ascii_lowercase();
    (
        grab(&low, "vid"),
        grab(&low, "pid"),
        is_bluetooth_path(&low),
    )
}

/// `(interface_no, collection_no)` from the path's interface segment.
fn parse_mi_col(path: &str) -> (Option<u8>, Option<u8>) {
    let low = path.to_ascii_lowercase();
    let mut parts = low.split('#');
    let _device = parts.next();
    let Some(interface) = parts.next() else {
        return (None, None);
    };
    let mut interface_no = None;
    let mut collection_no = None;
    for part in interface.split('&') {
        if let Some(rest) = part.strip_prefix("mi_") {
            interface_no = u8::from_str_radix(rest, 16).ok();
        } else if let Some(rest) = part.strip_prefix("col") {
            collection_no = rest.parse::<u8>().ok();
        }
    }
    (interface_no, collection_no)
}

/// 同一接收器的多个 collection 共用实例键：路径里 `#8&687e681&0&0003#` 的
/// `8&687e681`；两个同 VID/PID 的接收器会得到不同的哈希。
pub(crate) fn instance_of(path: &str) -> String {
    let low = path.to_ascii_lowercase();
    // `\\?\hid#<interface>#<instance>#{guid}`：实例是第三段。
    let mut parts = low.split('#');
    let _device = parts.next();
    let _interface = parts.next();
    let Some(segment) = parts.next() else {
        return low;
    };
    if segment.is_empty() {
        return low;
    }
    segment
        .rsplit_once("&0&")
        .map(|(prefix, _)| prefix.to_string())
        .unwrap_or_else(|| segment.to_string())
}

// ---------------------------------------------------------------------------
// SetupAPI enumeration
// ---------------------------------------------------------------------------

/// Enumerate every present HID device interface path, in SetupAPI order.
fn enum_paths() -> Vec<String> {
    enum_interface_paths(&HID_INTERFACE_GUID)
}

/// 枚举某个设备接口类下所有在场接口的路径。
///
/// HID 用 [`HID_INTERFACE_GUID`]，串口通道用 `GUID_DEVINTERFACE_COMPORT`；
/// 两边共用同一套 SetupDi 两段式取路径的逻辑，避免各写一份。
pub(crate) fn enum_interface_paths(class: &GUID) -> Vec<String> {
    let mut paths = Vec::new();

    // SAFETY: the class GUID is a valid static; enumerator and parent window are
    // documented as optional (NULL).
    let set = unsafe {
        SetupDiGetClassDevsW(
            Some(class),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    let Ok(set) = set else {
        return paths;
    };

    let mut index = 0u32;
    loop {
        let mut data = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `set` is a live device info set; `data.cbSize` is initialized and
        // `data` is a valid out-parameter. Any error (including
        // ERROR_NO_MORE_ITEMS) ends the enumeration.
        let ok = unsafe { SetupDiEnumDeviceInterfaces(set, None, class, index, &mut data) };
        if ok.is_err() {
            break;
        }
        index += 1;
        if let Some(path) = interface_path(set, &data) {
            paths.push(path);
        }
    }

    // SAFETY: `set` came from SetupDiGetClassDevsW and is released exactly once.
    let _ = unsafe { SetupDiDestroyDeviceInfoList(set) };
    paths
}

/// Second half of the two-pass `SetupDiGetDeviceInterfaceDetailW` dance.
fn interface_path(set: HDEVINFO, data: &SP_DEVICE_INTERFACE_DATA) -> Option<String> {
    let mut required = 0u32;
    // SAFETY: first pass only asks for the required byte count; `required` is a
    // valid out-parameter and the call is expected to fail with ERROR_INSUFFICIENT_BUFFER.
    let _ =
        unsafe { SetupDiGetDeviceInterfaceDetailW(set, data, None, 0, Some(&mut required), None) };
    if required == 0 {
        return None;
    }

    // Allocates `required + 16` bytes. `u32` words give the 4-byte alignment the
    // detail struct requires (a `Vec<u8>` would only be 1-byte aligned).
    let words = (required as usize + DETAIL_DATA_SLACK).div_ceil(4);
    let mut buffer = vec![0u32; words];
    let detail = buffer
        .as_mut_ptr()
        .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();

    // SAFETY: `buffer` holds at least `required` bytes and is 4-byte aligned;
    // the same DWORD value is written before the second call.
    unsafe { (*detail).cbSize = DETAIL_DATA_CB_SIZE };

    // SAFETY: same buffer and size that the first pass reported.
    let ok = unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            set,
            data,
            Some(detail),
            required,
            Some(&mut required),
            None,
        )
    };
    if ok.is_err() {
        return None;
    }

    // SAFETY: the call filled `buffer` with a NUL-terminated UTF-16 device path that
    // starts right after the DWORD `cbSize` field.
    let wide = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u16>(), words * 2) };
    let start = 2; // two UTF-16 units == the 4-byte cbSize prefix
    let end = wide[start..]
        .iter()
        .position(|unit| *unit == 0)
        .map(|offset| start + offset)
        .unwrap_or(wide.len());
    let path = String::from_utf16_lossy(&wide[start..end]);
    (!path.is_empty()).then_some(path)
}

// ---------------------------------------------------------------------------
// Handles, caps and strings
// ---------------------------------------------------------------------------

/// `CreateFileW` with `FILE_SHARE_READ | FILE_SHARE_WRITE` and `OPEN_EXISTING`.
///
/// `write` 只是 [`Access`] 的两档快捷写法；需要零权限（雷蛇鼠标拒绝 `GENERIC_READ`）
/// 时走 [`open_path_with`]。
fn open_path(path: &str, write: bool, overlapped: bool) -> Option<Handle> {
    open_path_with(
        path,
        if write { Access::Write } else { Access::Read },
        overlapped,
    )
}

/// `open_path_with` 的结构化失败原因：打开失败保留 Win32 错误码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HidppIoFailure {
    OpenFailed { win32: u32 },
    WriteFailed,
    ReadTimeout,
}

/// 按显式访问权限打开设备接口（失败返回 Win32 错误码）。
fn open_path_result(path: &str, access: Access, overlapped: bool) -> Result<Handle, u32> {
    if diag::enabled() && diag::should_abort() {
        return Err(0);
    }
    use std::ffi::OsStr;

    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let desired = match access {
        // 零权限：只允许 `HidD_*` 控制传输。雷蛇鼠标的私有集合拒绝 GENERIC_READ。
        Access::Zero => 0,
        Access::Read => GENERIC_READ.0,
        Access::Write => GENERIC_READ.0 | GENERIC_WRITE.0,
    };
    let flags = if overlapped {
        FILE_FLAG_OVERLAPPED.0
    } else {
        0
    };

    // SAFETY: `wide` is NUL-terminated and outlives the call; the security-attribute
    // and template-handle arguments are documented as optional (NULL). The returned
    // handle is owned by `Handle`, which only stores invalid-free values.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            desired,
            FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0,
            ptr::null(),
            OPEN_EXISTING.0,
            flags,
            HANDLE(ptr::null_mut()),
        )
    };
    let ok = !handle.is_invalid();
    let error = if ok { None } else { last_error_code() };
    let access_text = match access {
        Access::Zero => "零权限",
        Access::Read => "只读",
        Access::Write => "读写",
    };
    if diag::enabled() {
        diag::opened(path, handle_key(handle), ok, access_text, overlapped, error);
    }
    if ok {
        Ok(Handle(handle))
    } else {
        Err(error.unwrap_or(0))
    }
}

/// 按显式访问权限打开设备接口。
fn open_path_with(path: &str, access: Access, overlapped: bool) -> Option<Handle> {
    open_path_result(path, access, overlapped).ok()
}

/// `open_handle`: read/write first, read-only fallback when allowed, then zero
/// access for collections that reject `GENERIC_READ` (Razer private battery
/// collections). Zero-access handles still support `HidD_*` capability queries
/// and feature reports.
/// 零权限/只读句柄读 HID 产品串（不依赖 HID++ 问答）；被独占打不开时返回空。
pub(crate) fn interface_product_string(path: &str) -> Option<String> {
    let handle = open_path_result(path, Access::Zero, false)
        .or_else(|_| open_path_result(path, Access::Read, false))
        .ok()?;
    let (product, _manufacturer) = hid_strings(handle.raw());
    let product = product.trim().to_owned();
    (!product.is_empty() && !crate::util::is_garbled(&product)).then_some(product)
}

/// 按设备接口路径匹配在位 PnP 设备节点名（友好名优先，过滤通用占位名）。
pub(crate) fn pnp_name_for_hid_path(path: &str) -> Option<String> {
    let (vid, pid, _) = parse_ids(path);
    if vid.is_empty() || pid.is_empty() {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    let (mi, col) = parse_mi_col(&lower);
    let devices = pnp_devices();
    let usable = |name: &str| {
        let trimmed = name.trim();
        !trimmed.is_empty() && !crate::util::is_generic_device_name(trimmed)
    };
    let mut keys: Vec<String> = Vec::new();
    if let (Some(mi), Some(col)) = (mi, col) {
        keys.push(format!(
            "hid\\vid_{vid}&pid_{pid}&mi_{mi:02x}&col{col:02x}\\"
        ));
    }
    keys.push(format!("hid\\vid_{vid}&pid_{pid}\\"));
    keys.push(format!("usb\\vid_{vid}&pid_{pid}\\"));
    for key in &keys {
        if let Some((_, name)) = devices
            .iter()
            .find(|(id, name)| id.starts_with(key.as_str()) && usable(name))
        {
            return Some(name.trim().to_owned());
        }
    }
    let needle = format!("vid_{vid}&pid_{pid}");
    devices
        .iter()
        .find(|(id, name)| {
            (id.starts_with("hid\\") || id.starts_with("usb\\"))
                && id.contains(&needle)
                && usable(name)
        })
        .map(|(_, name)| name.trim().to_owned())
}

fn open_interface(path: &str, read_only: bool) -> Option<Handle> {
    interface_open_accesses(read_only)
        .iter()
        .copied()
        .find_map(|access| open_path_with(path, access, false))
}

fn interface_open_accesses(read_only: bool) -> &'static [Access] {
    if read_only {
        &[Access::Write, Access::Read, Access::Zero]
    } else {
        &[Access::Write]
    }
}

/// `HidD_GetPreparsedData` → `HidP_GetCaps` → `HidD_FreePreparsedData`.
///
/// Returns `None` only when the preparsed data could not be obtained; a failing
/// `HidP_GetCaps` leaves a zeroed struct, exactly like `_caps`.
fn read_caps(handle: HANDLE) -> Option<HIDP_CAPS> {
    let mut preparsed = PHIDP_PREPARSED_DATA::default();
    // SAFETY: `handle` is an open HID handle and `preparsed` is a valid out-parameter.
    if !unsafe { HidD_GetPreparsedData(handle, &mut preparsed) } {
        return None;
    }
    // SAFETY: HIDP_CAPS is a POD struct of u16 fields; zeroed is a valid value.
    let mut caps: HIDP_CAPS = unsafe { std::mem::zeroed() };
    // SAFETY: `preparsed` was produced for this handle and is still allocated.
    let _status = unsafe { HidP_GetCaps(preparsed, &mut caps) };
    // SAFETY: the preparsed data is freed exactly once here.
    let _ = unsafe { HidD_FreePreparsedData(preparsed) };
    Some(caps)
}

/// 读取单个 HID 接口的报告能力：`(usage_page, usage, in_len, out_len, feat_len)`。
///
/// 只给已知 PID 的集合筛选调用，避免为了取 caps 去打开全系统 HID 接口。
pub(crate) fn interface_report_caps(path: &str) -> Option<(u16, u16, u16, u16, u16)> {
    let handle = open_interface(path, true)?;
    let caps = read_caps(handle.raw())?;
    Some((
        caps.UsagePage,
        caps.Usage,
        caps.InputReportByteLength,
        caps.OutputReportByteLength,
        caps.FeatureReportByteLength,
    ))
}

type HidStringFn = unsafe fn(HANDLE, *mut core::ffi::c_void, u32) -> bool;

/// Read one UTF-16 device string; missing strings become an empty `String`
/// (`_hid_string`).
fn hid_string(get: HidStringFn, handle: HANDLE) -> String {
    let mut buffer = [0u16; HID_STRING_CHARS];
    // SAFETY: `buffer` is a valid `HID_STRING_CHARS * 2` byte writable buffer and the
    // length passed matches it (same as `sizeof(create_unicode_buffer(128))`).
    let ok = unsafe {
        get(
            handle,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * size_of::<u16>()) as u32,
        )
    };
    if !ok {
        return String::new();
    }
    let end = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end]).trim().to_string()
}

/// `(product, manufacturer)` for one open handle.
fn hid_strings(handle: HANDLE) -> (String, String) {
    (
        hid_string(HidD_GetProductString, handle),
        hid_string(HidD_GetManufacturerString, handle),
    )
}

/// Enumerate HID interfaces (`list_hid`).
///
/// Every interface is opened read/write first; when that fails and `read_only` is
/// set the interface is retried read-only (Bluetooth collections and standard
/// battery pages usually reject writes), then zero-access (Razer private battery
/// collections reject `GENERIC_READ`).
/// 一次枚举得到的接口报告能力（探测模板筛选用）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReportCaps {
    pub in_len: u16,
    pub out_len: u16,
    pub feat_len: u16,
}

/// 带产品/厂商字符串的扫描：型号目录需要产品名区分共用 VID:PID。
pub fn list_hid_detailed(read_only: bool) -> Vec<HidDevice> {
    list_interfaces(0, read_only, true)
        .into_iter()
        .map(|interface| interface.dev)
        .collect()
}

/// `list_hid` with the `min_page` floor and an optional string read.
fn list_interfaces(min_page: u16, read_only: bool, with_strings: bool) -> Vec<Interface> {
    let _quiet = diag::quiet();
    let mut found = Vec::new();
    for path in enum_paths() {
        let Some(handle) = open_interface(&path, read_only) else {
            continue;
        };
        let Some(caps) = read_caps(handle.raw()) else {
            continue;
        };
        if caps.UsagePage < min_page {
            continue;
        }
        let (product, manufacturer) = if with_strings {
            hid_strings(handle.raw())
        } else {
            (String::new(), String::new())
        };
        let (vid, pid, is_bluetooth) = parse_ids(&path);
        let (interface_no, collection_no) = parse_mi_col(&path);
        found.push(Interface {
            dev: HidDevice {
                instance: instance_of(&path),
                path,
                vid,
                pid,
                usage_page: caps.UsagePage,
                usage: caps.Usage,
                feat_len: caps.FeatureReportByteLength,
                product,
                manufacturer,
                is_bluetooth,
                interface_no,
                collection_no,
            },
            in_len: caps.InputReportByteLength,
            out_len: caps.OutputReportByteLength,
            feat_len: caps.FeatureReportByteLength,
        });
    }
    found
}

// ---------------------------------------------------------------------------
// Overlapped write / read (`_io`, `query_ex`, `read_feature`)
// ---------------------------------------------------------------------------

enum IoOp<'a> {
    Write(&'a [u8]),
    Read(&'a mut Vec<u8>),
}

struct IoOutcome {
    transferred: Option<u32>,
    /// Cancellation could not be confirmed; the buffer and slot were leaked inside
    /// `io_once` so the caller must not touch them again.
    leaked: bool,
    status: IoStatus,
}

impl IoOutcome {
    fn failed(status: IoStatus) -> Self {
        Self {
            transferred: None,
            leaked: false,
            status,
        }
    }
}

struct IoSlot {
    event: HANDLE,
    overlapped: Box<OVERLAPPED>,
}

// SAFETY: HANDLE/OVERLAPPED 只在调用线程与内核之间传递，不共享可变的 Rust 引用。
unsafe impl Send for IoSlot {}

static IO_SLOTS: Mutex<Vec<IoSlot>> = Mutex::new(Vec::new());
const IO_SLOT_CAP: usize = 16;

fn take_io_slot() -> Option<IoSlot> {
    if let Some(mut slot) = IO_SLOTS
        .lock()
        .ok()
        .and_then(|mut pool| pool.pop())
    {
        // SAFETY: `slot.event` 由本函数独占，无在途 I/O。
        if unsafe { ResetEvent(slot.event) }.is_ok() {
            *slot.overlapped = OVERLAPPED {
                hEvent: slot.event,
                ..Default::default()
            };
            return Some(slot);
        }
        // SAFETY: 没有在途 I/O；重置失败时关闭旧事件并重新创建。
        let _ = unsafe { CloseHandle(slot.event) };
    }
    // SAFETY: NULL attributes / name create a fresh unnamed manual-reset event.
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if event.is_invalid() {
        return None;
    }
    Some(IoSlot {
        event,
        overlapped: Box::new(OVERLAPPED {
            hEvent: event,
            ..Default::default()
        }),
    })
}

fn put_io_slot(mut slot: IoSlot) {
    *slot.overlapped = OVERLAPPED::default();
    // SAFETY: `slot` 独占且无在途 I/O，重置事件供下次复用。
    let _ = unsafe { ResetEvent(slot.event) };
    if let Ok(mut pool) = IO_SLOTS.lock()
        && pool.len() < IO_SLOT_CAP
    {
        pool.push(slot);
        return;
    }
    // SAFETY: 池已满且没有在途 I/O，关闭事件并释放 OVERLAPPED。
    let _ = unsafe { CloseHandle(slot.event) };
}

/// One overlapped `WriteFile` / `ReadFile` bounded by `timeout_ms` and the
/// thread-local read deadline.
///
/// On timeout the request is cancelled and awaited. If the driver still has not
/// completed the cancellation after `CANCEL_WAIT_MS`, the slot (event + OVERLAPPED)
/// and the kernel-visible buffer are deliberately leaked so the kernel never writes
/// into freed memory; callers only need to check `leaked`.
fn io_once(handle: HANDLE, mut op: IoOp<'_>, timeout_ms: u32) -> IoOutcome {
    let diag_on = diag::enabled();
    let key = handle_key(handle);
    let mut timeout_ms = timeout_ms;
    if let Some(deadline) = READ_DEADLINE.with(|slot| slot.get()) {
        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        if remaining.is_zero() {
            let status = if diag::cancelled() {
                IoStatus::Cancelled
            } else {
                IoStatus::TimedOut
            };
            match &op {
                IoOp::Write(bytes) => diag::record_write(key, bytes, 0, bytes.len(), &status),
                IoOp::Read(bytes) => diag::record_read(key, &[], 0, bytes.len(), &status),
            }
            return IoOutcome::failed(status);
        }
        timeout_ms = timeout_ms.min(remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32);
    }
    if diag_on {
        match diag::remaining_ms() {
            Some(0) => {
                let status = if diag::cancelled() {
                    IoStatus::Cancelled
                } else {
                    IoStatus::TimedOut
                };
                match &op {
                    IoOp::Write(bytes) => {
                        diag::record_write(key, bytes, 0, bytes.len(), &status)
                    }
                    IoOp::Read(bytes) => {
                        diag::record_read(key, &[], 0, bytes.len(), &status)
                    }
                }
                return IoOutcome::failed(status);
            }
            Some(remaining) => timeout_ms = timeout_ms.min(remaining.max(1)),
            None => {}
        }
    }

    let Some(slot) = take_io_slot() else {
        let status = IoStatus::Error(last_error_code().unwrap_or(0));
        if diag_on {
            match &op {
                IoOp::Write(bytes) => {
                    diag::record_write(key, bytes, 0, bytes.len(), &status)
                }
                IoOp::Read(bytes) => diag::record_read(key, &[], 0, bytes.len(), &status),
            }
        }
        return IoOutcome::failed(status);
    };
    let mut slot = Some(slot);
    let event = slot.as_ref().expect("io slot").event;
    let mut transferred = 0u32;
    let mut owned_write: Option<Vec<u8>> = match &op {
        IoOp::Write(bytes) => Some(bytes.to_vec()),
        IoOp::Read(_) => None,
    };

    // SAFETY: `handle` is open with FILE_FLAG_OVERLAPPED, the buffers outlive the
    // call (and the wait below) and `slot.overlapped` is a valid, zeroed structure
    // with a private event.
    let started = match &mut op {
        IoOp::Write(_) => unsafe {
            WriteFile(
                handle,
                Some(owned_write.as_deref().unwrap_or(&[])),
                Some(&mut transferred),
                Some(&mut *slot.as_mut().expect("io slot").overlapped),
            )
        },
        IoOp::Read(buffer) => unsafe {
            ReadFile(
                handle,
                Some(buffer.as_mut_slice()),
                Some(&mut transferred),
                Some(&mut *slot.as_mut().expect("io slot").overlapped),
            )
        },
    };

    let mut outcome = IoOutcome {
        transferred: None,
        leaked: false,
        status: IoStatus::Progress,
    };
    match started {
        Ok(()) => {
            outcome.transferred = Some(transferred);
            outcome.status = IoStatus::Ok;
        }
        Err(error) if error.code().0 == HRESULT_ERROR_IO_PENDING => {
            // SAFETY: waiting on the private event of this overlapped operation.
            if unsafe { WaitForSingleObject(event, timeout_ms) } != WAIT_OBJECT_0 {
                // SAFETY: cancelling only this request; the pointer stays valid.
                let _ = unsafe {
                    CancelIoEx(
                        handle,
                        Some(&*slot.as_ref().expect("io slot").overlapped),
                    )
                };
                // SAFETY: same private event, bounded wait for the cancellation.
                if unsafe { WaitForSingleObject(event, CANCEL_WAIT_MS) } != WAIT_OBJECT_0 {
                    eprintln!(
                        "[hid] cancellation not confirmed; leaking overlapped/buffer to avoid UAF"
                    );
                    if let Some(bytes) = owned_write.take() {
                        std::mem::forget(bytes);
                    }
                    if let IoOp::Read(buffer) = &mut op {
                        let leaked = std::mem::take(&mut **buffer);
                        std::mem::forget(leaked);
                    }
                    // 取走并 forget：内核可能仍在访问 OVERLAPPED/缓冲区，不能释放。
                    std::mem::forget(slot.take());
                    outcome.leaked = true;
                    outcome.status = IoStatus::TimedOut;
                } else {
                    // SAFETY: reaps the (aborted) result so the kernel is done with the
                    // buffer; the error code is intentionally ignored (aborted I/O).
                    let _ = unsafe {
                        GetOverlappedResult(
                            handle,
                            &*slot.as_ref().expect("io slot").overlapped,
                            &mut transferred,
                            false,
                        )
                    };
                    outcome.status = IoStatus::TimedOut;
                }
            } else {
                // SAFETY: the event signalled completion, so this only collects the
                // transferred byte count.
                let result = unsafe {
                    GetOverlappedResult(
                        handle,
                        &*slot.as_ref().expect("io slot").overlapped,
                        &mut transferred,
                        false,
                    )
                };
                if result.is_ok() {
                    outcome.transferred = Some(transferred);
                    outcome.status = IoStatus::Ok;
                } else {
                    outcome.status = IoStatus::Error(
                        last_error_code().unwrap_or(error.code().0 as u32),
                    );
                }
            }
        }
        Err(error) => {
            outcome.status = IoStatus::Error(error.code().0 as u32);
        }
    }

    if !outcome.leaked && let Some(slot) = slot.take() {
        put_io_slot(slot);
    }
    if diag_on {
        let transferred = outcome.transferred.unwrap_or(0) as usize;
        match &op {
            IoOp::Write(bytes) => {
                diag::record_write(key, bytes, transferred, bytes.len(), &outcome.status)
            }
            IoOp::Read(bytes) => {
                let count = transferred.min(bytes.len());
                diag::record_read(key, &bytes[..count], transferred, bytes.len(), &outcome.status)
            }
        }
    }
    outcome
}

/// `query_ex`: write `out_len` bytes (zero padded) then read `in_len` bytes.
fn query(
    path: &str,
    payload: &[u8],
    out_len: usize,
    in_len: usize,
    timeout_ms: u32,
) -> Option<Vec<u8>> {
    query_matching(
        path,
        payload,
        out_len,
        in_len,
        timeout_ms,
        None,
        WriteMode::WriteFile,
    )
}

fn padded_frame(payload: &[u8], out_len: usize) -> Vec<u8> {
    let mut frame = vec![0u8; out_len.max(1)];
    let copied = payload.len().min(frame.len());
    frame[..copied].copy_from_slice(&payload[..copied]);
    frame
}

/// 打开接口并发一次请求帧：`SetOutputReport` 走控制传输，其余 `WriteFile`。
/// `require_full_write` 为真时要求写入字节数等于整帧长度。
fn send_frame(
    path: &str,
    frame: &[u8],
    write_timeout_ms: u32,
    write_mode: WriteMode,
    require_full_write: bool,
) -> Option<Handle> {
    if write_mode == WriteMode::SetOutputReport {
        // 先打开读句柄，确保控制输出发出的回包能被该句柄排队接收。
        let handle = open_path(path, true, true)?;
        if !set_output_report(path, frame) {
            return None;
        }
        return Some(handle);
    }
    let handle = open_path(path, true, true)?;
    let write = io_once(handle.raw(), IoOp::Write(frame), write_timeout_ms);
    if write.leaked {
        return None;
    }
    let written = write.transferred? as usize;
    if require_full_write && written != frame.len() {
        return None;
    }
    Some(handle)
}

/// 读一帧原始回包；`zero_is_full` 为真时 0 字节按完整缓冲处理（nbytes = n or len(buf)），
/// 为假时视为没有回包。
fn read_frame(
    handle: &Handle,
    in_len: usize,
    timeout_ms: u32,
    zero_is_full: bool,
) -> Option<Vec<u8>> {
    let mut read_buffer = vec![0u8; in_len.max(1)];
    let read = io_once(handle.raw(), IoOp::Read(&mut read_buffer), timeout_ms);
    if read.leaked {
        return None;
    }
    let count = read.transferred? as usize;
    if count == 0 && !zero_is_full {
        return None;
    }
    let count = if count == 0 {
        read_buffer.len()
    } else {
        count.min(read_buffer.len())
    };
    read_buffer.truncate(count);
    Some(read_buffer)
}

fn query_matching(
    path: &str,
    payload: &[u8],
    out_len: usize,
    in_len: usize,
    timeout_ms: u32,
    profile: Option<&Profile>,
    write_mode: WriteMode,
) -> Option<Vec<u8>> {
    let write_buffer = padded_frame(payload, out_len);
    let write_timeout = if profile.is_some_and(|p| p.id == "atk-a87-pro") {
        400
    } else {
        timeout_ms
    };
    let handle = send_frame(
        path,
        &write_buffer,
        write_timeout,
        write_mode,
        profile.is_some(),
    )?;

    let deadline = std::time::Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let read_buffer = read_frame(
            &handle,
            in_len,
            remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32,
            true,
        )?;
        if profile.is_none_or(|p| {
            let reading = parse_report(p, &read_buffer, false);
            reading.0.is_some() || (reading.1 && CLOUD_FLIGHT_PROFILES.contains(&p.id.as_str()))
        }) {
            return Some(read_buffer);
        }
    }
}

/// `HidD_SetOutputReport` on a synchronous read/write handle (ROG PELTA).
fn set_output_report(path: &str, frame: &[u8]) -> bool {
    let Some(handle) = open_path(path, true, false) else {
        return false;
    };
    // SAFETY: `frame` is a valid readable buffer and the length matches it;
    // the handle comes from a successful read/write open.
    let ok = unsafe { HidD_SetOutputReport(handle.raw(), frame.as_ptr().cast(), frame.len() as u32) };
    if diag::enabled() {
        let error = if ok { None } else { last_error_code() };
        diag::record_output_report(handle_key(handle.raw()), frame, ok, error);
    }
    ok
}

/// `read_feature`: `HidD_GetFeature` on a read-only handle.
fn read_feature(path: &str, report_id: u8, length: usize, access: Access) -> Option<Vec<u8>> {
    let handle = open_path_with(path, access, false)?;
    let size = length.clamp(1, 1024);
    let mut buffer = vec![0u8; size];
    buffer[0] = report_id;
    // SAFETY: `buffer` is `size` bytes long and the length passed matches it; the
    // handle comes from a successful open with the profile's requested access.
    let ok = unsafe { HidD_GetFeature(handle.raw(), buffer.as_mut_ptr().cast(), size as u32) };
    if diag::enabled() {
        let error = if ok { None } else { last_error_code() };
        diag::record_feature_read(handle_key(handle.raw()), report_id, size, &buffer, ok, error);
    }
    ok.then_some(buffer)
}

/// `feature_write_read` 的写半程：`HidD_SetFeature` 把查询帧写进 feature 报告。
fn set_feature(path: &str, payload: &[u8], length: usize) -> bool {
    set_feature_access(path, payload, length, Access::Write)
}

/// 按指定访问权限写 Feature 报告；零权限句柄失败时回退读写句柄。
fn set_feature_access(path: &str, payload: &[u8], length: usize, access: Access) -> bool {
    let write_with = |acc: Access| -> bool {
        let Some(handle) = open_path_with(path, acc, false) else {
            return false;
        };
        let size = length.clamp(1, 1024);
        let mut buffer = vec![0u8; size];
        let n = payload.len().min(size);
        buffer[..n].copy_from_slice(&payload[..n]);
        // SAFETY: `buffer` is `size` bytes and matches the length passed; the handle
        // comes from a successful open with the requested access.
        let ok = unsafe { HidD_SetFeature(handle.raw(), buffer.as_ptr().cast(), size as u32) };
        if diag::enabled() {
            let error = if ok { None } else { last_error_code() };
            diag::record_feature_write(handle_key(handle.raw()), &buffer, ok, error);
        }
        ok
    };
    if access == Access::Write {
        write_with(Access::Write)
    } else {
        write_with(access) || write_with(Access::Write)
    }
}

/// 在已打开的句柄上写 Feature 报告。
fn set_feature_handle(handle: &Handle, payload: &[u8], length: usize) -> bool {
    let size = length.clamp(1, 1024);
    let mut buffer = vec![0u8; size];
    let n = payload.len().min(size);
    buffer[..n].copy_from_slice(&payload[..n]);
    // SAFETY: `buffer` is `size` bytes and matches the length passed.
    let ok = unsafe { HidD_SetFeature(handle.raw(), buffer.as_ptr().cast(), size as u32) };
    if diag::enabled() {
        let error = if ok { None } else { last_error_code() };
        diag::record_feature_write(handle_key(handle.raw()), &buffer, ok, error);
    }
    ok
}

/// 在已打开的句柄上读当前 Input 报告（`HidD_GetInputReport`，只读快照）。
fn get_input_report_handle(handle: &Handle, report_id: u8, length: usize) -> Option<Vec<u8>> {
    let size = length.clamp(1, 1024);
    let mut buffer = vec![0u8; size];
    buffer[0] = report_id;
    // SAFETY: `buffer` is `size` bytes and matches the length passed.
    let ok = unsafe { HidD_GetInputReport(handle.raw(), buffer.as_mut_ptr().cast(), size as u32) };
    if diag::enabled() {
        let error = if ok { None } else { last_error_code() };
        diag::record_input_report_read(
            handle_key(handle.raw()),
            report_id,
            size,
            &buffer,
            ok,
            error,
        );
    }
    ok.then_some(buffer)
}

/// 只监听 Input Report，不向设备写任何请求（被动 profile 的单次探测）。
fn read_passive(
    path: &str,
    in_len: usize,
    timeout_ms: u32,
    profile: &Profile,
    device_pid: Option<&str>,
) -> Option<Vec<u8>> {
    let handle = open_path(path, false, true)?;
    let deadline = std::time::Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        if diag::enabled() && diag::should_abort() {
            return None;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let mut buffer = vec![0u8; in_len.max(1)];
        let read = io_once(
            handle.raw(),
            IoOp::Read(&mut buffer),
            remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32,
        );
        if read.leaked {
            return None;
        }
        let Some(count) = read.transferred else {
            continue;
        };
        let count = count as usize;
        if count == 0 {
            continue;
        }
        buffer.truncate(count.min(buffer.len()));
        if parse_report_pid(profile, &buffer, false, device_pid).0.is_some() {
            return Some(buffer);
        }
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (profile driven parsing)
// ---------------------------------------------------------------------------

/// `Some(value)` when non-zero, otherwise `None`. Mirrors Python's `a or b`.
fn nonzero(value: Option<usize>) -> Option<usize> {
    value.filter(|value| *value > 0)
}

/// First of `preferred` (when non-zero) and `fallback` — Python `a or b`.
fn or_len(preferred: Option<usize>, fallback: usize) -> usize {
    nonzero(preferred).unwrap_or(fallback)
}

/// 协议声明的输出报告长度超过接口实际报告长度时按接口长度截断：
/// 同 VID:PID 的旧型号（如飞智 04B4:2412 的 12B 输出口）写超长只会部分写入而失败。
fn clamp_out_len(declared: usize, interface_out: u16) -> usize {
    let actual = usize::from(interface_out);
    if actual > 0 && declared > actual {
        actual
    } else {
        declared
    }
}

/// `LINK_BT`: 蓝牙 → Bluetooth only, 2.4G/USB/有线 → non-Bluetooth only,
/// anything else (including empty) → no filter.
fn link_filter(link: &str) -> Option<bool> {
    match link.trim() {
        "蓝牙" => Some(true),
        "2.4G" | "USB" | "有线" => Some(false),
        _ => None,
    }
}

/// `match` 判据里只依赖 [`HidDevice`] 的部分（usage_page / usage / interface / collection）。
///
/// 发现层手上只有 `HidDevice`、没有 [`Interface`] 的报告长度，所以单独暴露这一段，
/// 免得两处各写一份判据——不一致会出现「添加页能扫到、读取却挑不中接口」。
pub(crate) fn device_matches_rule(device: &HidDevice, rule: &MatchRule) -> bool {
    if !rule.ignore_usage_page && device.usage_page != rule.usage_page {
        return false;
    }
    if rule.usage.is_some_and(|usage| device.usage != usage) {
        return false;
    }
    if let Some(want) = rule.interface {
        let actual = device.interface_no.unwrap_or(0);
        if actual != want {
            return false;
        }
    }
    if let Some(want) = rule.collection {
        let actual = device.collection_no.unwrap_or(1);
        if actual != want {
            return false;
        }
    }
    true
}

/// Interface filter used by `read_by_profile`.
fn interface_ok(
    interface: &Interface,
    vid: &str,
    rule: &MatchRule,
    want_bluetooth: Option<bool>,
) -> bool {
    let device = &interface.dev;
    if device.vid != vid {
        return false;
    }
    if !device_matches_rule(device, rule) {
        return false;
    }
    if want_bluetooth.is_some_and(|want| device.is_bluetooth != want) {
        return false;
    }
    if let Some(want) = rule.feature_len
        && interface.feat_len != want
    {
        return false;
    }
    true
}

/// 只有 `profile_interface_ok` 会读产品串的协议才在枚举时读取字符串，
/// 避免全量读取被个别驱动阻塞。
fn profile_needs_product_strings(profile: &Profile) -> bool {
    matches!(
        profile.id.as_str(),
        "mchose-v9-headset"
            | "xiberia-k03s"
            | "nuphy-io"
            | "sony-pulse-explore"
            | "io-graphite-2-pro"
            | "langtu-t87-2g4"
            | "scyrox-8k-eweadn-8k"
            | "lingbao-m9-passive"
            | "ganss-gs3104"
            | "atk-v75x"
            | "xiberia-t7"
            | "yjx-mouse-f0"
            | "ninjutso-ten-sora3"
            | "incott-g23"
            | "aula-v9pro-plus"
            | "sonix-f99-max"
            | "sonix-f87-prov2d"
    )
}

/// 协议私有接口门控：按报告长度、usage 和产品串排除同 VID:PID 下的错误集合。
fn profile_interface_ok(profile: &Profile, interface: &Interface) -> bool {
    match profile.id.as_str() {
        "fl-esports-kb-fb" => interface.feat_len == 65,
        "lenovo-legion-m600" | "lenovo-legion-m600s" => {
            interface.in_len == 65 && interface.out_len == 65 && interface.feat_len == 0
        }
        "lingbao-m9-passive" => {
            if interface.in_len != 33
                || interface.dev.usage_page != 0xFF05
                || !matches!(interface.dev.usage, 1 | 4)
            {
                return false;
            }
            if matches!(interface.dev.pid.to_ascii_uppercase().as_str(), "522C" | "622C") {
                return interface.dev.product.to_lowercase().contains("lingbao");
            }
            true
        }
        "zd-ultimate-legend" => {
            interface.in_len == 65 && interface.out_len == 65 && interface.feat_len == 0
        }
        "hecate-headset-ff02" => interface.in_len >= 64 && interface.out_len >= 64,
        "beitong-kp40a" => {
            interface.in_len == 64 && interface.out_len == 64 && interface.feat_len == 0
        }
        "jamesdonkey-rsr5s" => interface.in_len == 64 && interface.out_len == 64,
        "mchose-qhw-0900-keyboard" => interface.in_len == 64 && interface.out_len == 64,
        "mchose-v9-headset" => {
            if interface.in_len != 64 || interface.out_len != 64 {
                return false;
            }
            if interface.dev.vid.eq_ignore_ascii_case("291D")
                && interface.dev.pid.eq_ignore_ascii_case("385D")
            {
                let name = interface.dev.product.trim().to_lowercase();
                // shortcut: 291D:385D 仅按产品名放行 V9 PRO / G9 PRO，未做 FF22 固件版本门槛；有抓包后再补 AA 固件查询。
                return matches!(name.as_str(), "mchose v9 pro" | "mchose g9 pro");
            }
            true
        }
        "mchose-kb-ff04" => {
            (interface.dev.usage_page == 0xFF04 || interface.dev.usage_page == 0xFF02)
                && interface.dev.usage == 0x0002
                && interface.in_len == 20
                && interface.out_len == 20
        }
        "aula-hero68-air" => interface.in_len == 20 && interface.out_len == 20,
        "rk-gcome" => interface.in_len == 65 && interface.out_len == 65,
        "mchose-glw-keyboard" => interface.in_len == 65 && interface.out_len == 65,
        "shinetek-mouse" => interface.in_len == 65 && interface.out_len == 65,
        "iqunix-itx-pro" => interface.in_len >= 8,
        "gravastar-kc" => {
            let standard = interface.dev.usage_page == 0x000C
                || (interface.dev.usage_page == 0x0001 && interface.dev.usage != 0);
            !standard && interface.in_len >= 21 && interface.out_len >= 21
        }
        "nuphy-io" => {
            interface.in_len == 65
                && interface.out_len == 65
                && (!interface.dev.pid.eq_ignore_ascii_case("8F17")
                    || interface.dev.product.trim() == "EVO75s 2.4G")
        }
        "finalmouse-xpanel" => {
            interface.in_len >= 4
                && interface.out_len >= 4
                && (!interface.dev.pid.eq_ignore_ascii_case("0100") || interface.dev.usage == 0x0001)
        }
        "keychron-qmk" => interface.in_len == 33 && interface.out_len == 33,
        "rog-strix-go" => interface.dev.interface_no == Some(3) && interface.feat_len >= 23,
        "logitech-g735" => interface.in_len == 271 && interface.out_len == 271,
        "logitech-g435-0adf" => interface.in_len == 65 && interface.out_len == 65,
        "bloody-esignal" => interface.feat_len == 9,
        "scyrox-v12m" => interface.in_len == 64 && interface.out_len == 64,
        "areson-25a7" | "compx-feature-17b" => interface.feat_len >= 17,
        "atk-holtek" => interface.feat_len == 9 && interface.in_len >= 10,
        "pmo-rdr-keyboard" => {
            interface.in_len == interface.out_len && matches!(interface.in_len, 33 | 65)
        }
        "turtle-beach-stealth700" => interface.out_len >= 62 && interface.in_len >= 4,
        "ikf-linkcodec" => interface.in_len >= 64 && interface.out_len >= 64,
        "bytech-wired" => (519..=520).contains(&interface.feat_len),
        "pressplay-icarus" => interface.in_len == 64 && interface.out_len == 64,
        "skn-qinglong" => interface.in_len == 64 && interface.out_len == 64,
        "skn-qmk-via" => interface.in_len == 33 && interface.out_len == 33,
        "bytech-20b-keyboard" => interface.in_len == 20 && interface.out_len == 20,
        "sinowealth-258a-002f" => interface.in_len == 0 && interface.out_len == 0,
        "rainy75-v2" => interface.in_len == 257,
        "vgn-zhouting-pro" => {
            interface.out_len == 64 && (3..=64).contains(&interface.in_len)
        }
        "akko-s9-ultra" => {
            interface.in_len == 64
                && interface.out_len == 64
                && matches!(interface.dev.usage_page, 0x008C | 0x000C)
        }
        "wlmouse-gen1-4k" => interface.in_len >= 64 && interface.out_len >= 64,
        "waizowl-ogm" => interface.in_len >= 64 && interface.out_len >= 64,
        "raigor-mouse" => interface.in_len == 8 && interface.out_len == 8,
        "havit-dexp-ff0f" => interface.in_len >= 10 && interface.out_len >= 2,
        "elan-000a-passive" => interface.in_len == 32,
        "dareu-togran" => interface.feat_len == 65,
        "keychron-nape" => interface.in_len == 33 && interface.out_len == 33,
        "hyperx-cloud2-kingston" => interface.out_len >= 62 && interface.in_len >= 8,
        "poly-bt600" => interface.in_len >= 64 && interface.out_len >= 64,
        "xiaomi-mouse2" => interface.feat_len == 64,
        "royal-kludge-mg6pro" => interface.in_len == 65 && interface.out_len == 65,
        "niceboy-zircon" => interface.in_len == 33 && interface.out_len == 33,
        "ajazz-5c2f" => {
            interface.dev.interface_no == Some(2)
                && interface.in_len == 33
                && interface.out_len == 33
        }
        "ajazz-ahub" => {
            interface.dev.vid.eq_ignore_ascii_case("363C")
                && interface.dev.usage_page == 0xFFA0
                && interface.dev.usage == 0x0002
                && interface.in_len >= 21
                && interface.out_len >= 64
        }
        "alienware-pro-wireless" => {
            interface.dev.vid.eq_ignore_ascii_case("413C")
                && interface.dev.pid.eq_ignore_ascii_case("211D")
                && interface.dev.usage_page == 0xFF00
                && interface.dev.usage == 0x0001
                && interface.dev.interface_no.unwrap_or(0) == 1
                && interface.feat_len == 65
                && interface.in_len >= 5
        }
        "hyperx-pulsefire-wireless" => interface.in_len >= 6 && interface.out_len >= 2,
        "razer-avnera-headset" => interface.feat_len >= 64,
        "razer-barracuda-2-4" => interface.in_len >= 17 && interface.out_len >= 64,
        "razer-kraken-v4" => {
            matches!(interface.dev.usage_page, 0xFF14 | 0xFF00)
                && interface.in_len >= 63
                && interface.out_len >= 64
        }
        "razer-blackshark-hyperspeed" => {
            matches!(interface.dev.usage_page, 0xFF14 | 0xFF00)
                && interface.in_len >= 64
                && interface.out_len >= 64
        }
        "razer-blackshark-v3x" => interface.dev.interface_no == Some(0) && interface.feat_len >= 64,
        "astro-a30-f2" => interface.in_len == 271 && interface.out_len == 271,
        "rog-strix-go-wired" => interface.dev.interface_no == Some(3) && interface.feat_len >= 23,
        "roccat-kone-pro-air" => interface.in_len == 65 && interface.out_len == 65,
        "roccat-kone-xp-air" => {
            interface.dev.interface_no == Some(2)
                && interface.dev.usage_page == 0xFF03
                && interface.feat_len == 30
        }
        "roccat-syn-max-air" => interface.in_len >= 64 && interface.out_len >= 64,
        "razer-barracuda-x-2022-ys" => interface.in_len == 64 && interface.out_len == 64,
        "jbl-quantum-hidv3" => interface.feat_len >= 11 && interface.in_len >= 16,
        "ninjutso-ten-sora3" => {
            if interface.dev.usage_page != 0xFF01 || interface.feat_len != 16 {
                return false;
            }
            if interface.dev.vid.eq_ignore_ascii_case("093A")
                && interface.dev.pid.eq_ignore_ascii_case("EB02")
            {
                interface
                    .dev
                    .product
                    .trim()
                    .eq_ignore_ascii_case("Ninjutso Sora V3")
            } else {
                true
            }
        }
        "sprime-pm1" => interface.feat_len >= 32,
        "pulsar-fusion2" => interface.feat_len >= 65,
        "pulsar-b4" => interface.in_len >= 65 && interface.out_len >= 65,
        "8bitdo-retro87" => interface.in_len >= 64 && interface.out_len >= 64,
        "gamesir-nova" => interface.in_len == 65 && interface.out_len == 65,
        "gamesir-sapjoy" => {
            interface.out_len == 32 && interface.in_len == 64 && interface.feat_len == 0
        }
        "eweadn-a5pro" => (519..=520).contains(&interface.feat_len),
        "asus-tuf-h3" => interface.feat_len >= 64,
        "maono-microphone" => {
            interface.dev.interface_no == Some(3) && interface.in_len == 64 && interface.out_len == 64
        }
        "keychron-k5max" | "keychron-k10he" => interface.in_len >= 33 && interface.out_len >= 33,
        "vgn-siren-v2" => interface.in_len >= 12 && interface.out_len >= 64,
        "valkyrie-vk-m3-lite-wired" => interface.in_len == 33 && interface.out_len == 33,
        "orbital-pathfinder" => {
            interface.in_len == 65
                && interface.out_len == 65
                && ((interface.dev.usage_page == 0xFF0A && interface.dev.usage == 0x0001)
                    || (interface.dev.usage_page == 0x0001 && interface.dev.usage == 0xFF0A))
        }
        "rawm-mouse" => interface.in_len >= 65 && interface.out_len >= 65,
        "turtle-beach-stealth-pro" => interface.in_len >= 16 && interface.out_len >= 62,
        "vxe-v3-nk" => interface.in_len == 17 && interface.out_len == 17,
        "hecate-g5m-pro-dual8k" => interface.in_len == 64 && interface.out_len == 64,
        "aula-hfd-2g4-keyboard" => interface.in_len == 33 && interface.out_len == 33,
        "gamebooster-gb" => interface.feat_len == 41,
        "scuf-blitzwave" => interface.in_len >= 65 && interface.out_len >= 65,
        "akko-hfd-receiver" => interface.dev.interface_no == Some(0) && interface.feat_len == 65,
        "xiaomi-mouse4-pro" => interface.in_len >= 32 && interface.out_len >= 32,
        "atk-nearlink-evision" => interface.in_len >= 64 && interface.out_len >= 64,
        "zhuaudio-dailing" => {
            interface.dev.interface_no == Some(4)
                && interface.in_len == 64
                && interface.out_len == 64
                && ((interface.dev.usage_page == 0xFF05 && interface.dev.usage == 0x0001)
                    || (interface.dev.usage_page == 0xFF02 && interface.dev.usage == 0x0002))
        }
        "dailing-g4" => matches!(interface.in_len, 64 | 65) && matches!(interface.out_len, 64 | 65),
        "durgod-k330w-passive" => interface.in_len == 65,
        "rog-raikiri-2" => interface.in_len >= 64 && interface.out_len >= 64,
        "turtle-beach-stealth600" => interface.out_len >= 62 && interface.in_len >= 4,
        "cosmic-byte-orbit" => interface.in_len >= 2,
        "io-graphite-2-pro" => {
            interface.feat_len == 64
                && interface
                    .dev
                    .product
                    .trim()
                    .to_ascii_lowercase()
                    .contains("graphite 2 pro")
        }
        "langtu-t87-2g4" => {
            interface.dev.interface_no == Some(3)
                && interface.in_len == 33
                && interface.out_len == 33
                && interface
                    .dev
                    .product
                    .trim()
                    .eq_ignore_ascii_case("Langtu T87-2.4G")
        }
        "scyrox-8k-eweadn-8k" => {
            interface.in_len == 17
                && interface.out_len == 17
                && interface.dev.product.trim() == "EWEADN 8K"
        }
        "pulsar-es" => interface.feat_len == 64,
        "powercolor-am10" => interface.in_len >= 10 && interface.out_len >= 65,
        "hyperx-haste2-s" => interface.in_len >= 8 && interface.out_len >= 8,
        "sony-inzone-mouse-a" => {
            interface.dev.interface_no == Some(2)
                && interface.in_len >= 64
                && interface.out_len >= 64
                && ((interface.dev.usage_page == 0xFF90 && interface.dev.usage == 0xFF00)
                    || (interface.dev.usage_page == 0xFF00 && interface.dev.usage == 0x0001))
        }
        "corsair-slipstream-v2" => {
            interface.dev.usage_page == 0xFF42
                && interface.dev.usage == 0x0001
                && interface.in_len >= 16
                && interface.out_len >= 64
        }
        "ajazz-ak820-pro-qmk" => {
            interface.dev.interface_no == Some(3)
                && interface.in_len >= 31
                && interface.out_len >= 33
        }
        "epos-capricorn" => {
            epos_vendor_page(interface.dev.usage_page)
                && interface.dev.usage == 0x0001
                && interface.out_len == 107
                && interface.in_len >= 19
        }
        "sony-pulse-explore" => {
            let collected = interface.feat_len == 64 && interface.in_len == 64;
            if interface.dev.pid.eq_ignore_ascii_case("0ECC") {
                collected
                    && interface.dev.usage_page == 0xFF01
                    && interface.dev.usage == 0x0020
                    && interface.out_len == 0
            } else if interface.dev.pid.eq_ignore_ascii_case("0ED0") {
                collected
                    && interface.dev.usage_page == 0xFF13
                    && interface.dev.usage == 0x0001
                    && interface.out_len == 62
                    && interface.dev.product.trim().eq_ignore_ascii_case("PULSE Explore")
            } else {
                false
            }
        }
        "sony-inzone-buds" => {
            interface.dev.pid.eq_ignore_ascii_case("0EC2")
                && interface.dev.usage_page == 0xFF04
                && interface.dev.usage == 0x0001
                && interface.in_len >= 64
                && interface.out_len >= 64
        }
        "steelseries-arctis9" => {
            interface.dev.usage_page >= 0xFF00
                && steelseries_interface_no(interface, 0)
                && interface.out_len >= 2
                && interface.in_len >= 5
        }
        "steelseries-arctis-pro-wireless" => {
            interface.dev.usage_page >= 0xFF00
                && steelseries_interface_no(interface, 0)
                && interface.out_len >= 31
                && interface.in_len >= 1
        }
        "steelseries-nova-elite" | "steelseries-nova-pro-omni" => {
            interface.dev.usage_page == 0xFFC0
                && interface.dev.usage == 0x0001
                && steelseries_interface_no(interface, 3)
                && interface.out_len >= 64
                && interface.in_len >= 16
        }
        "steelseries-gamebuds" => {
            // 230A 保持原有放行行为；新增的 GameBuds X（2317）补集合/接口/长度门控。
            !interface.dev.pid.eq_ignore_ascii_case("2317")
                || (interface.dev.usage_page == 0xFFC0
                    && interface.dev.usage == 0x0001
                    && steelseries_interface_no(interface, 3)
                    && interface.out_len >= 64
                    && interface.in_len >= 7)
        }
        "jabra-gnp-headset" => {
            interface.dev.usage_page == 0xFF00
                && matches!(interface.dev.usage, 0x0001 | 0x0005)
                && interface.in_len >= 64
                && interface.out_len >= 64
        }
        "logitech-centurion" => {
            let want = match interface.dev.pid.to_ascii_uppercase().as_str() {
                "0B35" => 5,
                "0B18" | "0B2E" | "0B45" => 3,
                _ => return false,
            };
            interface.dev.vid.eq_ignore_ascii_case("046D")
                && interface.dev.usage_page == 0xFFA0
                && interface.dev.usage == 0x0001
                && interface.in_len >= 64
                && interface.out_len >= 64
                && interface.dev.interface_no.is_none_or(|actual| actual == want)
        }
        "ganss-gs3104" => interface
            .dev
            .product
            .trim()
            .to_lowercase()
            .contains("gs3104t"),
        "atk-v75x" => {
            if interface.dev.vid.eq_ignore_ascii_case("320F")
                && interface.dev.pid.eq_ignore_ascii_case("5088")
            {
                interface
                    .dev
                    .product
                    .trim()
                    .to_lowercase()
                    .contains("ajazz ak966")
            } else {
                true
            }
        }
        "xiberia-t7" => {
            if interface.in_len != 64 || interface.out_len != 64 {
                return false;
            }
            let product = interface.dev.product.trim();
            if interface.dev.vid.eq_ignore_ascii_case("36F9") {
                match interface.dev.pid.to_ascii_uppercase().as_str() {
                    "F016" | "C009" => product.eq_ignore_ascii_case("XIBERIA K03S"),
                    "F002" => product.eq_ignore_ascii_case("XIBERIA K06S Wireless"),
                    "F001" => product.eq_ignore_ascii_case("XIBERIA T10 Wireless"),
                    "F039" => {
                        product.eq_ignore_ascii_case("S21GS")
                            || product.eq_ignore_ascii_case("XIBERIA S21GS")
                    }
                    "F009" => product.eq_ignore_ascii_case("CROCIRIS T7 GT"),
                    "F027" => product.eq_ignore_ascii_case("XIBERIA K03S V2 PRO"),
                    "C010" => false,
                    _ => true,
                }
            } else if interface.dev.vid.eq_ignore_ascii_case("10D6")
                && interface.dev.pid.eq_ignore_ascii_case("4801")
            {
                product.eq_ignore_ascii_case("XIBERIA K03S")
            } else {
                true
            }
        }
        "mchose-qhw-wired" => interface.in_len == 64 && interface.out_len == 64,
        "aula-v9pro-plus" => {
            interface.dev.interface_no == Some(1)
                && interface.in_len == 64
                && interface.out_len == 64
                && interface.dev.product.trim().eq_ignore_ascii_case("AULA-V9Pro+")
        }
        "sonix-f99-max" => {
            interface.dev.interface_no == Some(3)
                && interface.in_len == 33
                && interface.out_len == 33
                && interface.dev.product.trim().eq_ignore_ascii_case("F99 MAX Dongle")
        }
        "sonix-f87-prov2d" => {
            interface.dev.interface_no == Some(3)
                && interface.in_len == 33
                && interface.out_len == 33
                && interface
                    .dev
                    .product
                    .trim()
                    .eq_ignore_ascii_case("AULA F87ProV2D Dongle")
        }
        "incott-g23" => {
            // 上游 #127 贡献者帧：只认 PIXART Wireless Gaming Mouse 的 093A:522C
            // MI_02 Col02，FF05:0001，Input 33 / Output 33 / Feature 9；有线 622C 不在此列。
            interface.dev.vid.eq_ignore_ascii_case("093A")
                && interface.dev.pid.eq_ignore_ascii_case("522C")
                && interface.dev.usage_page == 0xFF05
                && interface.dev.usage == 0x0001
                && interface.dev.interface_no == Some(2)
                && interface.dev.collection_no == Some(2)
                && interface.feat_len == 9
                && interface.in_len == 33
                && interface.out_len == 33
                && interface
                    .dev
                    .manufacturer
                    .trim()
                    .eq_ignore_ascii_case("PIXART")
                && interface
                    .dev
                    .product
                    .trim()
                    .eq_ignore_ascii_case("Wireless Gaming Mouse")
        }
        "hyperx-cf2-passive" => {
            interface.in_len == 64 && interface.out_len == 64 && interface.feat_len == 0
        }
        "rongyuan-5026" | "rongyuan-ext" => interface.feat_len == 65,
        "xiberia-k03s" => {
            let product = interface.dev.product.trim().to_lowercase();
            interface.in_len == 64
                && interface.out_len == 64
                && [
                    "xiberia k03s wireless 7.1",
                    "k02s pro",
                    "k05s",
                    "xiberia s21 wireless 7.1",
                ]
                .iter()
                .any(|needle| product.contains(needle))
        }
        "yjx-mouse-f0" => {
            if interface.in_len != 64 || interface.out_len != 64 {
                return false;
            }
            if interface.dev.vid.eq_ignore_ascii_case("A8A5")
                && interface.dev.pid.eq_ignore_ascii_case("2255")
            {
                let product = interface.dev.product.trim().to_lowercase();
                return !product.contains("eweadn")
                    && !product.starts_with("mchose g7")
                    && product != "ml mx301_2.4g";
            }
            true
        }
        "mchose-g7" => interface.in_len >= 65 && interface.out_len >= 65,
        "mchose-g7-max" => {
            interface.dev.usage_page == 0xFF00
                && interface.dev.usage == 0x0001
                && interface.feat_len >= 64
        }
        _ => true,
    }
}

/// SteelSeries 路径里的接口号：未写 MI_xx（`None`）对应 BrimDeck 的 interface -1，放行。
fn steelseries_interface_no(interface: &Interface, want: u8) -> bool {
    interface
        .dev
        .interface_no
        .is_none_or(|actual| actual == want)
}

/// `report_id` replaces the first payload byte when both are present.
fn payload_with_report_id(payload: &[u8], report_id: Option<u8>) -> Vec<u8> {
    let mut out = payload.to_vec();
    if let (Some(id), Some(first)) = (report_id, out.first_mut()) {
        *first = id;
    }
    out
}

fn prepare_request_frame(
    profile: &Profile,
    payload: &[u8],
    out_len: usize,
) -> Result<Vec<u8>, String> {
    let mut frame = payload_with_report_id(payload, profile.request.report_id);
    if out_len > 0 {
        frame.resize(out_len, 0);
    }
    let mut frame = decode::transform(&frame, profile.request.transform).into_owned();
    if let Some(spec) = &profile.request.checksum {
        decode::apply_request_checksum(&mut frame, spec)?;
    }
    Ok(frame)
}

/// `_parse_level`: validate the raw value, scale it, clamp to 0..=100.
/// `mask` 存在时先按位与（如 `0x7F` 剥掉同字节里的充电位）。
// 参数与解析规则一一对应；拆结构体会让调用点更难对照原实现。
#[allow(clippy::too_many_arguments)]
fn parse_level(
    raw: &[u8],
    offset: usize,
    u16le: bool,
    min: i64,
    max: i64,
    scale: f64,
    add: f64,
    mask: Option<u8>,
) -> Option<i64> {
    let value = if u16le {
        let low = i64::from(*raw.get(offset)?);
        let high = i64::from(*raw.get(offset + 1)?);
        low | (high << 8)
    } else {
        i64::from(*raw.get(offset)?)
    };
    let value = match mask {
        Some(mask) => value & i64::from(mask),
        None => value,
    };
    if value < min || value > max {
        return None;
    }
    // Python `int(round(x))` uses round-half-to-even; keep the same tie behaviour.
    let scaled = (value as f64) * scale + add;
    Some(scaled.round_ties_even().clamp(0.0, 100.0) as i64)
}

/// `_is_charging`. `mask` 存在时先按位与（如 `0x80` 只看充电位）。
fn is_charging(
    raw: &[u8],
    offset: Option<usize>,
    nonzero: bool,
    when_charging: Option<i64>,
    when_charging_any: &[i32],
    mask: Option<u8>,
    wired: bool,
) -> bool {
    let Some(offset) = offset else {
        return wired;
    };
    let Some(byte) = raw.get(offset) else {
        return wired;
    };
    let value = i64::from(*byte & mask.unwrap_or(0xFF));
    if !when_charging_any.is_empty() {
        return wired || when_charging_any.iter().any(|allowed| i64::from(*allowed) == value);
    }
    if let Some(when) = when_charging {
        return wired || value == when;
    }
    if nonzero {
        return wired || value != 0;
    }
    wired
}

/// `_pick_level`. Ties in `ModeNonzero` break to the smallest value.
fn pick_level(values: &[i64], pick: Pick) -> i64 {
    if values.is_empty() {
        return 0;
    }
    match pick {
        Pick::Last => values[values.len() - 1],
        Pick::Median => {
            let mut sorted = values.to_vec();
            sorted.sort_unstable();
            sorted[sorted.len() / 2]
        }
        Pick::ModeNonzero => {
            let mut best = values[0];
            let mut best_count = 0usize;
            for candidate in values {
                let count = values.iter().filter(|value| *value == candidate).count();
                if count > best_count || (count == best_count && *candidate < best) {
                    best = *candidate;
                    best_count = count;
                }
            }
            best
        }
    }
}

/// Turn the collected samples of one interface into a result.
///
/// `None` means "no sample at all": the caller moves on to the next interface.
fn summarize(samples: &[i64], wired: bool, pick: Pick) -> Option<ReadResult> {
    if samples.is_empty() {
        return None;
    }
    let nonzero: Vec<i64> = samples.iter().copied().filter(|value| *value > 0).collect();
    if nonzero.is_empty() {
        // Every reply was a valid 0%: reports sleep, not 0 %.
        return Some(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: wired,
        });
    }
    Some(ReadResult {
        state: BatteryState::Ok,
        level: Some(pick_level(&nonzero, pick).clamp(0, 100) as u8),
        charging: wired,
    })
}

// ---------------------------------------------------------------------------
// Read pipeline
// ---------------------------------------------------------------------------

/// Read one sample from one interface.
/// 带超时的同步写；返回是否整帧写完。
fn write_bounded(path: &str, frame: &[u8], access: Access, timeout_ms: u32) -> bool {
    let Some(handle) = open_path_with(path, access, true) else {
        return false;
    };
    let outcome = io_once(handle.raw(), IoOp::Write(frame), timeout_ms);
    if outcome.leaked {
        return false;
    }
    outcome
        .transferred
        .is_some_and(|count| count as usize == frame.len())
}

/// HID++ 应答是否属于本次请求：正常帧回显 (report id, device, feature index, func/sw)；
/// 错误帧 `[2]=0xFF/0x8F` 以 `[3]=feature index`、`[4]=func/sw` 指回请求，收到即返回，
/// 不必等满超时（空槽/休眠/拒绝会快速失败）。
fn hidpp_response_matches(request: &[u8], response: &[u8]) -> bool {
    if response.len() < 4 || request.len() < 4 {
        return false;
    }
    if response[0] != request[0] || response[1] != request[1] {
        return false;
    }
    if matches!(response[2], 0xFF | 0x8F) {
        return response.len() >= 5 && response[3] == request[2] && response[4] == request[3];
    }
    response[2] == request[2] && response[3] == request[3]
}

/// HID++ 长报告（`0x11`，20B）的一次问答。
///
/// 写一帧后循环读，直到收到「report id + 设备号 + 特性号 + 功能号」都对得上的应答，
/// 或超时。HID++ 接收器会在同一条链路上推别的设备的帧，所以必须按这四项过滤，
/// 不能拿第一帧就当应答。
/// HID++ 长/短报告问答（保留失败原因与 Win32 错误码）。
pub(crate) fn hidpp_exchange_detailed(
    path: &str,
    request: &[u8],
    timeout_ms: u32,
    long_report: bool,
) -> Result<Vec<u8>, HidppIoFailure> {
    let report_len = if long_report { 20 } else { 7 };
    let handle = open_path_result(path, Access::Write, true)
        .map_err(|win32| HidppIoFailure::OpenFailed { win32 })?;
    let mut frame = vec![0u8; report_len];
    let copied = request.len().min(report_len);
    frame[..copied].copy_from_slice(&request[..copied]);

    let write = io_once(handle.raw(), IoOp::Write(&frame), timeout_ms);
    if write.leaked {
        return Err(HidppIoFailure::WriteFailed);
    }
    if write.transferred != Some(report_len as u32) {
        return Err(HidppIoFailure::WriteFailed);
    }

    let deadline = std::time::Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(HidppIoFailure::ReadTimeout);
        }
        let mut buffer = vec![0u8; report_len];
        let read = io_once(
            handle.raw(),
            IoOp::Read(&mut buffer),
            remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32,
        );
        if read.leaked {
            // io_once 已在取消未确认时把读缓冲的存储 forget 掉，这里直接退出。
            return Err(HidppIoFailure::ReadTimeout);
        }
        let Some(count) = read.transferred else {
            return Err(HidppIoFailure::ReadTimeout);
        };
        let count = count as usize;
        if count < 4 {
            continue;
        }
        buffer.truncate(count.min(report_len));
        // [0]=report id、[1]=设备号、[2]=特性号、[3]=(func<<4)|swId；错误帧回显特性号/功能号。
        if hidpp_response_matches(request, &buffer) {
            return Ok(buffer);
        }
    }
}

/// 写步请求帧：HID 输出报告必须按 caps / profile 声明长度写，不足补零。
/// Feature 步骤（set_feature/get_feature）保持原样长度，不参与输出报告补零。
fn step_write_frame(profile: &Profile, interface: &Interface, step: &Step) -> Vec<u8> {
    if step.payload.is_empty() {
        return Vec::new();
    }
    let len = match step.action {
        StepAction::Write => {
            let declared = profile
                .request
                .out_len
                .map(usize::from)
                .filter(|len| *len > 0);
            let from_caps = (interface.out_len > 0).then_some(interface.out_len as usize);
            declared
                .or(from_caps)
                .unwrap_or(step.payload.len())
                .max(step.payload.len())
        }
        _ => step.payload.len(),
    };
    let mut frame = vec![0u8; len];
    frame[..step.payload.len()].copy_from_slice(&step.payload);
    frame
}

/// PELTA/Delta II 的 NAK/休眠应答：`[1..3]` 或 `[5..7]` 为 FF AA。
fn is_pelta_nak(frame: &[u8]) -> bool {
    (frame.len() >= 3 && frame[1] == 0xFF && frame[2] == 0xAA)
        || (frame.len() >= 7 && frame[5] == 0xFF && frame[6] == 0xAA)
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeltaReply<'a> {
    Data(&'a [u8]),
    Asleep,
    Ignore,
}

/// 解析一条 PELTA/Delta II 输入帧：回显 `[1]=12 [2]=cmd [3]=0 [4]=0` 才算目标应答，
/// `FF AA` 为 NAK/休眠，`CC 12 0E` / `CC 12 09` 等其他帧（推送事件/迟到应答）忽略。
#[cfg(test)]
fn decode_pelta_reply<'a>(frame: &'a [u8], command: u8) -> PeltaReply<'a> {
    if frame.len() < 8 || frame[0] != 0xCC {
        return PeltaReply::Ignore;
    }
    if (frame[1] == 0xFF && frame[2] == 0xAA)
        || (frame[5] == 0xFF && frame[6] == 0xAA)
    {
        return PeltaReply::Asleep;
    }
    if frame[1] != 0x12 {
        return PeltaReply::Ignore;
    }
    if frame[2] == command && frame[3] == 0 && frame[4] == 0 {
        PeltaReply::Data(&frame[5..])
    } else {
        PeltaReply::Ignore
    }
}

fn ensure_shared_handle<'a>(
    shared: &'a mut Option<Handle>,
    path: &str,
    profile: &Profile,
) -> Option<&'a Handle> {
    if shared.is_none() {
        let access = if profile.request.write_mode == WriteMode::SetOutputReport {
            Access::Write
        } else {
            profile.request.access
        };
        *shared = Some(open_path_with(path, access, true)?);
    }
    shared.as_ref()
}

/// 读步循环：跳过推送事件/迟到帧，直到 expect 全部命中、收到 FF AA NAK 或超时。
fn read_step_reply(
    handle: &Handle,
    in_len: usize,
    timeout_ms: u32,
    expect: &[(u8, u8)],
    pelta: bool,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        if read_should_abort() || crate::discover::scan_should_abort() {
            return None;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let left = remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32;
        let frame = handle_read(handle, in_len, left)?;
        if pelta && is_pelta_nak(&frame) {
            return None;
        }
        if expect.is_empty()
            || expect
                .iter()
                .all(|(offset, byte)| frame.get(usize::from(*offset)) == Some(byte))
        {
            return Some(frame);
        }
    }
}

fn step_condition_met(profile: &Profile, reads: &[Vec<u8>], condition: StepCondition) -> bool {
    let known = parse_frames(profile, reads, false).0.is_some();
    match condition {
        StepCondition::LevelKnown => known,
        StepCondition::LevelMissing => !known,
    }
}

/// 按顺序执行多步请求；返回所有读步骤的应答（按出现顺序，缺省/失败的空步骤保留占位）。
///
/// 任一步失败、任一步的 `expect` 不匹配，整条序列就失败——除非该步标了 `optional`；
/// 带 `when` 的步骤按此前读结果决定是否执行。
fn run_steps(interface: &Interface, profile: &Profile, steps: &[Step]) -> Option<Vec<Vec<u8>>> {
    let path = interface.dev.path.as_str();
    let access = profile.request.access;
    let timeout_ms = profile.sampling.request_timeout_ms as u32;
    let pelta = matches!(profile.id.as_str(), "asus-rog-pelta" | "asus-rog-cetra");
    let mut reads: Vec<Vec<u8>> = Vec::new();
    let mut shared: Option<Handle> = None;

    for step in steps {
        if read_should_abort() || crate::discover::scan_should_abort() {
            break;
        }
        let read_like = matches!(step.action, StepAction::Read | StepAction::GetFeature);
        if let Some(condition) = step.when
            && !step_condition_met(profile, &reads, condition)
        {
            if read_like {
                reads.push(Vec::new());
            }
            continue;
        }

        let frame = step_write_frame(profile, interface, step);
        let produced = match step.action {
            StepAction::Write => {
                let written = if profile.request.write_mode == WriteMode::SetOutputReport {
                    if ensure_shared_handle(&mut shared, path, profile).is_none() {
                        false
                    } else {
                        set_output_report(path, &frame)
                    }
                } else if let Some(handle) = ensure_shared_handle(&mut shared, path, profile) {
                    if frame.is_empty() {
                        true
                    } else {
                        let outcome = io_once(handle.raw(), IoOp::Write(&frame), timeout_ms);
                        if outcome.leaked {
                            false
                        } else {
                            outcome
                                .transferred
                                .is_some_and(|count| count as usize == frame.len())
                        }
                    }
                } else {
                    false
                };
                written.then(Vec::new)
            }
            StepAction::Read => {
                let in_len = or_len(
                    step.in_len.map(|len| len as usize),
                    interface.in_len as usize,
                );
                ensure_shared_handle(&mut shared, path, profile)
                    .and_then(|handle| {
                        read_step_reply(handle, in_len, timeout_ms, &step.expect, pelta)
                    })
            }
            StepAction::SetFeature => {
                set_feature_access(path, &frame, frame.len().max(1), access).then(Vec::new)
            }
            StepAction::GetFeature => {
                let report_id = frame.first().copied().unwrap_or(0);
                let in_len = or_len(
                    step.in_len.map(|len| len as usize),
                    interface.feat_len as usize,
                );
                read_feature(path, report_id, in_len.max(1), access)
            }
        };
        let Some(bytes) = produced else {
            if step.optional {
                if read_like {
                    reads.push(Vec::new());
                }
                continue;
            }
            return None;
        };

        if !step.expect.is_empty()
            && !step
                .expect
                .iter()
                .all(|(offset, byte)| bytes.get(usize::from(*offset)) == Some(byte))
        {
            if step.optional {
                if read_like {
                    reads.push(Vec::new());
                }
                continue;
            }
            return None;
        }
        if read_like {
            reads.push(bytes);
        }
        if step.wait_ms > 0 {
            std::thread::sleep(Duration::from_millis(u64::from(step.wait_ms)));
        }
    }
    (!reads.is_empty()).then_some(reads)
}

fn gamesir_query(profile: &Profile, device_pid: Option<u16>, out_len: usize) -> Option<Vec<u8>> {
    let payload: &[u8] = if device_pid == Some(0x100B) {
        &[0x0F, 0x03, 0]
    } else {
        &profile.request.payload
    };
    prepare_request_frame(profile, payload, out_len).ok()
}

/// Feature 读 / Feature 写后读的共享收发；`wait_ms` 仅用于写后读的应答等待。
fn feature_reply(
    interface: &Interface,
    profile: &Profile,
    payload: &[u8],
    wait_ms: u64,
) -> Option<Vec<u8>> {
    let request = &profile.request;
    match request.transport {
        Transport::FeatureRead => {
            let report_id = request.report_id.unwrap_or(0);
            let mut length = or_len(
                request.in_len.map(|len| len as usize),
                interface.feat_len as usize,
            );
            if length == 0 {
                length = 64;
            }
            read_feature(&interface.dev.path, report_id, length, request.access)
        }
        Transport::FeatureWriteRead => {
            // SetFeature（查询帧）→ 等固件暂存应答 → GetFeature（同 report id）。
            // 凌豹 M5PRO / EWEADN S9 Pro 实测 50~100ms 后应答就绪。
            let report_id = request
                .report_id
                .or_else(|| payload.first().copied())
                .unwrap_or(0);
            let mut out_len = or_len(
                request.out_len.map(|len| len as usize),
                interface.feat_len as usize,
            );
            if out_len == 0 {
                out_len = 64;
            }
            let frame = prepare_request_frame(profile, payload, out_len).ok()?;
            if !set_feature(&interface.dev.path, &frame, out_len) {
                return None;
            }
            thread::sleep(Duration::from_millis(wait_ms));
            let mut in_len = or_len(
                request.in_len.map(|len| len as usize),
                interface.feat_len as usize,
            );
            if in_len == 0 {
                in_len = 64;
            }
            read_feature(&interface.dev.path, report_id, in_len, request.access)
        }
        _ => None,
    }
}

fn sample(
    interface: &Interface,
    wired: bool,
    profile: &Profile,
    payload: &[u8],
) -> (Option<i64>, bool) {
    let device_pid = u16::from_str_radix(&interface.dev.pid, 16).ok();
    let request = &profile.request;

    // 多步协议（握手 / 分片 / 校准帧）走专用执行器，最后一个读步骤的应答交给 parse_report。
    if let Some(steps) = &request.steps {
        let Some(frames) = run_steps(interface, profile, steps) else {
            return (None, wired);
        };
        return parse_frames(profile, &frames, wired);
    }

    let raw = match request.transport {
        Transport::FeatureRead | Transport::FeatureWriteRead => {
            let wait_ms = if profile.id == "mchose-g7-max" {
                100
            } else {
                80
            };
            feature_reply(interface, profile, payload, wait_ms)
        }
        Transport::WriteRead => {
            let out_len = clamp_out_len(
                or_len(
                    request.out_len.map(|len| len as usize),
                    interface.out_len as usize,
                ),
                interface.out_len,
            );
            let in_len = or_len(
                request.in_len.map(|len| len as usize),
                interface.in_len as usize,
            );
            let timeout_ms = profile.sampling.request_timeout_ms as u32;
            if profile.id == "atk-a87-pro" && (interface.out_len != 33 || interface.in_len != 33) {
                return (None, wired);
            }
            let frame = match gamesir_query(profile, device_pid, out_len) {
                Some(frame) => frame,
                None => return (None, wired),
            };
            let profile_filter = request.read_matching.then_some(profile);
            match compx_write_policy(profile, &interface.dev.vid, &interface.dev.pid) {
                CompxWritePolicy::WriteFile => query_matching(
                    &interface.dev.path,
                    &frame,
                    out_len,
                    in_len,
                    timeout_ms,
                    profile_filter,
                    WriteMode::WriteFile,
                ),
                CompxWritePolicy::SetOutputReport => query_matching(
                    &interface.dev.path,
                    &frame,
                    out_len,
                    in_len,
                    timeout_ms,
                    profile_filter,
                    WriteMode::SetOutputReport,
                ),
                CompxWritePolicy::WriteFileThenSetOutputReport => query_matching(
                    &interface.dev.path,
                    &frame,
                    out_len,
                    in_len,
                    timeout_ms,
                    profile_filter,
                    WriteMode::WriteFile,
                )
                .or_else(|| {
                    query_matching(
                        &interface.dev.path,
                        &frame,
                        out_len,
                        in_len,
                        timeout_ms,
                        profile_filter,
                        WriteMode::SetOutputReport,
                    )
                }),
            }
        }
        Transport::Passive => {
            let in_len = or_len(
                request.in_len.map(|len| len as usize),
                interface.in_len as usize,
            );
            let wait_ms = profile
                .passive
                .map(|passive| passive.initial_wait_ms)
                .unwrap_or(2500)
                .clamp(100, 10_000) as u32;
            read_passive(
                &interface.dev.path,
                in_len,
                wait_ms,
                profile,
                Some(&interface.dev.pid),
            )
        }
    };

    let Some(raw) = raw else {
        return (None, wired);
    };
    debug_log(&format!(
        "raw {} {} {}",
        interface.dev.vid,
        interface.dev.pid,
        raw.iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    ));
    parse_report_pid(profile, &raw, wired, Some(&interface.dev.pid))
}

const CLOUD_FLIGHT_PROFILES: [&str; 4] = [
    "hyperx-cloud-flight-16c4",
    "hyperx-cloud-flight-1723",
    "hyperx-cloud-flight-1749",
    "hyperx-cloud-flight-0e90",
];

fn cloud_flight_result((level, charging): (Option<i64>, bool)) -> Option<ReadResult> {
    (level.is_some() || charging).then_some(ReadResult {
        state: BatteryState::Ok,
        level: level.map(|value| value.clamp(0, 100) as u8),
        charging,
    })
}

const STINGER_PROFILES: [&str; 1] = ["hyperx-stinger-core"];

/// Stinger Core 的电量是电压估算；上游按放电/充电两张表线性插值。
fn stinger_percent(mv: i64, charging: bool) -> i64 {
    const PCT: [i64; 11] = [100, 90, 80, 70, 60, 50, 40, 30, 20, 10, 0];
    const CHARGE_MV: [i64; 11] = [4130, 4090, 4050, 4000, 3967, 3946, 3930, 3916, 3871, 3831, 3400];
    const DISCHARGE_MV: [i64; 11] = [4121, 4042, 3954, 3905, 3838, 3785, 3763, 3738, 3700, 3651, 3517];
    let table = if charging { CHARGE_MV } else { DISCHARGE_MV };
    if mv >= table[0] {
        return 100;
    }
    if mv <= table[10] {
        return 0;
    }
    for index in 0..10 {
        if (table[index + 1]..=table[index]).contains(&mv) {
            let ratio = f64::from((table[index] - mv) as i32)
                / f64::from((table[index] - table[index + 1]) as i32);
            return ((PCT[index] as f64) + ratio * f64::from((PCT[index + 1] - PCT[index]) as i32))
                .round() as i64;
        }
    }
    0
}

/// 多步协议：电量与充电可以取自不同的读应答。
///
/// `level.frame` / `charging.frame` 缺失时沿用旧行为（最后一个读应答同时提供两者）；
/// `level.fallback` 存在且主电量帧解析失败时，改从备用帧/偏移取电量。
fn parse_frames(profile: &Profile, frames: &[Vec<u8>], wired: bool) -> (Option<i64>, bool) {
    let last = frames.len().checked_sub(1);
    let level_index = profile
        .response
        .level
        .frame
        .map(usize::from)
        .or(last);
    let Some(level_index) = level_index else {
        return (None, wired);
    };
    let (mut level, mut same_frame_charging) = frames
        .get(level_index)
        .filter(|frame| !frame.is_empty())
        .map_or((None, wired), |frame| parse_report(profile, frame, wired));
    if level.is_none()
        && let Some(fallback) = &profile.response.level.fallback
    {
        let fallback_index = fallback.frame.map(usize::from).or(last);
        if let Some(frame) = fallback_index
            .and_then(|index| frames.get(index))
            .filter(|frame| !frame.is_empty())
        {
            let (fallback_level, fallback_charging) = parse_report_with_level_offset(
                profile,
                frame,
                wired,
                Some(usize::from(fallback.offset)),
                None,
            );
            if fallback_level.is_some() {
                level = fallback_level;
                same_frame_charging = fallback_charging;
            }
        }
    }
    let Some(charge_index) = profile.response.charging.frame.map(usize::from) else {
        return (level, same_frame_charging);
    };
    let Some(charge_frame) = frames.get(charge_index) else {
        return (level, false);
    };
    if profile.id == "asus-rog-cetra" {
        return (level, asus_rog_cetra_charging(charge_frame));
    }
    (
        level,
        charging_from_frame(&profile.response.charging, charge_frame, profile.response.transform, wired),
    )
}

fn asus_rog_cetra_charging(raw: &[u8]) -> bool {
    if raw.len() < 6 || raw[0] != 0xCC || raw[1] != 0x12 || raw[2] != 0x08 || raw[5] == 0xFF {
        return false;
    }
    raw[5] & 0x03 != 0
}

fn charging_from_frame(
    rule: &ChargingRule,
    raw: &[u8],
    transform: ByteTransform,
    wired: bool,
) -> bool {
    let decoded = decode::transform(raw, transform);
    is_charging(
        decoded.as_ref(),
        rule.offset.map(usize::from),
        rule.nonzero,
        rule.when_charging.map(|value| value as i64),
        &rule.when_charging_any,
        rule.mask,
        wired,
    )
}

fn parse_xiberia_5565(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() != 64 || raw[0] != 0x55 || raw[1] != 0x65 {
        return (None, false);
    }
    let level = i64::from(raw[2]);
    if raw[2] == 0x01
        && raw[3] == 0
        && raw[4..].iter().all(|byte| *byte == 0)
    {
        return (None, false);
    }
    match raw[3] {
        0x02 if (1..=100).contains(&level) => (Some(level), false),
        0x03 | 0x00 if (1..=100).contains(&level) => (Some(level), true),
        0x04 if level == 100 => (Some(100), true),
        _ => (None, false),
    }
}

/// XIBERIA Actions 方案 55 10 01 状态回包：`55 10 01 …`，byte[4] 0 未连接 / 1 2.4G / 2 有线，
/// byte[7] 低 7 位为电量（该协议不提供可靠充电位）。
fn parse_xiberia_actions_status(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 8 || raw[0] != 0x55 || raw[1] != 0x10 || raw[2] != 0x01 {
        return (None, false);
    }
    if !matches!(raw[4], 1 | 2) {
        return (None, false);
    }
    let level = i64::from(raw[7] & 0x7F);
    if (1..=100).contains(&level) {
        (Some(level), false)
    } else {
        (None, false)
    }
}

fn parse_xiberia_t7(raw: &[u8]) -> (Option<i64>, bool) {
    let status = parse_xiberia_actions_status(raw);
    if status.0.is_some() {
        status
    } else {
        parse_xiberia_5565(raw)
    }
}

/// Actions 方案的 XIBERIA 耳机（36F9:F039/C009/F009/F027、10D6:4801）。
fn is_xiberia_actions_device(dev: &DeviceSpec) -> bool {
    let vid = dev.vid.trim();
    let pid = dev.pid.trim();
    (vid.eq_ignore_ascii_case("36F9")
        && matches!(
            pid.to_ascii_uppercase().as_str(),
            "F039" | "C009" | "F009" | "F027"
        ))
        || (vid.eq_ignore_ascii_case("10D6") && pid.eq_ignore_ascii_case("4801"))
}

/// 发一次 `55 10 01`，在超时窗口内等待 55 10 01 状态帧；返回 (有效电量, 是否收到未连接状态)。
fn xiberia_actions_status_once(
    handle: &Handle,
    out_len: usize,
    in_len: usize,
    timeout_ms: u32,
) -> (Option<u8>, bool) {
    let mut request = vec![0u8; out_len.max(3)];
    request[..3].copy_from_slice(&[0x55, 0x10, 0x01]);
    if !handle_write(handle, &request, timeout_ms) {
        return (None, false);
    }
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    let mut saw_offline = false;
    loop {
        if read_should_abort() {
            return (None, saw_offline);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let left = remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32;
        let Some(raw) = handle_read(handle, in_len, left) else {
            break;
        };
        if raw.len() < 8 || raw[0] != 0x55 || raw[1] != 0x10 || raw[2] != 0x01 {
            continue;
        }
        if !matches!(raw[4], 1 | 2) {
            saw_offline = true;
            continue;
        }
        let level = raw[7] & 0x7F;
        if (1..=100).contains(&level) {
            return (Some(level), true);
        }
    }
    (None, saw_offline)
}

fn read_xiberia_actions(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let out_len = or_len(
            profile.request.out_len.map(usize::from),
            interface.out_len as usize,
        )
        .max(3);
        let in_len = or_len(
            profile.request.in_len.map(usize::from),
            interface.in_len as usize,
        )
        .max(8);
        let timeout_ms = profile.sampling.request_timeout_ms.clamp(400, 1500) as u32;
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        drain_handle(&handle, in_len, 8);
        let (level, saw_offline) =
            xiberia_actions_status_once(&handle, out_len, in_len, timeout_ms);
        if let Some(level) = level {
            return Some(ok_reading(level, false));
        }
        if saw_offline {
            // 冷接收器需先发 55 AA 55 AA 55 前导唤醒，再重试状态查询。
            let mut prelude = vec![0u8; out_len];
            prelude[..5].copy_from_slice(&[0x55, 0xAA, 0x55, 0xAA, 0x55]);
            if handle_write(&handle, &prelude, timeout_ms) {
                std::thread::sleep(Duration::from_millis(2500));
                let (level, _) =
                    xiberia_actions_status_once(&handle, out_len, in_len, timeout_ms);
                if let Some(level) = level {
                    return Some(ok_reading(level, false));
                }
            }
        }
        // 旧固件兼容：再试一条 55 65 01。
        let mut legacy = vec![0u8; out_len.max(3)];
        legacy[..3].copy_from_slice(&[0x55, 0x65, 0x01]);
        if handle_write(&handle, &legacy, timeout_ms) {
            let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
            loop {
                if read_should_abort() {
                    break;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let left = remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32;
                let Some(raw) = handle_read(&handle, in_len, left) else {
                    break;
                };
                let (level, charging) = parse_xiberia_5565(&raw);
                if let Some(level) = level {
                    return Some(ok_reading(level.clamp(0, 100) as u8, charging));
                }
            }
        }
    }
    None
}

/// Switch Pro 0x30 输入报告：len>=49，[2] 高半字节含充电位与 0..4 档；
/// 最高档且充电时百分比未知（仍报充电），0x3F 按键简报等非 0x30 帧直接拒绝。
fn parse_switch_pro(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 49 || raw[0] != 0x30 {
        return (None, false);
    }
    let hi = (raw[2] >> 4) & 0x0F;
    let charging = hi & 0x01 != 0;
    let step = (hi >> 1) & 0x07;
    if step > 4 {
        return (None, false);
    }
    if step == 4 && charging {
        return (None, true);
    }
    (Some(i64::from(step) * 25), charging)
}

fn parse_xiberia_k03s(raw: &[u8]) -> (Option<i64>, bool) {
    parse_xiberia_5565(raw)
}

fn parse_atk_v75x(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 10
        || raw[0] != 0x04
        || raw[1] != 0x01
        || raw[2] != 0x00
        || raw[3] != 0x1A
        || raw[5] != 0
        || raw[6] != 0
    {
        return (None, false);
    }
    let level = i64::from(raw[8]);
    let state = raw[9];
    if !(1..=100).contains(&level) || state > 2 {
        return (None, false);
    }
    (Some(level), state != 0)
}

fn parse_yjx_mouse(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 10 || raw[0] != 0xF0 || raw[1] != 0x30 {
        return (None, false);
    }
    if !matches!(raw[2], 0x00..=0x01) {
        return (None, false);
    }
    let level = i64::from(raw[8]);
    if !(1..=100).contains(&level) {
        return (None, false);
    }
    if raw[9] & 0xFE != 0 {
        return (None, false);
    }
    (Some(level), raw[9] == 0x01)
}

fn parse_mchose_qhw_wired(raw: &[u8]) -> (Option<i64>, bool) {
    let r = strip_report_zero(raw);
    if r.len() < 10
        || r[0] != 0x4D
        || r[1] != 0x01
        || r[2] != 0x03
        || r[3] != 0x02
        || r[4] != 0x04
        || r[5] != 0x09
        || r[6] != 0x00
        || r[7] != 0x01
    {
        return (None, false);
    }
    let state = r[8];
    let level = r[9];
    if state > 2 || level > 100 {
        return (None, false);
    }
    (Some(i64::from(level)), matches!(state, 1..=2))
}

fn parse_aula_aa1018(raw: &[u8], charging: bool) -> (Option<i64>, bool) {
    let r = strip_report_zero(raw);
    if r.len() < 27 || r[0] != 0x55 || r[1] != 0x10 || r[2] != 0x18 || r[3] != 0x00 {
        return (None, false);
    }
    let level = r[25];
    if !(1..=100).contains(&level) {
        return (None, false);
    }
    let charged = charging && matches!(r[26], 1..=2);
    (Some(i64::from(level)), charged)
}

fn parse_aula_f99_max(raw: &[u8]) -> (Option<i64>, bool) {
    parse_aula_aa1018(raw, true)
}

fn parse_aula_f87_prov2d(raw: &[u8]) -> (Option<i64>, bool) {
    parse_aula_aa1018(raw, false)
}

fn parse_rongyuan_5026(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() >= 4 && raw[0] == 0 && raw[1] == 0 && raw[3] == 100 {
        let level = raw[2];
        if (1..=100).contains(&level) {
            return (Some(i64::from(level)), false);
        }
    }
    if raw.len() < 8 {
        return (None, false);
    }
    match raw[7] {
        1 | 3 if raw[4] == 0 && (1..=100).contains(&raw[2]) => {
            (Some(i64::from(raw[2])), false)
        }
        2 if raw[5] == 0 && (1..=100).contains(&raw[3]) => (Some(i64::from(raw[3])), false),
        _ => (None, false),
    }
}

fn parse_rongyuan_ext(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 10 || raw[0] != 0 || raw[1] & 0xFE != 0 || raw[9] & 0x01 != 0 {
        return (None, false);
    }
    match raw[7] {
        1 | 3 if raw[4] == 0 && (1..=100).contains(&raw[2]) => {
            (Some(i64::from(raw[2])), false)
        }
        2 if raw[5] == 0 && (1..=100).contains(&raw[3]) => (Some(i64::from(raw[3])), false),
        _ => (None, false),
    }
}

/// IQUNIX ITX Pro：55 65 <percent> <state>；state 03 充电 / 04 满 / 1A 未知休眠，
/// 0xFE 断开 / 0xFF 超时，回显 55 65 01 00… 拒绝（BrimDeck Iqunix.HeadsetBattery）。
fn parse_iqunix_itx_pro(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 8 || raw[0] != 0x55 || raw[1] != 0x65 {
        return (None, false);
    }
    if raw[2] == 0xFE || raw[3] == 0x1A {
        return (None, false);
    }
    if raw[2] == 0x01 && raw[3..].iter().all(|byte| *byte == 0) {
        return (None, false);
    }
    let level = i64::from(raw[2]);
    if !(1..=100).contains(&level) {
        return (None, false);
    }
    (Some(level), raw[3] == 0x03)
}

fn parse_mchose_4d_mouse(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 21 || raw[0] != 0x4D || raw[4] != 0 || raw[5] != 9 || raw[8] == 0xFF {
        return (None, false);
    }
    let level = raw[20];
    if !(1..=100).contains(&level) {
        return (None, false);
    }
    (Some(i64::from(level)), raw[19] != 0)
}

fn parse_mchose_v9(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() != 64 || raw[0] != 0x55 || raw[1] != 0x65 {
        return (None, false);
    }
    let level = i64::from(raw[2]);
    if level > 100 {
        return (None, false);
    }
    match raw[3] {
        0x00 if (1..=100).contains(&level) => (Some(level), false),
        0x02 => (Some(level), false),
        0x03 => (Some(level), true),
        0x04 if level == 100 => (Some(level), false),
        _ => (None, false),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MchoseInvertedReply {
    Reading { level: u8, charging: bool },
    Asleep,
    Invalid,
}

/// 已取反的 11 字节 payload：配对 VID、型号、电量与充电标志。
struct MchoseInvertedPayload {
    paired: u16,
    model: u16,
    level: u8,
    charging: bool,
}

fn parse_mchose_inverted_payload(payload: &[u8]) -> Result<MchoseInvertedPayload, &'static str> {
    if payload.iter().all(|byte| *byte == 0) {
        return Err("鼠标休眠（payload 全零）");
    }
    Ok(MchoseInvertedPayload {
        paired: u16::from_le_bytes([payload[0], payload[1]]),
        model: u16::from_le_bytes([payload[2], payload[3]]),
        level: payload[9],
        charging: payload[10] != 0,
    })
}

fn validate_mchose_inverted_level(level: u8) -> Result<u8, &'static str> {
    if level == 0 {
        return Err("鼠标离线/休眠（电量 0）");
    }
    if level > 100 {
        return Err("电量越界（1..=100）");
    }
    Ok(level)
}

fn parse_mchose_inverted_decoded(raw: &[u8]) -> Result<(u8, bool), &'static str> {
    if raw.len() < 13 || !matches!(raw[0], 0xED..=0xEE) {
        return Err("长度不足或 report id 不符（取反后应为 ED/EE）");
    }
    if raw[1] != 0x06 {
        return Err("命令回显不符（取反后应为 06）");
    }
    let payload = parse_mchose_inverted_payload(&raw[2..13])?;
    // parse_report 路径拿不到设备 VID/PID，只能核对协议已知的三个配对 VID。
    if !matches!(payload.paired, 0x3837 | 0x41E4 | 0x5253) {
        return Err("配对 VID 不符（应为 3837/41E4/5253）");
    }
    let level = validate_mchose_inverted_level(payload.level)?;
    Ok((level, payload.charging))
}

fn parse_mchose_inverted_reply(
    raw: &[u8],
    report: u8,
    vid: &str,
    pid: &str,
) -> MchoseInvertedReply {
    if raw.len() < 13 || raw[0] != report || raw[1] != 0xF9 {
        return MchoseInvertedReply::Invalid;
    }
    let mut payload = [0u8; 11];
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte = raw[2 + index] ^ 0xFF;
    }
    let Ok(payload) = parse_mchose_inverted_payload(&payload) else {
        return MchoseInvertedReply::Asleep;
    };
    let device_vid = u16::from_str_radix(vid, 16).unwrap_or(0);
    let device_pid = u16::from_str_radix(pid, 16).unwrap_or(0);
    let l7_ultra_plus = device_vid == 0x5253
        && device_pid == 0x1020
        && payload.paired == 0x3837
        && payload.model == 0x4016;
    // 本路径能拿到设备 VID/PID，因此在已知配对 VID 上再按当前设备关系收窄。
    if payload.paired != device_vid
        && !(device_vid == 0x3837 && payload.paired == 0x41E4)
        && !l7_ultra_plus
    {
        return MchoseInvertedReply::Invalid;
    }
    let level = match validate_mchose_inverted_level(payload.level) {
        Ok(level) => level,
        Err(_) if payload.level == 0 => return MchoseInvertedReply::Asleep,
        Err(_) => return MchoseInvertedReply::Invalid,
    };
    MchoseInvertedReply::Reading {
        level,
        charging: payload.charging,
    }
}

fn parse_durgod_k330w(raw: &[u8]) -> (Option<i64>, bool) {
    let r = strip_report_zero(raw);
    if r.len() < 9 || r[0] != 0x83 || r[1] != 0x07 || r[2] != 0xE3 {
        return (None, false);
    }
    if (r[3] & 0xEF) != 0 || r[4] != 0xC1 || r[5] != 0x01 || r[6] != 0x00 || r[7] != 0x01 {
        return (None, false);
    }
    let level = r[8];
    (1..=100).contains(&level).then_some(i64::from(level)).map_or((None, false), |v| (Some(v), false))
}

/// 内部哨兵：设备明确回复「充电中、电量不可用」时传给采样流程，最终汇总为
/// `Ok` 且 `level = None`（展示层回退到上次电量）。
const LEVEL_UNKNOWN_CHARGING: i64 = -1;

fn parse_iton_battery(bat: u8) -> Option<(i64, bool)> {
    match bat {
        // 机械师/ITON：0xBC = 充电中、电量不可用；0xBD = 已充满 100%。
        0xBC => Some((LEVEL_UNKNOWN_CHARGING, true)),
        0xBD => Some((100, false)),
        1..=100 => Some((i64::from(bat), false)),
        _ => None,
    }
}

/// 走 `A1 02 04 ...` 的标签尾部（`(tag, len)` 后跟固定载荷长度）。
fn iton_walk_info_tlvs(raw: &[u8], start: usize) -> Option<u8> {
    let mut at = start;
    let mut bat = None;
    while at < raw.len() {
        if raw[at] == 0 {
            if raw[at..].iter().any(|byte| *byte != 0) {
                return None;
            }
            break;
        }
        if at + 2 > raw.len() {
            return None;
        }
        let length = match (raw[at], raw[at + 1]) {
            (0x02, 0x11) => 4,
            (0x02, 0x13) => 6,
            (0x02, 0x25) => 1,
            (0x02, 0x26) => 1,
            _ => return None,
        };
        if at + 2 + length > raw.len() {
            return None;
        }
        if (raw[at], raw[at + 1]) == (0x02, 0x25) {
            if bat.is_some() {
                return None;
            }
            bat = raw.get(at + 2).copied();
        }
        at += 2 + length;
    }
    bat
}

fn parse_iton_l8_air(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() != 64 || raw[0] != 0xA1 || raw[1] != 0x02 {
        return (None, false);
    }
    let bat = if raw[2] == 0x25 {
        if raw[4..].iter().any(|byte| *byte != 0) {
            return (None, false);
        }
        raw[3]
    } else if raw[2] == 0x04 {
        let Some(bat) = [5usize, 6usize]
            .into_iter()
            .find_map(|start| iton_walk_info_tlvs(raw, start))
        else {
            return (None, false);
        };
        bat
    } else {
        return (None, false);
    };
    match parse_iton_battery(bat) {
        Some((level, charging)) => (Some(level), charging),
        None => (None, false),
    }
}

fn parse_rapoo_v700diy(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() >= 9 {
        let state = raw[7];
        let level = raw[8];
        if raw[0] == 0xBD && raw[1] == 0x01 && matches!(state, 1..=2) && level <= 100 {
            return (Some(i64::from(level)), state == 2);
        }
        if raw[0] == 0x07 && matches!(state, 1..=3) && level <= 100 {
            return (Some(i64::from(level)), matches!(state, 2..=3));
        }
    }
    (None, false)
}

fn parse_delux_inphic_passive(raw: &[u8], device_pid: Option<&str>) -> (Option<i64>, bool) {
    if raw.len() < 5 || raw[0] != 0x03 {
        return (None, false);
    }
    let model = raw[1];
    let event = raw[2];
    let state = raw[3];
    if model == 0x00
        && event == 0x40
        && matches!(state, 0x13 | 0x33 | 0x73 | 0xF3 | 0x17 | 0x37 | 0x77 | 0xF7)
    {
        let capacity = match state >> 4 {
            1 => 25,
            3 => 50,
            7 => 75,
            _ => 100,
        };
        return (Some(i64::from(capacity)), false);
    }
    if !matches!(event, 0x40 | 0x41) || raw[4] > 100 {
        return (None, false);
    }
    let pid = device_pid.map(|value| value.to_ascii_uppercase());
    let mut level = u32::from(raw[4]);
    if matches!(pid.as_deref(), Some("FA60" | "FA61"))
        && matches!(model, 0x10 | 0x4D | 0x85)
        && level <= 10
    {
        level *= 10;
    }
    if pid.as_deref() == Some("FA65") && state == 0x02 {
        return (Some(100), false);
    }
    if level < 1 {
        return (None, false);
    }
    let charging = state == 0x03 || (model == 0x4E && state == 0x02);
    (Some(i64::from(level)), charging)
}

fn parse_vgn_v98pro_v4(raw: &[u8]) -> (Option<i64>, bool) {
    let offset = if raw.first() == Some(&0x09) { 1 } else { 0 };
    if raw.len() < offset + 8 {
        return (None, false);
    }
    let frame = &raw[offset..];
    if frame[0] != 0x87 || frame[1] != 0x00 || frame[3] != 0x01 || frame[4] != 0x00 {
        return (None, false);
    }
    if !(2..=56).contains(&frame[5]) || !(1..=100).contains(&frame[6]) {
        return (None, false);
    }
    (Some(i64::from(frame[6])), frame[7] & 0xF0 != 0)
}

fn parse_rapoo_vpr8_dock(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 9 || raw[0] != 0x07 || raw[1] & 0x0F != 0 {
        return (None, false);
    }
    let state = raw[7];
    let level = raw[8];
    if state > 3 || level > 100 {
        return (None, false);
    }
    (Some(i64::from(level)), matches!(state, 2..=3))
}

fn vgn_y2_voltage_percent(mv: i64, charging: bool) -> Option<i64> {
    const TABLE: [i64; 21] = [
        3050, 3420, 3480, 3540, 3600, 3660, 3720, 3760, 3800, 3840, 3880, 3920, 3940, 3960,
        3980, 4000, 4020, 4040, 4060, 4080, 4110,
    ];
    if !(2500..=4500).contains(&mv) {
        return None;
    }
    if mv >= TABLE[TABLE.len() - 1] {
        return Some(if charging { 99 } else { 100 });
    }
    let mut pct = 0.0f64;
    for (idx, edge) in TABLE.iter().enumerate() {
        if mv < *edge {
            if idx == 0 {
                pct = 0.0;
            } else {
                let prev = TABLE[idx - 1];
                pct = (mv - prev) as f64 / ((*edge - prev) as f64 / 5.0)
                    + 5.0 * (idx as f64 - 1.0);
            }
            if pct == 0.0 || pct == 15.0 {
                pct += 1.0;
            }
            break;
        }
    }
    Some(((pct + 0.5).floor() as i64).clamp(0, 100))
}

fn parse_eweadn_8k(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 17 || raw[0] != 0x08 || raw[1] != 0x04 || raw[6] > 100 {
        return (None, false);
    }
    let level = i64::from(raw[6]);
    let charging = raw[7] != 0;
    let mv = i64::from(u16::from_be_bytes([raw[8], raw[9]]));
    let level = vgn_y2_voltage_percent(mv, false).unwrap_or(level);
    (Some(level), charging)
}

fn parse_dareu_2033(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() >= 5
        && raw[0] == 0x02
        && raw[1] & 0xF0 == 0x10
        && raw[1] & 0x0F == 0x02
        && (1..=100).contains(&raw[4])
    {
        return (Some(i64::from(raw[4])), false);
    }
    (None, false)
}

// ---- SteelSeries 经典 / 基站耳机（Arctis 9、Pro Wireless、Nova Elite、Nova Pro Omni） ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SteelSeriesArctis9Reply {
    Level { level: u8, charging: bool },
    Asleep,
    Invalid,
}

/// Arctis 9 应答 `AA 01 <pad> <raw> <charging>`：raw 0x64..0x9A 线性映射到 0..100%
/// （越界截断到端点），[4]==1 充电；其他 AA/55 开头视为耳机未开（休眠）。
fn steelseries_arctis9_reply(raw: &[u8]) -> SteelSeriesArctis9Reply {
    let r = strip_report_zero(raw);
    if r.len() < 5 || !matches!(r[0], 0xAA | 0x55) {
        return SteelSeriesArctis9Reply::Invalid;
    }
    if r[0] != 0xAA || r[1] != 0x01 {
        return SteelSeriesArctis9Reply::Asleep;
    }
    let raw_level = i64::from(r[3]);
    let clamped = raw_level.clamp(0x64, 0x9A);
    let level = ((clamped - 0x64) * 100 / (0x9A - 0x64)) as u8;
    SteelSeriesArctis9Reply::Level {
        level,
        charging: r[4] == 0x01,
    }
}

fn parse_steelseries_arctis9(raw: &[u8]) -> (Option<i64>, bool) {
    match steelseries_arctis9_reply(raw) {
        SteelSeriesArctis9Reply::Level { level, charging } => {
            (Some(i64::from(level)), charging)
        }
        SteelSeriesArctis9Reply::Asleep | SteelSeriesArctis9Reply::Invalid => (None, false),
    }
}

/// Arctis Pro Wireless 门控应答：首字节 04 耳机在、02 未开；其他不是门控应答。
fn steelseries_pro_wireless_gate(raw: &[u8]) -> Option<bool> {
    match strip_report_zero(raw).first().copied()? {
        0x04 => Some(true),
        0x02 => Some(false),
        _ => None,
    }
}

/// Arctis Pro Wireless 档位应答：首字节 0..4 档。
fn steelseries_pro_wireless_step(raw: &[u8]) -> Option<u8> {
    match strip_report_zero(raw).first().copied() {
        Some(step) if step <= 4 => Some(step),
        _ => None,
    }
}

/// Arctis Pro Wireless 档位换算：每档 25%，无充电状态。
fn parse_steelseries_pro_wireless_level(raw: &[u8]) -> (Option<i64>, bool) {
    match steelseries_pro_wireless_step(raw) {
        Some(step) => (Some(i64::from(step) * 25), false),
        None => (None, false),
    }
}

/// Arctis Nova Elite `01 B0` 应答：[6] 电量、[14] 电源状态（01 离线 / 02 充电 /
/// 04 待机 / 08 在线）、[15]==02 充电（[14]==02 也视为充电）；电量 0 且带状态码视为休眠。
fn parse_steelseries_nova_elite(raw: &[u8]) -> (Option<i64>, bool) {
    let r = strip_report_zero(raw);
    if r.len() < 16 || r[0] != 0x01 || r[1] != 0xB0 {
        return (None, false);
    }
    if r[14] == 0x01 || (r[6] == 0 && r[14] != 0) {
        return (None, false);
    }
    if (1..=100).contains(&r[6]) {
        return (
            Some(i64::from(r[6])),
            r[15] == 0x02 || r[14] == 0x02,
        );
    }
    (None, false)
}

/// Arctis Nova Pro Omni `01 B0` 应答：[6] 电量、[15] 01 离线 / 02 充电 / 08 电池；
/// [15]==02 充电。
fn parse_steelseries_nova_pro_omni(raw: &[u8]) -> (Option<i64>, bool) {
    let r = strip_report_zero(raw);
    if r.len() < 16 || r[0] != 0x01 || r[1] != 0xB0 {
        return (None, false);
    }
    if r[15] == 0x01 {
        return (None, false);
    }
    if matches!(r[15], 0x02 | 0x08) && (1..=100).contains(&r[6]) {
        return (Some(i64::from(r[6])), r[15] == 0x02);
    }
    (None, false)
}

fn special_reject_reason(profile: &Profile, raw: &[u8]) -> String {
    match profile.id.as_str() {
        "steelseries-arctis9" => {
            let r = strip_report_zero(raw);
            if r.len() < 5 {
                format!("长度不符（收到 {} 字节，最小 5）", raw.len())
            } else if !matches!(r[0], 0xAA | 0x55) {
                format!("标记不符（首字节 0x{:02X}，期望 0xAA/0x55）", r[0])
            } else if r[0] != 0xAA || r[1] != 0x01 {
                "耳机未开或休眠（AA/55 非 AA 01 应答）".to_string()
            } else {
                "电量/状态组合不符".to_string()
            }
        }
        "steelseries-arctis-pro-wireless" => {
            let r = strip_report_zero(raw);
            match r.first() {
                None => "长度不足（缺少档位字节）".to_string(),
                Some(step) if *step > 4 => {
                    format!("档位越界（原始值 {step}，允许 0..=4）")
                }
                Some(_) => "档位解析失败".to_string(),
            }
        }
        "steelseries-nova-elite" => {
            let r = strip_report_zero(raw);
            if r.len() < 16 {
                format!("长度不符（收到 {} 字节，最小 16）", raw.len())
            } else if r[0] != 0x01 || r[1] != 0xB0 {
                format!("标记不符（帧头 {:02X} {:02X}，期望 01 B0）", r[0], r[1])
            } else if r[14] == 0x01 || (r[6] == 0 && r[14] != 0) {
                format!("耳机未开或休眠（电源状态 0x{:02X}）", r[14])
            } else if r[6] > 100 {
                format!("电量越界（{}，允许 0..=100）", r[6])
            } else {
                "状态/电量组合不符".to_string()
            }
        }
        "steelseries-nova-pro-omni" => {
            let r = strip_report_zero(raw);
            if r.len() < 16 {
                format!("长度不符（收到 {} 字节，最小 16）", raw.len())
            } else if r[0] != 0x01 || r[1] != 0xB0 {
                format!("标记不符（帧头 {:02X} {:02X}，期望 01 B0）", r[0], r[1])
            } else if r[15] == 0x01 {
                "耳机离线（状态码 0x01）".to_string()
            } else if !matches!(r[15], 0x02 | 0x08) {
                format!("状态不符（0x{:02X}，允许 01/02/08）", r[15])
            } else if r[6] == 0 || r[6] > 100 {
                format!("电量越界（{}，允许 1..=100）", r[6])
            } else {
                "状态/电量组合不符".to_string()
            }
        }
        "xiberia-t7" => {
            if raw.len() >= 8 && raw[0] == 0x55 && raw[1] == 0x10 && raw[2] == 0x01 {
                if !matches!(raw[4], 1 | 2) {
                    "耳机未连接（状态 55 10 01 的 byte[4]=0）".to_string()
                } else if (1..=100).contains(&(raw[7] & 0x7F)) {
                    "状态/电量组合不符".to_string()
                } else {
                    format!("电量越界（{}，允许 1..=100）", raw[7] & 0x7F)
                }
            } else if raw.len() != 64 {
                format!("长度不符（收到 {} 字节，期望 64）", raw.len())
            } else if raw[0] != 0x55 || raw[1] != 0x65 {
                format!("标记不符（帧头 {:02X} {:02X}，期望 55 65/55 10 01）", raw[0], raw[1])
            } else {
                "电量/状态组合不符".to_string()
            }
        }
        "mchose-v9-headset" | "xiberia-k03s" => {
            if raw.len() != 64 {
                return format!("长度不符（收到 {} 字节，期望 64）", raw.len());
            }
            if raw.first() != Some(&0x55) || raw.get(1) != Some(&0x65) {
                let hi = raw.first().copied().unwrap_or(0);
                let lo = raw.get(1).copied().unwrap_or(0);
                return format!(
                    "标记不符（帧头 0x{hi:02X} 0x{lo:02X}，期望 0x55 0x65）"
                );
            }
            let level = raw[2];
            match raw[3] {
                0x02 | 0x04 => {
                    if level > 100 {
                        format!("电量越界（{level}，允许 0..=100）")
                    } else {
                        format!("状态/电量组合不符（状态 0x{:02X} 电量 {level}）", raw[3])
                    }
                }
                other => format!("状态不符（raw[3]=0x{other:02X}，允许 0x02/0x04）"),
            }
        }
        "iton-l8-air" => {
            if raw.len() != 64 {
                format!("长度不符（收到 {} 字节，期望 64）", raw.len())
            } else if raw.first() != Some(&0xA1) || raw.get(1) != Some(&0x02) {
                "标记不符（期望 A1 02 帧头）".to_string()
            } else {
                "电量字节无效（0x25 标签值不是 1..=100 / 0xBC / 0xBD）".to_string()
            }
        }
        "rapoo-v700diy-passive" => {
            if raw.len() < 9 {
                "长度不符（<9 字节）".to_string()
            } else if !matches!(raw[8], 0..=100) {
                format!("电量越界（{}，允许 0..=100）", raw[8])
            } else {
                "标记/状态不符（未匹配 BD 01 或 07 帧）".to_string()
            }
        }
        "dareu-eh925-passive" => {
            if raw.len() < 5 {
                "长度不符（<5 字节）".to_string()
            } else if !(1..=100).contains(&raw[4]) {
                format!("电量越界（{}，允许 1..=100）", raw[4])
            } else {
                "标记/状态不符（期望 02 1x02 前缀）".to_string()
            }
        }
        "rainy75-keyboard" => {
            if raw.len() < 10 {
                format!("长度不符（收到 {} 字节，最小 10）", raw.len())
            } else if raw[0] != 0x04
                || raw[1] != 0x20
                || raw[2] != 0x00
                || raw[3] != 0x1A
                || raw[5] != 0
                || raw[6] != 0
            {
                format!(
                    "标记不符（期望 04 20 00 1A .. 00 00，收到 {:02X} {:02X} {:02X} {:02X} {:02X} {:02X} {:02X}）",
                    raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6]
                )
            } else if raw[7] != 0 {
                format!(
                    "状态码不符（0x{:02X}，仅 0x00 有效；0xFF 表示休眠或错误）",
                    raw[7]
                )
            } else if raw[8] == 0 && raw[9] == 0 {
                "回显/空应答（电量 0 且状态 0，丢弃等真应答）".to_string()
            } else if raw[8] == 0 || raw[8] > 100 {
                format!(
                    "电量越界（{}，慢路径允许 1..=100，0 不算有效）",
                    raw[8]
                )
            } else if raw[9] > 2 {
                format!("状态不符（{}，允许 0/1/2）", raw[9])
            } else {
                "慢协议解析失败".to_string()
            }
        }
        "skn-qmk-via" => {
            let r = strip_report_zero(raw);
            if r.first() == Some(&0xFF) {
                SKN_VIA_UNSUPPORTED_REASON.to_string()
            } else if r.len() < 5 || r[0] != 0xA4 {
                format!(
                    "长度/标记不符（收到 {} 字节，期望 A4 01..64 … 至少 5 字节）",
                    r.len()
                )
            } else if !(1..=100).contains(&r[1]) {
                format!("电量越界（{}，允许 1..=100）", r[1])
            } else {
                "状态/电量组合不符".to_string()
            }
        }
        "mchose-a7-v3" | "mchose-v2-protocol" => {
            if raw.len() < 21 {
                format!("长度不符（收到 {} 字节，最小 21）", raw.len())
            } else if raw[0] != 0x4D || raw[4] != 0 || raw[5] != 9 {
                format!(
                    "标记不符（期望 4D .. .. .. 00 09，收到 {:02X} {:02X} {:02X} {:02X} {:02X} {:02X}）",
                    raw[0], raw[1], raw[2], raw[3], raw[4], raw[5]
                )
            } else if raw[8] == 0xFF {
                "设备未就绪（byte8=0xFF，跳过）".to_string()
            } else if raw[20] == 0 || raw[20] > 100 {
                format!(
                    "电量越界（{}，允许 1..=100；0=尚未算出/回显，不采纳）",
                    raw[20]
                )
            } else {
                "状态/电量组合不符".to_string()
            }
        }
        _ => format!("专用解析未通过（{}：长度/标记/状态/电量范围不符）", profile.id),
    }
}

fn parse_level_reject_reason(
    raw: &[u8],
    offset: usize,
    u16le: bool,
    min: i64,
    max: i64,
    mask: Option<u8>,
) -> String {
    let value = if u16le {
        match (raw.get(offset), raw.get(offset + 1)) {
            (Some(low), Some(high)) => Some(i64::from(*low) | (i64::from(*high) << 8)),
            _ => None,
        }
    } else {
        raw.get(offset).map(|byte| i64::from(*byte))
    };
    let Some(mut value) = value else {
        return format!("长度不足（电量偏移 {offset} 越界，收到 {} 字节）", raw.len());
    };
    if let Some(mask) = mask {
        value &= i64::from(mask);
    }
    if value < min || value > max {
        format!("电量越界（原始值 {value}，允许 {min}..={max}）")
    } else {
        "电量字段解析失败".to_string()
    }
}

fn parse_fl_esports_kb_fb(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 5 || raw[0] != 0x00 || raw[1] > 1 || raw[3] > 1 || raw[4] > 1 {
        return (None, false);
    }
    if raw[3] != 0 {
        return (Some(0), false);
    }
    if raw[2] > 100 || (raw[1] == 0 && raw[2] == 0 && raw[4] == 0) {
        return (None, false);
    }
    (Some(i64::from(raw[2])), false)
}

fn parse_lenovo_m600(raw: &[u8], wired: bool, first_table: bool) -> (Option<i64>, bool) {
    let p = if raw.len() >= 65 && raw[0] == 0x00 {
        &raw[1..]
    } else {
        raw
    };
    if p.len() < 3 {
        return (None, false);
    }
    if p[0] == 0x0E {
        return (None, false);
    }
    if p[0] != 0x0B || p.len() < 5 {
        return (None, false);
    }
    let mv = i64::from(u16::from_le_bytes([p[2], p[3]]));
    let raw_pct = i64::from(p[4]);
    if raw_pct > 100 || (raw_pct == 0 && mv == 0) {
        return (None, false);
    }
    let mut pct = raw_pct;
    if wired && raw_pct != 0 && mv > 0 {
        pct = if first_table {
            if mv <= 0x0E92 {
                20
            } else if mv <= 0x0ECD {
                40
            } else if mv <= 0x0F29 {
                60
            } else if mv <= 0x100D {
                80
            } else {
                100
            }
        } else if mv <= 0x0ED8 {
            20
        } else if mv <= 0x0F3C {
            60
        } else if mv < 0x1004 {
            80
        } else {
            100
        };
    }
    (Some(pct), wired && pct < 100)
}

fn parse_lingbao_m9(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() < 3 || raw[0] != 0x09 || (raw[2] >> 4) >= 6 || (raw[2] & 0x0F) > 6 {
        return (None, false);
    }
    let pct = raw[1] & 0x7F;
    if pct > 100 {
        return (None, false);
    }
    (Some(i64::from(pct)), raw[1] & 0x80 != 0)
}

fn parse_beitong_kp40a(raw: &[u8]) -> (Option<i64>, bool) {
    const HI: [u8; 16] = [0, 4, 6, 9, 12, 14, 2, 10, 15, 7, 1, 13, 5, 11, 8, 3];
    let decode = |byte: u8| (HI[usize::from(byte >> 4)] << 4) | ((byte ^ 8) & 0x0F);
    if raw.len() < 5 || raw[0] != 0x02 || raw[1] != 0xAD {
        return (None, false);
    }
    let pct = decode(raw[2]);
    let charging = decode(raw[4]);
    if pct == 0 || pct > 100 || charging > 1 {
        return (None, false);
    }
    (Some(i64::from(pct)), charging == 1)
}

fn parse_hecate_headset_reply(raw: &[u8], wired: bool) -> Option<(u8, bool)> {
    let expected = if wired { 0xE0 } else { 0xD0 };
    if raw.len() < 7 || raw[0] != expected || raw[1] != 0x35 || raw[2] != 0xBB {
        return None;
    }
    let plen = raw[3];
    let cmd = raw[4];
    let (pct, chg) = if cmd == 0x00 && plen >= 3 {
        if !wired && raw[5] != 1 {
            return None;
        }
        let chg = if plen >= 4 && raw.len() >= 8 { raw[7] } else { 0 };
        (raw[6], chg)
    } else if cmd == 0x01 && plen >= 3 {
        (raw[5], raw[6])
    } else {
        return None;
    };
    if pct > 100 || chg > 2 {
        return None;
    }
    Some((pct, chg == 1))
}

fn parse_hecate_tws_reply(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() < 8
        || raw[0] != 0xD0
        || raw[1] != 0x35
        || raw[2] != 0xBB
        || raw[3] < 3
        || !matches!(raw[4], 0x00..=0x01)
    {
        return None;
    }
    let mask = raw[5];
    let mut buds: Vec<(u8, bool)> = Vec::new();
    if mask & 0x01 != 0 {
        let pct = raw[6] & 0x7F;
        if pct <= 100 {
            buds.push((pct, raw[6] & 0x80 != 0));
        }
    }
    if mask & 0x02 != 0 {
        let pct = raw[7] & 0x7F;
        if pct <= 100 {
            buds.push((pct, raw[7] & 0x80 != 0));
        }
    }
    let &(pct, _) = buds.iter().min_by_key(|(pct, _)| *pct)?;
    Some((pct, buds.iter().any(|(_, charging)| *charging)))
}

const COMPX_POWER_QUERY: [u8; 17] = [
    0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x49,
];

fn is_compx_17b_profile(profile: &Profile) -> bool {
    matches!(
        profile.id.as_str(),
        "vxe-v3-nk"
            | "atk-a9-air"
            | "atk-f1-family"
            | "compx-ff02-17b"
            | "pulsar-x2"
            | "scyrox-8k"
            | "hitscan-hyperlight"
            | "vgn-f1-pro"
            | "vgn-f2-compx"
            | "vgn-f1-moba-f503"
            | "vxe-r1-family"
            | "imecoo-p1"
            | "dareu-a950-air"
            | "zaopin-z2-mini"
            | "delux-gh8k"
            | "compx-report8"
            | "compx-feature-17b"
            | "areson-25a7"
            | "kysona-m600"
            | "lofree-flow"
            | "vgn-y2"
            | "g-wolves-3619-wired"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompxWritePolicy {
    WriteFile,
    SetOutputReport,
    WriteFileThenSetOutputReport,
}

fn compx_write_policy(profile: &Profile, vid: &str, pid: &str) -> CompxWritePolicy {
    if profile.request.write_mode == WriteMode::SetOutputReport {
        return CompxWritePolicy::SetOutputReport;
    }
    if !is_compx_17b_profile(profile) || !vid.eq_ignore_ascii_case("373B") {
        return CompxWritePolicy::WriteFile;
    }
    if pid.eq_ignore_ascii_case("10C9") || pid.eq_ignore_ascii_case("1278") {
        return CompxWritePolicy::SetOutputReport;
    }
    if ["1303", "12A7", "129D", "12CC"]
        .iter()
        .any(|candidate| pid.eq_ignore_ascii_case(candidate))
    {
        return CompxWritePolicy::WriteFileThenSetOutputReport;
    }
    CompxWritePolicy::WriteFile
}

/// 戴灵 G4（55 65 01）：`55 65 LL SS`，LL 1..100；SS 2 电池 / 3 充电 / 4 满电（100% + 充电）/ 1A 不在位。
/// 满电帧电量字节不固定（上游按通配处理），这里同样忽略第 3 字节直接按 100% 处理。
fn parse_dailing_g4(raw: &[u8]) -> (Option<i64>, bool) {
    let raw = strip_report_zero(raw);
    if raw.len() < 4 || raw[0] != 0x55 || raw[1] != 0x65 {
        return (None, false);
    }
    let level = i64::from(raw[2]);
    let state = raw[3];
    if state == 0x04 {
        return (Some(100), true);
    }
    if (1..=100).contains(&level) && matches!(state, 0x02 | 0x03) {
        return (Some(level), state == 0x03);
    }
    (None, false)
}

fn parse_report(profile: &Profile, raw: &[u8], wired: bool) -> (Option<i64>, bool) {
    parse_report_with_level_offset(profile, raw, wired, None, None)
}

fn parse_report_pid(
    profile: &Profile,
    raw: &[u8],
    wired: bool,
    device_pid: Option<&str>,
) -> (Option<i64>, bool) {
    parse_report_with_level_offset(profile, raw, wired, None, device_pid)
}

fn parse_report_with_level_offset(
    profile: &Profile,
    raw: &[u8],
    wired: bool,
    level_offset_override: Option<usize>,
    device_pid: Option<&str>,
) -> (Option<i64>, bool) {
    macro_rules! reject {
        ($reason:expr) => {{
            let reason = format!("{}", $reason);
            diag::parse_reject(&profile.id, &reason);
            return (None, wired);
        }};
    }
    macro_rules! special {
        ($result:expr) => {{
            let result = $result;
            if result.0.is_none() {
                diag::parse_reject(&profile.id, &special_reject_reason(profile, raw));
            }
            return result;
        }};
    }

    let response = &profile.response;
    let decoded = decode::transform(raw, response.transform);
    if let Some(spec) = &response.checksum
        && !decode::verify_checksum(&decoded, spec)
    {
        reject!(format!("校验失败（ChecksumAlgo {:?}）", spec.algo));
    }
    let raw = decoded.as_ref();
    if raw.len() >= 17
        && is_compx_17b_profile(profile)
        && (raw[..17] == COMPX_POWER_QUERY || raw[2..16].iter().all(|byte| *byte == 0))
    {
        reject!("设备回显查询帧（非遥测）");
    }
    if profile.id == "mchose-v9-headset" {
        special!(parse_mchose_v9(raw));
    }
    if profile.id == "dailing-g4" {
        special!(parse_dailing_g4(raw));
    }
    if profile.id == "durgod-k330w-passive" {
        special!(parse_durgod_k330w(raw));
    }
    if profile.id == "xiberia-k03s" {
        special!(parse_xiberia_k03s(raw));
    }
    if profile.id == "xiberia-t7" {
        special!(parse_xiberia_t7(raw));
    }
    if profile.id == "atk-v75x" {
        special!(parse_atk_v75x(raw));
    }
    if profile.id == "yjx-mouse-f0" {
        special!(parse_yjx_mouse(raw));
    }
    if profile.id == "mchose-qhw-wired" {
        special!(parse_mchose_qhw_wired(raw));
    }
    if profile.id == "sonix-f99-max" {
        special!(parse_aula_f99_max(raw));
    }
    if profile.id == "sonix-f87-prov2d" {
        special!(parse_aula_f87_prov2d(raw));
    }
    if profile.id == "rongyuan-5026" {
        special!(parse_rongyuan_5026(raw));
    }
    if profile.id == "rongyuan-ext" {
        special!(parse_rongyuan_ext(raw));
    }
    if profile.id == "iqunix-itx-pro" {
        special!(parse_iqunix_itx_pro(raw));
    }
    if profile.id == "vgn-zhouting-pro" {
        special!(parse_vgn_zhouting(raw));
    }
    if profile.id == "skn-qinglong" {
        special!(parse_skn_qinglong(raw));
    }
    if profile.id == "rainy75-keyboard" {
        special!(parse_rainy75_keyboard(raw));
    }
    if profile.id == "skn-qmk-via" {
        special!(parse_skn_qmk_via(raw));
    }
    if profile.id == "bytech-20b-keyboard" {
        special!(parse_bytech_20b(raw));
    }
    if profile.id == "rainy75-v2" {
        special!(parse_rainy75_v2(raw));
    }
    if profile.id == "iton-l8-air" {
        special!(parse_iton_l8_air(raw));
    }
    if profile.id == "rapoo-v700diy-passive" {
        special!(parse_rapoo_v700diy(raw));
    }
    if profile.id == "dareu-eh925-passive" {
        special!(parse_dareu_2033(raw));
    }
    if profile.id == "delux-inphic-passive" {
        special!(parse_delux_inphic_passive(raw, device_pid));
    }
    if profile.id == "vgn-v98pro-v4" {
        special!(parse_vgn_v98pro_v4(raw));
    }
    if profile.id == "nintendo-switch-pro-passive" {
        special!(parse_switch_pro(raw));
    }
    if profile.id == "rapoo-vpr8-dock-passive" {
        special!(parse_rapoo_vpr8_dock(raw));
    }
    if profile.id == "scyrox-8k-eweadn-8k" {
        special!(parse_eweadn_8k(raw));
    }
    if profile.id == "fl-esports-kb-fb" {
        special!(parse_fl_esports_kb_fb(raw));
    }
    if profile.id == "lenovo-legion-m600" {
        special!(parse_lenovo_m600(raw, wired, true));
    }
    if profile.id == "lenovo-legion-m600s" {
        special!(parse_lenovo_m600(raw, wired, false));
    }
    if profile.id == "lingbao-m9-passive" {
        special!(parse_lingbao_m9(raw));
    }
    if profile.id == "beitong-kp40a" {
        special!(parse_beitong_kp40a(raw));
    }
    if profile.id == "jabra-gnp-headset" {
        special!(parse_jabra_gnp(raw));
    }
    if profile.id == "steelseries-arctis9" {
        special!(parse_steelseries_arctis9(raw));
    }
    if profile.id == "steelseries-arctis-pro-wireless" {
        special!(parse_steelseries_pro_wireless_level(raw));
    }
    if profile.id == "steelseries-nova-elite" {
        special!(parse_steelseries_nova_elite(raw));
    }
    if profile.id == "steelseries-nova-pro-omni" {
        special!(parse_steelseries_nova_pro_omni(raw));
    }
    if profile.id == "hyperx-cloud-iii-s-02cc"
        && raw.len() >= 7
        && raw[6] == 0
        && raw.get(7).copied().unwrap_or(0) == 0
        && raw.get(8).copied().unwrap_or(0) == 0
    {
        reject!("电量不可用（06 回包 [6..8] 全零）");
    }
    if profile.id == "hyperx-cloud3-wireless"
        && raw.len() >= 5
        && raw[2] == 0
        && raw[3] == 0
        && raw[4] == 0
    {
        reject!("电量不可用（66 89 零帧）");
    }
    if profile.id == "hyperx-cloud2-wireless"
        && raw.len() >= 8
        && raw[5] == 0
        && raw[6] == 0
        && raw[7] == 0
    {
        reject!("电量不可用（mV/电量全零帧）");
    }
    if profile.id == "mchose-a7-v3" || profile.id == "mchose-v2-protocol" {
        special!(parse_mchose_4d_mouse(raw));
    }
    if profile.id == "mchose-inverted-ff01" {
        return match parse_mchose_inverted_decoded(raw) {
            Ok((level, charging)) => (Some(i64::from(level)), charging),
            Err(reason) => {
                diag::parse_reject(&profile.id, reason);
                (None, wired)
            }
        };
    }
    if profile.id == "asus-rog-cetra" {
        if raw.len() < 9 || raw[0] != 0xCC {
            reject!(format!(
                "长度/标记不符（收到 {} 字节，期望 0xCC 开头且至少 9 字节）",
                raw.len()
            ));
        }
        if (raw[1] == 0xFF && raw[2] == 0xAA)
            || (raw[1] == 0x12 && raw[2] == 0x07 && raw[5] == 0xFF && raw[6] == 0xAA)
        {
            reject!("耳机离线/休眠（FF AA NAK）");
        }
        if raw[1] != 0x12 || raw[2] != 0x07 {
            reject!(format!(
                "标记不符（期望 CC 12 07，实际 CC {:02X} {:02X}）",
                raw[1], raw[2]
            ));
        }
        let Some(level) = [raw[6], raw[7]]
            .into_iter()
            .filter(|value| (1..=100).contains(value))
            .min()
        else {
            reject!("左右耳电量均无有效值（0 或越界）");
        };
        return (Some(i64::from(level)), false);
    }
    if profile.id == "steelseries-rival3-wireless" {
        let raw = strip_report_zero(raw);
        if raw.len() < 3 {
            reject!(format!("长度不足（收到 {} 字节，需要至少 3 字节）", raw.len()));
        }
        if raw[0] > 100 || raw[1] == 0xFF {
            reject!("鼠标离线（电量越界或应答 40 FF）");
        }
        if raw[0] == 0 || raw[1] != 0 {
            reject!("帧格式不符（电量 0 或 [1] 非 0）");
        }
        return (Some(i64::from(raw[0])), raw[2] != 0);
    }
    if profile.id == "steelseries-rival650-wireless" {
        let raw = strip_report_zero(raw);
        if raw.len() < 3 {
            reject!(format!("长度不足（收到 {} 字节，需要至少 3 字节）", raw.len()));
        }
        if raw[0] == 0 || raw[0] > 100 || (raw[0] == 0x40 && raw[1] == 0xFF) {
            reject!("鼠标离线（电量 0、[0]>100 或 40 FF）");
        }
        return (Some(i64::from(raw[0])), raw[2] != 0);
    }
    if raw.len() < response.min_length {
        reject!(format!(
            "长度不符（收到 {} 字节，最小 {}）",
            raw.len(),
            response.min_length
        ));
    }
    if let Some(length) = response.exact_length
        && raw.len() != length
    {
        reject!(format!(
            "长度不符（收到 {} 字节，要求恰好 {}）",
            raw.len(),
            length
        ));
    }
    if profile.id == "rongyuan-keyboard"
        && (raw.len() < 10 || raw[1] & 0xFE != 0 || raw[9] & 0x01 != 0)
    {
        reject!("标记不符（容源 F7 回包 [1]&0xFE 或 [9]&0x01 非 0）");
    }
    if let Some((offset, expected)) = response
        .markers
        .iter()
        .find(|(offset, byte)| raw.get(usize::from(*offset)) != Some(byte))
    {
        let actual = raw
            .get(usize::from(*offset))
            .map(|value| format!("0x{value:02X}"))
            .unwrap_or_else(|| "缺失".to_string());
        reject!(format!(
            "标记不符（偏移 {offset} 期望 0x{expected:02X}，实际 {actual}）"
        ));
    }
    if profile.id == "atk-a87-pro" && raw.get(4) == Some(&0) && raw.get(5) == Some(&0) {
        reject!("状态/标记不符（atk-a87-pro 状态字节全 0）");
    }
    // 「或」型白名单：给了就要求至少一组全中（组内仍是 AND）。
    // 用于「report 1 或 report 4」（八位堂 Pro 3）和型号 ID 白名单（飞智）。
    if !response.any_markers.is_empty()
        && !response.any_markers.iter().any(|group| {
            group
                .iter()
                .all(|(offset, byte)| raw.get(usize::from(*offset)) == Some(byte))
        })
    {
        reject!("标记不符（any_markers 任意一组白名单均未命中）");
    }
    if profile.id == "hyperx-cloud-alpha-wireless" && !raw.starts_with(&[0x21, 0xBB, 0x0B]) {
        reject!("标记不符（缺少 21 BB 0B 帧头）");
    }
    if let Some(offset) = response.status.offset.map(|offset| offset as usize) {
        let Some(byte) = raw.get(offset) else {
            reject!(format!(
                "长度不足（状态字节偏移 {offset} 越界，收到 {} 字节）",
                raw.len()
            ));
        };
        // A status byte outside ok_values invalidates this sample.
        if !response
            .status
            .ok_values
            .iter()
            .any(|value| *value as i64 == i64::from(*byte))
        {
            let allowed = response
                .status
                .ok_values
                .iter()
                .map(|value| format!("0x{value:02X}"))
                .collect::<Vec<_>>()
                .join("/");
            reject!(format!(
                "状态不符（偏移 {offset} 值 0x{byte:02X}，允许 {allowed}）"
            ));
        }
    }

    if profile.id == "zowie-dw" {
        if raw.get(1) == Some(&0xE6) {
            reject!("状态不符（zowie-dw 收到 0xE6 错误帧）");
        }
        let mv = i64::from(u16::from_be_bytes([raw[1], raw[2]])) * 10;
        // Interpolate the LED thresholds; they are estimates, not direct percentages.
        let anchors: [(i64, i64); 7] = [
            (4250, 100),
            (4200, 100),
            (4000, 75),
            (3890, 50),
            (3760, 25),
            (3680, 10),
            (3500, 0),
        ];
        let mut level = if mv > 4250 {
            Some(100)
        } else if mv > 0 && mv < 3500 {
            Some(0)
        } else {
            None
        };
        for pair in anchors.windows(2) {
            let [(high_mv, high_level), (low_mv, low_level)] = pair else {
                continue;
            };
            if (*low_mv..=*high_mv).contains(&mv) {
                let fraction = (mv - low_mv) as f64 / (high_mv - low_mv) as f64;
                level = Some(
                    (*low_level as f64 + fraction * (high_level - low_level) as f64).round() as i64,
                );
                break;
            }
        }
        if level.is_none() {
            diag::parse_reject(&profile.id, "电量越界/无法换算（zowie-dw 电压值）");
        }
        return (level, mv >= 4250);
    }

    if profile.id == "gamesir-g7-pro" {
        if raw.len() != 64 || raw[0] != 0x12 || !raw[1..5].iter().any(|byte| *byte != 0) {
            reject!(format!(
                "长度/标记不符（收到 {} 字节，期望 64 且 0x12 开头）",
                raw.len()
            ));
        }
        let level = raw[36];
        if !(1..=100).contains(&level) {
            diag::parse_reject(&profile.id, &format!("电量越界（{level}，允许 1..=100）"));
        }
        return (
            (1..=100).contains(&level).then_some(i64::from(level)),
            (1..=100).contains(&level) && raw[35] == 1,
        );
    }
    if profile.id == "gamesir-nova" {
        let r = strip_report_zero(raw);
        if r.len() < 19 || r[0] != 0x01 || r[2..7].iter().all(|&b| b == 0) {
            diag::parse_reject(
                &profile.id,
                "长度/标记不符（需 ≥19 字节、[0]=0x01 且接收器地址非全零）",
            );
            return (None, wired);
        }
        let level = r[18];
        return match level {
            0xFF => {
                diag::parse_reject(&profile.id, "状态/电量不可用（0xFF）");
                (None, true)
            }
            value @ 0..=100 => (Some(i64::from(value)), false),
            value => {
                diag::parse_reject(&profile.id, &format!("电量越界（{value}，允许 0..=100）"));
                (None, false)
            }
        };
    }

    if profile.id == "mchose-qhw-0900-keyboard" {
        return match parse_mchose_0x0900(raw) {
            Some((_, charge, level)) => (Some(i64::from(level)), charge == 1),
            None => {
                diag::parse_reject(
                    &profile.id,
                    "0x0900 回包无效（校验/长度/VID/电量不符或设备休眠）",
                );
                (None, false)
            }
        };
    }

    if profile.id == "betop-t9-passive" {
        // The last byte is a link flag, not a battery level.
        let (Some(&status), Some(&link)) = (raw.get(1), raw.get(23)) else {
            reject!("长度不足（缺少状态/链路字节）");
        };
        let level = if matches!(link, 0x10 | 0x50) {
            None
        } else {
            // 0 档是接收器/手柄未就绪（上游 Betop 带宽表 1..4 分别 50/80/100/100），
            // 不能当成在线的 0%。
            match status & 7 {
                1 => Some(50),
                2 => Some(80),
                3 | 4 => Some(100),
                _ => None,
            }
        };
        if level.is_none() {
            diag::parse_reject(
                &profile.id,
                &format!("状态/链路标志不可用（status=0x{status:02X} link=0x{link:02X}）"),
            );
        }
        return (level, false);
    }

    if profile.id.starts_with("steelseries-") {
        let raw = raw.strip_prefix(&[0]).unwrap_or(raw);
        let Some((&echo, payload)) = raw.split_first() else {
            reject!("长度不足（缺少回显字节）");
        };
        if profile.id == "steelseries-aerox-wireless" {
            if echo != 0xD2 {
                reject!(format!("标记不符（回显 0x{echo:02X}，期望 0xD2）"));
            }
            let byte = payload.first().copied().unwrap_or(0);
            let raw_level = byte & 0x7f;
            let charging = byte & 0x80 != 0;
            let level = match raw_level {
                0 => None,
                1..=21 => Some(i64::from(raw_level - 1) * 5),
                22..=100 => Some(i64::from(raw_level)),
                _ => None,
            };
            if level.is_none() {
                diag::parse_reject(&profile.id, &format!("电量越界（原始值 {raw_level}）"));
            }
            return (level, charging);
        }
        if echo != 0xB0 {
            reject!(format!("标记不符（回显 0x{echo:02X}，期望 0xB0）"));
        }
        if profile.id == "steelseries-nova3-wireless" {
            let (Some(&link), Some(&level), Some(&charge)) =
                (payload.first(), payload.get(2), payload.get(3))
            else {
                reject!("长度不足（缺少链路/电量/充电字段）");
            };
            if link == 0x02 || level > 100 {
                diag::parse_reject(
                    &profile.id,
                    &format!("状态/电量不符（link=0x{link:02X} level={level}）"),
                );
            }
            return (
                (link != 0x02 && level <= 100).then_some(i64::from(level)),
                link != 0x02 && charge == 1,
            );
        }
        if profile.id == "steelseries-gamebuds" {
            let level = [
                (payload.get(2), payload.get(4)),
                (payload.get(3), payload.get(5)),
            ]
            .into_iter()
            .filter_map(|(state, level)| {
                (*state? == 3)
                    .then_some(*level?)
                    .filter(|level| *level <= 100)
            })
            .min();
            if level.is_none() {
                diag::parse_reject(&profile.id, "状态/长度不符（未找到在线耳机电量字段）");
            }
            return (level.map(i64::from), false);
        }
    }

    if STINGER_PROFILES.contains(&profile.id.as_str()) {
        if raw.len() < 13 || raw[0] != 0xFF || raw[1] != 0x12 || raw[2] != 0x05 {
            reject!(format!(
                "长度/标记不符（收到 {} 字节，期望 FF 12 05 开头）",
                raw.len()
            ));
        }
        let mv = i64::from(u16::from_le_bytes([raw[11], raw[12]]));
        return match raw[9] {
            0x06 => (Some(100), false),
            state @ (0x03 | 0x05) => {
                let charging = state == 0x05;
                (Some(stinger_percent(mv, charging)), charging)
            }
            state => {
                diag::parse_reject(&profile.id, &format!("状态不符（raw[9]=0x{state:02X}）"));
                (None, wired)
            }
        };
    }

    if CLOUD_FLIGHT_PROFILES.contains(&profile.id.as_str()) {
        if !matches!(raw.len(), 15 | 20) {
            reject!(format!(
                "长度不符（收到 {} 字节，期望 15 或 20）",
                raw.len()
            ));
        }
        let mv = u16::from_be_bytes([raw[3], raw[4]]);
        if mv < 3000 {
            diag::parse_reject(
                &profile.id,
                &format!("电压过低（{mv} mV，无活电池）"),
            );
            return (None, false);
        }
        return match mv {
            0x100C.. => (None, true),
            mv => {
                let v = f64::from(mv);
                // HeadsetControl's discharge calibration, evaluated in Horner form.
                let percent = match mv {
                    ..=3648 => v / 800.0,
                    3976.. => 100.0,
                    _ => {
                        (((2.547505e-8 * v - 3.900299e-4) * v + 2.238321) * v - 5706.256) * v
                            + 5_452_299.0
                    }
                };
                (Some(percent.round().clamp(0.0, 100.0) as i64), false)
            }
        };
    }

    let level_rule = &response.level;
    let Some(level_offset) = level_offset_override.or_else(|| {
        resolve_offset(raw, level_rule.anchor.as_ref(), level_rule.offset as usize)
    }) else {
        reject!(format!(
            "长度/锚点不足（电量字段 offset {} 或锚点未找到，收到 {} 字节）",
            level_rule.offset,
            raw.len()
        ));
    };
    let level = parse_level(
        raw,
        level_offset,
        matches!(level_rule.encoding, LevelEncoding::U16Le),
        level_rule.min as i64,
        level_rule.max as i64,
        level_rule.scale,
        level_rule.add,
        level_rule.mask,
    );
    let Some(mut level) = level else {
        let reason = parse_level_reject_reason(
            raw,
            level_offset,
            matches!(level_rule.encoding, LevelEncoding::U16Le),
            level_rule.min as i64,
            level_rule.max as i64,
            level_rule.mask,
        );
        reject!(reason);
    };
    if profile.id == "mchose-a7-compatible" && (1..=10).contains(&level) {
        level *= 10;
    }

    let charging_rule = &response.charging;
    // 充电位带锚点时，锚点定位不到说明这不是本协议的帧，直接判无效。
    let charging_offset = match charging_rule.offset {
        Some(offset) => match resolve_offset(raw, charging_rule.anchor.as_ref(), offset as usize) {
            Some(resolved) => Some(resolved),
            None => reject!(format!(
                "长度/锚点不足（充电字段 offset {offset} 或锚点未找到，收到 {} 字节）",
                raw.len()
            )),
        },
        None => None,
    };
    let charging = is_charging(
        raw,
        charging_offset,
        charging_rule.nonzero,
        charging_rule.when_charging.map(|value| value as i64),
        &charging_rule.when_charging_any,
        charging_rule.mask,
        wired,
    );
    (Some(level), charging)
}

/// 解析有效偏移：有锚点就先在回包里定位 `pattern` 再加相对偏移，否则用静态偏移。
///
/// 锚点定位不到返回 `None`——回包里没有这个标记说明不是本协议的帧，
/// 配合 `read_matching` 会继续读下一帧。
fn resolve_offset(raw: &[u8], anchor: Option<&Anchor>, fallback: usize) -> Option<usize> {
    match anchor {
        None => Some(fallback),
        Some(anchor) => {
            let width = anchor.pattern.len();
            if width == 0 || width > raw.len() {
                return None;
            }
            let at = raw
                .windows(width)
                .position(|window| window == anchor.pattern)?;
            Some(at + usize::from(anchor.offset))
        }
    }
}

/// Sample without feeding a previous report's charging bit back into the wired-PID hint.
fn collect_samples(
    attempts: usize,
    stable: usize,
    wired_by_pid: bool,
    mut read: impl FnMut(bool) -> (Option<i64>, bool),
) -> (Vec<i64>, bool) {
    let mut samples = Vec::with_capacity(attempts);
    let mut charging = wired_by_pid;
    for _ in 0..attempts {
        let (level, current_charging) = read(wired_by_pid);
        let Some(level) = level else {
            // A full-timeout no-reply means the device is asleep/receiver silent;
            // retrying would only multiply the wait by `attempts` on every refresh.
            break;
        };
        charging = current_charging;
        samples.push(level);
        if samples.len() >= stable {
            let tail = &samples[samples.len() - stable..];
            if tail.iter().all(|value| *value == tail[0]) {
                break;
            }
        }
    }
    (samples, charging)
}

fn matches_instance(device: &HidDevice, instance: &str) -> bool {
    instance.is_empty() || device.instance == instance
}

/// 实例匹配：接收器按绑定实例严格匹配；有线 PID 的实例路径与接收器不同，
/// 同一 VID 下出现该有线 PID 的接口时允许命中。
fn wired_identity(dev: &DeviceSpec) -> (&str, &str) {
    let vid = dev.wired_vid.trim();
    (
        if vid.is_empty() { dev.vid.trim() } else { vid },
        dev.wired_pid.trim(),
    )
}

fn matches_instance_for(device: &HidDevice, dev: &DeviceSpec) -> bool {
    let (wired_vid, wired) = wired_identity(dev);
    (!wired.is_empty()
        && device.vid.eq_ignore_ascii_case(wired_vid)
        && device.pid.eq_ignore_ascii_case(wired))
        || matches_instance(device, &dev.instance)
}

fn is_bluetooth_instance(id: &str) -> bool {
    id.starts_with("bthenum\\")
        || id.starts_with("bthle\\")
        || id.starts_with("bth\\")
        || id.starts_with("bthhfenum\\")
        || id.starts_with("bluetooth\\")
}

fn is_usb_instance(id: &str) -> bool {
    id.starts_with("usb\\") || id.starts_with("hid\\")
}

#[derive(Debug, Clone)]
struct PnpEntry {
    id: String,
    name: String,
    /// 蓝牙归属：自身是蓝牙节点，或父设备是蓝牙节点（Windows 蓝牙 HID 子节点常为 HID\...）。
    bluetooth: bool,
    /// 父设备实例路径（`DEVPKEY_Device_Parent`，小写）；复合设备各 MI 接口可沿它归到同一物理设备。
    parent: String,
}

fn pnp_entries() -> Vec<PnpEntry> {
    static CACHE: OnceLock<Mutex<Option<(Instant, Vec<PnpEntry>)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = cache.lock() else {
        return Vec::new();
    };
    if let Some((at, list)) = guard.as_ref()
        && at.elapsed() < Duration::from_millis(250)
    {
        return list.clone();
    }
    let list = enumerate_pnp_devices();
    *guard = Some((Instant::now(), list.clone()));
    list
}

/// 枚举当前在位的 PnP 设备（实例路径小写 + 友好名/设备描述小写），短暂缓存避免同一次刷新重复枚举。
pub fn pnp_devices() -> Vec<(String, String)> {
    pnp_entries()
        .into_iter()
        .map(|entry| (entry.id, entry.name))
        .collect()
}

/// HID 接口路径对应的 PnP 实例 id（`hid\vid_...\...`，小写）。
fn hid_pnp_instance_id(path: &str) -> Option<String> {
    let mut parts = path.split('#');
    let root = parts.next()?;
    let device = parts.next()?;
    let instance = parts.next()?;
    if !root.to_ascii_lowercase().ends_with("hid") || device.is_empty() || instance.is_empty() {
        return None;
    }
    Some(format!("hid\\{device}\\{instance}").to_ascii_lowercase())
}

fn pnp_parent_of(id: &str) -> Option<String> {
    pnp_entries()
        .into_iter()
        .find(|entry| entry.id.eq_ignore_ascii_case(id))
        .map(|entry| entry.parent)
        .filter(|parent| !parent.is_empty())
}

/// 同一物理设备的稳定键：HID 集合沿父链上溯到 USB 复合设备节点，
/// 复合设备拆出的多个接口（MI_00/MI_01）共用一个键，两颗同型号接收器仍可区分。
fn physical_device_key(path: &str) -> Option<String> {
    let node = hid_pnp_instance_id(path)?;
    let parent = pnp_parent_of(&node)?;
    if parent.starts_with("usb\\")
        && parent
            .split_once('\\')
            .is_some_and(|(_, rest)| rest.contains("&mi_"))
        && let Some(root) = pnp_parent_of(&parent)
    {
        return Some(root);
    }
    Some(parent)
}

fn device_parent_id(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> Option<String> {
    let mut property_type = DEVPROPTYPE(0);
    let mut buffer = [0u8; 1024];
    let mut required = 0u32;
    // SAFETY: `set`/`data` 来自当前枚举，buffer 与 out 参数均有效。
    if unsafe {
        SetupDiGetDevicePropertyW(
            set,
            data,
            &DEVPKEY_Device_Parent,
            &mut property_type,
            Some(&mut buffer),
            Some(&mut required),
            0,
        )
    }
    .is_err()
    {
        return None;
    }
    let byte_len = (required as usize).min(buffer.len());
    let mut units = Vec::with_capacity(byte_len / 2);
    for chunk in buffer[..byte_len].as_chunks::<2>().0 {
        let code = u16::from_le_bytes(*chunk);
        if code == 0 {
            break;
        }
        units.push(code);
    }
    (!units.is_empty()).then(|| String::from_utf16_lossy(&units).to_ascii_lowercase())
}

fn enumerate_pnp_devices() -> Vec<PnpEntry> {
    let mut out = Vec::new();
    // SAFETY: class/enumerator are documented optional (NULL); present+all classes is valid.
    let set = unsafe {
        SetupDiGetClassDevsW(
            None,
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        )
    };
    let Ok(set) = set else {
        return out;
    };
    let mut index = 0u32;
    loop {
        let mut data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `set` is live and `data` is an initialized out-parameter.
        if unsafe { SetupDiEnumDeviceInfo(set, index, &mut data) }.is_err() {
            break;
        }
        index += 1;
        let mut id_buf = [0u16; 512];
        // SAFETY: `data` comes from the enumeration; buffer is valid.
        if unsafe { SetupDiGetDeviceInstanceIdW(set, &data, Some(&mut id_buf), None) }.is_err() {
            continue;
        }
        let end = id_buf.iter().position(|&c| c == 0).unwrap_or(id_buf.len());
        let id = String::from_utf16_lossy(&id_buf[..end]).to_ascii_lowercase();
        let mut name = String::new();
        for prop in [SPDRP_FRIENDLYNAME, SPDRP_DEVICEDESC] {
            let mut bytes = [0u8; 512];
            let mut required = 0u32;
            // SAFETY: `data` is live; buffer/out-size are valid.
            if unsafe {
                SetupDiGetDeviceRegistryPropertyW(
                    set,
                    &data,
                    prop,
                    None,
                    Some(&mut bytes),
                    Some(&mut required),
                )
            }
            .is_ok()
            {
                let byte_len = (required as usize).min(bytes.len());
                let mut units = Vec::with_capacity(byte_len / 2);
                for chunk in bytes[..byte_len].as_chunks::<2>().0 {
                    let code = u16::from_le_bytes(*chunk);
                    if code == 0 {
                        break;
                    }
                    units.push(code);
                }
                if !units.is_empty() {
                    name = String::from_utf16_lossy(&units);
                    break;
                }
            }
        }
        let parent = device_parent_id(set, &data).unwrap_or_default();
        let bluetooth = is_bluetooth_instance(&id) || is_bluetooth_instance(&parent);
        out.push(PnpEntry {
            id,
            name,
            bluetooth,
            parent,
        });
    }
    // SAFETY: `set` came from SetupDiGetClassDevsW and is released exactly once.
    let _ = unsafe { SetupDiDestroyDeviceInfoList(set) };
    out
}

fn usb_instance_has(id: &str, vid: &str, pid: &str) -> bool {
    is_usb_instance(id)
        && !is_bluetooth_instance(id)
        && id.contains(&format!(
            "vid_{}&pid_{}",
            vid.to_ascii_lowercase(),
            pid.to_ascii_lowercase()
        ))
}

fn usb_entry_has(entry: &PnpEntry, vid: &str, pid: &str) -> bool {
    !entry.bluetooth && usb_instance_has(&entry.id, vid, pid)
}

fn usb_entry_has_vendor(entry: &PnpEntry, vid: &str) -> bool {
    let needle = format!("vid_{}&", vid.to_ascii_lowercase());
    !entry.bluetooth && is_usb_instance(&entry.id) && entry.id.contains(&needle)
}

/// 当前在位的 PnP/USB 设备中是否存在指定 VID:PID（不含蓝牙节点及其 HID 子节点）。
pub fn present_usb_device(vid: &str, pid: &str) -> bool {
    pnp_entries()
        .iter()
        .any(|entry| usb_entry_has(entry, vid, pid))
}

/// 当前在位的 USB/HID 设备中是否存在指定厂商 VID（不限 PID）。
pub fn present_usb_vendor(vid: &str) -> bool {
    pnp_entries()
        .iter()
        .any(|entry| usb_entry_has_vendor(entry, vid))
}

/// 当前在位的蓝牙节点中是否有名称包含任一关键词的设备。
pub fn present_bluetooth_name_contains(needles: &[&str]) -> bool {
    pnp_entries().iter().any(|entry| {
        (entry.bluetooth || is_bluetooth_instance(&entry.id))
            && needles.iter().any(|needle| {
                !needle.is_empty()
                    && entry
                        .name
                        .to_ascii_lowercase()
                        .contains(&needle.to_ascii_lowercase())
            })
    })
}

/// 当前是否插着有线 USB（`wired_vid`/`wired_pid` 或 `wired_match` 命中在位设备）。
pub fn wired_connected(dev: &DeviceSpec) -> bool {
    let explicit_vid = dev.wired_vid.trim();
    let vid = if explicit_vid.is_empty() {
        dev.vid.trim()
    } else {
        explicit_vid
    };
    let pid = dev.wired_pid.trim();
    // 配置了 wired_vid 但没写 wired_pid 时，按整个 VID 匹配。
    let has_identity = !vid.is_empty() && (!pid.is_empty() || !explicit_vid.is_empty());
    if has_identity {
        if !pid.is_empty()
            && list_interfaces(0, true, false).into_iter().any(|interface| {
                !interface.dev.is_bluetooth
                    && interface.dev.vid.eq_ignore_ascii_case(vid)
                    && interface.dev.pid.eq_ignore_ascii_case(pid)
            })
        {
            return true;
        }
        let devices = pnp_entries();
        if pid.is_empty() {
            if present_usb_vendor(vid) {
                return true;
            }
        } else if devices
            .iter()
            .any(|entry| usb_entry_has(entry, vid, pid))
        {
            return true;
        }
    }
    let needle = dev.wired_match.trim();
    if !needle.is_empty() {
        let needle = needle.to_ascii_lowercase();
        if pnp_entries().iter().any(|entry| {
            !entry.bluetooth
                && is_usb_instance(&entry.id)
                && (entry.name.to_ascii_lowercase().contains(&needle)
                    || entry.id.contains(&needle))
        }) {
            return true;
        }
    }
    false
}

fn matches_profile_pid(device: &HidDevice, profile: &Profile) -> bool {
    // New filtered protocols never widen a read to another product of the vendor.
    !profile.request.read_matching
        || profile.known_ids.iter().any(|id| {
            device.vid.eq_ignore_ascii_case(&id.vid)
                && (device.pid.eq_ignore_ascii_case(&id.pid)
                    || (!id.wired_pid.is_empty() && device.pid.eq_ignore_ascii_case(&id.wired_pid)))
        })
}

/// 协议自身的回包约束能否证明「0」是真实读数而不是空帧/全零。
///
/// read_matching 协议靠解析规则自己拦截休眠；没有 markers / any_markers /
/// status / checksum 且 level.min 允许 0 的协议无法区分，只能按未就绪处理。
fn validates_zero(profile: &Profile) -> bool {
    let response = &profile.response;
    !response.markers.is_empty()
        || !response.any_markers.is_empty()
        || response.status.offset.is_some()
        || response.checksum.is_some()
        || response.level.min > 0
}

/// read_matching 采到样本后的结果判定：非 0 样本优先，全 0 只在协议可校验时算 0%。
fn matching_result(
    profile: &Profile,
    samples: &[i64],
    charging: bool,
    pick: Pick,
) -> ReadResult {
    let nonzero: Vec<i64> = samples
        .iter()
        .copied()
        .filter(|value| *value > 0)
        .collect();
    if !nonzero.is_empty() {
        return ReadResult {
            state: BatteryState::Ok,
            level: Some(pick_level(&nonzero, pick).clamp(0, 100) as u8),
            charging,
        };
    }
    if samples.contains(&LEVEL_UNKNOWN_CHARGING) {
        return ReadResult {
            state: BatteryState::Ok,
            level: None,
            charging: true,
        };
    }
    if validates_zero(profile) {
        ReadResult {
            state: BatteryState::Ok,
            level: Some(0),
            charging,
        }
    } else {
        ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging,
        }
    }
}

/// 2.4G 唤醒瞬间首帧可能被丢（上游 SONiX 同款做法），无回包时立即再问一次。
fn retries_silent(profile: &Profile) -> bool {
    matches!(profile.id.as_str(), "sonix-keyboard" | "eweadn-x87")
}

/// Try every candidate interface in order; the first one that answers wins.
///
/// `None` means the candidate list was empty (`found` stays false).
fn try_interfaces(
    candidates: &[&Interface],
    profile: &Profile,
    payload: &[u8],
    wired_pid: &str,
) -> Option<ReadResult> {
    if candidates.is_empty() {
        return None;
    }
    let attempts = (profile.sampling.attempts as usize).max(1);
    let stable = (profile.sampling.stable_count as usize).max(1);
    let pick = profile.sampling.pick;
    let retry_silent = retries_silent(profile);

    for interface in candidates {
        if CLOUD_FLIGHT_PROFILES.contains(&profile.id.as_str()) {
            if interface.in_len == 20
                && interface.out_len == 20
                && let Some(result) =
                    cloud_flight_result(sample(interface, false, profile, payload))
            {
                return Some(result);
            }
            continue;
        }
        // An interface whose PID is the wired PID is charging by definition.
        let wired_by_pid = !wired_pid.is_empty() && interface.dev.pid == wired_pid;
        let (samples, charging) = collect_samples(attempts, stable, wired_by_pid, |wired| {
            let first = sample(interface, wired, profile, payload);
            if retry_silent && first.0.is_none() {
                sample(interface, wired, profile, payload)
            } else {
                first
            }
        });
        let result = if profile.request.read_matching && !samples.is_empty() {
            Some(matching_result(profile, &samples, charging, pick))
        } else {
            summarize(&samples, charging, pick)
        };
        if let Some(result) = result {
            debug_log(&format!(
                "iface answer {} samples {:?} -> {}",
                interface.dev.path,
                samples,
                result.level.unwrap_or(255)
            ));
            return Some(result);
        }
        debug_log(&format!(
            "iface no-answer {} samples {:?}",
            interface.dev.path, samples
        ));
        // No usable sample (write rejected / no reply): try the next interface.
    }

    // Interfaces matched but none answered: the device is asleep, not absent.
    Some(ReadResult {
        state: BatteryState::Sleep,
        level: None,
        charging: false,
    })
}

/// DW has separate command and reply collections: listen before writing the query.
fn read_zowie_dw(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut command = None;
    let mut reply = None;
    for interface in list_interfaces(0xFF00, true, false) {
        if interface.dev.vid != dev.vid || !matches_instance_for(&interface.dev, dev) {
            continue;
        }
        if command.is_none() && interface.dev.usage_page == 0xFF03 && interface.out_len == 16 {
            command = Some(interface.dev.path.clone());
        }
        if reply.is_none() && interface.dev.usage_page == 0xFF04 && interface.in_len == 16 {
            reply = Some(interface.dev.path.clone());
        }
        if command.is_some() && reply.is_some() {
            break;
        }
    }
    let command = command?;
    let reply = reply?;
    let input = open_path_with(&reply, Access::Read, true)?;
    if !write_bounded(&command, &profile.request.payload, Access::Write, 1000) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut buffer = vec![0u8; 16];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let read = io_once(
            input.raw(),
            IoOp::Read(&mut buffer),
            remaining.as_millis() as u32,
        );
        if read.leaked {
            return None;
        }
        let count = read.transferred? as usize;
        let count = count.min(buffer.len());
        let (level, charging) = parse_report(profile, &buffer[..count], false);
        if let Some(level) = level {
            return Some(ReadResult {
                state: BatteryState::Ok,
                level: Some(level.clamp(0, 100) as u8),
                charging,
            });
        }
    }
}

#[repr(C)]
struct LastInputInfo {
    cb_size: u32,
    dw_time: u32,
}

// SAFETY: both functions are plain Win32 exports linked from user32/kernel32.
#[link(name = "user32")]
unsafe extern "system" {
    fn GetLastInputInfo(plii: *mut LastInputInfo) -> i32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTickCount() -> u32;
}

fn system_idle_ms() -> u64 {
    let mut info = LastInputInfo {
        cb_size: size_of::<LastInputInfo>() as u32,
        dw_time: 0,
    };
    // SAFETY: `info` is a valid out-parameter with cbSize filled in.
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return 0;
    }
    // SAFETY: GetTickCount has no preconditions.
    u64::from(unsafe { GetTickCount() }.wrapping_sub(info.dw_time))
}

fn evision_frame(arg: u8, inverted: bool) -> Vec<u8> {
    let mut frame = vec![0u8; 64];
    frame[0] = 0x04;
    frame[3] = 0x1A;
    frame[4] = arg;
    let sum: u16 = frame[3..]
        .iter()
        .fold(0u16, |acc, byte| acc.wrapping_add(u16::from(*byte)));
    let checksum = if inverted { !sum } else { sum };
    frame[1] = checksum as u8;
    frame[2] = (checksum >> 8) as u8;
    frame
}

fn evision_needs_slow(profile: &Profile, product: &str, vid: &str, pid: &str) -> bool {
    let folded = product.trim().to_lowercase().replace(' ', "");
    if folded.contains("rainy") || folded.contains("wave75") || folded.contains("wob") {
        return true;
    }
    if profile.id == "vgn-v98-kb" {
        return false;
    }
    if profile.id == "rainy75-keyboard" {
        return true;
    }
    if !vid.eq_ignore_ascii_case("320F")
        || !(pid.eq_ignore_ascii_case("5088") || pid.eq_ignore_ascii_case("5055"))
    {
        return false;
    }
    let upper = product.trim().to_uppercase();
    !(upper.contains("V98")
        || upper.contains("VXE")
        || upper.contains("VGN")
        || upper.contains("ATK"))
}

// ---- Evision 慢协议（ferloom evision.rs）：雨75 / Wave75 / 通用 "Wireless Gaming Keyboard" ----

const EVISION_SLOW_SEQ: u16 = 0x0020;
const EVISION_SLOW_TIMEOUT: Duration = Duration::from_secs(20);
const EVISION_SLOW_RESEND: Duration = Duration::from_millis(1_500);
const EVISION_SLOW_READ_MS: u64 = 200;
const EVISION_SLOW_IDLE_MS: u64 = 500;
const EVISION_SLOW_REFRESH: Duration = Duration::from_secs(10 * 60);
const EVISION_SLOW_CHARGING_RETRY: Duration = Duration::from_secs(2 * 60);
const EVISION_SLOW_MISS_RETRY: Duration = Duration::from_secs(2 * 60);
/// 连续失败 2 次后的退避间隔；不永久放弃，键盘开机/休眠唤醒后仍可重新读到。
const EVISION_SLOW_LONG_MISS_RETRY: Duration = Duration::from_secs(10 * 60);
const EVISION_SLOW_KEEP: Duration = Duration::from_secs(60 * 60);

fn evision_slow_frame() -> Vec<u8> {
    evision_frame(6, false)
}

/// ferloom evision.rs `parse(r, seq)` 与 LargeAkon 状态字节要求的合并：
/// 外层 None = 非本协议、接收器回显或 `[7]` 状态非 0（0xFF 休眠/错误）；
/// 内层 Some((level, charging)) 为电量/状态在范围内，None 为越界。
fn parse_evision_reply(raw: &[u8], seq: u16) -> Option<Option<(u8, bool)>> {
    let [lo, hi] = seq.to_le_bytes();
    if raw.len() < 10
        || raw[0] != 0x04
        || raw[1] != lo
        || raw[2] != hi
        || raw[3] != 0x1A
        || raw[5] != 0
        || raw[6] != 0
        || raw[7] != 0
    {
        return None;
    }
    // 接收器先把查询帧原样弹回（#1056）：电量与状态都为 0，丢弃等真应答。
    if raw[8] == 0 && raw[9] == 0 {
        return None;
    }
    Some((raw[8] <= 100 && raw[9] <= 2).then(|| (raw[8], raw[9] != 0)))
}

fn parse_rainy75_keyboard(raw: &[u8]) -> (Option<i64>, bool) {
    match parse_evision_reply(raw, EVISION_SLOW_SEQ) {
        // 慢路径电量 0 不算有效（#1034）：必须 1..=100。
        Some(Some((level, charging))) if (1..=100).contains(&level) => {
            (Some(i64::from(level)), charging)
        }
        _ => (None, false),
    }
}

// ---- SKN / Keychron QMK VIA（362D:1313 等，FF60:0061 33B，只读 0xA4） ----

const SKN_VIA_UNSUPPORTED_REASON: &str =
    "QMK/VIA 原厂固件不支持 raw HID 电量查询（0xA4 回 FF）；2.4G/有线无电量，仅蓝牙或机身 Fn+B 可见";

fn parse_skn_qmk_via(raw: &[u8]) -> (Option<i64>, bool) {
    let r = strip_report_zero(raw);
    if r.len() < 5 || r[0] != 0xA4 {
        return (None, false);
    }
    let level = r[1];
    if !(1..=100).contains(&level) {
        return (None, false);
    }
    (Some(i64::from(level)), r[4] == 1)
}

#[derive(Clone, Debug)]
struct EvisionSlowReading {
    at: Instant,
    level: u8,
    charging: bool,
}

#[derive(Default)]
struct EvisionSlowState {
    running: bool,
    last: Option<EvisionSlowReading>,
    last_attempt: Option<Instant>,
    failures: u32,
}

static EVISION_SLOW: OnceLock<Mutex<HashMap<String, EvisionSlowState>>> = OnceLock::new();

fn evision_slow_cache() -> &'static Mutex<HashMap<String, EvisionSlowState>> {
    EVISION_SLOW.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 到期判定：成功非充电 10 分钟再问；充电中 2 分钟重试；
/// 无应答 2 分钟重试，连续失败 2 次后拉长到 10 分钟退避（不永久停试）。
fn evision_slow_due(state: &EvisionSlowState, now: Instant) -> bool {
    if state.running {
        return false;
    }
    let Some(last_attempt) = state.last_attempt else {
        return true;
    };
    let wait = if state.failures >= 2 {
        EVISION_SLOW_LONG_MISS_RETRY
    } else if state.failures > 0 {
        EVISION_SLOW_MISS_RETRY
    } else if state.last.as_ref().is_some_and(|reading| reading.charging) {
        EVISION_SLOW_CHARGING_RETRY
    } else {
        EVISION_SLOW_REFRESH
    };
    now.saturating_duration_since(last_attempt) >= wait
}

/// 一轮慢协议读取：04 20 00 1A 06，20s 窗口每 1.5s 重发，每次发送前系统空闲 ≥500ms。
fn evision_slow_read(path: &str, in_len: usize, out_len: usize) -> Option<(u8, bool)> {
    let handle = open_path_with(path, Access::Write, true)?;
    let in_len = in_len.max(64);
    let out_len = out_len.max(64);
    drain_handle(&handle, in_len, 4);
    let frame = evision_slow_frame();
    let deadline = Instant::now() + EVISION_SLOW_TIMEOUT;
    let mut sent: Option<Instant> = None;
    while Instant::now() < deadline && !read_should_abort() {
        if sent.is_none_or(|at| at.elapsed() >= EVISION_SLOW_RESEND)
            && system_idle_ms() >= EVISION_SLOW_IDLE_MS
        {
            if !handle_write_sized(&handle, &frame, out_len, 300) {
                return None;
            }
            sent = Some(Instant::now());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let read_ms = left
            .min(Duration::from_millis(EVISION_SLOW_READ_MS))
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        if let Some(raw) = handle_read(&handle, in_len, read_ms)
            && let Some(Some((level, charging))) = parse_evision_reply(&raw, EVISION_SLOW_SEQ)
            && (1..=100).contains(&level)
        {
            return Some((level, charging));
        }
    }
    None
}

/// 慢协议缓存：后台线程独立执行，不卡 refresh；成功结果保留约 1 小时，
/// 之前读到过但本次无应答时继续返回上次读数，不误写休眠。
fn evision_slow_cached(dev: &DeviceSpec, path: &str, in_len: usize, out_len: usize) -> Option<(u8, bool)> {
    let key = throttle_key(dev);
    let now = Instant::now();
    let cached;
    let spawn = {
        let mut guard = evision_slow_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = guard.entry(key.clone()).or_default();
        cached = entry
            .last
            .as_ref()
            .filter(|reading| now.saturating_duration_since(reading.at) < EVISION_SLOW_KEEP)
            .map(|reading| (reading.level, reading.charging));
        if evision_slow_due(entry, now) {
            entry.running = true;
            true
        } else {
            false
        }
    };
    if spawn {
        let owned_path = path.to_string();
        let spawn_key = key.clone();
        let spawned = thread::Builder::new()
            .name("evision-slow".to_string())
            .spawn(move || {
                let result = evision_slow_read(&owned_path, in_len, out_len);
                let mut guard = evision_slow_cache()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let entry = guard.entry(spawn_key).or_default();
                let now = Instant::now();
                entry.running = false;
                entry.last_attempt = Some(now);
                match result {
                    Some((level, charging)) => {
                        entry.last = Some(EvisionSlowReading {
                            at: now,
                            level,
                            charging,
                        });
                        entry.failures = 0;
                    }
                    None => {
                        entry.failures = entry.failures.saturating_add(1);
                    }
                }
            });
        if spawned.is_err()
            && let Ok(mut guard) = evision_slow_cache().lock()
            && let Some(entry) = guard.get_mut(&key)
        {
            entry.running = false;
        }
    }
    cached
}

fn read_evision_keyboard(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let rule = &profile.match_rule;
    let vid = dev.vid.to_ascii_uppercase();
    let pid = dev.pid.to_ascii_uppercase();
    let wired_pid = dev.wired_pid.to_ascii_uppercase();
    let want_bluetooth = link_filter(&dev.link);
    let floor = if rule.usage_page >= 0xFF00 && !rule.ignore_usage_page {
        0xFF00
    } else {
        0
    };
    let targets: Vec<Interface> = list_interfaces(floor, true, true)
        .into_iter()
        .filter(|interface| interface_ok(interface, &vid, rule, want_bluetooth))
        .filter(|interface| matches_instance_for(&interface.dev, dev))
        .filter(|interface| matches_profile_pid(&interface.dev, profile))
        .filter(|interface| profile_interface_ok(profile, interface))
        .collect();
    let mut ordered: Vec<&Interface> = Vec::new();
    if !pid.is_empty() || !wired_pid.is_empty() {
        for interface in targets.iter().filter(|interface| {
            interface.dev.pid == pid
                || (!wired_pid.is_empty() && interface.dev.pid == wired_pid)
        }) {
            ordered.push(interface);
        }
    }
    for interface in &targets {
        if !ordered
            .iter()
            .any(|existing| existing.dev.path == interface.dev.path)
        {
            ordered.push(interface);
        }
    }
    for interface in ordered.into_iter().take(2) {
        let slow = evision_needs_slow(
            profile,
            &interface.dev.product,
            &interface.dev.vid,
            &interface.dev.pid,
        );
        if slow {
            let in_len = usize::from(interface.in_len).max(64);
            let out_len = usize::from(interface.out_len).max(64);
            return evision_slow_cached(dev, &interface.dev.path, in_len, out_len)
                .map(|(level, charging)| ok_reading(level, charging));
        }
        for (arg, inverted) in [(0u8, true), (6u8, false)] {
            let frame = evision_frame(arg, inverted);
            if let Some(raw) = query_matching(
                &interface.dev.path,
                &frame,
                64,
                64,
                1_200,
                Some(profile),
                WriteMode::WriteFile,
            ) {
                let (level, charging) = parse_report(profile, &raw, false);
                if let Some(level) = level {
                    return Some(ReadResult {
                        state: BatteryState::Ok,
                        level: Some(level.clamp(0, 100) as u8),
                        charging,
                    });
                }
            }
        }
    }
    None
}

const HERO_REPORT_LEN: usize = 20;
const HERO_PACKET_LEN: usize = 63;
const HERO_FRAGMENT_PAYLOAD: usize = 14;

fn hero_command(command: u8, param: u8, length: u8) -> [u8; 64] {
    let mut packet = [0u8; 64];
    packet[0] = 0x09;
    packet[1] = command;
    packet[2] = param;
    packet[4] = 1;
    packet[6] = length;
    let sum: u8 = packet[..HERO_PACKET_LEN]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    packet[HERO_PACKET_LEN] = 255u8.wrapping_sub(sum);
    packet
}

fn hero_wire_packet(total: u8, index: u8, payload: &[u8], sync: u8) -> [u8; HERO_REPORT_LEN] {
    let mut packet = [0u8; HERO_REPORT_LEN];
    packet[0] = 0x09;
    packet[1] = 0x66;
    packet[2] = total | ((sync & 4) << 5);
    packet[3] = index | ((sync & 2) << 6);
    packet[4] = payload.len() as u8 | ((sync & 1) << 7);
    packet[5..5 + payload.len()].copy_from_slice(payload);
    packet[5 + payload.len()] = packet[1..5 + payload.len()]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    packet
}

fn hero_parse_fragment(raw: &[u8]) -> Option<(u8, u8, u8, Vec<u8>)> {
    if raw.len() != HERO_REPORT_LEN || raw[0] != 0x09 || raw[1] != 0x66 {
        return None;
    }
    let total = raw[2] & 0x7F;
    let index = raw[3] & 0x7F;
    let length = (raw[4] & 0x7F) as usize;
    let sync = ((raw[2] & 0x80) >> 5) | ((raw[3] & 0x80) >> 6) | ((raw[4] & 0x80) >> 7);
    if !(1..=5).contains(&total)
        || index == 0
        || index > total
        || length > HERO_FRAGMENT_PAYLOAD
        || 5 + length >= raw.len()
    {
        return None;
    }
    let sum = raw[1..5 + length]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    if raw[5 + length] != sum {
        return None;
    }
    Some((total, index, sync, raw[5..5 + length].to_vec()))
}

fn hero_ack_frame(fragment: &[u8]) -> [u8; HERO_REPORT_LEN] {
    let mut ack = [0u8; HERO_REPORT_LEN];
    ack[0] = 0x09;
    ack[1..5].copy_from_slice(&fragment[1..5]);
    ack[4] &= 0x80;
    ack[5] = ack[1..5]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    ack
}

fn hero_response_matches(packet: &[u8], command: u8, param: u8, length: u8) -> bool {
    packet.len() == HERO_PACKET_LEN
        && packet[0] == command
        && packet[1] == param
        && packet[2] == 0
        && packet[3] == 1
        && packet[4] == 0
        && packet[5] == length
        && (packet
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte))
            .wrapping_add(0x09))
            == 0xFF
}

fn hero_write(handle: &Handle, frame: &[u8], timeout_ms: u32) -> bool {
    let owned = frame.to_vec();
    let outcome = io_once(handle.raw(), IoOp::Write(&owned), timeout_ms);
    if outcome.leaked {
        return false;
    }
    outcome
        .transferred
        .is_some_and(|count| count as usize == frame.len())
}

fn hero_read(handle: &Handle, timeout_ms: u32) -> Option<Vec<u8>> {
    let mut buffer = vec![0u8; HERO_REPORT_LEN];
    let outcome = io_once(handle.raw(), IoOp::Read(&mut buffer), timeout_ms);
    if outcome.leaked {
        return None;
    }
    let count = outcome.transferred? as usize;
    if count == 0 {
        return None;
    }
    buffer.truncate(count.min(HERO_REPORT_LEN));
    Some(buffer)
}

fn hero_exchange(handle: &Handle, command: &[u8; 64], timeout_ms: u32) -> Option<Vec<u8>> {
    let total = command.len().div_ceil(HERO_FRAGMENT_PAYLOAD);
    for (index, chunk) in command.chunks(HERO_FRAGMENT_PAYLOAD).enumerate() {
        let packet = hero_wire_packet(total as u8, (index + 1) as u8, chunk, ((index as u8) + 1) & 7);
        if !hero_write(handle, &packet, 400) {
            return None;
        }
        thread::sleep(Duration::from_millis(25));
    }
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    let mut pending: Vec<u8> = Vec::new();
    let mut total = 0u8;
    let mut expected = 0u8;
    let mut sync = 0u8;
    while Instant::now() < deadline && !read_should_abort() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Some(raw) = hero_read(
            handle,
            remaining.as_millis().clamp(1, 120) as u32,
        ) else {
            // An immediate read failure must not spin until the deadline.
            thread::sleep(Duration::from_millis(5));
            continue;
        };
        if let Some((frag_total, current, frag_sync, payload)) = hero_parse_fragment(&raw) {
            if !payload.is_empty() {
                let ack = hero_ack_frame(&raw);
                let _ = hero_write(handle, &ack, 200);
            }
            if current == 1 {
                pending.clear();
                total = frag_total;
                expected = 0;
                sync = 0;
            }
            if frag_total != total || current != expected.wrapping_add(1) {
                continue;
            }
            if current > 1 && frag_sync != (sync + 1) & 7 {
                continue;
            }
            pending.extend_from_slice(&payload);
            expected = current;
            sync = frag_sync;
            if current == total {
                if pending.len() == HERO_PACKET_LEN {
                    return Some(pending);
                }
                pending.clear();
            }
            continue;
        }
        if raw.len() == 64 && raw[0] == 0x09 {
            return Some(raw[1..].to_vec());
        }
        if raw.len() == HERO_PACKET_LEN {
            return Some(raw);
        }
    }
    None
}

fn hero_battery_from_packet(packet: &[u8]) -> Option<(u8, bool)> {
    if !hero_response_matches(packet, 0x87, 0, 2) {
        return None;
    }
    let level = if packet[7] & 0x0F != 0 { 100 } else { packet[6] };
    (level <= 100).then_some((level, packet[7] & 0xF0 != 0))
}

const HERO68_AIR_UUID: &[u8] = &[0x12, 0, 0, 0, 0, 0x0A];
const EWEADN_X98_UUID: &[u8] = &[0x14, 0, 0, 0, 0, 0x03];

fn hero_identity_ok(packet: &[u8]) -> bool {
    hero_response_matches(packet, 0x82, 1, 6)
        && packet
            .get(6..12)
            .is_some_and(|uuid| uuid == HERO68_AIR_UUID || uuid == EWEADN_X98_UUID)
}

fn read_hero68_air(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let rule = &profile.match_rule;
    let vid = dev.vid.to_ascii_uppercase();
    let want_bluetooth = link_filter(&dev.link);
    let interface = list_interfaces(0xFF00, true, false)
        .into_iter()
        .find(|interface| {
            interface_ok(interface, &vid, rule, want_bluetooth)
                && matches_instance_for(&interface.dev, dev)
                && matches_profile_pid(&interface.dev, profile)
                && profile_interface_ok(profile, interface)
        })?;
    let handle = open_path_with(&interface.dev.path, Access::Write, true)?;
    let identity = hero_exchange(&handle, &hero_command(0x82, 0x01, 6), 1_200)?;
    if !hero_identity_ok(&identity) {
        return None;
    }
    let battery = hero_exchange(&handle, &hero_command(0x87, 0x00, 2), 1_200)?;
    let (level, charging) = hero_battery_from_packet(&battery)?;
    Some(ReadResult {
        state: BatteryState::Ok,
        level: Some(level),
        charging,
    })
}

fn razer_txid_variant(profile: &Profile, txid: u8) -> Option<Profile> {
    let mut variant = profile.clone();
    for step in variant.request.steps.as_mut()? {
        if matches!(step.action, StepAction::SetFeature)
            && step.payload.len() >= 90
            && step.payload[2] == 0x1F
        {
            step.payload[2] = txid;
            step.payload[89] = step.payload[3..89]
                .iter()
                .fold(0u8, |acc, byte| acc ^ byte);
        }
    }
    Some(variant)
}

/// 雷蛇可换电池鼠标（5/7 号电池）按 10% 档位向下取整显示：<10 原值，其余 /10*10。
fn razer_replaceable_cell_level(pid: &str, percent: u8) -> u8 {
    let replaceable = matches!(
        pid.trim().to_ascii_uppercase().as_str(),
        "0082" | "0083"
            | "0094"
            | "0095"
            | "00E0"
            | "00E1"
            | "009A"
            | "009B"
            | "009C"
            | "009D"
            | "00B4"
            | "00B5"
            | "00B8"
            | "00B9"
            | "00BA"
    );
    if replaceable && percent >= 10 {
        (percent / 10) * 10
    } else {
        percent
    }
}

fn read_razer_90b(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let apply_level = |mut result: ReadResult| {
        if let Some(level) = result.level {
            result.level = Some(razer_replaceable_cell_level(&dev.pid, level));
        }
        result
    };
    let rule = &profile.match_rule;
    let vid = dev.vid.to_ascii_uppercase();
    let want_bluetooth = link_filter(&dev.link);
    let floor = if rule.usage_page >= 0xFF00 && !rule.ignore_usage_page {
        0xFF00
    } else {
        0
    };
    let matching: Vec<Interface> = list_interfaces(floor, true, false)
        .into_iter()
        .filter(|interface| interface_ok(interface, &vid, rule, want_bluetooth))
        .filter(|interface| matches_instance_for(&interface.dev, dev))
        .filter(|interface| matches_profile_pid(&interface.dev, profile))
        .collect();
    let all: Vec<&Interface> = matching.iter().collect();
    if all.is_empty() {
        return None;
    }
    let mut first = None;
    for txid in [0x1Fu8, 0x3F, 0x9F, 0xFF] {
        let variant = if txid == 0x1F {
            profile.clone()
        } else {
            razer_txid_variant(profile, txid)?
        };
        if let Some(result) = try_interfaces(&all, &variant, &[], "") {
            let result = apply_level(result);
            if result.state == BatteryState::Ok {
                return Some(result);
            }
            if first.is_none() {
                first = Some(result);
            }
        }
    }
    first
}

// ---------------------------------------------------------------------------
// 扩展自定义协议（阶段 3：NuPhyIO / Finalmouse / Keychron QMK / ROG Strix Go /
// Logitech G735·G435 / Bloody / Scyrox / Areson / ATK Holtek / PMO RDR / Turtle Beach）
// ---------------------------------------------------------------------------

fn ok_reading(level: u8, charging: bool) -> ReadResult {
    ReadResult {
        state: BatteryState::Ok,
        level: Some(level.min(100)),
        charging,
    }
}

/// 在已打开的 overlapped 句柄上写一帧；返回是否写满。
fn handle_write(handle: &Handle, frame: &[u8], timeout_ms: u32) -> bool {
    let outcome = io_once(handle.raw(), IoOp::Write(frame), timeout_ms);
    if outcome.leaked {
        return false;
    }
    outcome
        .transferred
        .is_some_and(|count| count as usize == frame.len())
}

/// 写到指定报告长度（不足补零）；HID 输出报告必须按 caps 长度写。
fn handle_write_sized(handle: &Handle, frame: &[u8], size: usize, timeout_ms: u32) -> bool {
    if frame.len() == size {
        return handle_write(handle, frame, timeout_ms);
    }
    let mut buffer = vec![0u8; size.max(frame.len())];
    let n = frame.len().min(buffer.len());
    buffer[..n].copy_from_slice(&frame[..n]);
    handle_write(handle, &buffer, timeout_ms)
}

/// 在已打开的 overlapped 句柄上读一帧；`in_len` 为缓冲长度。
fn handle_read(handle: &Handle, in_len: usize, timeout_ms: u32) -> Option<Vec<u8>> {
    let mut buffer = vec![0u8; in_len.max(1)];
    let outcome = io_once(handle.raw(), IoOp::Read(&mut buffer), timeout_ms);
    if outcome.leaked {
        return None;
    }
    let count = outcome.transferred? as usize;
    if count == 0 {
        return None;
    }
    buffer.truncate(count.min(buffer.len()));
    Some(buffer)
}

/// 丢弃队列里残留的旧报告（限定次数与 1ms 超时）。
fn drain_handle(handle: &Handle, in_len: usize, limit: usize) {
    for _ in 0..limit {
        if handle_read(handle, in_len, 1).is_none() {
            break;
        }
    }
}

/// 无编号报告在部分路径上会带一个前导 0 报告 ID 字节；统一去掉。
fn strip_report_zero(buffer: &[u8]) -> &[u8] {
    if buffer.len() > 1 && buffer[0] == 0 {
        &buffer[1..]
    } else {
        buffer
    }
}

/// 专用协议（ROG Omni 等）的原始 HID 交换结果。
#[derive(Debug)]
pub(crate) enum RogExchange {
    Frame(Vec<u8>),
    Asleep,
    None,
}

/// 写查询帧（补零到报告长度），按 `accept` 等目标回包；`FF AA` 视为休眠。
pub(crate) fn raw_exchange(
    path: &str,
    request: &[u8],
    out_len: usize,
    in_len: usize,
    timeout_ms: u32,
    accept: impl Fn(&[u8]) -> bool,
) -> RogExchange {
    let Some(handle) = open_path_with(path, Access::Write, true) else {
        return RogExchange::None;
    };
    let in_len = in_len.max(1);
    drain_handle(&handle, in_len, 16);
    if !handle_write_sized(&handle, request, out_len.max(request.len()).max(1), 600) {
        return RogExchange::None;
    }
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        let now = Instant::now();
        if now >= deadline {
            return RogExchange::None;
        }
        let left = deadline
            .saturating_duration_since(now)
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        let Some(frame) = handle_read(&handle, in_len, left) else {
            return RogExchange::None;
        };
        if (frame.len() >= 3 && frame[1] == 0xFF && frame[2] == 0xAA)
            || (frame.len() >= 2 && frame[0] == 0xFF && frame[1] == 0xAA)
        {
            return RogExchange::Asleep;
        }
        if accept(&frame) {
            return RogExchange::Frame(frame);
        }
    }
}

/// 按 profile 的匹配规则、实例与 known_ids 选出候选接口（精确 PID 优先）。
fn custom_interfaces(dev: &DeviceSpec, profile: &Profile) -> Vec<Interface> {
    let rule = &profile.match_rule;
    let vid = dev.vid.to_ascii_uppercase();
    let pid = dev.pid.to_ascii_uppercase();
    let wired_pid = dev.wired_pid.to_ascii_uppercase();
    let want_bluetooth = link_filter(&dev.link);
    let floor = if rule.usage_page >= 0xFF00 && !rule.ignore_usage_page {
        0xFF00
    } else {
        0
    };
    let targets: Vec<Interface> =
        list_interfaces(floor, true, profile_needs_product_strings(profile))
            .into_iter()
            .filter(|interface| interface_ok(interface, &vid, rule, want_bluetooth))
            .filter(|interface| matches_instance_for(&interface.dev, dev))
            .filter(|interface| matches_profile_pid(&interface.dev, profile))
            .filter(|interface| profile_interface_ok(profile, interface))
            .collect();
    let mut ordered: Vec<&Interface> = Vec::new();
    if !pid.is_empty() || !wired_pid.is_empty() {
        for interface in targets.iter().filter(|interface| {
            interface.dev.pid == pid
                || (!wired_pid.is_empty() && interface.dev.pid == wired_pid)
        }) {
            ordered.push(interface);
        }
    }
    for interface in &targets {
        if !ordered
            .iter()
            .any(|existing| existing.dev.path == interface.dev.path)
        {
            ordered.push(interface);
        }
    }
    ordered.into_iter().cloned().collect()
}

// ---- NuPhyIO（19F5 有线 / 2.4G 接收器，0001:0000 无编号 64B 载荷） ----

fn nuphy_mode_request() -> Vec<u8> {
    let mut frame = vec![0u8; 65];
    frame[1] = 0x55;
    frame[2] = 0x04;
    frame[4] = 0x10;
    frame[5] = 0x10;
    frame
}

fn nuphy_func_request(offset: u16) -> Vec<u8> {
    let mut frame = vec![0u8; 65];
    let lo = offset as u8;
    let hi = (offset >> 8) as u8;
    frame[1] = 0x55;
    frame[2] = 0x05;
    frame[3] = 0x00;
    frame[4] = 1u8.wrapping_add(lo).wrapping_add(hi);
    frame[5] = 0x01;
    frame[6] = lo;
    frame[7] = hi;
    frame
}

fn parse_nuphy_mode(raw: &[u8]) -> Option<u8> {
    let raw = strip_report_zero(raw);
    if raw.len() != 64 || raw[0] != 0xAA || raw[1] != 0x04 || raw[5] != 0 || raw[6] != 0 {
        return None;
    }
    let key = raw[2];
    if key != 0
        && raw[4..]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte))
            != raw[3]
    {
        return None;
    }
    let mode = raw[8] ^ key;
    (mode <= 7).then_some(mode)
}

fn parse_nuphy_battery(raw: &[u8], offset: u16) -> Option<(u8, bool)> {
    let raw = strip_report_zero(raw);
    if raw.len() != 64 || raw[0] != 0xAA || raw[1] != 0x05 || raw[4] != 0x01 || raw[7] != 0 {
        return None;
    }
    if raw[5] != offset as u8 || raw[6] != (offset >> 8) as u8 {
        return None;
    }
    let sum = raw[4..]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    if sum != raw[3] {
        return None;
    }
    let value = raw[8] ^ raw[2];
    let level = value & 0x7F;
    if !(1..=100).contains(&level) {
        return None;
    }
    Some((level, value & 0x80 != 0))
}

const NUPHY_REFUSED_REASON: &str =
    "接收器拒绝读取（回包 AA 04/05 FF，无数据）：NuPhy Air V3 在 U1 接收器 19F5:2620 上不提供电量";

fn nuphy_refused(raw: &[u8], request: &[u8], cmd: u8, pid: &str) -> bool {
    if !pid.eq_ignore_ascii_case("2620") || request.len() < 9 {
        return false;
    }
    let raw = strip_report_zero(raw);
    raw.len() == 64
        && raw[0] == 0xAA
        && raw[1] == cmd
        && raw[2] == 0xFF
        && raw[3..8] == request[4..9]
}

/// NuPhy / G-COME GetFunc 尝试偏移：先用 GetBase 返回的模式表，再回退
/// BrimDeck 非 WH80 的 func1（0x60）/ func0（0x20）。
fn nuphy_offsets(mode: Option<u8>) -> Vec<u16> {
    let mut offsets = Vec::new();
    if let Some(mode) = mode {
        offsets.push(u16::from(mode) * 64 + 32);
    }
    for fallback in [0x60u16, 0x20] {
        if !offsets.contains(&fallback) {
            offsets.push(fallback);
        }
    }
    offsets
}

fn read_nuphy_io(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    if dev.pid.eq_ignore_ascii_case("8F01") {
        return read_nuphy_dongle(dev, profile);
    }
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len);
        drain_handle(&handle, in_len, 8);
        let mut mode = None;
        let mut refused = false;
        let mode_request = nuphy_mode_request();
        if !handle_write(&handle, &mode_request, 400) {
            continue;
        }
        let mode_deadline = Instant::now() + Duration::from_millis(600);
        loop {
            let now = Instant::now();
            if now >= mode_deadline {
                break;
            }
            let left = mode_deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, u128::from(u32::MAX)) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                break;
            };
            if nuphy_refused(&raw, &mode_request, 0x04, &dev.pid) {
                diag::parse_reject("nuphy-io", NUPHY_REFUSED_REASON);
                refused = true;
                break;
            }
            if let Some(parsed) = parse_nuphy_mode(&raw) {
                mode = Some(parsed);
                break;
            }
        }
        if refused {
            continue;
        }
        let offsets = nuphy_offsets(mode);
        for try_offset in offsets {
            let func_request = nuphy_func_request(try_offset);
            if !handle_write(&handle, &func_request, 400) {
                break;
            }
            let deadline = Instant::now() + Duration::from_millis(600);
            loop {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let left = deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .clamp(1, u128::from(u32::MAX)) as u32;
                let Some(raw) = handle_read(&handle, in_len, left) else {
                    break;
                };
                if nuphy_refused(&raw, &func_request, 0x05, &dev.pid) {
                    diag::parse_reject("nuphy-io", NUPHY_REFUSED_REASON);
                    refused = true;
                    break;
                }
                if let Some((level, charging)) = parse_nuphy_battery(&raw, try_offset) {
                    return Some(ok_reading(level, charging));
                }
            }
            if refused {
                break;
            }
        }
    }
    None
}

/// RK / GravaStar G-COME 固定读取：只读第一张功能表偏移 0x20 的一字节，
/// 不发送 NuPhy WH80 的 GetBase 55 04。
fn read_rk_gcome(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(65);
        drain_handle(&handle, in_len, 8);
        let request = nuphy_func_request(0x20);
        if !handle_write(&handle, &request, 400) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(600);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            if let Some(raw) = handle_read(&handle, in_len, left)
                && let Some((level, charging)) = parse_nuphy_battery(&raw, 0x20)
            {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

// ---- Finalmouse xpanel（361D:0100 / 0300 / 0301，FF00 写读 + 状态流） ----

struct FinalmouseModel {
    pid: &'static str,
    output: u8,
    input: u8,
    first: u8,
    starlight: bool,
}

const FINALMOUSE_MODELS: [FinalmouseModel; 3] = [
    FinalmouseModel { pid: "0100", output: 0x04, input: 0x05, first: 21, starlight: false },
    FinalmouseModel { pid: "0300", output: 0x01, input: 0x02, first: 57, starlight: true },
    FinalmouseModel { pid: "0301", output: 0x01, input: 0x02, first: 57, starlight: true },
];

#[derive(Default)]
struct FinalmouseStatus {
    level: Option<u8>,
    mv: u16,
    charging: Option<bool>,
    link: Option<bool>,
}

fn finalmouse_frame(output: u8, command: u8) -> [u8; 4] {
    [output, 2, 0x80 | command, 0]
}

fn finalmouse_decode(raw: &[u8], input: u8, st: &mut FinalmouseStatus) {
    if raw.len() < 4 || raw[0] != input {
        return;
    }
    let inner = usize::from(raw[1]).min(raw.len() - 2);
    if inner < 2 {
        return;
    }
    let take = usize::from(raw[3])
        .min(inner - 2)
        .min(raw.len().saturating_sub(4));
    let payload = &raw[4..4 + take];
    let mv_at = |at: usize| -> Option<u16> {
        let low = *payload.get(at)?;
        let high = *payload.get(at + 1)?;
        let mv = u16::from_le_bytes([low, high]);
        (mv > 0 && mv < 5000).then_some(mv)
    };
    match raw[2] {
        5 => {
            if let Some(mv) = mv_at(0) {
                st.mv = mv;
            }
        }
        38 => {
            if payload.len() >= 3 && payload[0] <= 100 {
                st.level = Some(payload[0]);
                if let Some(mv) = mv_at(1) {
                    st.mv = mv;
                }
            }
        }
        37 => {
            if !payload.is_empty() {
                st.charging = Some(payload[0] == 1);
            }
        }
        36 => {
            if !payload.is_empty() {
                st.link = Some(payload[0] != 0);
            }
        }
        _ => {}
    }
}

fn finalmouse_percent(mv: u16) -> u8 {
    const MV: [i32; 7] = [3000, 3620, 3660, 3740, 3880, 4170, 4380];
    const PCT: [f64; 7] = [0.2, 5.0, 10.0, 25.0, 50.0, 75.0, 100.0];
    let mv = i32::from(mv);
    if mv <= MV[0] {
        return 0;
    }
    for index in 1..MV.len() {
        if mv <= MV[index] {
            let ratio = f64::from(mv - MV[index - 1]) / f64::from(MV[index] - MV[index - 1]);
            let value = (PCT[index - 1] + (PCT[index] - PCT[index - 1]) * ratio + 0.5).floor();
            return value.clamp(0.0, 100.0) as u8;
        }
    }
    100
}

fn read_finalmouse_xpanel(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let pid = dev.pid.to_ascii_uppercase();
    let model = FINALMOUSE_MODELS
        .iter()
        .find(|model| model.pid == pid)?;
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let first = finalmouse_frame(model.output, model.first);
        let wake = finalmouse_frame(model.output, 96);
        let out_len = usize::from(interface.out_len).max(4);
        if !handle_write_sized(&handle, &first, out_len, 500)
            || !handle_write_sized(&handle, &wake, out_len, 500)
        {
            continue;
        }
        let mut st = FinalmouseStatus::default();
        let mut deadline = Instant::now() + Duration::from_millis(1000);
        let mut shortened = false;
        loop {
            let level_known = st.level.is_some() || (!model.starlight && st.mv > 0);
            if level_known && st.charging.is_some() {
                break;
            }
            if level_known && !shortened {
                deadline = deadline.min(Instant::now() + Duration::from_millis(150));
                shortened = true;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let left = deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, u128::from(u32::MAX)) as u32;
            let Some(raw) = handle_read(&handle, usize::from(interface.in_len).max(4), left)
            else {
                break;
            };
            finalmouse_decode(&raw, model.input, &mut st);
        }
        let percent = st
            .level
            .or_else(|| (st.mv > 0).then(|| finalmouse_percent(st.mv)));
        if let Some(level) = percent {
            return Some(ok_reading(level, st.charging == Some(true)));
        }
    }
    None
}

// ---- Keychron QMK raw HID（3434 D030/D031、362D D030，FF60:0061 33B） ----

fn keychron_raw_query(handle: &Handle, command: u8, timeout_ms: u64) -> Option<Vec<u8>> {
    let mut request = vec![0u8; 33];
    request[1] = command;
    if !handle_write(handle, &request, 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let left = deadline
            .saturating_duration_since(now)
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        let raw = handle_read(handle, 33, left)?;
        let payload = strip_report_zero(&raw);
        if payload.first() == Some(&command) {
            return Some(payload.to_vec());
        }
    }
}

fn keychron_parse_slots(reply: &[u8]) -> Option<u16> {
    if reply.len() < 2 || reply[0] != 0xB2 {
        return None;
    }
    (0..usize::from(reply[1]).min(5)).find_map(|index| {
        let slot = reply.get(2 + 5 * index..2 + 5 * index + 5)?;
        let vid = u16::from_le_bytes([slot[0], slot[1]]);
        (matches!(vid, 0x3434 | 0x362D) && slot[4] != 0)
            .then(|| u16::from_le_bytes([slot[2], slot[3]]))
    })
}

fn keychron_parse_keyboard(reply: &[u8]) -> Option<(u8, bool)> {
    if reply.len() < 5 || reply[0] != 0xA4 || reply[1] > 100 {
        return None;
    }
    Some((reply[1], reply[4] == 1))
}

fn read_keychron_qmk(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let Some(slots) = keychron_raw_query(&handle, 0xB2, 300) else {
            continue;
        };
        if keychron_parse_slots(&slots).is_none() {
            continue;
        }
        let mut parsed = None;
        for _ in 0..2 {
            let Some(reply) = keychron_raw_query(&handle, 0xA4, 400) else {
                continue;
            };
            parsed = keychron_parse_keyboard(&reply);
            if parsed.is_some() {
                break;
            }
        }
        if let Some((level, charging)) = parsed {
            return Some(ok_reading(level, charging));
        }
    }
    None
}

// ---- ASUS ROG Strix Go 2.4 / Electro Punk（0B05:18D6 / 194F，feature FF 64B） ----

fn rog_strix_go_request() -> [u8; 64] {
    let mut request = [0u8; 64];
    request[..10].copy_from_slice(&[0xFF, 0x08, 0x00, 0xFD, 0x04, 0x12, 0xF1, 0x03, 0x52, 0x01]);
    request
}

fn rog_strix_go_step(millivolts: i32, charging: bool) -> Option<u8> {
    if millivolts <= 0 {
        return None;
    }
    let tops = if charging {
        [3970, 4060, 4110]
    } else {
        [3670, 3760, 3930]
    };
    Some(if millivolts <= tops[0] {
        25
    } else if millivolts <= tops[1] {
        50
    } else if millivolts <= tops[2] {
        75
    } else {
        100
    })
}

fn rog_strix_go_hold(last: Option<u8>, now: u8, charging: bool) -> u8 {
    match last {
        Some(previous) if charging => now.max(previous),
        Some(previous) => now.min(previous),
        None => now,
    }
}

static ROG_STRIX_GO_HELD: OnceLock<Mutex<HashMap<String, u8>>> = OnceLock::new();

fn clear_rog_strix_go_hold(key: &str) {
    if let Some(held) = ROG_STRIX_GO_HELD.get()
        && let Ok(mut guard) = held.lock()
    {
        guard.remove(key);
    }
}

fn read_rog_strix_go(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let key = format!(
        "{}:{}",
        dev.vid.to_ascii_uppercase(),
        dev.pid.to_ascii_uppercase()
    );
    let interfaces = custom_interfaces(dev, profile);
    if interfaces.is_empty() {
        clear_rog_strix_go_hold(&key);
        return None;
    }
    let mut opened_any = false;
    for interface in interfaces {
        let request = rog_strix_go_request();
        for _ in 0..4 {
            if !set_feature_access(&interface.dev.path, &request, 64, Access::Zero) {
                break;
            }
            opened_any = true;
            thread::sleep(Duration::from_millis(30));
            let Some(reply) = read_feature(&interface.dev.path, 0xFF, 64, Access::Zero) else {
                continue;
            };
            if reply.len() < 23 || reply[0] != 0xFF || reply[3] != 0xFE {
                continue;
            }
            // LN < 0x12 是接收器缓存的上一份拷贝：耳机没应答（关机或休眠）。
            if reply[1] < 0x12 {
                continue;
            }
            if reply[8] != 1 {
                return None;
            }
            let charging = (1..=4).contains(&reply[10]);
            let millivolts = i32::from(u16::from_le_bytes([reply[11], reply[12]]));
            let Some(step) = rog_strix_go_step(millivolts, charging) else {
                continue;
            };
            let held = ROG_STRIX_GO_HELD.get_or_init(|| Mutex::new(HashMap::new()));
            let mut guard = held.lock().unwrap_or_else(|error| error.into_inner());
            let level = rog_strix_go_hold(guard.get(&key).copied(), step, charging);
            guard.insert(key, level);
            return Some(ok_reading(level, charging));
        }
    }
    if !opened_any {
        clear_rog_strix_go_hold(&key);
    }
    None
}

// ---- Logitech G735（046D:0AD8，FF03:0001 F2 271B Centurion HID++ 2.0） ----

const G735_HEADER: [u8; 16] = [
    0xF2, 0x01, 0x05, 0x1E, 0xFA, 0x82, 0x40, 0xCE, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00,
];
const G735_LEN: usize = 271;

fn g735_request(index: u8, function: u8, params: &[u8]) -> Vec<u8> {
    let mut request = vec![0u8; G735_LEN];
    request[..16].copy_from_slice(&G735_HEADER);
    request[16] = index;
    request[17] = (function << 4) | 0x0B;
    let count = params.len().min(G735_LEN - 18);
    request[18..18 + count].copy_from_slice(&params[..count]);
    request
}

#[derive(Debug, PartialEq, Eq)]
enum G735Outcome {
    Data(Vec<u8>),
    Error(u8),
    Silent,
}

fn g735_reply_outcome(raw: &[u8], index: u8, function: u8) -> Option<Result<Vec<u8>, u8>> {
    let fnsw = (function << 4) | 0x0B;
    if raw.len() < 20 || raw[0] != 0xF2 || raw[1] != 0x00 {
        return None;
    }
    let message = &raw[16..];
    if message[0] == index && message[1] == fnsw {
        return Some(Ok(message[2..].to_vec()));
    }
    (message[0] == 0xFF && message[1] == index && message[2] == fnsw)
        .then(|| Err(message.get(3).copied().unwrap_or(0)))
}

#[cfg(test)]
fn g735_reply(raw: &[u8], index: u8, function: u8) -> Option<Option<Vec<u8>>> {
    match g735_reply_outcome(raw, index, function) {
        Some(Ok(data)) => Some(Some(data)),
        Some(Err(_)) => Some(None),
        None => None,
    }
}

fn g735_battery(data: &[u8]) -> Option<(u8, bool)> {
    let level = *data.first()?;
    // 0 是离线/占位值，不能当作在线 0%（battery-hub parseBattery 同为 1..100）。
    if !(1..=100).contains(&level) {
        return None;
    }
    let state = data.get(2).copied().unwrap_or(0);
    Some((level, state == 1 || state == 2))
}

/// ASTRO A30 主动电量事件（battery-hub logitech-f2.js）：
/// F2 00 ... F2 00 06 ... 02 00 <level> <next> <state>。仅 A30（astro-a30-f2）接收。
fn g735_a30_event(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() < 21
        || raw[0] != 0xF2
        || raw[1] != 0x00
        || raw[9] != 0xF2
        || raw[10] != 0x00
        || raw[11] != 0x06
        || raw[16] != 0x02
        || raw[17] != 0x00
        || raw[19] > 100
        || !(1..=100).contains(&raw[18])
    {
        return None;
    }
    g735_battery(&raw[18..21])
}

fn g735_exchange(
    handle: &Handle,
    deadline: Instant,
    index: u8,
    function: u8,
    params: &[u8],
    mut a30_event: Option<&mut Option<(u8, bool)>>,
) -> G735Outcome {
    if let Some(slot) = a30_event.as_deref_mut() {
        // 读取队列时必须保留 A30 主动事件，不能像旧 G735 路径那样直接丢弃。
        for _ in 0..4 {
            let Some(raw) = handle_read(handle, G735_LEN, 1) else {
                break;
            };
            if let Some(reading) = g735_a30_event(&raw) {
                *slot = Some(reading);
            }
        }
    } else {
        drain_handle(handle, G735_LEN, 4);
    }
    let request = g735_request(index, function, params);
    if !handle_write(handle, &request, 250) {
        return G735Outcome::Silent;
    }
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        let Some(raw) = handle_read(handle, G735_LEN, left) else {
            // An immediate read failure must not spin until the deadline.
            thread::sleep(Duration::from_millis(5));
            continue;
        };
        if let Some(slot) = a30_event.as_deref_mut()
            && let Some(reading) = g735_a30_event(&raw)
        {
            *slot = Some(reading);
        }
        match g735_reply_outcome(&raw, index, function) {
            Some(Ok(data)) => return G735Outcome::Data(data),
            Some(Err(code)) => return G735Outcome::Error(code),
            None => {}
        }
    }
    G735Outcome::Silent
}

fn read_logitech_g735(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let a30 = profile.id == "astro-a30-f2";
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let deadline = Instant::now() + Duration::from_millis(1000);
        let mut event: Option<(u8, bool)> = None;
        let feature = g735_exchange(
            &handle,
            deadline,
            0x00,
            0,
            &[0x01, 0x04],
            if a30 { Some(&mut event) } else { None },
        );
        let feature_data = match feature {
            G735Outcome::Data(data) => data,
            // 根查询明确报错（非 NO_SUCH_FEATURE）在 A30 上表示耳机已关；事件不可覆盖。
            G735Outcome::Error(code) if a30 && code != 0x05 => continue,
            G735Outcome::Error(_) | G735Outcome::Silent => {
                if a30 && let Some((level, charging)) = event {
                    return Some(ok_reading(level, charging));
                }
                continue;
            }
        };
        let Some(&index) = feature_data.first() else {
            if a30 && let Some((level, charging)) = event {
                return Some(ok_reading(level, charging));
            }
            continue;
        };
        if index == 0 {
            if a30 && let Some((level, charging)) = event {
                return Some(ok_reading(level, charging));
            }
            continue;
        }
        let battery = g735_exchange(
            &handle,
            deadline,
            index,
            0,
            &[],
            if a30 { Some(&mut event) } else { None },
        );
        match battery {
            G735Outcome::Data(data) => {
                if let Some((level, charging)) = g735_battery(&data) {
                    return Some(ok_reading(level, charging));
                }
                // 电池应答存在但载荷无效，按离线处理，不拿旧事件覆盖。
            }
            G735Outcome::Error(_) => {}
            G735Outcome::Silent => {
                if a30 && let Some((level, charging)) = event {
                    return Some(ok_reading(level, charging));
                }
            }
        }
    }
    None
}

// ---- Logitech G435（046D:0ADF，FF00:0001 65B，CRC-16 帧） ----

const G435_SESSION_INIT: [u8; 19] = [
    0x50, 0x41, 0x06, 0x01, 0x0D, 0x00, 0x25, 0x34, 0x12, 0x5A, 0x5A, 0x01, 0x00, 0x00, 0x00, 0xF0,
    0x00, 0x00, 0x00,
];

fn g435_frame(command: u8, body: &[u8]) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[0] = command;
    frame[1] = body.len() as u8;
    let count = body.len().min(60);
    frame[4..4 + count].copy_from_slice(&body[..count]);
    let crc = crc16_xmodem(&frame);
    frame[2] = crc as u8;
    frame[3] = (crc >> 8) as u8;
    frame
}

fn g435_pa(category: u8, seq: u8, len: u8, payload: &[u8]) -> Vec<u8> {
    let mut command = vec![0x50, 0x41, category, seq, len];
    command.extend_from_slice(payload);
    command
}

fn g435_parse_mv(data: &[u8]) -> Option<i32> {
    for index in 0..data.len().saturating_sub(7) {
        if data[index] == 0
            && data[index + 1] == 0x07
            && data[index + 2] == 0
            && data[index + 3] == 0x06
            && data[index + 5] == 0
        {
            let mv = i32::from(data[index + 6]) | (i32::from(data[index + 7]) << 8);
            if (2500..=4500).contains(&mv) {
                return Some(mv);
            }
        }
    }
    None
}

fn g435_percent(mv: i32) -> u8 {
    const MV: [i32; 16] = [
        4200, 4150, 4100, 4050, 4000, 3950, 3900, 3850, 3800, 3750, 3700, 3650, 3600, 3550, 3500,
        3400,
    ];
    const PCT: [i32; 16] = [100, 95, 90, 85, 80, 75, 70, 62, 55, 45, 35, 25, 15, 10, 5, 0];
    if mv >= MV[0] {
        return 100;
    }
    for index in 1..MV.len() {
        if mv >= MV[index] {
            let value = PCT[index]
                + ((PCT[index - 1] - PCT[index]) * (mv - MV[index]) + (MV[index - 1] - MV[index]) / 2)
                    / (MV[index - 1] - MV[index]);
            return value.clamp(0, 100) as u8;
        }
    }
    0
}

/// 发送一帧并等待 `wait_ms`；`want_mv` 时返回第一个有效电压。
fn g435_transact(
    handle: &Handle,
    command: u8,
    body: &[u8],
    wait_ms: u64,
    want_mv: bool,
) -> Option<Option<i32>> {
    let frame = g435_frame(command, body);
    let mut wire = vec![0u8; 65];
    wire[1..].copy_from_slice(&frame);
    drain_handle(handle, 65, 8);
    if !handle_write(handle, &wire, 400) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let left = deadline
            .saturating_duration_since(now)
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        let Some(raw) = handle_read(handle, 65, left) else {
            if want_mv {
                continue;
            }
            break;
        };
        let payload = strip_report_zero(&raw);
        if want_mv && let Some(mv) = g435_parse_mv(payload) {
            return Some(Some(mv));
        }
    }
    if want_mv { None } else { Some(None) }
}

fn read_logitech_g435_adf(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        if g435_transact(&handle, 0x84, &[0x01], 50, false).is_none() {
            continue;
        }
        let mut millivolts = None;
        if g435_transact(&handle, 0x85, &[0x01], 50, false).is_some()
            && g435_transact(&handle, 0x80, &G435_SESSION_INIT, 450, false).is_some()
        {
            let mut seq = 2u8;
            let mut next_pa = |category: u8, len: u8, payload: &[u8]| -> Vec<u8> {
                let command = g435_pa(category, seq, len, payload);
                seq = seq % 127 + 1;
                command
            };
            let _ = g435_transact(&handle, 0x80, &next_pa(0x0E, 1, &[0xE0]), 120, false);
            let _ =
                g435_transact(&handle, 0x80, &next_pa(0x0E, 2, &[0xE1, 0x01]), 120, false);
            let _ = g435_transact(&handle, 0x80, &next_pa(0x0E, 1, &[0xE0]), 120, false);
            millivolts = g435_transact(&handle, 0x80, &next_pa(0x06, 1, &[0x00, 0x31]), 250, true)
                .flatten();
        }
        let _ = g435_transact(&handle, 0x85, &[0x02], 50, false);
        if let Some(mv) = millivolts {
            return Some(ok_reading(g435_percent(mv), false));
        }
        return None;
    }
    None
}

// ---- Logitech Centurion 0x50/0x23 新式帧（G522 0B18 / PRO X 3 0B45 / ASTRO A20 X 0B35·0B2E） ----

const LOGITECH_CENTURION_FRAME_LEN: usize = 64;
const LOGITECH_CENTURION_SOFTWARE_ID: u8 = 0x01;
const LOGITECH_CENTURION_FEATURE_BRIDGE: u16 = 0x0003;
const LOGITECH_CENTURION_FEATURE_BATTERY: u16 = 0x0104;
const LOGITECH_CENTURION_TIMEOUT_MS: u64 = 1500;
const LOGITECH_CENTURION_BRIDGE_STEP_MS: u64 = 600;
const LOGITECH_CENTURION_STATUS_RESERVE_MS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CenturionBattery {
    Level { level: u8, charging: bool },
    Asleep,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CenturionResult {
    Data(Vec<u8>),
    Error,
    Off,
    Refused,
    Silent { acked: bool },
}

trait CenturionIo {
    fn drain(&mut self) {}

    fn write(&mut self, frame: &[u8]) -> bool;

    fn read(&mut self, timeout_ms: u32) -> Option<Vec<u8>>;
}

struct CenturionHandleIo<'a> {
    handle: &'a Handle,
    in_len: usize,
    out_len: usize,
}

impl CenturionIo for CenturionHandleIo<'_> {
    fn drain(&mut self) {
        drain_handle(self.handle, self.in_len, 8);
    }

    fn write(&mut self, frame: &[u8]) -> bool {
        handle_write_sized(self.handle, frame, self.out_len.max(frame.len()), 400)
    }

    fn read(&mut self, timeout_ms: u32) -> Option<Vec<u8>> {
        handle_read(self.handle, self.in_len, timeout_ms.max(1))
    }
}

fn centurion_function(function: u8) -> u8 {
    (function << 4) | LOGITECH_CENTURION_SOFTWARE_ID
}

fn centurion_feature_params(feature: u16) -> [u8; 2] {
    feature.to_be_bytes()
}

/// `50 23 <length> <flags=0> <payload>`，length = flags + payload，补零到 64B。
fn centurion_frame(payload: &[u8]) -> Option<[u8; LOGITECH_CENTURION_FRAME_LEN]> {
    if payload.is_empty() || payload.len() > LOGITECH_CENTURION_FRAME_LEN - 4 {
        return None;
    }
    let mut frame = [0u8; LOGITECH_CENTURION_FRAME_LEN];
    frame[0] = 0x50;
    frame[1] = 0x23;
    frame[2] = (payload.len() + 1) as u8;
    frame[3] = 0;
    frame[4..4 + payload.len()].copy_from_slice(payload);
    Some(frame)
}

/// 回包里的 payload；忽略帧头/长度不符或 flags 非 0 的报告。
fn centurion_payload(raw: &[u8]) -> Option<&[u8]> {
    if raw.len() < 5 || raw[0] != 0x50 || raw[1] != 0x23 || raw[3] != 0x00 {
        return None;
    }
    let length = usize::from(raw[2]);
    if length < 2 || 3 + length > raw.len() {
        return None;
    }
    Some(&raw[4..3 + length])
}

fn centurion_direct_frame(
    index: u8,
    function: u8,
    params: &[u8],
) -> Option<[u8; LOGITECH_CENTURION_FRAME_LEN]> {
    let mut payload = Vec::with_capacity(2 + params.len());
    payload.push(index);
    payload.push(centurion_function(function));
    payload.extend_from_slice(params);
    centurion_frame(&payload)
}

/// 经桥转发到耳机：桥的 payload 为 [bridge, 1<<4|sw, len_hi, len_lo, 00, index, fn, params...]。
fn centurion_bridged_frame(
    bridge: u8,
    index: u8,
    function: u8,
    params: &[u8],
) -> Option<[u8; LOGITECH_CENTURION_FRAME_LEN]> {
    let message_len = 3 + params.len();
    let mut payload = Vec::with_capacity(4 + message_len);
    payload.push(bridge);
    payload.push(centurion_function(1));
    payload.push(((message_len >> 8) & 0x0F) as u8);
    payload.push(message_len as u8);
    payload.push(0x00);
    payload.push(index);
    payload.push(centurion_function(function));
    payload.extend_from_slice(params);
    centurion_frame(&payload)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CenturionDirectReply {
    Data(Vec<u8>),
    Error,
    Off,
    Other,
}

fn centurion_direct_reply(
    payload: &[u8],
    index: u8,
    function: u8,
    need: usize,
    bridge: Option<u8>,
) -> CenturionDirectReply {
    let fnsw = centurion_function(function);
    if payload.len() >= 2 && payload[0] == index && payload[1] == fnsw {
        return if payload.len() - 2 >= need {
            CenturionDirectReply::Data(payload[2..].to_vec())
        } else {
            CenturionDirectReply::Other
        };
    }
    if payload.len() >= 4 && payload[0] == 0xFF && payload[1] == index && payload[2] == fnsw {
        return CenturionDirectReply::Error;
    }
    if bridge.is_some_and(|bridge| {
        payload.len() >= 4 && payload[0] == bridge && payload[1] == 0x00 && payload[3] == 0x00
    }) {
        return CenturionDirectReply::Off;
    }
    CenturionDirectReply::Other
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CenturionBridgeReply {
    Data(Vec<u8>),
    Error,
    Off,
    On,
    Ack,
    Refused,
    Other,
}

fn centurion_bridge_reply(
    payload: &[u8],
    bridge: u8,
    index: u8,
    function: u8,
    need: usize,
) -> CenturionBridgeReply {
    let send = centurion_function(1);
    let fnsw = centurion_function(function);
    if payload.len() >= 4 && payload[0] == 0xFF && payload[1] == bridge && payload[2] == send {
        return CenturionBridgeReply::Refused;
    }
    if payload.len() < 2 || payload[0] != bridge {
        return CenturionBridgeReply::Other;
    }
    if payload[1] == 0x00 && payload.len() >= 4 {
        return if payload[3] == 0x00 {
            CenturionBridgeReply::Off
        } else {
            CenturionBridgeReply::On
        };
    }
    if payload[1] == send {
        return CenturionBridgeReply::Ack;
    }
    if payload[1] != 0x10 || payload.len() < 7 {
        return CenturionBridgeReply::Other;
    }
    let size = (usize::from(payload[2] & 0x0F) << 8) | usize::from(payload[3]);
    if payload[2] >> 4 != 0 || size < 3 || 4 + size > payload.len() || payload[4] != 0x00 {
        return CenturionBridgeReply::Other;
    }
    let answer = &payload[5..4 + size];
    if answer.len() >= 2 && answer[0] == index && answer[1] == fnsw {
        return if answer.len() - 2 >= need {
            CenturionBridgeReply::Data(answer[2..].to_vec())
        } else {
            CenturionBridgeReply::Other
        };
    }
    if answer.len() >= 4 && answer[0] == 0xFF && answer[1] == index && answer[2] == fnsw {
        return CenturionBridgeReply::Error;
    }
    CenturionBridgeReply::Other
}

/// 电量特性 0x0104 function 0：数据 [percent, rounded, state]，state 0 电池 / 1、2 充电 / 3 充满。
fn centurion_soc(data: &[u8]) -> Option<(u8, bool)> {
    let percent = *data.first()?;
    if percent > 100 {
        return None;
    }
    let state = data.get(2).copied().unwrap_or(0);
    Some((percent, matches!(state, 1..=3)))
}

/// 根特性发现回答 [index, type, version]，index 0/FF 表示无该特性。
fn centurion_feature_index(result: &CenturionResult) -> Option<u8> {
    match result {
        CenturionResult::Data(data) if data.len() >= 3 && data[0] != 0 && data[0] != 0xFF => {
            Some(data[0])
        }
        _ => None,
    }
}

fn centurion_remaining_ms(deadline: Instant) -> u32 {
    deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .clamp(1, u128::from(u32::MAX)) as u32
}

/// 桥转发单步最多等 600ms，并给最后的桥状态查询留 300ms。
fn centurion_bridge_step_deadline(deadline: Instant, now: Instant) -> Instant {
    let Some(left) = deadline.checked_duration_since(now) else {
        return now;
    };
    let reserve = left.saturating_sub(Duration::from_millis(LOGITECH_CENTURION_STATUS_RESERVE_MS));
    if reserve.is_zero() {
        return now;
    }
    now + reserve.min(Duration::from_millis(LOGITECH_CENTURION_BRIDGE_STEP_MS))
}

fn centurion_direct_request<I: CenturionIo>(
    io: &mut I,
    index: u8,
    function: u8,
    params: &[u8],
    deadline: Instant,
    need: usize,
    bridge: Option<u8>,
) -> CenturionResult {
    if Instant::now() >= deadline || read_should_abort() {
        return CenturionResult::Silent { acked: false };
    }
    let Some(frame) = centurion_direct_frame(index, function, params) else {
        return CenturionResult::Silent { acked: false };
    };
    io.drain();
    if !io.write(&frame) {
        return CenturionResult::Silent { acked: false };
    }
    while Instant::now() < deadline && !read_should_abort() {
        let Some(raw) = io.read(centurion_remaining_ms(deadline)) else {
            break;
        };
        let Some(payload) = centurion_payload(&raw) else {
            continue;
        };
        match centurion_direct_reply(payload, index, function, need, bridge) {
            CenturionDirectReply::Data(data) => return CenturionResult::Data(data),
            CenturionDirectReply::Error => return CenturionResult::Error,
            CenturionDirectReply::Off => return CenturionResult::Off,
            CenturionDirectReply::Other => {}
        }
    }
    CenturionResult::Silent { acked: false }
}

fn centurion_bridged_request<I: CenturionIo>(
    io: &mut I,
    bridge: u8,
    index: u8,
    function: u8,
    params: &[u8],
    deadline: Instant,
    need: usize,
) -> CenturionResult {
    if Instant::now() >= deadline || read_should_abort() {
        return CenturionResult::Silent { acked: false };
    }
    let Some(frame) = centurion_bridged_frame(bridge, index, function, params) else {
        return CenturionResult::Silent { acked: false };
    };
    io.drain();
    if !io.write(&frame) {
        return CenturionResult::Silent { acked: false };
    }
    let mut acked = false;
    while Instant::now() < deadline && !read_should_abort() {
        let Some(raw) = io.read(centurion_remaining_ms(deadline)) else {
            break;
        };
        let Some(payload) = centurion_payload(&raw) else {
            continue;
        };
        match centurion_bridge_reply(payload, bridge, index, function, need) {
            CenturionBridgeReply::Refused => return CenturionResult::Refused,
            CenturionBridgeReply::Off => return CenturionResult::Off,
            CenturionBridgeReply::Ack => acked = true,
            CenturionBridgeReply::Data(data) => return CenturionResult::Data(data),
            CenturionBridgeReply::Error => return CenturionResult::Error,
            CenturionBridgeReply::On | CenturionBridgeReply::Other => {}
        }
    }
    CenturionResult::Silent { acked }
}

/// 耳机离线（dongle 报 off / 拒绝 / ack 后不应答）时，再问桥状态确认连接数为 0。
fn centurion_settled<I: CenturionIo>(
    io: &mut I,
    bridge: u8,
    result: &CenturionResult,
    deadline: Instant,
) -> Option<CenturionBattery> {
    match result {
        CenturionResult::Off => return Some(CenturionBattery::Asleep),
        CenturionResult::Refused => {}
        CenturionResult::Silent { acked: true } => {}
        _ => return None,
    }
    let status = centurion_direct_request(io, bridge, 0, &[], deadline, 4, Some(bridge));
    match status {
        CenturionResult::Off => Some(CenturionBattery::Asleep),
        CenturionResult::Data(data) if data.len() >= 4 && data[2] == 0 && data[3] == 0 => {
            Some(CenturionBattery::Asleep)
        }
        _ => None,
    }
}

/// 一次完整只读电量读取：特性发现 → 电量读取（经桥时含桥确认/耳机应答/离线判定）。
fn centurion_read<I: CenturionIo>(
    io: &mut I,
    bridged: bool,
    timeout_ms: u64,
) -> CenturionBattery {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    if !bridged {
        let lookup = centurion_direct_request(
            io,
            0x00,
            0,
            &centurion_feature_params(LOGITECH_CENTURION_FEATURE_BATTERY),
            deadline,
            3,
            None,
        );
        let Some(index) = centurion_feature_index(&lookup) else {
            return CenturionBattery::Missing;
        };
        let read = centurion_direct_request(io, index, 0, &[], deadline, 1, None);
        return match read {
            CenturionResult::Data(data) => match centurion_soc(&data) {
                Some((level, charging)) => CenturionBattery::Level { level, charging },
                None => CenturionBattery::Missing,
            },
            _ => CenturionBattery::Missing,
        };
    }
    let bridge_lookup = centurion_direct_request(
        io,
        0x00,
        0,
        &centurion_feature_params(LOGITECH_CENTURION_FEATURE_BRIDGE),
        deadline,
        3,
        None,
    );
    let Some(bridge) = centurion_feature_index(&bridge_lookup) else {
        return CenturionBattery::Missing;
    };
    let lookup_deadline = centurion_bridge_step_deadline(deadline, Instant::now());
    let lookup = centurion_bridged_request(
        io,
        bridge,
        0x00,
        0,
        &centurion_feature_params(LOGITECH_CENTURION_FEATURE_BATTERY),
        lookup_deadline,
        3,
    );
    if let Some(settled) = centurion_settled(io, bridge, &lookup, deadline) {
        return settled;
    }
    let Some(battery) = centurion_feature_index(&lookup) else {
        return CenturionBattery::Missing;
    };
    let read_deadline = centurion_bridge_step_deadline(deadline, Instant::now());
    let read = centurion_bridged_request(io, bridge, battery, 0, &[], read_deadline, 1);
    if let Some(settled) = centurion_settled(io, bridge, &read, deadline) {
        return settled;
    }
    match read {
        CenturionResult::Data(data) => match centurion_soc(&data) {
            Some((level, charging)) => CenturionBattery::Level { level, charging },
            None => CenturionBattery::Missing,
        },
        _ => CenturionBattery::Missing,
    }
}

fn logitech_centurion_is_bridged(pid: &str) -> bool {
    matches!(
        pid.trim().to_ascii_uppercase().as_str(),
        "0B18" | "0B35" | "0B45"
    )
}

fn read_logitech_centurion(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut saw_asleep = false;
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let mut io = CenturionHandleIo {
            handle: &handle,
            in_len: usize::from(interface.in_len).max(LOGITECH_CENTURION_FRAME_LEN),
            out_len: usize::from(interface.out_len).max(LOGITECH_CENTURION_FRAME_LEN),
        };
        match centurion_read(
            &mut io,
            logitech_centurion_is_bridged(&interface.dev.pid),
            LOGITECH_CENTURION_TIMEOUT_MS,
        ) {
            CenturionBattery::Level { level, charging } => {
                return Some(ok_reading(level, charging));
            }
            CenturionBattery::Asleep => saw_asleep = true,
            CenturionBattery::Missing => {}
        }
    }
    saw_asleep.then_some(ReadResult {
        state: BatteryState::Sleep,
        level: None,
        charging: false,
    })
}

// ---- Bloody E-Signal（1956 接收器/有线，FF02:0001 写 Feature → FF01:0001 读 06 56 帧） ----

fn parse_bloody_report(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    if raw.len() < 4 || raw[0] != 0x06 || raw[1] != 0x56 {
        return None;
    }
    match raw[2] {
        0xFF => Some(None),
        level @ 1..=100 => Some(Some((level, raw[3] == 1 && level < 100))),
        _ => None,
    }
}

fn read_bloody_esignal(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let vid = dev.vid.to_ascii_uppercase();
    let interfaces = list_interfaces(0xFF00, true, false);
    const REQUESTS: [[u8; 9]; 2] = [
        [0, 0x80, 0, 0, 0, 0, 0, 0, 0x7F],
        [0, 0x80, 0xFF, 0, 0, 0, 0, 0, 0x80],
    ];
    for known in &profile.known_ids {
        let pid = known.pid.to_ascii_uppercase();
        if pid.is_empty() {
            continue;
        }
        let Some(command) = interfaces.iter().find(|interface| {
            interface.dev.vid == vid
                && interface.dev.pid == pid
                && interface.dev.usage_page == 0xFF02
                && interface.dev.usage == 0x0001
                && interface.feat_len == 9
                && matches_instance_for(&interface.dev, dev)
        }) else {
            continue;
        };
        let Some(status) = interfaces.iter().find(|interface| {
            interface.dev.vid == vid
                && interface.dev.pid == pid
                && interface.dev.usage_page == 0xFF01
                && interface.dev.usage == 0x0001
                && interface.in_len >= 4
                && interface.dev.instance == command.dev.instance
        }) else {
            continue;
        };
        let Some(output) = open_path_with(&command.dev.path, Access::Zero, false)
            .or_else(|| open_path_with(&command.dev.path, Access::Write, false))
        else {
            continue;
        };
        let Some(input) = open_path_with(&status.dev.path, Access::Read, true) else {
            continue;
        };
        drain_handle(&input, usize::from(status.in_len).max(4), 8);
        for _ in 0..3 {
            let mut sent = true;
            for request in &REQUESTS {
                if !set_feature_handle(&output, request, 9) {
                    sent = false;
                    break;
                }
            }
            if !sent {
                return None;
            }
            let deadline = Instant::now() + Duration::from_millis(700);
            loop {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let left = deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .clamp(1, u128::from(u32::MAX)) as u32;
                let Some(raw) = handle_read(&input, usize::from(status.in_len).max(4), left)
                else {
                    break;
                };
                match parse_bloody_report(&raw) {
                    Some(Some((level, charging))) => return Some(ok_reading(level, charging)),
                    Some(None) => return None,
                    None => {}
                }
            }
        }
    }
    None
}

// ---- Scyrox V12M（395A:0006，FF00:0002 64B 输出 08 01 读配置流） ----

fn scyrox_v12m_request() -> [u8; 64] {
    let mut request = [0u8; 64];
    request[0] = 0x08;
    request[1] = 0x01;
    request[63] = 0x09;
    request
}

enum ScyroxStep {
    Ignore,
    End,
    Reading(u8),
}

fn parse_scyrox_v12m(raw: &[u8]) -> ScyroxStep {
    if raw.len() != 64 || raw[0] != 0x08 || raw[1] != 0x01 {
        return ScyroxStep::Ignore;
    }
    if raw[3] == 0 {
        return ScyroxStep::End;
    }
    if raw[62] == 1 || raw[4] > 3 || raw[4] != raw[5] || !(1..=5).contains(&raw[7]) {
        return ScyroxStep::Ignore;
    }
    if raw[20] > 100 {
        return ScyroxStep::End;
    }
    ScyroxStep::Reading(raw[20])
}

fn read_scyrox_v12m(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        drain_handle(&handle, 64, 8);
        let request = scyrox_v12m_request();
        if !handle_write(&handle, &request, 500) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let left = deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, u128::from(u32::MAX)) as u32;
            let Some(raw) = handle_read(&handle, 64, left) else {
                break;
            };
            match parse_scyrox_v12m(&raw) {
                ScyroxStep::Reading(level) => return Some(ok_reading(level, false)),
                ScyroxStep::End => break,
                ScyroxStep::Ignore => {}
            }
        }
    }
    None
}

// ---- Areson 25A7 17B GetPower（Feature 写 FF02:0002 → Input 读 FF01:0000） ----

fn areson_request() -> [u8; 17] {
    let mut request = [0u8; 17];
    request[0] = 0x08;
    request[1] = 0x04;
    let sum = request[..16]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    request[16] = 0x55u8.wrapping_sub(sum);
    request
}

fn areson_xtrfy(raw: &[u8]) -> Option<(u8, bool)> {
    let at = |level: usize, charge: usize| -> Option<(u8, bool)> {
        let level = *raw.get(level)?;
        let charge = *raw.get(charge)?;
        ((1..=100).contains(&level) && charge <= 1).then_some((level, charge != 0))
    };
    match (raw.first(), raw.get(1)) {
        (Some(0x04), _) => at(5, 6).or_else(|| at(4, 5)),
        (_, Some(0x04)) => at(6, 7),
        _ => None,
    }
}

fn parse_areson_reply(raw: &[u8], xtrfy: bool) -> Option<(u8, bool)> {
    if raw.len() >= 17 {
        let frame = &raw[..17];
        let sum = frame.iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        if sum == 0x55 && frame[0] == 0x09 && frame[1] == 0x04 && frame[2] == 0 && frame[6] <= 10
        {
            return Some((frame[6] * 10, frame[7] != 0));
        }
    }
    if xtrfy {
        return areson_xtrfy(raw);
    }
    None
}

/// CompX Feature 17B 变体（iRocks M31R / DAREU EM901X / Sharkoon SGM50W）与 Areson 同帧同集合，
/// 仅回包判据不同：EM901X 口径要求 [0]=0x09 且 [2]=0；其它允许 08/09 且电量 1..=100。
fn parse_feature17_reply(raw: &[u8], em901x: bool) -> Option<(u8, bool)> {
    if raw.len() != 17 || raw[1] != 0x04 || raw[6] > 100 {
        return None;
    }
    let sum = raw.iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    if sum != 0x55 || raw[2..16].iter().all(|byte| *byte == 0) {
        return None;
    }
    let ok = if em901x {
        raw[0] == 0x09 && raw[2] == 0
    } else {
        (raw[0] == 0x08 || raw[0] == 0x09) && raw[6] >= 1 && raw[7] <= 1
    };
    ok.then_some((raw[6], raw[7] != 0))
}

fn compx_split_identity_request() -> [u8; 17] {
    let mut request = [0u8; 17];
    request[..10].copy_from_slice(&[0x08, 0x01, 0x00, 0x00, 0x00, 0x08, 0x4A, 0x2E, 0x45, 0x35]);
    request[16] = compx_checksum(&request[..16]);
    request
}

/// CompX Split 0x01 身份回包：`09 01 00 .. .. 08 .. .. .. .. .. <id0> <id1>`，
/// 电量帧整包和 0x55 且非回显；返回 [10..12]（40 01=AJAZZ AJ199、2A 02=Fallen Pantera Pro）。
fn parse_compx_split_identity(raw: &[u8]) -> Option<(u8, u8)> {
    let frame = if raw.len() >= 18 && raw[0] == 0 {
        &raw[1..17]
    } else if raw.len() >= 17 {
        &raw[..17]
    } else {
        return None;
    };
    if frame[0] != 0x09
        || frame[1] != 0x01
        || frame[2] != 0
        || frame[5] != 8
        || frame[2..16].iter().all(|byte| *byte == 0)
    {
        return None;
    }
    let sum = frame.iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    (sum == 0x55).then_some((frame[10], frame[11]))
}

pub fn read_compx_split_identity_for(vid: &str, pid: &str, instance: &str) -> Option<(u8, u8)> {
    let interfaces = list_interfaces(0xFF00, true, false);
    let command = interfaces.iter().find(|interface| {
        interface.dev.vid.eq_ignore_ascii_case(vid)
            && interface.dev.pid.eq_ignore_ascii_case(pid)
            && (instance.is_empty() || interface.dev.instance == instance)
            && interface.dev.usage_page == 0xFF02
            && interface.dev.usage == 0x0002
            && interface.feat_len >= 17
    })?;
    let input = interfaces.iter().find(|interface| {
        interface.dev.vid.eq_ignore_ascii_case(vid)
            && interface.dev.pid.eq_ignore_ascii_case(pid)
            && interface.dev.usage_page == 0xFF01
            && interface.dev.usage == 0x0000
            && interface.in_len >= 17
            && interface.dev.instance == command.dev.instance
    })?;
    let rx = open_path_with(&input.dev.path, Access::Read, true)?;
    let request = compx_split_identity_request();
    for attempt in 0..2 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(150));
        }
        drain_handle(&rx, usize::from(input.in_len).max(17), 8);
        if !set_feature_access(&command.dev.path, &request, 17, Access::Zero) {
            return None;
        }
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 150) as u32;
            let Some(raw) = handle_read(&rx, usize::from(input.in_len).max(17), left) else {
                break;
            };
            if let Some(identity) = parse_compx_split_identity(&raw) {
                return Some(identity);
            }
        }
    }
    None
}

fn read_areson_25a7(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let vid = dev.vid.to_ascii_uppercase();
    let pid = dev.pid.to_ascii_uppercase();
    let areson = profile.id == "areson-25a7";
    let interfaces = list_interfaces(0xFF00, true, false);
    let command = interfaces.iter().find(|interface| {
        interface.dev.vid == vid
            && interface.dev.pid == pid
            && (vid == "14A5" || interface.dev.interface_no == Some(1))
            && interface.dev.usage_page == 0xFF02
            && interface.dev.usage == 0x0002
            && interface.feat_len >= 17
            && matches_instance_for(&interface.dev, dev)
    })?;
    let input = interfaces.iter().find(|interface| {
        interface.dev.vid == vid
            && interface.dev.pid == pid
            && (vid == "14A5" || interface.dev.interface_no == Some(1))
            && interface.dev.usage_page == 0xFF01
            && interface.dev.usage == 0x0000
            && interface.in_len >= 17
            && interface.dev.instance == command.dev.instance
    })?;
    let rx = open_path_with(&input.dev.path, Access::Read, true)?;
    let request = areson_request();
    let xtrfy = areson && pid == "FA99";
    let em901x = !areson && vid == "260D";
    for attempt in 0..2 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(200));
        }
        drain_handle(&rx, usize::from(input.in_len).max(17), 8);
        if !set_feature_access(&command.dev.path, &request, 17, Access::Zero) {
            return None;
        }
        let deadline = Instant::now() + Duration::from_millis(1800);
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let left = deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, u128::from(u32::MAX)) as u32;
            let Some(raw) = handle_read(&rx, usize::from(input.in_len).max(17), left) else {
                break;
            };
            let parsed = if areson {
                parse_areson_reply(&raw, xtrfy)
            } else {
                parse_feature17_reply(&raw, em901x)
            };
            if let Some((level, charging)) = parsed {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

// ---- ATK Holtek（373B:100F/10D8/10F0/10F1/1178 等，FF10:0001 Feature 00 82 → Input 0x82） ----

fn atk_holtek_parse(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    if raw.len() < 9 || raw[0] != 0x82 || raw[1..].iter().all(|byte| *byte == 0) {
        return None;
    }
    if raw.len() >= 10 && raw[9] == 0 {
        return Some(None);
    }
    let battery = raw[8];
    let level = battery & 0x7F;
    if !(1..=100).contains(&level) {
        return Some(None);
    }
    Some(Some((level, battery & 0x80 != 0)))
}

fn read_atk_holtek(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let in_len = usize::from(interface.in_len);
        if in_len < 10 {
            continue;
        }
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        drain_handle(&handle, in_len, 8);
        let request = [0x00u8, 0x82, 0, 0, 0, 0, 0, 0, 0];
        if !set_feature_handle(&handle, &request, 9) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(1200);
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let left = deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, u128::from(u32::MAX)) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                break;
            };
            match atk_holtek_parse(strip_report_zero(&raw)) {
                Some(Some((level, charging))) => return Some(ok_reading(level, charging)),
                Some(None) => return None,
                None => {}
            }
        }
    }
    None
}

// ---- PMO / WOB RDR 键盘（36B0:3002 接收器 / 3004·302B·3009·3012 有线，FF60:0061 33/65B） ----

fn pmo_rdr_frame(command: u8, offset: u16, length: u8, report_bytes: usize) -> Vec<u8> {
    let mut frame = vec![0u8; report_bytes];
    frame[0] = 0x00;
    frame[1] = 0xAA;
    frame[2] = command;
    frame[3] = offset as u8;
    frame[4] = (offset >> 8) as u8;
    frame[5] = length;
    frame
}

fn pmo_rdr_valid(frame: &[u8], command: u8, offset: u16) -> bool {
    frame.len() >= 8
        && frame[0] == 0xAA
        && frame[1] == command
        && frame[2] == offset as u8
        && frame[3] == (offset >> 8) as u8
        && frame[7] == 0x55
}

fn pmo_rdr_known_model(frame: &[u8]) -> bool {
    if !pmo_rdr_valid(frame, 0x12, 0) || frame.len() < 20 {
        return false;
    }
    if matches!(frame[19], 101..=103 | 151) {
        return true;
    }
    frame[8] == 0xAA
        && frame[9] == 0xBB
        && u16::from_le_bytes([frame[10], frame[11]]) == 0x36B0
        && matches!(
            u16::from_le_bytes([frame[12], frame[13]]),
            0x3004 | 0x302B | 0x3009 | 0x3012
        )
}

fn pmo_rdr_exchange(
    handle: &Handle,
    command: u8,
    offset: u16,
    length: u8,
    report_bytes: usize,
) -> Option<Vec<u8>> {
    let request = pmo_rdr_frame(command, offset, length, report_bytes);
    if !handle_write(handle, &request, 500) {
        return None;
    }
    let payload_bytes = report_bytes - 1;
    let deadline = Instant::now() + Duration::from_millis(1000);
    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let left = deadline
            .saturating_duration_since(now)
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        let raw = handle_read(handle, report_bytes, left)?;
        let payload = strip_report_zero(&raw);
        if payload.len() != payload_bytes {
            continue;
        }
        if pmo_rdr_valid(payload, command, offset) {
            return Some(payload.to_vec());
        }
    }
}

/// PMO RDR 电量回包：电量 `[8]` 必须 1..=100；`[9]` 只校验 0/1，不能当充电标志（见调用处说明）。
fn parse_pmo_battery_level(frame: &[u8]) -> Option<u8> {
    if frame.len() < 10 {
        return None;
    }
    let level = frame[8];
    let charge = frame[9];
    ((1..=100).contains(&level) && charge <= 1).then_some(level)
}

fn read_pmo_rdr(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let pid = dev.pid.to_ascii_uppercase();
    for interface in custom_interfaces(dev, profile) {
        let report_bytes = usize::from(interface.out_len);
        if interface.in_len != interface.out_len || !matches!(report_bytes, 33 | 65) {
            continue;
        }
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        // 丢掉上一拍残留的旧应答，避免读到过期帧。
        drain_handle(&handle, report_bytes, 8);
        // 上游请求长度：默认 56 字节载荷；33 字节报告（32B 载荷）时钳到 26。
        let command_len = if report_bytes == 33 { 26u8 } else { 56u8 };
        // 唤醒中的链路可能漏掉第一帧 START（上游会重试一次并在失败后补 STOP）。
        let stop_frame = pmo_rdr_frame(0x11, 0, command_len, report_bytes);
        if pmo_rdr_exchange(&handle, 0x10, 0, command_len, report_bytes).is_none()
            && pmo_rdr_exchange(&handle, 0x10, 0, command_len, report_bytes).is_none()
        {
            let _ = handle_write(&handle, &stop_frame, 500);
            continue;
        }
        let mut reading = None;
        let mut identified = true;
        if pid == "3002" {
            identified = pmo_rdr_exchange(&handle, 0x12, 0, command_len, report_bytes)
                .is_some_and(|frame| pmo_rdr_known_model(&frame));
        }
        if identified
            && let Some(frame) = pmo_rdr_exchange(&handle, 0x30, 0, 24, report_bytes)
            && let Some(level) = parse_pmo_battery_level(&frame)
        {
            // 实机证据：#1330 P75 未插线 100% 时 [9]=0x01 导致误报充电；
            // krisgfx9 实测充电中的 Wave75 [9] 仍为 0x00。PMO 键盘该字节
            // 不能作为充电标志，只读取电量，充电状态保持未知（false）。
            reading = Some((level, false));
        }
        // STOP_COMM 只写不等回包。
        let _ = handle_write(&handle, &stop_frame, 500);
        if let Some((level, charging)) = reading {
            return Some(ok_reading(level, charging));
        }
        return None;
    }
    None
}

// ---- Turtle Beach Stealth 700 Gen 3（10F5:2251/2262/2253，FF13:0001 RACE + CoAP） ----

fn turtle_send_race(handle: &Handle, race: &[u8], out_len: usize) -> bool {
    let mut buffer = vec![0u8; 62];
    buffer[0] = 0x06;
    buffer[1] = race.len() as u8;
    let count = race.len().min(59);
    buffer[3..3 + count].copy_from_slice(&race[..count]);
    handle_write_sized(handle, &buffer, out_len.max(62), 500)
}

fn turtle_find_level(payload: &str) -> Option<u8> {
    if !payload.contains("\"GSI\"") {
        return None;
    }
    let key = "\"240\":\"";
    let bytes = payload.as_bytes();
    let mut found = None;
    let mut from = 0;
    while let Some(relative) = payload[from..].find(key) {
        let start = from + relative + key.len();
        let mut at = start;
        let mut value = 0i32;
        let mut digits = 0;
        while at < bytes.len() && bytes[at].is_ascii_digit() && digits < 4 {
            value = value * 10 + i32::from(bytes[at] - b'0');
            at += 1;
            digits += 1;
        }
        if digits > 0 && at < bytes.len() && bytes[at] == b'"' && value <= 100 {
            found = Some(value as u8);
        }
        from = start;
    }
    found
}

fn read_turtle_beach(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let in_len = usize::from(interface.in_len).max(8);
        let Some(write_handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let Some(read_handle) = open_path_with(&interface.dev.path, Access::Read, false)
            .or_else(|| open_path_with(&interface.dev.path, Access::Zero, false))
        else {
            continue;
        };
        for _ in 0..5 {
            let _ = get_input_report_handle(&read_handle, 0x07, in_len);
        }
        let out_len = usize::from(interface.out_len).max(62);
        if !turtle_send_race(&write_handle, &[0x05, 0x5A, 0x02, 0x00, 0x42, 0x99], out_len) {
            continue;
        }
        thread::sleep(Duration::from_millis(300));
        for _ in 0..5 {
            let _ = get_input_report_handle(&read_handle, 0x07, in_len);
        }
        if !turtle_send_race(
            &write_handle,
            &[
                0x05, 0x5A, 0x0A, 0x00, 0x02, 0x99, 0x40, 0x01, 0x00, 0x01, 0xB3, b'G', b'S', b'I',
            ],
            out_len,
        ) {
            continue;
        }
        let mut payload = String::new();
        for _ in 0..30 {
            thread::sleep(Duration::from_millis(30));
            let Some(report) = get_input_report_handle(&read_handle, 0x07, in_len) else {
                continue;
            };
            if report.len() < 3 || report[0] != 0x07 {
                continue;
            }
            let count = usize::from(report[1]).min(report.len() - 3);
            payload.push_str(&String::from_utf8_lossy(&report[3..3 + count]));
            if let Some(level) = turtle_find_level(&payload) {
                return Some(ok_reading(level, false));
            }
        }
    }
    None
}

// ---- iKF LinkCodec 耳机（38B1:3412/3419/341A，FF00:0001 输出 02 / 输入 03 64B） ----

fn ikf_linkcodec_request() -> Vec<u8> {
    const HEAD: [u8; 12] = [
        0x02, 0x55, 0x80, 0x00, 0x06, 0x00, 0xFF, 0x00, 0x02, 0xFA, 0x0C, 0xAA,
    ];
    let mut request = vec![0u8; 64];
    request[..12].copy_from_slice(&HEAD);
    request
}

fn parse_ikf_reply(raw: &[u8]) -> Option<u8> {
    let packet: Vec<u8> = if raw.len() >= 64 && raw[0] == 0x03 && raw[1] == 0x55 {
        raw[1..64].to_vec()
    } else if raw.len() >= 63 && raw[0] == 0x55 {
        raw[..63].to_vec()
    } else {
        return None;
    };
    if packet.len() < 5 || packet[0] != 0x55 {
        return None;
    }
    // 拒绝请求自身回显（传输层 payload 与请求一致）。
    if packet[..] == ikf_linkcodec_request()[1..64] {
        return None;
    }
    let flags = packet[1];
    if flags & 0x7F != 0 || flags & 0x80 == 0 {
        return None;
    }
    let total_len = usize::from(packet[3]) | (usize::from(packet[4]) << 8);
    let payload = &packet[5..];
    if total_len < 5 || total_len > payload.len() {
        return None;
    }
    let app = &payload[..total_len];
    let mut pos = 0;
    while pos < app.len() {
        if app[pos] != 0xFF {
            pos += 1;
            continue;
        }
        if pos + 5 > app.len() {
            break;
        }
        let data_len = usize::from(app[pos + 2]);
        let end = pos + 3 + data_len + 1;
        if end > app.len() {
            break;
        }
        if app[end - 1] != 0xAA {
            pos += 1;
            continue;
        }
        let body = &app[pos + 3..pos + 3 + data_len];
        pos = end;
        if body.is_empty() {
            continue;
        }
        let command = body[0];
        let command_payload = &body[1..];
        let values = if command == 0xFA {
            if command_payload.len() < 4 || command_payload[0] != 0x0C {
                continue;
            }
            &command_payload[1..]
        } else if command == 0x0C {
            if command_payload.len() < 3 {
                continue;
            }
            command_payload
        } else {
            continue;
        };
        let left = values[0];
        let right = values[1];
        if (1..=100).contains(&left) {
            return Some(left);
        }
        if left == 0 && (1..=100).contains(&right) {
            return Some(right);
        }
    }
    None
}

fn read_ikf_linkcodec(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        drain_handle(&handle, in_len, 8);
        let request = ikf_linkcodec_request();
        if !handle_write_sized(&handle, &request, out_len, 500) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(1000);
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let left = deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, u128::from(u32::MAX)) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                break;
            };
            if let Some(level) = parse_ikf_reply(&raw) {
                return Some(ok_reading(level, false));
            }
        }
    }
    None
}

// ---- Bytech / RK 有线 520B Feature 键盘（258A:005B RK987、014A R65 等） ----

fn bytech_wired_request(report_id: u8) -> Vec<u8> {
    let mut request = vec![0u8; 520];
    request[0] = report_id;
    request[1] = 0x87;
    request[4] = 0x01;
    request[6] = 0x02;
    request
}

fn parse_bytech_wired_reply(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() < 10 {
        return None;
    }
    let base = if (raw[0] == 0x06 || raw[0] == 0x09) && raw.len() >= 10 {
        1
    } else {
        0
    };
    if base + 9 > raw.len()
        || raw[base] != 0x87
        || raw[base + 1] != 0
        || raw[base + 2] != 0
    {
        return None;
    }
    let level = raw[base + 7];
    let flags = raw[base + 8];
    if flags & 0xEC != 0 || !(1..=100).contains(&level) {
        return None;
    }
    let charging = flags & 0xF0 != 0 || flags & 0x0F != 0;
    Some((level, charging))
}

fn read_bytech_wired(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let length = usize::from(interface.feat_len);
        if !(519..=520).contains(&length) {
            continue;
        }
        for report_id in [0x09u8, 0x06] {
            let request = bytech_wired_request(report_id);
            for attempt in 0..2 {
                if !set_feature_access(&interface.dev.path, &request, length, Access::Zero) {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
                let reply = read_feature(&interface.dev.path, report_id, length, Access::Zero)
                    .or_else(|| {
                        read_feature(&interface.dev.path, report_id, length, Access::Write)
                    });
                if let Some(reply) = reply
                    && let Some((level, charging)) = parse_bytech_wired_reply(&reply)
                {
                    return Some(ok_reading(level, charging));
                }
                if attempt == 0 {
                    thread::sleep(Duration::from_millis(30));
                }
            }
        }
    }
    None
}

/// VGN 周听 Pro：编号回包 `55 65 <level>` 或无编号 `65 <level>`；拒绝自身回显与 0%。
fn parse_vgn_zhouting(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() >= 3 && raw[0] == 0x55 && raw[1] == 0x65 {
        if raw[2] == 0x01 && raw[3..].iter().all(|byte| *byte == 0) {
            return (None, false);
        }
        let level = raw[2];
        return if (1..=100).contains(&level) {
            (Some(i64::from(level)), false)
        } else {
            (None, false)
        };
    }
    if raw.len() >= 2 && raw[0] == 0x65 {
        if raw[1] == 0x01 && raw[2..].iter().all(|byte| *byte == 0) {
            return (None, false);
        }
        let level = raw[1];
        return if (1..=100).contains(&level) {
            (Some(i64::from(level)), false)
        } else {
            (None, false)
        };
    }
    (None, false)
}

/// SKN 青龙 4.0：B4 06 电量帧（[20] 低 7 位电量、bit7 充电）或 B6 E2 状态帧
/// （[3] 链路 1、[4] 充电、[5] 电量；[3]=0 休眠）。
fn parse_skn_qinglong(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() >= 6 && raw[0] == 0xB6 && raw[1] == 0xE2 {
        if raw[3] != 1 {
            return (None, false);
        }
        let level = raw[5];
        return if (1..=100).contains(&level) {
            (Some(i64::from(level)), raw[4] == 1)
        } else {
            (None, false)
        };
    }
    if raw.len() >= 21 && raw[0] == 0xB4 && raw[1] == 0x06 {
        let level = raw[20] & 0x7F;
        if (1..=100).contains(&level) {
            return (Some(i64::from(level)), raw[20] & 0x80 != 0);
        }
    }
    (None, false)
}

/// Bytech 20B 键盘：校验 4A 01 00、数据长度 2..14、20B 回包校验和（允许尾字节 0），
/// 电量 [5] 1..100，flags 高四位 == 1 为充电。
fn parse_bytech_20b(raw: &[u8]) -> (Option<i64>, bool) {
    let base = if raw.len() >= 7 && raw[0] == 0x13 { 1 } else { 0 };
    if raw.len() < base + 6 {
        return (None, false);
    }
    if raw[base] != 0x4A || raw[base + 1] != 0x01 || raw[base + 2] != 0x00 {
        return (None, false);
    }
    let data_len = raw[base + 3] & 0x0F;
    if !(2..=14).contains(&data_len) {
        return (None, false);
    }
    if raw.len() >= 20 && raw[19] != 0 {
        let sum = raw[..19]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        if raw[19] != sum {
            return (None, false);
        }
    }
    let level = raw[base + 4];
    let flags = raw[base + 5];
    if !(1..=100).contains(&level) {
        return (None, false);
    }
    (Some(i64::from(level)), flags & 0xF0 == 0x10)
}

// ---- WOB Rainy75 V2 被动帧（36B0:3071 / 3075，FF60:0061 257B） ----

fn parse_rainy75_v2(raw: &[u8]) -> (Option<i64>, bool) {
    let r = strip_report_zero(raw);
    let Some(&length_byte) = r.get(2) else {
        return (None, false);
    };
    let length = if length_byte == 0 {
        0x06
    } else {
        usize::from(length_byte)
    };
    if r.len() < length
        || !matches!(length, 0x06 | 0x0A | 0x0E)
        || r.len() < 5
        || r[0] != 0xBE
        || r[1] != 0xBB
        || r.get(length - 1) != Some(&0xED)
    {
        return (None, false);
    }
    let level = r[3];
    let state = r[4];
    if !(1..=100).contains(&level) || state > 2 {
        return (None, false);
    }
    (Some(i64::from(level)), state == 2)
}

// ---- WLmouse Gen.1 Beast X 4K（36A7:A887 / A888，FF1C:0092 报告 04） ----

// ---- Akko Verge S9 Ultra（36EB:1087，报告 2 64B，自研 CRC） ----

/// Akko 的帧校验：右移 + 0x8005（非标准反射多项式），大端存于帧尾 [62..64]。
fn crc16_akko(bytes: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for byte in bytes {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x8005
            } else {
                crc >> 1
            };
        }
    }
    crc
}

fn akko_request(command: u8) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[0] = 0x02;
    frame[1] = command;
    frame[2] = 0x01;
    let crc = crc16_akko(&frame[..62]);
    frame[62] = (crc >> 8) as u8;
    frame[63] = crc as u8;
    frame
}

fn akko_valid_reply(raw: &[u8], command: u8) -> bool {
    raw.len() >= 64
        && raw[0] == 0x02
        && raw[1] == command
        && raw[2] == 0x01
        && ((u16::from(raw[62]) << 8) | u16::from(raw[63])) == crc16_akko(&raw[..62])
}

fn parse_akko_link(raw: &[u8]) -> Option<bool> {
    if raw.len() < 64 || !akko_valid_reply(raw, 0x10) {
        return None;
    }
    match raw[4] {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

fn parse_akko_battery(raw: &[u8]) -> Option<u8> {
    if raw.len() < 64 || !akko_valid_reply(raw, 0x12) {
        return None;
    }
    (1..=100).contains(&raw[4]).then_some(raw[4])
}

fn akko_ask(handle: &Handle, command: u8) -> Option<Vec<u8>> {
    for attempt in 0..2 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(50));
        }
        drain_handle(handle, 64, 4);
        let request = akko_request(command);
        if !handle_write(handle, &request, 400) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(400);
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let left = deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, u128::from(u32::MAX)) as u32;
            let Some(raw) = handle_read(handle, 64, left) else {
                break;
            };
            if akko_valid_reply(&raw, command) {
                return Some(raw);
            }
        }
    }
    None
}

fn read_akko_s9(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let Some(link) = akko_ask(&handle, 0x10) else {
            continue;
        };
        if parse_akko_link(&link) != Some(true) {
            return None;
        }
        let Some(reply) = akko_ask(&handle, 0x12) else {
            continue;
        };
        if let Some(level) = parse_akko_battery(&reply) {
            return Some(ok_reading(level, false));
        }
        return None;
    }
    None
}

fn wlmouse_4k_request(with_crc: bool) -> [u8; 64] {
    let mut request = [0u8; 64];
    request[0] = 0x04;
    request[3] = 0x1A;
    if with_crc {
        let crc = crc16_modbus(&request[3..32]);
        request[1] = crc as u8;
        request[2] = (crc >> 8) as u8;
    }
    request
}

fn parse_wlmouse_4k(raw: &[u8]) -> Option<(u8, bool)> {
    let r = strip_report_zero(raw);
    if r.len() < 32 || r[0] != 0x04 || r[3] != 0x1A {
        return None;
    }
    let stored = u16::from_le_bytes([r[1], r[2]]);
    if stored != 0 && stored != crc16_modbus(&r[3..32]) {
        return None;
    }
    let level = r[8];
    if !(1..=100).contains(&level) {
        return None;
    }
    Some((level, r[9] != 0))
}

fn read_wlmouse_gen1(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        for with_crc in [false, true] {
            drain_handle(&handle, in_len, 8);
            let request = wlmouse_4k_request(with_crc);
            if !handle_write_sized(&handle, &request, out_len, 350) {
                break;
            }
            let deadline = Instant::now() + Duration::from_millis(350);
            loop {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let left = deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .clamp(1, u128::from(u32::MAX)) as u32;
                let Some(raw) = handle_read(&handle, in_len, left) else {
                    break;
                };
                if let Some((level, charging)) = parse_wlmouse_4k(&raw) {
                    return Some(ok_reading(level, charging));
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// COMMUNITY12：阶段 A 剩余候选（鼠标/键盘/耳机家族，来源 ferloom / krisgfx9 /
// battery-hub / wushuai 等上游源码移植；仅只读查询，Windows HID 语义按我方驱动统一）
// ---------------------------------------------------------------------------

fn read_feature_compat(path: &str, report_id: u8, length: usize) -> Option<Vec<u8>> {
    read_feature(path, report_id, length, Access::Zero)
        .or_else(|| read_feature(path, report_id, length, Access::Write))
}

fn parse_waizowl_ogm(raw: &[u8], cmd0: u8) -> Option<(u8, bool)> {
    let raw = strip_report_zero(raw);
    if raw.len() < 7 || raw[0] != cmd0 || raw[1] != 0 || raw[2] != 0x8C {
        return None;
    }
    let level = raw[6];
    (1..=100).contains(&level).then_some((level, raw[5] == 1))
}

fn waizowl_request(cmd: [u8; 4]) -> [u8; 65] {
    let mut frame = [0u8; 65];
    frame[1..5].copy_from_slice(&cmd);
    let sum: u32 = frame[1..64].iter().map(|&byte| u32::from(byte)).sum();
    frame[64] = (0xA1u32.wrapping_sub(sum) & 0xFF) as u8;
    frame
}

fn read_waizowl_ogm(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let cable = matches!(dev.pid.to_ascii_uppercase().as_str(), "07A0" | "072D");
    let cmd = if cable {
        [0x01, 0x00, 0x81, 0x01]
    } else {
        [0x41, 0x00, 0x81, 0x01]
    };
    let request = waizowl_request(cmd);
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(65);
        let out_len = usize::from(interface.out_len).max(65);
        for _ in 0..2 {
            drain_handle(&handle, in_len, 4);
            if !handle_write_sized(&handle, &request, out_len, 150) {
                continue;
            }
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline && !read_should_abort() {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 100) as u32;
                if let Some(raw) = handle_read(&handle, in_len, left)
                    && let Some((level, charging)) = parse_waizowl_ogm(&raw, cmd[0])
                {
                    return Some(ok_reading(level, charging));
                }
            }
        }
    }
    None
}

fn parse_raigor_status(raw: &[u8]) -> Option<u8> {
    if raw.len() < 8 || raw[0] != 0xB5 {
        return None;
    }
    if raw[1] == 0x05 && raw[2] == 0x94 && raw[3] == 0x04 && raw[6] <= 100 {
        Some(raw[6])
    } else if raw[1] == 0x67 && raw[7] <= 100 {
        Some(raw[7])
    } else {
        None
    }
}

fn read_raigor_mouse(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    const REQUEST: [u8; 8] = [0xB5, 0x05, 0, 0, 0, 0, 0, 0];
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(8);
        let out_len = usize::from(interface.out_len).max(8);
        drain_handle(&handle, in_len, 4);
        if !handle_write_sized(&handle, &REQUEST, out_len, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(1200);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                continue;
            };
            let Some(status) = parse_raigor_status(&raw) else {
                continue;
            };
            if status == 0 || status == 0x40 {
                return None;
            }
            return Some(ok_reading(status, false));
        }
    }
    None
}

fn parse_havit_dexp(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    if raw.len() < 20 || raw[0] != 0x0E || raw[1] != 0x20 {
        return None;
    }
    let level = raw[8] & 0x7F;
    let online = raw[9] & 0x80 != 0;
    Some((online && level <= 100).then_some((level, raw[8] & 0x80 != 0)))
}

fn read_havit_dexp(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut request = [0u8; 16];
    request[0] = 0x0E;
    request[1] = 0x20;
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(20);
        let out_len = usize::from(interface.out_len).max(16);
        for _ in 0..2 {
            drain_handle(&handle, in_len, 4);
            if !handle_write_sized(&handle, &request, out_len, 300) {
                break;
            }
            let deadline = Instant::now() + Duration::from_millis(1000);
            let mut answered = false;
            while Instant::now() < deadline && !read_should_abort() {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 200) as u32;
                let Some(raw) = handle_read(&handle, in_len, left) else {
                    continue;
                };
                let Some(parsed) = parse_havit_dexp(&raw) else {
                    continue;
                };
                answered = true;
                if let Some((level, charging)) = parsed {
                    return Some(ok_reading(level, charging));
                }
                break;
            }
            if answered {
                return None;
            }
        }
    }
    None
}

fn parse_elan_000a(raw: &[u8]) -> Option<(u8, bool)> {
    let raw = strip_report_zero(raw);
    if raw.len() < 12 || raw[0] != 0x04 {
        return None;
    }
    if raw[2] == 1 && raw[3] == 1 {
        if raw[1] > 1 || raw[4] > 100 || raw[5] > 1 {
            return None;
        }
        return (raw[1] == 1).then_some((raw[4], raw[5] == 1));
    }
    if raw[1..4].iter().any(|&byte| byte != 0) && raw[4] <= 100 {
        return Some((raw[4], false));
    }
    None
}

fn read_elan_000a(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Read, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(32);
        let deadline = Instant::now() + Duration::from_millis(2500);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 300) as u32;
            if let Some(raw) = handle_read(&handle, in_len, left)
                && let Some((level, charging)) = parse_elan_000a(&raw)
            {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

fn dareu_togran_request_with_report(report: u8, slot: u8, cmd: [u8; 3]) -> [u8; 65] {
    let mut request = [0u8; 65];
    request[..5].copy_from_slice(&[report, slot << 4, cmd[0], cmd[1], cmd[2]]);
    request
}

#[cfg(test)]
fn dareu_togran_request(slot: u8, cmd: [u8; 3]) -> [u8; 65] {
    dareu_togran_request_with_report(0x0A, slot, cmd)
}

fn dareu_togran_answered_with_report(
    raw: &[u8],
    report: u8,
    target: u8,
    cmd: [u8; 3],
) -> bool {
    raw.len() >= 11
        && raw[0] == report
        && raw[1] & 0x0F == 2
        && raw[1] & 0xF0 == target
        && raw[3] == cmd[1]
        && raw[4] == cmd[2]
}

#[cfg(test)]
fn dareu_togran_answered(raw: &[u8], cmd: [u8; 3]) -> bool {
    let target = raw.get(1).copied().unwrap_or(0) & 0xF0;
    dareu_togran_answered_with_report(raw, 0x0A, target, cmd)
}

/// BrimDeck Dareu.cs：260D:0037/0042/0112/0211/1131 是接收器（slot1 查询），
/// 其余 Models PID 是线材（target 0，直接查询）；0078 A75 PRO 线材走另一套固件，不直接查询。
fn dareu_togran_is_cable(pid: &str) -> bool {
    !matches!(
        pid.to_ascii_uppercase().as_str(),
        "0037" | "0042" | "0112" | "0211" | "1131" | "0078"
    )
}

fn dareu_togran_slots(raw: &[u8]) -> Vec<u8> {
    let count = usize::from(raw[7]).min(5);
    (0..count)
        .filter(|index| raw.get(8 + 3 * index).is_some_and(|&present| present != 0))
        .map(|index| index as u8 + 1)
        .collect()
}

fn dareu_togran_battery(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() < 10 {
        return None;
    }
    let max = if raw[9] == 0 { 100 } else { i32::from(raw[9]) };
    let level = i32::from(raw[8]);
    (level <= max).then(|| (((level * 100 / max).min(100)) as u8, raw[7] == 1))
}

fn dareu_togran_query_report(
    path: &str,
    report: u8,
    slot: u8,
    cmd: [u8; 3],
) -> Option<Vec<u8>> {
    let request = dareu_togran_request_with_report(report, slot, cmd);
    if !set_feature_access(path, &request, 65, Access::Zero) {
        return None;
    }
    for _ in 0..15 {
        thread::sleep(Duration::from_millis(30));
        if let Some(reply) = read_feature_compat(path, report, 65)
            && dareu_togran_answered_with_report(&reply, report, slot << 4, cmd)
        {
            return Some(reply);
        }
    }
    None
}

fn read_dareu_togran(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    const PAIRED: [u8; 3] = [0x06, 0x00, 0xA0];
    const BATTERY: [u8; 3] = [0x04, 0x07, 0x80];
    let cable = dareu_togran_is_cable(&dev.pid);
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        // Hs 固件用 report 0x0A，Tg 固件用 report 0；按 BrimDeck 先 0A 后 0。
        for report in [0x0A, 0x00] {
            let slots = if cable {
                vec![0]
            } else {
                let Some(paired) = dareu_togran_query_report(path, report, 0, PAIRED) else {
                    continue;
                };
                dareu_togran_slots(&paired)
            };
            for slot in slots {
                if let Some(reply) = dareu_togran_query_report(path, report, slot, BATTERY)
                    && let Some((level, charging)) = dareu_togran_battery(&reply)
                {
                    return Some(ok_reading(level, charging));
                }
            }
        }
    }
    None
}

fn parse_keychron_nape_slot(raw: &[u8]) -> Option<bool> {
    let raw = strip_report_zero(raw);
    if raw.len() < 17 || raw[0] != 0xB2 {
        return None;
    }
    Some([2usize, 7, 12].iter().any(|&offset| {
        u16::from_be_bytes([raw[offset + 2], raw[offset + 3]]) == 0x4004 && raw[offset + 4] == 1
    }))
}

fn parse_keychron_nape_battery(raw: &[u8]) -> Option<(u8, bool)> {
    let raw = strip_report_zero(raw);
    (raw.len() >= 4 && raw[0] == 0xA7 && raw[1] == 0x31 && raw[2] <= 100)
        .then(|| (raw[2], raw[3] != 0))
}

fn keychron_nape_query(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    cmd: &[u8],
    parse: fn(&[u8]) -> Option<bool>,
) -> Option<bool> {
    let mut frame = [0u8; 33];
    frame[1..=cmd.len()].copy_from_slice(cmd);
    drain_handle(handle, in_len, 4);
    if !handle_write_sized(handle, &frame, out_len.max(33), 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 100) as u32;
        if let Some(raw) = handle_read(handle, in_len.max(33), left)
            && let Some(value) = parse(&raw)
        {
            return Some(value);
        }
    }
    None
}

fn keychron_nape_battery_query(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
) -> Option<(u8, bool)> {
    let mut frame = [0u8; 33];
    frame[1] = 0xA7;
    frame[2] = 0x31;
    drain_handle(handle, in_len, 4);
    if !handle_write_sized(handle, &frame, out_len.max(33), 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 100) as u32;
        if let Some(raw) = handle_read(handle, in_len.max(33), left)
            && let Some(value) = parse_keychron_nape_battery(&raw)
        {
            return Some(value);
        }
    }
    None
}

fn parse_keychron_nape_slot_bool(raw: &[u8]) -> Option<bool> {
    parse_keychron_nape_slot(raw)
}

fn hyperx_cloud2_request(cmd: u8) -> [u8; 62] {
    let mut request = [0u8; 62];
    request[..16].copy_from_slice(&[
        0x06, 0x00, 0x02, 0x00, 0x9A, 0x00, 0x00, 0x68, 0x4A, 0x8E, 0x0A, 0x00, 0x00, 0x00,
        0xBB, cmd,
    ]);
    request
}

fn hyperx_cloud2_is_reply(raw: &[u8], cmd: u8) -> bool {
    raw.len() >= 8 && raw[0] == 0x0B && raw[2] == 0xBB && raw[3] == cmd
}

fn hyperx_cloud2_ask(handle: &Handle, in_len: usize, out_len: usize, cmd: u8) -> Option<Vec<u8>> {
    let request = hyperx_cloud2_request(cmd);
    drain_handle(handle, in_len, 4);
    if !handle_write_sized(handle, &request, out_len.max(62), 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(1000);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 150) as u32;
        if let Some(raw) = handle_read(handle, in_len.max(8), left)
            && hyperx_cloud2_is_reply(&raw, cmd)
        {
            return Some(raw);
        }
    }
    None
}

fn read_hyperx_cloud2_kingston(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(8);
        let out_len = usize::from(interface.out_len).max(62);
        let Some(reply) = hyperx_cloud2_ask(&handle, in_len, out_len, 0x02) else {
            continue;
        };
        let Some(level) = reply.get(7).copied().filter(|&level| level <= 100) else {
            continue;
        };
        let charging = hyperx_cloud2_ask(&handle, in_len, out_len, 0x03)
            .is_some_and(|reply| reply.get(4) == Some(&1));
        return Some(ok_reading(level, charging));
    }
    None
}

// ---- Poly / Plantronics BT600（047F:02EE/02F7，FFA2:0003 report 07 多步 hello） ----

fn poly_frame(op: u8, pair: (u8, u8), address: u8) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[..11].copy_from_slice(&[
        0x07,
        0x01,
        0x01,
        0x10,
        if op == 0x02 { 0x06 } else { 0x07 },
        address,
        0,
        0,
        op,
        pair.0,
        pair.1,
    ]);
    frame
}

fn poly_is_reply(raw: &[u8], op: u8, pair: (u8, u8), address: u8) -> bool {
    raw.len() > 10
        && raw[..4] == [0x07, 0x01, 0x01, 0x10]
        && raw[5] == address
        && raw[8] == op
        && raw[9] == pair.0
        && raw[10] == pair.1
}

fn poly_battery(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() < 14 || !poly_is_reply(raw, 0x03, (0x0A, 0x1A), 0x02) {
        return None;
    }
    let level = i32::from(raw[11]);
    let count = i32::from(raw[12]);
    (count >= 2 && level < count)
        .then(|| (((level * 100 / (count - 1)).clamp(0, 100)) as u8, raw[13] != 0))
}

fn poly_wait(
    handle: &Handle,
    in_len: usize,
    check: impl Fn(&[u8]) -> bool,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_millis(1000);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 200) as u32;
        let Some(raw) = handle_read(handle, in_len.max(64), left) else {
            continue;
        };
        if check(&raw) {
            return Some(raw);
        }
    }
    None
}

fn read_poly_bt600(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        drain_handle(&handle, in_len, 8);
        let nudge = [0x06u8, 0x01];
        let _ = handle_write_sized(&handle, &nudge, out_len, 300);
        let _ = handle_write_sized(&handle, &poly_frame(0x01, (0x01, 0x02), 0x00), out_len, 300);
        let _ = poly_wait(&handle, in_len, |raw| {
            poly_is_reply(raw, 0x08, (0x01, 0x02), 0x00)
        });
        if !handle_write_sized(&handle, &poly_frame(0x01, (0x01, 0x02), 0x20), out_len, 300) {
            continue;
        }
        if poly_wait(&handle, in_len, |raw| {
            poly_is_reply(raw, 0x08, (0x01, 0x02), 0x02)
        })
        .is_none()
        {
            continue;
        }
        if !handle_write_sized(&handle, &poly_frame(0x02, (0x0A, 1), 0x20), out_len, 300) {
            continue;
        }
        if let Some(level) = poly_wait(&handle, in_len, |raw| {
            poly_is_reply(raw, 0x03, (0x0A, 1), 0x02)
        })
        .and_then(|raw| poly_battery(&raw))
        {
            return Some(ok_reading(level.0, level.1));
        }
    }
    None
}

fn parse_xiaomi_mouse2(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    if raw.len() < 6 || raw[0] != 0x05 || raw[1] & 0x0F != 1 || raw[2] != 0x16 {
        return None;
    }
    match raw[1] >> 4 {
        0 if raw[3] >= 2 && (1..=4).contains(&raw[4]) && raw[5] <= 100 => {
            Some(Some((raw[5], matches!(raw[4], 2 | 4))))
        }
        1 => Some(None),
        _ => None,
    }
}

fn read_xiaomi_mouse2(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut request = [0u8; 64];
    request[..3].copy_from_slice(&[0x05, 0x01, 0x16]);
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        if !set_feature_access(path, &request, 64, Access::Zero) {
            continue;
        }
        for _ in 0..5 {
            thread::sleep(Duration::from_millis(50));
            let Some(reply) = read_feature_compat(path, 0x05, 64) else {
                continue;
            };
            match parse_xiaomi_mouse2(&reply) {
                Some(Some((level, charging))) => return Some(ok_reading(level, charging)),
                Some(None) => continue,
                None => continue,
            }
        }
    }
    None
}

fn parse_royal_kludge(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    if raw.len() < 11 || raw[0] & 0x1F != 1 || raw[1] & 0x0F != 1 || raw[2] != 2 {
        return None;
    }
    if raw[3] & 0x10 == 0 {
        return Some(None);
    }
    let percent = u16::from_le_bytes([raw[6], raw[7]]);
    if percent > 100 {
        return Some(None);
    }
    Some(Some((percent as u8, raw[10] != 0)))
}

fn read_royal_kludge(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    const REQUEST: [u8; 5] = [0x00, 0x01, 0x01, 0x02, 0x01];
    let cable = matches!(dev.pid.to_ascii_uppercase().as_str(), "00A5" | "00E5");
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(65);
        let out_len = usize::from(interface.out_len).max(65);
        for _ in 0..3 {
            drain_handle(&handle, in_len, 4);
            if !handle_write_sized(&handle, &REQUEST, out_len, 200) {
                break;
            }
            let deadline = Instant::now() + Duration::from_millis(600);
            let mut answered = false;
            while Instant::now() < deadline && !read_should_abort() {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 150) as u32;
                let Some(raw) = handle_read(&handle, in_len, left) else {
                    continue;
                };
                let raw = strip_report_zero(&raw);
                let Some(parsed) = parse_royal_kludge(raw) else {
                    continue;
                };
                answered = true;
                if let Some((level, plugged)) = parsed {
                    return Some(ok_reading(level, plugged || cable));
                }
                break;
            }
            if answered {
                break;
            }
        }
    }
    None
}

fn parse_niceboy_zircon(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    if raw.len() < 7 || raw[0] != 0x05 || raw[2] != 0xFA || raw[3] != 0x48 {
        return None;
    }
    if raw[4] | raw[5] | raw[6] == 0 {
        return Some(None);
    }
    let raw_mv = i32::from(raw[4]) | (i32::from(raw[5]) << 8);
    let mv = raw_mv * 990 / 240;
    const MV: [i32; 9] = [4200, 4100, 4000, 3900, 3800, 3700, 3500, 3400, 3200];
    const PCT: [u8; 9] = [100, 90, 80, 70, 60, 50, 40, 30, 20];
    let percent = MV
        .iter()
        .zip(PCT)
        .find(|(threshold, _)| mv >= **threshold)
        .map_or(10, |(_, percent)| percent);
    Some(Some((percent, raw[6] != 0)))
}

fn read_niceboy_zircon(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    const REQUEST: [u8; 4] = [0x05, 0x24, 0xFA, 0x48];
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(33);
        let out_len = usize::from(interface.out_len).max(33);
        drain_handle(&handle, in_len, 4);
        if !handle_write_sized(&handle, &REQUEST, out_len, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 150) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                continue;
            };
            if let Some(parsed) = parse_niceboy_zircon(&raw) {
                return parsed.map(|(level, charging)| ok_reading(level, charging));
            }
        }
    }
    None
}

fn parse_ajazz_5c2f(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    let raw = strip_report_zero(raw);
    if raw.len() < 32 || raw[0] != 0x10 {
        return None;
    }
    match raw[1] {
        2 => Some(None),
        0 if raw[3] != 0
            && raw[4..31].iter().fold(0u8, |acc, &byte| acc.wrapping_add(byte)) == raw[31] =>
        {
            if raw[14] == 0 {
                Some(None)
            } else {
                (raw[13] <= 100).then(|| Some((raw[13], raw[12] == 1)))
            }
        }
        _ => None,
    }
}

fn read_ajazz_5c2f(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut request = [0u8; 33];
    request[1] = 0x10;
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(33);
        let out_len = usize::from(interface.out_len).max(33);
        for _ in 0..3 {
            drain_handle(&handle, in_len, 4);
            if !handle_write_sized(&handle, &request, out_len, 250) {
                continue;
            }
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline && !read_should_abort() {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 100) as u32;
                let Some(raw) = handle_read(&handle, in_len, left) else {
                    continue;
                };
                if let Some(parsed) = parse_ajazz_5c2f(&raw) {
                    return parsed.map(|(level, charging)| ok_reading(level, charging));
                }
            }
        }
    }
    None
}

// ---- AJAZZ AHUB（363C:EDxx/FCxx/EFxx，FFA0:0002，64B 报告 0B/0A） ----

const AJAZZ_AHUB_TIMEOUT_MS: u64 = 800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AhubReply {
    Level { level: u8, charging: bool },
    Asleep,
}

/// BrimDeck AjazzDevices.AhubRequest：64B 输出报告，byte0=报告 ID 0B、byte1=命令。
fn ajazz_ahub_request(command: u8) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[0] = 0x0B;
    frame[1] = command;
    frame
}

/// BrimDeck AjazzDevices.AhubAnswer：输入报告 0A <cmd> <len!=0> <result=0>，长度足够。
fn ajazz_ahub_answer(raw: &[u8], command: u8, length: usize) -> bool {
    raw.len() >= length
        && raw[0] == 0x0A
        && raw[1] == command
        && raw[2] != 0
        && raw[3] == 0x00
}

/// BrimDeck AjazzDevices.AhubAwake：14 应答 0A 14 <len> <result=0> <awake，0 休眠>。
fn parse_ajazz_ahub_awake(raw: &[u8]) -> Option<bool> {
    ajazz_ahub_answer(raw, 0x14, 5).then(|| raw[4] != 0)
}

/// BrimDeck AjazzDevices.AhubBattery：13 应答 0A 13 <len> <result=0> … [17]=充电(1) [18]=电量
/// [20]=接收器可及鼠标(1)；接收器收到 [20]!=1 视为休眠。电量不在 1..=100 返回 None。
fn parse_ajazz_ahub_battery(raw: &[u8], receiver: bool) -> Option<AhubReply> {
    if !ajazz_ahub_answer(raw, 0x13, 21) {
        return None;
    }
    if receiver && raw[20] != 1 {
        return Some(AhubReply::Asleep);
    }
    (1..=100).contains(&raw[18]).then(|| AhubReply::Level {
        level: raw[18],
        charging: raw[17] == 1,
    })
}

/// BrimDeck AjazzDevices.IsAhubCable：每个型号组的第一个 PID 为线材，无需 14 休眠门控。
fn ajazz_ahub_is_cable(pid: &str) -> bool {
    matches!(
        pid.trim().to_ascii_uppercase().as_str(),
        "ED01" | "ED50"
            | "ED03"
            | "ED06"
            | "ED07"
            | "ED09"
            | "ED0B"
            | "ED1B"
            | "ED1D"
            | "ED25"
            | "ED52"
            | "ED54"
            | "ED56"
            | "ED58"
            | "ED5A"
            | "ED5C"
            | "ED5E"
            | "ED0E"
            | "ED10"
            | "ED27"
            | "ED29"
            | "ED21"
            | "ED12"
            | "ED15"
            | "ED17"
            | "ED2B"
            | "EF01"
    )
}

fn ajazz_ahub_ask<T>(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    command: u8,
    parse: impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    drain_handle(handle, in_len, 8);
    let request = ajazz_ahub_request(command);
    if !handle_write_sized(handle, &request, out_len, 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(AJAZZ_AHUB_TIMEOUT_MS);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 150) as u32;
        let Some(raw) = handle_read(handle, in_len, left) else {
            continue;
        };
        if let Some(parsed) = parse(&raw) {
            return Some(parsed);
        }
    }
    None
}

fn read_ajazz_ahub(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let cable = ajazz_ahub_is_cable(&dev.pid);
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(21);
        let out_len = usize::from(interface.out_len).max(64);
        if !cable {
            // 接收器先问 14 是否唤醒；休眠/无有效应答则不再请求 13。
            let Some(awake) =
                ajazz_ahub_ask(&handle, in_len, out_len, 0x14, parse_ajazz_ahub_awake)
            else {
                continue;
            };
            if !awake {
                return Some(ReadResult {
                    state: BatteryState::Sleep,
                    level: None,
                    charging: false,
                });
            }
        }
        for attempt in 0..2 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(30));
            }
            match ajazz_ahub_ask(&handle, in_len, out_len, 0x13, |raw| {
                parse_ajazz_ahub_battery(raw, !cable)
            }) {
                Some(AhubReply::Level { level, charging }) => {
                    return Some(ok_reading(level, charging));
                }
                Some(AhubReply::Asleep) => {
                    return Some(ReadResult {
                        state: BatteryState::Sleep,
                        level: None,
                        charging: false,
                    });
                }
                None => {}
            }
        }
    }
    None
}

// ---- Alienware Pro Wireless 键盘（413C:211D，FF00:0001 接口 1，Feature 65B，FeatureListen） ----

const ALIENWARE_PRO_TIMEOUT_MS: u64 = 800;

/// BrimDeck Alienware.Battery：去掉可能的前导 0 报告 ID 后，0E A1 <percent 1..100> <state>，
/// state 0x04 充电 / 0x00 电池；其他帧拒绝。
fn parse_alienware_pro(raw: &[u8]) -> Option<(u8, bool)> {
    let r = strip_report_zero(raw);
    (r.len() >= 4 && r[0] == 0x0E && r[1] == 0xA1 && (1..=100).contains(&r[2]))
        .then(|| (r[2], r[3] == 0x04))
}

fn read_alienware_pro(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut request = [0u8; 65];
    request[1] = 0x0E;
    request[2] = 0xA1;
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(5);
        let feat_len = usize::from(interface.feat_len).max(65);
        drain_handle(&handle, in_len, 8);
        if !set_feature_handle(&handle, &request, feat_len) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(ALIENWARE_PRO_TIMEOUT_MS);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 150) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                continue;
            };
            if let Some((level, charging)) = parse_alienware_pro(&raw) {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

fn parse_hyperx_haste(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    let raw = strip_report_zero(raw);
    if raw.len() < 6 || raw[0] != 0x51 || raw[1..].iter().all(|&byte| byte == 0) {
        return None;
    }
    Some(
        (1..=100)
            .contains(&raw[4])
            .then(|| (raw[4], matches!(raw[5], 1..=2))),
    )
}

fn parse_hyperx_dart(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    let raw = strip_report_zero(raw);
    if raw.len() < 6 || raw[0] != 0x51 {
        return None;
    }
    Some((raw[1..4] == [0, 0, 3] && raw[4] <= 100).then(|| (raw[4], raw[5] == 1)))
}

fn read_hyperx_dart_or_haste(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let pid = dev.pid.to_ascii_uppercase();
    let dart = matches!(pid.as_str(), "16E1" | "16E2");
    let request = [0x00u8, 0x51];
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(6);
        let out_len = usize::from(interface.out_len).max(2);
        drain_handle(&handle, in_len, 4);
        if !handle_write_sized(&handle, &request, out_len, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(1000);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 150) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                continue;
            };
            let parsed = if dart {
                parse_hyperx_dart(&raw)
            } else {
                parse_hyperx_haste(&raw)
            };
            if let Some(parsed) = parsed {
                return parsed.map(|(level, charging)| ok_reading(level, charging));
            }
        }
    }
    None
}

fn razer_avnera_request() -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[..9].copy_from_slice(&[0xFF, 0x0A, 0x00, 0xFD, 0x04, 0x12, 0xF1, 0x02, 0x05]);
    frame
}

fn razer_li_ion_percent(mv: i32) -> u8 {
    (((mv - 3320) * 100 / (4150 - 3320)).clamp(0, 100)) as u8
}

fn parse_razer_avnera(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    if raw.len() < 15 || raw[0] != 0xFF || raw[3] != 0xFE {
        return None;
    }
    if raw[1] != 0x0F {
        return Some(None);
    }
    let state = raw[11];
    let millivolts = i32::from(raw[12]) << 8 | i32::from(raw[13]);
    if millivolts == 0 {
        return Some(None);
    }
    let coarse = raw[14];
    if state == 0x06 {
        return Some(Some((100, false)));
    }
    let level = if (1..=100).contains(&coarse) {
        coarse
    } else {
        razer_li_ion_percent(millivolts)
    };
    Some(Some((level, state == 0x09)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AvneraReading {
    Invalid,
    Stale,
    Offline,
    Level(u8, bool),
    ChargingOnly,
    Full,
}

fn parse_razer_avnera_nari(raw: &[u8]) -> AvneraReading {
    if raw.len() < 15 || raw[0] != 0xFF || raw[3] != 0xFE {
        return AvneraReading::Invalid;
    }
    if raw[1] != 0x0F {
        return AvneraReading::Stale;
    }
    let millivolts = i32::from(raw[12]) << 8 | i32::from(raw[13]);
    if millivolts == 0 {
        return AvneraReading::Offline;
    }
    let charging = raw[11] == 0x09 || raw[9] == 0x05;
    let full = raw[11] == 0x06 || raw[9] == 0x06;
    if charging {
        return AvneraReading::ChargingOnly;
    }
    if full {
        return AvneraReading::Full;
    }
    let coarse = raw[14];
    let level = if (1..=100).contains(&coarse) {
        coarse
    } else {
        razer_li_ion_percent(millivolts)
    };
    AvneraReading::Level(level, false)
}

fn read_razer_avnera(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let nari = matches!(
        dev.pid.to_ascii_uppercase().as_str(),
        "051A" | "051C" | "051E"
    );
    let request = razer_avnera_request();
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        if !set_feature_access(path, &request, 64, Access::Zero) {
            continue;
        }
        for _ in 0..5 {
            thread::sleep(Duration::from_millis(100));
            let Some(reply) = read_feature_compat(path, 0xFF, 64) else {
                continue;
            };
            if nari {
                match parse_razer_avnera_nari(&reply) {
                    AvneraReading::Level(level, charging) => {
                        return Some(ok_reading(level, charging));
                    }
                    AvneraReading::ChargingOnly => {
                        return Some(ReadResult {
                            state: BatteryState::Ok,
                            level: None,
                            charging: true,
                        });
                    }
                    AvneraReading::Full => return Some(ok_reading(100, false)),
                    AvneraReading::Invalid | AvneraReading::Stale | AvneraReading::Offline => {
                        continue;
                    }
                }
            }
            match parse_razer_avnera(&reply) {
                Some(Some((level, charging))) => return Some(ok_reading(level, charging)),
                Some(None) => continue,
                None => continue,
            }
        }
    }
    None
}

fn razer_pa_remote(on: bool) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[..10].copy_from_slice(&[
        0x01, 0x80, 0x07, 0x50, 0x41, 0x0E, 0x08, 0x02, 0xE1, u8::from(on),
    ]);
    frame
}

fn razer_pa_query(cmd: u8) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[..9].copy_from_slice(&[0x01, 0x80, 0x08, 0x50, 0x41, 0x08, 0x08, 0x03, cmd]);
    frame
}

fn parse_razer_pa(raw: &[u8], cmd: u8) -> Option<u8> {
    (raw.len() >= 17
        && raw[13] == cmd
        && matches!(raw[14], 1..=2)
        && (1..=32).contains(&raw[15]))
    .then_some(raw[16])
}

fn razer_pa_ask(handle: &Handle, in_len: usize, out_len: usize, cmd: u8) -> Option<u8> {
    let frame = razer_pa_query(cmd);
    for _ in 0..4 {
        drain_handle(handle, in_len, 4);
        if !handle_write_sized(handle, &frame, out_len.max(64), 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(600);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 150) as u32;
            if let Some(raw) = handle_read(handle, in_len.max(17), left)
                && let Some(value) = parse_razer_pa(&raw, cmd)
            {
                return Some(value);
            }
        }
    }
    None
}

fn read_razer_barracuda_pa(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(17);
        let out_len = usize::from(interface.out_len).max(64);
        let _ = handle_write_sized(&handle, &razer_pa_remote(true), out_len, 300);
        thread::sleep(Duration::from_millis(50));
        let Some(level) = razer_pa_ask(&handle, in_len, out_len, 0x21).filter(|&level| level <= 100)
        else {
            let _ = handle_write_sized(&handle, &razer_pa_remote(false), out_len, 300);
            continue;
        };
        let charging = razer_pa_ask(&handle, in_len, out_len, 0x2A).is_some_and(|value| value != 0);
        let _ = handle_write_sized(&handle, &razer_pa_remote(false), out_len, 300);
        return Some(ok_reading(level, charging));
    }
    None
}

fn razer_blackshark_request(domain: u8, cmd: u8) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[0] = 0x02;
    frame[2] = 0x60;
    frame[6] = 0x04;
    frame[9] = domain;
    frame[10] = cmd;
    frame[62] = frame[..62].iter().fold(0u8, |acc, &byte| acc ^ byte);
    frame
}

fn parse_razer_blackshark_battery(raw: &[u8], domain: u8) -> Option<u8> {
    if raw.len() < 14
        || raw[0] != 0x02
        || raw[1] != 0x02
        || raw[2] != 0x60
        || (raw[9] != domain && raw[9] != 0x80)
        || raw[10] != 0x21
        || !matches!(raw[11], 0x01..=0x02)
        || raw[12] != 0x01
    {
        return None;
    }
    let level = raw[13];
    (1..=100).contains(&level).then_some(level)
}

fn parse_razer_blackshark_charging(raw: &[u8], domain: u8) -> Option<bool> {
    if raw.len() < 14
        || raw[0] != 0x02
        || (raw[2] & 0xE0) != 0x60
        || (raw[9] != domain && raw[9] != 0x80)
        || raw[10] != 0x2A
        || !matches!(raw[11], 0x01..=0x02)
        || raw[12] != 0x01
        || raw[13] > 1
    {
        return None;
    }
    Some(raw[13] == 1)
}

fn razer_blackshark_ask(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    domain: u8,
    cmd: u8,
    timeout_ms: u64,
) -> Option<Vec<u8>> {
    let frame = razer_blackshark_request(domain, cmd);
    drain_handle(handle, in_len, 4);
    if !handle_write_sized(handle, &frame, out_len.max(64), 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 150) as u32;
        if let Some(raw) = handle_read(handle, in_len.max(64), left) {
            return Some(raw);
        }
    }
    None
}

fn read_razer_blackshark_v3(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let cable = matches!(
        dev.pid.to_ascii_uppercase().as_str(),
        "0576" | "0579" | "101C" | "101F" | "0A4E" | "0A51"
    );
    let domains: [u8; 2] = if cable { [0x00, 0x80] } else { [0x80, 0x00] };
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        for domain in domains {
            let battery = razer_blackshark_ask(&handle, in_len, out_len, domain, 0x21, 600)
                .and_then(|raw| parse_razer_blackshark_battery(&raw, domain));
            let Some(level) = battery else {
                continue;
            };
            thread::sleep(Duration::from_millis(20));
            let charging = razer_blackshark_ask(&handle, in_len, out_len, domain, 0x2A, 600)
                .and_then(|raw| parse_razer_blackshark_charging(&raw, domain))
                .unwrap_or(false);
            return Some(ok_reading(level, charging));
        }
    }
    None
}

static KRAKEN_V4_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn razer_kraken_request(seq: u8, domain: u8, cmd: u8) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[0] = 0x02;
    frame[2] = 0x60 | (seq & 0x1F);
    frame[6] = 0x04;
    frame[9] = domain;
    frame[10] = cmd;
    frame[62] = frame[..62].iter().fold(0u8, |acc, &byte| acc ^ byte);
    frame
}

fn parse_razer_kraken(raw: &[u8], seq: u8, domain: u8, cmd: u8) -> Option<u8> {
    if raw.len() < 63 || raw[0] != 0x02 {
        return None;
    }
    let p = &raw[1..];
    if p.len() < 62
        || p[1] & 0x1F != seq & 0x1F
        || p[7] != 0x80
        || !(p[8] == domain || (domain == 0 && p[8] == 0x80))
        || p[9] != cmd
        || p[10] != 1
        || !(1..=48).contains(&p[11])
    {
        return None;
    }
    let xor = p[..61].iter().fold(0u8, |acc, &byte| acc ^ byte);
    (p[61] == xor || p[61] == xor ^ 0x02).then_some(p[12])
}

fn razer_kraken_ask(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    domain: u8,
    cmd: u8,
) -> Option<u8> {
    let seq = (KRAKEN_V4_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & 0x1F) as u8;
    let frame = razer_kraken_request(seq, domain, cmd);
    drain_handle(handle, in_len, 4);
    if !handle_write_sized(handle, &frame, out_len.max(64), 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 150) as u32;
        if let Some(raw) = handle_read(handle, in_len.max(63), left)
            && let Some(value) = parse_razer_kraken(&raw, seq, domain, cmd)
        {
            return Some(value);
        }
    }
    None
}

fn read_razer_kraken_v4(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let pid = dev.pid.to_ascii_uppercase();
    let domain = if matches!(pid.as_str(), "056C" | "0568" | "0588") {
        0x80
    } else {
        0x00
    };
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(63);
        let out_len = usize::from(interface.out_len).max(64);
        let Some(level) = razer_kraken_ask(&handle, in_len, out_len, domain, 0x21)
            .filter(|&level| level <= 100)
        else {
            continue;
        };
        thread::sleep(Duration::from_millis(20));
        let charging = razer_kraken_ask(&handle, in_len, out_len, domain, 0x2A)
            .is_some_and(|value| value == 1);
        return Some(ok_reading(level, charging));
    }
    None
}

// ---- Plan §12-23: Razer HyperSpeed / V3 X, HECATE Dual 8K, GAMEBOOSTER, AULA HFD, SCUF,
// Akko 25A7:2420, Xiaomi 4 Pro, ATK NearLink EVISION, ZhuAudio, Turtle Beach 600, Cosmic Byte,
// IO Graphite 2 Pro, NuPhy WH80 dongle, DURGOD K330W ----

fn parse_razer_mtk_reply(raw: &[u8], seq: u8, cmd: u8) -> Option<u8> {
    if raw.len() < 64 || raw[0] != 0x02 {
        return None;
    }
    if (raw[2] & 0x1F) != (seq & 0x1F) || raw[10] != cmd || raw[12] < 1 {
        return None;
    }
    let checksum = raw[1..62].iter().fold(0u8, |acc, &byte| acc ^ byte);
    if raw[62] != checksum && raw[62] != (checksum ^ 0x02) {
        return None;
    }
    Some(raw[13])
}

fn razer_hyperspeed_ask(handle: &Handle, in_len: usize, domain: u8, cmd: u8) -> Option<u8> {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let seq = (SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & 0x1F) as u8;
    let mut frame = [0u8; 64];
    frame[0] = 0x02;
    frame[2] = 0x60 | seq;
    frame[6] = 0x04;
    frame[9] = domain;
    frame[10] = cmd;
    frame[62] = frame[..62].iter().fold(0u8, |acc, &byte| acc ^ byte);
    drain_handle(handle, in_len, 4);
    if !handle_write_sized(handle, &frame, 64, 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(650);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 200) as u32;
        if let Some(raw) = handle_read(handle, in_len.max(64), left)
            && let Some(value) = parse_razer_mtk_reply(&raw, seq, cmd)
        {
            return Some(value);
        }
    }
    None
}

fn read_razer_hyperspeed(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let domain = if dev.pid.eq_ignore_ascii_case("056E") {
        0x00
    } else {
        0x80
    };
    let mut interfaces = custom_interfaces(dev, profile);
    interfaces.sort_by_key(|interface| interface.dev.usage_page != 0xFF14);
    for interface in interfaces {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let Some(level) =
            razer_hyperspeed_ask(&handle, in_len, domain, 0x21).filter(|&level| level <= 100)
        else {
            continue;
        };
        let charging = razer_hyperspeed_ask(&handle, in_len, domain, 0x2A).is_some_and(|v| v > 0);
        return Some(ok_reading(level, charging));
    }
    None
}

fn razer_v3x_get(path: &str, txid: u8, cmd: u8) -> Option<u8> {
    for attempt in 0..4 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(30));
        }
        let mut request = [0u8; 64];
        request[0] = 0x07;
        request[2] = txid;
        request[6] = 0x02;
        request[7] = 0x07;
        request[8] = cmd;
        request[62] = request[3..=60].iter().fold(0u8, |acc, &byte| acc ^ byte);
        if !set_feature_access(path, &request, 64, Access::Zero) {
            return None;
        }
        thread::sleep(Duration::from_millis(60));
        let Some(reply) = read_feature_compat(path, 0x07, 64) else {
            continue;
        };
        if reply.len() < 63
            || reply[2] != txid
            || reply[7] != 0x07
            || reply[8] != cmd
            || reply[6] < 2
        {
            continue;
        }
        if reply[1] != 0x02 && reply[1] != 0x01 {
            return None;
        }
        return Some(reply[10]);
    }
    None
}

fn read_razer_v3x(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    static TXID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x40);
    for interface in custom_interfaces(dev, profile) {
        if interface.dev.interface_no != Some(0) {
            continue;
        }
        let txid = (0x40 + (TXID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & 0x3F)) as u8;
        let Some(level) =
            razer_v3x_get(&interface.dev.path, txid, 0x80).filter(|&level| level <= 100)
        else {
            continue;
        };
        let charging = razer_v3x_get(&interface.dev.path, txid.wrapping_add(1), 0x84) == Some(1);
        return Some(ok_reading(level, charging));
    }
    None
}

fn parse_hecate_dual8k_reply(raw: &[u8], cable: bool) -> Option<ReadResult> {
    if raw.len() != 64 || raw[0] != 0xA1 || raw[1] != 0x02 {
        return None;
    }
    if raw[26] != 0x02 || raw[27] != 0x25 || raw[28] != 1 {
        return None;
    }
    let usb = cable && raw[30] == 0x02 && raw[31] == 0x26 && raw[32] == 0x01 && raw[33] == 0x03;
    if raw[29] <= 100 {
        if cable && raw[29] == 100 && !usb {
            return None;
        }
        return Some(ok_reading(raw[29], false));
    }
    if !usb || raw[29] != 0xBC {
        return None;
    }
    Some(ReadResult {
        state: BatteryState::Ok,
        level: None,
        charging: true,
    })
}

fn read_hecate_dual8k(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        if interface.in_len != 64 || interface.out_len != 64 {
            continue;
        }
        let cable = interface.dev.pid.eq_ignore_ascii_case("D3F8");
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        drain_handle(&handle, 64, 4);
        let mut request = [0u8; 64];
        request[0] = 0xA0;
        request[1] = 0x02;
        if !handle_write_sized(&handle, &request, 64, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            if let Some(raw) = handle_read(&handle, 64, left)
                && let Some(reading) = parse_hecate_dual8k_reply(&raw, cable)
            {
                return Some(reading);
            }
        }
    }
    None
}

fn parse_aula_hfd_reply(raw: &[u8]) -> Option<(u8, bool)> {
    let r = strip_report_zero(raw);
    let r = if r.len() == 33 && r[0] == 0x55 {
        &r[..32]
    } else {
        r
    };
    if r.len() != 32 || r[0] != 0x55 || r[1] != 0x10 || r[2] != 0x18 || r[3] != 0x00 {
        return None;
    }
    let level = r[25];
    (1..=100).contains(&level).then_some((level, matches!(r[26], 1..=2)))
}

fn read_aula_hfd(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        if interface.in_len != 33 || interface.out_len != 33 {
            continue;
        }
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        for attempt in 0..2 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(60));
            }
            drain_handle(&handle, 33, 4);
            let mut request = [0u8; 33];
            request[1] = 0xAA;
            request[2] = 0x10;
            request[3] = 0x18;
            if !handle_write(&handle, &request, 300) {
                continue;
            }
            let deadline = Instant::now() + Duration::from_millis(750);
            while Instant::now() < deadline && !read_should_abort() {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 200) as u32;
                if let Some(raw) = handle_read(&handle, 33, left)
                    && let Some((level, charging)) = parse_aula_hfd_reply(&raw)
                {
                    return Some(ok_reading(level, charging));
                }
            }
        }
    }
    None
}

fn parse_langtu_t87_reply(raw: &[u8]) -> Option<(u8, bool)> {
    let r = strip_report_zero(raw);
    let r = if r.len() == 33 && r[0] == 0x55 {
        &r[..32]
    } else {
        r
    };
    if r.len() != 32 || r[0] != 0x55 || r[1] != 0x10 || r[2] != 0x18 || r[3] != 0x00 {
        return None;
    }
    let level = r[25];
    (1..=100).contains(&level).then_some((level, false))
}

fn read_langtu_t87(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        if interface.in_len != 33 || interface.out_len != 33 {
            continue;
        }
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let mut request = [0u8; 33];
        request[1] = 0xAA;
        request[2] = 0x10;
        request[3] = 0x18;
        if !handle_write(&handle, &request, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(750);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            if let Some(raw) = handle_read(&handle, 33, left)
                && let Some((level, charging)) = parse_langtu_t87_reply(&raw)
            {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

fn read_jamesdonkey_rsr5s(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut interfaces = custom_interfaces(dev, profile);
    interfaces.sort_by_key(|interface| interface.dev.pid != "D204");
    for interface in interfaces {
        if interface.in_len != 64 || interface.out_len != 64 {
            continue;
        }
        let cable = interface.dev.pid.eq_ignore_ascii_case("D204");
        let mode = if cable { 2u8 } else { 3u8 };
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let mut req = [0u8; 64];
        req[0] = 0xB5;
        req[1] = mode;
        if !handle_write(&handle, &req, 300) {
            continue;
        }
        let mut linked = false;
        let mut asleep = false;
        let deadline = Instant::now() + Duration::from_millis(700);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            let Some(raw) = handle_read(&handle, 64, left) else {
                continue;
            };
            if raw.len() < 8 || raw[0] != 0xB6 || raw[1] != mode {
                continue;
            }
            if cable {
                if raw[4] == 0x2D && raw[5] == 0x36 && raw[6] == 0x04 && raw[7] == 0xD2 {
                    linked = true;
                    break;
                }
            } else {
                if raw[7] > 1 {
                    continue;
                }
                linked = raw[7] == 1;
                asleep = raw[7] == 0;
                break;
            }
        }
        if asleep {
            return Some(ReadResult {
                state: BatteryState::Sleep,
                level: None,
                charging: false,
            });
        }
        if !linked {
            continue;
        }
        thread::sleep(Duration::from_millis(50));
        let mut battery = [0u8; 64];
        battery[0] = 0xB3;
        battery[1] = 0x06;
        if !handle_write(&handle, &battery, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(650);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            if let Some(raw) = handle_read(&handle, 64, left)
                && raw.len() >= 21
                && raw[0] == 0xB4
                && raw[1] == 0x06
                && let (Some(level), charging) = parse_skn_qinglong(&raw)
                && level > 0
            {
                return Some(ok_reading(level.clamp(0, 100) as u8, charging));
            }
        }
    }
    None
}

fn read_hecate_headset(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let in_len = usize::from(interface.in_len);
        let out_len = usize::from(interface.out_len);
        if in_len < 64 || out_len < 64 {
            continue;
        }
        let pid = interface.dev.pid.to_ascii_uppercase();
        let wired = pid == "A249";
        let tws = pid == "A22F";
        let report_id = if wired { 0xE0 } else { 0xD0 };
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        for cmd in [0x00u8, 0x01u8] {
            let mut request = [0u8; 64];
            request[0] = report_id;
            request[1] = 0x35;
            request[2] = 0xBB;
            request[3] = 0x01;
            request[4] = cmd;
            if !handle_write_sized(&handle, &request, 64, 300) {
                break;
            }
            let deadline = Instant::now() + Duration::from_millis(1320);
            let mut answered = false;
            for _ in 0..6 {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() || read_should_abort() {
                    break;
                }
                let left = remaining.as_millis().clamp(1, 220) as u32;
                let Some(raw) = handle_read(&handle, in_len, left) else {
                    continue;
                };
                let parsed = if tws {
                    parse_hecate_tws_reply(&raw)
                } else {
                    parse_hecate_headset_reply(&raw, wired)
                };
                if let Some((level, charging)) = parsed {
                    return Some(ok_reading(level, charging));
                }
                if raw.len() >= 7 && raw[0] == report_id && raw[1] == 0x35 && raw[2] == 0xBB {
                    answered = true;
                }
            }
            if answered {
                break;
            }
        }
    }
    None
}

fn gamebooster_selector(dev: &DeviceSpec) -> u8 {
    if dev.vid.eq_ignore_ascii_case("B832") {
        0x10
    } else {
        0
    }
}

fn gamebooster_cable(pid: &str) -> bool {
    matches!(
        pid.to_ascii_uppercase().as_str(),
        "4000" | "4100" | "4080" | "0010"
    )
}

fn parse_gamebooster_reply(raw: &[u8], selector: u8, seq: u8) -> Option<Option<(u8, bool, u8)>> {
    if raw.len() < 12 || raw[0] != 0x06 {
        return None;
    }
    if raw[3] == 0 && raw[8] == 0 && raw[1..].iter().all(|&b| b == 0) {
        return Some(None);
    }
    if raw[2] != selector || raw[3] != 0x81 || raw[4] != seq || raw[8] == 0 {
        return None;
    }
    let value = raw[10];
    Some(Some((value & 0x7F, value & 0x80 != 0, raw[9])))
}

fn read_gamebooster(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let selector = gamebooster_selector(dev);
    let cable = gamebooster_cable(&dev.pid);
    let attempts = if selector != 0 { 3 } else { 5 };
    let wait_ms = if selector != 0 { 310 } else { 80 };
    for interface in custom_interfaces(dev, profile) {
        if interface.feat_len != 41 {
            continue;
        }
        let path = interface.dev.path.as_str();
        let mut silent = false;
        for _ in 0..attempts {
            let mut seq = (SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & 0xFF) as u8;
            if seq == 0 {
                seq = 1;
            }
            let mut request = [0u8; 41];
            request[0] = 0x06;
            request[2] = selector;
            request[3] = 0x81;
            request[4] = seq;
            request[8] = 3;
            if !set_feature_access(path, &request, 41, Access::Write) {
                return None;
            }
            thread::sleep(Duration::from_millis(wait_ms));
            let Some(reply) = read_feature_compat(path, 0x06, 41) else {
                continue;
            };
            match parse_gamebooster_reply(&reply, selector, seq) {
                Some(None) => silent = true,
                Some(Some((level, charging, link))) => {
                    if !cable && link == 0 {
                        continue;
                    }
                    return Some(ok_reading(level.min(100), charging));
                }
                None => continue,
            }
        }
        if silent {
            return None;
        }
    }
    None
}

fn scuf_crc16(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn scuf_cobs_encode(input: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8];
    let mut code = 0usize;
    let mut dist = 1u8;
    for &byte in input {
        if byte == 0 {
            out[code] = dist;
            code = out.len();
            out.push(0);
            dist = 1;
            continue;
        }
        out.push(byte);
        dist = dist.wrapping_add(1);
        if dist == 0 {
            out[code] = 0xFF;
            code = out.len();
            out.push(0);
            dist = 1;
        }
    }
    out[code] = dist;
    out
}

fn scuf_cobs_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < input.len() {
        let code = usize::from(input[i]);
        i += 1;
        if code == 0 {
            break;
        }
        for _ in 1..code {
            if i >= input.len() {
                return None;
            }
            out.push(input[i]);
            i += 1;
        }
        if code < 0xFF && i < input.len() {
            out.push(0);
        }
    }
    Some(out)
}

fn scuf_build_frame(host: u8, session: u8, cmd: u16, payload: &[u8]) -> Vec<u8> {
    let h0 = ((host & 7) << 2) | ((4u8 & 7) << 5);
    let h1 = 1u8 | ((session & 0x0F) << 4);
    let mut crc_in = vec![h0, h1, (cmd & 0xFF) as u8, (cmd >> 8) as u8];
    crc_in.extend_from_slice(payload);
    let crc = scuf_crc16(&crc_in);
    let mut body = crc_in[2..].to_vec();
    body.push(crc as u8);
    body.push((crc >> 8) as u8);
    let mut frame = vec![h0, h1];
    frame.extend_from_slice(&scuf_cobs_encode(&body));
    frame.push(0);
    frame
}

fn scuf_looks_like_header(data: &[u8]) -> bool {
    if data.len() < 2 {
        return false;
    }
    let src = (data[0] >> 2) & 7;
    let dst = (data[0] >> 5) & 7;
    let pipe = data[1] & 0x0F;
    (data[0] & 3) == 0
        && (1..=5).contains(&src)
        && (1..=5).contains(&dst)
        && (1..=3).contains(&pipe)
}

fn scuf_parse_frame(raw: &[u8]) -> Option<(u8, u8, u16, u8, Vec<u8>)> {
    let mut data = raw;
    if data.len() >= 3
        && (data[0] == 0x01 || data[0] == 0x02 || data[0] == 0x03)
        && scuf_looks_like_header(&data[1..])
    {
        data = &data[1..];
    }
    if !scuf_looks_like_header(data) {
        return None;
    }
    let mut end = 2usize;
    while end < data.len() && data[end] != 0 {
        end += 1;
    }
    if end >= data.len() {
        return None;
    }
    let decoded = scuf_cobs_decode(&data[2..end])?;
    if decoded.len() < 4 {
        return None;
    }
    let len = decoded.len() - 2;
    let crc_got = u16::from_le_bytes([decoded[len], decoded[len + 1]]);
    let mut chk = vec![data[0], data[1]];
    chk.extend_from_slice(&decoded[..len]);
    if scuf_crc16(&chk) != crc_got {
        return None;
    }
    let source = (data[0] >> 2) & 7;
    let pipe = data[1] & 0x0F;
    let cmd = u16::from_le_bytes([decoded[0], decoded[1]]);
    let status = if len >= 3 { decoded[2] } else { 0xFF };
    let payload = if len >= 3 {
        decoded[3..len].to_vec()
    } else {
        Vec::new()
    };
    Some((source, pipe, cmd, status, payload))
}

fn scuf_command(
    handle: &Handle,
    in_len: usize,
    host: u8,
    session: u8,
    cmd: u16,
    payload: &[u8],
    timeout_ms: u64,
) -> Option<(u8, Vec<u8>)> {
    let frame = scuf_build_frame(host, session, cmd, payload);
    let mut report = vec![0x02u8];
    report.extend_from_slice(&frame);
    drain_handle(handle, in_len, 4);
    if !handle_write_sized(handle, &report, 65, 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 250) as u32;
        if let Some(raw) = handle_read(handle, in_len.max(65), left)
            && let Some((source, pipe, got_cmd, status, data)) = scuf_parse_frame(&raw)
        {
            if pipe != 2 || got_cmd != cmd || source != 4 {
                continue;
            }
            return Some((status, data));
        }
    }
    None
}

fn read_scuf(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    static TOKEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x9E37_79B9);
    let pid = dev.pid.to_ascii_uppercase();
    let dongle = matches!(pid.as_str(), "3A41" | "3A42");
    let cable = matches!(pid.as_str(), "3A3F" | "3A40");
    if !dongle && !cable || pid == "3A42" {
        return None;
    }
    let host = if dongle { 3 } else { 2 };
    let timeout_ms = if dongle { 3000 } else { 1000 };
    for interface in custom_interfaces(dev, profile) {
        if interface.in_len < 65 || interface.out_len < 65 {
            continue;
        }
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(65);
        let token = TOKEN
            .fetch_add(0x9E37_79B9, std::sync::atomic::Ordering::Relaxed)
            ^ std::process::id();
        let tok = token.to_le_bytes();
        let Some((status, data)) = scuf_command(&handle, in_len, host, 0, 0, &tok, timeout_ms)
        else {
            continue;
        };
        if status == 5 {
            return None;
        }
        if status != 0 || data.len() < 5 || data[1..5] != tok[..] {
            continue;
        }
        let session = data[0];
        let reading = scuf_command(&handle, in_len, host, session, 29, &[], timeout_ms)
            .filter(|(status, data)| *status == 0 && data.len() >= 2 && data[0] <= 100)
            .map(|(_, data)| ok_reading(data[0], data[1] == 1 || data[1] == 2));
        for attempt in 0..2 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(30));
            }
            if let Some((status, _)) =
                scuf_command(&handle, in_len, host, session, 1, &[session], timeout_ms)
                && status != 4
                && status != 6
            {
                break;
            }
        }
        if let Some(result) = reading {
            return Some(result);
        }
    }
    None
}

fn akko2420_exchange(path: &str, payload: &[u8; 64]) -> Option<Option<[u8; 64]>> {
    let mut request = [0u8; 65];
    request[1..].copy_from_slice(payload);
    if !set_feature_access(path, &request, 65, Access::Zero) {
        return None;
    }
    for _ in 0..4 {
        thread::sleep(Duration::from_millis(20));
        let reply = read_feature_compat(path, 0x00, 65)?;
        if reply.len() != 65 {
            continue;
        }
        let mut data = [0u8; 64];
        data.copy_from_slice(&reply[1..]);
        if data.iter().any(|&b| b != 0) && data[..] != payload[..] {
            return Some(Some(data));
        }
    }
    Some(None)
}

/// FB 回包（去掉 report id 后）：`[can_read][level][flag][01][00]...`。
/// `can_read=0` 为键盘休眠/离线；空闲帧仍可读到当前档位，只有 R87 布局（[5]=01）把 flag 当充电位。
fn parse_akko_2420_fb(reply: &[u8; 64]) -> Option<(u8, bool)> {
    let can_read = reply[0];
    let level = reply[1];
    let flag = reply[2];
    if can_read > 1 || flag > 1 || reply[3] > 1 || !(1..=100).contains(&level) {
        return None;
    }
    if can_read == 0 {
        return None;
    }
    let charging = flag == 1 && reply[5] == 1;
    Some((level, charging))
}

fn read_akko_2420(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        if interface.dev.interface_no != Some(0) || interface.feat_len != 65 {
            continue;
        }
        let path = interface.dev.path.as_str();
        let mut status_payload = [0u8; 64];
        status_payload[0] = 0x83;
        status_payload[7] = !0x83u8;
        let status = akko2420_exchange(path, &status_payload);
        if let Some(Some(reply)) = status {
            let level = reply[1];
            if (1..=100).contains(&level) {
                if reply[3] == 0x01 && reply[4] == 0x00 && reply[5] == 0x01 {
                    return Some(ok_reading(level, reply[2] != 0));
                }
                if reply[0] == 0x00 && reply[3] == 0x00 && reply[4] == 0x00 && reply[5] == 0x00 {
                    return None;
                }
            }
            return None;
        }
        if status.is_none() {
            continue;
        }
        let mut link_payload = [0u8; 64];
        link_payload[0] = 0xFD;
        let linked = matches!(
            akko2420_exchange(path, &link_payload),
            Some(Some(reply)) if reply[0] == 0xAA && reply[1] == 0x55
        );
        if !linked {
            continue;
        }
        let mut battery_payload = [0u8; 64];
        battery_payload[0] = 0xFB;
        return match akko2420_exchange(path, &battery_payload) {
            Some(Some(reply)) => parse_akko_2420_fb(&reply)
                .map(|(level, charging)| ok_reading(level, charging)),
            _ => None,
        };
    }
    None
}

fn parse_xiaomi_mouse4_reply(raw: &[u8]) -> Option<u8> {
    let at = if raw.len() >= 5 && raw[0] == 0 && raw[1] == 0x16 {
        1
    } else {
        0
    };
    if raw.len() < at + 4 || raw[at] != 0x16 || raw[at + 1] != 0x02 || raw[at + 2] != 0x01 {
        return None;
    }
    let level = raw[at + 3];
    (level <= 100).then_some(level)
}

fn read_xiaomi_mouse4(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(32);
        let out_len = usize::from(interface.out_len).max(32);
        drain_handle(&handle, in_len, 8);
        let mut query = vec![0u8; out_len];
        query[2] = 0x16;
        if !handle_write(&handle, &query, 400) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(2000);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 250) as u32;
            if let Some(raw) = handle_read(&handle, in_len, left)
                && let Some(level) = parse_xiaomi_mouse4_reply(&raw)
            {
                return Some(ok_reading(level, false));
            }
        }
    }
    None
}

fn parse_atk_nearlink_reply(raw: &[u8], report_id: u8, seq: u8) -> Option<(u8, bool)> {
    if raw.len() != 64
        || raw[0] != report_id
        || raw[1] != seq
        || raw[2] != 0x00
        || raw[3] == 0xFF
    {
        return None;
    }
    if raw[1..].iter().all(|&b| b == 0) {
        return None;
    }
    let level = raw[8];
    (1..=100).contains(&level).then_some((level, raw[9] == 1))
}

fn read_atk_nearlink(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let pid = dev.pid.to_ascii_uppercase();
    let report_id = if matches!(pid.as_str(), "108C" | "1179") {
        0x05u8
    } else {
        0x04u8
    };
    for interface in custom_interfaces(dev, profile) {
        if interface.in_len < 64 || interface.out_len < 64 {
            continue;
        }
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        for _ in 0..2 {
            let seq = (SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 0xFE + 1) as u8;
            let mut request = [0u8; 64];
            request[0] = report_id;
            request[1] = seq;
            request[3] = 0x1A;
            if !handle_write_sized(&handle, &request, 64, 400) {
                break;
            }
            let deadline = Instant::now() + Duration::from_millis(350);
            while Instant::now() < deadline && !read_should_abort() {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 200) as u32;
                if let Some(raw) = handle_read(&handle, in_len, left) {
                    if raw == request {
                        continue;
                    }
                    if let Some((level, charging)) =
                        parse_atk_nearlink_reply(&raw, report_id, seq)
                    {
                        return Some(ok_reading(level, charging));
                    }
                }
            }
        }
    }
    None
}

fn zhuaudio_crc16_arc(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

fn zhuaudio_hello(step: u8) -> [u8; 64] {
    let crc = zhuaudio_crc16_arc(&[0x01, step]);
    let mut frame = [0u8; 64];
    frame[..9].copy_from_slice(&[
        0xCD,
        0x07,
        0xAA,
        0x5A,
        0xCC,
        crc as u8,
        (crc >> 8) as u8,
        0x01,
        step,
    ]);
    frame
}

fn zhuaudio_subscribe(side: u8) -> [u8; 64] {
    let mut frame = [0u8; 64];
    let head = [
        0xCD, 0xEE, 0x80, 0x00, 0x13, 0x00, 0xFF, side, 0x0F, 0xFE, 0x05, 0x07, 0x04, 0x06, 0x24,
        0x1B, 0x22, 0x2C, 0x1C, 0x2D, 0x26, 0x27, 0x1F, 0x2E, 0xAA,
    ];
    frame[..head.len()].copy_from_slice(&head);
    frame
}

fn parse_zhuaudio_level(raw: &[u8]) -> Option<u8> {
    let r = strip_report_zero(raw);
    if r.len() < 14
        || r[0] != 0xCE
        || r[1] != 0xEE
        || r[2] != 0x80
        || r[3] != 0
        || r[4] != 0x08
        || r[5] != 0x00
        || r[6] != 0xFF
        || !(r[7] == 0x07 || r[7] == 0x08)
        || r[8] != 0x04
        || r[9] != 0x07
        || r[13] != 0xAA
    {
        return None;
    }
    let level = r[10];
    (1..=100).contains(&level).then_some(level)
}

fn zhuaudio_send_frame(handle: &Handle, frame: &[u8; 64], window_ms: u64) -> Option<u8> {
    if !handle_write_sized(handle, frame, 64, 300) {
        return None;
    }
    let end = Instant::now() + Duration::from_millis(window_ms);
    while Instant::now() < end && !read_should_abort() {
        let left = end
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 80) as u32;
        if let Some(raw) = handle_read(handle, 64, left)
            && let Some(level) = parse_zhuaudio_level(&raw)
        {
            return Some(level);
        }
    }
    None
}

fn read_zhuaudio(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        if interface.dev.interface_no != Some(4)
            || interface.in_len != 64
            || interface.out_len != 64
        {
            continue;
        }
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        drain_handle(&handle, 64, 8);
        for step in 2..=7u8 {
            if let Some(level) = zhuaudio_send_frame(&handle, &zhuaudio_hello(step), 60) {
                return Some(ok_reading(level, false));
            }
        }
        for side in [0x07u8, 0x08] {
            if let Some(level) = zhuaudio_send_frame(&handle, &zhuaudio_subscribe(side), 60) {
                return Some(ok_reading(level, false));
            }
        }
        let deadline = Instant::now() + Duration::from_millis(1200);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            if let Some(raw) = handle_read(&handle, 64, left)
                && let Some(level) = parse_zhuaudio_level(&raw)
            {
                return Some(ok_reading(level, false));
            }
        }
    }
    None
}

fn turtle_find_charging(payload: &str) -> Option<bool> {
    let key = "\"250\":\"";
    let at = payload.rfind(key)? + key.len();
    match payload.as_bytes().get(at).copied()? {
        b'1' => Some(true),
        b'0' => Some(false),
        _ => None,
    }
}

fn read_turtle_beach_600(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    static ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    for interface in custom_interfaces(dev, profile) {
        if interface.out_len < 62 || interface.in_len < 4 {
            continue;
        }
        let Some(write_handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let Some(read_handle) = open_path_with(&interface.dev.path, Access::Read, false)
            .or_else(|| open_path_with(&interface.dev.path, Access::Zero, false))
        else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(4);
        let out_len = usize::from(interface.out_len).max(62);
        for _ in 0..3 {
            let id = (ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & 0xFF) as u8;
            for _ in 0..3 {
                let _ = get_input_report_handle(&read_handle, 0x07, in_len);
            }
            let race = [
                0x05u8, 0x5A, 0x12, 0x00, 0x02, 0x99, 0x48, 0x01, 0x42, id, b'B', b'a', b't', b'H',
                b'u', b'b', 0x00, id, 0xB3, b'G', b'S', b'I',
            ];
            if !turtle_send_race(&write_handle, &race, out_len) {
                continue;
            }
            let mut payload = String::new();
            let mut level = None;
            for _ in 0..20 {
                thread::sleep(Duration::from_millis(30));
                let Some(report) = get_input_report_handle(&read_handle, 0x07, in_len) else {
                    continue;
                };
                if report.len() < 3 || report[0] != 0x07 {
                    continue;
                }
                let count = usize::from(report[1]).min(report.len() - 3);
                payload.push_str(&String::from_utf8_lossy(&report[3..3 + count]));
                level = turtle_find_level(&payload);
                if let (Some(level), Some(charging)) = (level, turtle_find_charging(&payload)) {
                    return Some(ok_reading(level, charging));
                }
            }
            if let Some(level) = level {
                return Some(ok_reading(level, false));
            }
        }
    }
    None
}

fn read_cosmic_byte(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let cable = dev.pid.eq_ignore_ascii_case("5B49");
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        let mut hello = [0u8; 64];
        hello[0] = 0x09;
        hello[1] = 0x81;
        hello[2] = 0x01;
        let _ = set_feature_access(path, &hello, 64, Access::Write);
        let in_len = usize::from(interface.in_len).max(64);
        let Some(handle) = open_path_with(path, Access::Read, true)
            .or_else(|| open_path_with(path, Access::Write, true))
        else {
            continue;
        };
        let deadline = Instant::now() + Duration::from_millis(2500);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 250) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                continue;
            };
            let r = strip_report_zero(&raw);
            if r.len() < 2 || r[0] != 0x09 || r[1] == 0 || r[1] > 100 {
                continue;
            }
            if cable {
                return Some(ReadResult {
                    state: BatteryState::Ok,
                    level: None,
                    charging: true,
                });
            }
            return Some(ok_reading(r[1], false));
        }
    }
    None
}

fn graphite_read_memory(path: &str, address: u32, len: u8) -> Option<Vec<u8>> {
    if len == 0 || len > 58 {
        return None;
    }
    let mut request = [0u8; 64];
    request[0] = 0xAA;
    request[1] = 0x03;
    request[3] = 0x01;
    request[4] = len;
    request[5] = (address >> 24) as u8;
    request[6] = (address >> 16) as u8;
    request[7] = (address >> 8) as u8;
    request[8] = address as u8;
    if !set_feature_access(path, &request, 64, Access::Zero) {
        return None;
    }
    let mut waited = 0u64;
    while waited <= 600 && !read_should_abort() {
        thread::sleep(Duration::from_millis(10));
        waited += 10;
        let Some(reply) = read_feature_compat(path, 0xAA, 64) else {
            continue;
        };
        if reply.len() == 64 && reply[0] == 0xAA && reply[1] == 0x03 && reply[2] == len {
            return Some(reply[3..3 + usize::from(len)].to_vec());
        }
    }
    None
}

fn graphite_percent_from_voltage(mv: i32) -> u8 {
    if mv > 4049 {
        100
    } else if mv >= 3960 {
        90
    } else if mv >= 3890 {
        80
    } else if mv >= 3810 {
        70
    } else if mv >= 3760 {
        60
    } else if mv >= 3700 {
        50
    } else if mv >= 3630 {
        40
    } else if mv >= 3530 {
        30
    } else if mv >= 3360 {
        20
    } else {
        10
    }
}

fn read_graphite(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        if interface.feat_len != 64 {
            continue;
        }
        let path = interface.dev.path.as_str();
        let mut hello = [0u8; 64];
        hello[0] = 0xAA;
        hello[1] = 0x01;
        if !set_feature_access(path, &hello, 64, Access::Zero) {
            continue;
        }
        let mut acked = false;
        for _ in 0..60 {
            thread::sleep(Duration::from_millis(10));
            let Some(reply) = read_feature_compat(path, 0xAA, 64) else {
                continue;
            };
            if reply.len() == 64 && reply[0] == 0xAA && reply[1] == 0x01 && reply[2] == 0x00 {
                acked = true;
                break;
            }
        }
        if !acked {
            continue;
        }
        let Some(pointer_raw) = graphite_read_memory(path, 0x0100_F9F8, 4) else {
            continue;
        };
        if pointer_raw.len() != 4 {
            continue;
        }
        let pointer = u32::from_le_bytes([
            pointer_raw[0],
            pointer_raw[1],
            pointer_raw[2],
            pointer_raw[3],
        ]);
        if pointer != 0x0100_F9C0 {
            continue;
        }
        let Some(state) = graphite_read_memory(path, 0x0100_A078 + 0x142, 32) else {
            continue;
        };
        if state.len() < 32 {
            continue;
        }
        let charging = state[0] == 1;
        let mv = i32::from(state[30]) | (i32::from(state[31]) << 8);
        if !(2000..=5000).contains(&mv) {
            continue;
        }
        let cached = graphite_read_memory(path, 0x0100_A078 + 0x1D5, 1)
            .and_then(|value| value.first().copied());
        let level = match cached {
            Some(value) if value <= 100 => value,
            _ => graphite_percent_from_voltage(mv),
        };
        return Some(ok_reading(level, charging));
    }
    None
}

fn parse_nuphy_dongle(raw: &[u8]) -> Option<u8> {
    let raw = strip_report_zero(raw);
    if raw.len() != 64
        || raw[0] != 0xAA
        || raw[1] != 0x05
        || raw[2] != 0
        || raw[4] != 0x36
        || raw[5] != 0x40
        || raw[6] != 0
        || raw[7] != 0
    {
        return None;
    }
    let sum = raw[4..]
        .iter()
        .fold(0u8, |acc, &byte| acc.wrapping_add(byte));
    if sum != raw[3] {
        return None;
    }
    let level = raw[40];
    (level <= 100).then_some(level)
}

fn read_nuphy_dongle(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        if interface.in_len < 65 || interface.out_len < 65 {
            continue;
        }
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(65);
        drain_handle(&handle, in_len, 8);
        let mut request = vec![0u8; 65];
        request[1] = 0x55;
        request[2] = 0x05;
        request[4] = 0x76;
        request[5] = 0x36;
        request[6] = 0x40;
        if !handle_write(&handle, &request, 400) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(400);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            if let Some(raw) = handle_read(&handle, in_len, left)
                && let Some(level) = parse_nuphy_dongle(&raw)
            {
                return Some(ok_reading(level, false));
            }
        }
    }
    None
}

/// HID++ 1.0 短报告寄存器读（保留失败原因与 Win32 错误码）。
pub(crate) fn hidpp_old_register_detailed(
    path: &str,
    dev_idx: u8,
    register: u8,
    timeout_ms: u32,
) -> Result<Vec<u8>, HidppIoFailure> {
    let handle = open_path_result(path, Access::Write, true)
        .map_err(|win32| HidppIoFailure::OpenFailed { win32 })?;
    let frame = [0x10u8, dev_idx, 0x81, register, 0x00, 0x00, 0x00];
    let write = io_once(handle.raw(), IoOp::Write(&frame), timeout_ms);
    if write.leaked {
        return Err(HidppIoFailure::WriteFailed);
    }
    if write.transferred != Some(7) {
        return Err(HidppIoFailure::WriteFailed);
    }
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HidppIoFailure::ReadTimeout);
        }
        let mut buffer = vec![0u8; 7];
        let read = io_once(
            handle.raw(),
            IoOp::Read(&mut buffer),
            remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32,
        );
        if read.leaked {
            return Err(HidppIoFailure::ReadTimeout);
        }
        let Some(count) = read.transferred else {
            return Err(HidppIoFailure::ReadTimeout);
        };
        let count = count as usize;
        if count < 4 {
            continue;
        }
        buffer.truncate(count.min(7));
        if buffer[0] != 0x10 || buffer[1] != dev_idx {
            continue;
        }
        if buffer[2] == 0x81 && buffer[3] == register {
            return Ok(buffer);
        }
        if buffer.len() >= 6 && buffer[2] == 0x8F && buffer[3] == 0x81 && buffer[4] == register {
            return Ok(buffer);
        }
    }
}

// ---- 2026-12-23 batch 2: Sony INZONE Mouse-A, Corsair Slipstream v2, AJAZZ AK820 Pro (RAW81) ----

fn sony_mouse_parse(raw: &[u8], index: u8) -> Option<u8> {
    let data = if raw.len() == 65 && raw[0] == 0x00 {
        &raw[1..]
    } else {
        raw
    };
    if data.len() < 5 || data[3] < 1 {
        return None;
    }
    let value = data[4];
    match (data[0], data[1]) {
        (0xA0, 0x04) | (0x99, 0x03) if index == 0x04 && value <= 3 => Some(value),
        (0xA0, 0x09) | (0x99, 0x02) if index == 0x09 && value <= 1 => Some(value),
        _ => None,
    }
}

fn sony_mouse_ask(handle: &Handle, in_len: usize, index: u8) -> Option<u8> {
    let mut request = [0u8; 65];
    request[1] = 0xA0;
    request[2] = index;
    drain_handle(handle, in_len, 8);
    if !handle_write_sized(handle, &request, 65, 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(1000);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 200) as u32;
        if let Some(raw) = handle_read(handle, in_len.max(65), left)
            && let Some(value) = sony_mouse_parse(&raw, index)
        {
            return Some(value);
        }
    }
    None
}

fn read_sony_inzone_mouse(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    const GRADES: [u8; 4] = [15, 40, 65, 90];
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(65);
        let Some(grade) = sony_mouse_ask(&handle, in_len, 0x04) else {
            continue;
        };
        let charging = sony_mouse_ask(&handle, in_len, 0x09) == Some(1);
        return Some(ok_reading(GRADES[grade as usize], charging));
    }
    None
}

fn sabre_v3_reply(raw: &[u8], endpoint: u8, cmd: u8) -> Option<(u8, Vec<u8>)> {
    for start in 0..=1usize {
        if start == 1 && (raw.is_empty() || raw[0] != 0) {
            break;
        }
        if raw.len() < start + 5 {
            break;
        }
        if raw[start] == endpoint && raw[start + 3] == cmd {
            return Some((raw[start + 4], raw[start + 5..].to_vec()));
        }
    }
    None
}

fn corsair_slipstream_ask(
    handle: &Handle,
    in_len: usize,
    endpoint: u8,
    prop: u8,
    size: usize,
) -> Option<(u8, Vec<u8>)> {
    let mut frame = vec![0u8; size.max(6)];
    frame[1] = endpoint;
    frame[2] = 0x01;
    frame[3] = 0x01;
    frame[4] = 0x02;
    frame[5] = prop;
    for _ in 0..8 {
        if handle_read(handle, in_len, 30).is_none() {
            break;
        }
    }
    if !handle_write_sized(handle, &frame, frame.len(), 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 200) as u32;
        if let Some(raw) = handle_read(handle, in_len, left)
            && let Some(reply) = sabre_v3_reply(&raw, endpoint, 0x02)
        {
            return Some(reply);
        }
    }
    None
}

fn read_corsair_slipstream_v2(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let pid = dev.pid.to_ascii_uppercase();
    let receiver = matches!(pid.as_str(), "2B1B" | "2B42");
    let endpoint = if receiver { 1u8 } else { 0u8 };
    for interface in custom_interfaces(dev, profile) {
        let in_len = usize::from(interface.in_len).max(64);
        if pid == "2B1B" && interface.out_len < 64 {
            continue;
        }
        let size = if pid == "2B42" {
            513usize
        } else if receiver {
            65usize
        } else {
            usize::from(interface.out_len).max(65)
        };
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let Some((status, data)) = corsair_slipstream_ask(&handle, in_len, endpoint, 0x0F, size)
        else {
            continue;
        };
        if status != 0 || data.len() < 2 {
            continue;
        }
        let raw_level = u16::from(data[0]) | (u16::from(data[1]) << 8);
        if !(10..=1000).contains(&raw_level) {
            continue;
        }
        let charging =
            corsair_slipstream_ask(&handle, in_len, endpoint, 0x10, size).is_some_and(
                |(status, data)| {
                    if status != 0 {
                        return false;
                    }
                    let value = u16::from(data.first().copied().unwrap_or(0))
                        | (u16::from(data.get(1).copied().unwrap_or(0)) << 8);
                    value == 1
                },
            );
        return Some(ok_reading((raw_level / 10) as u8, charging));
    }
    None
}

fn parse_corsair_nxp_battery(raw: &[u8]) -> Option<(u8, bool)> {
    let frame = if raw.first() == Some(&0x00) && raw.get(1) == Some(&0x0E) {
        &raw[1..]
    } else {
        raw
    };
    const LEVELS: [u8; 5] = [0, 15, 30, 50, 100];
    if frame.len() < 6 || frame[0] != 0x0E || frame[1] != 0x50 {
        return None;
    }
    let level = frame[4];
    let status = frame[5];
    if !(1..=4).contains(&level) || !(1..=3).contains(&status) {
        return None;
    }
    Some((LEVELS[usize::from(level)], status == 2))
}

/// 定位 K63 接收器的 FFC2 集合：0x0003 应答通道在 MI_00、0x0004 写通道在 MI_01，
/// Windows 把两个 USB 接口枚举成不同 HID 实例，所以按同一物理设备归组跨接口取用。
fn corsair_nxp_interfaces(dev: &DeviceSpec, profile: &Profile) -> Vec<Interface> {
    let vid = dev.vid.to_ascii_uppercase();
    let pid = dev.pid.to_ascii_uppercase();
    let wired_pid = dev.wired_pid.to_ascii_uppercase();
    let want_bluetooth = link_filter(&dev.link);
    let usage_page = profile.match_rule.usage_page;
    let all: Vec<Interface> = list_interfaces(0xFF00, true, false)
        .into_iter()
        .filter(|interface| {
            let device = &interface.dev;
            device.usage_page == usage_page
                && matches!(device.usage, 0x0003 | 0x0004)
                && device.vid == vid
                && (device.pid == pid
                    || (!wired_pid.is_empty() && device.pid == wired_pid))
                && want_bluetooth.is_none_or(|want| device.is_bluetooth == want)
        })
        .collect();
    let dev_key = all
        .iter()
        .filter(|interface| {
            !dev.instance.is_empty() && interface.dev.instance.eq_ignore_ascii_case(&dev.instance)
        })
        .find_map(|interface| physical_device_key(&interface.dev.path));
    all.into_iter()
        .filter(|interface| {
            if dev.instance.is_empty()
                || interface.dev.instance.eq_ignore_ascii_case(&dev.instance)
            {
                return true;
            }
            match (&dev_key, physical_device_key(&interface.dev.path)) {
                (Some(want), Some(got)) => *want == got,
                _ => true,
            }
        })
        .collect()
}

fn read_corsair_nxp(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let interfaces = corsair_nxp_interfaces(dev, profile);
    let listen = interfaces
        .iter()
        .find(|interface| interface.dev.usage == 0x0003)?;
    let listen_in = usize::from(listen.in_len).max(64);
    let listen_handle = open_path_with(&listen.dev.path, Access::Write, true)?;
    let mut queued = None;
    for _ in 0..64 {
        let Some(raw) = handle_read(&listen_handle, listen_in, 1) else {
            break;
        };
        if let Some(reading) = parse_corsair_nxp_battery(&raw) {
            queued = Some(reading);
        }
    }
    if let Some((level, charging)) = queued {
        return Some(ok_reading(level, charging));
    }
    let mut long_request = vec![0u8; 65];
    long_request[1] = 0x0E;
    long_request[2] = 0x50;
    let requests = [long_request, vec![0x0E, 0x50]];
    let mut ask_interfaces: Vec<&Interface> = interfaces
        .iter()
        .filter(|interface| interface.dev.usage == 0x0004 && interface.out_len > 0)
        .collect();
    ask_interfaces.extend(
        interfaces
            .iter()
            .filter(|interface| interface.dev.usage == 0x0003 && interface.out_len > 0),
    );
    for request in &requests {
        let mut written = false;
        for ask in &ask_interfaces {
            let Some(handle) = open_path_with(&ask.dev.path, Access::Write, true) else {
                continue;
            };
            if handle_write(&handle, request, 300) {
                written = true;
                break;
            }
        }
        if !written {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(2000);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 100) as u32;
            if let Some(raw) = handle_read(&listen_handle, listen_in, left)
                && let Some((level, charging)) = parse_corsair_nxp_battery(&raw)
            {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CherryK63wOnline {
    Online,
    Offline,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CherryK63wBattery {
    Reading { level: u8, charging: bool },
    Offline,
    Unsupported,
}

fn cherry_k63w_request(bytes: &[u8]) -> [u8; 64] {
    let mut frame = [0u8; 64];
    let count = bytes.len().min(frame.len());
    frame[..count].copy_from_slice(&bytes[..count]);
    let sum = frame[3..]
        .iter()
        .fold(0u16, |acc, byte| acc.wrapping_add(u16::from(*byte)));
    let [low, high] = sum.to_le_bytes();
    frame[1] = low;
    frame[2] = high;
    frame
}

fn parse_cherry_k63w_online(raw: &[u8]) -> Option<CherryK63wOnline> {
    if raw.len() < 9 || raw[0] != 0x04 || raw[3] != 0xAA {
        return None;
    }
    if matches!(raw[7], 0xFF | 0xFE) {
        return Some(CherryK63wOnline::Unsupported);
    }
    Some(if raw[7] == 0x00 && raw[8] == 0xFF {
        CherryK63wOnline::Online
    } else {
        CherryK63wOnline::Offline
    })
}

fn parse_cherry_k63w_battery(raw: &[u8], command: u8) -> Option<CherryK63wBattery> {
    if raw.len() < 10 || raw[0] != 0x04 || raw[3] != command {
        return None;
    }
    if matches!(raw[7], 0xFF | 0xFE) {
        return Some(CherryK63wBattery::Unsupported);
    }
    if raw[7] != 0 || raw[8] == 0 || raw[8] > 100 {
        return Some(CherryK63wBattery::Offline);
    }
    Some(CherryK63wBattery::Reading {
        level: raw[8],
        charging: raw[9] == 1,
    })
}

fn cherry_k63w_exchange<T>(
    handle: &Handle,
    in_len: usize,
    frame: &[u8; 64],
    timeout_ms: u64,
    mut accept: impl FnMut(&[u8]) -> Option<T>,
) -> Option<T> {
    drain_handle(handle, in_len, 8);
    if !handle_write(handle, frame, 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 100) as u32;
        if let Some(raw) = handle_read(handle, in_len, left)
            && let Some(value) = accept(&raw)
        {
            return Some(value);
        }
    }
    None
}

fn read_cherry_xtrfy_k63w(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let wired = interface.dev.pid.eq_ignore_ascii_case("0142");
        if !wired {
            let online_frame = cherry_k63w_request(&[0x04, 0x00, 0x00, 0xAA]);
            if let Some(CherryK63wOnline::Offline) =
                cherry_k63w_exchange(&handle, in_len, &online_frame, 1500, |raw| {
                    parse_cherry_k63w_online(raw)
                })
            {
                return None;
            }
        }
        let battery_frame = cherry_k63w_request(&[0x04, 0x00, 0x00, 0x9A, 0x06]);
        let reading = cherry_k63w_exchange(&handle, in_len, &battery_frame, 2000, |raw| {
            parse_cherry_k63w_battery(raw, 0x9A)
        });
        let reading = match reading {
            Some(CherryK63wBattery::Unsupported) => {
                let fallback = cherry_k63w_request(&[0x04, 0x00, 0x00, 0x1A, 0x06]);
                cherry_k63w_exchange(&handle, in_len, &fallback, 2000, |raw| {
                    parse_cherry_k63w_battery(raw, 0x1A)
                })
            }
            other => other,
        };
        if let Some(CherryK63wBattery::Reading { level, charging }) = reading {
            return Some(ok_reading(level, charging));
        }
        if matches!(
            reading,
            Some(CherryK63wBattery::Offline | CherryK63wBattery::Unsupported)
        ) {
            return None;
        }
    }
    None
}

fn raw81_window(value: u8) -> bool {
    matches!(value, 0x5A..=0x5C | 0x61)
}

fn raw81_clean(bytes: &[u8]) -> bool {
    bytes.iter().all(|&byte| !raw81_window(byte))
}

fn raw81_crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn raw81_build_request(seed0: u64) -> Option<[u8; 33]> {
    let mut seed = seed0 | 1;
    for _ in 0..4096 {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let session = 1 + ((seed >> 32) % 255) as u8;
        let sequence = ((seed >> 8) & 0xFFFF) as u16;
        let seq_hi = (sequence >> 8) as u8;
        let seq_lo = sequence as u8;
        if session == 0x81 || !raw81_clean(&[session, seq_hi, seq_lo]) {
            continue;
        }
        let mut body = [0u8; 25];
        body[0] = 0x13;
        body[1] = 0x02;
        let mut mask = None;
        for candidate in 0..=255u16 {
            let m = candidate as u8;
            if raw81_window(m) || body.iter().any(|&b| raw81_window(b ^ m)) {
                continue;
            }
            mask = Some(m);
            break;
        }
        let Some(mask) = mask else {
            continue;
        };
        let mut tail = [0u8; 26];
        tail[0] = mask;
        for index in 0..25 {
            tail[1 + index] = body[index] ^ mask;
        }
        let mut full = [0u8; 32];
        full[0] = 0xC6;
        full[1] = session;
        full[2] = seq_hi;
        full[3] = seq_lo;
        let mut crc_input = Vec::with_capacity(30);
        crc_input.extend_from_slice(&full[..4]);
        crc_input.extend_from_slice(&tail);
        let crc = raw81_crc16(&crc_input);
        full[4] = (crc >> 8) as u8;
        full[5] = crc as u8;
        full[6..].copy_from_slice(&tail);
        if !raw81_clean(&full) {
            continue;
        }
        let sum = 0x81u32
            + full
                .iter()
                .map(|&byte| u32::from(byte))
                .sum::<u32>();
        if raw81_window((sum & 0xFF) as u8) {
            continue;
        }
        let mut request = [0u8; 33];
        request[1..].copy_from_slice(&full);
        return Some(request);
    }
    None
}

fn parse_raw81_reply(raw: &[u8]) -> Option<(u8, bool)> {
    let r = strip_report_zero(raw);
    if r.len() < 31 || r[0] != 0x07 || r[1] != 0x13 || r[2] != 0x02 {
        return None;
    }
    if r[6] & 0x08 != 0 {
        return None;
    }
    let permille = u16::from(r[24]) | (u16::from(r[25]) << 8);
    let level = if permille <= 1000 {
        ((permille + 5) / 10) as u8
    } else if r[5] <= 100 {
        r[5]
    } else {
        return None;
    };
    (level <= 100).then_some((level, r[30] == 2))
}

fn read_ajazz_raw81(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    static SEED: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0x1234_5678_9ABC_DEF1);
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(33);
        for _ in 0..3 {
            let seed =
                SEED.fetch_add(0x9E37_79B9_7F4A_7C15, std::sync::atomic::Ordering::Relaxed);
            let request = raw81_build_request(seed)?;
            drain_handle(&handle, in_len, 8);
            if !handle_write_sized(&handle, &request, 33, 300) {
                continue;
            }
            let deadline = Instant::now() + Duration::from_millis(400);
            while Instant::now() < deadline && !read_should_abort() {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 150) as u32;
                if let Some(raw) = handle_read(&handle, in_len, left)
                    && let Some((level, charging)) = parse_raw81_reply(&raw)
                {
                    return Some(ok_reading(level, charging));
                }
            }
        }
    }
    None
}

fn read_rog_strix_go_wired(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    read_rog_strix_go(dev, profile).map(|result| ReadResult {
        charging: true,
        ..result
    })
}

// ---- ROCCAT Kone Pro Air / Kone XP Air / Syn Max Air（1E7D，来源 krisgfx9 roccat） ----

fn parse_roccat_kone_pro(raw: &[u8]) -> Option<u8> {
    let raw = strip_report_zero(raw);
    if raw.len() < 6 || raw[0] != 0x90 || raw[1] != 0x0A || raw[2] != 0x04 {
        return None;
    }
    (1..=100).contains(&raw[5]).then_some(raw[5])
}

fn read_roccat_kone_pro(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let cable = dev.pid.eq_ignore_ascii_case("2C92");
    let request = [0x00u8, 0x90, 0x0A];
    for interface in custom_interfaces(dev, profile) {
        if cable {
            if interface.dev.usage_page != 0xFF13
                || interface.dev.interface_no != Some(1)
                || interface.in_len != 65
                || interface.out_len != 65
            {
                continue;
            }
        } else if interface.dev.usage_page != 0xFF00
            || interface.in_len != 65
            || interface.out_len != 65
        {
            continue;
        }
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        drain_handle(&handle, 65, 4);
        if !handle_write_sized(&handle, &request, 65, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(600);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 150) as u32;
            if let Some(raw) = handle_read(&handle, 65, left)
                && let Some(level) = parse_roccat_kone_pro(&raw)
            {
                return Some(ok_reading(level, cable));
            }
        }
    }
    None
}

fn roccat_xp_read(path: &str, target: u8, cmd: u8, op: u8) -> Option<Vec<u8>> {
    let mut request = [0u8; 30];
    request[0] = 0x06;
    request[1] = target;
    request[2] = cmd;
    request[3] = op;
    if !set_feature_access(path, &request, 30, Access::Zero) {
        return None;
    }
    thread::sleep(Duration::from_millis(90));
    read_feature_compat(path, 0x06, 30).filter(|reply| reply.len() >= 5 && reply[0] == 0x06)
}

fn roccat_xp_link(path: &str) -> bool {
    let mut linked = false;
    for op in [0x04u8, 0x05u8] {
        let mut answered = false;
        let mut reply = Vec::new();
        for attempt in 0..20 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(50));
            }
            let Some(found) = roccat_xp_read(path, 0, 0, op) else {
                return false;
            };
            reply = found;
            if reply[3] != 0 {
                answered = true;
                break;
            }
        }
        if !answered || reply[3] != 0x08 {
            return false;
        }
        if op == 0x05 {
            linked = reply.len() > 13 && reply[13] == 0x01;
        }
    }
    linked
}

fn parse_roccat_xp_battery(reply: &[u8]) -> Option<(u8, bool)> {
    if reply.len() < 8
        || reply[0] != 0x06
        || reply[2] != 0x44
        || reply[3] != 0x08
        || reply[6] > 1
        || reply[7] > 100
    {
        return None;
    }
    Some((reply[7], reply[6] == 0))
}

fn read_roccat_kone_xp(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let cable = dev.pid.eq_ignore_ascii_case("2CB2");
    let target = if cable { 0 } else { 1 };
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        if interface.dev.interface_no != Some(2)
            || interface.dev.usage_page != 0xFF03
            || interface.feat_len != 30
        {
            continue;
        }
        if !cable && !roccat_xp_link(path) {
            continue;
        }
        let Some(reply) = roccat_xp_read(path, target, 0x44, 0x07) else {
            continue;
        };
        if let Some((level, charging)) = parse_roccat_xp_battery(&reply) {
            return Some(ok_reading(level, charging || cable));
        }
    }
    None
}

fn roccat_syn_percent(mv: i32) -> u8 {
    const POINTS: [(i32, i32); 20] = [
        (4080, 100),
        (4040, 97),
        (4000, 92),
        (3960, 86),
        (3920, 78),
        (3900, 74),
        (3880, 70),
        (3840, 66),
        (3820, 63),
        (3800, 60),
        (3780, 53),
        (3760, 45),
        (3740, 34),
        (3720, 26),
        (3700, 20),
        (3680, 15),
        (3660, 11),
        (3640, 7),
        (3600, 3),
        (3500, 0),
    ];
    if mv >= POINTS[0].0 {
        return 100;
    }
    if mv <= POINTS[POINTS.len() - 1].0 {
        return 0;
    }
    for pair in POINTS.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if mv <= a.0 && mv >= b.0 {
            let value = b.1 + (mv - b.0) * (a.1 - b.1) / (a.0 - b.0);
            return value.clamp(0, 100) as u8;
        }
    }
    0
}

fn parse_roccat_syn(raw: &[u8]) -> Option<(u8, bool)> {
    let raw = strip_report_zero(raw);
    if raw.len() < 10 || raw[0] != 0x8A || raw[1] != 0x83 || raw[2] != 0x06 {
        return None;
    }
    let millivolts = i32::from(raw[6]) | (i32::from(raw[7]) << 8);
    let charging = raw.len() > 10 && raw[10] == 0x01;
    Some((roccat_syn_percent(millivolts), charging))
}

fn read_roccat_syn_max(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let request = [0x00u8, 0x8A, 0x07, 0x06, 0x01];
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        drain_handle(&handle, in_len, 4);
        if !handle_write_sized(&handle, &request, out_len, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            if let Some(raw) = handle_read(&handle, in_len, left)
                && let Some((level, charging)) = parse_roccat_syn(&raw)
            {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

// ---- Razer Barracuda X 2022（1532:054E/0550 YS-Tech 桥，Airoha RACE 50 41/50 49） ----

static BARRACUDA_X_SEQ: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn barracuda_x_next_seq() -> u8 {
    let previous = BARRACUDA_X_SEQ.load(std::sync::atomic::Ordering::Relaxed);
    let next = previous % 127 + 1;
    BARRACUDA_X_SEQ.store(next, std::sync::atomic::Ordering::Relaxed);
    next
}

fn barracuda_x_frame(rid: u8, cmd: &[u8]) -> [u8; 64] {
    let mut frame = [0u8; 64];
    if rid == 0x01 {
        frame[..3].copy_from_slice(&[0x01, 0x80, cmd.len() as u8]);
        let count = cmd.len().min(61);
        frame[3..3 + count].copy_from_slice(&cmd[..count]);
    } else {
        frame[..3].copy_from_slice(&[0x02, 0x80, cmd.len() as u8]);
        let count = cmd.len().min(59);
        frame[5..5 + count].copy_from_slice(&cmd[..count]);
        let crc = crc16_xmodem(&frame);
        frame[3] = crc as u8;
        frame[4] = (crc >> 8) as u8;
    }
    frame
}

fn barracuda_x_chunk<'a>(raw: &'a [u8], rid: u8) -> &'a [u8] {
    match rid {
        0x02 if raw.len() >= 2 && raw[0] == 0x02 => {
            let count = raw[1] as usize;
            let end = (2 + count).min(raw.len());
            &raw[2..end]
        }
        0x01 if raw.len() >= 3 && raw[0] == 0x01 && raw[1] == 0x80 => {
            let count = raw[2] as usize;
            let end = (3 + count).min(raw.len());
            &raw[3..end]
        }
        _ => &[],
    }
}

fn barracuda_x_feed(buffer: &mut Vec<u8>, data: &[u8]) -> Vec<Vec<u8>> {
    buffer.extend_from_slice(data);
    let mut frames = Vec::new();
    loop {
        let Some(start) = buffer.windows(2).position(|window| window == [0x50, 0x49]) else {
            let keep = buffer.last() == Some(&0x50);
            buffer.clear();
            if keep {
                buffer.push(0x50);
            }
            return frames;
        };
        buffer.drain(..start);
        if buffer.len() < 10 {
            return frames;
        }
        let end = 10 + (usize::from(buffer[8]) | (usize::from(buffer[9]) << 8));
        if buffer.len() < end {
            return frames;
        }
        frames.push(buffer.drain(..end).collect());
    }
}

fn barracuda_x_get_value(frame: &[u8], cmd: u8) -> Option<u8> {
    (frame.len() >= 14
        && frame[2] == 0x08
        && frame[10] == cmd
        && frame[11] == 0x01
        && frame[12] >= 1)
        .then_some(frame[13])
}

fn barracuda_x_send_command(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    rid: u8,
    cmd: &[u8],
) -> bool {
    let frame = barracuda_x_frame(rid, cmd);
    if rid == 0x01 {
        return handle_write_sized(handle, &frame, out_len.max(64), 300);
    }
    for attempt in 0..5 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(50));
        }
        if !handle_write_sized(handle, &frame, out_len.max(64), 300) {
            return false;
        }
        match get_input_report_handle(handle, 0x02, in_len.max(64))
            .and_then(|raw| raw.get(1).copied())
        {
            Some(b'O') => return true,
            Some(b'F') => continue,
            _ => return false,
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn barracuda_x_send(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    rid: u8,
    buffer: &mut Vec<u8>,
    group: u8,
    body: &[u8],
    wait_ms: u64,
    sent: &mut bool,
    matcher: impl Fn(&[u8], u8) -> bool,
) -> Option<Vec<u8>> {
    let seq = barracuda_x_next_seq();
    let mut cmd = vec![0x50, 0x41, group, seq];
    cmd.extend_from_slice(body);
    *sent = barracuda_x_send_command(handle, in_len, out_len, rid, &cmd);
    if !*sent {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 300) as u32;
        let Some(raw) = handle_read(handle, in_len.max(64), left) else {
            continue;
        };
        let chunk = barracuda_x_chunk(&raw, rid);
        for frame in barracuda_x_feed(buffer, chunk) {
            if frame.len() >= 12 && matcher(&frame, seq) {
                return Some(frame);
            }
        }
    }
    None
}

fn barracuda_x_read_interface(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    rid: u8,
) -> Option<(u8, bool)> {
    let mut buffer = Vec::new();
    let mut sent = false;
    let remote = |on: bool, buffer: &mut Vec<u8>, sent: &mut bool| -> bool {
        barracuda_x_send(
            handle,
            in_len,
            out_len,
            rid,
            buffer,
            0x0E,
            &[0x02, 0xE1, u8::from(on)],
            800,
            sent,
            |frame, seq| frame[10] == 0x0E && frame[11] == 0x80 | seq,
        )
        .is_some_and(|frame| frame[12] == 0)
    };
    let on = remote(true, &mut buffer, &mut sent);
    let reached = sent;
    let level = if on {
        barracuda_x_send(
            handle,
            in_len,
            out_len,
            rid,
            &mut buffer,
            0x08,
            &[0x03, 0x21, 0x00, 0x00],
            1500,
            &mut sent,
            |frame, _| barracuda_x_get_value(frame, 0x21).is_some(),
        )
        .and_then(|frame| barracuda_x_get_value(&frame, 0x21))
        .filter(|&level| level <= 100)
    } else {
        None
    };
    let charging = level.is_some()
        && barracuda_x_send(
            handle,
            in_len,
            out_len,
            rid,
            &mut buffer,
            0x08,
            &[0x03, 0x2A, 0x00, 0x00],
            1500,
            &mut sent,
            |frame, _| barracuda_x_get_value(frame, 0x2A).is_some(),
        )
        .and_then(|frame| barracuda_x_get_value(&frame, 0x2A))
        == Some(1);
    if reached {
        let _ = remote(false, &mut buffer, &mut sent);
    }
    level.map(|level| (level, charging))
}

fn read_razer_barracuda_x_2022(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let rid = if dev.pid.eq_ignore_ascii_case("0552") {
        0x01
    } else {
        0x02
    };
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        drain_handle(&handle, in_len, 4);
        if rid == 0x01 {
            let handshake = [0x01u8, 0x40];
            if handle_write_sized(&handle, &handshake, out_len, 300) {
                let deadline = Instant::now() + Duration::from_millis(500);
                while Instant::now() < deadline && !read_should_abort() {
                    let left = deadline
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .clamp(1, 200) as u32;
                    if let Some(raw) = handle_read(&handle, in_len, left)
                        && raw.len() >= 2
                        && raw[0] == 0x01
                        && raw[1] == 0x40
                    {
                        break;
                    }
                }
            }
        }
        if let Some((level, charging)) =
            barracuda_x_read_interface(&handle, in_len, out_len, rid)
        {
            return Some(ok_reading(level, charging));
        }
    }
    None
}

fn keychron_8k_payload(cmd: u8) -> [u8; 64] {
    let mut payload = [0u8; 64];
    payload[0] = cmd;
    payload[2] = 0x81;
    payload[3] = 0x01;
    let sum = payload[..63]
        .iter()
        .fold(0u16, |acc, &byte| acc.wrapping_add(u16::from(byte)));
    payload[63] = (0xA1u16.wrapping_sub(sum) & 0xFF) as u8;
    payload
}

fn keychron_8k_echo(frame: &[u8]) -> bool {
    frame.len() >= 13
        && frame[2] == 0x81
        && frame[3] == 0x01
        && frame[4..].iter().all(|byte| *byte == 0)
}

fn decode_keychron_8k(legacy: Option<&[u8]>, receiver: Option<&[u8]>) -> Option<(u8, bool)> {
    let legacy = legacy.filter(|r| {
        r.len() >= 13 && r[0] == 0x01 && r[3] == 0x01 && !keychron_8k_echo(r)
    });
    if let Some(r1) = legacy
        && u16::from_le_bytes([r1[6], r1[7]]) == 0x3434
        && r1[11] <= 100
    {
        return Some((r1[11], r1[10] != 0));
    }
    if let Some(r) = receiver.filter(|r| {
        r.len() >= 13 && r[0] == 0x41 && r[3] == 0x01 && !keychron_8k_echo(r)
    })
        && r[10] <= 3
        && r[11] <= 100
    {
        return Some((r[11], r[10] == 1));
    }
    if let Some(r1) = legacy
        && r1[10] <= 3
        && (1..=100).contains(&r1[11])
        && (1..=8).contains(&r1[5])
    {
        return Some((r1[11], r1[10] == 1));
    }
    None
}

fn keychron_8k_ask(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    cmd: u8,
) -> Option<Vec<u8>> {
    let payload = keychron_8k_payload(cmd);
    let mut request = Vec::with_capacity(out_len.max(64));
    if out_len >= 65 {
        request.push(0x00);
    }
    request.extend_from_slice(&payload);
    drain_handle(handle, in_len, 8);
    if !handle_write_sized(handle, &request, out_len.max(64), 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 150) as u32;
        let raw = handle_read(handle, in_len.max(64), left)?;
        let reply = strip_report_zero(&raw);
        if reply.len() >= 13 && reply[0] == cmd && reply[3] == 0x01 {
            return Some(reply.to_vec());
        }
    }
    None
}

fn keychron_8k_read_interface(interface: &Interface) -> Option<(u8, bool)> {
    let handle = open_path_with(&interface.dev.path, Access::Write, true)?;
    let in_len = usize::from(interface.in_len).max(64);
    let out_len = usize::from(interface.out_len);
    let legacy = keychron_8k_ask(&handle, in_len, out_len, 0x01);
    let receiver = if legacy.as_deref().is_some_and(|r| {
        r.len() >= 13
            && r[0] == 0x01
            && r[3] == 0x01
            && u16::from_le_bytes([r[6], r[7]]) == 0x3434
    }) {
        None
    } else {
        keychron_8k_ask(&handle, in_len, out_len, 0x41)
    };
    decode_keychron_8k(legacy.as_deref(), receiver.as_deref())
}

fn read_keychron_link_km(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let out_len = usize::from(interface.out_len).max(64);
        let in_len = usize::from(interface.in_len).max(64);
        if let Some(raw) = query_matching(
            &interface.dev.path,
            &[0xB3, 0x06],
            out_len,
            in_len,
            profile.sampling.request_timeout_ms as u32,
            Some(profile),
            WriteMode::WriteFile,
        ) {
            let (level, charging) = parse_report(profile, &raw, false);
            if let Some(level) = level {
                return Some(ok_reading(level.clamp(0, 100) as u8, charging));
            }
        }
        if let Some((level, charging)) = keychron_8k_read_interface(&interface) {
            return Some(ok_reading(level, charging));
        }
    }
    None
}

fn read_keychron_8k_receiver(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        if let Some((level, charging)) = keychron_8k_read_interface(&interface) {
            return Some(ok_reading(level, charging));
        }
    }
    None
}

fn read_keychron_nape(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let receiver = dev.pid.eq_ignore_ascii_case("D026");
    let force_charging = dev.pid.eq_ignore_ascii_case("0440");
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len);
        let out_len = usize::from(interface.out_len);
        if receiver
            && keychron_nape_query(&handle, in_len, out_len, &[0xB2], parse_keychron_nape_slot_bool)
                != Some(true)
        {
            continue;
        }
        if let Some((level, charging)) =
            keychron_nape_battery_query(&handle, in_len, out_len)
        {
            return Some(ok_reading(level, charging || force_charging));
        }
    }
    None
}

// ---- JBL HIDV3（0ECB 系列，FF12 Feature 88 / Input 86） ----

fn parse_jbl_hidv3(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() < 16
        || raw[..6] != [0x86, 0x00, 0xDD, 0x01, 0x00, 0x01]
        || raw[10] & 0x80 != 0
        || raw[11..13] != [0x0D, 0x00]
        || raw[13..15] == [0, 0]
        || raw[15] & 0x7F > 100
    {
        return None;
    }
    Some((raw[15] & 0x7F, raw[15] & 0x80 != 0))
}

fn read_jbl_hidv3(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    const REQUEST: [u8; 11] = [
        0x88, 0x00, 0xDD, 0x01, 0x00, 0x01, 0x00, 0x02, 0x00, 0x0D, 0x00,
    ];
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(16);
        let feat_len = usize::from(interface.feat_len).max(11);
        drain_handle(&handle, in_len, 4);
        if !set_feature_handle(&handle, &REQUEST, feat_len) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 150) as u32;
            if let Some(raw) = handle_read(&handle, in_len, left)
                && let Some((level, charging)) = parse_jbl_hidv3(&raw)
            {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

// ---- Ninjutso Ten / Sora V3（093A Feature 06 16B）与 Sprime / Sora V2（1915 Feature 05 32B） ----

fn ninjutso_feature6_query(path: &str, cmd: u8) -> Option<Vec<u8>> {
    let mut request = [0u8; 16];
    request[..5].copy_from_slice(&[0x06, cmd, 0x00, 0x00, 0x01]);
    for _ in 0..3 {
        if !set_feature_access(path, &request, 16, Access::Zero) {
            return None;
        }
        thread::sleep(Duration::from_millis(30));
        if let Some(reply) = read_feature_compat(path, 0x06, 16)
            && reply.len() == 16
            && reply[0] == 0x06
            && reply[1] == cmd
        {
            return Some(reply);
        }
    }
    None
}

fn read_ninjutso_feature6(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let pid = dev.pid.to_ascii_uppercase();
    let ten = matches!(pid.as_str(), "EB01" | "E020" | "EA01");
    let need_online = !pid.eq_ignore_ascii_case("E010");
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        if need_online {
            let online = ninjutso_feature6_query(path, 0x13).and_then(|reply| reply.get(8).copied());
            if online != Some(1) {
                continue;
            }
        }
        let Some(level) = ninjutso_feature6_query(path, 0x12).and_then(|reply| reply.get(8).copied())
        else {
            continue;
        };
        if level > 100 || (!ten && level == 0) {
            continue;
        }
        let charging = ninjutso_feature6_query(path, 0x11)
            .and_then(|reply| reply.get(8).copied())
            .is_some_and(|value| value != 0);
        return Some(ok_reading(level, charging));
    }
    None
}

fn ninjutso_feature5_query(path: &str) -> Option<Vec<u8>> {
    let mut request = [0u8; 32];
    request[..5].copy_from_slice(&[0x05, 0x15, 0x00, 0x00, 0x01]);
    for attempt in 0..4 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(90));
        }
        if !set_feature_access(path, &request, 32, Access::Zero) {
            return None;
        }
        thread::sleep(Duration::from_millis(15));
        if let Some(reply) = read_feature_compat(path, 0x05, 32)
            && reply.len() >= 13
            && reply[0] == 0x05
            && reply[1] == 0x15
            && reply[9] <= 100
        {
            return Some(reply);
        }
    }
    None
}

fn read_sprime_feature5(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let cable = matches!(
        dev.pid.to_ascii_uppercase().as_str(),
        "AC11" | "AC12" | "AC13"
    );
    for interface in custom_interfaces(dev, profile) {
        let Some(reply) = ninjutso_feature5_query(&interface.dev.path) else {
            continue;
        };
        let full = reply[11] != 0;
        let online = cable || reply[12] != 0;
        if !online {
            continue;
        }
        let level = if full { 100 } else { reply[9] };
        let charging = reply[10] != 0 || (cable && !full);
        return Some(ok_reading(level, charging));
    }
    None
}

// ---- Incott G23（093A:522C，Feature 09 9B：先 8F 身份，再 89 电量） ----

const INCOTT_FEATURE_LEN: usize = 9;
const INCOTT_IDENTITY_COMMAND: [u8; 8] = [0x8F, 0, 0, 0, 0, 0, 0, 0];
const INCOTT_BATTERY_COMMAND: [u8; 8] = [0x89, 0, 0, 0, 0, 0, 0, 0];

/// 身份回包：09 8F 01 02 ...，offset 2 是 guard=1，offset 3 是型号码=2（G23）。
fn incott_identity_ok(frame: &[u8]) -> bool {
    frame.len() == INCOTT_FEATURE_LEN
        && frame[0] == 0x09
        && frame[1] == 0x8F
        && frame[2] == 0x01
        && frame[3] == 0x02
}

/// 电量回包：09 89 level|flags ... online ...，在线时才取低 7 位；
/// 不根据最高位猜充电（上游把充电标为 Unknown）。
fn incott_level(frame: &[u8]) -> Option<u8> {
    if frame.len() != INCOTT_FEATURE_LEN
        || frame[0] != 0x09
        || frame[1] != 0x89
        || frame[7] != 0x01
    {
        return None;
    }
    let level = frame[2] & 0x7F;
    (level <= 100).then_some(level)
}

/// 写一帧 9B Feature 09 并重读同一帧：首读 30ms，旧回显时后两次各等 20ms。
/// 无应答、短帧或帧头不符立即失败（上游不把无应答判离线，只结束本轮）。
fn incott_exchange(path: &str, command: [u8; 8]) -> Option<Vec<u8>> {
    let mut request = [0u8; INCOTT_FEATURE_LEN];
    request[0] = 0x09;
    request[1..].copy_from_slice(&command);
    if !set_feature_access(path, &request, INCOTT_FEATURE_LEN, Access::Zero) {
        return None;
    }
    for attempt in 0..3 {
        thread::sleep(Duration::from_millis(if attempt == 0 { 30 } else { 20 }));
        let reply = read_feature_compat(path, 0x09, INCOTT_FEATURE_LEN)?;
        if reply.len() != INCOTT_FEATURE_LEN || reply[0] != 0x09 {
            return None;
        }
        if reply[1] == command[0] {
            return Some(reply);
        }
    }
    None
}

fn read_incott_g23(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    // 上游只授权 093A:522C 这一路接收器，有线 622C 不进入读取。
    if !dev.pid.eq_ignore_ascii_case("522C") {
        return None;
    }
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        let Some(identity) = incott_exchange(path, INCOTT_IDENTITY_COMMAND) else {
            continue;
        };
        if !incott_identity_ok(&identity) {
            continue;
        }
        let Some(status) = incott_exchange(path, INCOTT_BATTERY_COMMAND) else {
            continue;
        };
        if let Some(level) = incott_level(&status) {
            return Some(ok_reading(level, false));
        }
    }
    None
}

// ---- Ninjutso Sora V2 8K（1915:AE8A/AE8C，Feature 05 32B + 74B 紧凑回退） ----

fn sora_state_query(compact: bool) -> [u8; 32] {
    let mut query = [0u8; 32];
    query[..5].copy_from_slice(&[0x05, 0x15, 0x00, 0x00, 0x01]);
    if compact {
        query[7] = 0x04;
    }
    query
}

fn sora_profile_request() -> [u8; 32] {
    let mut request = [0u8; 32];
    request[..8].copy_from_slice(&[0x05, 0x0D, 0x00, 0x00, 0x01, 0x00, 0x00, 0x16]);
    request
}

fn sora_settings_request(profile: u8) -> [u8; 74] {
    let mut request = [0u8; 74];
    request[..7].copy_from_slice(&[0x04, 0x26, 0x00, 0x00, 0x01, 0x00, profile]);
    request
}

/// 32B Feature 5 状态回包：仅接收器（非线材）且在线位 [12]==1。
/// full=1 只接受 level 0/100 并返回 100%/不充电；full=0 时 0 不作有效电量。
fn parse_sora_v2_state(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() != 32 || raw[0] != 0x05 || raw[1] != 0x15 {
        return None;
    }
    if raw == sora_state_query(false).as_slice() || raw == sora_state_query(true).as_slice() {
        return None;
    }
    if raw[12] != 1 {
        return None;
    }
    let (level, charging, full) = (raw[9], raw[10], raw[11]);
    if level > 100 || charging > 1 || full > 1 {
        return None;
    }
    if full == 1 {
        return matches!(level, 0 | 100).then_some((100, false));
    }
    (level != 0).then_some((level, charging == 1))
}

/// 上游仅对「32B、05 15 开头、不是 8K 查询帧、level==0」的首回包重试一次。
fn sora_state_retryable(raw: &[u8]) -> bool {
    raw.len() == 32
        && raw[0] == 0x05
        && raw[1] == 0x15
        && raw != sora_state_query(true).as_slice()
        && raw[9] == 0
}

fn parse_sora_v2_profile(raw: &[u8]) -> Option<u8> {
    if raw.len() == 32 && raw[0] == 0x05 && raw[9] != 0 {
        Some(raw[9])
    } else {
        None
    }
}

fn parse_sora_v2_settings(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() != 74 || raw[0] != 0x04 || raw[17] > 1 {
        return None;
    }
    let level = raw[16];
    if level > 100 {
        return None;
    }
    // 上游原样：报销前 71 字节（不含 [71]），不取模，与 [72..74] 的 u16le 比较。
    let sum: u32 = raw[..71].iter().map(|&byte| u32::from(byte)).sum();
    let expected = u32::from(raw[72]) | (u32::from(raw[73]) << 8);
    (sum == expected).then_some((level, raw[17] == 1))
}

fn sora_send_feature(
    path: &str,
    frame: &[u8],
    report_id: u8,
    read_len: usize,
    wait_ms: u64,
) -> Option<Vec<u8>> {
    if !set_feature_access(path, frame, frame.len(), Access::Zero) {
        return None;
    }
    thread::sleep(Duration::from_millis(wait_ms));
    read_feature_compat(path, report_id, read_len)
}

fn sora_legacy_profile(path: &str) -> Option<u8> {
    let request = sora_profile_request();
    for attempt in 0..2 {
        let reply = sora_send_feature(path, &request, 0x05, 32, 15)?;
        if let Some(profile) = parse_sora_v2_profile(&reply) {
            return Some(profile);
        }
        // 只有「32B、report 5、profile 0」的首回包按上游重发一次。
        if attempt == 0 && reply.len() == 32 && reply[0] == 0x05 && reply[9] == 0 {
            continue;
        }
        return None;
    }
    None
}

fn sora_legacy_settings(path: &str, profile: u8) -> Option<(u8, bool)> {
    let request = sora_settings_request(profile);
    let reply = sora_send_feature(path, &request, 0x04, 74, 90)?;
    parse_sora_v2_settings(&reply)
}

fn read_sora_v2_8k(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        let state_query = sora_state_query(true);
        for attempt in 0..2 {
            let Some(reply) = sora_send_feature(path, &state_query, 0x05, 32, 15) else {
                break;
            };
            if let Some((level, charging)) = parse_sora_v2_state(&reply) {
                return Some(ok_reading(level, charging));
            }
            if attempt == 0 && sora_state_retryable(&reply) {
                thread::sleep(Duration::from_millis(15));
                continue;
            }
            break;
        }
        // 状态查询失败后保守回退 32B profile + 74B 紧凑 settings。
        let Some(profile_id) = sora_legacy_profile(path) else {
            continue;
        };
        let Some((level, charging)) = sora_legacy_settings(path, profile_id) else {
            continue;
        };
        return Some(ok_reading(level, charging));
    }
    None
}

// ---- HyperX Cloud Flight 2（03F0:0AC1，FF90:FF00 64/64：主动 50→51 + 被动 FB13 回退） ----

fn hyperx_cf2_request() -> [u8; 64] {
    let mut request = [0u8; 64];
    request[0] = 0x50;
    request[1] = 0x02;
    request
}

/// 主动回包：51 02 <level> <state> ... <voltage u16le>；state 1/2 视为充电/满电。
/// 电量为 0 或超过 100 均拒绝（0 表示未就绪，不显示 0%）；电压为 0 的回包不作电量。
fn parse_hyperx_cf2_active(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() != 64
        || raw[0] != 0x51
        || raw[1] != 0x02
        || !(1..=100).contains(&raw[2])
        || (raw[6] | raw[7]) == 0
    {
        return None;
    }
    Some((raw[2], matches!(raw[3], 1 | 2)))
}

/// 旧被动 FB13：仅电量，充电未知。
fn parse_hyperx_cf2_passive(raw: &[u8]) -> Option<u8> {
    if raw.len() >= 4 && raw[0] == 0xFB && raw[1] == 0x13 && (1..=100).contains(&raw[3]) {
        Some(raw[3])
    } else {
        None
    }
}

fn read_hyperx_cf2(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let passive_wait = profile
        .passive
        .map(|passive| passive.initial_wait_ms)
        .unwrap_or(3000)
        .clamp(100, 10_000) as u32;
    for interface in custom_interfaces(dev, profile) {
        let in_len = usize::from(interface.in_len);
        let out_len = usize::from(interface.out_len);
        if in_len != 64 {
            continue;
        }
        let mut fallback = None;
        if interface.feat_len == 0
            && out_len == 64
            && let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true)
        {
            drain_handle(&handle, in_len, 16);
            let request = hyperx_cf2_request();
            let sent = handle_write(&handle, &request, 400);
            if sent {
                let deadline = Instant::now() + Duration::from_millis(480);
                while Instant::now() < deadline && !read_should_abort() {
                    let left = deadline
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .clamp(1, 480) as u32;
                    let Some(raw) = handle_read(&handle, in_len, left) else {
                        break;
                    };
                    if let Some((level, charging)) = parse_hyperx_cf2_active(&raw) {
                        return Some(ok_reading(level, charging));
                    }
                    if let Some(level) = parse_hyperx_cf2_passive(&raw) {
                        fallback = Some(level);
                    }
                }
            }
        }
        if let Some(level) = fallback {
            return Some(ok_reading(level, false));
        }
        // 主动查询无应答或接口无主动协议时，保留原有被动监听路径。
        if let Some(raw) = read_passive(
            &interface.dev.path,
            in_len,
            passive_wait,
            profile,
            Some(&interface.dev.pid),
        ) {
            let (level, charging) = parse_report(profile, &raw, false);
            if let Some(level) = level {
                return Some(ReadResult {
                    state: BatteryState::Ok,
                    level: Some(level.clamp(0, 100) as u8),
                    charging,
                });
            }
        }
    }
    None
}

// ---- BETOP KP20 EB（20BC:5191，00FF/FF00 usage 0003，02 15 查询 + XInput 在线门控） ----

/// 回包 02 15 <level 1..100> 00 <5S>，只有高半字节 5 的字节才有效；低半字节表示充电。
fn parse_betop_kp20_plain(raw: &[u8], length: usize) -> Option<(u8, bool)> {
    if raw.len() != length
        || raw.len() < 5
        || raw.len() > 64
        || raw[0] != 0x02
        || raw[1] != 0x15
        || raw[3] != 0
        || (raw[4] & 0xF0) != 0x50
        || !(1..=100).contains(&raw[2])
    {
        return None;
    }
    Some((raw[2], raw[4] & 0x0F != 0))
}

/// 上游 myfinder 的完整 XInput 拓扑门控：不是只看「任意槽位在线」，还要求
/// 目标接收器同一物理父设备下存在 XInput 手柄子接口，且 online 槽位数大于
/// 外来 XInput 接口数，避免别的手柄在线、KP20 关机时误写接收器。
fn betop_kp20_xinput_online(target_path: &str) -> bool {
    let active_slots = crate::xinput::active_slots();
    if active_slots == 0 {
        return false;
    }
    let Some(target_parent) = physical_device_key(target_path) else {
        return false;
    };
    let all = list_interfaces(0, true, false);
    let mut self_keys = std::collections::HashSet::new();
    self_keys.insert(target_parent.clone());
    let mut has_self_gamepad = false;
    for entry in &all {
        let device = &entry.dev;
        if device.usage_page != 0x0001 || device.usage != 0x0005 {
            continue;
        }
        let parent = physical_device_key(&device.path);
        if parent.as_deref() == Some(target_parent.as_str()) {
            has_self_gamepad = true;
            self_keys.insert(target_parent.clone());
            continue;
        }
        // 唯一一台 gated 接收器时，上游还接受 Xbox 兼容 ID (045E:028E) 且
        // 产品串含 BEITONG/BETOP 的 XInput 子接口作为自身证据。
        if device.vid.eq_ignore_ascii_case("045E") && device.pid.eq_ignore_ascii_case("028E") {
            let product = open_interface(&device.path, true)
                .map(|handle| hid_strings(handle.raw()).0)
                .unwrap_or_default()
                .to_uppercase();
            if product.contains("BEITONG") || product.contains("BETOP") {
                has_self_gamepad = true;
                self_keys.insert(parent.unwrap_or_else(|| device.path.clone()));
            }
        }
    }
    if !has_self_gamepad {
        return false;
    }
    let mut foreign = std::collections::HashSet::new();
    for entry in &all {
        let device = &entry.dev;
        if device.usage_page != 0x0001 || device.usage != 0x0005 {
            continue;
        }
        let is_xinput = device.path.to_ascii_lowercase().contains("&ig_")
            || (device.vid.eq_ignore_ascii_case("045E") && device.pid.eq_ignore_ascii_case("028E"));
        if !is_xinput {
            continue;
        }
        let key = physical_device_key(&device.path).unwrap_or_else(|| device.path.clone());
        if !self_keys.contains(&key) {
            foreign.insert(key);
        }
    }
    active_slots > foreign.len()
}

fn read_betop_kp20(dev: &DeviceSpec, _profile: &Profile) -> Option<ReadResult> {
    if !dev.vid.eq_ignore_ascii_case("20BC") || !dev.pid.eq_ignore_ascii_case("5191") {
        return None;
    }
    let targets: Vec<Interface> = list_interfaces(0x00FF, true, false)
        .into_iter()
        .filter(|interface| {
            let device = &interface.dev;
            device.vid.eq_ignore_ascii_case("20BC")
                && device.pid.eq_ignore_ascii_case("5191")
                && matches_instance_for(device, dev)
                && matches!(
                    (device.usage_page, device.usage),
                    (0x00FF, 0x0003) | (0xFF00, 0x0003)
                )
        })
        .collect();
    let Some(first) = targets.first() else {
        return None;
    };
    // 上游硬件安全门控：手柄关机仅接收器在场时绝不写查询帧。
    if !betop_kp20_xinput_online(&first.dev.path) {
        return None;
    }
    for interface in targets {
        let device = &interface.dev;
        let in_len = usize::from(interface.in_len);
        let out_len = usize::from(interface.out_len);
        if !(5..=64).contains(&in_len) || !(5..=64).contains(&out_len) {
            continue;
        }
        let Some(handle) = open_path_with(&device.path, Access::Write, true) else {
            continue;
        };
        drain_handle(&handle, in_len, 16);
        let mut request = vec![0u8; out_len];
        request[0] = 0x02;
        request[1] = 0x15;
        if !handle_write(&handle, &request, 400) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(800);
        let mut reads = 0;
        while Instant::now() < deadline && reads < 16 && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 800) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                break;
            };
            reads += 1;
            if let Some((level, charging)) = parse_betop_kp20_plain(&raw, in_len) {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

// ---- Corsair Bragi（1B1C:0A6B/0A73，FF42:0001，bare 64B，route 09→08，0x0F 电量/0x10 充电） ----

fn corsair_bragi_request(route: u8, prop: u8) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[..4].copy_from_slice(&[0x02, route, 0x02, prop]);
    frame
}

/// 回复裸 64B 或带报告 ID 的 65B；支持 Dark Core 形 01 02 00 <v LE> 与
/// Virtuoso/HS80 形 01 <src> 02 00 <v LE>。只认原形，绝不把别的帧当电量。
fn corsair_bragi_value(raw: &[u8]) -> Option<u16> {
    let data = if raw.len() >= 65 { &raw[1..] } else { raw };
    if data.len() < 5 || data[0] != 0x01 {
        return None;
    }
    if data[1] == 0x02 && data[2] == 0x00 {
        return Some(u16::from_le_bytes([data[3], data[4]]));
    }
    if data.len() >= 6 && data[1] == 0x01 && data[2] == 0x02 && data[3] == 0x00 {
        return Some(u16::from_le_bytes([data[4], data[5]]));
    }
    None
}

fn parse_corsair_bragi_level(raw: &[u8]) -> Option<u8> {
    let value = corsair_bragi_value(raw)?;
    (value > 0 && value <= 1000).then_some((value / 10) as u8)
}

/// 属性 0x10：1=充电，2=电池；其它值不当作状态。
fn parse_corsair_bragi_charge(raw: &[u8]) -> Option<bool> {
    match corsair_bragi_value(raw)? {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

fn corsair_bragi_ask<T>(
    handle: &Handle,
    deadline: Instant,
    route: u8,
    prop: u8,
    parse: impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    if Instant::now() >= deadline || !handle_write(handle, &corsair_bragi_request(route, prop), 300) {
        return None;
    }
    let mut reads = 0;
    while Instant::now() < deadline && reads < 96 && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 10_000) as u32;
        let Some(raw) = handle_read(handle, 65, left) else {
            break;
        };
        reads += 1;
        if let Some(value) = parse(&raw) {
            return Some(value);
        }
    }
    None
}

/// 0A6B/0A73 只在 FF42:0001（应答通道，64/64）上问答；FF42:0002 是通知通道，不能写。
fn corsair_bragi_interface_ok(interface: &Interface) -> bool {
    interface.dev.usage_page == 0xFF42
        && interface.dev.usage == 0x0001
        && interface.in_len == 64
        && interface.out_len == 64
}

fn read_corsair_bragi_native(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let pid = dev.pid.to_ascii_uppercase();
    if !matches!(pid.as_str(), "0A6B" | "0A73") {
        return None;
    }
    let total_ms = (profile.sampling.total_timeout_s * 1000.0).round() as u64;
    // 上游总预算 7s（首个应答实测约 4.7s）；这里留一点余量但不超过 8.5s，
    // 避免 profile 的 total_timeout_s=12s 时无谓等待太久。
    let budget = total_ms.saturating_sub(250).clamp(3_000, 8_500);
    let deadline = Instant::now() + Duration::from_millis(budget);
    let mut interfaces: Vec<Interface> = list_interfaces(0xFF00, true, false)
        .into_iter()
        .filter(|interface| {
            interface.dev.vid.eq_ignore_ascii_case("1B1C")
                && interface.dev.pid.eq_ignore_ascii_case(&pid)
                && corsair_bragi_interface_ok(interface)
                && matches_instance_for(&interface.dev, dev)
        })
        .collect();
    interfaces.sort_by_key(|interface| {
        (
            u8::from(interface.dev.usage != 0x0001),
            interface.dev.interface_no.unwrap_or(99),
        )
    });
    for interface in interfaces {
        if Instant::now() >= deadline || read_should_abort() {
            break;
        }
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        drain_handle(&handle, 65, 16);
        let mut chosen = None;
        for route in [0x09u8, 0x08] {
            if Instant::now() >= deadline || read_should_abort() {
                break;
            }
            let ask_deadline = deadline.min(Instant::now() + Duration::from_millis(6_000));
            if let Some(level) =
                corsair_bragi_ask(&handle, ask_deadline, route, 0x0F, parse_corsair_bragi_level)
            {
                chosen = Some((route, level));
                break;
            }
        }
        let Some((route, level)) = chosen else {
            continue;
        };
        // 第二次同问用于确认；静默取首读，两次不一致拒绝。
        if Instant::now() < deadline && !read_should_abort() {
            let confirm_deadline = deadline.min(Instant::now() + Duration::from_millis(3_000));
            if let Some(second) = corsair_bragi_ask(
                &handle,
                confirm_deadline,
                route,
                0x0F,
                parse_corsair_bragi_level,
            ) && second != level
            {
                continue;
            }
        }
        let mut charging = false;
        if Instant::now() < deadline && !read_should_abort() {
            let charge_deadline = deadline.min(Instant::now() + Duration::from_millis(3_000));
            if let Some(value) =
                corsair_bragi_ask(&handle, charge_deadline, route, 0x10, parse_corsair_bragi_charge)
            {
                charging = value;
            }
        }
        return Some(ok_reading(level, charging));
    }
    None
}

// ---- Pulsar Fusion2 Sonix（3710:3402/3406/5402/5403/5404） ----

fn pulsar_fusion2_request() -> [u8; 65] {
    let mut request = [0u8; 65];
    request[2..5].copy_from_slice(&[0x08, 0x81, 0x01]);
    let sum: u16 = request[1..63].iter().map(|&byte| u16::from(byte)).sum();
    request[63..].copy_from_slice(&sum.to_le_bytes());
    request
}

fn read_pulsar_fusion2(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let cable = matches!(dev.pid.to_ascii_uppercase().as_str(), "3402" | "3406" | "3404");
    let request = pulsar_fusion2_request();
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        for _ in 0..3 {
            if !set_feature_access(path, &request, 65, Access::Zero) {
                break;
            }
            let mut done = false;
            for _ in 0..6 {
                thread::sleep(Duration::from_millis(50));
                let Some(reply) = read_feature_compat(path, 0x00, 65) else {
                    continue;
                };
                if reply.len() < 8 || reply[2..5] != [0x08, 0x81, 0x01] {
                    continue;
                }
                if reply[1] == 0x01 {
                    done = true;
                    if reply[7] <= 100 && (reply[7] > 0 || cable) {
                        return Some(ok_reading(reply[7], cable));
                    }
                    break;
                }
            }
            if done {
                break;
            }
        }
    }
    None
}

// ---- 8BitDo Retro 87（2DC8:202E 接收器 / 2028 有线） ----

fn retro87_query(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    cmd: u8,
) -> Option<Vec<u8>> {
    let mut frame = [0u8; 64];
    frame[..3].copy_from_slice(&[0x81, 0x04, cmd]);
    drain_handle(handle, in_len, 4);
    if !handle_write_sized(handle, &frame, out_len.max(64), 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 90) as u32;
        let Some(raw) = handle_read(handle, in_len.max(64), left) else {
            continue;
        };
        if raw.len() >= 3 && raw[0] == 0x02 && raw[1] == 0x04 {
            if raw[2] == 0xC0 {
                return Some(raw[..3].to_vec());
            }
            if raw.len() >= 11 && raw[2] == 0x03 && raw[3] == cmd {
                return Some(raw);
            }
        }
    }
    None
}

fn read_8bitdo_retro87(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let cable = dev.pid.eq_ignore_ascii_case("2028");
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        if !cable {
            let Some(link) = retro87_query(&handle, in_len, out_len, 0x0B) else {
                continue;
            };
            if link.len() < 11 || link[2] != 0x03 || link[10] == 0 {
                continue;
            }
        }
        let Some(reply) = retro87_query(&handle, in_len, out_len, 0x0A) else {
            continue;
        };
        if reply.len() < 11 || reply[2] != 0x03 || reply[3] != 0x0A || reply[10] > 100 {
            continue;
        }
        let level = reply[10];
        if level == 0 {
            continue;
        }
        return Some(ok_reading(level, cable && level < 100));
    }
    None
}

// ---- GameSir SapJoy（3537:100E/103E/1050，FFA0 32B→64B） ----

fn parse_gamesir_sapjoy(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() < 15 || raw[0] != 0x06 || raw[2] != 0x0A || raw[3] != 0x01 {
        return None;
    }
    if raw[13] == 0xFF {
        return Some((100, true));
    }
    if raw[13] == 0 {
        return None;
    }
    Some((raw[13].min(100), false))
}

fn read_gamesir_sapjoy(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let request = [0x07u8, 0x03, 0x0A, 0x01];
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(32);
        drain_handle(&handle, in_len, 4);
        if !handle_write_sized(&handle, &request, out_len, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(900);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            if let Some(raw) = handle_read(&handle, in_len, left)
                && let Some((level, charging)) = parse_gamesir_sapjoy(&raw)
            {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

// ---- EWEADN A5 Pro / BYCOMBO G5 MS（258A:0136/0138，FF02:0002 Feature 520B） ----

fn eweadn_a5pro_query(path: &str, len: usize, cmd: u8, arg: u8) -> Option<Vec<u8>> {
    let mut request = [0u8; 520];
    request[0] = 0x09;
    request[1] = cmd.wrapping_add(arg).wrapping_add(2);
    request[2] = cmd;
    request[3] = arg;
    request[4] = 0x01;
    request[6] = 0x01;
    if !set_feature_access(path, &request, len, Access::Zero) {
        return None;
    }
    for _ in 0..3 {
        thread::sleep(Duration::from_millis(60));
        if let Some(reply) = read_feature_compat(path, 0x09, len)
            && reply.len() >= 9
            && reply[0] == 0x09
            && reply[2] == cmd
            && reply[3] == arg
        {
            return Some(reply);
        }
    }
    None
}

fn eweadn_a5pro_result(raw: u8, wired_present: bool) -> Option<ReadResult> {
    if wired_present || raw == 0xFF {
        return Some(ReadResult {
            state: BatteryState::Ok,
            level: None,
            charging: true,
        });
    }
    (raw <= 100).then(|| ok_reading(raw, false))
}

fn read_eweadn_a5pro(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let wired = dev.pid.eq_ignore_ascii_case("0136");
    let wired_present = wired || present_usb_device("258A", "0136");
    if wired_present {
        return eweadn_a5pro_result(0, true);
    }
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        let len = usize::from(interface.feat_len).clamp(11, 520);
        let Some(probe) = eweadn_a5pro_query(path, len, 0x07, 0x00) else {
            continue;
        };
        if probe.get(8) == Some(&0) {
            continue;
        }
        let Some(reply) = eweadn_a5pro_query(path, len, 0x09, 0x01) else {
            continue;
        };
        if reply[2] != 0x09
            || reply[3] != 0x01
            || reply[4] != 0x01
            || reply[6] != 0x01
            || reply[7] != 0
        {
            continue;
        }
        if let Some(result) = eweadn_a5pro_result(reply[8], false) {
            return Some(result);
        }
    }
    None
}

// ---- ASUS TUF Gaming H3 Wireless（0B05:1963，FF00 Feature FF 64B） ----

fn asus_tuf_percent(mv: i32) -> u8 {
    const KNOTS: [(i32, i32); 8] = [
        (3320, 0),
        (3500, 8),
        (3600, 20),
        (3700, 35),
        (3800, 55),
        (3900, 70),
        (4000, 85),
        (4150, 100),
    ];
    let percent = if mv <= KNOTS[0].0 {
        0
    } else if mv >= KNOTS[KNOTS.len() - 1].0 {
        100
    } else {
        KNOTS
            .windows(2)
            .find(|pair| mv >= pair[0].0 && mv <= pair[1].0)
            .map_or(0, |pair| {
                let (a, b) = (pair[0], pair[1]);
                a.1 + (mv - a.0) * (b.1 - a.1) / (b.0 - a.0)
            })
    };
    (((percent + 24) / 25) * 25).clamp(0, 100) as u8
}

fn parse_asus_tuf_h3(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    if raw.len() < 13 || raw[0] != 0xFF || raw[1] != 0x12 || raw[3] != 0xFE || raw[9] == 0x0A {
        return None;
    }
    let millivolts = i32::from(raw[11]) | (i32::from(raw[12]) << 8);
    if millivolts == 0 {
        return Some(None);
    }
    if !(2500..=4500).contains(&millivolts) {
        return None;
    }
    Some(Some((asus_tuf_percent(millivolts), raw[9] == 0x05)))
}

fn read_asus_tuf_h3(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut request = [0u8; 64];
    request[..9].copy_from_slice(&[0xFF, 0x07, 0x00, 0xFD, 0x04, 0x0C, 0xF1, 0x02, 0x01]);
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        if !set_feature_access(path, &request, 64, Access::Zero) {
            continue;
        }
        for _ in 0..4 {
            thread::sleep(Duration::from_millis(50));
            let Some(reply) = read_feature_compat(path, 0xFF, 64) else {
                continue;
            };
            match parse_asus_tuf_h3(&reply) {
                Some(Some((level, charging))) => return Some(ok_reading(level, charging)),
                Some(None) => continue,
                None => continue,
            }
        }
    }
    None
}

// ---- MAONO PD200W / DGM20W 无线麦克风（352F:040E/041A，000C:0001 64B report C4） ----

fn maono_request() -> [u8; 64] {
    let mut request = [0u8; 64];
    request[..7].copy_from_slice(&[0xC4, 0x09, 0x00, 0x00, 0x04, 0x42, 0x00]);
    let sum: u16 = request[..7]
        .iter()
        .fold(0u16, |acc, &byte| acc.wrapping_add(u16::from(byte)));
    let sum = 0u16.wrapping_sub(sum);
    request[7..9].copy_from_slice(&sum.to_le_bytes());
    request
}

fn parse_maono(raw: &[u8]) -> Option<u8> {
    let len = usize::from(*raw.get(1)?);
    if raw.first() != Some(&0xC4)
        || len < 11
        || len > raw.len()
        || raw.get(2..5) != Some(&[0, 0, 0x04][..])
    {
        return None;
    }
    let end = len - 2;
    if end < 5 || (end - 5) % 4 != 0 {
        return None;
    }
    let sum: u16 = raw[..end]
        .iter()
        .fold(0u16, |acc, &byte| acc.wrapping_add(u16::from(byte)));
    let sum = 0u16.wrapping_sub(sum);
    if u16::from_le_bytes([raw[end], raw[end + 1]]) != sum {
        return None;
    }
    for pair in raw[5..end].as_chunks::<4>().0 {
        if u16::from_le_bytes([pair[0], pair[1]]) == 0x0042 {
            let value = u16::from_le_bytes([pair[2], pair[3]]);
            return (value <= 100).then_some(value as u8);
        }
    }
    None
}

fn read_maono(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let request = maono_request();
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        drain_handle(&handle, in_len, 4);
        if !handle_write_sized(&handle, &request, out_len, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(1000);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 150) as u32;
            if let Some(raw) = handle_read(&handle, in_len, left)
                && let Some(level) = parse_maono(&raw)
            {
                return (level > 0).then(|| ok_reading(level, false));
            }
        }
    }
    None
}

// ---- Keychron K5 Max（0A50 A4 查询）与 K10 HE ANSI（0EA0 被动推送） ----

fn read_keychron_kb_raw(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    cmd: u8,
    wait_ms: u64,
) -> Option<(u8, bool)> {
    let mut frame = [0u8; 33];
    frame[1] = cmd;
    drain_handle(handle, in_len, 4);
    if !handle_write_sized(handle, &frame, out_len.max(33), 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 150) as u32;
        let Some(raw) = handle_read(handle, in_len.max(33), left) else {
            continue;
        };
        let reply = strip_report_zero(&raw);
        if reply.len() >= 5 && reply[0] == 0xA4 && reply[1] <= 100 {
            return Some((reply[1], reply[4] == 1));
        }
    }
    None
}

fn read_keychron_kb(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let k10 = dev.pid.eq_ignore_ascii_case("0EA0");
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(
            &interface.dev.path,
            if k10 { Access::Read } else { Access::Write },
            true,
        ) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(33);
        let out_len = usize::from(interface.out_len).max(33);
        if k10 {
            let deadline = Instant::now() + Duration::from_millis(2600);
            while Instant::now() < deadline && !read_should_abort() {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 300) as u32;
                let Some(raw) = handle_read(&handle, in_len, left) else {
                    continue;
                };
                let reply = strip_report_zero(&raw);
                if reply.len() >= 7
                    && reply[5..7] == [4, 1]
                    && reply[0] == 0xA4
                    && reply[1] <= 100
                {
                    return Some(ok_reading(reply[1], reply[4] == 1));
                }
            }
        } else {
            for _ in 0..2 {
                if let Some((level, charging)) =
                    read_keychron_kb_raw(&handle, in_len, out_len, 0xA4, 400)
                {
                    return Some(ok_reading(level, charging));
                }
            }
        }
    }
    None
}

/// SKN 青龙 4.0 等 QMK/VIA 键盘：原厂固件无 raw HID 电量命令（0xA4 回 FF，
/// 诊断记录为明确结论）；只读 A4 查询，刷入社区 KC_GET_BATTERY 固件后可用。
fn read_skn_qmk_via(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(33);
        let out_len = usize::from(interface.out_len).max(33);
        drain_handle(&handle, in_len, 4);
        let mut request = [0u8; 33];
        request[1] = 0xA4;
        let mut any_reply = false;
        for attempt in 0..2 {
            if read_should_abort() {
                return None;
            }
            if !handle_write_sized(&handle, &request, out_len, 300) {
                break;
            }
            let deadline = Instant::now() + Duration::from_millis(400);
            while Instant::now() < deadline && !read_should_abort() {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 150) as u32;
                let Some(raw) = handle_read(&handle, in_len, left) else {
                    break;
                };
                any_reply = true;
                if strip_report_zero(&raw).first() == Some(&0xFF) {
                    diag::parse_reject(&profile.id, SKN_VIA_UNSUPPORTED_REASON);
                    return None;
                }
                let (level, charging) = parse_report(profile, &raw, false);
                if let Some(level) = level {
                    return Some(ok_reading(level.clamp(0, 100) as u8, charging));
                }
                if attempt == 1 {
                    break;
                }
            }
        }
        if !any_reply {
            diag::parse_reject(
                &profile.id,
                "无有效电量应答（0xA4 超时；原厂 QMK/VIA 固件无 raw HID 电量命令）",
            );
        }
        return None;
    }
    None
}

fn parse_vgn_siren(raw: &[u8]) -> Option<(u8, bool)> {
    let raw = if raw.first() == Some(&0x02) { &raw[1..] } else { raw };
    if raw.len() < 4 || raw[0] != 0x0B || raw[1] != 0x01 {
        return None;
    }
    match raw[3] {
        0xFF => Some((10, false)),
        value @ 0..=9 => Some(((value + 1) * 10, false)),
        _ => None,
    }
}

fn read_vgn_siren(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut frame = [0u8; 65];
    frame[..3].copy_from_slice(&[0x02, 0x0B, 0x01]);
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(13);
        let out_len = usize::from(interface.out_len).max(65);
        drain_handle(&handle, in_len, 4);
        if !handle_write_sized(&handle, &frame, out_len, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 150) as u32;
            if let Some(raw) = handle_read(&handle, in_len, left)
                && let Some((level, charging)) = parse_vgn_siren(&raw)
            {
                return Some(ok_reading(level, charging));
            }
        }
    }
    None
}

// ---- Orbital Pathfinder V1（1915:0746/0747，FF0A Nordic/DMS 帧） ----

fn read_orbital_pathfinder(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let cable = dev.pid.eq_ignore_ascii_case("0747");
    let op = if cable { 0x01 } else { 0x41 };
    let request = waizowl_request([op, 0x00, 0x81, 0x01]);
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(65);
        let out_len = usize::from(interface.out_len).max(65);
        drain_handle(&handle, in_len, 4);
        if !handle_write_sized(&handle, &request, out_len, 300) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(600);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 100) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                continue;
            };
            let reply = strip_report_zero(&raw);
            if reply.len() < 64
                || reply[0] != op
                || reply[2] != 0x8E
                || reply[3] != 0x01
                || reply[6] > 100
            {
                continue;
            }
            let checksum = reply[..63]
                .iter()
                .fold(0xA1u8, |acc, &byte| acc.wrapping_sub(byte));
            if checksum != reply[63] {
                continue;
            }
            let state = reply[5];
            if state > 3 {
                continue;
            }
            return Some(ok_reading(reply[6], matches!(state, 1 | 3)));
        }
    }
    None
}

// ---- RAWM HS 接收器（1915 系列，FF00 无编号 64B 报告 0 + JSON/事件流） ----

fn rawm_info_request(unix: u32) -> [u8; 65] {
    let mut request = [0u8; 65];
    request[1..7].copy_from_slice(&[0xC0, 0x8D, 0x01, 0x0D, 0x03, 0x00]);
    request[8..12].copy_from_slice(&unix.to_le_bytes());
    request
}

fn rawm_status_request() -> [u8; 65] {
    let mut request = [0u8; 65];
    request[1..9].copy_from_slice(&[0x87, 0x06, 0x07, 0x42, 0x00, 0x00, 0x00, 0x00]);
    request
}

fn parse_rawm_json(s: &str, key: &str) -> Option<u8> {
    let pattern = format!("\"{key}\":");
    let at = s.find(&pattern)? + pattern.len();
    let digits: String = s[at..].chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || s.len() <= at + digits.len() {
        return None;
    }
    digits.parse::<u16>().ok().filter(|value| *value <= 100).map(|value| value as u8)
}

fn parse_rawm_stream(stream: &[u8]) -> Option<(u8, bool)> {
    let text = String::from_utf8_lossy(stream);
    if let Some(level) = parse_rawm_json(&text, "battery") {
        let charging = parse_rawm_json(&text, "chr").is_some_and(|value| value != 0);
        return Some((level, charging));
    }
    stream
        .windows(9)
        .rev()
        .find(|window| {
            window[..7] == [0xFF, 0xFF, 0xFF, 0xFF, 0x0B, 0x05, 0x17] && window[7] <= 100
        })
        .map(|window| (window[7], window[8] == 1))
}

fn read_rawm_mouse(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as u32);
    let info = rawm_info_request(unix);
    let status = rawm_status_request();
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(65);
        let out_len = usize::from(interface.out_len).max(65);
        drain_handle(&handle, in_len, 4);
        if !handle_write_sized(&handle, &info, out_len, 300)
            || !handle_write_sized(&handle, &status, out_len, 300)
        {
            continue;
        }
        let mut stream = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 200) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                continue;
            };
            let report = strip_report_zero(&raw);
            if report.len() >= 2 && report[0] == 0xC0 && report[1] & 0x80 != 0 {
                let count = usize::from(report[1] & 0x7F);
                let end = (2 + count).min(report.len());
                stream.extend_from_slice(&report[2..end]);
                if let Some((level, charging)) = parse_rawm_stream(&stream) {
                    return Some(ok_reading(level, charging));
                }
            }
        }
    }
    None
}

// ---- Turtle Beach Stealth Pro（10F5:229B/229E，FF13 62B Swarm-II GSI 流） ----

const TURTLE_SINF: [u8; 27] = [
    0x06, 0x18, 0x00, 0x05, 0x5A, 0x14, 0x00, 0x02, 0x99, 0x48, 0x01, 0xC0, 0x4A, 0x01, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x61, 0x00, 0x53, 0x49, 0x6E, 0x66,
];
const TURTLE_GSI: [u8; 27] = [
    0x06, 0x18, 0x00, 0x05, 0x5A, 0x14, 0x00, 0x02, 0x99, 0x48, 0x01, 0x44, 0x14, 0x04, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x61, 0x00, 0x53, 0x47, 0x53, 0x49,
];

fn turtle_gsi_int(s: &str, key: &str) -> Option<u8> {
    let bytes = s.as_bytes();
    let needle = format!("\"{key}\"");
    let start = s.find(&needle)? + needle.len();
    let mut at = start;
    while at < bytes.len() && matches!(bytes[at], b' ' | b':' | b'"') {
        at += 1;
    }
    let mut value = 0u32;
    let begin = at;
    while at < bytes.len() && bytes[at].is_ascii_digit() {
        value = value * 10 + u32::from(bytes[at] - b'0');
        if value > 1000 {
            return None;
        }
        at += 1;
    }
    if at == begin || value > 100 {
        return None;
    }
    Some(value as u8)
}

fn parse_turtle_gsi_stream(stream: &[u8]) -> Option<(u8, bool)> {
    let text = String::from_utf8_lossy(stream);
    if !text.contains("\"GSI\"") || !text.contains("\"KVP\"") {
        return None;
    }
    let level = turtle_gsi_int(&text, "240")?;
    let charging = turtle_gsi_int(&text, "250") == Some(1);
    Some((level, charging))
}

fn read_turtle_beach_swarm2(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut frames = [TURTLE_SINF, TURTLE_GSI, TURTLE_GSI];
    frames[2][12] = 0x11;
    frames[2][13] = 0x01;
    let budgets = [8usize, 10, 5];
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let olen = usize::from(interface.out_len).clamp(27, 62);
        let glen = usize::from(interface.in_len).clamp(16, 62);
        let mut stream = Vec::new();
        for (index, frame) in frames.iter().enumerate() {
            if !handle_write_sized(&handle, frame, olen, 300) {
                break;
            }
            for _ in 0..budgets[index] {
                thread::sleep(Duration::from_millis(45));
                let Some(resp) = get_input_report_handle(&handle, 0x07, glen) else {
                    continue;
                };
                if resp.len() >= 9 && resp[0] == 0x07 && resp[1] > 0 {
                    let take = usize::from(resp[1]).min(resp.len().saturating_sub(3));
                    stream.extend_from_slice(&resp[3..3 + take]);
                    if let Some((level, charging)) = parse_turtle_gsi_stream(&stream) {
                        return Some(ok_reading(level, charging));
                    }
                }
            }
        }
    }
    None
}

// ---- EPOS Capricorn（1395 精确 PID，107B Output 完整帧 + CRC-8，只读电量） ----

const EPOS_REPORT_LENGTH: usize = 107;
const EPOS_TARGET_DEVICE: u16 = 0x0001;
const EPOS_TARGET_HEADSET: u16 = 0x0005;
const EPOS_REQUEST_TIMEOUT_MS: u64 = 1000;

/// Windows 可能把厂商 usage page 的高低字节互换；0xFFFF / 0xFFCD / 任意 >=0xFF00 均算厂商页。
fn epos_vendor_page(page: u16) -> bool {
    page >= 0xFF00 || page.swap_bytes() >= 0xFF00
}

/// BrimDeck Epos.Crc8：多项式 0x07、初值 0xFF、MSB-first；payload `12 00 03 00` → 0xA5。
fn epos_crc8(data: &[u8]) -> u8 {
    let mut crc = 0xFFu8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// 请求帧：`01 EB FE 01 00 04 00 <target LE> 04 00 <CRC8> 00 12 00 03 00`，其余补 0 至 107B。
fn epos_request(target: u16) -> [u8; EPOS_REPORT_LENGTH] {
    let payload = [0x12u8, 0x00, 0x03, 0x00];
    let mut frame = [0u8; EPOS_REPORT_LENGTH];
    frame[..7].copy_from_slice(&[0x01, 0xEB, 0xFE, 0x01, 0x00, 0x04, 0x00]);
    frame[7..9].copy_from_slice(&target.to_le_bytes());
    frame[9..11].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    frame[11] = epos_crc8(&payload);
    frame[12] = 0x00;
    frame[13..17].copy_from_slice(&payload);
    frame
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EposReply {
    Level(u8),
    Asleep,
    Invalid,
}

fn epos_word(raw: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*raw.get(at)?, *raw.get(at + 1)?]))
}

/// BrimDeck Epos.Battery(target, steps)：校验整帧 CRC/group/command 后解电量。
fn epos_parse_reply(raw: &[u8], target: u16) -> EposReply {
    if raw.len() < 13 || raw[0] != 0x01 || raw[1] != 0xEB || raw[2] != 0xFE {
        return EposReply::Invalid;
    }
    let Some(length) = epos_word(raw, 9).map(usize::from) else {
        return EposReply::Invalid;
    };
    if length < 4 || length % 2 != 0 || 13 + length > raw.len() {
        return EposReply::Invalid;
    }
    let Some(crc) = epos_word(raw, 11) else {
        return EposReply::Invalid;
    };
    if crc != u16::from(epos_crc8(&raw[13..13 + length])) {
        return EposReply::Invalid;
    }
    if epos_word(raw, 13) != Some(0x12) || epos_word(raw, 15) != Some(0x03) {
        return EposReply::Invalid;
    }
    let Some(from) = epos_word(raw, 7) else {
        return EposReply::Invalid;
    };
    if target == EPOS_TARGET_HEADSET && from == EPOS_TARGET_DEVICE {
        return EposReply::Asleep;
    }
    if target.checked_sub(1) != Some(from) || length != 6 {
        return EposReply::Invalid;
    }
    let Some(percent) = epos_word(raw, 17) else {
        return EposReply::Invalid;
    };
    if percent > 100 {
        return EposReply::Invalid;
    }
    EposReply::Level(percent as u8)
}

/// 链路策略：Dongle 只问 target 5，Cable 只问 target 1，Either 先 5 后 1。
fn epos_targets(pid: &str) -> Option<&'static [u16]> {
    static DONGLES: [u16; 1] = [EPOS_TARGET_HEADSET];
    static CABLES: [u16; 1] = [EPOS_TARGET_DEVICE];
    static EITHER: [u16; 2] = [EPOS_TARGET_HEADSET, EPOS_TARGET_DEVICE];
    match pid.trim().to_ascii_uppercase().as_str() {
        "0303" | "0089" | "0300" | "0301" => Some(&DONGLES),
        "0101" | "008A" => Some(&CABLES),
        "009E" | "0102" => Some(&EITHER),
        _ => None,
    }
}

/// 按 targets 依次询问；Either 的 target 5 返回未开时先暂定，继续试 target 1（ProbeOnAsleep）。
fn epos_resolve(targets: &[u16], mut ask: impl FnMut(u16) -> EposReply) -> EposReply {
    let mut asleep = false;
    for (index, &target) in targets.iter().enumerate() {
        match ask(target) {
            EposReply::Level(level) => return EposReply::Level(level),
            EposReply::Asleep if target == EPOS_TARGET_HEADSET && index + 1 < targets.len() => {
                asleep = true;
            }
            EposReply::Asleep => return EposReply::Asleep,
            EposReply::Invalid => {}
        }
    }
    if asleep {
        EposReply::Asleep
    } else {
        EposReply::Invalid
    }
}

/// 发一帧 107B 电量请求并等待应答；超时约 `timeout_ms`。
fn epos_ask(handle: &Handle, in_len: usize, target: u16, timeout_ms: u64) -> EposReply {
    let frame = epos_request(target);
    drain_handle(handle, in_len, 16);
    if !handle_write(handle, &frame, 400) {
        return EposReply::Invalid;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        let Some(raw) = handle_read(handle, in_len, left) else {
            break;
        };
        match epos_parse_reply(&raw, target) {
            EposReply::Invalid => {}
            reply => return reply,
        }
    }
    EposReply::Invalid
}

fn read_epos_capricorn(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut saw_asleep = false;
    for interface in custom_interfaces(dev, profile) {
        let Some(targets) = epos_targets(&interface.dev.pid) else {
            continue;
        };
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(19);
        let reply = epos_resolve(targets, |target| {
            epos_ask(&handle, in_len, target, EPOS_REQUEST_TIMEOUT_MS)
        });
        match reply {
            EposReply::Level(level) => return Some(ok_reading(level, false)),
            EposReply::Asleep => saw_asleep = true,
            EposReply::Invalid => {}
        }
    }
    saw_asleep.then_some(ReadResult {
        state: BatteryState::Sleep,
        level: None,
        charging: false,
    })
}

// ---- Jabra GN Protocol（0B0E:2517/2519/2546/2548 等，FF00 usage 1/5，64B，双地址 04/08） ----

const JABRA_GNP_TARGET_DONGLE: u8 = 0x04;
const JABRA_GNP_TARGET_USB: u8 = 0x08;
const JABRA_GNP_SEQUENCE: u8 = 0x20;
const JABRA_GNP_TIMEOUT_MS: u64 = 800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JabraGnpReply {
    Level { level: u8, charging: bool },
    Asleep,
    Invalid,
}

/// BrimDeck Jabra.OnUsb：0B0E:2519 的耳机在 USB 线材上（先问 08）；其余型号经接收器先问 04。
fn jabra_targets(pid: &str) -> [u8; 2] {
    if pid.trim().eq_ignore_ascii_case("2519") {
        [JABRA_GNP_TARGET_USB, JABRA_GNP_TARGET_DONGLE]
    } else {
        [JABRA_GNP_TARGET_DONGLE, JABRA_GNP_TARGET_USB]
    }
}

/// BrimDeck Jabra.Request(to)：`05 <to> 00 20 46 12 02`，补零到 64B 输出报告。
fn jabra_request(to: u8) -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[..7].copy_from_slice(&[
        0x05,
        to,
        0x00,
        JABRA_GNP_SEQUENCE,
        0x46,
        0x12,
        0x02,
    ]);
    frame
}

/// BrimDeck Jabra.Battery(from)：校验以 `from` 应答的帧并解电量/充电/休眠。
fn jabra_parse_reply(raw: &[u8], from: u8) -> JabraGnpReply {
    let r = strip_report_zero(raw);
    if r.len() < 9
        || r[0] != 0x05
        || r[1] != 0x00
        || r[2] != from
        || r[3] != JABRA_GNP_SEQUENCE
        || (r[4] & 0xC0) != 0xC0
    {
        return JabraGnpReply::Invalid;
    }
    if r[5] == 0xFE {
        return if from == JABRA_GNP_TARGET_DONGLE && r[6] == 0xF3 {
            JabraGnpReply::Asleep
        } else {
            JabraGnpReply::Invalid
        };
    }
    let length = usize::from(r[4] & 0x3F);
    if r[5] != 0x12 || r[6] != 0x02 || length < 8 || length + 1 > r.len() {
        return JabraGnpReply::Invalid;
    }
    let level = r[8];
    if !(1..=100).contains(&level) {
        return JabraGnpReply::Invalid;
    }
    JabraGnpReply::Level {
        level,
        charging: r[7] & 0x01 != 0,
    }
}

fn parse_jabra_gnp(raw: &[u8]) -> (Option<i64>, bool) {
    let r = strip_report_zero(raw);
    let Some(&from) = r.get(2) else {
        return (None, false);
    };
    if !matches!(from, JABRA_GNP_TARGET_DONGLE | JABRA_GNP_TARGET_USB) {
        return (None, false);
    }
    match jabra_parse_reply(r, from) {
        JabraGnpReply::Level { level, charging } => (Some(i64::from(level)), charging),
        JabraGnpReply::Asleep | JabraGnpReply::Invalid => (None, false),
    }
}

/// 按 BrimDeck 顺序询问：有读数立即返回；来自 Dongle 的 F3 是休眠并终止（不再问另一地址）；
/// 其他无读数/超时/拒绝继续尝试下一地址。
fn jabra_resolve(targets: &[u8], mut ask: impl FnMut(u8) -> JabraGnpReply) -> JabraGnpReply {
    for &target in targets {
        match ask(target) {
            reply @ (JabraGnpReply::Level { .. } | JabraGnpReply::Asleep) => return reply,
            JabraGnpReply::Invalid => {}
        }
    }
    JabraGnpReply::Invalid
}

fn jabra_ask(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    target: u8,
    timeout_ms: u64,
) -> JabraGnpReply {
    let request = jabra_request(target);
    drain_handle(handle, in_len, 16);
    if !handle_write_sized(handle, &request, out_len, 400) {
        return JabraGnpReply::Invalid;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        let Some(raw) = handle_read(handle, in_len, left) else {
            break;
        };
        match jabra_parse_reply(&raw, target) {
            JabraGnpReply::Invalid => {}
            reply => return reply,
        }
    }
    JabraGnpReply::Invalid
}

fn read_jabra_gnp(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut saw_asleep = false;
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        let targets = jabra_targets(&interface.dev.pid);
        let reply = jabra_resolve(&targets, |target| {
            jabra_ask(&handle, in_len, out_len, target, JABRA_GNP_TIMEOUT_MS)
        });
        match reply {
            JabraGnpReply::Level { level, charging } => return Some(ok_reading(level, charging)),
            JabraGnpReply::Asleep => saw_asleep = true,
            JabraGnpReply::Invalid => {}
        }
    }
    saw_asleep.then_some(ReadResult {
        state: BatteryState::Sleep,
        level: None,
        charging: false,
    })
}

// ---- Sony PULSE Explore（054C:0ECC 接收器 / 054C:0ED0 USB 盒，FeatureGet B0 64B） ----

const SONY_PULSE_REPORT: u8 = 0xB0;
const SONY_PULSE_LENGTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SonyPulseReply {
    Level { level: u8, charging: bool },
    Asleep,
    Invalid,
}

fn sony_pulse_percent(step: u8) -> u8 {
    ((u16::from(step) * 100 + 7) / 15) as u8
}

fn sony_pulse_header(raw: &[u8], model: u8) -> bool {
    raw.len() >= SONY_PULSE_LENGTH
        && raw[0] == SONY_PULSE_REPORT
        && raw[1] == 0x50
        && raw[2] == 0x01
        && raw[29] == 0x11
        && raw[30] == model
}

/// BrimDeck SonyPulse.Wireless / Usb：无线与 USB 盒共用报告，仅 [30] 型号位和在线位语义不同。
fn sony_pulse_parse(raw: &[u8], usb_case: bool) -> SonyPulseReply {
    let model = if usb_case { 0x01 } else { 0x00 };
    if !sony_pulse_header(raw, model) {
        return SonyPulseReply::Invalid;
    }
    let (left, right) = if usb_case {
        (raw[56] & 0x10 != 0, raw[56] & 0x20 != 0)
    } else {
        let linked = raw[39] & 0x01 != 0;
        (
            linked && raw[56] & 0x10 != 0,
            linked && raw[56] & 0x20 != 0,
        )
    };
    if !left && !right {
        return SonyPulseReply::Asleep;
    }
    let left_level = if left {
        sony_pulse_percent(raw[55] & 0x0F)
    } else {
        100
    };
    let right_level = if right {
        sony_pulse_percent(raw[55] >> 4)
    } else {
        100
    };
    let level = left_level.min(right_level);
    if level == 0 {
        return SonyPulseReply::Invalid;
    }
    SonyPulseReply::Level {
        level,
        charging: usb_case && level < 100,
    }
}

fn read_sony_pulse_explore(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut saw_asleep = false;
    for interface in custom_interfaces(dev, profile) {
        let usb_case = interface.dev.pid.eq_ignore_ascii_case("0ED0");
        let Some(raw) =
            read_feature_compat(&interface.dev.path, SONY_PULSE_REPORT, SONY_PULSE_LENGTH)
        else {
            continue;
        };
        match sony_pulse_parse(&raw, usb_case) {
            SonyPulseReply::Level { level, charging } => return Some(ok_reading(level, charging)),
            SonyPulseReply::Asleep => saw_asleep = true,
            SonyPulseReply::Invalid => {}
        }
    }
    saw_asleep.then_some(ReadResult {
        state: BatteryState::Sleep,
        level: None,
        charging: false,
    })
}

// ---- Sony INZONE Buds（054C:0EC2，FF04:0001，HCI GET report 02） ----

const SONY_INZONE_BUD_REPORT: u8 = 0x02;
const SONY_INZONE_BUD_TRANSACTION: u8 = 0x02;
const SONY_INZONE_BUD_REQUEST_LEN: usize = 14;
const SONY_INZONE_BUD_TIMEOUT_MS: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SonyInzoneBudsReply {
    Level { level: u8, charging: bool },
    Asleep,
    Invalid,
}

/// HCI GET：02 0C 01 00 FC 08 96 C3 41 04 01 02 00 <sum(bytes[6..=12])>。
fn sony_inzone_buds_request() -> [u8; SONY_INZONE_BUD_REQUEST_LEN] {
    let mut frame = [
        0x02,
        0x0C,
        0x01,
        0x00,
        0xFC,
        0x08,
        0x96,
        0xC3,
        0x41,
        0x04,
        0x01,
        SONY_INZONE_BUD_TRANSACTION,
        0x00,
        0x00,
    ];
    frame[13] = frame[6..=12]
        .iter()
        .fold(0u8, |acc, &byte| acc.wrapping_add(byte));
    frame
}

/// BrimDeck SonyInzone.Answer / BudsBattery：校验 HCI 事件长度、地址与校验和后解析左右耳与盒。
fn sony_inzone_buds_parse(raw: &[u8]) -> SonyInzoneBudsReply {
    if raw.len() < 15
        || raw[0] != SONY_INZONE_BUD_REPORT
        || raw[2] != 0x04
        || raw[3] != 0xFF
        || raw[5] != 0x00
        || raw[6] != 0x96
        || raw[7] != 0xC3
        || raw[8] >> 4 != 0x1
    {
        return SonyInzoneBudsReply::Invalid;
    }
    let length = usize::from(raw[1]);
    if length < 18 || length > 62 || length + 1 >= raw.len() {
        return SonyInzoneBudsReply::Invalid;
    }
    let sum = raw[5..=length]
        .iter()
        .fold(0u8, |acc, &byte| acc.wrapping_add(byte));
    if sum != raw[length + 1] {
        return SonyInzoneBudsReply::Invalid;
    }
    if raw[9] != 0x04
        || !matches!(raw[10], 0x10 | 0xA0)
        || raw[11] != SONY_INZONE_BUD_TRANSACTION
        || raw[12] != 0x00
    {
        return SonyInzoneBudsReply::Invalid;
    }
    let known = |value: u8| value <= 100 || value == 0xFF;
    if !known(raw[14]) || !known(raw[16]) || !known(raw[18]) {
        return SonyInzoneBudsReply::Invalid;
    }
    let left = (raw[14] <= 100).then_some(raw[14]);
    let right = (raw[16] <= 100).then_some(raw[16]);
    let charging = (raw[13] == 1 && left.is_some()) || (raw[15] == 1 && right.is_some());
    match (left, right) {
        (None, None) => SonyInzoneBudsReply::Asleep,
        _ => SonyInzoneBudsReply::Level {
            level: left.into_iter().chain(right).min().unwrap_or(0),
            charging,
        },
    }
}

fn sony_inzone_buds_ask(
    handle: &Handle,
    path: &str,
    out_len: usize,
    in_len: usize,
    control: bool,
) -> SonyInzoneBudsReply {
    let request = sony_inzone_buds_request();
    let mut frame = vec![0u8; out_len.max(request.len())];
    frame[..request.len()].copy_from_slice(&request);
    drain_handle(handle, in_len, 8);
    let sent = if control {
        set_output_report(path, &frame)
    } else {
        handle_write(handle, &frame, 400)
    };
    if !sent {
        return SonyInzoneBudsReply::Invalid;
    }
    let deadline = Instant::now() + Duration::from_millis(SONY_INZONE_BUD_TIMEOUT_MS);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        let Some(raw) = handle_read(handle, in_len, left) else {
            break;
        };
        match sony_inzone_buds_parse(&raw) {
            SonyInzoneBudsReply::Invalid => {}
            reply => return reply,
        }
    }
    SonyInzoneBudsReply::Invalid
}

fn read_sony_inzone_buds(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut saw_asleep = false;
    for interface in custom_interfaces(dev, profile) {
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        // 先走中断 OUT；只回显 OUT、需要控制传输 SET_REPORT 的固件再回退。
        for control in [false, true] {
            let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
                break;
            };
            match sony_inzone_buds_ask(&handle, &interface.dev.path, out_len, in_len, control) {
                SonyInzoneBudsReply::Level { level, charging } => {
                    return Some(ok_reading(level, charging));
                }
                SonyInzoneBudsReply::Asleep => {
                    saw_asleep = true;
                    break;
                }
                SonyInzoneBudsReply::Invalid => {}
            }
        }
    }
    saw_asleep.then_some(ReadResult {
        state: BatteryState::Sleep,
        level: None,
        charging: false,
    })
}

// ---- SteelSeries Arctis 9（12C2/12C4，接口 0 厂商集合，载荷 00 20） ----

fn read_steelseries_arctis9(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut saw_asleep = false;
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(2);
        let mut frame = vec![0u8; out_len];
        frame[..2].copy_from_slice(&[0x00, 0x20]);
        drain_handle(&handle, in_len, 16);
        if !handle_write(&handle, &frame, 400) {
            continue;
        }
        let deadline = Instant::now() + Duration::from_millis(1000);
        while Instant::now() < deadline && !read_should_abort() {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, u128::from(u32::MAX)) as u32;
            let Some(raw) = handle_read(&handle, in_len, left) else {
                break;
            };
            match steelseries_arctis9_reply(&raw) {
                SteelSeriesArctis9Reply::Level { level, charging } => {
                    return Some(ok_reading(level, charging));
                }
                SteelSeriesArctis9Reply::Asleep => {
                    saw_asleep = true;
                    break;
                }
                SteelSeriesArctis9Reply::Invalid => {}
            }
        }
    }
    saw_asleep.then_some(ReadResult {
        state: BatteryState::Sleep,
        level: None,
        charging: false,
    })
}

// ---- SteelSeries Arctis Pro Wireless（1038:1290，接口 0 厂商集合，41 AA 门控 + 40 AA 档位） ----

const STEELSERIES_PRO_WIRELESS_REPORT_LEN: usize = 31;
const STEELSERIES_PRO_WIRELESS_TIMEOUT_MS: u64 = 1000;

/// 写一帧 `cmd AA`（补零到集合输出长度），循环读直到 `parse` 接受或超时。
fn steelseries_pro_wireless_ask<T>(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    command: u8,
    parse: impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    let mut frame = vec![0u8; out_len.max(STEELSERIES_PRO_WIRELESS_REPORT_LEN)];
    frame[0] = command;
    frame[1] = 0xAA;
    drain_handle(handle, in_len, 16);
    if !handle_write(handle, &frame, 400) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(STEELSERIES_PRO_WIRELESS_TIMEOUT_MS);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        let raw = handle_read(handle, in_len, left)?;
        if let Some(value) = parse(&raw) {
            return Some(value);
        }
    }
    None
}

fn read_steelseries_pro_wireless(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut saw_asleep = false;
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(STEELSERIES_PRO_WIRELESS_REPORT_LEN);
        match steelseries_pro_wireless_ask(
            &handle,
            in_len,
            out_len,
            0x41,
            steelseries_pro_wireless_gate,
        ) {
            Some(true) => {}
            Some(false) => {
                saw_asleep = true;
                continue;
            }
            None => continue,
        }
        if let Some(step) = steelseries_pro_wireless_ask(
            &handle,
            in_len,
            out_len,
            0x40,
            steelseries_pro_wireless_step,
        ) {
            return Some(ok_reading(step * 25, false));
        }
    }
    saw_asleep.then_some(ReadResult {
        state: BatteryState::Sleep,
        level: None,
        charging: false,
    })
}

/// The actual read; runs on the throw-away thread owned by [`read_by_profile`].
fn read_once(dev: &DeviceSpec, profile: &Profile) -> ReadResult {
    let rog_sleep = || ReadResult {
        state: BatteryState::Sleep,
        level: None,
        charging: false,
    };
    if dev.pid.eq_ignore_ascii_case(crate::rog::OMNI_PID) {
        // ROG Omni 接收器：按型号/协议选键盘或鼠标通道。
        let mouse = matches!(
            profile.id.as_str(),
            "asus-rog-omni-mouse"
                | "asus-rog-mouse"
                | "asus-rog-mouse-quarter"
                | "asus-rog-strix-carry"
                | "asus-rog-speednova"
        );
        let result = if mouse {
            crate::rog::read_mouse(dev)
        } else {
            crate::rog::read_keyboard(dev)
        };
        return result.unwrap_or_else(rog_sleep);
    }
    if dev.pid.eq_ignore_ascii_case(crate::rog::SPEEDNOVA_PID)
        && profile.id != "asus-rog-speednova"
        && profile.id.starts_with("asus-rog-")
    {
        return crate::rog::read_keyboard(dev).unwrap_or_else(rog_sleep);
    }
    if profile.id == "asus-rog-omni-kbd" {
        return crate::rog::read_keyboard(dev).unwrap_or_else(rog_sleep);
    }
    if profile.id == "asus-rog-omni-mouse" {
        return crate::rog::read_mouse(dev).unwrap_or_else(rog_sleep);
    }
    if profile.id == "asus-rog-speednova" && dev.pid.eq_ignore_ascii_case("1C69") {
        return crate::rog::read_direct_mouse(dev).unwrap_or_else(rog_sleep);
    }
    if profile.id == "razer-90b-feature" {
        return read_razer_90b(dev, profile).unwrap_or(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        });
    }
    if profile.id == "zowie-dw" {
        return read_zowie_dw(dev, profile).unwrap_or(ReadResult {
            state: BatteryState::Absent,
            level: None,
            charging: false,
        });
    }
    if profile.id == "aula-hero68-air" {
        return read_hero68_air(dev, profile).unwrap_or(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        });
    }
    if profile.id == "evision-keyboard"
        || profile.id == "rainy75-keyboard"
        || profile.id == "vgn-v98-kb"
    {
        return read_evision_keyboard(dev, profile).unwrap_or(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        });
    }
    if profile.id == "xiberia-t7" && is_xiberia_actions_device(dev) {
        return read_xiberia_actions(dev, profile).unwrap_or(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        });
    }
    if profile.id == "ninjutso-sora-v2"
        && matches!(dev.pid.to_ascii_uppercase().as_str(), "AE8A" | "AE8C")
    {
        return read_sora_v2_8k(dev, profile).unwrap_or(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        });
    }
    if profile.id == "betop-kp20-eb" {
        return read_betop_kp20(dev, profile).unwrap_or(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        });
    }
    if profile.id == "corsair-bragi"
        && matches!(dev.pid.to_ascii_uppercase().as_str(), "0A6B" | "0A73")
    {
        return read_corsair_bragi_native(dev, profile).unwrap_or(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        });
    }
    let custom: Option<fn(&DeviceSpec, &Profile) -> Option<ReadResult>> = match profile.id.as_str() {
        "nuphy-io" => Some(read_nuphy_io),
        "rk-gcome" => Some(read_rk_gcome),
        "finalmouse-xpanel" => Some(read_finalmouse_xpanel),
        "keychron-qmk" => Some(read_keychron_qmk),
        "rog-strix-go" => Some(read_rog_strix_go),
        "logitech-g735" => Some(read_logitech_g735),
        "logitech-g435-0adf" => Some(read_logitech_g435_adf),
        "logitech-centurion" => Some(read_logitech_centurion),
        "bloody-esignal" => Some(read_bloody_esignal),
        "scyrox-v12m" => Some(read_scyrox_v12m),
        "areson-25a7" | "compx-feature-17b" => Some(read_areson_25a7),
        "atk-holtek" => Some(read_atk_holtek),
        "pmo-rdr-keyboard" => Some(read_pmo_rdr),
        "turtle-beach-stealth700" => Some(read_turtle_beach),
        "ikf-linkcodec" => Some(read_ikf_linkcodec),
        "bytech-wired" => Some(read_bytech_wired),
        "wlmouse-gen1-4k" => Some(read_wlmouse_gen1),
        "akko-s9-ultra" => Some(read_akko_s9),
        "waizowl-ogm" => Some(read_waizowl_ogm),
        "raigor-mouse" => Some(read_raigor_mouse),
        "havit-dexp-ff0f" => Some(read_havit_dexp),
        "elan-000a-passive" => Some(read_elan_000a),
        "dareu-togran" => Some(read_dareu_togran),
        "keychron-nape" => Some(read_keychron_nape),
        "hyperx-cloud2-kingston" => Some(read_hyperx_cloud2_kingston),
        "poly-bt600" => Some(read_poly_bt600),
        "xiaomi-mouse2" => Some(read_xiaomi_mouse2),
        "royal-kludge-mg6pro" => Some(read_royal_kludge),
        "niceboy-zircon" => Some(read_niceboy_zircon),
        "ajazz-5c2f" => Some(read_ajazz_5c2f),
        "ajazz-ahub" => Some(read_ajazz_ahub),
        "alienware-pro-wireless" => Some(read_alienware_pro),
        "hyperx-pulsefire-wireless" => Some(read_hyperx_dart_or_haste),
        "razer-avnera-headset" => Some(read_razer_avnera),
        "razer-barracuda-2-4" => Some(read_razer_barracuda_pa),
        "razer-kraken-v4" => Some(read_razer_kraken_v4),
        "razer-blackshark-v3" => Some(read_razer_blackshark_v3),
        "astro-a30-f2" => Some(read_logitech_g735),
        "rog-strix-go-wired" => Some(read_rog_strix_go_wired),
        "roccat-kone-pro-air" => Some(read_roccat_kone_pro),
        "roccat-kone-xp-air" => Some(read_roccat_kone_xp),
        "roccat-syn-max-air" => Some(read_roccat_syn_max),
        "razer-barracuda-x-2022-ys" => Some(read_razer_barracuda_x_2022),
        "jbl-quantum-hidv3" => Some(read_jbl_hidv3),
        "ninjutso-ten-sora3" => Some(read_ninjutso_feature6),
        "sprime-pm1" => Some(read_sprime_feature5),
        "pulsar-fusion2" => Some(read_pulsar_fusion2),
        "8bitdo-retro87" => Some(read_8bitdo_retro87),
        "gamesir-sapjoy" => Some(read_gamesir_sapjoy),
        "eweadn-a5pro" => Some(read_eweadn_a5pro),
        "asus-tuf-h3" => Some(read_asus_tuf_h3),
        "maono-microphone" => Some(read_maono),
        "keychron-k5max" | "keychron-k10he" => Some(read_keychron_kb),
        "keychron-link-km" => Some(read_keychron_link_km),
        "keychron-8k-receiver" => Some(read_keychron_8k_receiver),
        "skn-qmk-via" => Some(read_skn_qmk_via),
        "vgn-siren-v2" => Some(read_vgn_siren),
        "valkyrie-vk-m3-lite-wired" => Some(read_ajazz_5c2f),
        "orbital-pathfinder" => Some(read_orbital_pathfinder),
        "rawm-mouse" => Some(read_rawm_mouse),
        "turtle-beach-stealth-pro" => Some(read_turtle_beach_swarm2),
        "razer-blackshark-hyperspeed" => Some(read_razer_hyperspeed),
        "razer-blackshark-v3x" => Some(read_razer_v3x),
        "hecate-g5m-pro-dual8k" => Some(read_hecate_dual8k),
        "aula-hfd-2g4-keyboard" => Some(read_aula_hfd),
        "langtu-t87-2g4" => Some(read_langtu_t87),
        "gamebooster-gb" => Some(read_gamebooster),
        "scuf-blitzwave" => Some(read_scuf),
        "akko-hfd-receiver" => Some(read_akko_2420),
        "xiaomi-mouse4-pro" => Some(read_xiaomi_mouse4),
        "atk-nearlink-evision" => Some(read_atk_nearlink),
        "zhuaudio-dailing" => Some(read_zhuaudio),
        "turtle-beach-stealth600" => Some(read_turtle_beach_600),
        "cosmic-byte-orbit" => Some(read_cosmic_byte),
        "jamesdonkey-rsr5s" => Some(read_jamesdonkey_rsr5s),
        "hecate-headset-ff02" => Some(read_hecate_headset),
        "io-graphite-2-pro" => Some(read_graphite),
        "sony-inzone-mouse-a" => Some(read_sony_inzone_mouse),
        "sony-pulse-explore" => Some(read_sony_pulse_explore),
        "sony-inzone-buds" => Some(read_sony_inzone_buds),
        "steelseries-arctis9" => Some(read_steelseries_arctis9),
        "steelseries-arctis-pro-wireless" => Some(read_steelseries_pro_wireless),
        "corsair-slipstream-v2" => Some(read_corsair_slipstream_v2),
        "corsair-nxp" => Some(read_corsair_nxp),
        "cherry-xtrfy-k63w" => Some(read_cherry_xtrfy_k63w),
        "steelseries-arctis7-2018" => Some(read_steelseries_arctis7_2018),
        "steelseries-rival3-wireless" => Some(read_steelseries_rival3),
        "nvidia-shield-controller" => Some(read_nvidia_shield),
        "inphic-in9" => Some(read_delux_m800_pro),
        "mchose-inverted-ff01" => Some(read_mchose_inverted),
        "incott-g23" => Some(read_incott_g23),
        "hyperx-cf2-passive" => Some(read_hyperx_cf2),
        "hyperx-cloud-iii-s-02cc" => Some(read_hyperx_cloud3_s),
        "hyperx-cloud3-wireless" => Some(read_hyperx_cloud3),
        "ajazz-ak820-pro-qmk" => Some(read_ajazz_raw81),
        "epos-capricorn" => Some(read_epos_capricorn),
        "jabra-gnp-headset" => Some(read_jabra_gnp),
        _ => None,
    };
    if let Some(reader) = custom {
        return reader(dev, profile).unwrap_or(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        });
    }
    let rule = &profile.match_rule;
    let usage_page = rule.usage_page;
    let vid = dev.vid.to_ascii_uppercase();
    let pid = dev.pid.to_ascii_uppercase();
    let wired_pid = dev.wired_pid.to_ascii_uppercase();
    let want_bluetooth = link_filter(&dev.link);
    let payload = profile.request.payload.as_slice();

    // Vendor-page profiles only need the vendor range; others must see every page.
    let floor = if usage_page >= 0xFF00 && !rule.ignore_usage_page {
        0xFF00
    } else {
        0
    };
    let mut matching: Vec<Interface> = list_interfaces(floor, true, profile_needs_product_strings(profile))
        .into_iter()
        .filter(|interface| interface_ok(interface, &vid, rule, want_bluetooth))
        .filter(|interface| profile_interface_ok(profile, interface))
        .collect();
    if matching.is_empty() {
        // 接收器瞬时重枚举/唤醒时接口会短暂缺失，再扫一次再判 absent。
        thread::sleep(Duration::from_millis(80));
        matching = list_interfaces(floor, true, profile_needs_product_strings(profile))
            .into_iter()
            .filter(|interface| interface_ok(interface, &vid, rule, want_bluetooth))
            .filter(|interface| profile_interface_ok(profile, interface))
            .collect();
    }
    if profile.id == "mchose-kb-ff04" && matching.len() > 1 {
        return ReadResult {
            state: BatteryState::Error,
            level: None,
            charging: false,
        };
    }
    // 已绑定的接收器必须严格匹配；拔出或换端口后由添加页重新绑定，
    // 不得静默读取另一台同 VID/PID 接收器。旧配置未存实例时保留兼容。
    let mut all: Vec<Interface> = matching
        .into_iter()
        .filter(|interface| matches_instance_for(&interface.dev, dev))
        .filter(|interface| matches_profile_pid(&interface.dev, profile))
        .collect();
    // 插线时优先走有线 PID 接口：其充电状态按有线定义，避免先命中仍在场的接收器。
    if !wired_pid.is_empty() {
        all.sort_by_key(|interface| interface.dev.pid != wired_pid);
    }

    // `require_pid_hit` is inverted: `false` means "exact PID first, then widen".
    if (!pid.is_empty() || !wired_pid.is_empty()) && !rule.require_pid_hit {
        let exact: Vec<&Interface> = all
            .iter()
            .filter(|interface| {
                interface.dev.pid == pid
                    || (!wired_pid.is_empty() && interface.dev.pid == wired_pid)
            })
            .collect();
        for interface in &exact {
            debug_log(&format!(
                "read {}:{} iface usage {:04X}:{:04X} out {} in {} path {}",
                vid,
                pid,
                interface.dev.usage_page,
                interface.dev.usage,
                interface.out_len,
                interface.in_len,
                interface.dev.path
            ));
        }
        if let Some(result) = try_interfaces(&exact, profile, payload, &wired_pid) {
            return result;
        }
    }
    let wide: Vec<&Interface> = all.iter().collect();
    try_interfaces(&wide, profile, payload, &wired_pid).unwrap_or(ReadResult {
        state: BatteryState::Absent,
        level: None,
        charging: false,
    })
}

/// 自动探测一次主动请求拿到的原始回包。
#[derive(Debug, Clone, Default)]
pub struct ProbeReply {
    pub wired: bool,
    /// 单帧协议的回复缓冲。
    pub single: Option<Vec<u8>>,
    /// 多步协议各读步骤的回复。
    pub frames: Vec<Vec<u8>>,
}

fn probe_query(
    path: &str,
    payload: &[u8],
    out_len: usize,
    in_len: usize,
    timeout_ms: u32,
    write_mode: WriteMode,
) -> Option<Vec<u8>> {
    let write_buffer = padded_frame(payload, out_len);
    let handle = send_frame(path, &write_buffer, timeout_ms, write_mode, true)?;
    read_frame(&handle, in_len, timeout_ms, false)
}

fn probe_one(
    interface: &Interface,
    wired: bool,
    profile: &Profile,
    payload: &[u8],
) -> Option<ProbeReply> {
    let request = &profile.request;
    if let Some(steps) = &request.steps {
        let frames = run_steps(interface, profile, steps)?;
        return Some(ProbeReply {
            wired,
            single: None,
            frames,
        });
    }
    let raw = match request.transport {
        Transport::FeatureRead | Transport::FeatureWriteRead => {
            feature_reply(interface, profile, payload, 80)?
        }
        Transport::WriteRead => {
            let out_len = clamp_out_len(
                or_len(
                    request.out_len.map(|len| len as usize),
                    interface.out_len as usize,
                ),
                interface.out_len,
            );
            let in_len = or_len(
                request.in_len.map(|len| len as usize),
                interface.in_len as usize,
            );
            let frame = prepare_request_frame(profile, payload, out_len).ok()?;
            probe_query(
                &interface.dev.path,
                &frame,
                out_len,
                in_len,
                profile.sampling.request_timeout_ms as u32,
                request.write_mode,
            )?
        }
        // 被动协议单独走慢通道，不参与主动轮试。
        Transport::Passive => return None,
    };
    Some(ProbeReply {
        wired,
        single: Some(raw),
        frames: Vec::new(),
    })
}

/// 探测专用：只发一次请求（单次读超时用 profile 的 `request_timeout_ms`），
/// 返回原始回包而不解析；同一请求签名可交给多个回包解析器复用。
pub fn probe_exchange(dev: &DeviceSpec, profile: &Profile) -> Option<ProbeReply> {
    let rule = &profile.match_rule;
    let usage_page = rule.usage_page;
    let vid = dev.vid.to_ascii_uppercase();
    let pid = dev.pid.to_ascii_uppercase();
    let wired_pid = dev.wired_pid.to_ascii_uppercase();
    let want_bluetooth = link_filter(&dev.link);
    let payload = profile.request.payload.as_slice();
    let floor = if usage_page >= 0xFF00 && !rule.ignore_usage_page {
        0xFF00
    } else {
        0
    };
    let matching: Vec<Interface> =
        list_interfaces(floor, true, profile_needs_product_strings(profile))
            .into_iter()
            .filter(|interface| interface_ok(interface, &vid, rule, want_bluetooth))
            .filter(|interface| profile_interface_ok(profile, interface))
            .filter(|interface| matches_instance_for(&interface.dev, dev))
            .filter(|interface| matches_profile_pid(&interface.dev, profile))
            .collect();
    let mut ordered: Vec<&Interface> = Vec::new();
    if (!pid.is_empty() || !wired_pid.is_empty()) && !rule.require_pid_hit {
        for interface in matching.iter().filter(|interface| {
            interface.dev.pid == pid
                || (!wired_pid.is_empty() && interface.dev.pid == wired_pid)
        }) {
            ordered.push(interface);
        }
    }
    for interface in &matching {
        if !ordered
            .iter()
            .any(|existing| existing.dev.path == interface.dev.path)
        {
            ordered.push(interface);
        }
    }
    for interface in ordered {
        let wired = !wired_pid.is_empty() && interface.dev.pid == wired_pid;
        if let Some(reply) = probe_one(interface, wired, profile, payload) {
            return Some(reply);
        }
    }
    None
}

/// 用某一模板的回包解析规则评估探测拿到的原始回包。
pub fn evaluate_probe_reply(profile: &Profile, reply: &ProbeReply) -> Option<(u8, bool)> {
    let (level, charging) = if !reply.frames.is_empty() {
        parse_frames(profile, &reply.frames, reply.wired)
    } else {
        parse_report(profile, reply.single.as_deref()?, reply.wired)
    };
    let level = level?;
    if level == LEVEL_UNKNOWN_CHARGING {
        // 识别阶段只确认协议命中；电量不可用先按满电占位。
        return Some((100, charging));
    }
    (0..=100).contains(&level).then_some((level as u8, charging))
}

/// 单个设备的节流状态（仅对成功读数按协议的 `min_interval_s` 节流）。
struct Throttle {
    last_attempt: Instant,
    last_ok: bool,
    last_result: Option<ReadResult>,
}

static THROTTLE: OnceLock<Mutex<HashMap<String, Throttle>>> = OnceLock::new();

fn throttle() -> &'static Mutex<HashMap<String, Throttle>> {
    THROTTLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drop every cached read throttle so the next read queries the device now
/// (manual refresh bypasses a profile's success min-interval).
pub fn clear_read_throttle() {
    throttle()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

/// 只清当前目标设备的逐设备读取节流（全量测试用，仅内存态）。
pub fn clear_read_throttle_for(dev: &DeviceSpec) {
    let key = throttle_key(dev);
    throttle()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&key);
}

/// 设备键：同 VID:PID 的两颗接收器靠 `instance` 区分。
fn throttle_key(dev: &DeviceSpec) -> String {
    format!("{}:{}:{}", dev.vid, dev.pid, dev.instance)
}

/// 节流期内该返回什么：优先给上次的结果，没有就报休眠。
fn throttled_result(state: Option<&Throttle>) -> ReadResult {
    state
        .and_then(|state| state.last_result.clone())
        .unwrap_or(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        })
}

/// Read one device with the given profile.
///
/// The read runs on a detached thread; `sampling.total_timeout_s` bounds the wait
/// (`_read_with_timeout`). A device that never answers yields [`BatteryState::Sleep`].
/// Failures are not cached: the next refresh queries the device again.
struct ReadJob {
    deadline: Instant,
    dev: DeviceSpec,
    profile: Profile,
    reply: mpsc::Sender<ReadResult>,
}

const READ_WORKER_COUNT: usize = 8;
static READ_WORKERS: OnceLock<Option<mpsc::Sender<ReadJob>>> = OnceLock::new();

fn read_workers() -> Option<&'static mpsc::Sender<ReadJob>> {
    READ_WORKERS
        .get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<ReadJob>();
            let receiver = Arc::new(Mutex::new(receiver));
            let mut spawned = 0usize;
            for index in 0..READ_WORKER_COUNT {
                let receiver = Arc::clone(&receiver);
                if thread::Builder::new()
                    .name(format!("vxe-hid-read-{index}"))
                    .spawn(move || read_worker_loop(receiver))
                    .is_ok()
                {
                    spawned += 1;
                }
            }
            (spawned > 0).then_some(sender)
        })
        .as_ref()
}

fn read_worker_loop(receiver: Arc<Mutex<mpsc::Receiver<ReadJob>>>) {
    loop {
        let job = {
            let guard = receiver.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            match guard.recv() {
                Ok(job) => job,
                Err(_) => return,
            }
        };
        if Instant::now() >= job.deadline {
            let _ = job.reply.send(ReadResult {
                state: BatteryState::Sleep,
                level: None,
                charging: false,
            });
            continue;
        }
        READ_DEADLINE.with(|slot| slot.set(Some(job.deadline)));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            read_once(&job.dev, &job.profile)
        }))
        .unwrap_or(ReadResult {
            state: BatteryState::Error,
            level: None,
            charging: false,
        });
        READ_DEADLINE.with(|slot| slot.set(None));
        let _ = job.reply.send(result);
    }
}

/// Read one device with the given profile.
///
/// 读取提交到有固定上限的常驻 worker 池（每个任务带截止时间），`total_timeout_s`
/// 只限定调用方等待；超时设备按休眠返回，不再为每次读取创建无法回收的 detached 线程。
/// Failures are not cached: the next refresh queries the device again.
pub fn read_by_profile(dev: &DeviceSpec, profile: &Profile) -> ReadResult {
    let key = throttle_key(dev);
    let min_interval = profile.sampling.min_interval_s.map(Duration::from_secs);
    {
        let guard = throttle()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(state) = guard.get(&key)
            && state.last_ok
            && let Some(limit) = min_interval
            && state.last_attempt.elapsed() < limit
        {
            return throttled_result(Some(state));
        }
    }

    let timeout = sanitized_timeout(profile.sampling.total_timeout_s);
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    let (sender, receiver) = mpsc::channel();
    let result = match read_workers() {
        None => ReadResult {
            state: BatteryState::Error,
            level: None,
            charging: false,
        },
        Some(workers) => {
            let job = ReadJob {
                deadline,
                dev: dev.clone(),
                profile: profile.clone(),
                reply: sender,
            };
            if workers.send(job).is_err() {
                ReadResult {
                    state: BatteryState::Error,
                    level: None,
                    charging: false,
                }
            } else {
                match receiver.recv_timeout(Duration::from_secs_f64(timeout)) {
                    Ok(result) => result,
                    Err(RecvTimeoutError::Timeout) => ReadResult {
                        state: BatteryState::Sleep,
                        level: None,
                        charging: false,
                    },
                    Err(RecvTimeoutError::Disconnected) => ReadResult {
                        state: BatteryState::Error,
                        level: None,
                        charging: false,
                    },
                }
            }
        }
    };

    log_read(dev, profile, &result);
    {
        let mut guard = throttle()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.insert(
            key,
            Throttle {
                last_attempt: Instant::now(),
                last_ok: result.state == BatteryState::Ok,
                last_result: Some(result.clone()),
            },
        );
    }
    result
}

fn sanitized_timeout(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 && value <= 3600.0 {
        value
    } else {
        DEFAULT_TOTAL_TIMEOUT_S
    }
}

/// 被动监听用的长生命周期只读句柄；由 `passive.rs` 的监听线程独占。
pub struct PassiveReader {
    handle: Handle,
    pid: String,
}

impl PassiveReader {
    pub fn open(path: &str, pid: &str) -> Option<Self> {
        open_path(path, false, true).map(|handle| Self {
            handle,
            pid: pid.to_string(),
        })
    }

    /// 在 `timeout_ms` 内等待一帧能通过 profile 解析的 Input Report。
    pub fn read(
        &self,
        in_len: usize,
        timeout_ms: u32,
        profile: &Profile,
    ) -> Option<(Option<u8>, bool)> {
        let deadline = std::time::Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        let mut buffer = vec![0u8; in_len.max(1)];
        loop {
            if diag::enabled() && diag::should_abort() {
                return None;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let read = io_once(
                self.handle.raw(),
                IoOp::Read(&mut buffer),
                remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32,
            );
            if read.leaked {
                return None;
            }
            let count = read.transferred? as usize;
            if count == 0 {
                continue;
            }
            let count = count.min(buffer.len());
            let (level, charging) =
                parse_report_pid(profile, &buffer[..count], false, Some(&self.pid));
            if let Some(level) = level {
                buffer.truncate(count);
                return Some((Some(level.clamp(0, 100) as u8), charging));
            }
            if charging {
                return Some((None, charging));
            }
        }
    }
}

/// 找到已配置被动设备对应的 HID 路径与输入报告长度。
pub fn passive_path(dev: &DeviceSpec, profile: &Profile) -> Option<(String, u16)> {
    let rule = &profile.match_rule;
    let vid = dev.vid.to_ascii_uppercase();
    let pid = dev.pid.to_ascii_uppercase();
    let wired_pid = dev.wired_pid.to_ascii_uppercase();
    let want_bluetooth = link_filter(&dev.link);
    let floor = if rule.usage_page >= 0xFF00 && !rule.ignore_usage_page {
        0xFF00
    } else {
        0
    };
    let mut matching: Vec<Interface> =
        list_interfaces(floor, true, profile_needs_product_strings(profile))
            .into_iter()
            .filter(|interface| interface_ok(interface, &vid, rule, want_bluetooth))
            .filter(|interface| matches_instance_for(&interface.dev, dev))
            .filter(|interface| matches_profile_pid(&interface.dev, profile))
            .filter(|interface| profile_interface_ok(profile, interface))
            .collect();
    if !rule.require_pid_hit
        && (!pid.is_empty() || !wired_pid.is_empty())
        && let Some(exact) = matching.iter().find(|interface| {
            interface.dev.pid == pid || (!wired_pid.is_empty() && interface.dev.pid == wired_pid)
        })
    {
        return Some((exact.dev.path.clone(), exact.in_len));
    }
    matching
        .drain(..)
        .next()
        .map(|interface| (interface.dev.path, interface.in_len))
}

// ---------------------------------------------------------------------------
// Diagnostics (read-only helpers, no config writes)
// ---------------------------------------------------------------------------

/// 一次枚举得到的 HID 接口（含报告长度与产品串），供诊断快照/接口表使用。
#[derive(Clone, Debug)]
pub struct HidInterfaceInfo {
    pub dev: HidDevice,
    pub in_len: u16,
    pub out_len: u16,
    pub feat_len: u16,
}

/// 只读 VIA get_protocol_version（00 01 00…，33B）：诊断模板轮试前识别 QMK/VIA 键盘，
/// 命中后跳过模板避免误发 dynamic_keymap_reset(0x06)/macro_reset(0x10)/set_encoder(0x15)。
pub fn probe_via_protocol(interface: &HidInterfaceInfo) -> Option<u8> {
    if interface.dev.usage_page != 0xFF60
        || interface.dev.usage != 0x0061
        || interface.in_len != 33
        || interface.out_len != 33
    {
        return None;
    }
    let handle = open_path_with(&interface.dev.path, Access::Write, true)?;
    let mut request = [0u8; 33];
    request[1] = 0x01;
    drain_handle(&handle, 33, 4);
    if !handle_write_sized(&handle, &request, 33, 300) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 150) as u32;
        let Some(raw) = handle_read(&handle, 33, left) else {
            break;
        };
        if let Some(version) = parse_via_protocol_version(&raw) {
            return Some(version);
        }
    }
    None
}

fn parse_via_protocol_version(raw: &[u8]) -> Option<u8> {
    let r = strip_report_zero(raw);
    (r.len() >= 3 && r[0] == 0x01 && r[1] == 0x00).then_some(r[2])
}

/// 只读枚举当前全部 HID 接口（不发送任何设备请求）。
pub fn list_all_interfaces(with_strings: bool) -> Vec<HidInterfaceInfo> {
    list_interfaces(0, true, with_strings)
        .into_iter()
        .map(|interface| HidInterfaceInfo {
            dev: interface.dev,
            in_len: interface.in_len,
            out_len: interface.out_len,
            feat_len: interface.feat_len,
        })
        .collect()
}

/// 诊断用：解释一个接口为何匹配/跳过当前协议。
pub fn classify_interface(
    info: &HidInterfaceInfo,
    dev: &DeviceSpec,
    profile: &Profile,
) -> Result<(), String> {
    let interface = Interface {
        dev: info.dev.clone(),
        in_len: info.in_len,
        out_len: info.out_len,
        feat_len: info.feat_len,
    };
    let vid = dev.vid.trim().to_ascii_uppercase();
    let want_bluetooth = link_filter(&dev.link);
    let rule = &profile.match_rule;
    if interface.dev.vid != vid {
        return Err(format!(
            "VID 不匹配（{} ≠ {}）",
            interface.dev.vid, vid
        ));
    }
    if !device_matches_rule(&interface.dev, rule) {
        if !rule.ignore_usage_page && interface.dev.usage_page != rule.usage_page {
            return Err(format!(
                "usage_page 不匹配（0x{:04X} ≠ 期望 0x{:04X}）",
                interface.dev.usage_page, rule.usage_page
            ));
        }
        if let Some(usage) = rule.usage
            && interface.dev.usage != usage
        {
            return Err(format!(
                "usage 不匹配（0x{:04X} ≠ 期望 0x{:04X}）",
                interface.dev.usage, usage
            ));
        }
        if let Some(want) = rule.interface {
            let actual = interface.dev.interface_no.unwrap_or(0);
            if actual != want {
                return Err(format!("接口号不匹配（mi_{actual:02} ≠ mi_{want:02}）"));
            }
        }
        if let Some(want) = rule.collection {
            let actual = interface.dev.collection_no.unwrap_or(1);
            if actual != want {
                return Err(format!("集合号不匹配（col{actual} ≠ col{want}）"));
            }
        }
        return Err("usage/接口/集合规则不匹配".to_string());
    }
    if want_bluetooth.is_some_and(|want| interface.dev.is_bluetooth != want) {
        return Err(format!(
            "连接方式不匹配（枚举{}，协议要求{}）",
            if interface.dev.is_bluetooth { "蓝牙" } else { "非蓝牙" },
            if want_bluetooth == Some(true) { "蓝牙" } else { "非蓝牙" }
        ));
    }
    if let Some(want) = rule.feature_len
        && interface.feat_len != want
    {
        return Err(format!(
            "Feature 长度不匹配（{} ≠ 期望 {}）",
            interface.feat_len, want
        ));
    }
    if !profile_interface_ok(profile, &interface) {
        return Err(format!(
            "协议专用接口门控未通过（in {} / out {} / feat {}；接口号、usage 或产品名不符）",
            interface.in_len, interface.out_len, interface.feat_len
        ));
    }
    if !matches_instance_for(&interface.dev, dev) {
        return Err("实例与配置不一致（同 VID:PID 的另一实例）".to_string());
    }
    if !matches_profile_pid(&interface.dev, profile) {
        return Err("PID 不在该协议的过滤列表中".to_string());
    }
    Ok(())
}

/// 诊断用：在采集器激活时同步跑一次现有读取路径（含所有专用协议读取器）。
pub fn diagnose_read(dev: &DeviceSpec, profile: &Profile) -> ReadResult {
    read_once(dev, profile)
}

// ---------------------------------------------------------------------------
// Compx session ACK (model code disambiguation)
// ---------------------------------------------------------------------------

/// 从 Compx 会话 ACK 里取型号码（大端第 9/10 字节）。
///
/// 会话帧 `13 05 01 …`；ACK 形如 `13 05 01 00 0A 03 00 00 00 02 12 01 … 3B`。
/// `3554:FA09` 这类公版接收器被多个品牌共用，HID 层与产品名都分不出来，
/// 只能靠这里的型号码分流（K98=0x0212、AULA F99 Pro=0x0158；依据 vigil-watt
/// `CompxSessionAck`）。Windows 的读取缓冲有时带 report ID 前缀，0/1 两个偏移都试。
pub fn parse_compx_model(raw: &[u8]) -> Option<u16> {
    for offset in [0usize, 1] {
        let end = offset + 12;
        if raw.len() < end {
            continue;
        }
        if raw[offset] == 0x13 && raw[offset + 1] == 0x05 && raw[offset + 2] == 0x01 {
            return Some(u16::from_be_bytes([raw[offset + 9], raw[offset + 10]]));
        }
    }
    None
}

/// 给 `vid:pid` 的 20/20 `0xFF02/0x0002` 接口发一次会话帧，读回型号码。
///
/// 只读场景也要写这一帧（设备本来就要先开会话才应答），调用方应只在
/// 同 VID/PID 存在多个品牌协议时使用。设备休眠 / 会话被占用时返回 `None`，
/// 由调用方退回不冒用品牌名的中性显示。
///
/// 单次等待 350ms：扫描列表只需要品牌提示，睡眠设备不值得为它把添加窗拖住；
/// 读不到就用中性名，用户仍可在协议下拉里手动选。
/// 按接收器实例读型号码：两个同 VID/PID 接收器必须各读各的。
pub fn read_model_code_for(vid: &str, pid: &str, instance: &str) -> Option<u16> {
    let mut payload = [0u8; 20];
    payload[0] = 0x13;
    payload[1] = 0x05;
    payload[2] = 0x01;
    payload[19] = 0x13u8.wrapping_add(0x05).wrapping_add(0x01);
    for interface in list_interfaces(0x00FF, true, false) {
        let device = &interface.dev;
        if device.vid != vid || device.pid != pid {
            continue;
        }
        if !instance.is_empty() && device.instance != instance {
            continue;
        }
        if device.usage_page != 0xFF02 || device.usage != 0x0002 {
            continue;
        }
        if interface.out_len as usize != payload.len()
            || (interface.in_len as usize) < payload.len()
        {
            continue;
        }
        // 实测第一帧就是 ACK；部分固件会先推一条 0A 电量帧，再试一次即可。
        for _ in 0..2 {
            if let Some(raw) = query(
                &interface.dev.path,
                &payload,
                payload.len(),
                payload.len(),
                350,
            ) && let Some(code) = parse_compx_model(&raw)
            {
                return Some(code);
            }
        }
    }
    None
}

fn compx_checksum(payload: &[u8]) -> u8 {
    let sum: u16 = payload.iter().map(|&byte| u16::from(byte)).sum();
    (0x55u16.wrapping_sub(sum) & 0xFF) as u8
}

/// 解析 CompX 17 字节 0x10 身份回包（`08 10 ... cid mid ... checksum`）。
///
/// 回包可能带一位 report ID 0 前缀；`r[5] < 2` 是休眠/回显短帧，不采信。
pub fn parse_compx_identity(raw: &[u8]) -> Option<u16> {
    let raw = if raw.len() >= 18 && raw[0] == 0 {
        &raw[1..]
    } else {
        raw
    };
    if raw.len() < 17 || !matches!(raw[0], 0x08..=0x09) || raw[1] != 0x10 || raw[2] != 0 {
        return None;
    }
    let checksum = compx_checksum(&raw[..16]);
    let checksum_ok = raw[16] == checksum || (raw[0] == 0x09 && raw[16] == checksum.wrapping_add(1));
    if !checksum_ok || raw[5] < 2 {
        return None;
    }
    Some((u16::from(raw[6]) << 8) | u16::from(raw[7]))
}

/// 从 CompX 17/17 `FF02:0002` 接口读取配对鼠标 CID/MID（`0x10` 只读查询）。
///
/// 按接收器实例过滤，两个同 VID/PID 接收器不会串身份；失败返回 `None`，由调用方保留自选。
pub fn read_compx_identity_for(vid: &str, pid: &str, instance: &str) -> Option<u16> {
    let mut payload = [0u8; 17];
    payload[0] = 0x08;
    payload[1] = 0x10;
    payload[16] = compx_checksum(&payload[..16]);
    for interface in list_interfaces(0, true, false) {
        let device = &interface.dev;
        if device.vid != vid || device.pid != pid {
            continue;
        }
        if !instance.is_empty() && device.instance != instance {
            continue;
        }
        if device.usage_page != 0xFF02 || device.usage != 0x0002 {
            continue;
        }
        if interface.in_len != 17 || interface.out_len != 17 {
            continue;
        }
        for _ in 0..2 {
            if let Some(raw) = query(&interface.dev.path, &payload, 17, 17, 350)
                && let Some(identity) = parse_compx_identity(&raw)
            {
                return Some(identity);
            }
        }
    }
    None
}

/// 解析 MCHOSE 0x4D/0x0900 设备信息回包（FF80:0001 键盘路径）：
/// 返回 (配对本体 PID, 充电标志, 电量)。校验帧头、可变长度 XOR 校验与 VID 0x3837。
fn parse_mchose_0x0900(raw: &[u8]) -> Option<(u16, u8, u8)> {
    let raw = raw.strip_prefix(&[0]).unwrap_or(raw);
    if raw.len() < 9
        || raw[0] != 0x4D
        || raw[1] != 0x01
        || raw[2] != 0x01
        || raw[4] != 0x00
        || raw[5] != 0x09
    {
        return None;
    }
    let len = usize::from(raw[3]);
    if len < 13 {
        return None;
    }
    let end = 8usize.checked_add(len)?;
    let checksum = *raw.get(end)?;
    let xor = raw[2..end].iter().fold(0u8, |acc, &byte| acc ^ byte);
    if checksum != xor {
        return None;
    }
    let mut tail = &raw[end + 1..];
    while tail.last() == Some(&0) {
        tail = &tail[..tail.len() - 1];
    }
    if !tail.is_empty() && tail != [0, 0, checksum].as_slice() {
        return None;
    }
    let payload = &raw[8..end];
    if payload[0] != 0x37 || payload[1] != 0x38 {
        return None;
    }
    let charge = payload[11];
    let level = payload[12];
    if charge > 1 || !(1..=100).contains(&level) {
        return None;
    }
    Some((u16::from_le_bytes([payload[2], payload[3]]), charge, level))
}

fn profile_ask<T>(
    handle: &Handle,
    in_len: usize,
    out_len: usize,
    payload: &[u8],
    timeout_ms: u64,
    parse: impl Fn(&[u8]) -> Option<T>,
) -> Option<T> {
    let mut frame = vec![0u8; out_len.max(payload.len())];
    frame[..payload.len()].copy_from_slice(payload);
    drain_handle(handle, in_len, 16);
    if !handle_write(handle, &frame, 400) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline && !read_should_abort() {
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, u128::from(u32::MAX)) as u32;
        let raw = handle_read(handle, in_len, left)?;
        if let Some(value) = parse(&raw) {
            return Some(value);
        }
    }
    None
}

fn hyperx_cloud3_s_level_reply(raw: &[u8]) -> Option<u8> {
    if raw.len() < 7
        || raw[0] != 0x0C
        || raw[1] != 0x02
        || raw[2] != 0x03
        || raw[5] != 0x06
    {
        return None;
    }
    let next_two = raw.get(7).copied().unwrap_or(0) == 0 && raw.get(8).copied().unwrap_or(0) == 0;
    if raw[6] == 0 && next_two {
        return None;
    }
    (raw[6] <= 100).then_some(raw[6])
}

fn hyperx_cloud3_s_charging_reply(raw: &[u8]) -> Option<bool> {
    if raw.len() < 7 || raw[0] != 0x0C || raw[5] != 0x48 {
        return None;
    }
    match raw[6] {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

fn read_hyperx_cloud3_s(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let timeout_ms = profile.sampling.request_timeout_ms.max(400);
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(6);
        let Some(level) = profile_ask(
            &handle,
            in_len,
            out_len,
            &[0x0C, 0x02, 0x03, 0x01, 0x00, 0x06],
            timeout_ms,
            hyperx_cloud3_s_level_reply,
        ) else {
            continue;
        };
        let charging = profile_ask(
            &handle,
            in_len,
            out_len,
            &[0x0C, 0x02, 0x03, 0x01, 0x00, 0x48],
            400,
            hyperx_cloud3_s_charging_reply,
        )
        .unwrap_or(false);
        return Some(ok_reading(level, charging));
    }
    None
}

fn hyperx_cloud3_level_reply(raw: &[u8]) -> Option<u8> {
    if raw.len() < 5 || raw[0] != 0x66 || !matches!(raw[1], 0x89 | 0x0D) {
        return None;
    }
    if raw[2] == 0 && raw[3] == 0 && raw[4] == 0 {
        return None;
    }
    (raw[4] <= 100).then_some(raw[4])
}

fn hyperx_cloud3_charging_reply(raw: &[u8]) -> Option<bool> {
    if raw.len() < 3 || raw[0] != 0x66 || !matches!(raw[1], 0x8A | 0x0C) {
        return None;
    }
    match raw[2] {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

fn read_hyperx_cloud3(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let timeout_ms = profile.sampling.request_timeout_ms.max(400);
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(2);
        let Some(level) = profile_ask(
            &handle,
            in_len,
            out_len,
            &[0x66, 0x89],
            timeout_ms,
            hyperx_cloud3_level_reply,
        ) else {
            continue;
        };
        let charging = profile_ask(
            &handle,
            in_len,
            out_len,
            &[0x66, 0x8A],
            400,
            hyperx_cloud3_charging_reply,
        )
        .unwrap_or(false);
        return Some(ok_reading(level, charging));
    }
    None
}

fn arctis7_2018_link_reply(raw: &[u8]) -> Option<bool> {
    let r = strip_report_zero(raw);
    if r.len() < 3 || r[0] != 0x06 || r[1] != 0x14 {
        return None;
    }
    Some(r[2] == 0x03)
}

fn arctis7_2018_level_reply(raw: &[u8]) -> Option<Option<u8>> {
    let r = strip_report_zero(raw);
    if r.len() < 3 || r[0] != 0x06 || r[1] != 0x18 {
        return None;
    }
    Some(if r[2] == 0 {
        None
    } else {
        Some(r[2].min(100))
    })
}

fn read_steelseries_arctis7_2018(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let mut saw_asleep = false;
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        if matches!(
            profile_ask(
                &handle,
                in_len,
                out_len,
                &[0x06, 0x14],
                600,
                arctis7_2018_link_reply,
            ),
            Some(false)
        ) {
            saw_asleep = true;
            continue;
        }
        match profile_ask(
            &handle,
            in_len,
            out_len,
            &[0x06, 0x18],
            1000,
            arctis7_2018_level_reply,
        ) {
            Some(Some(level)) => return Some(ok_reading(level, false)),
            Some(None) => saw_asleep = true,
            None => {}
        }
    }
    saw_asleep.then_some(ReadResult {
        state: BatteryState::Sleep,
        level: None,
        charging: false,
    })
}

fn rival3_reply(raw: &[u8], product_id: &str) -> Option<(u8, bool)> {
    let r = strip_report_zero(raw);
    if r.len() < 3 || r[0] > 100 || r[1] == 0xFF || r[0] == 0 || r[1] != 0 {
        return None;
    }
    if product_id.eq_ignore_ascii_case("1830") && r[2] > 1 {
        return None;
    }
    Some((r[0], r[2] != 0))
}

fn read_steelseries_rival3(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        if let Some((level, charging)) = profile_ask(
            &handle,
            in_len,
            out_len,
            &[0x00, 0xAA, 0x01],
            1000,
            |raw| rival3_reply(raw, &dev.pid),
        ) {
            return Some(ok_reading(level, charging));
        }
    }
    None
}

fn nvidia_shield_level_reply(raw: &[u8], product_id: &str) -> Option<(u8, bool)> {
    let r = strip_report_zero(raw);
    if r.len() < 6 || r[0] != 0x03 || r[1] != 0x07 {
        return None;
    }
    let level = if product_id.eq_ignore_ascii_case("7214")
        && r.len() > 14
        && (1..=100).contains(&r[14])
    {
        r[14]
    } else if r[5] <= 5 {
        r[5] * 20
    } else {
        return None;
    };
    Some((level, false))
}

fn nvidia_shield_charging_reply(raw: &[u8]) -> Option<bool> {
    let r = strip_report_zero(raw);
    if r.len() < 6 || r[0] != 0x03 || r[1] != 0x3A {
        return None;
    }
    Some(r[3] != 0)
}

fn read_nvidia_shield(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    static SEQ: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let product_id = dev.pid.as_str();
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let in_len = usize::from(interface.in_len).max(64);
        let out_len = usize::from(interface.out_len).max(64);
        let seq = SEQ
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1);
        let Some((level, _)) = profile_ask(
            &handle,
            in_len,
            out_len,
            &[0x04, 0x07, seq],
            1500,
            |raw| nvidia_shield_level_reply(raw, product_id),
        ) else {
            continue;
        };
        let seq = SEQ
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1);
        let charging = profile_ask(
            &handle,
            in_len,
            out_len,
            &[0x04, 0x3A, seq],
            700,
            nvidia_shield_charging_reply,
        )
        .unwrap_or(false);
        return Some(ok_reading(level, charging));
    }
    None
}

fn parse_delux_m800_reply(raw: &[u8]) -> Option<(u8, bool)> {
    if raw.len() < 20 || raw[0] != 0x0C || raw[2] != 0x20 {
        return None;
    }
    let level = raw[18];
    if !(1..=100).contains(&level) {
        return None;
    }
    Some((level, raw[19] == 1))
}

fn normalize_delux_m800_level(
    levels: &mut HashMap<String, u8>,
    key: &str,
    level: u8,
    charging: bool,
) -> (u8, bool) {
    if charging
        && level == 100
        && let Some(previous) = levels.get(key).copied()
    {
        return (previous, true);
    }
    levels.insert(key.to_string(), level);
    (level, charging)
}

fn delux_m800_last_levels() -> &'static Mutex<HashMap<String, u8>> {
    static LAST_LEVEL: OnceLock<Mutex<HashMap<String, u8>>> = OnceLock::new();
    LAST_LEVEL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn read_delux_m800_pro(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    static SEQ: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let access = profile.request.access;
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        for _round in 0..2 {
            let seq = SEQ
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                .wrapping_add(1);
            let mut frame = vec![0u8; 33];
            frame[..5].copy_from_slice(&[0x0C, 0x01, 0x20, 0x00, seq]);
            if !set_feature_access(path, &frame, frame.len(), access) {
                break;
            }
            for _try in 0..4 {
                if read_should_abort() || crate::discover::scan_should_abort() {
                    return None;
                }
                thread::sleep(Duration::from_millis(50));
                let Some(raw) = read_feature(path, 0x0C, 33, access)
                    .or_else(|| read_feature(path, 0x0C, 65, access))
                else {
                    continue;
                };
                let Some((level, charging)) = parse_delux_m800_reply(&raw) else {
                    continue;
                };
                let (effective, charging) = {
                    let mut levels = delux_m800_last_levels()
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    normalize_delux_m800_level(&mut levels, path, level, charging)
                };
                return Some(ok_reading(effective, charging));
            }
        }
    }
    None
}

fn read_mchose_inverted(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let vid = dev.vid.to_ascii_uppercase();
    let pid = dev.pid.to_ascii_uppercase();
    let cable = vid == "41E4";
    let access = profile.request.access;
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        let mut saw_asleep = false;
        for report in [0x12u8, 0x11u8] {
            let mut report_asleep = false;
            for attempt in 0..5 {
                if read_should_abort() || crate::discover::scan_should_abort() {
                    return None;
                }
                if attempt > 0 {
                    thread::sleep(Duration::from_millis(100));
                }
                let mut request = vec![0xFFu8; 65];
                request[0] = report;
                request[1] = 0xF9;
                if !set_feature_access(path, &request, request.len(), access) {
                    break;
                }
                thread::sleep(Duration::from_millis(120));
                let Some(raw) = read_feature(path, report, 65, access) else {
                    continue;
                };
                match parse_mchose_inverted_reply(&raw, report, &vid, &pid) {
                    MchoseInvertedReply::Reading { level, charging } => {
                        return Some(ok_reading(level, charging));
                    }
                    MchoseInvertedReply::Asleep => {
                        report_asleep = true;
                        break;
                    }
                    MchoseInvertedReply::Invalid => {}
                }
            }
            if report_asleep {
                saw_asleep = true;
                if !cable {
                    break;
                }
            }
        }
        if saw_asleep {
            return None;
        }
    }
    None
}

/// 读取 MCHOSE 0x4D/0x0900 回包里的配对本体 PID（0x2023/2024=K87 V3、0x2025/2026=G98 V3）。
pub fn parse_mchose_paired_pid(raw: &[u8]) -> Option<u16> {
    parse_mchose_0x0900(raw).map(|(paired, _, _)| paired)
}

/// 在 3837:1015 的 FF80:0001 64/64 集合上只读发送 0x0900 查询，取配对本体 PID。
/// 只发 0x0900 单帧，不发 AA55 握手（上游记录会让 1015 重枚举成 1017）。
pub fn read_mchose_paired_pid_for(vid: &str, pid: &str, instance: &str) -> Option<u16> {
    let mut payload = [0u8; 64];
    payload[..9].copy_from_slice(&[0x4D, 0x01, 0x01, 0x00, 0x00, 0x09, 0x00, 0x00, 0x09]);
    for interface in list_interfaces(0, true, false) {
        let device = &interface.dev;
        if device.vid != vid || device.pid != pid {
            continue;
        }
        if !instance.is_empty() && device.instance != instance {
            continue;
        }
        if device.usage_page != 0xFF80 || device.usage != 0x0001 {
            continue;
        }
        if interface.in_len != 64 || interface.out_len != 64 {
            continue;
        }
        for _ in 0..2 {
            if let Some(raw) = query(&interface.dev.path, &payload, 64, 64, 350)
                && let Some(paired) = parse_mchose_paired_pid(&raw)
            {
                return Some(paired);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Debug logging (`[read] ...` lines)
// ---------------------------------------------------------------------------

fn debug_enabled() -> bool {
    let is_one = |name: &str| {
        std::env::var(name)
            .map(|value| value == "1")
            .unwrap_or(false)
    };
    is_one("EZB_DEBUG") || is_one("BP_DEBUG")
}

/// 调试日志：exe 同级 `battery.log`，跟随便携目录。
fn debug_log(line: &str) {
    if !debug_enabled() {
        return;
    }
    use std::io::Write as _;
    let dir = vxe_core::config::program_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("battery.log"))
    {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or(0);
        let _ = writeln!(file, "{stamp} {line}");
    }
}

fn state_text(state: BatteryState) -> &'static str {
    match state {
        BatteryState::Ok => "ok",
        BatteryState::Sleep => "sleep",
        BatteryState::Absent => "absent",
        BatteryState::Error => "error",
    }
}

/// `[read] <id> <label> -> <state> <level> (<profile>)` log format.
fn log_read(dev: &DeviceSpec, profile: &Profile, result: &ReadResult) {
    if !debug_enabled() {
        return;
    }
    let level = match result.level {
        Some(level) => level.to_string(),
        None => "None".to_string(),
    };
    println!(
        "[read] {} {} -> {} {} ({})",
        dev.id,
        dev.label,
        state_text(result.state),
        level,
        profile.id
    );
    debug_log(&format!(
        "read {} {} -> {} {} ({})",
        dev.id,
        dev.label,
        state_text(result.state),
        level,
        profile.id
    ));
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
}

#[cfg(test)]
mod tests {
    use super::{
        FinalmouseStatus, G735_HEADER, Interface, HidDevice, ScyroxStep, areson_request,
        atk_holtek_parse, charging_from_frame, collect_samples, evision_frame,
        evision_needs_slow, evision_slow_due, evision_slow_frame, parse_evision_reply,
        parse_rainy75_keyboard, parse_skn_qmk_via, parse_via_protocol_version, EvisionSlowState,
        EVISION_SLOW_CHARGING_RETRY, EVISION_SLOW_IDLE_MS, EVISION_SLOW_KEEP,
        EVISION_SLOW_LONG_MISS_RETRY, EVISION_SLOW_MISS_RETRY, EVISION_SLOW_REFRESH,
        EVISION_SLOW_RESEND, EVISION_SLOW_SEQ, EVISION_SLOW_TIMEOUT, finalmouse_decode, finalmouse_frame, finalmouse_percent, g435_frame,
        g435_pa, g435_parse_mv, g435_percent, g735_a30_event, g735_battery, g735_reply, g735_request,
        gamesir_query, hero_ack_frame, hero_battery_from_packet, hero_command, hero_identity_ok,
        hero_parse_fragment, hero_response_matches, hero_wire_packet, interface_open_accesses,
        keychron_parse_keyboard,
        keychron_parse_slots, nuphy_func_request, nuphy_mode_request, nuphy_refused, parse_areson_reply,
        parse_bloody_report, parse_compx_identity, parse_compx_model, parse_feature17_reply,
        compx_split_identity_request, parse_compx_split_identity, razer_replaceable_cell_level,
        asus_rog_cetra_charging, rival3_reply, parse_mchose_inverted_reply,
        parse_mchose_inverted_decoded, MchoseInvertedReply, parse_delux_m800_reply,
        nvidia_shield_level_reply, nvidia_shield_charging_reply,
        arctis7_2018_link_reply, arctis7_2018_level_reply,
        parse_frames, parse_ids, parse_mchose_paired_pid, parse_mchose_v9, parse_mi_col,
        parse_nuphy_battery, parse_nuphy_mode, parse_report, parse_report_pid,
        parse_corsair_nxp_battery, cherry_k63w_request, parse_cherry_k63w_online,
        parse_cherry_k63w_battery, CherryK63wOnline, CherryK63wBattery, parse_vgn_v98pro_v4,
        parse_scyrox_v12m, parse_xiberia_k03s, pmo_rdr_frame, pmo_rdr_known_model, pmo_rdr_valid,
        matches_profile_pid, profile_needs_product_strings, profile_interface_ok, rog_strix_go_hold,
        rog_strix_go_request, rog_strix_go_step,
        scyrox_v12m_request, strip_report_zero, turtle_find_level, bytech_wired_request,
        parse_bytech_wired_reply, ikf_linkcodec_request, parse_ikf_reply,
        parse_pmo_battery_level, parse_rainy75_v2, wlmouse_4k_request, parse_wlmouse_4k,
        LEVEL_UNKNOWN_CHARGING, is_bluetooth_instance, is_usb_instance, parse_iton_l8_air,
        retries_silent, usb_instance_has, wired_identity, matches_instance_for,
        akko_request, crc16_akko, parse_akko_link, parse_akko_battery,
        clamp_out_len, parse_akko_2420_fb,
        parse_ajazz_5c2f, parse_ajazz_ahub_awake, parse_ajazz_ahub_battery, AhubReply,
        ajazz_ahub_request, ajazz_ahub_is_cable, parse_alienware_pro,
        parse_elan_000a, parse_havit_dexp, parse_keychron_nape_battery,
        parse_keychron_nape_slot, parse_niceboy_zircon, parse_raigor_status,
        parse_royal_kludge, parse_waizowl_ogm, parse_xiaomi_mouse2, waizowl_request,
        dareu_togran_answered, dareu_togran_answered_with_report, dareu_togran_battery,
        dareu_togran_is_cable, dareu_togran_request, dareu_togran_request_with_report,
        dareu_togran_slots, nuphy_offsets, parse_iqunix_itx_pro,
        hyperx_cloud2_is_reply, hyperx_cloud2_request,
        poly_battery, poly_frame, parse_hyperx_dart, parse_hyperx_haste,
        parse_razer_avnera, parse_razer_kraken, parse_razer_pa, razer_kraken_request,
        razer_pa_query, razer_pa_remote, parse_roccat_kone_pro, parse_roccat_syn,
        parse_roccat_xp_battery, roccat_syn_percent, barracuda_x_chunk, barracuda_x_feed,
        barracuda_x_frame, barracuda_x_get_value, parse_jbl_hidv3, parse_gamesir_sapjoy,
        parse_maono, maono_request, parse_asus_tuf_h3, asus_tuf_percent, parse_rapoo_v700diy,
        parse_dareu_2033, parse_vgn_siren, pulsar_fusion2_request, parse_rawm_stream,
        parse_turtle_gsi_stream, rawm_info_request, rawm_status_request, prepare_request_frame,
        BatteryState, parse_durgod_k330w, parse_hecate_dual8k_reply, parse_aula_hfd_reply,
        parse_langtu_t87_reply, vgn_y2_voltage_percent,
        parse_razer_mtk_reply, scuf_build_frame, scuf_parse_frame, parse_gamebooster_reply,
        parse_xiaomi_mouse4_reply, parse_atk_nearlink_reply, parse_zhuaudio_level,
        parse_nuphy_dongle, turtle_find_charging, sony_mouse_parse, sabre_v3_reply,
        raw81_build_request, parse_raw81_reply,
        EPOS_REPORT_LENGTH, EPOS_TARGET_DEVICE, EPOS_TARGET_HEADSET, EposReply,
        epos_crc8, epos_parse_reply, epos_request, epos_resolve, epos_targets,
        epos_vendor_page,
        JABRA_GNP_TARGET_DONGLE, JABRA_GNP_TARGET_USB, JabraGnpReply,
        jabra_parse_reply, jabra_request, jabra_resolve, jabra_targets,
        SONY_PULSE_REPORT, SONY_PULSE_LENGTH, SonyPulseReply, sony_pulse_percent,
        sony_pulse_header, sony_pulse_parse,
        SONY_INZONE_BUD_TRANSACTION, SONY_INZONE_BUD_REQUEST_LEN, SonyInzoneBudsReply,
        sony_inzone_buds_request, sony_inzone_buds_parse,
        steelseries_pro_wireless_gate, steelseries_pro_wireless_step,
        CenturionBattery, CenturionBridgeReply, CenturionDirectReply, CenturionIo,
        CenturionResult, centurion_bridge_reply, centurion_bridged_frame, centurion_direct_frame,
        centurion_direct_reply, centurion_feature_index, centurion_feature_params, centurion_frame,
        centurion_payload, centurion_read, centurion_soc, logitech_centurion_is_bridged,
        step_write_frame, decode_pelta_reply, is_pelta_nak, PeltaReply,
        hidpp_response_matches,
        parse_beitong_kp40a, parse_fl_esports_kb_fb, parse_hecate_headset_reply,
        parse_hecate_tws_reply, parse_lenovo_m600, parse_lingbao_m9,
        parse_atk_v75x, parse_yjx_mouse, parse_xiberia_5565,
        parse_xiberia_t7, parse_xiberia_actions_status, is_xiberia_actions_device,
        parse_razer_blackshark_battery, parse_razer_blackshark_charging,
        razer_blackshark_request, parse_razer_avnera_nari, AvneraReading, eweadn_a5pro_result,
        compx_write_policy, is_compx_17b_profile, CompxWritePolicy, COMPX_POWER_QUERY, decode_keychron_8k,
        keychron_8k_payload, keychron_8k_echo,
        incott_identity_ok, incott_level, sora_state_query, sora_state_retryable,
        sora_profile_request, sora_settings_request, parse_sora_v2_state,
        parse_sora_v2_profile, parse_sora_v2_settings,
        hyperx_cf2_request, parse_hyperx_cf2_active, parse_hyperx_cf2_passive,
        parse_betop_kp20_plain, corsair_bragi_request, corsair_bragi_value,
        corsair_bragi_interface_ok, parse_corsair_bragi_level, parse_corsair_bragi_charge,
    };
    use crate::util::{crc16_modbus, crc16_xmodem};
    use vxe_core::battery::profiles::{self, Access, ByteTransform, ChargingRule, Transport, for_ids};

    #[test]
    fn interface_open_access_falls_back_to_zero_for_private_collections() {
        assert_eq!(
            interface_open_accesses(true),
            &[Access::Write, Access::Read, Access::Zero]
        );
        assert_eq!(interface_open_accesses(false), &[Access::Write]);
    }

    #[test]
    fn collect_samples_stops_after_first_silent_attempt() {
        let mut calls = 0;
        let (samples, charging) = collect_samples(3, 2, false, |_| {
            calls += 1;
            (None, false)
        });
        assert!(samples.is_empty());
        assert_eq!(calls, 1, "a silent device must not burn all attempts");
        assert!(!charging);

        let mut answers = [Some(40), Some(60), Some(60)].into_iter();
        let mut calls = 0;
        let (samples, _) = collect_samples(3, 2, false, |_| {
            calls += 1;
            (answers.next().unwrap(), false)
        });
        assert_eq!(samples, [40, 60, 60]);
        assert_eq!(calls, 3);
    }

    #[test]
    fn switch_pro_decodes_passive_reports_by_battery_band() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = profiles::for_ids("057E", "2009", "", &table)
            .expect("Switch Pro must resolve by hardware ID");
        assert_eq!(profile.request.transport, Transport::Passive);
        for (byte, want) in [
            (0x01, (Some(0), false)),
            (0x3F, (Some(25), true)),
            (0x4D, (Some(50), false)),
            (0x70, (Some(75), true)),
            (0x8E, (Some(100), false)),
            (0xA0, (None, false)),
        ] {
            let mut report = [0u8; 49];
            report[0] = 0x30;
            report[2] = byte;
            assert_eq!(
                parse_report(profile, &report, false),
                want,
                "byte {byte:#04x}"
            );
        }
        let mut report = [0; 64];
        report[0] = 0x30;
        report[2] = 0x90;
        // 最高档 + 充电：百分比未知但仍充电。
        assert_eq!(parse_report(profile, &report, false), (None, true));
        report[2] = 0x80;
        assert_eq!(parse_report(profile, &report, false), (Some(100), false));
        assert_eq!(parse_report(profile, &report[..48], false), (None, false));
        report[0] = 0x3f;
        assert_eq!(parse_report(profile, &report, false), (None, false));
    }

    #[test]
    fn betop_t9_decodes_battery_bands_without_reporting_disconnected_frames() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = profiles::for_ids("20BC", "5073", "", &table)
            .expect("Betop T9 must resolve by hardware ID");
        assert_eq!(profile.request.transport, Transport::Passive);
        for (status, link, want) in [
            (0x00, 0x78, None),
            (0x09, 0x58, Some(50)),
            (0x0a, 0x58, Some(80)),
            (0x0b, 0x58, Some(100)),
            (0x0c, 0x58, Some(100)),
            (0x0d, 0x58, None),
            (0x0c, 0x50, None),
            (0x00, 0x10, None),
        ] {
            let mut report = [0; 24];
            report[0] = 0x04;
            report[1] = status;
            report[23] = link;
            assert_eq!(
                parse_report(profile, &report, false),
                (want, false),
                "status {status:#04x}, link {link:#04x}"
            );
        }
    }

    #[test]
    fn cloud_flight_validates_reports_and_does_not_guess_charge_percentage() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for (vid, pid, page, interface) in [
            ("0951", "16C4", 0xFF53, None),
            ("0951", "1723", 0xFF90, None),
            ("0951", "1749", 0xFF90, Some(3)),
            ("03F0", "0E90", 0xFF90, None),
        ] {
            let profile = profiles::for_ids(vid, pid, "", &table)
                .expect("Cloud Flight must resolve by its receiver ID");
            assert_eq!(profile.match_rule.usage_page, page);
            assert_eq!(profile.match_rule.usage, Some(0x0303));
            assert_eq!(profile.match_rule.interface, interface);
            assert_eq!(profile.request.transport, Transport::WriteRead);
            assert_eq!(profile.sampling.min_interval_s, Some(60));
            let request = super::prepare_request_frame(profile, &profile.request.payload, 20)
                .expect("Cloud Flight read-only request must encode");
            assert_eq!(&request[..3], &[0x21, 0xFF, 0x05]);
            assert!(request[3..].iter().all(|byte| *byte == 0));

            let mut report = [0; 20];
            report[..5].copy_from_slice(&[0x21, 0xFF, 0x05, 0x0E, 0xD8]);
            assert_eq!(parse_report(profile, &report, false), (Some(55), false));
            let short_reply = if pid == "1749" { None } else { Some(55) };
            assert_eq!(
                parse_report(profile, &report[..15], false),
                (short_reply, false)
            );
            if pid == "1749" {
                report[3..5].copy_from_slice(&[0x10, 0x02]);
                assert_eq!(parse_report(profile, &report, false), (Some(100), false));
            }
            assert_eq!(parse_report(profile, &report[..14], false), (None, false));
            report[3..5].copy_from_slice(&0x100Bu16.to_be_bytes());
            assert_eq!(parse_report(profile, &report, false), (Some(100), false));
            report[4] += 1;
            assert_eq!(parse_report(profile, &report, false), (None, true));
            let result = super::cloud_flight_result((None, true))
                .expect("charging-only replies still indicate a connected device");
            assert_eq!(result.state, super::BatteryState::Ok);
            assert_eq!(result.level, None);
            assert!(result.charging);
            assert!(super::cloud_flight_result((None, false)).is_none());
            report[2] = 0x06;
            assert_eq!(parse_report(profile, &report, false), (None, false));
            report[2..5].copy_from_slice(&[0x05, 0, 0]);
            assert_eq!(parse_report(profile, &report, false), (None, false));
        }
    }

    #[test]
    fn steelseries_queries_keep_command_echo_link_and_level_rules_separate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let aerox = &table["steelseries-aerox-wireless"];
        assert_eq!(aerox.request.payload, [0x00, 0xD2]);
        assert_eq!(aerox.match_rule.interface, Some(3));
        assert_eq!(aerox.match_rule.usage_page, 0xFFC0);
        for (frame, want) in [
            (vec![0xD2, 0x01], (Some(0), false)),
            (vec![0x00, 0xD2, 0x8B], (Some(50), true)),
            (vec![0xD2, 0x64], (Some(100), false)),
            (vec![0xD2, 0x00], (None, false)),
            (vec![0xD2, 0x81], (Some(0), true)),
            (vec![0x92, 0x64], (None, false)),
        ] {
            assert_eq!(parse_report(aerox, &frame, false), want, "{frame:02X?}");
        }
        let nova = &table["steelseries-nova3-wireless"];
        assert_eq!(nova.request.payload, [0x00, 0xB0]);
        for (frame, want) in [
            (vec![0xB0, 0x03, 0x00, 80, 0], (Some(80), false)),
            (vec![0x00, 0xB0, 0x03, 0x00, 90, 1], (Some(90), true)),
            (vec![0xB0, 0x02, 0x00, 80, 0], (None, false)),
            (vec![0x01, 0x00, 0x63, 0x02], (None, false)),
        ] {
            assert_eq!(parse_report(nova, &frame, false), want, "{frame:02X?}");
        }
        let buds = &table["steelseries-gamebuds"];
        for (frame, want) in [
            (vec![0xB0, 0, 0, 3, 3, 80, 60], (Some(60), false)),
            (vec![0xB0, 0, 0, 0, 3, 0, 70], (Some(70), false)),
            (vec![0xB0, 0, 0, 0, 0, 0, 0], (None, false)),
        ] {
            assert_eq!(parse_report(buds, &frame, false), want, "{frame:02X?}");
        }
    }

    #[test]
    fn steelseries_arctis9_and_pro_wireless_parse_and_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");

        let arctis9 = &table["steelseries-arctis9"];
        assert_eq!(arctis9.request.payload, [0x00, 0x20]);
        assert_eq!(arctis9.request.out_len, Some(2));
        assert_eq!(arctis9.match_rule.interface, Some(0));
        assert!(arctis9.match_rule.ignore_usage_page);
        assert_eq!(
            for_ids("1038", "12C2", "", &table).map(|p| p.id.as_str()),
            Some("steelseries-arctis9")
        );
        assert_eq!(
            for_ids("1038", "12C4", "", &table).map(|p| p.id.as_str()),
            Some("steelseries-arctis9")
        );

        // 正常 50%、充电 100%、两端饱和（raw 低于 0x64 / 高于 0x9A 截断到端点）、休眠。
        for (frame, want) in [
            (vec![0xAA, 0x01, 0x00, 0x7F, 0x00], (Some(50), false)),
            (vec![0xAA, 0x01, 0x00, 0x9A, 0x01], (Some(100), true)),
            (vec![0xAA, 0x01, 0x00, 0x64, 0x00], (Some(0), false)),
            (vec![0x00, 0xAA, 0x01, 0x00, 0x7F, 0x01], (Some(50), true)),
            (vec![0xAA, 0x01, 0x00, 0x00, 0x00], (Some(0), false)),
            (vec![0xAA, 0x01, 0x00, 0xFF, 0x00], (Some(100), false)),
            (vec![0x55, 0x01, 0x00, 0x80, 0x00], (None, false)),
            (vec![0xAA, 0x02, 0x00, 0x80, 0x00], (None, false)),
            (vec![0xAA, 0x01, 0x00, 0x7F], (None, false)),
            (vec![0x12, 0x01, 0x00, 0x7F, 0x00], (None, false)),
        ] {
            assert_eq!(parse_report(arctis9, &frame, false), want, "{frame:02X?}");
        }
        assert!(profile_interface_ok(
            arctis9,
            &virtual_iface_full("1038", "12C2", 0xFF00, 1, 64, 2, 0, Some(0))
        ));
        assert!(profile_interface_ok(
            arctis9,
            &virtual_iface_full("1038", "12C4", 0xFFC0, 7, 64, 64, 0, None)
        ));
        for bad in [
            virtual_iface_full("1038", "12C2", 0x000C, 1, 64, 2, 0, Some(0)),
            virtual_iface_full("1038", "12C2", 0xFF00, 1, 64, 2, 0, Some(1)),
            virtual_iface_full("1038", "12C2", 0xFF00, 1, 64, 1, 0, Some(0)),
            virtual_iface_full("1038", "12C2", 0xFF00, 1, 4, 2, 0, Some(0)),
        ] {
            assert!(!profile_interface_ok(arctis9, &bad));
        }

        let pro = &table["steelseries-arctis-pro-wireless"];
        assert_eq!(pro.request.payload, [0x40, 0xAA]);
        assert_eq!(pro.request.out_len, Some(31));
        assert_eq!(pro.match_rule.interface, Some(0));
        assert_eq!(
            for_ids("1038", "1290", "", &table).map(|p| p.id.as_str()),
            Some("steelseries-arctis-pro-wireless")
        );
        // 门控：04 耳机在，02 耳机未开；其他不是门控应答（含前导 0 报告 ID）。
        for (frame, want) in [
            (vec![0x04], Some(true)),
            (vec![0x02], Some(false)),
            (vec![0x00, 0x04], Some(true)),
            (vec![0x00, 0x02], Some(false)),
            (vec![0x41, 0xAA], None),
            (vec![0x03], None),
            (vec![], None),
        ] {
            assert_eq!(steelseries_pro_wireless_gate(&frame), want, "{frame:02X?}");
        }
        // 档位 0..4 → 0..100%，无充电状态。
        for (frame, want) in [
            (vec![0x00], (Some(0), false)),
            (vec![0x01], (Some(25), false)),
            (vec![0x02], (Some(50), false)),
            (vec![0x03], (Some(75), false)),
            (vec![0x04], (Some(100), false)),
            (vec![0x00, 0x03], (Some(75), false)),
            (vec![0x05], (None, false)),
            (vec![0x41, 0xAA], (None, false)),
            (vec![], (None, false)),
        ] {
            assert_eq!(
                steelseries_pro_wireless_step(&frame).map(|step| i64::from(step) * 25),
                want.0,
                "{frame:02X?}"
            );
            assert_eq!(parse_report(pro, &frame, false), want, "{frame:02X?}");
        }
        assert!(profile_interface_ok(
            pro,
            &virtual_iface_full("1038", "1290", 0xFFC0, 1, 32, 31, 0, Some(0))
        ));
        assert!(profile_interface_ok(
            pro,
            &virtual_iface_full("1038", "1290", 0xFF00, 1, 32, 31, 0, None)
        ));
        for bad in [
            virtual_iface_full("1038", "1290", 0xFF00, 1, 32, 30, 0, Some(0)),
            virtual_iface_full("1038", "1290", 0x000C, 1, 32, 31, 0, Some(0)),
            virtual_iface_full("1038", "1290", 0x00FF, 1, 32, 31, 0, Some(0)),
            virtual_iface_full("1038", "1290", 0xFF00, 1, 32, 31, 0, Some(3)),
        ] {
            assert!(!profile_interface_ok(pro, &bad));
        }
    }

    #[test]
    fn steelseries_nova_elite_and_omni_parse_status_and_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let elite = &table["steelseries-nova-elite"];
        let omni = &table["steelseries-nova-pro-omni"];
        assert_eq!(elite.request.payload, [0x01, 0xB0]);
        assert_eq!(elite.request.out_len, Some(64));
        assert_eq!(omni.request.payload, [0x01, 0xB0]);
        assert_eq!(omni.request.out_len, Some(64));
        assert_eq!(
            for_ids("1038", "2244", "", &table).map(|p| p.id.as_str()),
            Some("steelseries-nova-elite")
        );
        assert_eq!(
            for_ids("1038", "2290", "", &table).map(|p| p.id.as_str()),
            Some("steelseries-nova-pro-omni")
        );
        // 不触碰现有 Nova Pro Wireless（06 B0）。
        for pid in ["12E0", "12E5"] {
            assert_eq!(
                for_ids("1038", pid, "", &table).map(|p| p.id.as_str()),
                Some("steelseries-nova-pro"),
                "{pid}"
            );
        }

        let frame = |level: u8, power: u8, charging: u8| {
            let mut raw = vec![0u8; 64];
            raw[0] = 0x01;
            raw[1] = 0xB0;
            raw[6] = level;
            raw[14] = power;
            raw[15] = charging;
            raw
        };
        // Elite：在线 / 充电（[15]==02 或 [14]==02）/ 待机 / 离线 / 电量 0 带状态码视为休眠。
        for (raw, want) in [
            (frame(31, 0x08, 0x08), (Some(31), false)),
            (frame(31, 0x08, 0x02), (Some(31), true)),
            (frame(31, 0x02, 0x08), (Some(31), true)),
            (frame(50, 0x04, 0x08), (Some(50), false)),
            (frame(100, 0x08, 0x08), (Some(100), false)),
            (frame(0, 0x08, 0x08), (None, false)),
            (frame(0, 0x04, 0x08), (None, false)),
            (frame(0, 0x01, 0x08), (None, false)),
            (frame(0, 0x00, 0x00), (None, false)),
            (frame(101, 0x08, 0x08), (None, false)),
            (frame(31, 0x01, 0x08), (None, false)),
        ] {
            assert_eq!(parse_report(elite, &raw, false), want, "Elite {raw:02X?}");
        }
        let mut elite_leading_zero = vec![0x00];
        elite_leading_zero.extend_from_slice(&frame(31, 0x08, 0x02));
        assert_eq!(
            parse_report(elite, &elite_leading_zero, false),
            (Some(31), true)
        );
        let mut bad_elite = frame(31, 0x08, 0x08);
        bad_elite[1] = 0xB1;
        assert_eq!(parse_report(elite, &bad_elite, false), (None, false));
        assert_eq!(
            parse_report(elite, &frame(31, 0x08, 0x08)[..15], false),
            (None, false)
        );

        // Omni：08 电池 / 02 充电 / 01 离线。
        for (raw, want) in [
            (frame(93, 0x00, 0x08), (Some(93), false)),
            (frame(93, 0x00, 0x02), (Some(93), true)),
            (frame(42, 0x00, 0x01), (None, false)),
            (frame(42, 0x00, 0x04), (None, false)),
            (frame(0, 0x00, 0x08), (None, false)),
            (frame(101, 0x00, 0x08), (None, false)),
        ] {
            assert_eq!(parse_report(omni, &raw, false), want, "Omni {raw:02X?}");
        }
        let mut omni_leading_zero = vec![0x00];
        omni_leading_zero.extend_from_slice(&frame(93, 0x00, 0x02));
        assert_eq!(
            parse_report(omni, &omni_leading_zero, false),
            (Some(93), true)
        );

        for profile in [elite, omni] {
            assert!(profile_interface_ok(
                profile,
                &virtual_iface_full("1038", "2244", 0xFFC0, 0x0001, 64, 64, 0, Some(3))
            ));
            assert!(profile_interface_ok(
                profile,
                &virtual_iface_full("1038", "2290", 0xFFC0, 0x0001, 16, 64, 0, None)
            ));
            for bad in [
                virtual_iface_full("1038", "2244", 0xFFC0, 0x0002, 64, 64, 0, Some(3)),
                virtual_iface_full("1038", "2244", 0xFF00, 0x0001, 64, 64, 0, Some(3)),
                virtual_iface_full("1038", "2244", 0xFFC0, 0x0001, 64, 64, 0, Some(4)),
                virtual_iface_full("1038", "2244", 0xFFC0, 0x0001, 64, 63, 0, Some(3)),
                virtual_iface_full("1038", "2244", 0xFFC0, 0x0001, 15, 64, 0, Some(3)),
            ] {
                assert!(!profile_interface_ok(profile, &bad));
            }
        }
    }

    #[test]
    fn steelseries_gamebuds_x_shares_gamebuds_parser_and_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let buds = &table["steelseries-gamebuds"];
        assert!(
            buds.known_ids
                .iter()
                .any(|id| id.vid == "1038" && id.pid == "230A")
        );
        assert!(
            buds.known_ids
                .iter()
                .any(|id| id.vid == "1038" && id.pid == "2317")
        );
        assert_eq!(
            for_ids("1038", "2317", "", &table).map(|p| p.id.as_str()),
            Some("steelseries-gamebuds")
        );
        assert_eq!(
            for_ids("1038", "230A", "", &table).map(|p| p.id.as_str()),
            Some("steelseries-gamebuds")
        );
        for (frame, want) in [
            (vec![0xB0, 0, 0, 3, 3, 80, 60], (Some(60), false)),
            (vec![0x00, 0xB0, 0, 0, 3, 2, 80, 60], (Some(80), false)),
            (vec![0xB0, 0, 0, 2, 2, 0, 0], (None, false)),
            (vec![0xB0, 0, 0, 3, 3, 101, 101], (None, false)),
            (vec![0xB0, 0], (None, false)),
        ] {
            assert_eq!(parse_report(buds, &frame, false), want, "{frame:02X?}");
        }
        assert!(profile_interface_ok(
            buds,
            &virtual_iface_full("1038", "2317", 0xFFC0, 0x0001, 64, 64, 0, Some(3))
        ));
        assert!(profile_interface_ok(
            buds,
            &virtual_iface_full("1038", "230A", 0xFFC0, 0x0001, 64, 64, 0, Some(3))
        ));
        for bad in [
            virtual_iface_full("1038", "2317", 0xFFC0, 0x0002, 64, 64, 0, Some(3)),
            virtual_iface_full("1038", "2317", 0xFF00, 0x0001, 64, 64, 0, Some(3)),
            virtual_iface_full("1038", "2317", 0xFFC0, 0x0001, 64, 64, 0, Some(4)),
            virtual_iface_full("1038", "2317", 0xFFC0, 0x0001, 6, 64, 0, Some(3)),
            virtual_iface_full("1038", "2317", 0xFFC0, 0x0001, 64, 63, 0, Some(3)),
        ] {
            assert!(!profile_interface_ok(buds, &bad));
        }
    }

    #[test]
    fn mchose_glw_keyboard_parses_func_config_reply_with_checksum() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["mchose-glw-keyboard"];
        let models = vxe_core::battery::models::load(&table);
        for id in ["mchose-g87-v2", "mchose-k87s", "mchose-k99-v3"] {
            assert_eq!(models[id].profile, profile.id, "{id}");
        }
        assert_eq!(profile.match_rule.usage_page, 0x0001);
        assert_eq!(profile.match_rule.usage, Some(0x0000));
        assert!(!profile.match_rule.ignore_usage_page);
        let frame = prepare_request_frame(profile, &profile.request.payload, 65).unwrap();
        assert_eq!(frame.len(), 65);
        assert_eq!(
            &frame[..9],
            &[0x00, 0x55, 0x05, 0x00, 0x38, 0x38, 0x00, 0x00, 0x00]
        );
        assert!(frame[9..].iter().all(|byte| *byte == 0));

        let hex = |text: &str| -> Vec<u8> {
            text.split_whitespace()
                .map(|byte| u8::from_str_radix(byte, 16).unwrap())
                .collect()
        };
        // 真机回包样本（BrimDeck MchoseConfig）：53% 放电 / 53% 充电，带 report ID 0x00 前缀。
        let bat = hex("00 AA 05 00 88 38 00 00 00 50 00 AA BB 01 01 00 E1 0E 50 00 00 00 00 B6 4D 4D 00 00 00 FF 00 00 00 00 0A 00 01 01 FF 00 00 35 00 02 0A 00 01 01 00 FF FF FF 00 10 10 10 10 10 10 10 10 10 10 10 10");
        let chg = hex("00 AA 05 00 08 38 00 00 00 50 00 AA BB 01 01 00 E1 0E 50 00 00 00 00 B6 4D 4D 00 00 00 FF 00 00 00 00 0A 00 01 01 FF 00 00 B5 00 02 0A 00 01 01 00 FF FF FF 00 10 10 10 10 10 10 10 10 10 10 10 10");
        assert_eq!(bat.len(), 65);
        assert_eq!(chg.len(), 65);
        assert_eq!(parse_report(profile, &bat, false), (Some(53), false));
        assert_eq!(parse_report(profile, &chg, false), (Some(53), true));

        let mut bad_sum = bat.clone();
        bad_sum[4] ^= 1;
        assert_eq!(parse_report(profile, &bad_sum, false), (None, false));

        let with_checksum = |frame: &mut Vec<u8>| {
            let sum = frame[5..].iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
            frame[4] = sum;
        };
        let mut zero_level = bat.clone();
        zero_level[41] = 0x00;
        with_checksum(&mut zero_level);
        assert_eq!(parse_report(profile, &zero_level, false), (None, false));

        let mut over_level = bat.clone();
        over_level[41] = 0x7D;
        with_checksum(&mut over_level);
        assert_eq!(parse_report(profile, &over_level, false), (None, false));

        let mut qhw = vec![0u8; 65];
        qhw[..10].copy_from_slice(&[0x4D, 1, 3, 0, 4, 9, 0, 1, 1, 80]);
        assert_eq!(parse_report(profile, &qhw, false), (None, false));

        let good = virtual_interface("3837", "3033", "", 0x0001, 0x0000, 65, 65);
        assert!(profile_interface_ok(profile, &good));
        for (in_len, out_len) in [(64, 64), (65, 64), (64, 65)] {
            let bad = virtual_interface("3837", "3033", "", 0x0001, 0x0000, in_len, out_len);
            assert!(!profile_interface_ok(profile, &bad), "{in_len}/{out_len}");
        }
    }

    #[test]
    fn gamesir_queries_keep_charging_and_state_stream_layouts_distinct() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let nova = &table["gamesir-nova"];
        assert_eq!(nova.request.payload, [0, 1, 1]);
        assert_eq!((nova.request.out_len, nova.request.in_len), (Some(65), Some(65)));
        assert!(profile_interface_ok(
            nova,
            &virtual_interface("3537", "1098", "", 0xFF7A, 0x0001, 65, 65)
        ));
        assert!(!profile_interface_ok(
            nova,
            &virtual_interface("3537", "1098", "", 0xFF7A, 0x0001, 64, 64)
        ));
        let reply = |level: u8| {
            let mut r = [0u8; 65];
            r[1] = 0x01;
            r[2..8].copy_from_slice(&[0xC1, 0x77, 0xAB, 0x55, 0x03, 0x01]);
            r[19] = level;
            r
        };
        let mut stream = reply(80);
        stream[0] = 0xF4;
        let mut echo = [0u8; 65];
        echo[0] = 0x00;
        echo[1] = 0x01;
        echo[2] = 0x01;
        let mut unlinked = reply(80);
        unlinked[2..8].fill(0);
        for (frame, want) in [
            (reply(80), (Some(80), false)),
            (reply(255), (None, true)),
            (reply(101), (None, false)),
            (reply(0), (Some(0), false)),
            (stream, (None, false)),
            (echo, (None, false)),
            (unlinked, (None, false)),
        ] {
            assert_eq!(parse_report(nova, &frame, false), want, "{frame:02X?}");
        }
        let short = reply(80);
        assert_eq!(parse_report(nova, &short[..19], false), (None, false));
        let g7 = &table["gamesir-g7-pro"];
        let mut frame = [0; 64];
        frame[0] = 0x12;
        frame[1] = 1;
        frame[35] = 1;
        frame[36] = 70;
        assert_eq!(
            &gamesir_query(g7, Some(0x10B9), 64).expect("G7 heartbeat")[..3],
            &[0x0F, 0xF2, 0]
        );
        assert_eq!(
            &gamesir_query(g7, Some(0x100B), 64).expect("Cyclone query")[..3],
            &[0x0F, 0x03, 0]
        );
        assert_eq!(parse_report(g7, &frame, false), (Some(70), true));
        frame[36] = 0;
        assert_eq!(parse_report(g7, &frame, false), (None, false));
        frame[36] = 80;
        frame[1..5].fill(0);
        assert_eq!(parse_report(g7, &frame, false), (None, false));
        frame[1] = 1;
        frame[0] = 0x0f;
        assert_eq!(parse_report(g7, &frame, false), (None, false));
    }

    #[test]
    fn zowie_dw_voltage_frames_are_validated_before_estimating_percentage() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["zowie-dw"];
        assert_eq!(profile.request.payload, [8, 0xB4, 0x15]);
        for (mv, want) in [
            (4200, (Some(100), false)),
            (4000, (Some(75), false)),
            (3890, (Some(50), false)),
            (3500, (Some(0), false)),
            (4250, (Some(100), true)),
        ] {
            let mut frame = vec![9, 0, 0, 0, 0xC8];
            frame[1..3]
                .copy_from_slice(&u16::try_from(mv / 10).expect("test voltage").to_be_bytes());
            assert_eq!(parse_report(profile, &frame, false), want, "{mv} mV");
        }
        for frame in [
            vec![9, 0xE6, 0x20, 0, 0xC8],
            vec![9, 0x97, 0x24, 0, 0],
            vec![8, 0x97, 0x24, 0, 0xC8],
        ] {
            assert_eq!(
                parse_report(profile, &frame, false),
                (None, false),
                "{frame:02X?}"
            );
        }
    }

    #[test]
    fn passive_devices_accept_their_full_report_lengths_and_variant_ids() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let rapoo = &table["raptoo-vt-passive"];
        assert_eq!(rapoo.request.in_len, Some(19));
        for pid in ["1411", "1464", "1460", "1B06"] {
            assert_eq!(
                for_ids("24AE", pid, "", &table).map(|p| p.id.as_str()),
                Some("raptoo-vt-passive")
            );
        }
        let attack_shark = &table["delux-inphic-passive"];
        assert_eq!(
            for_ids("1D57", "FA60", "", &table).map(|p| p.id.as_str()),
            Some(attack_shark.id.as_str())
        );
        assert!(
            attack_shark
                .known_ids
                .iter()
                .any(|id| id.vid == "1D57" && id.pid == "FA60" && id.wired_pid == "FA61")
        );
        assert!(
            attack_shark
                .known_ids
                .iter()
                .any(|id| id.vid == "1D57" && id.pid == "212C")
        );
        let report = [3, 0x4d, 0x40, 1, 75];
        assert_eq!(
            parse_report_pid(attack_shark, &report, false, Some("FA60")),
            (Some(75), false)
        );
        assert_eq!(
            parse_report_pid(attack_shark, &[3, 0x4d, 0x40, 1, 0], false, Some("FA60")),
            (None, false)
        );
    }

    #[test]
    fn stinger_core_decodes_feature_reply_states_and_voltage() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for (vid, pid) in [
            ("0951", "170B"),
            ("0951", "1713"),
            ("03F0", "0A93"),
            ("03F0", "0B93"),
        ] {
            let profile = profiles::for_ids(vid, pid, "", &table)
                .unwrap_or_else(|| panic!("Stinger Core must resolve by {vid}:{pid}"));
            assert_eq!(profile.request.transport, Transport::FeatureWriteRead);
            assert_eq!(profile.request.out_len, Some(64));
            assert!(profile.request.payload.as_slice().starts_with(&[0xFF, 0x07, 0x00, 0xFD]));
            let request = super::prepare_request_frame(profile, &profile.request.payload, 64)
                .expect("Stinger Core query must encode");
            assert_eq!(request.len(), 64);
            assert!(request[12..].iter().all(|byte| *byte == 0));

            let mut reply = [0u8; 64];
            reply[..6].copy_from_slice(&[0xFF, 0x12, 0x05, 0xFE, 0x0C, 0x04]);
            reply[9] = 0x03;
            reply[11..13].copy_from_slice(&3905u16.to_le_bytes());
            assert_eq!(parse_report(profile, &reply, false), (Some(70), false));
            reply[9] = 0x06;
            reply[11..13].copy_from_slice(&4047u16.to_le_bytes());
            assert_eq!(parse_report(profile, &reply, false), (Some(100), false));
            reply[9] = 0x05;
            reply[11..13].copy_from_slice(&4000u16.to_le_bytes());
            assert_eq!(parse_report(profile, &reply, false), (Some(70), true));
            reply[9] = 0x01;
            assert_eq!(parse_report(profile, &reply, false), (None, false));
            reply[1] = 0x00;
            assert_eq!(parse_report(profile, &reply, false), (None, false));
        }
    }

    #[test]
    fn parses_interface_and_collection() {
        assert_eq!(
            parse_mi_col(r"\\?\hid#vid_0b05&pid_1ace&mi_00&col02#7&1&0&0000#{guid}"),
            (Some(0), Some(2))
        );
        assert_eq!(
            parse_mi_col(r"\\?\hid#vid_2516&pid_01b7&mi_03&col01#7&1&0&0000#{guid}"),
            (Some(3), Some(1))
        );
        assert_eq!(
            parse_mi_col(r"\\?\hid#vid_373b&pid_10c9#7&2&0&0000#{guid}"),
            (None, None)
        );
    }

    #[test]
    fn parses_usb_and_bluetooth_ids() {
        // USB 路径：vid_xxxx&pid_xxxx。
        assert_eq!(
            parse_ids(r"\\?\hid#vid_373b&pid_10c9&mi_01#7&2&0&0000#{guid}"),
            ("373B".to_string(), "10C9".to_string(), false)
        );
        // BTHENUM 路径：VID&0002045e_PID&02fd，取后 4 位；蓝牙标记看路径前缀。
        assert_eq!(
            parse_ids(r"\\?\hid#{00001812-0000-1000-8000-00805f9b34fb}_vid&0002045e_pid&02fd"),
            ("045E".to_string(), "02FD".to_string(), true)
        );
        assert_eq!(
            parse_ids(r"\\?\hid#bthenum_vid&0002045e_pid&02fd"),
            ("045E".to_string(), "02FD".to_string(), true)
        );
    }

    #[test]
    fn reads_compx_model_code_from_session_ack() {
        let ack = [
            0x13, 0x05, 0x01, 0x00, 0x0A, 0x03, 0x00, 0x00, 0x00, 0x02, 0x12, 0x01, 0x3B,
        ];
        assert_eq!(parse_compx_model(&ack), Some(0x0212));
        // Windows 有时带 report ID 前缀，偏移 1 也要认。
        let mut with_id = vec![0u8];
        with_id.extend_from_slice(&ack);
        assert_eq!(parse_compx_model(&with_id), Some(0x0212));
        assert_eq!(parse_compx_model(&[0x0A, 0x02, 0x64]), None);
    }

    #[test]
    fn compx_identity_reads_valid_0x10_reply_and_rejects_echo_or_bad_frames() {
        // 2026-12-25 本机 373B:10C9 回包：CID 2 / MID 0x48 (72)。
        let live = [
            0x08, 0x10, 0x00, 0x00, 0x00, 0x02, 0x02, 0x48, 0, 0, 0, 0, 0, 0, 0, 0, 0xF1,
        ];
        assert_eq!(parse_compx_identity(&live), Some(0x0248));
        // Xueluoa1 真机日志：VXE R1 星闪版 CID 2 / MID 0x43 (67)。
        let r1 = [
            0x08, 0x10, 0x00, 0x00, 0x00, 0x02, 0x02, 0x43, 0, 0, 0, 0, 0, 0, 0, 0, 0xF6,
        ];
        assert_eq!(parse_compx_identity(&r1), Some(0x0243));
        let mut with_id = vec![0u8];
        with_id.extend_from_slice(&r1);
        assert_eq!(parse_compx_identity(&with_id), Some(0x0243));
        let echo = [
            0x08, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0x3D,
        ];
        assert_eq!(parse_compx_identity(&echo), None);
        let mut bad = r1;
        bad[16] ^= 1;
        assert_eq!(parse_compx_identity(&bad), None);
        let mut other = r1;
        other[1] = 0x04;
        other[16] = 0x49;
        assert_eq!(parse_compx_identity(&other), None);
        assert_eq!(parse_compx_identity(&r1[..16]), None);
    }

    #[test]
    fn mchose_0x0900_keyboard_parses_k87_and_g98_replies_with_checksum() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["mchose-qhw-0900-keyboard"];
        let hex = |text: &str| -> Vec<u8> {
            (0..text.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
                .collect()
        };
        // HaloBattery #618 真机原帧：K87 V3 接收器 3837:1015，配对 PID 0x2023，85%，放电。
        let k87 = hex("4d0101140009000037382320030200000010020055000ce400d56a6c6d");
        assert_eq!(parse_mchose_paired_pid(&k87), Some(0x2023));
        assert_eq!(parse_report(profile, &k87, false), (Some(85), false));

        // 同布局 G98 V3（配对 PID 0x2025）：模拟 92% 充电。
        let mut g98 = k87.clone();
        g98[10..12].copy_from_slice(&[0x25, 0x20]);
        g98[19] = 1;
        g98[20] = 92;
        g98[28] = g98[2..28].iter().fold(0u8, |acc, &byte| acc ^ byte);
        assert_eq!(parse_mchose_paired_pid(&g98), Some(0x2025));
        assert_eq!(parse_report(profile, &g98, false), (Some(92), true));

        // Windows 64 字节零填充与上游 K87 trailer 变体都接受。
        let mut padded = k87.clone();
        padded.resize(64, 0);
        assert_eq!(parse_report(profile, &padded, false), (Some(85), false));
        let mut trailer = k87.clone();
        trailer.extend_from_slice(&[0, 0, k87[28]]);
        trailer.resize(64, 0);
        assert_eq!(parse_report(profile, &trailer, false), (Some(85), false));

        // 休眠短帧 / 坏校验 / 非零垃圾尾部 / 0 电量都拒绝。
        let sleeping = hex("4d01010100090000ff");
        assert_eq!(parse_mchose_paired_pid(&sleeping), None);
        let mut zero_level = k87.clone();
        zero_level[20] = 0;
        zero_level[28] = zero_level[2..28].iter().fold(0u8, |acc, &byte| acc ^ byte);
        assert_eq!(parse_report(profile, &zero_level, false), (None, false));
        let mut bad = k87.clone();
        bad[28] ^= 1;
        assert_eq!(parse_report(profile, &bad, false), (None, false));
        let mut garbage = k87.clone();
        garbage.extend_from_slice(&[1, 2, 3]);
        assert_eq!(parse_report(profile, &garbage, false), (None, false));
    }

    #[test]
    fn issue27_mchose_kb_read_filter_accepts_k99_05ac_024f() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["mchose-kb"];
        assert!(profile.request.read_matching, "保留回包过滤");
        let k99 = virtual_interface(
            "05AC",
            "024F",
            "2.4G Wireless Receiver",
            0xFF02,
            0x0002,
            20,
            20,
        );
        assert!(matches_profile_pid(&k99.dev, profile));
        let other = virtual_interface(
            "05AC",
            "9999",
            "2.4G Wireless Receiver",
            0xFF02,
            0x0002,
            20,
            20,
        );
        assert!(!matches_profile_pid(&other.dev, profile), "非白名单 PID 仍被过滤");
    }

    #[test]
    fn dailing_g4_55_65_01_protocol_and_interface_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["dailing-g4"];
        assert!(profile.request.read_matching);
        let mut reply = [0u8; 64];
        reply[..4].copy_from_slice(&[0x55, 0x65, 80, 0x02]);
        assert_eq!(parse_report(profile, &reply, false), (Some(80), false));
        reply[3] = 0x03;
        assert_eq!(parse_report(profile, &reply, false), (Some(80), true));
        let mut full = [0u8; 64];
        full[..4].copy_from_slice(&[0x55, 0x65, 0, 0x04]);
        assert_eq!(parse_report(profile, &full, false), (Some(100), true));
        let mut away = reply;
        away[3] = 0x1A;
        assert_eq!(parse_report(profile, &away, false), (None, false));
        let mut echo = [0u8; 64];
        echo[..4].copy_from_slice(&[0x55, 0x65, 0x01, 0x00]);
        assert_eq!(parse_report(profile, &echo, false), (None, false));
        let mut bad_level = reply;
        bad_level[2] = 101;
        bad_level[3] = 0x02;
        assert_eq!(parse_report(profile, &bad_level, false), (None, false));
        let mut prefixed = [0u8; 65];
        prefixed[1..5].copy_from_slice(&[0x55, 0x65, 66, 0x02]);
        assert_eq!(parse_report(profile, &prefixed, false), (Some(66), false));

        let frame = prepare_request_frame(profile, &profile.request.payload, 64).unwrap();
        assert_eq!(frame.len(), 64);
        assert_eq!(&frame[..4], &[0x00, 0x55, 0x65, 0x01]);

        let iface = virtual_interface("3654", "4255", "DaiLing G4", 0xFF02, 0x0002, 64, 64);
        assert!(matches_profile_pid(&iface.dev, profile));
        assert!(profile_interface_ok(profile, &iface));
        assert!(profile_interface_ok(
            profile,
            &virtual_interface("3654", "4255", "DaiLing G4", 0xFF02, 0x0002, 65, 65)
        ));
        assert!(!profile_interface_ok(
            profile,
            &virtual_interface("3654", "4255", "DaiLing G4", 0xFF02, 0x0002, 33, 33)
        ));
    }

    #[test]
    fn read_matching_zero_requires_protocol_validation() {
        let unvalidated = profiles::normalize(
            &serde_json::json!({
                "id": "unvalidated",
                "label": "unvalidated",
                "request": {"transport": "write_read", "payload_hex": "00", "read_matching": true},
                "response": {"min_length": 2, "level": {"offset": 1, "min": 0, "max": 100}}
            }),
            "test",
            "unvalidated",
        )
        .unwrap();
        let pick = super::Pick::Last;
        let sleep = super::matching_result(&unvalidated, &[0, 0], false, pick);
        assert_eq!(sleep.state, super::BatteryState::Sleep);
        assert_eq!(sleep.level, None);
        let mixed = super::matching_result(&unvalidated, &[0, 50], false, pick);
        assert_eq!(mixed.state, super::BatteryState::Ok);
        assert_eq!(mixed.level, Some(50));

        let validated = profiles::normalize(
            &serde_json::json!({
                "id": "validated",
                "label": "validated",
                "request": {"transport": "write_read", "payload_hex": "00", "read_matching": true},
                "response": {
                    "min_length": 2,
                    "markers": [[0, 170]],
                    "level": {"offset": 1, "min": 0, "max": 100}
                }
            }),
            "test",
            "validated",
        )
        .unwrap();
        let zero = super::matching_result(&validated, &[0, 0], false, pick);
        assert_eq!(zero.state, super::BatteryState::Ok);
        assert_eq!(zero.level, Some(0));
    }

    #[test]
    fn mchose_v9_parser_accepts_new_firmware_states_and_rejects_echo() {
        let mut frame = [0u8; 64];
        frame[0] = 0x55;
        frame[1] = 0x65;
        frame[2] = 74;
        frame[3] = 0x02;
        assert_eq!(parse_mchose_v9(&frame), (Some(74), false));
        // V9 PRO 新固件在电池供电时回报状态 0（电量 1..100）。
        frame[2] = 40;
        frame[3] = 0x00;
        assert_eq!(parse_mchose_v9(&frame), (Some(40), false));
        frame[3] = 0x03;
        assert_eq!(parse_mchose_v9(&frame), (Some(40), true));
        frame[3] = 0x04;
        frame[2] = 100;
        assert_eq!(parse_mchose_v9(&frame), (Some(100), false));
        frame[2] = 99;
        assert_eq!(parse_mchose_v9(&frame), (None, false));
        // 查询回显（状态 01）不能被当成 1% 电量；状态 0 且电量为 0 也拒绝。
        frame[2] = 1;
        frame[3] = 0x01;
        assert_eq!(parse_mchose_v9(&frame), (None, false));
        frame[3] = 0x00;
        frame[2] = 0;
        assert_eq!(parse_mchose_v9(&frame), (None, false));
        frame[2] = 1;
        frame[3] = 0x00;
        assert_eq!(parse_mchose_v9(&frame), (Some(1), false));
        let mut short = frame;
        short[10] = 0;
        assert_eq!(parse_mchose_v9(&short[..32]), (None, false));
    }

    #[test]
    fn plan12_new_parsers_cover_synthetic_frames() {
        // HECATE Dual 8K：无线 80%，有线 0xBC 充电态（无百分比）。
        let mut hecate = [0u8; 64];
        hecate[0] = 0xA1;
        hecate[1] = 0x02;
        hecate[26] = 0x02;
        hecate[27] = 0x25;
        hecate[28] = 0x01;
        hecate[29] = 80;
        hecate[30] = 0x02;
        hecate[31] = 0x26;
        hecate[32] = 0x01;
        hecate[33] = 0x01;
        let ok = parse_hecate_dual8k_reply(&hecate, false).expect("HECATE Dual 8K 80%");
        assert_eq!(ok.level, Some(80));
        assert!(!ok.charging);
        let mut usb_charge = hecate;
        usb_charge[29] = 0xBC;
        usb_charge[33] = 0x03;
        let charge = parse_hecate_dual8k_reply(&usb_charge, true).expect("有线充电");
        assert_eq!(charge.state, BatteryState::Ok);
        assert_eq!(charge.level, None);
        assert!(charge.charging);
        assert!(parse_hecate_dual8k_reply(&usb_charge, false).is_none());

        // AULA HFD：前导 0 + 32B 回包，[25] 电量、[26] 充电（1/2 均算充电）。
        let mut aula = [0u8; 33];
        aula[1] = 0x55;
        aula[2] = 0x10;
        aula[3] = 0x18;
        aula[26] = 56;
        assert_eq!(parse_aula_hfd_reply(&aula), Some((56, false)));
        aula[27] = 1;
        assert_eq!(parse_aula_hfd_reply(&aula), Some((56, true)));
        aula[27] = 2;
        assert_eq!(parse_aula_hfd_reply(&aula), Some((56, true)));
        aula[27] = 0;
        aula[26] = 0;
        assert_eq!(parse_aula_hfd_reply(&aula), None);

        // Razer HyperSpeed（MediaTek）：seq/命令回显 + XOR 校验，值 [13]。
        let mut razer = [0u8; 64];
        razer[0] = 0x02;
        razer[2] = 0x60 | 7;
        razer[10] = 0x21;
        razer[12] = 0x01;
        razer[13] = 88;
        razer[62] = razer[1..62].iter().fold(0u8, |acc, &byte| acc ^ byte);
        assert_eq!(parse_razer_mtk_reply(&razer, 7, 0x21), Some(88));
        razer[62] ^= 0x01;
        assert_eq!(parse_razer_mtk_reply(&razer, 7, 0x21), None);

        // SCUF Blitzwave：编码 → 解析闭环（source=host、pipe=1、无 status/data）。
        let frame = scuf_build_frame(3, 0, 29, &[]);
        let parsed = scuf_parse_frame(&frame).expect("SCUF frame");
        assert_eq!(parsed.0, 3);
        assert_eq!(parsed.1, 1);
        assert_eq!(parsed.2, 29);
        assert_eq!(parsed.3, 0xFF);

        // GAMEBOOSTER Feature 06 应答与全零静默帧。
        let mut gb = [0u8; 41];
        gb[0] = 0x06;
        gb[3] = 0x81;
        gb[4] = 5;
        gb[8] = 3;
        gb[9] = 1;
        gb[10] = 0x80 | 55;
        assert_eq!(parse_gamebooster_reply(&gb, 0, 5), Some(Some((55, true, 1))));
        assert_eq!(parse_gamebooster_reply(&gb, 0, 6), None);
        let mut silent = [0u8; 41];
        silent[0] = 0x06;
        assert_eq!(parse_gamebooster_reply(&silent, 0, 5), Some(None));

        // Xiaomi 4 Pro：带/不带零报告 ID 均接受。
        assert_eq!(parse_xiaomi_mouse4_reply(&[0x16, 0x02, 0x01, 77]), Some(77));
        assert_eq!(parse_xiaomi_mouse4_reply(&[0x00, 0x16, 0x02, 0x01, 77]), Some(77));
        assert_eq!(parse_xiaomi_mouse4_reply(&[0x16, 0x02, 0x01, 101]), None);

        // ATK NearLink EVISION：报告 05、seq 回显、[8] 电量、[9] 充电。
        let mut atk = [0u8; 64];
        atk[0] = 0x05;
        atk[1] = 9;
        atk[3] = 0x1A;
        atk[8] = 42;
        atk[9] = 1;
        assert_eq!(parse_atk_nearlink_reply(&atk, 0x05, 9), Some((42, true)));
        atk[3] = 0xFF;
        assert_eq!(parse_atk_nearlink_reply(&atk, 0x05, 9), None);

        // ZhuAudio：CE EE 80 00 08 00 FF 07 04 07 LL 00 00 AA。
        let mut zhu = [0u8; 64];
        zhu[..14].copy_from_slice(&[
            0xCE, 0xEE, 0x80, 0x00, 0x08, 0x00, 0xFF, 0x07, 0x04, 0x07, 54, 0x00, 0x00, 0xAA,
        ]);
        assert_eq!(parse_zhuaudio_level(&zhu), Some(54));
        zhu[10] = 0;
        assert_eq!(parse_zhuaudio_level(&zhu), None);

        // NuPhy WH80 接收器：AA 05 00 sum 36 40 00 00 … [40] 电量。
        let mut nuphy = [0u8; 65];
        let mut reply = [0u8; 64];
        reply[0] = 0xAA;
        reply[1] = 0x05;
        reply[4] = 0x36;
        reply[5] = 0x40;
        reply[40] = 66;
        reply[3] = reply[4..].iter().fold(0u8, |acc, &byte| acc.wrapping_add(byte));
        nuphy[1..].copy_from_slice(&reply);
        assert_eq!(parse_nuphy_dongle(&nuphy), Some(66));

        // DURGOD K330W：被动 83 07 E3 帧，flags/身份/PID/底座位全部匹配才取 [8]。
        let mut durgod = [0u8; 65];
        durgod[..10].copy_from_slice(&[0x00, 0x83, 0x07, 0xE3, 0x00, 0xC1, 0x01, 0x00, 0x01, 77]);
        assert_eq!(parse_durgod_k330w(&durgod), (Some(77), false));
        durgod[4] = 0x01;
        assert_eq!(parse_durgod_k330w(&durgod), (None, false));

        // Turtle Beach 600 Gen 3 JSON 流：key 250 充电。
        assert_eq!(turtle_find_charging(r#"{"KVP":{"250":"1","240":"50"}}"#), Some(true));
        assert_eq!(turtle_find_charging(r#"{"KVP":{"250":"0"}}"#), Some(false));
        assert_eq!(turtle_find_charging(r#"{"KVP":{"240":"50"}}"#), None);
    }

    #[test]
    fn p12b_new_parsers_cover_synthetic_frames() {
        // Sony INZONE Mouse-A：65B 带前导 0 的 04 档位回复与 09 充电回复。
        let mut sony = [0u8; 65];
        sony[0] = 0;
        sony[1] = 0xA0;
        sony[2] = 0x04;
        sony[4] = 1;
        sony[5] = 3;
        assert_eq!(sony_mouse_parse(&sony, 0x04), Some(3));
        assert_eq!(sony_mouse_parse(&sony, 0x09), None);
        let mut charge = [0u8; 65];
        charge[1] = 0xA0;
        charge[2] = 0x09;
        charge[4] = 1;
        charge[5] = 1;
        assert_eq!(sony_mouse_parse(&charge, 0x09), Some(1));

        // Corsair Slipstream v2：endpoint 1 电量帧，status 0，u16 千分比 1000 → 100%。
        let mut reply = vec![0u8; 64];
        reply[0] = 1;
        reply[3] = 2;
        reply[4] = 0;
        reply[5] = 0xE8;
        reply[6] = 0x03;
        let (status, data) = sabre_v3_reply(&reply, 1, 2).expect("slipstream reply");
        assert_eq!(status, 0);
        assert_eq!(u16::from(data[0]) | (u16::from(data[1]) << 8), 1000);
        assert!(sabre_v3_reply(&reply, 0, 2).is_none());

        // AJAZZ RAW81：合成请求避开窗口字节；回包按千分比换算电量并识别充电。
        let request = raw81_build_request(0x1234_5678_9ABC_DEF1).expect("RAW81 request");
        assert_eq!(request[0], 0x00);
        assert_eq!(request[1], 0xC6);
        assert!(request.iter().all(|&b| !matches!(b, 0x5A..=0x5C | 0x61)));
        let mut raw81 = [0u8; 33];
        raw81[0] = 0x00;
        raw81[1] = 0x07;
        raw81[2] = 0x13;
        raw81[3] = 0x02;
        raw81[25] = 0x2C;
        raw81[26] = 0x01; // 300‰ → 30%
        raw81[31] = 0x02;
        assert_eq!(parse_raw81_reply(&raw81), Some((30, true)));
        raw81[2] = 0x09;
        assert_eq!(parse_raw81_reply(&raw81), None);
    }

    #[test]
    fn xiberia_k03s_parser_handles_discharge_charging_and_echo() {
        let mut frame = [0u8; 64];
        frame[0] = 0x55;
        frame[1] = 0x65;
        frame[2] = 45;
        frame[3] = 0x02;
        assert_eq!(parse_xiberia_k03s(&frame), (Some(45), false));
        frame[2] = 52;
        frame[3] = 0x00;
        assert_eq!(parse_xiberia_k03s(&frame), (Some(52), true));
        // 回显 55 65 01 00 / 电平 1 状态 00 都拒绝。
        frame[2] = 1;
        assert_eq!(parse_xiberia_k03s(&frame), (None, false));
        // 03 充电、04 满电 100 充电、1A 休眠。
        frame[2] = 52;
        frame[3] = 0x03;
        assert_eq!(parse_xiberia_k03s(&frame), (Some(52), true));
        frame[2] = 100;
        frame[3] = 0x04;
        assert_eq!(parse_xiberia_k03s(&frame), (Some(100), true));
        frame[2] = 52;
        frame[3] = 0x04;
        assert_eq!(parse_xiberia_k03s(&frame), (None, false));
        frame[2] = 52;
        frame[3] = 0x1A;
        assert_eq!(parse_xiberia_k03s(&frame), (None, false));
    }

    #[test]
    fn mchose_old_a7_accepts_new_percent_and_scales_legacy_raw_values() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["mchose-a7-compatible"];
        // 完整 21B 请求帧：report ID 0x11 不取反，后 20 字节 [0x06, 0x00×19] 取反为
        // [0xF9, 0xFF×19]。
        let request = prepare_request_frame(profile, &profile.request.payload, 21).expect("frame");
        assert_eq!(request.len(), 21);
        assert_eq!(&request[..2], &[0x11, 0xF9]);
        assert!(request[2..].iter().all(|byte| *byte == 0xFF));

        // 回包含 report ID 0x11；整帧 ^0xFF 后 [11]=电量、[12]=充电。
        let mut report = [0xFFu8; 21]; // response transform=invert
        report[0] = 0x11;
        report[1] = 0xF9;
        report[11] = !85u8;
        assert_eq!(parse_report(profile, &report, false), (Some(85), false));
        report[12] = !1u8;
        assert_eq!(parse_report(profile, &report, false), (Some(85), true));
        report[12] = 0xFF;
        report[11] = !8u8;
        assert_eq!(parse_report(profile, &report, false), (Some(80), false));
        report[11] = !0u8;
        assert_eq!(parse_report(profile, &report, false), (Some(0), false));
        // 超过 100 的原始值仍应拒绝。
        report[11] = !120u8;
        assert_eq!(parse_report(profile, &report, false), (None, false));
    }

    #[test]
    fn virtual_0x83_family_and_mchose_feature_frames_match_standard_layouts() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let mut standard_83 = vec![0u8, 0x00, 0x00, 0x02, 0x02, 0x00, 0x83];
        standard_83.resize(65, 0);
        for id in [
            "feature-0x83-generic",
            "wlmouse-beast",
            "g-wolves-new",
            "mchose-a5-ax5-legacy",
        ] {
            let profile = &table[id];
            let request = prepare_request_frame(profile, &profile.request.payload, 65)
                .unwrap_or_else(|_| panic!("{id} 请求帧构造失败"));
            assert_eq!(request, standard_83, "{id} 请求帧布局不符");
        }
        let reply_83 = |status: u8, charging: u8, level: u8| -> Vec<u8> {
            let mut frame = vec![0u8; 65];
            frame[1] = status;
            frame[3] = 0x02;
            frame[4] = 0x02;
            frame[6] = 0x83;
            frame[7] = charging;
            frame[8] = level;
            frame
        };
        assert_eq!(
            parse_report(
                &table["feature-0x83-generic"],
                &reply_83(0xA1, 0, 57),
                false
            ),
            (Some(57), false)
        );
        assert_eq!(
            parse_report(
                &table["feature-0x83-generic"],
                &reply_83(0xA2, 1, 66),
                false
            ),
            (Some(66), true)
        );
        for id in ["wlmouse-beast", "g-wolves-new"] {
            let profile = &table[id];
            assert_eq!(
                parse_report(profile, &reply_83(0xA1, 0, 57), false),
                (Some(57), false),
                "{id}"
            );
            assert_eq!(
                parse_report(profile, &reply_83(0xA2, 1, 66), false),
                (Some(66), true),
                "{id}"
            );
            assert_eq!(
                parse_report(profile, &reply_83(0xA4, 0, 57), false),
                (None, false),
                "{id} 状态非 A1/A2 应拒绝"
            );
        }
        let a5 = &table["mchose-a5-ax5-legacy"];
        let mut reply = vec![0u8; 65];
        reply[1] = 0xA1;
        reply[3] = 0x02;
        reply[4] = 0x02;
        reply[6] = 0x83;
        reply[8] = 66;
        assert_eq!(parse_report(a5, &reply, false), (Some(66), false));
        reply[7] = 1;
        assert_eq!(parse_report(a5, &reply, false), (Some(66), true));

        // g-wolves-old 请求不变，回包按含 report ID 布局（[1]=A1 [2]=02 [3]=8F）。
        let old = &table["g-wolves-old"];
        let old_request = prepare_request_frame(old, &old.request.payload, 65).expect("frame");
        assert_eq!(old_request.len(), 65);
        assert_eq!(&old_request[..5], &[0x00, 0x00, 0x02, 0x8F, 0x01]);
        assert!(old_request[5..].iter().all(|byte| *byte == 0));
        let mut reply = vec![0u8; 65];
        reply[1] = 0xA1;
        reply[2] = 0x02;
        reply[3] = 0x8F;
        reply[5] = 1;
        reply[6] = 61;
        assert_eq!(parse_report(old, &reply, false), (Some(61), true));
        reply[5] = 0;
        assert_eq!(parse_report(old, &reply, false), (Some(61), false));
        // 旧的无 report ID 布局（A1 在 [0]）标记不符，应拒绝。
        let mut shifted = vec![0u8; 65];
        shifted[0] = 0xA1;
        shifted[1] = 0x02;
        shifted[2] = 0x8F;
        shifted[6] = 61;
        assert_eq!(parse_report(old, &shifted, false), (None, false));

        // mchose-a7-v2-feature：81B 全反码请求 11 F9 FF×79；应答整包取反后 [11]/[12]。
        let a7v2 = &table["mchose-a7-v2-feature"];
        let request = prepare_request_frame(a7v2, &a7v2.request.payload, 81).expect("frame");
        assert_eq!(request.len(), 81);
        assert_eq!(&request[..2], &[0x11, 0xF9]);
        assert!(request[2..].iter().all(|byte| *byte == 0xFF));
        let mut report = vec![0xFFu8; 81];
        report[0] = 0x11;
        report[1] = 0xF9;
        report[11] = !75u8;
        assert_eq!(parse_report(a7v2, &report, false), (Some(75), false));
        report[12] = !1u8;
        assert_eq!(parse_report(a7v2, &report, false), (Some(75), true));
    }

    #[test]
    fn evision_frames_use_vgn_and_wob_checksums_and_slow_names() {
        let fast = evision_frame(0, true);
        assert_eq!(&fast[..5], &[0x04, 0xE5, 0xFF, 0x1A, 0x00]);
        let slow = evision_frame(6, false);
        assert_eq!(&slow[..5], &[0x04, 0x20, 0x00, 0x1A, 0x06]);
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let evision = &table["evision-keyboard"];
        assert!(evision_needs_slow(evision, "Rainy 75", "320F", "5088"));
        assert!(evision_needs_slow(evision, "Wireless Gaming Keyboard", "320F", "5088"));
        assert!(evision_needs_slow(evision, "Wave75", "320F", "5088"));
        assert!(!evision_needs_slow(evision, "VGN V98 Pro", "320F", "5088"));
        assert!(!evision_needs_slow(evision, "VXE75", "320F", "5088"));
        assert!(!evision_needs_slow(evision, "ATK V75", "320F", "5088"));
    }

    #[test]
    fn rainy75_ferloom_slow_reply_rules_and_window_constants() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["rainy75-keyboard"];
        let frame = evision_slow_frame();
        assert_eq!(&frame[..5], &[0x04, 0x20, 0x00, 0x1A, 0x06]);
        assert_eq!(frame.len(), 64);
        assert!(frame[5..].iter().all(|byte| *byte == 0));
        assert_eq!(EVISION_SLOW_SEQ, 0x0020);
        assert_eq!(EVISION_SLOW_TIMEOUT, std::time::Duration::from_secs(20));
        assert_eq!(
            EVISION_SLOW_RESEND,
            std::time::Duration::from_millis(1500)
        );
        assert_eq!(EVISION_SLOW_IDLE_MS, 500);

        let reply = |level: u8, state: u8| {
            let mut raw = frame.clone();
            raw[8] = level;
            raw[9] = state;
            raw
        };
        // 接收器回显（电量 0、状态 0）丢弃。
        assert_eq!(parse_evision_reply(&frame, EVISION_SLOW_SEQ), None);
        assert_eq!(parse_report(profile, &frame, false), (None, false));
        // 慢路径电量 0 不算有效（#1034），不报 0%。
        assert_eq!(parse_evision_reply(&reply(0, 0), EVISION_SLOW_SEQ), None);
        assert_eq!(
            parse_evision_reply(&reply(0, 1), EVISION_SLOW_SEQ),
            Some(Some((0, true)))
        );
        assert_eq!(parse_report(profile, &reply(0, 1), false), (None, false));
        // 1..=100 接受；状态 0 电池、非 0（1/2）充电。
        assert_eq!(parse_report(profile, &reply(1, 0), false), (Some(1), false));
        assert_eq!(
            parse_report(profile, &reply(77, 1), false),
            (Some(77), true)
        );
        assert_eq!(
            parse_report(profile, &reply(100, 2), false),
            (Some(100), true)
        );
        // 电量越界、状态 >2、错误序列、标记不符均拒绝。
        assert_eq!(
            parse_report(profile, &reply(101, 0), false),
            (None, false)
        );
        assert_eq!(
            parse_evision_reply(&reply(50, 3), EVISION_SLOW_SEQ),
            Some(None)
        );
        assert_eq!(
            parse_report(profile, &reply(50, 3), false),
            (None, false)
        );
        let mut wrong_seq = reply(60, 0);
        wrong_seq[1] = 0x21;
        assert_eq!(parse_evision_reply(&wrong_seq, EVISION_SLOW_SEQ), None);
        assert_eq!(
            parse_report(profile, &wrong_seq, false),
            (None, false)
        );
        let mut bad_marker = reply(60, 0);
        bad_marker[5] = 1;
        assert_eq!(
            parse_evision_reply(&bad_marker, EVISION_SLOW_SEQ),
            None
        );
        assert_eq!(
            parse_report(profile, &bad_marker, false),
            (None, false)
        );
        // 状态字节 [7] 非 0（0xFF 休眠/错误）一律拒绝（LargeAkon 规则）。
        let mut bad_status = reply(60, 0);
        bad_status[7] = 0xFF;
        assert_eq!(
            parse_evision_reply(&bad_status, EVISION_SLOW_SEQ),
            None
        );
        assert_eq!(
            parse_report(profile, &bad_status, false),
            (None, false)
        );
        assert_eq!(parse_rainy75_keyboard(&reply(60, 0)).0, Some(60));
    }

    #[test]
    fn evision_slow_cache_policy_times_and_retry_backoff() {
        let now = std::time::Instant::now();
        let reading = |charging: bool| super::EvisionSlowReading {
            at: now,
            level: 80,
            charging,
        };
        let mut state = EvisionSlowState::default();
        assert!(evision_slow_due(&state, now), "首次立即启动慢读");

        // 成功且未充电：约 10 分钟后才再问。
        state.last = Some(reading(false));
        state.last_attempt = Some(now);
        assert!(!evision_slow_due(
            &state,
            now + EVISION_SLOW_REFRESH - std::time::Duration::from_secs(1)
        ));
        assert!(evision_slow_due(&state, now + EVISION_SLOW_REFRESH));

        // 充电中：2 分钟后重试。
        state.last = Some(reading(true));
        assert!(!evision_slow_due(
            &state,
            now + EVISION_SLOW_CHARGING_RETRY - std::time::Duration::from_secs(1)
        ));
        assert!(evision_slow_due(&state, now + EVISION_SLOW_CHARGING_RETRY));

        // 无应答（failures = 1）：2 分钟后重试。
        state.failures = 1;
        state.last = Some(reading(false));
        assert!(!evision_slow_due(
            &state,
            now + EVISION_SLOW_MISS_RETRY - std::time::Duration::from_secs(1)
        ));
        assert!(evision_slow_due(&state, now + EVISION_SLOW_MISS_RETRY));

        // 连续失败 2 次：拉长到 10 分钟退避，但不永久放弃。
        state.failures = 2;
        assert!(!evision_slow_due(
            &state,
            now + EVISION_SLOW_LONG_MISS_RETRY - std::time::Duration::from_secs(1)
        ));
        assert!(evision_slow_due(&state, now + EVISION_SLOW_LONG_MISS_RETRY));
        let fresh = EvisionSlowState {
            failures: 5,
            last_attempt: Some(now),
            ..Default::default()
        };
        assert!(!evision_slow_due(
            &fresh,
            now + EVISION_SLOW_LONG_MISS_RETRY - std::time::Duration::from_secs(1)
        ));
        assert!(
            evision_slow_due(&fresh, now + EVISION_SLOW_LONG_MISS_RETRY),
            "多次失败只退避，不永久停试"
        );

        // 运行中不重复启动。
        state.running = true;
        assert!(!evision_slow_due(&state, now + EVISION_SLOW_LONG_MISS_RETRY));
        assert!(EVISION_SLOW_KEEP >= std::time::Duration::from_secs(3600));
    }

    #[test]
    fn skn_qmk_via_a4_reply_and_via_protocol_version_parsing() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["skn-qmk-via"];
        let raw_reply = |level: u8, state: u8| {
            let mut raw = vec![0u8; 33];
            raw[1] = 0xA4;
            raw[2] = level;
            raw[3] = 0xE4;
            raw[4] = 0x0C;
            raw[5] = state;
            raw[6] = 2;
            raw[7] = 1;
            raw
        };
        assert_eq!(
            parse_report(profile, &raw_reply(50, 0), false),
            (Some(50), false)
        );
        assert_eq!(
            parse_report(profile, &raw_reply(88, 1), false),
            (Some(88), true)
        );
        assert_eq!(
            parse_report(profile, &raw_reply(100, 2), false),
            (Some(100), false)
        );
        assert_eq!(
            parse_report(profile, &raw_reply(0, 0), false),
            (None, false)
        );
        assert_eq!(
            parse_report(profile, &raw_reply(101, 0), false),
            (None, false)
        );
        let mut unhandled = vec![0u8; 33];
        unhandled[1] = 0xFF;
        unhandled[2] = 0x01;
        assert_eq!(parse_skn_qmk_via(&unhandled), (None, false));
        assert_eq!(
            parse_report(profile, &unhandled, false),
            (None, false)
        );

        assert_eq!(
            parse_via_protocol_version(&[0x00, 0x01, 0x00, 0x0C]),
            Some(0x0C)
        );
        assert_eq!(
            parse_via_protocol_version(&[0x01, 0x00, 0x0C]),
            Some(0x0C)
        );
        assert_eq!(
            parse_via_protocol_version(&[0x00, 0xFF, 0x01, 0x21]),
            None
        );
        assert_eq!(
            parse_via_protocol_version(&[0x00, 0x01, 0x01, 0x0C]),
            None
        );
    }

    #[test]
    fn mchose_4d_mouse_profiles_parse_real_reply_echo_and_unready() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let hex = |text: &str| -> Vec<u8> {
            text.split_whitespace()
                .map(|byte| u8::from_str_radix(byte, 16).unwrap())
                .collect()
        };
        for id in ["mchose-a7-v3", "mchose-v2-protocol"] {
            let profile = &table[id];
            assert_eq!(
                profile.request.payload,
                vec![0x4D, 0x01, 0x01, 0x00, 0x00, 0x09, 0x00, 0x00, 0x08],
                "{id}"
            );
            assert_eq!(profile.request.out_len, Some(64), "{id}");
            assert_eq!(profile.request.in_len, Some(64), "{id}");
            assert!(profile.request.read_matching, "{id}");
            assert_eq!(profile.response.min_length, 21, "{id}");
            assert_eq!(profile.response.level.offset, 20, "{id}");
            assert_eq!(profile.response.level.min, 1, "{id}");
            assert_eq!(profile.response.level.max, 100, "{id}");
            assert_eq!(profile.response.charging.offset, Some(19), "{id}");
            assert!(profile.response.charging.nonzero, "{id}");

            // vigil-watt 真机样本：配对本体 VID 3837、PID 4026、连接 2、未充电、电量 100%。
            let mut sample = hex("4D 01 01 10 00 09 00 00 37 38 26 40 04 00 00 00 00 10 02 00 64 00 08 E4 EF");
            assert_eq!(
                parse_report(profile, &sample, false),
                (Some(100), false),
                "{id}"
            );
            sample[19] = 1;
            assert_eq!(parse_report(profile, &sample, false), (Some(100), true), "{id}");
            sample[19] = 2;
            assert_eq!(parse_report(profile, &sample, false), (Some(100), true), "{id}");
            sample[19] = 0;
            sample[20] = 80;
            assert_eq!(parse_report(profile, &sample, false), (Some(80), false), "{id}");
            // 电量 0 与 >100 拒绝。
            sample[20] = 0;
            assert_eq!(parse_report(profile, &sample, false), (None, false), "{id}");
            sample[20] = 101;
            assert_eq!(parse_report(profile, &sample, false), (None, false), "{id}");
            // byte8 == 0xFF 未就绪跳过。
            sample[20] = 80;
            sample[8] = 0xFF;
            assert_eq!(parse_report(profile, &sample, false), (None, false), "{id}");
            sample[8] = 0x37;
            // 输出报告回显（请求补零 64B，byte20=0）拒绝。
            let mut echo = vec![0u8; 64];
            echo[..9].copy_from_slice(&profile.request.payload);
            assert_eq!(parse_report(profile, &echo, false), (None, false), "{id}");
            // 标记/长度不符拒绝。
            let mut bad_marker = sample.clone();
            bad_marker[4] = 1;
            assert_eq!(parse_report(profile, &bad_marker, false), (None, false), "{id}");
            sample.truncate(20);
            assert_eq!(parse_report(profile, &sample, false), (None, false), "{id}");
        }
    }

    #[test]
    fn hero68_air_frames_checksums_fragments_and_battery_flags() {
        let mut command = hero_command(0x82, 0x01, 6);
        assert_eq!(&command[..7], &[0x09, 0x82, 0x01, 0, 1, 0, 6]);
        let sum: u8 = command[..63]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        assert_eq!(command[63], 255u8.wrapping_sub(sum));
        command[63] = 0;
        let packet = hero_wire_packet(5, 1, &command[..14], 1);
        let (total, index, sync, payload) = hero_parse_fragment(&packet).expect("valid fragment");
        assert_eq!((total, index, sync, payload.len()), (5, 1, 1, 14));
        assert_eq!(&payload[..], &command[..14]);
        let ack = hero_ack_frame(&packet);
        assert_eq!(ack[0], 0x09);
        assert_eq!(ack[4] & 0x7F, 0x00);
        assert_eq!(hero_parse_fragment(&ack).map(|item| item.3.len()), Some(0));
        let mut bad = packet;
        bad[18] ^= 0x01;
        assert!(hero_parse_fragment(&bad).is_none());

        let mut response = [0u8; 63];
        response[0] = 0x87;
        response[1] = 0;
        response[2] = 0;
        response[3] = 1;
        response[4] = 0;
        response[5] = 2;
        response[6] = 74;
        response[7] = 0x10;
        let current: u8 = response[..62]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        response[62] = 0xFFu8.wrapping_sub(current.wrapping_add(0x09));
        assert_eq!(hero_battery_from_packet(&response), Some((74, true)));
        response[7] = 0x01;
        let current: u8 = response[..62]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        response[62] = 0xFFu8.wrapping_sub(current.wrapping_add(0x09));
        assert_eq!(hero_battery_from_packet(&response), Some((100, false)));
        response[62] ^= 0xFF;
        assert!(hero_battery_from_packet(&response).is_none());
    }

    #[test]
    fn razer_txid_variant_recomputes_checksum_and_retries_alternate_ids() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["razer-90b-feature"];
        let variant = super::razer_txid_variant(profile, 0x3F).expect("steps present");
        let steps = variant.request.steps.as_ref().unwrap();
        for step in steps
            .iter()
            .filter(|step| matches!(step.action, profiles::StepAction::SetFeature))
        {
            assert_eq!(step.payload.len(), 91);
            // 91B 标准布局：[0]=report ID 0、[1]=status 0、[2]=txid、[6]=data-size 2、
            // [7]=class 7、[8]=0x80/0x84、[89]=CRC=XOR([3..89])。
            assert_eq!(step.payload[0], 0x00);
            assert_eq!(step.payload[1], 0x00);
            assert_eq!(step.payload[2], 0x3F);
            assert_eq!(step.payload[6], 0x02);
            assert_eq!(step.payload[7], 0x07);
            assert!(matches!(step.payload[8], 0x80 | 0x84));
            let xor = step.payload[3..89].iter().fold(0u8, |a, b| a ^ b);
            assert_eq!(step.payload[89], xor);
        }
    }

    #[test]
    fn multi_step_write_frames_pad_to_report_length_but_keep_feature_length() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let pelta = &table["asus-rog-pelta"];
        let iface = virtual_interface("0B05", "1AFA", "", 0xFF00, 0x0001, 64, 64);
        let steps = pelta.request.steps.as_ref().unwrap();
        let first = step_write_frame(pelta, &iface, &steps[0]);
        assert_eq!(first.len(), 64);
        assert_eq!(&first[..3], &[0xCC, 0x12, 0x07]);
        assert!(first[3..].iter().all(|byte| *byte == 0));
        let fallback = step_write_frame(pelta, &iface, &steps[2]);
        assert_eq!(fallback.len(), 64);
        assert_eq!(&fallback[..3], &[0xCC, 0x12, 0x09]);
        let charging = step_write_frame(pelta, &iface, &steps[4]);
        assert_eq!(charging.len(), 64);
        assert_eq!(&charging[..3], &[0xCC, 0x12, 0x08]);

        // 其他多步 write_read 协议同样按声明/caps 长度补零。
        let razer = &table["razer-headset-64b"];
        let razer_iface = virtual_interface("1532", "0555", "", 0xFF00, 1, 64, 64);
        let frame = step_write_frame(
            razer,
            &razer_iface,
            &razer.request.steps.as_ref().unwrap()[0],
        );
        assert_eq!(frame.len(), 64);
        assert_eq!(
            &frame[..11],
            &[0x02, 0x80, 0x08, 0, 0, 0x50, 0x41, 0x08, 0, 0x03, 0x20]
        );
        assert!(frame[11..].iter().all(|byte| *byte == 0));

        // feature_write_read 的 feature 步骤保持原长度不补零。
        let langtu = &table["langtu-m8led"];
        let feature_iface = virtual_interface("B6A4", "40C1", "", 0xFF01, 1, 41, 41);
        let steps = langtu.request.steps.as_ref().unwrap();
        assert_eq!(
            step_write_frame(langtu, &feature_iface, &steps[1]),
            vec![0x06, 0x00, 0x00, 0x81, 0x00, 0x00]
        );
        assert_eq!(step_write_frame(langtu, &feature_iface, &steps[0]), vec![0x06]);
    }

    fn pelta_frame(command: u8, byte5: u8, byte6: u8) -> Vec<u8> {
        let mut frame = vec![0u8; 64];
        frame[..5].copy_from_slice(&[0xCC, 0x12, command, 0, 0]);
        frame[5] = byte5;
        frame[6] = byte6;
        frame
    }

    #[test]
    fn rog_pelta_reply_decoding_skips_events_and_handles_nak_fallback_and_optional_charging() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let pelta = &table["asus-rog-pelta"];

        let level = pelta_frame(0x07, 10, 64);
        let charge = pelta_frame(0x08, 1, 0);
        assert_eq!(
            decode_pelta_reply(&level, 0x07),
            PeltaReply::Data(&level[5..])
        );
        assert_eq!(
            decode_pelta_reply(&pelta_frame(0x0E, 0, 0), 0x07),
            PeltaReply::Ignore,
            "wake/sleep push event skipped"
        );
        assert_eq!(
            decode_pelta_reply(&pelta_frame(0x09, 64, 0), 0x07),
            PeltaReply::Ignore,
            "level push event skipped for 07 query"
        );
        let mut nak_head = pelta_frame(0x07, 0, 0);
        nak_head[1] = 0xFF;
        nak_head[2] = 0xAA;
        assert_eq!(decode_pelta_reply(&nak_head, 0x07), PeltaReply::Asleep);
        assert!(is_pelta_nak(&nak_head));
        let mut nak_tail = pelta_frame(0x07, 0xFF, 0xAA);
        assert_eq!(decode_pelta_reply(&nak_tail, 0x07), PeltaReply::Asleep);
        assert!(is_pelta_nak(&nak_tail));
        nak_tail[5] = 0;
        assert!(!is_pelta_nak(&nak_tail));
        assert!(!is_pelta_nak(&level));

        // 07 正常 + 08 充电。
        assert_eq!(
            parse_frames(pelta, &[level.clone(), Vec::new(), charge], false),
            (Some(64), true)
        );
        // 08 缺失/空占位：保留已读电量，充电未知按未充电。
        assert_eq!(
            parse_frames(pelta, &[level.clone(), Vec::new(), Vec::new()], false),
            (Some(64), false)
        );
        assert_eq!(
            parse_frames(pelta, &[level.clone(), Vec::new()], false),
            (Some(64), false)
        );
        // 07 读不到（空占位）：回退 09 的 byte5。
        let fallback = pelta_frame(0x09, 55, 0);
        assert_eq!(
            parse_frames(pelta, &[Vec::new(), fallback.clone(), pelta_frame(0x08, 1, 0)], false),
            (Some(55), true)
        );
        assert_eq!(
            parse_frames(pelta, &[Vec::new(), fallback, Vec::new()], false),
            (Some(55), false)
        );
        // 07 与 09 都无有效数据：无电量，调用方沿现有路径判休眠。
        assert_eq!(
            parse_frames(pelta, &[Vec::new(), Vec::new(), Vec::new()], false),
            (None, false)
        );
        // 0xFE 不是电量。
        assert_eq!(
            parse_frames(
                pelta,
                &[pelta_frame(0x07, 0, 0xFE), Vec::new(), Vec::new()],
                false
            ),
            (None, false)
        );
        // 07 正常时不采用 09 回包覆盖。
        assert_eq!(
            parse_frames(
                pelta,
                &[level, pelta_frame(0x09, 12, 0), Vec::new()],
                false
            ),
            (Some(64), false)
        );
    }

    #[test]
    fn hidpp_error_frames_match_the_request_and_fail_fast() {
        let request = [0x11u8, 0x01, 0x0A, 0x1E, 0x00, 0x00];
        assert!(hidpp_response_matches(
            &request,
            &[0x11, 0x01, 0x0A, 0x1E, 55, 4, 0]
        ));
        // 别的软件/别的特性应答不匹配。
        assert!(!hidpp_response_matches(
            &request,
            &[0x11, 0x01, 0x0B, 0x1E, 55, 4, 0]
        ));
        assert!(!hidpp_response_matches(
            &request,
            &[0x11, 0x02, 0x0A, 0x1E, 55, 4, 0]
        ));
        // 标准 2.0 错误帧：0xFF + 请求特性索引/功能号。
        for marker in [0xFFu8, 0x8F] {
            assert!(hidpp_response_matches(
                &request,
                &[0x11, 0x01, marker, 0x0A, 0x1E, 0x02]
            ));
            assert!(!hidpp_response_matches(
                &request,
                &[0x11, 0x01, marker, 0x0B, 0x1E, 0x02]
            ));
            assert!(!hidpp_response_matches(
                &request,
                &[0x11, 0x01, marker, 0x0A, 0x1F, 0x02]
            ));
        }
        assert!(!hidpp_response_matches(&request, &[0x11, 0x01, 0xFF]));
    }

    #[test]
    fn auxiliary_charging_frame_uses_its_own_offset_and_values() {
        let rule = ChargingRule {
            offset: Some(5),
            nonzero: false,
            when_charging: Some(1),
            when_charging_any: Vec::new(),
            mask: None,
            anchor: None,
            frame: Some(1),
        };
        assert!(charging_from_frame(
            &rule,
            &[0, 0, 0, 0, 0, 1],
            ByteTransform::None,
            false
        ));
        assert!(!charging_from_frame(
            &rule,
            &[0, 0, 0, 0, 0, 0],
            ByteTransform::None,
            false
        ));
        // 帧太短：充电未知，按未充电返回，不能误判为充电。
        assert!(!charging_from_frame(&rule, &[0, 1], ByteTransform::None, false));
    }

    fn virtual_interface(
        vid: &str,
        pid: &str,
        product: &str,
        usage_page: u16,
        usage: u16,
        in_len: u16,
        out_len: u16,
    ) -> Interface {
        Interface {
            dev: HidDevice {
                path: format!("\\\\?\\hid#vid_{vid}&pid_{pid}#virtual"),
                vid: vid.to_string(),
                pid: pid.to_string(),
                usage_page,
                usage,
                feat_len: 0,
                product: product.to_string(),
                manufacturer: String::new(),
                is_bluetooth: false,
                interface_no: None,
                collection_no: None,
                instance: String::new(),
            },
            in_len,
            out_len,
            feat_len: 0,
        }
    }

    #[test]
    fn virtual_hero68_air_keyboard_completes_fragmented_identity_and_battery() {
        // 主机侧：64B 身份命令按 hero_exchange 的规则拆成 14B 分片，设备侧逐片校验重组。
        let command = hero_command(0x82, 0x01, 6);
        let total = command.len().div_ceil(14) as u8;
        let mut device_seen = Vec::new();
        for (index, chunk) in command.chunks(14).enumerate() {
            let sync = ((index as u8) + 1) & 7;
            let wire = hero_wire_packet(total, (index + 1) as u8, chunk, sync);
            let (frag_total, current, frag_sync, payload) =
                hero_parse_fragment(&wire).expect("device accepts fragment");
            assert_eq!(
                (frag_total, current, frag_sync),
                (total, (index + 1) as u8, sync)
            );
            device_seen.extend_from_slice(&payload);
        }
        assert_eq!(device_seen, command);

        // 设备侧：63B 身份应答（82 01，签名 12 00 00 00 00 0A）同样分片回传，主机逐片 ACK 重组。
        let mut identity = [0u8; 63];
        identity[..6].copy_from_slice(&[0x82, 1, 0, 1, 0, 6]);
        identity[6..12].copy_from_slice(&[0x12, 0, 0, 0, 0, 0x0A]);
        let sum: u8 = identity[..62]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        identity[62] = 0xFFu8.wrapping_sub(sum.wrapping_add(0x09));
        let mut host_seen = Vec::new();
        for (index, chunk) in identity.chunks(14).enumerate() {
            let wire = hero_wire_packet(5, (index + 1) as u8, chunk, ((index as u8) + 1) & 7);
            let (frag_total, current, _, payload) =
                hero_parse_fragment(&wire).expect("host accepts fragment");
            assert_eq!((frag_total, current), (5, (index + 1) as u8));
            let ack = hero_ack_frame(&wire);
            assert_eq!(hero_parse_fragment(&ack).map(|frag| frag.3.len()), Some(0));
            host_seen.extend_from_slice(&payload);
        }
        assert_eq!(host_seen, identity);
        assert!(hero_response_matches(&host_seen, 0x82, 1, 6));
        assert_eq!(&host_seen[6..12], &[0x12, 0, 0, 0, 0, 0x0A]);
        assert!(hero_identity_ok(&host_seen));
        // 同 PID 的前行者 EWEADN X98 Pro 用 UUID 14 00 00 00 00 03，也按合法身份放行；
        // 其他共享 372E:106C 的 UUID 继续拒绝。
        let mut x98 = host_seen.clone();
        x98[6..12].copy_from_slice(&[0x14, 0, 0, 0, 0, 0x03]);
        let sum: u8 = x98[..62]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        x98[62] = 0xFFu8.wrapping_sub(sum.wrapping_add(0x09));
        assert!(hero_identity_ok(&x98));
        x98[6] = 0x15;
        let sum: u8 = x98[..62]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        x98[62] = 0xFFu8.wrapping_sub(sum.wrapping_add(0x09));
        assert!(!hero_identity_ok(&x98));

        // 电量应答 87 00：68% 充电中；满充标志位强制 100。
        let mut battery = [0u8; 63];
        battery[..6].copy_from_slice(&[0x87, 0, 0, 1, 0, 2]);
        battery[6] = 68;
        battery[7] = 0x10;
        let sum: u8 = battery[..62]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        battery[62] = 0xFFu8.wrapping_sub(sum.wrapping_add(0x09));
        assert_eq!(hero_battery_from_packet(&battery), Some((68, true)));
        battery[7] = 0x01;
        let sum: u8 = battery[..62]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        battery[62] = 0xFFu8.wrapping_sub(sum.wrapping_add(0x09));
        assert_eq!(hero_battery_from_packet(&battery), Some((100, false)));

        // 校验和被破坏的分片必须丢弃。
        let mut bad = hero_wire_packet(5, 1, &identity[..14], 1);
        bad[18] ^= 0x55;
        assert!(hero_parse_fragment(&bad).is_none());
    }

    #[test]
    fn virtual_razer_viper_v2_pro_feature_frames_and_txid_retries() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["razer-90b-feature"];
        // 请求帧完整布局：91B 含 report ID 0x00，[2]=txid、[6]=02、[7]=07、[8]=80/84、
        // [89]=CRC=XOR([3..89])、[90]=reserved，其余全 0。
        let steps = profile.request.steps.as_ref().unwrap();
        let set_steps: Vec<_> = steps
            .iter()
            .filter(|step| matches!(step.action, profiles::StepAction::SetFeature))
            .collect();
        assert_eq!(set_steps.len(), 2);
        for (step, (command, crc)) in set_steps
            .iter()
            .zip([(0x80u8, 0x85u8), (0x84, 0x81)])
        {
            let mut expected = vec![0u8; 91];
            expected[2] = 0x1F;
            expected[6] = 0x02;
            expected[7] = 0x07;
            expected[8] = command;
            expected[89] = crc;
            assert_eq!(step.payload, expected, "命令 0x{command:02X} 请求帧布局不符");
        }
        // 重试序列 1F→3F→9F→FF：每个变体只改 [2] 并重算 [89]=XOR([3..89])，原 profile 不被改动。
        for txid in [0x3Fu8, 0x9F, 0xFF] {
            let variant = super::razer_txid_variant(profile, txid).expect("steps present");
            for step in variant
                .request
                .steps
                .as_ref()
                .unwrap()
                .iter()
                .filter(|step| matches!(step.action, profiles::StepAction::SetFeature))
            {
                assert_eq!(step.payload[0], 0x00);
                assert_eq!(step.payload[1], 0x00);
                assert_eq!(step.payload[2], txid);
                assert_eq!(step.payload[6], 0x02);
                assert_eq!(step.payload[7], 0x07);
                assert!(matches!(step.payload[8], 0x80 | 0x84));
                assert_eq!(
                    step.payload[89],
                    step.payload[3..89].iter().fold(0u8, |a, b| a ^ b)
                );
            }
        }
        assert_eq!(profile.request.steps.as_ref().unwrap()[0].payload[2], 0x1F);

        // 虚拟鼠标：两帧 91B get_feature 应答，帧0 电量 204/255≈80%，帧1 充电位=1。
        let mut level_frame = vec![0u8; 91];
        level_frame[1] = 2;
        level_frame[7] = 7;
        level_frame[8] = 0x80;
        level_frame[10] = 204;
        let mut charge_frame = vec![0u8; 91];
        charge_frame[1] = 2;
        charge_frame[7] = 7;
        charge_frame[8] = 0x84;
        charge_frame[10] = 1;
        assert_eq!(
            parse_frames(profile, &[level_frame.clone(), charge_frame.clone()], false),
            (Some(80), true)
        );
        charge_frame[10] = 0;
        assert_eq!(
            parse_frames(profile, &[level_frame.clone(), charge_frame.clone()], false),
            (Some(80), false)
        );
        // 缺充电帧：电量可读，充电按 false。
        assert_eq!(
            parse_frames(profile, &[level_frame.clone()], false),
            (Some(80), false)
        );
        // 标记不符（回显或错误命令的应答）不能出电量。
        level_frame[8] = 0x81;
        assert_eq!(
            parse_frames(profile, &[level_frame, charge_frame], false).0,
            None
        );
        // 真机日志里的拒绝回包（status=0x05 NOT_SUPPORTED，其余保留旧偏移字节）不能出电量。
        let mut rejected = vec![0u8; 91];
        rejected[1] = 0x05;
        rejected[5] = 0x02;
        rejected[6] = 0x07;
        rejected[7] = 0x80;
        rejected[88] = 0x85;
        assert_eq!(
            parse_frames(profile, &[rejected.clone(), rejected], false),
            (None, false)
        );
    }

    #[test]
    fn virtual_mchose_41e4_receiver_and_evision_keyboard_reports() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // 41E4:2001 接收器：20B 应答，[4]=2 有效、[5] 电量、[6]=16 充电。
        let ff04 = &table["mchose-kb-ff04"];
        let fix = |report: &mut [u8; 20]| {
            report[19] = 0;
            report[19] = report[..19]
                .iter()
                .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        };
        let mut report = [0u8; 20];
        report[0] = 0x13;
        report[1] = 0x4A;
        report[2] = 1;
        report[4] = 2;
        report[5] = 76;
        report[6] = 16;
        fix(&mut report);
        assert_eq!(parse_report(ff04, &report, false), (Some(76), true));
        // 高半字节 1（0x11..0x1F）都算充电，不仅 0x10。
        report[6] = 0x1F;
        fix(&mut report);
        assert_eq!(parse_report(ff04, &report, false), (Some(76), true));
        report[6] = 0;
        fix(&mut report);
        assert_eq!(parse_report(ff04, &report, false), (Some(76), false));
        // 坏校验和/回显/字段不符拒绝。
        report[19] ^= 1;
        assert_eq!(parse_report(ff04, &report, false), (None, false));
        fix(&mut report);
        report[4] = 0;
        fix(&mut report);
        assert_eq!(parse_report(ff04, &report, false), (None, false));
        report[4] = 2;
        fix(&mut report);
        report[3] = 1;
        fix(&mut report);
        assert_eq!(parse_report(ff04, &report, false), (None, false));
        report[3] = 0;
        report[4] = 1;
        fix(&mut report);
        assert_eq!(parse_report(ff04, &report, false), (None, false));

        // Evision 64B 应答：[7]=0 有效 / 0xFF 休眠，[8] 电量 1..100，[9] 充电。
        let evision = &table["evision-keyboard"];
        let mut report = [0u8; 64];
        report[7] = 0;
        report[8] = 66;
        report[9] = 1;
        assert_eq!(parse_report(evision, &report, false), (Some(66), true));
        report[7] = 0xFF;
        assert_eq!(parse_report(evision, &report, false), (None, false));
        report[7] = 0;
        report[8] = 0;
        assert_eq!(parse_report(evision, &report, false), (None, false));
        report[8] = 101;
        assert_eq!(parse_report(evision, &report, false), (None, false));
    }

    #[test]
    fn virtual_community11_json_device_reports() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");

        // SCYROX V12M Ultra（395A:000A）：64B，08 0E 头，[4] 电量、[5]==1 充电。
        let ultra = &table["scyrox-v12m-ultra"];
        let mut report = vec![0u8; 64];
        report[0] = 0x08;
        report[1] = 0x0E;
        report[4] = 85;
        report[5] = 1;
        assert_eq!(parse_report(ultra, &report, false), (Some(85), true));
        report[5] = 0;
        assert_eq!(parse_report(ultra, &report, false), (Some(85), false));
        report[4] = 101;
        assert_eq!(parse_report(ultra, &report, false).0, None);
        report[4] = 85;
        report[1] = 0x2A; // 休眠应答被 markers 过滤
        assert_eq!(parse_report(ultra, &report, false).0, None);
        assert_eq!(parse_report(ultra, &report[..63], false).0, None);

        // Press Play ICARUS V2（7768:6434）：06 05 26 头，[13] 电量，无充电位。
        let icarus = &table["pressplay-icarus"];
        let mut report = vec![0u8; 64];
        report[0] = 0x06;
        report[1] = 0x05;
        report[2] = 0x26;
        report[13] = 62;
        assert_eq!(parse_report(icarus, &report, false), (Some(62), false));
        report[13] = 101;
        assert_eq!(parse_report(icarus, &report, false).0, None);
        report[13] = 62;
        report[2] = 0;
        assert_eq!(parse_report(icarus, &report, false).0, None);

        // Sinowealth 258A:002F：05 90 11 头，[3] 电量；链路应答 05 80 不算电量。
        let sino = &table["sinowealth-258a-002f"];
        let mut report = [0u8; 8];
        report[0] = 0x05;
        report[1] = 0x90;
        report[2] = 0x11;
        report[3] = 47;
        assert_eq!(parse_report(sino, &report, false), (Some(47), false));
        report[3] = 101;
        assert_eq!(parse_report(sino, &report, false).0, None);
        report[1] = 0x80;
        report[2] = 0x01;
        report[3] = 47;
        assert_eq!(parse_report(sino, &report, false).0, None);

        // VGN 周听 Pro（372E:10BB）：55 65 <level>；请求回声与 0% 拒绝。
        let zhou = &table["vgn-zhouting-pro"];
        let mut report = vec![0u8; 16];
        report[0] = 0x55;
        report[1] = 0x65;
        report[2] = 73;
        assert_eq!(parse_report(zhou, &report, false), (Some(73), false));
        report[2] = 0;
        assert_eq!(parse_report(zhou, &report, false).0, None);
        report[2] = 101;
        assert_eq!(parse_report(zhou, &report, false).0, None);
        report[2] = 0x01; // 55 65 01 00… = 请求回声
        assert_eq!(parse_report(zhou, &report, false).0, None);
        // 无编号回包 65 <level> 也接受。
        let mut bare = vec![0u8; 8];
        bare[0] = 0x65;
        bare[1] = 64;
        assert_eq!(parse_report(zhou, &bare, false), (Some(64), false));
        bare[1] = 0x01; // 无编号回显
        assert_eq!(parse_report(zhou, &bare, false).0, None);

        // SKN 青龙 4.0（362D:D028）：B4 06 头，[20] 低 7 位电量、bit7 充电；B6 E2 状态帧。
        let skn = &table["skn-qinglong"];
        let mut report = vec![0u8; 64];
        report[0] = 0xB4;
        report[1] = 0x06;
        report[20] = 90;
        assert_eq!(parse_report(skn, &report, false), (Some(90), false));
        report[20] = 0x80 | 55;
        assert_eq!(parse_report(skn, &report, false), (Some(55), true));
        report[20] = 0x80; // 电量 0 无效
        assert_eq!(parse_report(skn, &report, false).0, None);
        report[20] = 90;
        report[0] = 0xB3; // 请求回声头
        assert_eq!(parse_report(skn, &report, false).0, None);
        let mut status = vec![0u8; 64];
        status[0] = 0xB6;
        status[1] = 0xE2;
        status[3] = 1;
        status[4] = 1;
        status[5] = 77;
        assert_eq!(parse_report(skn, &status, false), (Some(77), true));
        status[3] = 0; // 休眠
        assert_eq!(parse_report(skn, &status, false).0, None);

        // Bytech / 凌豹 K98 Pro 20B（258A:0150 等）：[1..4]=4A 01 00、[4]=数据长度，
        // [5] 电量、[6] 高四位==1 充电（低四位 1 = 满电不算充电）、[19] 校验和。
        let bytech = &table["bytech-20b-keyboard"];
        let mut report = [0u8; 20];
        report[0] = 0x13;
        report[1] = 0x4A;
        report[2] = 0x01;
        report[4] = 0x02;
        report[5] = 88;
        report[6] = 0x10;
        let sum = report[..19]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        report[19] = sum;
        assert_eq!(parse_report(bytech, &report, false), (Some(88), true));
        report[6] = 0x01;
        report[19] = report[..19]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        assert_eq!(parse_report(bytech, &report, false), (Some(88), false));
        report[19] ^= 1; // 校验和坏
        assert_eq!(parse_report(bytech, &report, false).0, None);
        report[19] = report[..19]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        report[4] = 0; // 数据长度 0 拒绝
        assert_eq!(parse_report(bytech, &report, false).0, None);
        report[4] = 0x02;
        report[5] = 0;
        assert_eq!(parse_report(bytech, &report, false).0, None);
        report[5] = 101;
        assert_eq!(parse_report(bytech, &report, false).0, None);
        report[5] = 88;
        report[2] = 0;
        assert_eq!(parse_report(bytech, &report, false).0, None);
    }

    #[test]
    fn virtual_interfaces_pass_protocol_gates() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let v9 = &table["mchose-v9-headset"];
        // 291D:385D 共享接收器：只放行 V9 PRO / G9 PRO 产品串，且必须 64B 双向。
        assert!(profile_interface_ok(
            v9,
            &virtual_interface("291D", "385D", "MCHOSE V9 PRO", 0xFF00, 1, 64, 64)
        ));
        assert!(profile_interface_ok(
            v9,
            &virtual_interface("291D", "385D", "MCHOSE G9 PRO", 0xFF00, 1, 64, 64)
        ));
        assert!(!profile_interface_ok(
            v9,
            &virtual_interface("291D", "385D", "MCHOSE S9 PRO", 0xFF00, 1, 64, 64)
        ));
        assert!(!profile_interface_ok(
            v9,
            &virtual_interface("291D", "385D", "MCHOSE V9 PRO", 0xFF00, 1, 32, 64)
        ));
        assert!(profile_interface_ok(
            v9,
            &virtual_interface("291D", "9999", "", 0xFF00, 1, 64, 64)
        ));

        // 41E4 键盘接收器：FF04/FF02 的 0002 集合、双向 20B 才放行。
        let ff04 = &table["mchose-kb-ff04"];
        assert!(profile_interface_ok(
            ff04,
            &virtual_interface("41E4", "2001", "", 0xFF04, 0x0002, 20, 20)
        ));
        assert!(profile_interface_ok(
            ff04,
            &virtual_interface("41E4", "2001", "", 0xFF02, 0x0002, 20, 20)
        ));
        assert!(!profile_interface_ok(
            ff04,
            &virtual_interface("41E4", "2001", "", 0xFF04, 0x0001, 20, 20)
        ));
        assert!(!profile_interface_ok(
            ff04,
            &virtual_interface("41E4", "2001", "", 0xFF04, 0x0002, 64, 64)
        ));

        // XIBERIA K03S：产品串必须精确匹配。
        let k03s = &table["xiberia-k03s"];
        assert!(profile_interface_ok(
            k03s,
            &virtual_interface("1234", "5678", "XIBERIA K03S Wireless 7.1", 0xFF00, 1, 64, 64)
        ));
        assert!(!profile_interface_ok(
            k03s,
            &virtual_interface("1234", "5678", "Some Other Headset", 0xFF00, 1, 64, 64)
        ));

        // HERO 68 Air：只认 20B 双向集合。
        let hero = &table["aula-hero68-air"];
        assert!(profile_interface_ok(
            hero,
            &virtual_interface("3554", "FA09", "", 0xFF00, 1, 20, 20)
        ));
        assert!(!profile_interface_ok(
            hero,
            &virtual_interface("3554", "FA09", "", 0xFF00, 1, 64, 64)
        ));

        // 只有会读产品串的协议才在枚举时读取字符串。
        for id in [
            "mchose-v9-headset",
            "xiberia-k03s",
            "nuphy-io",
            "io-graphite-2-pro",
        ] {
            assert!(profile_needs_product_strings(&table[id]), "{id}");
        }
        assert!(!profile_needs_product_strings(&table["vxe-v3-nk"]));
        assert!(!profile_needs_product_strings(&table["mchose-kb-ff04"]));

        // IO Graphite 2 Pro：4C4A:4155 多品牌共用，必须 64B Feature 且产品串含 graphite 2 pro。
        let graphite = &table["io-graphite-2-pro"];
        let mut graphite_iface = virtual_interface(
            "4C4A", "4155", "Graphite 2 Pro Wireless", 0xFF22, 0x0001, 0, 0,
        );
        graphite_iface.feat_len = 64;
        assert!(profile_interface_ok(graphite, &graphite_iface));
        graphite_iface.dev.product = "AULA-G7Pro".to_string();
        assert!(!profile_interface_ok(graphite, &graphite_iface));
        graphite_iface.dev.product = "Graphite 2 Pro Wireless".to_string();
        graphite_iface.feat_len = 63;
        assert!(!profile_interface_ok(graphite, &graphite_iface));

        // VXE V3 NK / 艾泰克 ATK 烈空 U2：只认 17/17 集合，拒绝 20/20 COL04。
        let v3nk = &table["vxe-v3-nk"];
        assert!(profile_interface_ok(
            v3nk,
            &virtual_interface("373B", "10C9", "", 0xFF02, 0x0002, 17, 17)
        ));
        assert!(!profile_interface_ok(
            v3nk,
            &virtual_interface("373B", "10C9", "", 0xFF02, 0x0002, 20, 20)
        ));
    }

    // ---- 阶段 3 新协议（纯解析 / 帧构造）----

    fn nuphy_reply(head: &[u8], value: u8, key: u8) -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[..head.len()].copy_from_slice(head);
        r[2] = key;
        r[8] = value ^ key;
        r[3] = r[4..].iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        r
    }

    #[test]
    fn nuphy_io_frames_and_replies() {
        let mode = nuphy_mode_request();
        assert_eq!(&mode[..3], &[0x00, 0x55, 0x04]);
        assert_eq!((mode[4], mode[5]), (0x10, 0x10));
        assert_eq!(mode.len(), 65);
        let func = nuphy_func_request(0x20);
        assert_eq!(&func[..8], &[0x00, 0x55, 0x05, 0x00, 0x21, 0x01, 0x20, 0x00]);
        assert_eq!(nuphy_func_request(0x160)[4], 1u8.wrapping_add(0x60).wrapping_add(1));

        // GetMode 回包：key XOR 模式，key 非零时校验和必须对。
        let mut mode_reply = vec![0u8; 64];
        mode_reply[..7].copy_from_slice(&[0xAA, 0x04, 0x5A, 0, 0, 0, 0]);
        mode_reply[8] = 3 ^ 0x5A;
        mode_reply[3] = mode_reply[4..].iter().fold(0u8, |a, b| a.wrapping_add(*b));
        assert_eq!(parse_nuphy_mode(&mode_reply), Some(3));
        mode_reply[3] ^= 1;
        assert_eq!(parse_nuphy_mode(&mode_reply), None);
        // key == 0 时允许校验字节为 0，模式超 7 拒绝。
        let zero_key = nuphy_reply(&[0xAA, 0x04, 0, 0, 0, 0, 0, 0], 2, 0);
        assert_eq!(parse_nuphy_mode(&zero_key), Some(2));
        let too_high = nuphy_reply(&[0xAA, 0x04, 0, 0, 0, 0, 0, 0], 8, 0);
        assert_eq!(parse_nuphy_mode(&too_high), None);

        // GetFunc 回包：key XOR 值，bit7 充电。
        let ok = nuphy_reply(&[0xAA, 0x05, 0, 0, 0x01, 0x20, 0, 0], 0x80 | 65, 0x11);
        let mut patched = ok.clone();
        patched[5] = 0x20;
        assert_eq!(parse_nuphy_battery(&patched, 0x20), Some((65, true)));
        assert_eq!(parse_nuphy_battery(&patched, 0x60), None);
        let mut bad = patched.clone();
        bad[3] ^= 1;
        assert_eq!(parse_nuphy_battery(&bad, 0x20), None);
        let zero = nuphy_reply(&[0xAA, 0x05, 0, 0, 0x01, 0x20, 0, 0], 0, 0);
        assert_eq!(parse_nuphy_battery(&zero, 0x20), None);
        // 带前导 0 报告 ID 的 65 字节缓冲。
        let mut prefixed = vec![0u8]; prefixed.extend_from_slice(&patched);
        assert_eq!(parse_nuphy_battery(&prefixed, 0x20), Some((65, true)));
    }

    #[test]
    fn nuphy_u1_dongle_refusal_frames_are_recognized() {
        let mode_request = nuphy_mode_request();
        let func_request = nuphy_func_request(0x20);
        // 2026-12-25 Air65 V3 全量日志：AA <cmd> FF + 回显请求字节 3-7，无数据。
        let mut mode_reply = vec![0x00, 0xAA, 0x04, 0xFF, 0x10, 0x10];
        mode_reply.resize(65, 0);
        let mut func_reply = vec![0x00, 0xAA, 0x05, 0xFF, 0x21, 0x01, 0x20];
        func_reply.resize(65, 0);
        assert!(nuphy_refused(&mode_reply, &mode_request, 0x04, "2620"));
        assert!(nuphy_refused(&func_reply, &func_request, 0x05, "2620"));
        assert!(!nuphy_refused(&mode_reply, &mode_request, 0x04, "8F01"));
        // 合法 key=0xFF 的 GetFunc 回包不能被当成拒绝。
        let ok = nuphy_reply(&[0xAA, 0x05, 0, 0, 0x01, 0x20, 0, 0], 0x80 | 65, 0xFF);
        assert_eq!(parse_nuphy_battery(&ok, 0x20), Some((65, true)));
        assert!(!nuphy_refused(&ok, &func_request, 0x05, "2620"));
    }

    #[test]
    fn finalmouse_status_burst_and_curve() {
        assert_eq!(finalmouse_frame(0x04, 21), [0x04, 2, 0x95, 0]);
        let mut st = FinalmouseStatus::default();
        finalmouse_decode(&[0x05, 4, 5, 2, 0xA8, 0x0F], 0x05, &mut st);
        assert_eq!(st.mv, 4008);
        finalmouse_decode(&[0x05, 3, 37, 1, 1], 0x05, &mut st);
        finalmouse_decode(&[0x05, 5, 38, 3, 64, 0xA8, 0x0F], 0x05, &mut st);
        assert_eq!((st.level, st.charging), (Some(64), Some(true)));
        finalmouse_decode(&[0x02, 3, 36, 1, 0], 0x05, &mut st); // 另一个 report id
        assert_eq!(st.link, None);
        finalmouse_decode(&[0x05, 3, 36, 1, 0], 0x05, &mut st);
        assert_eq!(st.link, Some(false));
        assert_eq!(finalmouse_percent(3880), 50);
        assert_eq!(finalmouse_percent(4380), 100);
        assert_eq!(finalmouse_percent(3000), 0);
        assert_eq!(finalmouse_percent(3620), 5);
    }

    #[test]
    fn keychron_qmk_slots_and_keyboard() {
        let mut slots = vec![0u8; 32];
        slots[..2].copy_from_slice(&[0xB2, 0x02]);
        slots[2..7].copy_from_slice(&[0x34, 0x34, 0x50, 0x0A, 0x00]); // 已配对未连接
        slots[7..12].copy_from_slice(&[0x34, 0x34, 0x51, 0x0A, 0x01]);
        assert_eq!(keychron_parse_slots(&slots), Some(0x0A51));
        slots[11] = 0;
        assert_eq!(keychron_parse_slots(&slots), None);
        // Lemokey 362D 也接受，其它厂商拒绝。
        slots[2..7].copy_from_slice(&[0x2D, 0x36, 0x50, 0x0A, 0x01]);
        assert_eq!(keychron_parse_slots(&slots), Some(0x0A50));
        slots[2..7].copy_from_slice(&[0x34, 0x12, 0x50, 0x0A, 0x01]);
        slots[7..12].fill(0);
        assert_eq!(keychron_parse_slots(&slots), None);

        // A4 回包：[1] 电量，[4] 1 充电 / 2 满电 / 0 放电。
        assert_eq!(keychron_parse_keyboard(&[0xA4, 52, 0x9F, 0x0E, 0x01, 0]), Some((52, true)));
        assert_eq!(keychron_parse_keyboard(&[0xA4, 100, 0x68, 0x10, 0x02]), Some((100, false)));
        assert_eq!(keychron_parse_keyboard(&[0xFF, 52, 0, 0, 0]), None);
        assert_eq!(keychron_parse_keyboard(&[0xA4, 101, 0, 0, 0]), None);
        // B2 槽位应答被当 A4 解析时拒绝。
        assert_eq!(keychron_parse_keyboard(&slots), None);
    }

    #[test]
    fn rog_strix_go_steps_hold_and_stale() {
        let request = rog_strix_go_request();
        assert_eq!(
            &request[..10],
            &[0xFF, 0x08, 0x00, 0xFD, 0x04, 0x12, 0xF1, 0x03, 0x52, 0x01]
        );
        assert!(request[10..].iter().all(|byte| *byte == 0));
        // 放电/充电档位边界。
        let battery = [(3600, 25), (3670, 25), (3671, 50), (3760, 50), (3761, 75), (3930, 75), (3931, 100)];
        for (mv, expected) in battery {
            assert_eq!(rog_strix_go_step(mv, false), Some(expected), "{mv} mV");
        }
        let charging = [(3958, 25), (3970, 25), (3971, 50), (4060, 50), (4061, 75), (4110, 75), (4111, 100)];
        for (mv, expected) in charging {
            assert_eq!(rog_strix_go_step(mv, true), Some(expected), "{mv} mV");
        }
        assert_eq!(rog_strix_go_step(0, false), None);
        // 单向保持：放电只降、充电只升。
        assert_eq!(rog_strix_go_hold(None, 50, false), 50);
        assert_eq!(rog_strix_go_hold(Some(50), 75, false), 50);
        assert_eq!(rog_strix_go_hold(Some(75), 50, false), 50);
        assert_eq!(rog_strix_go_hold(Some(50), 25, true), 50);
        assert_eq!(rog_strix_go_hold(Some(50), 75, true), 75);
    }

    #[test]
    fn logitech_g735_frames_and_battery() {
        let request = g735_request(0, 0, &[0x01, 0x04]);
        assert_eq!(request.len(), 271);
        assert_eq!(&request[..16], &G735_HEADER);
        assert_eq!(&request[16..20], &[0x00, 0x0B, 0x01, 0x04]);
        let mut reply = vec![0u8; 271];
        reply[0] = 0xF2;
        reply[16..21].copy_from_slice(&[0x02, 0x0B, 41, 40, 0x01]);
        let data = g735_reply(&reply, 2, 0);
        assert!(matches!(data, Some(Some(ref bytes)) if bytes.first() == Some(&41)));
        let payload = &reply[18..];
        assert_eq!(g735_battery(payload), Some((41, true)));
        assert_eq!(g735_reply(&reply, 3, 0), None);
        reply[16..19].copy_from_slice(&[0xFF, 0x02, 0x0B]);
        assert!(matches!(g735_reply(&reply, 2, 0), Some(None)));
        reply[1] = 0x01; // 自己的请求回显
        assert_eq!(g735_reply(&reply, 2, 0), None);
        assert_eq!(g735_battery(&[101]), None);
        assert_eq!(g735_battery(&[0]), None);
        assert_eq!(g735_battery(&[0, 0, 1]), None);
        assert_eq!(g735_battery(&[41, 40, 2]), Some((41, true)));
        assert_eq!(g735_battery(&[41, 40, 0]), Some((41, false)));
    }

    #[test]
    fn logitech_g435_frames_mv_and_percent() {
        let frame = g435_frame(0x84, &[0x01]);
        assert_eq!(&frame[..5], &[0x84, 0x01, frame[2], frame[3], 0x01]);
        // CRC 覆盖整帧且 CRC 字段先清零，写入为小端。
        let mut zeroed = frame;
        zeroed[2] = 0;
        zeroed[3] = 0;
        let crc = crc16_xmodem(&zeroed);
        assert_eq!(frame[2], crc as u8);
        assert_eq!(frame[3], (crc >> 8) as u8);
        let pa = g435_pa(0x06, 2, 1, &[0x00, 0x31]);
        assert_eq!(pa, vec![0x50, 0x41, 0x06, 0x02, 0x01, 0x00, 0x31]);
        // GET_BATTERY 应答模式 00 07 00 06 seq 00 mV_lo mV_hi。
        let payload = [0x11, 0x00, 0x07, 0x00, 0x06, 0x05, 0x00, 0xA8, 0x0F, 0x22];
        assert_eq!(g435_parse_mv(&payload), Some(4008));
        assert_eq!(g435_parse_mv(&[0x00, 0x07, 0x00, 0x06, 0x05, 0x00, 0x10, 0x00]), None);
        assert_eq!(g435_parse_mv(&[0x00, 0x07, 0x00, 0x06, 0x05, 0x00, 0xB0, 0x04]), None);
        assert_eq!(g435_percent(4200), 100);
        assert_eq!(g435_percent(4000), 80);
        assert_eq!(g435_percent(3400), 0);
        assert_eq!(g435_percent(3000), 0);
    }

    #[test]
    fn bloody_reports_are_strict() {
        assert_eq!(parse_bloody_report(&[0x06, 0x56, 63, 0]), Some(Some((63, false))));
        assert_eq!(parse_bloody_report(&[0x06, 0x56, 63, 1]), Some(Some((63, true))));
        // 100% 即使带充电位也视为不充电（已满）。
        assert_eq!(parse_bloody_report(&[0x06, 0x56, 100, 1]), Some(Some((100, false))));
        assert_eq!(parse_bloody_report(&[0x06, 0x56, 0xFF, 0]), Some(None));
        assert_eq!(parse_bloody_report(&[0x06, 0x56, 0, 0]), None);
        assert_eq!(parse_bloody_report(&[0x06, 0x55, 63, 0]), None);
    }

    #[test]
    fn scyrox_reports_pick_only_the_active_profile() {
        let request = scyrox_v12m_request();
        assert_eq!((request[0], request[1], request[63]), (0x08, 0x01, 0x09));
        let mut frame = [0u8; 64];
        frame[0] = 0x08;
        frame[1] = 0x01;
        frame[3] = 1;
        frame[4] = 1;
        frame[5] = 1;
        frame[7] = 2;
        frame[20] = 76;
        assert!(matches!(parse_scyrox_v12m(&frame), ScyroxStep::Reading(76)));
        frame[4] = 2; // 非当前配置
        assert!(matches!(parse_scyrox_v12m(&frame), ScyroxStep::Ignore));
        frame[4] = 1;
        frame[62] = 1; // 错误帧
        assert!(matches!(parse_scyrox_v12m(&frame), ScyroxStep::Ignore));
        frame[62] = 0;
        frame[3] = 0; // 流结束/回显
        assert!(matches!(parse_scyrox_v12m(&frame), ScyroxStep::End));
        frame[3] = 1;
        frame[20] = 101;
        assert!(matches!(parse_scyrox_v12m(&frame), ScyroxStep::End));
    }

    #[test]
    fn areson_and_feature17_replies() {
        let request = areson_request();
        assert_eq!(&request[..2], &[0x08, 0x04]);
        assert_eq!(request[16], 0x49);

        // 官方抓包：09 04 00 00 00 02 08 00 … sum=0x55 → 80% 不充电。
        let fix = |f: &mut [u8; 17]| {
            f[16] = 0;
            f[16] = 0x55u8.wrapping_sub(f[..16].iter().fold(0u8, |a, b| a.wrapping_add(*b)));
        };
        let mut frame = [0u8; 17];
        frame[..8].copy_from_slice(&[0x09, 0x04, 0x00, 0x00, 0x00, 0x02, 0x08, 0x00]);
        fix(&mut frame);
        assert_eq!(frame[16], 0x3E);
        assert_eq!(parse_areson_reply(&frame, false), Some((80, false)));
        frame[7] = 1;
        fix(&mut frame);
        assert_eq!(parse_areson_reply(&frame, false), Some((80, true)));
        frame[6] = 11; // 超出 0..10 的 ×10 量程
        fix(&mut frame);
        assert_eq!(parse_areson_reply(&frame, false), None);

        // Xtrfy 百分比布局。
        assert_eq!(parse_areson_reply(&[0x04, 0, 0, 0, 0, 77, 1], true), Some((77, true)));
        assert_eq!(parse_areson_reply(&[0x09, 0x04, 0, 0, 0, 2, 55, 0], true), Some((55, false)));

        // CompX Feature 17B：EM901X 口径要求 [0]=09、[2]=0；其它允许 08/09；整包和 0x55。
        let mut reply = [0u8; 17];
        reply[..8].copy_from_slice(&[0x09, 0x04, 0x00, 0, 0, 0, 77, 1]);
        fix(&mut reply);
        assert_eq!(parse_feature17_reply(&reply, true), Some((77, true)));
        assert_eq!(parse_feature17_reply(&reply, false), Some((77, true)));
        reply[2] = 1;
        fix(&mut reply);
        assert_eq!(parse_feature17_reply(&reply, true), None);
        reply[0] = 0x08;
        fix(&mut reply);
        assert_eq!(parse_feature17_reply(&reply, false), Some((77, true)));
        reply[2] = 0;
        fix(&mut reply);
        assert_eq!(parse_feature17_reply(&reply, true), None);
        reply[0] = 0x09;
        fix(&mut reply);
        assert_eq!(parse_feature17_reply(&reply, true), Some((77, true)));
        reply[6] = 101;
        fix(&mut reply);
        assert_eq!(parse_feature17_reply(&reply, false), None);
        reply[6] = 77;
        fix(&mut reply);
        reply[16] ^= 1;
        assert_eq!(parse_feature17_reply(&reply, false), None);
        assert_eq!(parse_feature17_reply(&reply[..16], false), None);
        // Split 身份帧：request 08 01…52，reply 09 01 00 .. 08 .. [10..12]。
        let identity_request = compx_split_identity_request();
        assert_eq!(identity_request[16], 0x52);
        let mut identity = [0u8; 17];
        identity[..12].copy_from_slice(&[0x09, 0x01, 0, 0, 0, 8, 0, 0, 0, 0, 0x40, 0x01]);
        fix(&mut identity);
        assert_eq!(parse_compx_split_identity(&identity), Some((0x40, 0x01)));
        identity[10] = 0x2A;
        identity[11] = 0x02;
        fix(&mut identity);
        assert_eq!(parse_compx_split_identity(&identity), Some((0x2A, 0x02)));
        identity[2] = 1;
        fix(&mut identity);
        assert_eq!(parse_compx_split_identity(&identity), None);
        identity[2] = 0;
        fix(&mut identity);
        identity[16] ^= 1;
        assert_eq!(parse_compx_split_identity(&identity), None);
        fix(&mut identity);
        assert_eq!(parse_compx_split_identity(&identity), Some((0x2A, 0x02)));
    }

    #[test]
    fn atk_holtek_battery_and_offline() {
        // MAD G 抓包：0x24=36% 放电，0xA6=38% 充电。
        assert_eq!(atk_holtek_parse(&[0x82, 1, 1, 0, 0xFF, 3, 0, 0, 0x24, 1]), Some(Some((36, false))));
        assert_eq!(atk_holtek_parse(&[0x82, 1, 1, 0, 0xFF, 3, 0, 0, 0xA6, 1]), Some(Some((38, true))));
        assert_eq!(atk_holtek_parse(&[0x82, 0, 0, 0, 0, 0, 0, 0, 0x80 | 50, 0]), Some(None)); // 链路位 0 = 休眠
        assert_eq!(atk_holtek_parse(&[0x82, 0, 0, 0, 0, 0, 0, 0, 101, 1]), Some(None));
        assert_eq!(atk_holtek_parse(&[0x82, 0, 0, 0, 0, 0, 0, 0, 0, 0]), None); // 全零回显
        assert_eq!(atk_holtek_parse(&[0xFA, 0x11, 1, 0, 0, 0, 0, 0, 50, 1]), None);
        assert_eq!(atk_holtek_parse(&[0x82, 0, 0, 0, 0, 0, 0, 50]), None); // 太短（8 字节）
        // 10 字节 caps（9 字节载荷）没有链路字节，电量 [8] 仍有效。
        assert_eq!(atk_holtek_parse(&[0x82, 0, 0, 0, 0, 0, 0, 0, 50]), Some(Some((50, false))));
        assert_eq!(atk_holtek_parse(&[0x00, 0x82, 0, 0, 0, 0, 0, 0, 0, 50, 1]), None); // 直接看未剥前缀的原始帧
        assert_eq!(
            atk_holtek_parse(strip_report_zero(&[0x00, 0x82, 0, 0, 0, 0, 0, 0, 0, 50, 1])),
            Some(Some((50, false)))
        );
    }

    #[test]
    fn pmo_rdr_frames_and_models() {
        let frame = pmo_rdr_frame(0x30, 0, 24, 65);
        assert_eq!(frame.len(), 65);
        assert_eq!(&frame[..6], &[0x00, 0xAA, 0x30, 0x00, 0x00, 24]);
        let mut reply = vec![0u8; 64];
        reply[..10].copy_from_slice(&[0xAA, 0x30, 0, 0, 0, 0, 0, 0x55, 88, 1]);
        assert!(pmo_rdr_valid(&reply, 0x30, 0));
        assert!(!pmo_rdr_valid(&reply, 0x12, 0));
        reply[7] = 0x54;
        assert!(!pmo_rdr_valid(&reply, 0x30, 0));

        // 电量 1..=100、状态字节仅接受 0/1；[9] 不能当充电标志，读数恒不报充电。
        assert_eq!(parse_pmo_battery_level(&[0xAA, 0x30, 0, 0, 0, 0, 0, 0x55, 89, 0]), Some(89));
        assert_eq!(parse_pmo_battery_level(&[0xAA, 0x30, 0, 0, 0, 0, 0, 0x55, 100, 1]), Some(100));
        assert_eq!(parse_pmo_battery_level(&[0xAA, 0x30, 0, 0, 0, 0, 0, 0x55, 0, 0]), None);
        assert_eq!(parse_pmo_battery_level(&[0xAA, 0x30, 0, 0, 0, 0, 0, 0x55, 101, 0]), None);
        assert_eq!(parse_pmo_battery_level(&[0xAA, 0x30, 0, 0, 0, 0, 0, 0x55, 60, 2]), None);
        assert_eq!(parse_pmo_battery_level(&[0xAA, 0x30, 0, 0, 0, 0, 0, 0x55, 60]), None);

        // DEVICEINFO：kb_type 101..151 或回显 AA BB 36 B0 + 已知 PID。
        let mut info = vec![0u8; 32];
        info[..8].copy_from_slice(&[0xAA, 0x12, 0, 0, 0, 0, 0, 0x55]);
        info[19] = 103;
        assert!(pmo_rdr_known_model(&info));
        info[19] = 0;
        info[8..14].copy_from_slice(&[0xAA, 0xBB, 0xB0, 0x36, 0x09, 0x30]); // 36B0:3009
        assert!(pmo_rdr_known_model(&info));
        info[12] = 0x34;
        info[13] = 0x12;
        assert!(!pmo_rdr_known_model(&info));
    }

    #[test]
    fn turtle_beach_gsi_level_parsing() {
        let doc = "{\"OR\":\"GSI\",\"KVP\":{\"240\":\"63\",\"250\":\"0\"}}";
        assert_eq!(turtle_find_level(doc), Some(63));
        assert_eq!(turtle_find_level("{\"KVP\":{\"240\":\"50\"}}"), None); // 没有 GSI 标志
        assert_eq!(turtle_find_level("{\"GSI\":\"240\":\"120\"}"), None);
        assert_eq!(turtle_find_level("{\"GSI\",\"240\":\"30\",\"240\":\"77\"}"), Some(77));
    }

    #[test]
    fn rainy75_v2_passive_frame_validation() {
        assert_eq!(
            parse_rainy75_v2(&[0xBE, 0xBB, 0x06, 0x57, 0x00, 0xED]),
            (Some(87), false)
        );
        assert_eq!(
            parse_rainy75_v2(&[0xBE, 0xBB, 0x0A, 40, 2, 0, 0, 0, 0, 0xED]),
            (Some(40), true)
        );
        // 带前导 0 报告 ID 的 257 字节缓冲。
        let mut prefixed = vec![0u8];
        prefixed.extend_from_slice(&[0xBE, 0xBB, 0x06, 49, 1, 0xED]);
        assert_eq!(parse_rainy75_v2(&prefixed), (Some(49), false));
        // 回显/错误头/电平越界/无 ED 尾/状态越界都拒绝。
        assert_eq!(parse_rainy75_v2(&[0xBE, 0xBB, 0x04, 0xED]), (None, false));
        assert_eq!(parse_rainy75_v2(&[0xBE, 0x65, 0x06, 50, 0, 0xED]), (None, false));
        assert_eq!(parse_rainy75_v2(&[0xBE, 0xBB, 0x06, 101, 0, 0xED]), (None, false));
        assert_eq!(parse_rainy75_v2(&[0xBE, 0xBB, 0x06, 50, 0]), (None, false));
        assert_eq!(parse_rainy75_v2(&[0xBE, 0xBB, 0x06, 50, 3, 0xED]), (None, false));
        // WOB HUB 的长度码 0 等价于 6。
        assert_eq!(parse_rainy75_v2(&[0xBE, 0xBB, 0x00, 62, 1, 0xED]), (Some(62), false));
    }

    #[test]
    fn wlmouse_gen1_4k_requests_and_replies() {
        let raw = wlmouse_4k_request(false);
        assert_eq!((raw[0], raw[1], raw[2], raw[3]), (0x04, 0, 0, 0x1A));
        let with_crc = wlmouse_4k_request(true);
        let crc = crc16_modbus(&with_crc[3..32]);
        assert_eq!([with_crc[1], with_crc[2]], [crc as u8, (crc >> 8) as u8]);
        // 实机抓包值：A887 的 04 6B AF 1A …（CRC = 0xAF6B，小端存放）。
        assert_eq!([with_crc[1], with_crc[2]], [0x6B, 0xAF]);
        // 接收器应答：校验和有效，电量 [8]，充电 [9]。
        let mut reply = [0u8; 64];
        reply[0] = 0x04;
        reply[3] = 0x1A;
        reply[8] = 76;
        reply[9] = 1;
        let crc = crc16_modbus(&reply[3..32]);
        reply[1] = crc as u8;
        reply[2] = (crc >> 8) as u8;
        assert_eq!(parse_wlmouse_4k(&reply), Some((76, true)));
        // 有线上报的 CRC 位为 0 也接受。
        reply[1] = 0;
        reply[2] = 0;
        assert_eq!(parse_wlmouse_4k(&reply), Some((76, true)));
        // 非零错误 CRC、0 电量、回显都拒绝。
        reply[1] = 0xFF;
        assert_eq!(parse_wlmouse_4k(&reply), None);
        reply[2] = 0;
        reply[8] = 0;
        assert_eq!(parse_wlmouse_4k(&reply), None);
        // 请求回显（[8]=0）被拒绝。
        assert_eq!(parse_wlmouse_4k(&with_crc), None);
    }

    #[test]
    fn akko_s9_frames_and_crc() {
        let link = akko_request(0x10);
        assert_eq!(&link[..3], &[0x02, 0x10, 0x01]);
        assert_eq!(&link[62..], &[0x4B, 0x43]);
        let battery = akko_request(0x12);
        assert_eq!(&battery[62..], &[0x71, 0x12]);
        // 回包 CRC 大端；命令/状态不符或 CRC 坏都拒绝。
        let mut link_reply = akko_request(0x10);
        link_reply[4] = 1;
        let crc = crc16_akko(&link_reply[..62]);
        link_reply[62] = (crc >> 8) as u8;
        link_reply[63] = crc as u8;
        assert_eq!(parse_akko_link(&link_reply), Some(true));
        link_reply[63] ^= 1;
        assert_eq!(parse_akko_link(&link_reply), None);
        let mut battery_reply = akko_request(0x12);
        battery_reply[4] = 99;
        let crc = crc16_akko(&battery_reply[..62]);
        battery_reply[62] = (crc >> 8) as u8;
        battery_reply[63] = crc as u8;
        assert_eq!(parse_akko_battery(&battery_reply), Some(99));
        battery_reply[4] = 0xBC; // 有线充电回复，不是百分比
        let crc = crc16_akko(&battery_reply[..62]);
        battery_reply[62] = (crc >> 8) as u8;
        battery_reply[63] = crc as u8;
        assert_eq!(parse_akko_battery(&battery_reply), None);
        battery_reply[4] = 0;
        let crc = crc16_akko(&battery_reply[..62]);
        battery_reply[62] = (crc >> 8) as u8;
        battery_reply[63] = crc as u8;
        assert_eq!(parse_akko_battery(&battery_reply), None);
    }

    #[test]
    fn bytech_wired_520b_parser() {
        // SET 请求：09 87 00 00 01 00 02 补零 520B。
        let request = bytech_wired_request(0x09);
        assert_eq!(request.len(), 520);
        assert_eq!(&request[..8], &[0x09, 0x87, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00]);
        assert!(request[8..].iter().all(|byte| *byte == 0));
        // 回包含 report ID 0x09：09 87 00 00 … [8] 电量、[9] flags。
        let mut reply = vec![0u8; 520];
        reply[..10].copy_from_slice(&[0x09, 0x87, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 65, 0x10]);
        assert_eq!(parse_bytech_wired_reply(&reply), Some((65, true)));
        reply[9] = 0x01; // 低四位 1 = 满电
        assert_eq!(parse_bytech_wired_reply(&reply), Some((65, true)));
        reply[9] = 0x00;
        assert_eq!(parse_bytech_wired_reply(&reply), Some((65, false)));
        reply[9] = 0x04; // 0xEC 位保留 → 拒绝
        assert_eq!(parse_bytech_wired_reply(&reply), None);
        reply[9] = 0x00;
        reply[8] = 0; // 0% 拒绝
        assert_eq!(parse_bytech_wired_reply(&reply), None);
        reply[8] = 101;
        assert_eq!(parse_bytech_wired_reply(&reply), None);
        // 不含 report ID 的 520B 缓冲同样可解析。
        reply[8] = 50;
        assert_eq!(parse_bytech_wired_reply(&reply[1..]), Some((50, false)));
        reply[1] = 0x00;
        assert_eq!(parse_bytech_wired_reply(&reply), None);
    }

    #[test]
    fn ikf_linkcodec_reply_parser() {
        // 合法回包：03 55 80 00 <total_len> 00 … FF 00 05 FA 0C 47 3C 00 AA。
        let mut raw = vec![0u8; 64];
        raw[0] = 0x03;
        raw[1] = 0x55;
        raw[2] = 0x80; // seq 0 + last
        let app = [0xFFu8, 0x00, 0x05, 0xFA, 0x0C, 0x47, 0x3C, 0x00, 0xAA];
        let total = 5 + app.len();
        raw[4] = total as u8;
        raw[5] = (total >> 8) as u8;
        raw[6..6 + app.len()].copy_from_slice(&app);
        assert_eq!(parse_ikf_reply(&raw), Some(71));
        // 只有右耳有电量时取右耳。
        raw[11] = 0;
        raw[12] = 55;
        assert_eq!(parse_ikf_reply(&raw), Some(55));
        // 请求回显被拒绝。
        let request = ikf_linkcodec_request();
        assert_eq!(parse_ikf_reply(&request), None);
    }

    #[test]
    fn community12_waizowl_and_raigor_and_havit_parsers() {
        let request = waizowl_request([0x41, 0x00, 0x81, 0x01]);
        assert_eq!(request[0], 0);
        assert_eq!(request[64], 0xDE);
        assert_eq!(parse_waizowl_ogm(&[0x41, 0x00, 0x8C, 0x01, 0x00, 0x00, 0x63], 0x41), Some((99, false)));
        assert_eq!(parse_waizowl_ogm(&[0x01, 0x00, 0x8C, 0x01, 0x00, 0x01, 0x64], 0x01), Some((100, true)));
        assert_eq!(parse_waizowl_ogm(&[0x1F, 0x00, 0x81, 0x01, 0, 0, 0], 0x41), None);
        assert_eq!(parse_waizowl_ogm(&[0x41, 0x00, 0x8C, 0x01, 0, 0, 0], 0x41), None);

        assert_eq!(parse_raigor_status(&[0xB5, 0x05, 0x94, 0x04, 0x35, 0x09, 0x40, 0x38]), Some(0x40));
        assert_eq!(parse_raigor_status(&[0xB5, 0x67, 1, 2, 3, 4, 0, 55]), Some(55));
        assert_eq!(parse_raigor_status(&[0xB5, 0x05, 0x90, 0x04, 0, 0, 0x40, 0]), None);

        let mut havit = [0u8; 32];
        havit[..10].copy_from_slice(&[0x0E, 0x20, 0x03, 0x15, 0x45, 0x00, 0x1C, 0x48, 0x64, 0x89]);
        assert_eq!(parse_havit_dexp(&havit), Some(Some((100, false))));
        havit[8] = 0x80 | 55;
        assert_eq!(parse_havit_dexp(&havit), Some(Some((55, true))));
        havit[9] = 0;
        assert_eq!(parse_havit_dexp(&havit), Some(None));
        havit[1] = 0x60;
        assert_eq!(parse_havit_dexp(&havit), None);
    }

    #[test]
    fn community12_elan_dareu_and_keychron_nape_parsers() {
        let mut solakaka = [0u8; 32];
        solakaka[..6].copy_from_slice(&[0x04, 0x01, 0x01, 0x01, 0x3C, 0x01]);
        assert_eq!(parse_elan_000a(&solakaka), Some((60, true)));
        solakaka[1] = 0;
        assert_eq!(parse_elan_000a(&solakaka), None);
        let mut x23 = [0u8; 32];
        x23[..5].copy_from_slice(&[0x04, 0x01, 0x02, 0x02, 0x4B]);
        assert_eq!(parse_elan_000a(&x23), Some((75, false)));
        x23[4] = 101;
        assert_eq!(parse_elan_000a(&x23), None);

        assert_eq!(dareu_togran_request(1, [0x04, 0x07, 0x80])[..5], [0x0A, 0x10, 0x04, 0x07, 0x80]);
        let mut reply = dareu_togran_request(1, [0x04, 0x07, 0x80]);
        reply[1] |= 2;
        reply[7..10].copy_from_slice(&[1, 82, 100]);
        assert!(dareu_togran_answered(&reply, [0x04, 0x07, 0x80]));
        assert_eq!(dareu_togran_battery(&reply), Some((82, true)));
        assert_eq!(dareu_togran_battery(&[]), None);
        let mut paired = dareu_togran_request(0, [0x06, 0x00, 0xA0]);
        paired[7..13].copy_from_slice(&[2, 0, 0, 0, 1, 0x46]);
        assert_eq!(dareu_togran_slots(&paired), vec![2]);

        let mut slot = [0u8; 32];
        slot[0] = 0xB2;
        slot[7..12].copy_from_slice(&[0x34, 0x34, 0x40, 0x04, 0x01]);
        assert_eq!(parse_keychron_nape_slot(&slot), Some(true));
        slot[11] = 0;
        assert_eq!(parse_keychron_nape_slot(&slot), Some(false));
        let mut battery = [0u8; 32];
        battery[..4].copy_from_slice(&[0xA7, 0x31, 73, 1]);
        assert_eq!(parse_keychron_nape_battery(&battery), Some((73, true)));
        battery[2] = 101;
        assert_eq!(parse_keychron_nape_battery(&battery), None);
    }

    #[test]
    fn community12_hyperx_poly_xiaomi_and_mouse_parsers() {
        let request = hyperx_cloud2_request(0x02);
        assert_eq!(request[..16], [0x06, 0x00, 0x02, 0x00, 0x9A, 0x00, 0x00, 0x68, 0x4A, 0x8E, 0x0A, 0x00, 0x00, 0x00, 0xBB, 0x02]);
        let mut reply = [0u8; 64];
        reply[..8].copy_from_slice(&[0x0B, 0x00, 0xBB, 0x02, 0, 0, 0, 73]);
        assert!(hyperx_cloud2_is_reply(&reply, 0x02));
        assert!(!hyperx_cloud2_is_reply(&reply, 0x03));

        let frame = poly_frame(0x02, (0x0A, 0x1A), 0x20);
        assert_eq!(frame[..11], [0x07, 0x01, 0x01, 0x10, 0x06, 0x20, 0, 0, 0x02, 0x0A, 0x1A]);
        let reply = [0x07, 0x01, 0x01, 0x10, 0x0B, 0x02, 0, 0, 0x03, 0x0A, 0x1A, 8, 11, 0, 0, 0];
        assert_eq!(poly_battery(&reply), Some((80, false)));
        let mut bad = reply;
        bad[12] = 1;
        assert_eq!(poly_battery(&bad), None);

        assert_eq!(parse_xiaomi_mouse2(&[0x05, 0x11, 0x16, 0x01, 0, 0]), Some(None));
        assert_eq!(parse_xiaomi_mouse2(&[0x05, 0x01, 0x16, 0x03, 0x01, 0x3B]), Some(Some((59, false))));
        assert_eq!(parse_xiaomi_mouse2(&[0x05, 0x01, 0x16, 0x03, 0x04, 0x64]), Some(Some((100, true))));
        assert_eq!(parse_xiaomi_mouse2(&[0x05, 0x30, 0x16, 0, 0, 0]), None);

        assert_eq!(parse_royal_kludge(&[0x01, 0x01, 0x02, 0x11, 0xA0, 0x0F, 80, 0, 0, 0, 1]), Some(Some((80, true))));
        assert_eq!(parse_royal_kludge(&[0x01, 0x01, 0x02, 0x01, 0, 0, 0, 0, 0, 0, 0]), Some(None));
        assert_eq!(parse_royal_kludge(&[0x01, 0x02, 0x02, 0x11, 0, 0, 80, 0, 0, 0, 0]), None);

        assert_eq!(parse_niceboy_zircon(&[0x05, 0x49, 0xFA, 0x48, 0xEA, 0x03, 0x00]), Some(Some((90, false))));
        assert_eq!(parse_niceboy_zircon(&[0x05, 0x49, 0xFA, 0x48, 0, 0, 0]), Some(None));
        assert_eq!(parse_niceboy_zircon(&[0x05, 0x49, 0xFA, 0x47, 0xEA, 0x03, 0x00]), None);

        let mut ajazz = vec![0u8; 32];
        ajazz[..15].copy_from_slice(&[0x10, 0x00, 0x01, 0x0B, 0x4E, 0x36, 0x32, 0x35, 0, 0, 0x11, 0x01, 0, 0x4B, 0x01]);
        ajazz[31] = ajazz[4..31].iter().fold(0u8, |acc, &byte| acc.wrapping_add(byte));
        assert_eq!(parse_ajazz_5c2f(&ajazz), Some(Some((75, false))));
        ajazz[12] = 1;
        ajazz[31] = ajazz[4..31].iter().fold(0u8, |acc, &byte| acc.wrapping_add(byte));
        assert_eq!(parse_ajazz_5c2f(&ajazz), Some(Some((75, true))));
        ajazz[31] ^= 1;
        assert_eq!(parse_ajazz_5c2f(&ajazz), None);
        let mut away = [0u8; 32];
        away[..2].copy_from_slice(&[0x10, 0x02]);
        assert_eq!(parse_ajazz_5c2f(&away), Some(None));

        assert_eq!(parse_hyperx_dart(&[0x51, 0, 0, 3, 69, 0]), Some(Some((69, false))));
        assert_eq!(parse_hyperx_dart(&[0x51, 0, 2, 0xEC, 5, 0]), Some(None));
        assert_eq!(parse_hyperx_dart(&[0x52, 0, 0, 3, 69, 0]), None);
        let mut haste = [0u8; 64];
        haste[..6].copy_from_slice(&[0x51, 0, 0, 0, 80, 1]);
        assert_eq!(parse_hyperx_haste(&haste), Some(Some((80, true))));
        haste[5] = 2;
        assert_eq!(parse_hyperx_haste(&haste), Some(Some((80, true))));
        haste[4] = 0xFF;
        assert_eq!(parse_hyperx_haste(&haste), Some(None));
        haste[..6].copy_from_slice(&[0x51, 0, 0, 0, 0, 0]);
        assert_eq!(parse_hyperx_haste(&haste), None);
    }

    #[test]
    fn razer_replaceable_cell_levels_round_only_matching_pids() {
        assert_eq!(razer_replaceable_cell_level("0094", 89), 80);
        assert_eq!(razer_replaceable_cell_level("0094", 80), 80);
        assert_eq!(razer_replaceable_cell_level("0095", 79), 70);
        assert_eq!(razer_replaceable_cell_level("0095", 100), 100);
        assert_eq!(razer_replaceable_cell_level("009A", 10), 10);
        assert_eq!(razer_replaceable_cell_level("009A", 9), 9);
        assert_eq!(razer_replaceable_cell_level("00A5", 89), 89);
        assert_eq!(razer_replaceable_cell_level("009B", 64), 60);
    }

    #[test]
    fn community12_razer_protocol_parsers() {
        // Avnera FF: 新鲜帧、旧帧、满电与电压回退。
        let mut avnera = vec![0u8; 64];
        avnera[..4].copy_from_slice(&[0xFF, 0x0F, 0x05, 0xFE]);
        avnera[11] = 0x02;
        avnera[12] = 0x0E;
        avnera[13] = 0xEA;
        avnera[14] = 60;
        assert_eq!(parse_razer_avnera(&avnera), Some(Some((60, false))));
        avnera[11] = 0x09;
        assert_eq!(parse_razer_avnera(&avnera), Some(Some((60, true))));
        avnera[14] = 0;
        assert_eq!(parse_razer_avnera(&avnera), Some(Some((60, true))));
        avnera[11] = 0x06;
        assert_eq!(parse_razer_avnera(&avnera), Some(Some((100, false))));
        avnera[11] = 0x02;
        avnera[12] = 0;
        avnera[13] = 0;
        assert_eq!(parse_razer_avnera(&avnera), Some(None));
        avnera[13] = 0x64;
        avnera[1] = 0x01;
        assert_eq!(parse_razer_avnera(&avnera), Some(None));
        avnera[0] = 0xFE;
        assert_eq!(parse_razer_avnera(&avnera), None);

        // Barracuda PA report 01：回显 [13]、op [14]、len [15]、值 [16]。
        let query = razer_pa_query(0x21);
        assert_eq!(query[..9], [0x01, 0x80, 0x08, 0x50, 0x41, 0x08, 0x08, 0x03, 0x21]);
        assert_eq!(razer_pa_remote(true)[9], 0x01);
        assert_eq!(razer_pa_remote(false)[9], 0x00);
        let mut reply = vec![0u8; 64];
        reply[0] = 0x01;
        reply[13] = 0x21;
        reply[14] = 0x02;
        reply[15] = 0x01;
        reply[16] = 73;
        assert_eq!(parse_razer_pa(&reply, 0x21), Some(73));
        assert_eq!(parse_razer_pa(&reply, 0x2A), None);
        reply[15] = 0;
        assert_eq!(parse_razer_pa(&reply, 0x21), None);

        // Kraken V4：seq 回显、domain、校验和（含 ^0x02 变体）。
        let request = razer_kraken_request(3, 0x80, 0x21);
        assert_eq!(request[0], 0x02);
        assert_eq!(request[2], 0x63);
        assert_eq!(request[9], 0x80);
        assert_eq!(request[10], 0x21);
        assert_eq!(request[62], request[..62].iter().fold(0u8, |acc, &b| acc ^ b));
        let mut raw = vec![0u8; 64];
        raw[0] = 0x02;
        {
            let p = &mut raw[1..];
            p[1] = 0x63;
            p[7] = 0x80;
            p[8] = 0x80;
            p[9] = 0x21;
            p[10] = 1;
            p[11] = 1;
            p[12] = 82;
            p[61] = p[..61].iter().fold(0u8, |acc, &b| acc ^ b);
        }
        assert_eq!(parse_razer_kraken(&raw, 3, 0x80, 0x21), Some(82));
        {
            let p = &mut raw[1..];
            p[61] = p[..61].iter().fold(0u8, |acc, &b| acc ^ b) ^ 0x02;
        }
        assert_eq!(parse_razer_kraken(&raw, 3, 0x80, 0x21), Some(82));
        raw[1 + 1] = 0x64;
        assert_eq!(parse_razer_kraken(&raw, 3, 0x80, 0x21), None);
        raw[1 + 1] = 0x63;
        raw[1 + 61] ^= 0x04;
        assert_eq!(parse_razer_kraken(&raw, 3, 0x80, 0x21), None);
    }

    #[test]
    fn community12_roccat_parsers() {
        assert_eq!(parse_roccat_kone_pro(&[0x90, 0x0A, 0x04, 0x00, 0x00, 75]), Some(75));
        assert_eq!(parse_roccat_kone_pro(&[0x90, 0x0A, 0x03, 0, 0, 75]), None);
        assert_eq!(parse_roccat_kone_pro(&[0x90, 0x0A, 0x04, 0, 0, 0]), None);
        assert_eq!(parse_roccat_kone_pro(&[0x00, 0x90, 0x0A, 0x04, 0x00, 0x00, 55]), Some(55));

        let mut xp = vec![0u8; 30];
        xp[..8].copy_from_slice(&[0x06, 1, 0x44, 0x08, 1, 0, 1, 80]);
        assert_eq!(parse_roccat_xp_battery(&xp), Some((80, false)));
        xp[6] = 0;
        assert_eq!(parse_roccat_xp_battery(&xp), Some((80, true)));
        xp[6] = 2;
        assert_eq!(parse_roccat_xp_battery(&xp), None);
        xp[6] = 1;
        xp[7] = 101;
        assert_eq!(parse_roccat_xp_battery(&xp), None);
        xp[7] = 80;
        xp[3] = 0;
        assert_eq!(parse_roccat_xp_battery(&xp), None);

        let mut syn = vec![0u8; 64];
        syn[..8].copy_from_slice(&[0x8A, 0x83, 0x06, 0x02, 0x02, 0x00, 0xF0, 0x0F]);
        syn[10] = 0;
        assert_eq!(parse_roccat_syn(&syn), Some((100, false)));
        syn[10] = 1;
        assert_eq!(parse_roccat_syn(&syn), Some((100, true)));
        syn[2] = 0x07;
        assert_eq!(parse_roccat_syn(&syn), None);
        assert_eq!(roccat_syn_percent(4080), 100);
        assert_eq!(roccat_syn_percent(3500), 0);
        assert_eq!(roccat_syn_percent(3800), 60);
    }

    #[test]
    fn community12_barracuda_x_frame_chunk_and_reassembly() {
        let frame = barracuda_x_frame(0x02, &[0x50, 0x41, 0x08, 0x01, 0x03, 0x21, 0x00, 0x00]);
        assert_eq!(frame[..3], [0x02, 0x80, 8]);
        assert_eq!(frame[5..13], [0x50, 0x41, 0x08, 0x01, 0x03, 0x21, 0x00, 0x00]);
        let mut check = frame;
        let crc = crc16_xmodem(&{
            let mut zero = check;
            zero[3] = 0;
            zero[4] = 0;
            zero
        });
        check[3] = crc as u8;
        check[4] = (crc >> 8) as u8;
        assert_eq!(&check, &frame);
        let macronix = barracuda_x_frame(0x01, &[0x50, 0x41]);
        assert_eq!(macronix[..5], [0x01, 0x80, 2, 0x50, 0x41]);
        assert_eq!(barracuda_x_chunk(&[0x02, 3, 0x50, 0x41, 8], 0x02), &[0x50, 0x41, 8]);
        assert_eq!(barracuda_x_chunk(&[0x01, 0x80, 2, 0x50, 0x41], 0x01), &[0x50, 0x41]);

        // 50 49 帧分片重组与 GET 取值。
        let mut buffer = Vec::new();
        let mut payload = vec![0x50, 0x49, 0x08, 0, 0, 0, 0, 0, 4, 0, 0x21, 0x01, 1, 73];
        assert_eq!(
            barracuda_x_get_value(
                &{
                    let mut header = payload.clone();
                    header.resize(14, 0);
                    header
                },
                0x21
            ),
            Some(73)
        );
        let first = payload.split_off(7);
        assert!(barracuda_x_feed(&mut buffer, &payload).is_empty());
        let frames = barracuda_x_feed(&mut buffer, &first);
        assert_eq!(frames.len(), 1);
        assert_eq!(barracuda_x_get_value(&frames[0], 0x21), Some(73));
        assert_eq!(barracuda_x_get_value(&frames[0], 0x2A), None);
    }

    #[test]
    fn community12_batch2_protocol_parsers() {
        // JBL HIDV3：合法回复给电量与充电，错误位/短帧/零电压-错误前缀拒绝。
        let mut jbl = [0u8; 16];
        jbl[..6].copy_from_slice(&[0x86, 0x00, 0xDD, 0x01, 0x00, 0x01]);
        jbl[11..15].copy_from_slice(&[0x0D, 0x00, 0x01, 0x00]);
        jbl[15] = 0x80 | 75;
        assert_eq!(parse_jbl_hidv3(&jbl), Some((75, true)));
        jbl[15] = 75;
        assert_eq!(parse_jbl_hidv3(&jbl), Some((75, false)));
        jbl[10] = 0x80;
        assert_eq!(parse_jbl_hidv3(&jbl), None);
        jbl[10] = 0;
        jbl[13..15].copy_from_slice(&[0, 0]);
        assert_eq!(parse_jbl_hidv3(&jbl), None);

        // GameSir SapJoy：0xFF=充电，0=离线，超 100 钳位。
        let mut gamesir = [0u8; 64];
        gamesir[..4].copy_from_slice(&[0x06, 0x0E, 0x0A, 0x01]);
        gamesir[13] = 96;
        assert_eq!(parse_gamesir_sapjoy(&gamesir), Some((96, false)));
        gamesir[13] = 0xFF;
        assert_eq!(parse_gamesir_sapjoy(&gamesir), Some((100, true)));
        gamesir[13] = 0;
        assert_eq!(parse_gamesir_sapjoy(&gamesir), None);
        gamesir[13] = 96;
        gamesir[2] = 0x0B;
        assert_eq!(parse_gamesir_sapjoy(&gamesir), None);

        // MAONO：请求帧校验、回复校验和与寄存器 0042 解析。
        let request = maono_request();
        assert_eq!(request[..9], [0xC4, 0x09, 0, 0, 0x04, 0x42, 0, 0xED, 0xFE]);
        assert_eq!(&request[9..], &[0u8; 55]);
        let mut reply = vec![0xC4, 11, 0, 0, 0x04, 0x42, 0x00, 87, 0];
        let sum = 0u16.wrapping_sub(
            reply[..9]
                .iter()
                .fold(0u16, |acc, &byte| acc.wrapping_add(u16::from(byte))),
        );
        reply.extend_from_slice(&sum.to_le_bytes());
        assert_eq!(parse_maono(&reply), Some(87));
        reply[7] = 88;
        assert_eq!(parse_maono(&reply), None);
        assert_eq!(parse_maono(&request), None);

        // ASUS TUF H3：mV 档位向上取 25% 档，充电位 05。
        assert_eq!(asus_tuf_percent(3800), 75);
        assert_eq!(asus_tuf_percent(4150), 100);
        assert_eq!(asus_tuf_percent(3320), 0);
        let mut tuf = vec![0u8; 64];
        tuf[..4].copy_from_slice(&[0xFF, 0x12, 0x05, 0xFE]);
        tuf[9] = 0x05;
        tuf[11..13].copy_from_slice(&3800u16.to_le_bytes());
        assert_eq!(parse_asus_tuf_h3(&tuf), Some(Some((75, true))));
        tuf[11..13].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(parse_asus_tuf_h3(&tuf), Some(None));
        tuf[9] = 0x0A;
        assert_eq!(parse_asus_tuf_h3(&tuf), None);

        // 被动解析：Rapoo BD/07 与 DAREU 2033。
        assert_eq!(
            parse_rapoo_v700diy(&[0xBD, 0x01, 0x00, 0x07, 0x00, 0x46, 0x00, 0x02, 0x54]),
            (Some(84), true)
        );
        assert_eq!(
            parse_rapoo_v700diy(&[0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x32]),
            (Some(50), true)
        );
        assert_eq!(
            parse_rapoo_v700diy(&[0xBD, 0x02, 0, 0, 0, 0, 0, 0x01, 50]),
            (None, false)
        );
        assert_eq!(
            parse_dareu_2033(&[0x02, 0x12, 0x01, 0x00, 65]),
            (Some(65), false)
        );
        assert_eq!(
            parse_dareu_2033(&[0x02, 0x10, 0x01, 0x00, 65]),
            (None, false)
        );

        // VGN Siren V2 档位映射与回显剥离。
        assert_eq!(parse_vgn_siren(&[0x02, 0x0B, 0x01, 0x00, 0x05]), Some((60, false)));
        assert_eq!(parse_vgn_siren(&[0x0B, 0x01, 0x00, 0xFF]), Some((10, false)));
        assert_eq!(parse_vgn_siren(&[0x02, 0x0B, 0x01, 0x00, 0x0A]), None);

        // Pulsar Fusion2 请求校验和与形状。
        let pulsar = pulsar_fusion2_request();
        assert_eq!(pulsar.len(), 65);
        assert_eq!(pulsar[2..5], [0x08, 0x81, 0x01]);
        let sum: u16 = pulsar[1..63].iter().map(|&b| u16::from(b)).sum();
        assert_eq!(u16::from_le_bytes([pulsar[63], pulsar[64]]), sum);

        // RAWM：请求帧形状、JSON 流与 9 字节事件回退。
        let info = rawm_info_request(0x1234_5678);
        assert_eq!(info[1..7], [0xC0, 0x8D, 0x01, 0x0D, 0x03, 0x00]);
        assert_eq!(info[8..12], [0x78, 0x56, 0x34, 0x12]);
        let status = rawm_status_request();
        assert_eq!(status[1..9], [0x87, 0x06, 0x07, 0x42, 0, 0, 0, 0]);
        assert_eq!(
            parse_rawm_stream(br#"{"battery":77,"chr":1,"dn":"M3"}"#),
            Some((77, true))
        );
        assert_eq!(
            parse_rawm_stream(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0B, 0x05, 0x17, 55, 1]),
            Some((55, true))
        );
        assert_eq!(
            parse_rawm_stream(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0B, 0x05, 0x17, 55, 0]),
            Some((55, false))
        );
        assert_eq!(parse_rawm_stream(b"{}"), None);

        // Turtle Beach GSI JSON：同时含 GSI 与 KVP 才接受，240 电量、250 充电。
        assert_eq!(
            parse_turtle_gsi_stream(br#"{"GSI":{"KVP":{"240":"68","250":0}}}"#),
            Some((68, false))
        );
        assert_eq!(
            parse_turtle_gsi_stream(br#"{"GSI":{"KVP":{"240": 90, "250": 1}}}"#),
            Some((90, true))
        );
        assert_eq!(parse_turtle_gsi_stream(br#"{"KVP":{"240":68}}"#), None);
        assert_eq!(
            parse_turtle_gsi_stream(br#"{"GSI":{"KVP":{"240":101,"250":1}}}"#),
            None
        );
    }

    fn virtual_iface_full(
        vid: &str,
        pid: &str,
        usage_page: u16,
        usage: u16,
        in_len: u16,
        out_len: u16,
        feat_len: u16,
        interface_no: Option<u8>,
    ) -> Interface {
        let mut interface = virtual_interface(vid, pid, "", usage_page, usage, in_len, out_len);
        interface.feat_len = feat_len;
        interface.dev.interface_no = interface_no;
        interface
    }

    #[test]
    fn community12_virtual_device_gates() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // 虚拟设备全量门控：43 条新协议各造一个尺寸正确的虚拟接口必须放行；
        // 除 4 条无门控协议外，1B 双向/无 Feature/无接口号的错误接口必须拒绝。
        let ungated = [
            "fractal-scape",
            "scyrox-v12l-v8s",
            "rapoo-v700diy-passive",
            "dareu-eh925-passive",
        ];
        for (id, vid, pid, page, usage, in_len, out_len, feat_len, mi) in [
            ("fractal-scape", "36BC", "0001", 0xFF00u16, 0x0001u16, 64u16, 64u16, 0u16, None),
            ("waizowl-ogm", "1915", "0728", 0xFF0A, 0x0001, 64, 64, 0, None),
            ("raigor-mouse", "1EA7", "0066", 0xFFB5, 0x0001, 8, 8, 0, None),
            ("havit-dexp-ff0f", "32C2", "0027", 0xFF0F, 0x0001, 32, 16, 0, None),
            ("elan-000a-passive", "04F3", "026F", 0x000A, 0x0000, 32, 0, 0, None),
            ("dareu-togran", "260D", "0042", 0x000C, 0x0001, 0, 0, 65, None),
            ("keychron-nape", "3434", "0440", 0xFF60, 0x0061, 33, 33, 0, None),
            ("hyperx-cloud2-kingston", "0951", "1718", 0x0000, 0x0000, 64, 62, 0, None),
            ("poly-bt600", "047F", "02EE", 0xFFA2, 0x0003, 64, 64, 0, None),
            ("xiaomi-mouse2", "2717", "5111", 0xFFEF, 0x0000, 0, 0, 64, None),
            ("royal-kludge-mg6pro", "2E3C", "00A6", 0x0000, 0x0001, 65, 65, 0, None),
            ("niceboy-zircon", "331A", "502D", 0x0001, 0x0000, 33, 33, 0, None),
            ("ajazz-5c2f", "249A", "5C2F", 0x0000, 0x0000, 33, 33, 0, Some(2)),
            ("hyperx-pulsefire-wireless", "03F0", "028E", 0xFF00, 0x0000, 64, 64, 0, None),
            ("astro-a30-f2", "9886", "0062", 0xFF03, 0x0001, 271, 271, 0, None),
            ("razer-avnera-headset", "1532", "051E", 0xFF00, 0x0001, 0, 0, 64, None),
            ("razer-barracuda-2-4", "1532", "053C", 0xFF00, 0x0000, 64, 64, 0, None),
            ("razer-kraken-v4", "1532", "056B", 0xFF14, 0x0001, 64, 64, 0, None),
            ("rog-strix-go-wired", "0B05", "18D7", 0xFF00, 0x0001, 0, 0, 23, Some(3)),
            ("roccat-kone-pro-air", "1E7D", "2C8E", 0x0000, 0x0000, 65, 65, 0, None),
            ("roccat-kone-xp-air", "1E7D", "2CB2", 0xFF03, 0xFF00, 0, 0, 30, Some(2)),
            ("roccat-syn-max-air", "1E7D", "3A3F", 0xFF00, 0x0001, 64, 64, 0, None),
            ("razer-barracuda-x-2022-ys", "1532", "054E", 0xFF00, 0x0000, 64, 64, 0, None),
            ("jbl-quantum-hidv3", "0ECB", "2125", 0xFF12, 0x0000, 16, 0, 11, None),
            ("ninjutso-ten-sora3", "093A", "EB01", 0xFF01, 0x0001, 0, 0, 16, None),
            ("sprime-pm1", "1915", "AC1C", 0xFFA0, 0x0001, 0, 0, 32, None),
            ("pulsar-fusion2", "3710", "3402", 0xFFFF, 0x0001, 0, 0, 65, None),
            ("pulsar-b4", "3710", "5405", 0x0001, 0x0000, 65, 65, 0, None),
            ("scyrox-v12l-v8s", "395A", "0004", 0xFF00, 0x0002, 64, 64, 0, None),
            ("8bitdo-retro87", "2DC8", "202E", 0xFFA0, 0x0001, 64, 64, 0, None),
            ("gamesir-sapjoy", "3537", "100E", 0xFFA0, 0x0000, 64, 32, 0, None),
            ("eweadn-a5pro", "258A", "0136", 0xFF02, 0x0002, 0, 0, 520, None),
            ("asus-tuf-h3", "0B05", "1963", 0xFF00, 0x0000, 0, 0, 64, None),
            ("maono-microphone", "352F", "040E", 0x000C, 0x0001, 64, 64, 0, Some(3)),
            ("keychron-k5max", "3434", "0A50", 0xFF60, 0x0061, 33, 33, 0, None),
            ("keychron-k10he", "3434", "0EA0", 0xFF60, 0x0061, 33, 33, 0, None),
            ("rapoo-v700diy-passive", "24AE", "4824", 0xFF00, 0x0000, 64, 0, 0, None),
            ("dareu-eh925-passive", "260D", "2033", 0x008C, 0x0001, 64, 0, 0, None),
            ("vgn-siren-v2", "391D", "0003", 0x008C, 0x0001, 13, 65, 0, None),
            ("valkyrie-vk-m3-lite-wired", "249A", "5C2E", 0xFF01, 0x0010, 33, 33, 0, None),
            ("orbital-pathfinder", "1915", "0746", 0xFF0A, 0x0001, 65, 65, 0, None),
            ("rawm-mouse", "1915", "2346", 0xFF00, 0x0000, 65, 65, 0, None),
            ("turtle-beach-stealth-pro", "10F5", "229B", 0xFF13, 0x0001, 16, 62, 0, None),
        ] {
            let profile = &table[id];
            let good = virtual_iface_full(vid, pid, page, usage, in_len, out_len, feat_len, mi);
            assert!(profile_interface_ok(profile, &good), "{id} 应放行正确虚拟接口");
            if !ungated.contains(&id) {
                let bad = virtual_iface_full(vid, pid, 0xFF00, 1, 1, 1, 0, None);
                assert!(!profile_interface_ok(profile, &bad), "{id} 应拒绝错误尺寸接口");
            }
        }
        // Orbital 的镜像 usage（0001:FF0A）也放行，其它页拒绝。
        let orbital = &table["orbital-pathfinder"];
        assert!(profile_interface_ok(
            orbital,
            &virtual_iface_full("1915", "0746", 0x0001, 0xFF0A, 65, 65, 0, None)
        ));
        assert!(!profile_interface_ok(
            orbital,
            &virtual_iface_full("1915", "0746", 0xFF00, 0x0001, 65, 65, 0, None)
        ));
        // AJAZZ 5C2F 与 Valkyrie 5C2E 共享 VID：接口号/尺寸不对不得互相放行。
        let ajazz = &table["ajazz-5c2f"];
        assert!(!profile_interface_ok(
            ajazz,
            &virtual_iface_full("249A", "5C2F", 0x0000, 0, 33, 33, 0, Some(1))
        ));
        // GameSir：Feature 非 0 或输出不是 32B 拒绝。
        let gamesir = &table["gamesir-sapjoy"];
        assert!(!profile_interface_ok(
            gamesir,
            &virtual_iface_full("3537", "100E", 0xFFA0, 0, 64, 32, 16, None)
        ));
        assert!(!profile_interface_ok(
            gamesir,
            &virtual_iface_full("3537", "100E", 0xFFA0, 0, 64, 64, 0, None)
        ));
    }

    #[test]
    fn community12_virtual_device_reports() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");

        // Fractal Scape：64B report 02，请求 02 F1 21，回包 [15] 电量、[19]=1 已连接、[23]=1 充电。
        let fractal = &table["fractal-scape"];
        let request = prepare_request_frame(fractal, &fractal.request.payload, 64).unwrap();
        assert_eq!(request.len(), 64);
        assert_eq!(&request[..3], &[0x02, 0xF1, 0x21]);
        let mut report = vec![0u8; 64];
        report[..4].copy_from_slice(&[0x02, 0xF1, 0x21, 0x00]);
        report[15] = 73;
        report[19] = 1;
        assert_eq!(parse_report(fractal, &report, false), (Some(73), false));
        report[23] = 1;
        assert_eq!(parse_report(fractal, &report, false), (Some(73), true));
        report[23] = 0;
        report[15] = 0; // min=1：0 非法
        assert_eq!(parse_report(fractal, &report, false).0, None);
        report[15] = 101;
        assert_eq!(parse_report(fractal, &report, false).0, None);
        report[15] = 73;
        report[19] = 0; // 未连接/关机
        assert_eq!(parse_report(fractal, &report, false).0, None);
        report[19] = 1;
        report[2] = 0x22; // 标记不符
        assert_eq!(parse_report(fractal, &report, false).0, None);
        assert_eq!(parse_report(fractal, &report[..15], false).0, None);

        // Pulsar B4 邮箱：65B，B4 [1] 电量、[5]=0x40、[6] 充电。
        let b4 = &table["pulsar-b4"];
        let request = prepare_request_frame(b4, &b4.request.payload, 65).unwrap();
        assert_eq!(request.len(), 65);
        assert_eq!(&request[..2], &[0x00, 0xB4]);
        let mut report = vec![0u8; 65];
        report[0] = 0xB4;
        report[1] = 68;
        report[5] = 0x40;
        report[6] = 1;
        assert_eq!(parse_report(b4, &report, false), (Some(68), true));
        report[6] = 0;
        assert_eq!(parse_report(b4, &report, false), (Some(68), false));
        report[5] = 0; // 标记缺失
        assert_eq!(parse_report(b4, &report, false).0, None);
        report[5] = 0x40;
        report[1] = 101;
        assert_eq!(parse_report(b4, &report, false).0, None);
        assert_eq!(parse_report(b4, &report[..6], false).0, None);

        // Scyrox V12L/V8s：请求 08 2E + sum8 校验；回包 08 2E … [4] 电量 [5] 充电 [6]=1 在线。
        let scyrox = &table["scyrox-v12l-v8s"];
        let request = prepare_request_frame(scyrox, &scyrox.request.payload, 64).unwrap();
        assert_eq!(request.len(), 64);
        assert_eq!(&request[..2], &[0x08, 0x2E]);
        assert_eq!(request[63], 0x36); // 0x08+0x2E
        let mut report = vec![0u8; 64];
        report[..2].copy_from_slice(&[0x08, 0x2E]);
        report[4] = 77;
        report[5] = 1;
        report[6] = 1;
        assert_eq!(parse_report(scyrox, &report, false), (Some(77), true));
        report[5] = 0;
        assert_eq!(parse_report(scyrox, &report, false), (Some(77), false));
        report[6] = 0; // 离线
        assert_eq!(parse_report(scyrox, &report, false).0, None);
        report[6] = 1;
        report[4] = 0; // min=1：0% 拒绝
        assert_eq!(parse_report(scyrox, &report, false).0, None);
        report[4] = 101;
        assert_eq!(parse_report(scyrox, &report, false).0, None);
        assert_eq!(parse_report(scyrox, &report[..63], false).0, None);

        // 被动协议走 parse_report 分派：雷柏 V700DIY 与 DAREU EH925。
        let rapoo = &table["rapoo-v700diy-passive"];
        assert_eq!(
            parse_report(rapoo, &[0xBD, 0x01, 0x00, 0x07, 0x00, 0x46, 0x00, 0x02, 0x54], false),
            (Some(84), true)
        );
        assert_eq!(
            parse_report(rapoo, &[0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x32], false),
            (Some(50), true)
        );
        assert_eq!(
            parse_report(rapoo, &[0xBD, 0x02, 0, 0, 0, 0, 0, 0x01, 50], false),
            (None, false)
        );
        let dareu = &table["dareu-eh925-passive"];
        assert_eq!(
            parse_report(dareu, &[0x02, 0x12, 0x01, 0x00, 65], false),
            (Some(65), false)
        );
        assert_eq!(
            parse_report(dareu, &[0x02, 0x10, 0x01, 0x00, 65], false),
            (None, false)
        );
        assert_eq!(
            parse_report(dareu, &[0x02, 0x12, 0x01, 0x00, 0], false),
            (None, false)
        );
    }

    #[test]
    fn eweadn_and_sonix_validate_status_byte_before_level() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let seen = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
        let sink = seen.clone();
        let guard = crate::diag::activate(
            Rc::new(move |event| {
                if let crate::diag::DiagEvent::ParseReject { profile, reason } = event {
                    sink.borrow_mut().push((profile, reason));
                }
            }),
            Vec::new(),
            std::time::Instant::now() + std::time::Duration::from_secs(1),
            Arc::new(AtomicBool::new(false)),
        );
        let (table, errors) = vxe_core::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in ["eweadn-x87", "sonix-keyboard"] {
            let profile = &table[id];
            let mut ok = vec![0u8; 33];
            ok[..5].copy_from_slice(&[0x00, 0x20, 0x01, 0x00, 100]);
            ok[32] = 0x21;
            assert_eq!(parse_report(profile, &ok, false), (Some(100), false), "{id}");
            let mut bad = vec![0u8; 33];
            bad[..4].copy_from_slice(&[0x00, 0x55, 0x01, 0x00]);
            bad[4] = 100;
            bad[32] = 0x21;
            assert_eq!(parse_report(profile, &bad, false).0, None, "{id}");
        }
        drop(guard);
        let seen = seen.borrow();
        for id in ["eweadn-x87", "sonix-keyboard"] {
            let reasons: Vec<&str> = seen
                .iter()
                .filter(|(profile, _)| profile == id)
                .map(|(_, reason)| reason.as_str())
                .collect();
            assert!(
                reasons.iter().all(|reason| reason.starts_with("状态不符")),
                "{id}: {reasons:?}"
            );
            assert!(
                reasons
                    .iter()
                    .any(|reason| reason.contains("0x55") && reason.contains("0x20")),
                "{id}: {reasons:?}"
            );
        }
    }

    #[test]
    fn user_field_logs_replay_through_fixed_gates_and_parsers() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let seen = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
        let sink = seen.clone();
        let guard = crate::diag::activate(
            Rc::new(move |event| {
                if let crate::diag::DiagEvent::ParseReject { profile, reason } = event {
                    sink.borrow_mut().push((profile, reason));
                }
            }),
            Vec::new(),
            std::time::Instant::now() + std::time::Duration::from_secs(1),
            Arc::new(AtomicBool::new(false)),
        );
        let (table, errors) = vxe_core::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");

        // 2026-12-20 X87 日志原帧：0C45:FEFE 回包 00 55 01 00…21（[4]=0），旧版误报电量越界。
        let mut x87 = vec![0u8; 33];
        x87[..4].copy_from_slice(&[0x00, 0x55, 0x01, 0x00]);
        x87[32] = 0x21;
        assert_eq!(parse_report(&table["eweadn-x87"], &x87, false).0, None);
        let mut x87_ok = vec![0u8; 33];
        x87_ok[..5].copy_from_slice(&[0x00, 0x20, 0x01, 0x00, 0x64]);
        x87_ok[32] = 0x21;
        assert_eq!(
            parse_report(&table["eweadn-x87"], &x87_ok, false),
            (Some(100), false)
        );

        // 2026-12-20「VXE R1」日志（实为 ATK 烈空 U2）：373B:10C9 COL05 17/17 回包 80% 未充电；
        // 同日志 COL04 20/20 写入失败（0x80070001），门控只放行 17/17。
        let u2 = [
            0x08, 0x04, 0x00, 0x00, 0x00, 0x02, 0x50, 0x00, 0x0F, 0x86, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x62,
        ];
        assert_eq!(
            parse_report(&table["vxe-v3-nk"], &u2, false),
            (Some(80), false)
        );
        let v3nk = &table["vxe-v3-nk"];
        assert!(!profile_interface_ok(
            v3nk,
            &virtual_interface("373B", "10C9", "NK mouse NANO dongle", 0xFF02, 0x0002, 20, 20)
        ));
        assert!(profile_interface_ok(
            v3nk,
            &virtual_interface("373B", "10C9", "NK mouse NANO dongle", 0xFF02, 0x0002, 17, 17)
        ));

        // 2026-12-20 V9 PRO 日志：291D:385D 枚举不带产品串时门控拒绝（旧版 absent 根因），
        // 带「MCHOSE V9 PRO」放行，且该协议枚举时必须读产品串。
        let v9 = &table["mchose-v9-headset"];
        assert!(profile_needs_product_strings(v9));
        assert!(!profile_interface_ok(
            v9,
            &virtual_interface("291D", "385D", "", 0xFF90, 0x0001, 64, 64)
        ));
        assert!(profile_interface_ok(
            v9,
            &virtual_interface("291D", "385D", "MCHOSE V9 PRO", 0xFF90, 0x0001, 64, 64)
        ));

        // 2026-12-21「AULA HERO 68 Air」日志（实为前行者 X98 Pro）：372E:106C 身份分片原样回放，
        // sync 2..6 与逐片校验和均来自现场日志；重组后 UUID 14 00 00 00 00 03 须放行。
        let frag1: [u8; 20] = [
            0x09, 0x66, 0x05, 0x81, 0x0E, 0x82, 0x01, 0x00, 0x01, 0x00, 0x06, 0x14, 0x00, 0x00,
            0x00, 0x00, 0x03, 0x00, 0x00, 0x9B,
        ];
        let mut frag2 = [0u8; 20];
        frag2[..5].copy_from_slice(&[0x09, 0x66, 0x05, 0x82, 0x8E]);
        frag2[19] = 0x7B;
        let mut frag3 = [0u8; 20];
        frag3[..5].copy_from_slice(&[0x09, 0x66, 0x85, 0x03, 0x0E]);
        frag3[19] = 0xFC;
        let mut frag4 = [0u8; 20];
        frag4[..5].copy_from_slice(&[0x09, 0x66, 0x85, 0x04, 0x8E]);
        frag4[19] = 0x7D;
        let mut frag5 = [0u8; 20];
        frag5[..5].copy_from_slice(&[0x09, 0x66, 0x85, 0x85, 0x07]);
        frag5[11] = 0x55;
        frag5[12] = 0xCC;
        let mut identity = Vec::new();
        for (index, wire) in [frag1, frag2, frag3, frag4, frag5].iter().enumerate() {
            let (total, current, sync, payload) =
                hero_parse_fragment(wire).expect("field fragment parses");
            assert_eq!(
                (total, current, sync),
                (5, (index + 1) as u8, (index + 2) as u8)
            );
            identity.extend_from_slice(&payload);
        }
        assert_eq!(identity.len(), 63);
        assert_eq!(&identity[6..12], &[0x14, 0, 0, 0, 0, 0x03]);
        assert!(hero_identity_ok(&identity));
        // 身份通过后才会发的 87 电量查询：45% 未充电（上游 myfinder 用户实测值之一）。
        let mut battery = [0u8; 63];
        battery[..8].copy_from_slice(&[0x87, 0, 0, 1, 0, 2, 45, 0]);
        let sum: u8 = battery[..62]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        battery[62] = 0xFFu8.wrapping_sub(sum.wrapping_add(0x09));
        assert_eq!(hero_battery_from_packet(&battery), Some((45, false)));

        drop(guard);
        let seen = seen.borrow();
        let reasons: Vec<&str> = seen
            .iter()
            .filter(|(profile, _)| profile == "eweadn-x87")
            .map(|(_, reason)| reason.as_str())
            .collect();
        assert!(
            reasons
                .iter()
                .any(|reason| reason.starts_with("状态不符")
                    && reason.contains("0x55")
                    && reason.contains("0x20")),
            "{reasons:?}"
        );
        assert!(
            !reasons.iter().any(|reason| reason.contains("电量越界")),
            "{reasons:?}"
        );
    }

    #[test]
    fn diagnostics_records_parse_rejection_reasons() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        let seen = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink_seen = seen.clone();
        let guard = crate::diag::activate(
            Rc::new(move |event| {
                if let crate::diag::DiagEvent::ParseReject { reason, .. } = event {
                    sink_seen.borrow_mut().push(reason);
                }
            }),
            Vec::new(),
            std::time::Instant::now() + std::time::Duration::from_secs(1),
            Arc::new(AtomicBool::new(false)),
        );
        let (table, _) = vxe_core::battery::profiles::load(&[]);
        let mut profile = table["vxe-v3-nk"].clone();
        profile.response.transform = vxe_core::battery::profiles::ByteTransform::None;
        profile.response.checksum = None;
        profile.response.min_length = 7;
        profile.response.exact_length = None;
        profile.response.markers = vec![(0, 0x08)];
        // marker mismatch
        assert_eq!(
            parse_report(&profile, &[0x09, 0x04, 0x00, 0x00, 0x00, 0x02, 0x32, 0x00], false).0,
            None
        );
        profile.response.markers.clear();
        // status mismatch (status offset 2 expects 0)
        assert_eq!(
            parse_report(&profile, &[0x08, 0x04, 0x01, 0x00, 0x00, 0x02, 0x32, 0x00], false).0,
            None
        );
        // level out of range
        assert_eq!(
            parse_report(&profile, &[0x08, 0x04, 0x00, 0x00, 0x00, 0x02, 0x7B, 0x00], false).0,
            None
        );
        // too short
        assert_eq!(parse_report(&profile, &[0x08, 0x04, 0x00], false).0, None);
        // checksum mismatch
        profile.response.checksum = Some(vxe_core::battery::profiles::ChecksumSpec {
            algo: vxe_core::battery::profiles::ChecksumAlgo::Sum8,
            start: 0,
            end: 7,
            target: 7,
            endian: vxe_core::battery::profiles::ChecksumEndian::Little,
            out: vxe_core::battery::profiles::ChecksumOut::Raw,
            base: None,
            zero_target: false,
        });
        assert_eq!(
            parse_report(&profile, &[0x08, 0x04, 0x00, 0x00, 0x00, 0x02, 0x32, 0x00], false).0,
            None
        );
        drop(guard);
        let reasons = seen.borrow();
        assert!(reasons.iter().any(|r| r.starts_with("标记不符")), "{reasons:?}");
        assert!(reasons.iter().any(|r| r.starts_with("状态不符")), "{reasons:?}");
        assert!(reasons.iter().any(|r| r.starts_with("电量越界")), "{reasons:?}");
        assert!(reasons.iter().any(|r| r.starts_with("长度不符")), "{reasons:?}");
        assert!(reasons.iter().any(|r| r.starts_with("校验失败")), "{reasons:?}");
    }

    #[test]
    fn diagnostics_records_feature_and_raw_io_without_active_collector() {
        // 未激活采集器时钩子必须是空操作，不产生事件也不改变结果。
        assert!(!crate::diag::enabled());
        assert!(!crate::diag::should_abort());
        assert!(crate::diag::remaining_ms().is_none());
    }

    #[test]
    fn iton_l8_air_parses_direct_frame_bc_bd_and_tlvs() {
        let mut raw = [0u8; 64];
        raw[..4].copy_from_slice(&[0xA1, 0x02, 0x25, 55]);
        assert_eq!(parse_iton_l8_air(&raw), (Some(55), false));
        raw[3] = 0xBC;
        assert_eq!(parse_iton_l8_air(&raw), (Some(LEVEL_UNKNOWN_CHARGING), true));
        raw[3] = 0xBD;
        assert_eq!(parse_iton_l8_air(&raw), (Some(100), false));
        raw[3] = 0;
        assert_eq!(parse_iton_l8_air(&raw), (None, false));
        // 直接 25 帧要求 tag 之后全 0。
        raw[3] = 50;
        raw[10] = 1;
        assert_eq!(parse_iton_l8_air(&raw), (None, false));
        // 长度不足 / 帧头不符直接拒绝。
        assert_eq!(parse_iton_l8_air(&raw[..63]), (None, false));
        raw[0] = 0xA0;
        raw[10] = 0;
        assert_eq!(parse_iton_l8_air(&raw), (None, false));

        // A1 02 04 TLV：从偏移 5 走 (02 11) 长度 4，再读 (02 25) 电量。
        let mut tlv = [0u8; 64];
        tlv[..4].copy_from_slice(&[0xA1, 0x02, 0x04, 0x00]);
        tlv[5..11].copy_from_slice(&[0x02, 0x11, 0x01, 0x02, 0x00, 0x00]);
        tlv[11..14].copy_from_slice(&[0x02, 0x25, 77]);
        assert_eq!(parse_iton_l8_air(&tlv), (Some(77), false));
        tlv[13] = 0xBC;
        assert_eq!(parse_iton_l8_air(&tlv), (Some(LEVEL_UNKNOWN_CHARGING), true));

        // 偏移 5 不是合法标签时回退到偏移 6 起走。
        let mut alt = [0u8; 64];
        alt[..4].copy_from_slice(&[0xA1, 0x02, 0x04, 0x00]);
        alt[5] = 0x99;
        alt[6..9].copy_from_slice(&[0x02, 0x26, 0x01]);
        alt[9..12].copy_from_slice(&[0x02, 0x25, 0xBD]);
        assert_eq!(parse_iton_l8_air(&alt), (Some(100), false));

        // 重复 0x25 标签视为无效帧。
        let mut dup = [0u8; 64];
        dup[..4].copy_from_slice(&[0xA1, 0x02, 0x04, 0x00]);
        dup[5..8].copy_from_slice(&[0x02, 0x25, 50]);
        dup[8..11].copy_from_slice(&[0x02, 0x25, 60]);
        assert_eq!(parse_iton_l8_air(&dup), (None, false));
    }

    #[test]
    fn iton_l8_air_profile_end_to_end_parse_report() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["iton-l8-air"];
        let mut tlv = [0u8; 64];
        tlv[..4].copy_from_slice(&[0xA1, 0x02, 0x04, 0x00]);
        tlv[5..11].copy_from_slice(&[0x02, 0x11, 0x01, 0x02, 0x00, 0x00]);
        tlv[11..14].copy_from_slice(&[0x02, 0x25, 0x61]);
        assert_eq!(parse_report(profile, &tlv, false), (Some(97), false));
        tlv[13] = 0xBC;
        assert_eq!(
            parse_report(profile, &tlv, false),
            (Some(LEVEL_UNKNOWN_CHARGING), true)
        );
        tlv[13] = 0xBD;
        assert_eq!(parse_report(profile, &tlv, false), (Some(100), false));
        let mut direct = [0u8; 64];
        direct[..4].copy_from_slice(&[0xA1, 0x02, 0x25, 0x2A]);
        assert_eq!(parse_report(profile, &direct, false), (Some(42), false));
        assert_eq!(parse_report(profile, &direct[..16], false).0, None);
    }

    #[test]
    fn matching_result_maps_unknown_charging_sentinel() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let result = super::matching_result(
            &table["sonix-keyboard"],
            &[LEVEL_UNKNOWN_CHARGING],
            true,
            profiles::Pick::Last,
        );
        assert_eq!(result.state, vxe_core::battery::BatteryState::Ok);
        assert_eq!(result.level, None);
        assert!(result.charging);
    }

    #[test]
    fn wired_identity_and_instance_gates() {
        let mut spec = vxe_core::battery::DeviceSpec::default();
        spec.vid = "369B".into();
        spec.wired_pid = "0053".into();
        assert_eq!(wired_identity(&spec), ("369B", "0053"));
        spec.wired_vid = "20DD".into();
        spec.wired_pid = "5127".into();
        assert_eq!(wired_identity(&spec), ("20DD", "5127"));

        // 有线 PID 接口不依赖接收器绑定实例即可命中；接收器仍按实例严格匹配。
        spec.instance = "recv-2".into();
        let wired = virtual_interface("20DD", "5127", "", 0xFF00, 1, 64, 64).dev;
        assert!(matches_instance_for(&wired, &spec));
        let mut receiver = virtual_interface("20BC", "5127", "", 0xFF00, 1, 64, 64).dev;
        receiver.instance = "recv-1".into();
        assert!(!matches_instance_for(&receiver, &spec));
        spec.instance = "recv-1".into();
        assert!(matches_instance_for(&receiver, &spec));
        spec.instance = "recv-2".into();
        assert!(!matches_instance_for(&receiver, &spec));

        assert!(usb_instance_has(r"usb\vid_20dd&pid_5127\abc", "20DD", "5127"));
        assert!(!usb_instance_has(r"bthle\vid_20dd&pid_5127", "20DD", "5127"));
        assert!(!usb_instance_has(r"usb\vid_20dd&pid_9999", "20DD", "5127"));
        assert!(is_bluetooth_instance(r"bthle\dev_1"));
        assert!(is_bluetooth_instance(r"bthenum\dev_1"));
        assert!(!is_bluetooth_instance(r"usb\vid_20dd&pid_5127"));
        assert!(is_usb_instance(r"usb\vid_20dd&pid_5127"));
        assert!(!is_usb_instance(r"bthenum\dev_1"));
        let bt_hid_child = super::PnpEntry {
            id: r"hid\vid_20dd&pid_5127\abc".into(),
            name: String::new(),
            bluetooth: true,
            parent: String::new(),
        };
        assert!(!super::usb_entry_has(&bt_hid_child, "20DD", "5127"));
        assert!(!super::usb_entry_has_vendor(&bt_hid_child, "20DD"));
        let usb_node = super::PnpEntry {
            id: r"usb\vid_20dd&pid_5127\abc".into(),
            name: String::new(),
            bluetooth: false,
            parent: String::new(),
        };
        assert!(super::usb_entry_has(&usb_node, "20DD", "5127"));
        assert!(super::usb_entry_has_vendor(&usb_node, "20DD"));
        let mut levels = std::collections::HashMap::new();
        assert_eq!(
            super::normalize_delux_m800_level(&mut levels, r"dev-a\path", 55, false),
            (55, false)
        );
        assert_eq!(
            super::normalize_delux_m800_level(&mut levels, r"dev-a\path", 100, true),
            (55, true)
        );
        assert_eq!(
            super::normalize_delux_m800_level(&mut levels, r"dev-b\path", 100, true),
            (100, true),
            "另一台设备首次满电不应复用 dev-a 的缓存"
        );
    }

    #[test]
    fn sonix_family_retries_a_silent_first_query() {
        let (table, errors) = vxe_core::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(retries_silent(&table["sonix-keyboard"]));
        assert!(retries_silent(&table["eweadn-x87"]));
        assert!(!retries_silent(&table["compx-report8"]));
        assert!(!retries_silent(&table["vxe-v3-nk"]));
    }

    #[test]
    fn plan12c_new_profiles_parse_reports() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // Logitech PRO X 2 legacy Centurion：51 08 … → 51 0B … 04，[10] 电量、[12]==2 充电。
        let mut raw = [0u8; 64];
        raw[0] = 0x51;
        raw[1] = 0x0B;
        raw[8] = 0x04;
        raw[10] = 77;
        raw[12] = 0x02;
        assert_eq!(
            parse_report(&table["logitech-pro-x2-lightspeed"], &raw, false),
            (Some(77), true)
        );
        raw[12] = 0x00;
        assert_eq!(
            parse_report(&table["logitech-pro-x2-lightspeed"], &raw, false),
            (Some(77), false)
        );
        raw[10] = 101;
        assert_eq!(
            parse_report(&table["logitech-pro-x2-lightspeed"], &raw, false).0,
            None
        );

        // Semico AA 55 CC 33 0E：[6] 电量、[7] 状态 1..3。
        let mut semico = [0u8; 65];
        semico[6] = 58;
        semico[7] = 1;
        assert_eq!(
            parse_report(&table["semico-keyboard"], &semico, false),
            (Some(58), false)
        );
        semico[7] = 0;
        assert_eq!(parse_report(&table["semico-keyboard"], &semico, false).0, None);

        // SONiX 65B：回包 20 01 00 LL。
        let mut sonix = [0u8; 65];
        sonix[1] = 0x20;
        sonix[2] = 0x01;
        sonix[4] = 80;
        assert_eq!(
            parse_report(&table["sonix-keyboard-65b"], &sonix, false),
            (Some(80), false)
        );
        sonix[4] = 0;
        assert_eq!(parse_report(&table["sonix-keyboard-65b"], &sonix, false).0, None);

        // I-CHIP：0A 05 回包，[14] 电量。
        let mut ichip = [0u8; 64];
        ichip[0] = 0x0A;
        ichip[1] = 0x05;
        ichip[14] = 64;
        assert_eq!(
            parse_report(&table["ichip-keyboard"], &ichip, false),
            (Some(64), false)
        );
        ichip[0] = 0x0B;
        assert_eq!(parse_report(&table["ichip-keyboard"], &ichip, false).0, None);

        // Machenike L7：51 06 回包，[11] 电量、[12]==1 充电。
        let mut mac = [0u8; 21];
        mac[0] = 0x51;
        mac[1] = 0x06;
        mac[4] = 0x8A;
        mac[5] = 0x24;
        mac[6] = 0x4E;
        mac[7] = 0xFF;
        mac[11] = 55;
        mac[12] = 1;
        assert_eq!(parse_report(&table["machenike-l7"], &mac, false), (Some(55), true));
        mac[7] = 0x00;
        assert_eq!(parse_report(&table["machenike-l7"], &mac, false).0, None);
    }

    #[test]
    fn plan12f_new_profiles_parse_reports() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // Evision 鼠标：04 … 1A 02 请求，回包 [7]=0 [8] 电量 [9] 充电。
        let mut evision = [0u8; 64];
        evision[7] = 0;
        evision[8] = 55;
        evision[9] = 1;
        assert_eq!(
            parse_report(&table["evision-mouse"], &evision, false),
            (Some(55), true)
        );
        evision[7] = 1;
        assert_eq!(parse_report(&table["evision-mouse"], &evision, false).0, None);

        // ROG 键盘直连：00 12 01 → 回包 12 01，[6] 电量 [9]==1 充电。
        let mut rog = [0u8; 64];
        rog[1] = 0x12;
        rog[2] = 0x01;
        rog[6] = 60;
        rog[9] = 1;
        assert_eq!(
            parse_report(&table["asus-rog-keyboard"], &rog, false),
            (Some(60), true)
        );
        rog[2] = 0;
        assert_eq!(parse_report(&table["asus-rog-keyboard"], &rog, false).0, None);

        // AULA HERO 68 XS 有线：09 87 00 00 01 00 02 LL F…。
        let mut aula = [0u8; 64];
        aula[..7].copy_from_slice(&[0x09, 0x87, 0x00, 0x00, 0x01, 0x00, 0x02]);
        aula[7] = 70;
        aula[8] = 0x10;
        assert_eq!(
            parse_report(&table["aula-hero68-xs"], &aula, false),
            (Some(70), true)
        );
        aula[1] = 0x88;
        assert_eq!(parse_report(&table["aula-hero68-xs"], &aula, false).0, None);

        // Glorious Model I 2 被动 06 FB 帧。
        let mut glorious = [0u8; 8];
        glorious[0] = 6;
        glorious[1] = 0xFB;
        glorious[2] = 77;
        assert_eq!(
            parse_report(&table["glorious-model-i2-passive"], &glorious, false),
            (Some(77), false)
        );
        glorious[1] = 0xFA;
        assert_eq!(
            parse_report(&table["glorious-model-i2-passive"], &glorious, false).0,
            None
        );
    }

    #[test]
    fn plan12g_new_profiles_parse_reports() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // MCHOSE 反码 FF01：整包取反后 [1]=06 回显、[2..4]=配对 VID、[11] 电量 [12] 充电。
        let mut mchose = [0xFFu8; 65];
        mchose[0] = 0x12;
        mchose[1] = 0xF9;
        mchose[2] = 0x37 ^ 0xFF;
        mchose[3] = 0x38 ^ 0xFF;
        mchose[11] = 44 ^ 0xFF;
        mchose[12] = 1 ^ 0xFF;
        assert_eq!(
            parse_report(&table["mchose-inverted-ff01"], &mchose, false),
            (Some(44), true)
        );
        mchose[12] = 0xFF;
        assert_eq!(
            parse_report(&table["mchose-inverted-ff01"], &mchose, false).1,
            false
        );
        // 休眠帧：取反后 payload 全零（原始 [2..=12] 全 0xFF）→ 拒绝。
        let mut sleeping = [0xFFu8; 65];
        sleeping[0] = 0x12;
        sleeping[1] = 0xF9;
        assert_eq!(
            parse_report(&table["mchose-inverted-ff01"], &sleeping, false).0,
            None
        );
        // 配对 VID 不符也拒绝。
        mchose[2] = 0x00;
        assert_eq!(
            parse_report(&table["mchose-inverted-ff01"], &mchose, false).0,
            None
        );

        // Jabra GNP：05 00 <from> 20 C8 12 02 <flags> <percent>，[7] bit0 充电、[8] 电量。
        let mut jabra = [0u8; 64];
        jabra[..9].copy_from_slice(&[0x05, 0x00, 0x08, 0x20, 0xC8, 0x12, 0x02, 0x01, 0x42]);
        assert_eq!(parse_report(&table["jabra-gnp-headset"], &jabra, false), (Some(66), true));
        jabra[2] = 0x04;
        assert_eq!(parse_report(&table["jabra-gnp-headset"], &jabra, false), (Some(66), true));
        jabra[2] = 0x06;
        assert_eq!(parse_report(&table["jabra-gnp-headset"], &jabra, false).0, None);

        // 容源鼠标槽：F7 回包 [0]=0、[3] 鼠标电量、[5]=0 在线。
        let mut rongyuan = [0u8; 64];
        rongyuan[3] = 42;
        rongyuan[5] = 0;
        assert_eq!(
            parse_report(&table["rongyuan-mouse"], &rongyuan, false),
            (Some(42), false)
        );
        rongyuan[5] = 1;
        assert_eq!(parse_report(&table["rongyuan-mouse"], &rongyuan, false).0, None);

        // Realtek ODM：B4 回包 [20] 低 7 位电量 + bit7 充电。
        let mut moto = [0u8; 64];
        moto[0] = 0xB4;
        moto[20] = 0x80 | 55;
        assert_eq!(
            parse_report(&table["motospeed-realtek"], &moto, false),
            (Some(55), true)
        );
        moto[20] = 55;
        assert_eq!(
            parse_report(&table["motospeed-realtek"], &moto, false),
            (Some(55), false)
        );
    }

    #[test]
    fn mchose_g7_reply_skips_report_id_prefix_and_reads_markers_level_charging() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["mchose-g7"];
        assert_eq!(profile.request.out_len, Some(65));
        assert_eq!(profile.request.in_len, Some(65));
        assert!(profile.request.read_matching);
        // 2026-12-25 用户日志 65B 回包：00(report ID) AA 30 A5 0B 0A 01 01 01 2E 00 ...
        let mut report = [0u8; 65];
        report[..11].copy_from_slice(&[
            0x00, 0xAA, 0x30, 0xA5, 0x0B, 0x0A, 0x01, 0x01, 0x01, 0x2E, 0x00,
        ]);
        assert_eq!(parse_report(profile, &report, false), (Some(46), false));
        report[10] = 1;
        assert_eq!(parse_report(profile, &report, false), (Some(46), true));
        report[1] = 0;
        assert_eq!(parse_report(profile, &report, false), (None, false));
    }

    #[test]
    fn lamzu_aurora_reports_parse_with_report_id_prefix() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // 65B 原始回包：00(report ID) A1 00 02 02 00 83 充电 电量。
        let mut report = [0u8; 65];
        report[..9].copy_from_slice(&[
            0x00, 0xA1, 0x00, 0x02, 0x02, 0x00, 0x83, 0x01, 0x5A,
        ]);
        for id in ["lamzu-maya-x", "lamzu-inca"] {
            let profile = &table[id];
            assert_eq!(profile.match_rule.usage_page, 0xFFFF, "{id}");
            assert_eq!(profile.match_rule.usage, Some(0x0000), "{id}");
            assert_eq!(profile.match_rule.interface, Some(2), "{id}");
            assert_eq!(
                parse_report(profile, &report, false),
                (Some(90), true),
                "{id}"
            );
            report[7] = 0;
            assert_eq!(
                parse_report(profile, &report, false),
                (Some(90), false),
                "{id}"
            );
            report[7] = 1;
            report[1] = 0xA4;
            assert_eq!(
                parse_report(profile, &report, false),
                (None, false),
                "{id} 休眠状态不得发布电量"
            );
            report[1] = 0xA1;
            report[6] = 0x00;
            assert_eq!(
                parse_report(profile, &report, false),
                (None, false),
                "{id} 缺 0x83 应答不得发布电量"
            );
            report[6] = 0x83;
        }
    }

    fn epos_payload(percent: u16) -> Vec<u8> {
        let mut payload = vec![0x12, 0x00, 0x03, 0x00];
        payload.extend_from_slice(&percent.to_le_bytes());
        payload
    }

    fn epos_reply_frame(from: u16, payload: &[u8]) -> Vec<u8> {
        let mut frame = vec![0u8; EPOS_REPORT_LENGTH];
        frame[..7].copy_from_slice(&[0x01, 0xEB, 0xFE, 0x01, 0x00, 0x04, 0x00]);
        frame[7..9].copy_from_slice(&from.to_le_bytes());
        frame[9..11].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        frame[11] = epos_crc8(payload);
        frame[13..13 + payload.len()].copy_from_slice(payload);
        frame
    }

    #[test]
    fn epos_capricorn_crc8_and_request_frames_match_brimdeck() {
        let payload = [0x12u8, 0x00, 0x03, 0x00];
        assert_eq!(epos_crc8(&payload), 0xA5);
        // BrimDeck 样例：device 40% / H3PRO 60% / asleep 的 CRC 分别为 0x5F / 0x5C / 0xA5。
        assert_eq!(epos_crc8(&epos_payload(40)), 0x5F);
        assert_eq!(epos_crc8(&epos_payload(60)), 0x5C);

        for (target, target_bytes) in [
            (EPOS_TARGET_DEVICE, [0x01u8, 0x00]),
            (EPOS_TARGET_HEADSET, [0x05u8, 0x00]),
        ] {
            let frame = epos_request(target);
            assert_eq!(frame.len(), 107);
            assert_eq!(&frame[..7], &[0x01, 0xEB, 0xFE, 0x01, 0x00, 0x04, 0x00][..]);
            assert_eq!(&frame[7..9], &target_bytes[..]);
            assert_eq!(
                &frame[9..17],
                &[0x04, 0x00, 0xA5, 0x00, 0x12, 0x00, 0x03, 0x00][..]
            );
            assert!(frame[17..].iter().all(|&byte| byte == 0));
        }
    }

    #[test]
    fn epos_capricorn_replies_validate_and_decode_percent() {
        // BrimDeck 样例：device target=1，from=0，40%；H3PRO 耳机 target=5，from=4，60%。
        let device = epos_reply_frame(0, &epos_payload(40));
        assert_eq!(device[11], 0x5F);
        assert_eq!(epos_parse_reply(&device, EPOS_TARGET_DEVICE), EposReply::Level(40));
        assert_eq!(epos_parse_reply(&device, EPOS_TARGET_HEADSET), EposReply::Invalid);

        let headset = epos_reply_frame(4, &epos_payload(60));
        assert_eq!(headset[11], 0x5C);
        assert_eq!(epos_parse_reply(&headset, EPOS_TARGET_HEADSET), EposReply::Level(60));
        assert_eq!(epos_parse_reply(&headset, EPOS_TARGET_DEVICE), EposReply::Invalid);

        // GSP 670 等返回精确值；0 与 100 均合法（H3PRO 20% 步进也原样返回上报值）。
        for (target, from, percent) in [
            (EPOS_TARGET_HEADSET, 4u16, 0u16),
            (EPOS_TARGET_HEADSET, 4, 75),
            (EPOS_TARGET_HEADSET, 4, 100),
            (EPOS_TARGET_DEVICE, 0, 0),
            (EPOS_TARGET_DEVICE, 0, 85),
            (EPOS_TARGET_DEVICE, 0, 100),
        ] {
            let frame = epos_reply_frame(from, &epos_payload(percent));
            assert_eq!(
                epos_parse_reply(&frame, target),
                EposReply::Level(percent as u8),
                "target={target} from={from} percent={percent}"
            );
        }

        // target=5 收到 from=1 且 len=4：接收器退回请求，判耳机未开/休眠。
        let asleep = epos_reply_frame(EPOS_TARGET_DEVICE, &[0x12, 0x00, 0x03, 0x00]);
        assert_eq!(asleep[11], 0xA5);
        assert_eq!(epos_parse_reply(&asleep, EPOS_TARGET_HEADSET), EposReply::Asleep);
        assert_eq!(epos_parse_reply(&asleep, EPOS_TARGET_DEVICE), EposReply::Invalid);

        // CRC / 帧头 / 截断逐项拒绝。
        let mut bad_crc = headset.clone();
        bad_crc[11] ^= 0x01;
        assert_eq!(epos_parse_reply(&bad_crc, EPOS_TARGET_HEADSET), EposReply::Invalid);
        let mut bad_header = headset.clone();
        bad_header[1] = 0xEC;
        assert_eq!(epos_parse_reply(&bad_header, EPOS_TARGET_HEADSET), EposReply::Invalid);
        assert_eq!(epos_parse_reply(&headset[..12], EPOS_TARGET_HEADSET), EposReply::Invalid);

        // from 不匹配：必须为 target-1（5→4、1→0）。
        assert_eq!(
            epos_parse_reply(&epos_reply_frame(3, &epos_payload(60)), EPOS_TARGET_HEADSET),
            EposReply::Invalid
        );
        assert_eq!(
            epos_parse_reply(&epos_reply_frame(4, &epos_payload(60)), EPOS_TARGET_DEVICE),
            EposReply::Invalid
        );

        // 长度不合法：奇数、小于 4、不是 6、超出回包长度。
        assert_eq!(
            epos_parse_reply(
                &epos_reply_frame(4, &[0x12, 0x00, 0x03, 0x00, 0x3C]),
                EPOS_TARGET_HEADSET
            ),
            EposReply::Invalid
        );
        assert_eq!(
            epos_parse_reply(&epos_reply_frame(4, &[0x12, 0x00]), EPOS_TARGET_HEADSET),
            EposReply::Invalid
        );
        assert_eq!(
            epos_parse_reply(
                &epos_reply_frame(4, &[0x12, 0x00, 0x03, 0x00, 0x3C, 0x00, 0x00, 0x00]),
                EPOS_TARGET_HEADSET
            ),
            EposReply::Invalid
        );
        let mut truncated = headset.clone();
        truncated.truncate(18);
        assert_eq!(epos_parse_reply(&truncated, EPOS_TARGET_HEADSET), EposReply::Invalid);

        // 电量 > 100 即使 CRC 正确也拒绝。
        for percent in [101u16, 0x00FF] {
            let frame = epos_reply_frame(4, &epos_payload(percent));
            assert_eq!(
                epos_parse_reply(&frame, EPOS_TARGET_HEADSET),
                EposReply::Invalid,
                "percent={percent}"
            );
        }

        // group / command 不是 0x12 / 0x03。
        assert_eq!(
            epos_parse_reply(
                &epos_reply_frame(4, &[0x13, 0x00, 0x03, 0x00, 0x3C, 0x00]),
                EPOS_TARGET_HEADSET
            ),
            EposReply::Invalid
        );
        assert_eq!(
            epos_parse_reply(
                &epos_reply_frame(4, &[0x12, 0x00, 0x04, 0x00, 0x3C, 0x00]),
                EPOS_TARGET_HEADSET
            ),
            EposReply::Invalid
        );
    }

    #[test]
    fn epos_capricorn_link_targets_and_either_fallback_match_brimdeck() {
        let targets = |pid: &str| epos_targets(pid).map(|plan| plan.to_vec());
        for pid in ["0303", "0089", "0300", "0301"] {
            assert_eq!(targets(pid), Some(vec![EPOS_TARGET_HEADSET]), "{pid}");
        }
        for pid in ["0101", "008A"] {
            assert_eq!(targets(pid), Some(vec![EPOS_TARGET_DEVICE]), "{pid}");
        }
        for pid in ["009E", "0102"] {
            assert_eq!(
                targets(pid),
                Some(vec![EPOS_TARGET_HEADSET, EPOS_TARGET_DEVICE]),
                "{pid}"
            );
        }
        for pid in ["009A", "00AB", "8089", "808A", "8300", "8303", "0000"] {
            assert_eq!(epos_targets(pid), None, "PID {pid} 不参与 Capricorn");
        }

        // Dongle 只问 5；Cable 只问 1。
        assert_eq!(
            epos_resolve(&[EPOS_TARGET_HEADSET], |_| EposReply::Level(60)),
            EposReply::Level(60)
        );
        assert_eq!(
            epos_resolve(&[EPOS_TARGET_HEADSET], |_| EposReply::Asleep),
            EposReply::Asleep
        );
        assert_eq!(
            epos_resolve(&[EPOS_TARGET_DEVICE], |_| EposReply::Level(40)),
            EposReply::Level(40)
        );

        // Either：5 有读数时不再问 1。
        let mut asked = Vec::new();
        let result = epos_resolve(&[EPOS_TARGET_HEADSET, EPOS_TARGET_DEVICE], |target| {
            asked.push(target);
            EposReply::Level(60)
        });
        assert_eq!(result, EposReply::Level(60));
        assert_eq!(asked, vec![EPOS_TARGET_HEADSET]);

        // Either：5 返回休眠只作暂定（ProbeOnAsleep），继续问 1。
        let mut asked = Vec::new();
        let result = epos_resolve(&[EPOS_TARGET_HEADSET, EPOS_TARGET_DEVICE], |target| {
            asked.push(target);
            if target == EPOS_TARGET_HEADSET {
                EposReply::Asleep
            } else {
                EposReply::Level(40)
            }
        });
        assert_eq!(result, EposReply::Level(40));
        assert_eq!(asked, vec![EPOS_TARGET_HEADSET, EPOS_TARGET_DEVICE]);

        // Either：5 无应答也继续问 1。
        let mut asked = Vec::new();
        let result = epos_resolve(&[EPOS_TARGET_HEADSET, EPOS_TARGET_DEVICE], |target| {
            asked.push(target);
            if target == EPOS_TARGET_HEADSET {
                EposReply::Invalid
            } else {
                EposReply::Level(80)
            }
        });
        assert_eq!(result, EposReply::Level(80));
        assert_eq!(asked, vec![EPOS_TARGET_HEADSET, EPOS_TARGET_DEVICE]);

        // Either：5 休眠且 1 无结果 → 保留休眠；两者都无结果才算未应答。
        assert_eq!(
            epos_resolve(&[EPOS_TARGET_HEADSET, EPOS_TARGET_DEVICE], |target| {
                if target == EPOS_TARGET_HEADSET {
                    EposReply::Asleep
                } else {
                    EposReply::Invalid
                }
            }),
            EposReply::Asleep
        );
        assert_eq!(
            epos_resolve(&[EPOS_TARGET_HEADSET, EPOS_TARGET_DEVICE], |_| EposReply::Invalid),
            EposReply::Invalid
        );
    }

    #[test]
    fn epos_capricorn_interface_gate_matches_vendor_pages_and_lengths() {
        for page in [0xFFFFu16, 0xFFCD, 0xFF00, 0x00FF, 0xCDFF] {
            assert!(epos_vendor_page(page), "{page:#06X}");
        }
        for page in [0x0000u16, 0x0001, 0x000C, 0x00CD] {
            assert!(!epos_vendor_page(page), "{page:#06X}");
        }
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["epos-capricorn"];
        assert!(profile.match_rule.ignore_usage_page);
        assert_eq!(profile.match_rule.usage, Some(0x0001));
        for (vid, pid, page, in_len, out_len, ok) in [
            ("1395", "0303", 0xFFFFu16, 107u16, 107u16, true),
            ("1395", "0303", 0x00FF, 19, 107, true),
            ("1395", "0102", 0xCDFF, 19, 107, true),
            ("1395", "0303", 0xFFFF, 18, 107, false),
            ("1395", "0303", 0xFFFF, 107, 106, false),
            ("1395", "0303", 0x000C, 107, 107, false),
        ] {
            let interface = virtual_interface(vid, pid, "", page, 0x0001, in_len, out_len);
            assert_eq!(
                profile_interface_ok(profile, &interface),
                ok,
                "{vid}:{pid} page={page:#06X} in={in_len} out={out_len}"
            );
        }
        let wrong_usage = virtual_interface("1395", "0303", "", 0xFFFF, 0x0002, 107, 107);
        assert!(!profile_interface_ok(profile, &wrong_usage));
    }

    fn jabra_reply_frame(from: u8, flags: u8, percent: u8, length: u8) -> Vec<u8> {
        let mut raw = vec![0u8; 64];
        raw[..9].copy_from_slice(&[
            0x05,
            0x00,
            from,
            0x20,
            0xC0 | (length & 0x3F),
            0x12,
            0x02,
            flags,
            percent,
        ]);
        raw
    }

    fn jabra_refusal_frame(from: u8, reason: u8) -> Vec<u8> {
        let mut raw = jabra_reply_frame(from, 0, 0, 7);
        raw[5] = 0xFE;
        raw[6] = reason;
        raw
    }

    #[test]
    fn jabra_gnp_requests_and_target_order_match_brimdeck() {
        for (target, want) in [
            (JABRA_GNP_TARGET_DONGLE, 0x04u8),
            (JABRA_GNP_TARGET_USB, 0x08),
        ] {
            let frame = jabra_request(target);
            assert_eq!(frame.len(), 64);
            assert_eq!(
                &frame[..7],
                &[0x05, want, 0x00, 0x20, 0x46, 0x12, 0x02][..],
                "target={target:#04X}"
            );
            assert!(frame[7..].iter().all(|&byte| byte == 0));
        }
        // 2519 是 USB 直连：先 08 后 04；其他型号先 04 后 08。
        assert_eq!(
            jabra_targets("2519"),
            [JABRA_GNP_TARGET_USB, JABRA_GNP_TARGET_DONGLE]
        );
        assert_eq!(
            jabra_targets(" 2519 "),
            [JABRA_GNP_TARGET_USB, JABRA_GNP_TARGET_DONGLE]
        );
        for pid in ["2517", "2546", "2548", "2E50", "0000", ""] {
            assert_eq!(
                jabra_targets(pid),
                [JABRA_GNP_TARGET_DONGLE, JABRA_GNP_TARGET_USB],
                "PID {pid}"
            );
        }
    }

    #[test]
    fn jabra_gnp_replies_validate_and_decode_percent() {
        // 正常应答：from=08/04、长度 8、[7] bit0 充电、[8] 1..=100。
        let usb = jabra_reply_frame(JABRA_GNP_TARGET_USB, 0x01, 66, 8);
        assert_eq!(
            jabra_parse_reply(&usb, JABRA_GNP_TARGET_USB),
            JabraGnpReply::Level {
                level: 66,
                charging: true,
            }
        );
        assert_eq!(
            jabra_parse_reply(&usb, JABRA_GNP_TARGET_DONGLE),
            JabraGnpReply::Invalid
        );
        let dongle = jabra_reply_frame(JABRA_GNP_TARGET_DONGLE, 0x02, 100, 8);
        assert_eq!(
            jabra_parse_reply(&dongle, JABRA_GNP_TARGET_DONGLE),
            JabraGnpReply::Level {
                level: 100,
                charging: false,
            }
        );
        // 充电只看 flags bit0。
        assert_eq!(
            jabra_parse_reply(
                &jabra_reply_frame(JABRA_GNP_TARGET_USB, 0x03, 1, 8),
                JABRA_GNP_TARGET_USB
            ),
            JabraGnpReply::Level {
                level: 1,
                charging: true,
            }
        );
        // 前导 0 报告 ID 兼容。
        let mut leading_zero = vec![0x00];
        leading_zero.extend_from_slice(&usb);
        assert_eq!(
            jabra_parse_reply(&leading_zero, JABRA_GNP_TARGET_USB),
            JabraGnpReply::Level {
                level: 66,
                charging: true,
            }
        );

        // 拒绝：04 的 F3 为 asleep；F5/其他拒绝、08 的 F3 均无读数。
        assert_eq!(
            jabra_parse_reply(
                &jabra_refusal_frame(JABRA_GNP_TARGET_DONGLE, 0xF3),
                JABRA_GNP_TARGET_DONGLE
            ),
            JabraGnpReply::Asleep
        );
        assert_eq!(
            jabra_parse_reply(
                &jabra_refusal_frame(JABRA_GNP_TARGET_DONGLE, 0xF5),
                JABRA_GNP_TARGET_DONGLE
            ),
            JabraGnpReply::Invalid
        );
        assert_eq!(
            jabra_parse_reply(
                &jabra_refusal_frame(JABRA_GNP_TARGET_DONGLE, 0xF4),
                JABRA_GNP_TARGET_DONGLE
            ),
            JabraGnpReply::Invalid
        );
        assert_eq!(
            jabra_parse_reply(
                &jabra_refusal_frame(JABRA_GNP_TARGET_USB, 0xF3),
                JABRA_GNP_TARGET_USB
            ),
            JabraGnpReply::Invalid
        );

        // 截断/标记不符/length 越界/电量越界逐项拒绝。
        assert_eq!(
            jabra_parse_reply(&usb[..8], JABRA_GNP_TARGET_USB),
            JabraGnpReply::Invalid
        );
        for (offset, value) in [(0, 0x04), (1, 0x01), (3, 0x00), (4, 0x88), (5, 0x13), (6, 0x03)] {
            let mut bad = usb.clone();
            bad[offset] = value;
            assert_eq!(
                jabra_parse_reply(&bad, JABRA_GNP_TARGET_USB),
                JabraGnpReply::Invalid,
                "offset {offset} value {value:#04X}"
            );
        }
        let mut short_length = usb.clone();
        short_length[4] = 0xC7;
        assert_eq!(
            jabra_parse_reply(&short_length, JABRA_GNP_TARGET_USB),
            JabraGnpReply::Invalid
        );
        let mut over_length = usb.clone();
        over_length.truncate(9);
        over_length[4] = 0xC9;
        assert_eq!(
            jabra_parse_reply(&over_length, JABRA_GNP_TARGET_USB),
            JabraGnpReply::Invalid
        );
        for percent in [0u8, 101, 0xFF] {
            assert_eq!(
                jabra_parse_reply(
                    &jabra_reply_frame(JABRA_GNP_TARGET_USB, 0, percent, 8),
                    JABRA_GNP_TARGET_USB
                ),
                JabraGnpReply::Invalid,
                "percent {percent}"
            );
        }
    }

    #[test]
    fn jabra_gnp_resolve_order_fallback_and_asleep_match_brimdeck() {
        // 2519：08 成功即结束，不再问 04。
        let mut asked = Vec::new();
        let result = jabra_resolve(&jabra_targets("2519"), |target| {
            asked.push(target);
            if target == JABRA_GNP_TARGET_USB {
                JabraGnpReply::Level {
                    level: 66,
                    charging: true,
                }
            } else {
                JabraGnpReply::Invalid
            }
        });
        assert_eq!(
            result,
            JabraGnpReply::Level {
                level: 66,
                charging: true,
            }
        );
        assert_eq!(asked, vec![JABRA_GNP_TARGET_USB]);

        // 2519：08 无响应/F5 -> 回退 04。
        asked.clear();
        let result = jabra_resolve(&jabra_targets("2519"), |target| {
            asked.push(target);
            if target == JABRA_GNP_TARGET_DONGLE {
                JabraGnpReply::Level {
                    level: 55,
                    charging: false,
                }
            } else {
                JabraGnpReply::Invalid
            }
        });
        assert_eq!(
            result,
            JabraGnpReply::Level {
                level: 55,
                charging: false,
            }
        );
        assert_eq!(asked, vec![JABRA_GNP_TARGET_USB, JABRA_GNP_TARGET_DONGLE]);

        // 2519：08 无效、04 F3 -> asleep。
        asked.clear();
        let result = jabra_resolve(&jabra_targets("2519"), |target| {
            asked.push(target);
            if target == JABRA_GNP_TARGET_DONGLE {
                JabraGnpReply::Asleep
            } else {
                JabraGnpReply::Invalid
            }
        });
        assert_eq!(result, JabraGnpReply::Asleep);
        assert_eq!(asked, vec![JABRA_GNP_TARGET_USB, JABRA_GNP_TARGET_DONGLE]);

        // 非 2519：先 04；04 无响应/F5 -> 回退 08。
        asked.clear();
        let result = jabra_resolve(&jabra_targets("2517"), |target| {
            asked.push(target);
            if target == JABRA_GNP_TARGET_USB {
                JabraGnpReply::Level {
                    level: 77,
                    charging: true,
                }
            } else {
                JabraGnpReply::Invalid
            }
        });
        assert_eq!(
            result,
            JabraGnpReply::Level {
                level: 77,
                charging: true,
            }
        );
        assert_eq!(asked, vec![JABRA_GNP_TARGET_DONGLE, JABRA_GNP_TARGET_USB]);

        // 非 2519：04 F3 -> 直接 asleep，不再问 08。
        asked.clear();
        let result = jabra_resolve(&jabra_targets("2546"), |target| {
            asked.push(target);
            if target == JABRA_GNP_TARGET_DONGLE {
                JabraGnpReply::Asleep
            } else {
                JabraGnpReply::Level {
                    level: 90,
                    charging: false,
                }
            }
        });
        assert_eq!(result, JabraGnpReply::Asleep);
        assert_eq!(asked, vec![JABRA_GNP_TARGET_DONGLE]);

        // 两个地址都无读数 -> Invalid；非 2519 仍按 04、08 顺序问。
        asked.clear();
        let result = jabra_resolve(&jabra_targets("2548"), |target| {
            asked.push(target);
            JabraGnpReply::Invalid
        });
        assert_eq!(result, JabraGnpReply::Invalid);
        assert_eq!(asked, vec![JABRA_GNP_TARGET_DONGLE, JABRA_GNP_TARGET_USB]);
    }

    #[test]
    fn jabra_gnp_interface_gate_and_parse_report_cover_dual_addresses() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["jabra-gnp-headset"];
        assert_eq!(profile.match_rule.usage_page, 0xFF00);
        assert_eq!(profile.match_rule.usage, None);
        for usage in [0x0001u16, 0x0005] {
            for (in_len, out_len) in [(64u16, 64u16), (65, 64), (64, 65), (65, 65)] {
                assert!(
                    profile_interface_ok(
                        profile,
                        &virtual_iface_full("0B0E", "2519", 0xFF00, usage, in_len, out_len, 0, None)
                    ),
                    "usage={usage:#06X} in={in_len} out={out_len}"
                );
            }
        }
        for (page, usage, in_len, out_len) in [
            (0xFF00u16, 0x0002u16, 64u16, 64u16),
            (0xFF00, 0x0004, 64, 64),
            (0xFF00, 0x0001, 63, 64),
            (0xFF00, 0x0001, 64, 63),
            (0xFF01, 0x0001, 64, 64),
        ] {
            assert!(
                !profile_interface_ok(
                    profile,
                    &virtual_iface_full("0B0E", "2519", page, usage, in_len, out_len, 0, None)
                ),
                "page={page:#06X} usage={usage:#06X} in={in_len} out={out_len}"
            );
        }

        // parse_report 走 BrimDeck 帧并从 0x04/0x08 任一地址解析；前导 0 兼容。
        for (from, flags, percent, want_charge) in [
            (0x08u8, 0x01u8, 66u8, true),
            (0x04, 0x00, 21, false),
            (0x08, 0x02, 50, false),
        ] {
            let frame = jabra_reply_frame(from, flags, percent, 8);
            assert_eq!(
                parse_report(profile, &frame, false),
                (Some(i64::from(percent)), want_charge),
                "from={from:#04X}"
            );
            let mut leading = vec![0x00];
            leading.extend_from_slice(&frame);
            assert_eq!(
                parse_report(profile, &leading, false),
                (Some(i64::from(percent)), want_charge),
                "leading zero from={from:#04X}"
            );
        }
        // 非法标记/长度/电量被 parse_report 拒绝。
        let mut bad = jabra_reply_frame(0x08, 0x01, 66, 8);
        bad[3] = 0x00;
        assert_eq!(parse_report(profile, &bad, false).0, None);
        let mut bad = jabra_reply_frame(0x08, 0x01, 66, 8);
        bad[4] = 0x88;
        assert_eq!(parse_report(profile, &bad, false).0, None);
        let mut bad = jabra_reply_frame(0x08, 0x01, 66, 8);
        bad[8] = 101;
        assert_eq!(parse_report(profile, &bad, false).0, None);
        let mut bad = jabra_reply_frame(0x08, 0x01, 0, 8);
        assert_eq!(parse_report(profile, &bad, false).0, None);
        bad[8] = 66;
        assert_eq!(parse_report(profile, &bad[..8], false).0, None);
        assert_eq!(
            parse_report(profile, &jabra_refusal_frame(0x04, 0xF3), false),
            (None, false)
        );
    }

    fn sony_pulse_state(
        model: u8,
        linked: bool,
        left_online: bool,
        right_online: bool,
        left_step: u8,
        right_step: u8,
    ) -> Vec<u8> {
        let mut raw = vec![0u8; SONY_PULSE_LENGTH];
        raw[0] = SONY_PULSE_REPORT;
        raw[1] = 0x50;
        raw[2] = 0x01;
        raw[29] = 0x11;
        raw[30] = model;
        raw[39] = u8::from(linked);
        raw[55] = (left_step & 0x0F) | ((right_step & 0x0F) << 4);
        if left_online {
            raw[56] |= 0x10;
        }
        if right_online {
            raw[56] |= 0x20;
        }
        raw
    }

    #[test]
    fn sony_pulse_explore_wireless_usb_and_header_rules() {
        assert_eq!(sony_pulse_percent(0), 0);
        for (step, percent) in [
            (1u8, 7u8),
            (2, 13),
            (7, 47),
            (10, 67),
            (13, 87),
            (14, 93),
            (15, 100),
        ] {
            assert_eq!(sony_pulse_percent(step), percent, "step {step}");
        }

        // 无线：左右都在线时取较低档位，充电恒为 false。
        let both = sony_pulse_state(0x00, true, true, true, 14, 10);
        assert!(sony_pulse_header(&both, 0x00));
        assert_eq!(
            sony_pulse_parse(&both, false),
            SonyPulseReply::Level {
                level: 67,
                charging: false,
            }
        );
        // 仅左耳在线时忽略右耳（哪怕右耳档位为 0）；仅右耳在线取右耳。
        let left_only = sony_pulse_state(0x00, true, true, false, 12, 0);
        assert_eq!(
            sony_pulse_parse(&left_only, false),
            SonyPulseReply::Level {
                level: 80,
                charging: false,
            }
        );
        let right_only = sony_pulse_state(0x00, true, false, true, 0, 15);
        assert_eq!(
            sony_pulse_parse(&right_only, false),
            SonyPulseReply::Level {
                level: 100,
                charging: false,
            }
        );
        // 链路断开或左右均离线 → 休眠。
        let unlinked = sony_pulse_state(0x00, false, true, true, 15, 15);
        assert_eq!(sony_pulse_parse(&unlinked, false), SonyPulseReply::Asleep);
        let offline = sony_pulse_state(0x00, true, false, false, 12, 12);
        assert_eq!(sony_pulse_parse(&offline, false), SonyPulseReply::Asleep);

        // USB 盒：取盒内较低档位，<100 判充电；都在盒外则休眠。
        let case_low = sony_pulse_state(0x01, false, true, true, 14, 15);
        assert_eq!(
            sony_pulse_parse(&case_low, true),
            SonyPulseReply::Level {
                level: 93,
                charging: true,
            }
        );
        let case_full = sony_pulse_state(0x01, false, true, true, 15, 15);
        assert_eq!(
            sony_pulse_parse(&case_full, true),
            SonyPulseReply::Level {
                level: 100,
                charging: false,
            }
        );
        let case_one = sony_pulse_state(0x01, false, false, true, 9, 15);
        assert_eq!(
            sony_pulse_parse(&case_one, true),
            SonyPulseReply::Level {
                level: 100,
                charging: false,
            }
        );
        let case_low_one = sony_pulse_state(0x01, false, false, true, 0, 9);
        assert_eq!(
            sony_pulse_parse(&case_low_one, true),
            SonyPulseReply::Level {
                level: 60,
                charging: true,
            }
        );
        let case_empty = sony_pulse_state(0x01, false, false, false, 15, 15);
        assert_eq!(sony_pulse_parse(&case_empty, true), SonyPulseReply::Asleep);

        // Header 任一位不符、长度不足或型号位不匹配均拒绝。
        for (index, value) in [(0usize, 0xB1u8), (1, 0x51), (2, 0x02), (29, 0x12)] {
            let mut bad = both.clone();
            bad[index] = value;
            assert!(
                matches!(sony_pulse_parse(&bad, false), SonyPulseReply::Invalid),
                "index {index}={value:#04X}"
            );
        }
        assert!(matches!(
            sony_pulse_parse(&both[..SONY_PULSE_LENGTH - 1], false),
            SonyPulseReply::Invalid
        ));
        assert!(matches!(
            sony_pulse_parse(&both, true),
            SonyPulseReply::Invalid
        ));
        assert!(matches!(
            sony_pulse_parse(&case_low, false),
            SonyPulseReply::Invalid
        ));

        // 最低在线档位为 0 时拒绝（无线与 USB 盒均如此）。
        let zero_left = sony_pulse_state(0x00, true, true, true, 0, 15);
        assert!(matches!(
            sony_pulse_parse(&zero_left, false),
            SonyPulseReply::Invalid
        ));
        let zero_right = sony_pulse_state(0x00, true, true, true, 15, 0);
        assert!(matches!(
            sony_pulse_parse(&zero_right, false),
            SonyPulseReply::Invalid
        ));
        let case_zero = sony_pulse_state(0x01, false, true, false, 0, 15);
        assert!(matches!(
            sony_pulse_parse(&case_zero, true),
            SonyPulseReply::Invalid
        ));
    }

    #[test]
    fn sony_pulse_explore_interface_gate_matches_collections_and_product_string() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["sony-pulse-explore"];
        assert!(profile_needs_product_strings(profile));

        let receiver = virtual_iface_full("054C", "0ECC", 0xFF01, 0x0020, 64, 0, 64, None);
        assert!(profile_interface_ok(profile, &receiver));
        for bad in [
            virtual_iface_full("054C", "0ECC", 0xFF01, 0x0020, 64, 62, 64, None),
            virtual_iface_full("054C", "0ECC", 0xFF01, 0x0020, 64, 0, 63, None),
            virtual_iface_full("054C", "0ECC", 0xFF01, 0x0020, 63, 0, 64, None),
            virtual_iface_full("054C", "0ECC", 0xFF13, 0x0020, 64, 0, 64, None),
            virtual_iface_full("054C", "0ECC", 0xFF01, 0x0001, 64, 0, 64, None),
            virtual_iface_full("054C", "0E4C", 0xFF01, 0x0020, 64, 0, 64, None),
        ] {
            assert!(!profile_interface_ok(profile, &bad));
        }

        let mut case = virtual_iface_full("054C", "0ED0", 0xFF13, 0x0001, 64, 62, 64, None);
        case.dev.product = "PULSE Explore".to_string();
        assert!(profile_interface_ok(profile, &case));
        case.dev.product = "  pulse explore ".to_string();
        assert!(profile_interface_ok(profile, &case));
        case.dev.product = "PULSE Elite".to_string();
        assert!(!profile_interface_ok(profile, &case));
        case.dev.product = "PULSE Explore".to_string();
        for bad in [
            virtual_iface_full("054C", "0ED0", 0xFF13, 0x0001, 64, 64, 64, None),
            virtual_iface_full("054C", "0ED0", 0xFF13, 0x0001, 64, 62, 63, None),
            virtual_iface_full("054C", "0ED0", 0xFF13, 0x0001, 63, 62, 64, None),
            virtual_iface_full("054C", "0ED0", 0xFF01, 0x0001, 64, 62, 64, None),
            virtual_iface_full("054C", "0ED0", 0xFF13, 0x0002, 64, 62, 64, None),
        ] {
            assert!(!profile_interface_ok(profile, &bad));
        }
    }

    fn sony_inzone_buds_answer(pairs: [(u8, u8); 3], address: u8) -> Vec<u8> {
        let mut raw = vec![0u8; 64];
        raw[0] = 0x02;
        raw[1] = 18;
        raw[2] = 0x04;
        raw[3] = 0xFF;
        raw[4] = 0x00;
        raw[5] = 0x00;
        raw[6] = 0x96;
        raw[7] = 0xC3;
        raw[8] = address;
        raw[9] = 0x04;
        raw[10] = 0x10;
        raw[11] = SONY_INZONE_BUD_TRANSACTION;
        raw[12] = 0x00;
        raw[13] = pairs[0].0;
        raw[14] = pairs[0].1;
        raw[15] = pairs[1].0;
        raw[16] = pairs[1].1;
        raw[17] = pairs[2].0;
        raw[18] = pairs[2].1;
        raw[19] = raw[5..=18]
            .iter()
            .fold(0u8, |acc, &byte| acc.wrapping_add(byte));
        raw
    }

    fn sony_inzone_buds_reseal(mut raw: Vec<u8>) -> Vec<u8> {
        let length = usize::from(raw[1]);
        raw[length + 1] = raw[5..=length]
            .iter()
            .fold(0u8, |acc, &byte| acc.wrapping_add(byte));
        raw
    }

    #[test]
    fn sony_inzone_buds_request_and_battery_pairs() {
        let request = sony_inzone_buds_request();
        assert_eq!(request.len(), SONY_INZONE_BUD_REQUEST_LEN);
        assert_eq!(
            request,
            [
                0x02, 0x0C, 0x01, 0x00, 0xFC, 0x08, 0x96, 0xC3, 0x41, 0x04, 0x01, 0x02, 0x00, 0xA1
            ]
        );
        assert_eq!(
            request[6..=12]
                .iter()
                .fold(0u8, |acc, &byte| acc.wrapping_add(byte)),
            0xA1
        );

        // 左右耳机取较低电量，任一充电则 charging=true；盒电量不参与聚合。
        let answer = sony_inzone_buds_answer([(1, 80), (0, 60), (0, 90)], 0x14);
        assert_eq!(
            sony_inzone_buds_parse(&answer),
            SonyInzoneBudsReply::Level {
                level: 60,
                charging: true,
            }
        );
        let charging = sony_inzone_buds_answer([(1, 100), (1, 100), (0, 97)], 0x1F);
        assert_eq!(
            sony_inzone_buds_parse(&charging),
            SonyInzoneBudsReply::Level {
                level: 100,
                charging: true,
            }
        );
        let idle = sony_inzone_buds_answer([(0, 100), (0, 80), (0, 90)], 0x14);
        assert_eq!(
            sony_inzone_buds_parse(&idle),
            SonyInzoneBudsReply::Level {
                level: 80,
                charging: false,
            }
        );
        let low = sony_inzone_buds_answer([(0, 50), (0, 30), (0, 100)], 0x14);
        assert_eq!(
            sony_inzone_buds_parse(&low),
            SonyInzoneBudsReply::Level {
                level: 30,
                charging: false,
            }
        );
        // 充电标志只有 ==1 才算充电。
        let other_flag = sony_inzone_buds_answer([(2, 80), (0, 60), (0, 90)], 0x14);
        assert_eq!(
            sony_inzone_buds_parse(&other_flag),
            SonyInzoneBudsReply::Level {
                level: 60,
                charging: false,
            }
        );
        // r[10] 允许 0x10 或 0xA0。
        let mut alt_event = sony_inzone_buds_answer([(0, 81), (0, 82), (0, 83)], 0x14);
        alt_event[10] = 0xA0;
        let alt_event = sony_inzone_buds_reseal(alt_event);
        assert_eq!(
            sony_inzone_buds_parse(&alt_event),
            SonyInzoneBudsReply::Level {
                level: 81,
                charging: false,
            }
        );

        // 单耳在线 / 不可用：0xFF 视为不可用，左右都不可用判休眠；盒不可用不影响耳机。
        let left_only = sony_inzone_buds_answer([(1, 85), (0, 0xFF), (0, 0xFF)], 0x14);
        assert_eq!(
            sony_inzone_buds_parse(&left_only),
            SonyInzoneBudsReply::Level {
                level: 85,
                charging: true,
            }
        );
        let right_only = sony_inzone_buds_answer([(0, 0xFF), (0, 75), (0, 0xFF)], 0x14);
        assert_eq!(
            sony_inzone_buds_parse(&right_only),
            SonyInzoneBudsReply::Level {
                level: 75,
                charging: false,
            }
        );
        let right_charging = sony_inzone_buds_answer([(0, 0xFF), (1, 75), (0, 0xFF)], 0x14);
        assert_eq!(
            sony_inzone_buds_parse(&right_charging),
            SonyInzoneBudsReply::Level {
                level: 75,
                charging: true,
            }
        );
        let case_only = sony_inzone_buds_answer([(0, 0xFF), (0, 0xFF), (0, 90)], 0x14);
        assert_eq!(
            sony_inzone_buds_parse(&case_only),
            SonyInzoneBudsReply::Asleep
        );
        let both_offline = sony_inzone_buds_answer([(0, 0xFF), (0, 0xFF), (0, 0xFF)], 0x14);
        assert_eq!(
            sony_inzone_buds_parse(&both_offline),
            SonyInzoneBudsReply::Asleep
        );
        let case_unknown =
            sony_inzone_buds_answer([(0, 90), (0, 80), (0, 0xFF)], 0x14);
        assert_eq!(
            sony_inzone_buds_parse(&case_unknown),
            SonyInzoneBudsReply::Level {
                level: 80,
                charging: false,
            }
        );
        // 三对电量 >100 且非 0xFF 一律拒绝。
        for pairs in [
            [(0, 101), (0, 80), (0, 90)],
            [(0, 80), (0, 150), (0, 90)],
            [(0, 80), (0, 90), (0, 101)],
        ] {
            let bad = sony_inzone_buds_answer(pairs, 0x14);
            assert_eq!(sony_inzone_buds_parse(&bad), SonyInzoneBudsReply::Invalid);
        }
    }

    #[test]
    fn sony_inzone_buds_rejects_bad_checksum_length_and_header() {
        let good = sony_inzone_buds_answer([(1, 80), (0, 60), (0, 90)], 0x14);
        assert_eq!(good[1], 18);
        assert_eq!(good[19], good[5..=18].iter().fold(0u8, |a, &b| a.wrapping_add(b)));

        // 校验和错误。
        let mut bad_sum = good.clone();
        bad_sum[19] ^= 0x01;
        assert_eq!(
            sony_inzone_buds_parse(&bad_sum),
            SonyInzoneBudsReply::Invalid
        );
        let mut bad_data = good.clone();
        bad_data[14] = 61;
        assert_eq!(
            sony_inzone_buds_parse(&bad_data),
            SonyInzoneBudsReply::Invalid
        );

        // 长度不足、len 过小/过大或校验和字节越界。
        assert_eq!(
            sony_inzone_buds_parse(&good[..14]),
            SonyInzoneBudsReply::Invalid
        );
        assert_eq!(
            sony_inzone_buds_parse(&good[..19]),
            SonyInzoneBudsReply::Invalid
        );
        let mut short_len = good.clone();
        short_len[1] = 17;
        assert_eq!(
            sony_inzone_buds_parse(&short_len),
            SonyInzoneBudsReply::Invalid
        );
        let mut long_len = good.clone();
        long_len[1] = 63;
        assert_eq!(
            sony_inzone_buds_parse(&long_len),
            SonyInzoneBudsReply::Invalid
        );

        // 事件头 / 地址高 4 位 / 子命令 / transaction / 保留位逐项拒绝。
        for (index, value) in [
            (0usize, 0x03u8),
            (2, 0x05),
            (3, 0x00),
            (5, 0x01),
            (6, 0x97),
            (7, 0xC2),
            (8, 0x24),
            (9, 0x05),
            (10, 0x20),
            (11, 0x01),
            (12, 0x01),
        ] {
            let mut bad = good.clone();
            bad[index] = value;
            let bad = sony_inzone_buds_reseal(bad);
            assert_eq!(
                sony_inzone_buds_parse(&bad),
                SonyInzoneBudsReply::Invalid,
                "index {index}={value:#04X}"
            );
        }
    }

    #[test]
    fn sony_inzone_buds_interface_gate_requires_ff04_usage1_and_64b() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["sony-inzone-buds"];
        assert!(!profile_needs_product_strings(profile));
        assert!(profile_interface_ok(
            profile,
            &virtual_iface_full("054C", "0EC2", 0xFF04, 0x0001, 64, 64, 0, None)
        ));
        assert!(profile_interface_ok(
            profile,
            &virtual_iface_full("054C", "0EC2", 0xFF04, 0x0001, 65, 64, 0, None)
        ));
        for bad in [
            virtual_iface_full("054C", "0EC2", 0xFF04, 0x0001, 63, 64, 0, None),
            virtual_iface_full("054C", "0EC2", 0xFF04, 0x0001, 64, 63, 0, None),
            virtual_iface_full("054C", "0EC2", 0xFF04, 0x0002, 64, 64, 0, None),
            virtual_iface_full("054C", "0EC2", 0xFF01, 0x0001, 64, 64, 0, None),
            virtual_iface_full("054C", "0FA8", 0xFF04, 0x0001, 64, 64, 0, None),
        ] {
            assert!(!profile_interface_ok(profile, &bad));
        }
    }

    fn centurion_report(payload: &[u8]) -> Vec<u8> {
        let mut raw = vec![0u8; 64];
        raw[0] = 0x50;
        raw[1] = 0x23;
        raw[2] = (payload.len() + 1) as u8;
        raw[3] = 0;
        raw[4..4 + payload.len()].copy_from_slice(payload);
        raw
    }

    struct CenturionScript {
        sent: Vec<Vec<u8>>,
        turns: std::collections::VecDeque<std::collections::VecDeque<Vec<u8>>>,
        current: std::collections::VecDeque<Vec<u8>>,
    }

    impl CenturionScript {
        fn new(turns: Vec<Vec<Vec<u8>>>) -> Self {
            Self {
                sent: Vec::new(),
                turns: turns
                    .into_iter()
                    .map(std::collections::VecDeque::from)
                    .collect(),
                current: std::collections::VecDeque::new(),
            }
        }
    }

    impl CenturionIo for CenturionScript {
        fn write(&mut self, frame: &[u8]) -> bool {
            self.sent.push(frame.to_vec());
            self.current = self.turns.pop_front().unwrap_or_default();
            true
        }

        fn read(&mut self, _timeout_ms: u32) -> Option<Vec<u8>> {
            self.current.pop_front()
        }
    }

    #[test]
    fn logitech_centurion_frames_and_payload_match_brimdeck() {
        // 根索引 0 function 0 查特性 ID：payload [00, 01, hi, lo]。
        assert_eq!(centurion_feature_params(0x0104), [0x01, 0x04]);
        let direct = centurion_direct_frame(0, 0, &[0x01, 0x04]).unwrap();
        assert_eq!(direct.len(), 64);
        assert_eq!(
            &direct[..8],
            &[0x50, 0x23, 0x05, 0x00, 0x00, 0x01, 0x01, 0x04]
        );
        assert!(direct[8..].iter().all(|&byte| byte == 0));
        let battery = centurion_direct_frame(5, 0, &[]).unwrap();
        assert_eq!(&battery[..6], &[0x50, 0x23, 0x03, 0x00, 0x05, 0x01]);
        // 经桥转发：桥 3、function 1、message=[00,index,fn,params]，message 长度 5。
        let bridged = centurion_bridged_frame(3, 0, 0, &[0x01, 0x04]).unwrap();
        assert_eq!(
            &bridged[..13],
            &[
                0x50, 0x23, 0x0A, 0x00, 0x03, 0x11, 0x00, 0x05, 0x00, 0x00, 0x01, 0x01, 0x04
            ]
        );
        assert!(bridged[13..].iter().all(|&byte| byte == 0));
        let read = centurion_bridged_frame(3, 4, 0, &[]).unwrap();
        assert_eq!(
            &read[..11],
            &[0x50, 0x23, 0x08, 0x00, 0x03, 0x11, 0x00, 0x03, 0x00, 0x04, 0x01]
        );
        // 50 23 <len> <flags=0> <payload> 解析；长度含 flags。
        let report = centurion_report(&[0x00, 0x01, 0x05, 0x00, 0x03]);
        assert_eq!(
            centurion_payload(&report),
            Some(&[0x00, 0x01, 0x05, 0x00, 0x03][..])
        );
        assert_eq!(centurion_payload(&[0x50, 0x23, 0x05, 0x00, 0x01]), None);
        assert_eq!(centurion_payload(&[0x50, 0x23, 0x01, 0x00]), None);
        assert_eq!(
            centurion_payload(&[0x51, 0x23, 0x05, 0x00, 0x00, 0x01, 0x01, 0x04]),
            None
        );
        assert_eq!(
            centurion_payload(&[0x50, 0x23, 0x05, 0x01, 0x00, 0x01, 0x01, 0x04]),
            None
        );
        // 过长的 payload 拒绝（最多 60B 载荷），空 payload 同样拒绝。
        assert!(centurion_frame(&[0u8; 61]).is_none());
        assert!(centurion_frame(&[]).is_none());
        assert!(centurion_frame(&[0u8; 60]).is_some());
    }

    #[test]
    fn logitech_centurion_feature_and_battery_decoding() {
        // 直连应答回显 index + function|swId，错误为 [FF, index, fn, code]。
        assert_eq!(
            centurion_direct_reply(&[0x00, 0x01, 0x05, 0x00, 0x03], 0, 0, 3, None),
            CenturionDirectReply::Data(vec![0x05, 0x00, 0x03])
        );
        assert_eq!(
            centurion_direct_reply(&[0x00, 0x01, 0x05], 0, 0, 3, None),
            CenturionDirectReply::Other,
            "短于 need 的应答继续等待"
        );
        assert_eq!(
            centurion_direct_reply(&[0x00, 0x01, 0x05], 0, 0, 1, None),
            CenturionDirectReply::Data(vec![0x05])
        );
        assert_eq!(
            centurion_direct_reply(&[0xFF, 0x00, 0x01, 0x0A], 0, 0, 1, None),
            CenturionDirectReply::Error
        );
        assert_eq!(
            centurion_direct_reply(&[0x03, 0x00, 0x00, 0x00], 0, 0, 1, Some(3)),
            CenturionDirectReply::Off
        );
        assert_eq!(
            centurion_direct_reply(&[0x03, 0x00, 0x00, 0x01], 0, 0, 1, Some(3)),
            CenturionDirectReply::Other
        );
        assert_eq!(
            centurion_direct_reply(&[0x03, 0x00, 0x00, 0x00], 0, 0, 1, None),
            CenturionDirectReply::Other
        );
        // 根特性回答 [index, type, version]，index 0/FF 或长度不足为无。
        let data = |bytes: &[u8]| CenturionResult::Data(bytes.to_vec());
        assert_eq!(
            centurion_feature_index(&data(&[0x05, 0x00, 0x03])),
            Some(0x05)
        );
        assert_eq!(centurion_feature_index(&data(&[0x00, 0x00, 0x03])), None);
        assert_eq!(centurion_feature_index(&data(&[0xFF, 0x00, 0x03])), None);
        assert_eq!(centurion_feature_index(&data(&[0x05, 0x00])), None);
        assert_eq!(centurion_feature_index(&CenturionResult::Error), None);
        assert_eq!(
            centurion_feature_index(&CenturionResult::Silent { acked: false }),
            None
        );
        // 电量 SoC：percent 0..=100；state 0 电池 / 1、2 充电 / 3 充满（视为充电）。
        assert_eq!(centurion_soc(&[80, 80, 0]), Some((80, false)));
        for state in [0u8, 1, 2, 3] {
            assert_eq!(
                centurion_soc(&[75, 75, state]),
                Some((75, state != 0)),
                "state {state}"
            );
        }
        assert_eq!(centurion_soc(&[0, 0, 0]), Some((0, false)));
        assert_eq!(centurion_soc(&[100, 100, 3]), Some((100, true)));
        assert_eq!(centurion_soc(&[80]), Some((80, false)), "缺少 state 视为未充电");
        assert_eq!(centurion_soc(&[80, 80]), Some((80, false)));
        assert_eq!(centurion_soc(&[101, 100, 0]), None);
        assert_eq!(centurion_soc(&[]), None);
    }

    #[test]
    fn logitech_centurion_bridge_replies_decode_ack_answer_off_and_refusal() {
        // 桥确认 [bridge, 1<<4|sw]。
        assert_eq!(
            centurion_bridge_reply(&[0x03, 0x11, 0x00, 0x05], 3, 4, 0, 1),
            CenturionBridgeReply::Ack
        );
        // 耳机应答 [bridge, 0x10, len_hi, len_lo, 00, answer...]：index=4 function=0。
        let answer = centurion_bridge_reply(
            &[0x03, 0x10, 0x00, 0x06, 0x00, 0x04, 0x01, 75, 0x00, 0x00],
            3,
            4,
            0,
            1,
        );
        assert_eq!(answer, CenturionBridgeReply::Data(vec![75, 0x00, 0x00]));
        // 特征发现（root index 0，data 3B）。
        let lookup = centurion_bridge_reply(
            &[0x03, 0x10, 0x00, 0x06, 0x00, 0x00, 0x01, 0x04, 0x00, 0x01],
            3,
            0,
            0,
            3,
        );
        assert_eq!(lookup, CenturionBridgeReply::Data(vec![0x04, 0x00, 0x01]));
        // 内层错误 [FF, index, fn, code]。
        assert_eq!(
            centurion_bridge_reply(
                &[0x03, 0x10, 0x00, 0x05, 0x00, 0xFF, 0x04, 0x01, 0x05],
                3,
                4,
                0,
                1,
            ),
            CenturionBridgeReply::Error
        );
        // 桥拒绝 [FF, bridge, 1<<4|sw, code]。
        assert_eq!(
            centurion_bridge_reply(&[0xFF, 0x03, 0x11, 0x05], 3, 4, 0, 1),
            CenturionBridgeReply::Refused
        );
        // 耳机下线/上线事件。
        assert_eq!(
            centurion_bridge_reply(&[0x03, 0x00, 0x00, 0x00], 3, 4, 0, 1),
            CenturionBridgeReply::Off
        );
        assert_eq!(
            centurion_bridge_reply(&[0x03, 0x00, 0x00, 0x01], 3, 4, 0, 1),
            CenturionBridgeReply::On
        );
        // 其他软件 ID、其他 index、外层高位长度非 0、目标非 0、截断均忽略。
        assert_eq!(
            centurion_bridge_reply(
                &[0x03, 0x10, 0x00, 0x06, 0x00, 0x04, 0x0B, 75, 0x00, 0x00],
                3,
                4,
                0,
                1,
            ),
            CenturionBridgeReply::Other
        );
        assert_eq!(
            centurion_bridge_reply(
                &[0x03, 0x10, 0x00, 0x06, 0x00, 0x05, 0x01, 75, 0x00, 0x00],
                3,
                4,
                0,
                1,
            ),
            CenturionBridgeReply::Other
        );
        assert_eq!(
            centurion_bridge_reply(
                &[0x03, 0x10, 0x10, 0x06, 0x00, 0x04, 0x01, 75, 0x00, 0x00],
                3,
                4,
                0,
                1,
            ),
            CenturionBridgeReply::Other
        );
        assert_eq!(
            centurion_bridge_reply(
                &[0x03, 0x10, 0x00, 0x06, 0x01, 0x04, 0x01, 75, 0x00, 0x00],
                3,
                4,
                0,
                1,
            ),
            CenturionBridgeReply::Other
        );
        assert_eq!(
            centurion_bridge_reply(
                &[0x03, 0x10, 0x00, 0x06, 0x00, 0x04, 0x01],
                3,
                4,
                0,
                1
            ),
            CenturionBridgeReply::Other
        );
        // 数据短于 need：忽略（answer 4B，data 2B，need 3）。
        assert_eq!(
            centurion_bridge_reply(
                &[0x03, 0x10, 0x00, 0x05, 0x00, 0x04, 0x01, 75, 0x00],
                3,
                4,
                0,
                3,
            ),
            CenturionBridgeReply::Other
        );
    }

    #[test]
    fn logitech_centurion_direct_reads_level_and_errors() {
        let root = centurion_report(&[0x00, 0x01, 0x05, 0x00, 0x03]);
        let battery = centurion_report(&[0x05, 0x01, 0x4B, 0x4B, 0x02]);
        let mut io = CenturionScript::new(vec![vec![root], vec![battery]]);
        assert_eq!(
            centurion_read(&mut io, false, 1500),
            CenturionBattery::Level {
                level: 75,
                charging: true
            }
        );
        assert_eq!(io.sent.len(), 2);
        assert_eq!(
            &io.sent[0][..8],
            &[0x50, 0x23, 0x05, 0x00, 0x00, 0x01, 0x01, 0x04]
        );
        assert_eq!(
            &io.sent[1][..6],
            &[0x50, 0x23, 0x03, 0x00, 0x05, 0x01]
        );
        // 充满 state=3 同样按充电返回。
        let root = centurion_report(&[0x00, 0x01, 0x05, 0x00, 0x03]);
        let full = centurion_report(&[0x05, 0x01, 0x64, 0x64, 0x03]);
        let mut io = CenturionScript::new(vec![vec![root], vec![full]]);
        assert_eq!(
            centurion_read(&mut io, false, 1500),
            CenturionBattery::Level {
                level: 100,
                charging: true
            }
        );
        // 特性不存在（index=0）→ Missing，不再发第二次请求。
        let missing = centurion_report(&[0x00, 0x01, 0x00, 0x00, 0x00]);
        let mut io = CenturionScript::new(vec![vec![missing]]);
        assert_eq!(centurion_read(&mut io, false, 1500), CenturionBattery::Missing);
        assert_eq!(io.sent.len(), 1);
        // 错误帧 / 无应答 / 电量越界。
        let error = centurion_report(&[0xFF, 0x00, 0x01, 0x05]);
        let mut io = CenturionScript::new(vec![vec![error]]);
        assert_eq!(centurion_read(&mut io, false, 1500), CenturionBattery::Missing);
        let mut io = CenturionScript::new(vec![Vec::new()]);
        assert_eq!(centurion_read(&mut io, false, 1500), CenturionBattery::Missing);
        let root = centurion_report(&[0x00, 0x01, 0x05, 0x00, 0x03]);
        let over = centurion_report(&[0x05, 0x01, 0x65, 0x64, 0x00]);
        let mut io = CenturionScript::new(vec![vec![root], vec![over]]);
        assert_eq!(centurion_read(&mut io, false, 1500), CenturionBattery::Missing);
        let root = centurion_report(&[0x00, 0x01, 0x05, 0x00, 0x03]);
        let error = centurion_report(&[0xFF, 0x05, 0x01, 0x05]);
        let mut io = CenturionScript::new(vec![vec![root], vec![error]]);
        assert_eq!(centurion_read(&mut io, false, 1500), CenturionBattery::Missing);
    }

    #[test]
    fn logitech_centurion_bridged_reads_and_offline_paths() {
        let root_bridge = centurion_report(&[0x00, 0x01, 0x03, 0x00, 0x00]);
        let ack = centurion_report(&[0x03, 0x11, 0x00, 0x05]);
        let feature_answer = centurion_report(&[
            0x03, 0x10, 0x00, 0x06, 0x00, 0x00, 0x01, 0x04, 0x00, 0x01,
        ]);
        let battery_answer = centurion_report(&[
            0x03, 0x10, 0x00, 0x06, 0x00, 0x04, 0x01, 0x43, 0x43, 0x02,
        ]);
        let mut io = CenturionScript::new(vec![
            vec![root_bridge.clone()],
            vec![ack.clone(), feature_answer],
            vec![ack.clone(), battery_answer],
        ]);
        assert_eq!(
            centurion_read(&mut io, true, 1500),
            CenturionBattery::Level {
                level: 67,
                charging: true
            }
        );
        assert_eq!(io.sent.len(), 3);
        assert_eq!(
            &io.sent[0][..8],
            &[0x50, 0x23, 0x05, 0x00, 0x00, 0x01, 0x00, 0x03]
        );
        assert_eq!(
            &io.sent[1][..13],
            &[
                0x50, 0x23, 0x0A, 0x00, 0x03, 0x11, 0x00, 0x05, 0x00, 0x00, 0x01, 0x01, 0x04
            ]
        );
        assert_eq!(
            &io.sent[2][..11],
            &[0x50, 0x23, 0x08, 0x00, 0x03, 0x11, 0x00, 0x03, 0x00, 0x04, 0x01]
        );

        // 耳机下线事件 → Asleep。
        let off = centurion_report(&[0x03, 0x00, 0x00, 0x00]);
        let mut io = CenturionScript::new(vec![vec![root_bridge.clone()], vec![off]]);
        assert_eq!(centurion_read(&mut io, true, 1500), CenturionBattery::Asleep);
        assert_eq!(io.sent.len(), 2);

        // 拒绝 → 查桥状态：连接数 0 判 Asleep，非 0 判 Missing。
        let refused = centurion_report(&[0xFF, 0x03, 0x11, 0x05]);
        let status_zero = centurion_report(&[0x03, 0x01, 0x00, 0x00, 0x00, 0x00]);
        let status_one = centurion_report(&[0x03, 0x01, 0x00, 0x00, 0x00, 0x01]);
        let mut io = CenturionScript::new(vec![
            vec![root_bridge.clone()],
            vec![refused.clone()],
            vec![status_zero.clone()],
        ]);
        assert_eq!(centurion_read(&mut io, true, 1500), CenturionBattery::Asleep);
        assert_eq!(io.sent.len(), 3);
        assert_eq!(
            &io.sent[2][..6],
            &[0x50, 0x23, 0x03, 0x00, 0x03, 0x01]
        );
        let mut io = CenturionScript::new(vec![
            vec![root_bridge.clone()],
            vec![refused],
            vec![status_one.clone()],
        ]);
        assert_eq!(centurion_read(&mut io, true, 1500), CenturionBattery::Missing);

        // ack 后不应答：查桥状态，计数 0 → Asleep，非 0 → Missing。
        let mut io = CenturionScript::new(vec![
            vec![root_bridge.clone()],
            vec![ack.clone()],
            vec![status_zero],
        ]);
        assert_eq!(centurion_read(&mut io, true, 1500), CenturionBattery::Asleep);
        assert_eq!(io.sent.len(), 3);
        let mut io = CenturionScript::new(vec![
            vec![root_bridge.clone()],
            vec![ack],
            vec![status_one],
        ]);
        assert_eq!(centurion_read(&mut io, true, 1500), CenturionBattery::Missing);

        // 无 ack 静默：不再查桥状态。
        let mut io = CenturionScript::new(vec![vec![root_bridge.clone()], Vec::new()]);
        assert_eq!(centurion_read(&mut io, true, 1500), CenturionBattery::Missing);
        assert_eq!(io.sent.len(), 2, "未收到 ack 不应再问桥状态");

        // 耳机特性查询返回内层错误 → Missing，不再查桥状态。
        let error = centurion_report(&[0x03, 0x10, 0x00, 0x05, 0x00, 0xFF, 0x00, 0x01, 0x05]);
        let mut io = CenturionScript::new(vec![vec![root_bridge.clone()], vec![error]]);
        assert_eq!(centurion_read(&mut io, true, 1500), CenturionBattery::Missing);
        assert_eq!(io.sent.len(), 2);

        // 多帧/无关帧/其他 feature 应答应被忽略，直到收到匹配应答。
        let stray_raw = vec![0x51u8; 64];
        let stray_feature = centurion_report(&[
            0x03, 0x10, 0x00, 0x06, 0x00, 0x05, 0x01, 0x50, 0x00, 0x00,
        ]);
        let ack = centurion_report(&[0x03, 0x11, 0x00, 0x05]);
        let feature_answer = centurion_report(&[
            0x03, 0x10, 0x00, 0x06, 0x00, 0x00, 0x01, 0x04, 0x00, 0x01,
        ]);
        let battery_answer = centurion_report(&[
            0x03, 0x10, 0x00, 0x06, 0x00, 0x04, 0x01, 0x43, 0x43, 0x00,
        ]);
        let mut io = CenturionScript::new(vec![
            vec![root_bridge],
            vec![stray_raw, stray_feature, ack.clone(), feature_answer],
            vec![ack, battery_answer],
        ]);
        assert_eq!(
            centurion_read(&mut io, true, 1500),
            CenturionBattery::Level {
                level: 67,
                charging: false
            }
        );
    }

    #[test]
    fn logitech_centurion_interface_gate_and_bridged_pids() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["logitech-centurion"];
        assert!(!profile_needs_product_strings(profile));
        for (pid, interface) in [
            ("0B18", Some(3u8)),
            ("0B45", Some(3)),
            ("0B2E", Some(3)),
            ("0B35", Some(5)),
            ("0B18", None),
            ("0B45", None),
            ("0B2E", None),
            ("0B35", None),
        ] {
            assert!(
                profile_interface_ok(
                    profile,
                    &virtual_iface_full("046D", pid, 0xFFA0, 0x0001, 64, 64, 0, interface)
                ),
                "{pid} iface={interface:?} 应放行"
            );
        }
        for (vid, pid, page, usage, in_len, out_len, interface) in [
            ("046D", "0B45", 0xFFA0u16, 0x0001u16, 63u16, 64u16, Some(3u8)),
            ("046D", "0B45", 0xFFA0, 0x0001, 64, 63, Some(3)),
            ("046D", "0B45", 0xFFA0, 0x0002, 64, 64, Some(3)),
            ("046D", "0B45", 0xFF00, 0x0001, 64, 64, Some(3)),
            ("046D", "0B45", 0xFFA0, 0x0001, 64, 64, Some(5)),
            ("046D", "0B35", 0xFFA0, 0x0001, 64, 64, Some(3)),
            ("046D", "0B21", 0xFFA0, 0x0001, 64, 64, Some(3)),
            ("0461", "0B45", 0xFFA0, 0x0001, 64, 64, Some(3)),
        ] {
            assert!(
                !profile_interface_ok(
                    profile,
                    &virtual_iface_full(vid, pid, page, usage, in_len, out_len, 0, interface)
                ),
                "{vid}:{pid} page={page:#06X} usage={usage:#06X} in={in_len} out={out_len} iface={interface:?} 应拒绝"
            );
        }
        for (pid, bridged) in [
            ("0B18", true),
            ("0B45", true),
            ("0B35", true),
            (" 0b35 ", true),
            ("0B2E", false),
            ("0B21", false),
            ("", false),
        ] {
            assert_eq!(logitech_centurion_is_bridged(pid), bridged, "PID {pid}");
        }
    }

    #[test]
    fn ajazz_ahub_frames_parse_and_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["ajazz-ahub"];
        assert_eq!(profile.known_ids.len(), 60);

        // 64B 输出报告 0B <cmd>，其余补零。
        let request = ajazz_ahub_request(0x13);
        assert_eq!((request.len(), request[0], request[1]), (64, 0x0B, 0x13));
        assert!(request[2..].iter().all(|&byte| byte == 0));
        assert_eq!(ajazz_ahub_request(0x14)[1], 0x14);

        // 14 awake / asleep；长度/结果/命令不符拒绝。
        assert_eq!(
            parse_ajazz_ahub_awake(&[0x0A, 0x14, 0x03, 0x00, 0x01]),
            Some(true)
        );
        assert_eq!(
            parse_ajazz_ahub_awake(&[0x0A, 0x14, 0x03, 0x00, 0x00]),
            Some(false)
        );
        for bad in [
            vec![0x0A, 0x14, 0x03, 0x00],
            vec![0x0A, 0x14, 0x00, 0x00, 0x01],
            vec![0x0A, 0x14, 0x03, 0x01, 0x01],
            vec![0x0B, 0x14, 0x03, 0x00, 0x01],
            vec![0x0A, 0x13, 0x03, 0x00, 0x01],
            vec![0x0B, 0x14],
        ] {
            assert_eq!(parse_ajazz_ahub_awake(&bad), None, "{bad:02X?}");
        }

        // 13 应答：BrimDeck #509 实测帧模板。
        let info = |charging: u8, level: u8, linked: u8| {
            let mut r = vec![
                0x0A, 0x13, 0x37, 0x00, 0x00, 0xFE, 0xF6, 0x98, 0xCD, 0xE3, 0x85, 0x2B, 0x01,
                0x2B, 0x01, 0x02, 0x01, 0x01, 0x48, 0x00, 0x01,
            ];
            r[17] = charging;
            r[18] = level;
            r[20] = linked;
            r
        };
        assert_eq!(
            parse_ajazz_ahub_battery(&info(0, 0x48, 1), true),
            Some(AhubReply::Level {
                level: 72,
                charging: false
            })
        );
        assert_eq!(
            parse_ajazz_ahub_battery(&info(1, 0x60, 1), true),
            Some(AhubReply::Level {
                level: 96,
                charging: true
            })
        );
        assert_eq!(
            parse_ajazz_ahub_battery(&info(0, 0x48, 0), true),
            Some(AhubReply::Asleep)
        );
        // 线材忽略接收器可及位（[20] 不作为休眠判据）。
        assert_eq!(
            parse_ajazz_ahub_battery(&info(1, 0x48, 0), false),
            Some(AhubReply::Level {
                level: 72,
                charging: true
            })
        );
        assert_eq!(parse_ajazz_ahub_battery(&info(0, 0, 1), true), None);
        assert_eq!(parse_ajazz_ahub_battery(&info(0, 101, 1), true), None);
        let mut failed_result = info(0, 0x48, 1);
        failed_result[3] = 0x01;
        let mut zero_length = info(0, 0x48, 1);
        zero_length[2] = 0x00;
        let mut short = info(0, 0x48, 1);
        short.truncate(20);
        let mut wrong_command = info(0, 0x48, 1);
        wrong_command[1] = 0x14;
        for bad in [
            vec![0x0B, 0x13],
            failed_result,
            zero_length,
            short,
            wrong_command,
            ajazz_ahub_request(0x13).to_vec(),
            vec![0x0A, 0x13, 0x37, 0x00, 0x00],
        ] {
            assert_eq!(parse_ajazz_ahub_battery(&bad, true), None, "{bad:02X?}");
        }

        // 线材/接收器分组：每组首 PID 为线材（BrimDeck AhubModels）。
        for cable in ["ED06", "ed01", "EF01", "ED52", "ED17"] {
            assert!(ajazz_ahub_is_cable(cable), "{cable}");
        }
        for receiver in ["ED00", "ED05", "EF02", "ED20"] {
            assert!(!ajazz_ahub_is_cable(receiver), "{receiver}");
        }

        // 接口门控：363C、FFA0:0002、in>=21、out>=64。
        assert!(profile_interface_ok(
            profile,
            &virtual_iface_full("363C", "ED00", 0xFFA0, 0x0002, 21, 64, 0, None)
        ));
        assert!(profile_interface_ok(
            profile,
            &virtual_iface_full("363C", "FC08", 0xFFA0, 0x0002, 64, 64, 0, None)
        ));
        for bad in [
            virtual_iface_full("363D", "ED00", 0xFFA0, 0x0002, 21, 64, 0, None),
            virtual_iface_full("363C", "ED00", 0xFFA0, 0x0001, 21, 64, 0, None),
            virtual_iface_full("363C", "ED00", 0xFF00, 0x0002, 21, 64, 0, None),
            virtual_iface_full("363C", "ED00", 0xFFA0, 0x0002, 20, 64, 0, None),
            virtual_iface_full("363C", "ED00", 0xFFA0, 0x0002, 21, 63, 0, None),
        ] {
            assert!(!profile_interface_ok(profile, &bad));
        }
        // 0xED20 是 K203 键盘，不在 AHUB 集合。
        assert!(for_ids("363C", "ED20", "", &table).is_none());
        assert!(profile.known_ids.iter().all(|known| known.pid != "ED20"));
        assert_eq!(
            for_ids("363C", "ED00", "", &table).map(|item| item.id.as_str()),
            Some("ajazz-ahub")
        );
        assert!(
            !table["thunderobot-ml903"]
                .known_ids
                .iter()
                .any(|known| known.vid == "363C" && known.pid == "ED00")
        );
    }

    #[test]
    fn alienware_pro_keyboard_parser_and_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["alienware-pro-wireless"];
        assert_eq!(profile.label, "外星人 Alienware Pro Wireless 键盘");
        assert_eq!(profile.vendor, "外星人 Alienware");
        assert_eq!(profile.known_ids.len(), 1);
        assert_eq!(profile.known_ids[0].vid, "413C");
        assert_eq!(profile.known_ids[0].pid, "211D");
        assert!(
            profile.notes.contains("来源") && profile.notes.contains("未实机验证")
        );
        assert!(!table.contains_key("alienware-aw920h"));

        for (raw, want) in [
            (vec![0x0E, 0xA1, 37, 0x00], Some((37, false))),
            (vec![0x0E, 0xA1, 92, 0x04], Some((92, true))),
            (vec![0x00, 0x0E, 0xA1, 55, 0x04], Some((55, true))),
            (vec![0x0E, 0xA1, 1, 0x00], Some((1, false))),
            (vec![0x0E, 0xA1, 100, 0x00], Some((100, false))),
            (vec![0x0E, 0xA1, 0, 0x00], None),
            (vec![0x0E, 0xA1, 101, 0x00], None),
            (vec![0x0E, 0xA2, 37, 0x00], None),
            (vec![0x0F, 0xA1, 37, 0x00], None),
            (vec![0x0E, 0xA1, 37], None),
            (vec![0x00, 0x0E, 0xA1], None),
            (vec![0x00, 0x0E, 0xA1, 0, 0, 0, 0], None),
        ] {
            assert_eq!(parse_alienware_pro(&raw), want, "{raw:02X?}");
        }

        assert!(profile_interface_ok(
            profile,
            &virtual_iface_full("413C", "211D", 0xFF00, 0x0001, 5, 0, 65, Some(1))
        ));
        assert!(profile_interface_ok(
            profile,
            &virtual_iface_full("413C", "211D", 0xFF00, 0x0001, 64, 64, 65, Some(1))
        ));
        for bad in [
            virtual_iface_full("413C", "211D", 0xFF00, 0x0001, 5, 0, 64, Some(1)),
            virtual_iface_full("413C", "211D", 0xFF00, 0x0001, 4, 0, 65, Some(1)),
            virtual_iface_full("413C", "211D", 0xFF00, 0x0001, 5, 0, 65, Some(0)),
            virtual_iface_full("413C", "211D", 0xFF00, 0x0002, 5, 0, 65, Some(1)),
            virtual_iface_full("413C", "211D", 0xFF01, 0x0001, 5, 0, 65, Some(1)),
            virtual_iface_full("413D", "211D", 0xFF00, 0x0001, 5, 0, 65, Some(1)),
            virtual_iface_full("413C", "211E", 0xFF00, 0x0001, 5, 0, 65, Some(1)),
        ] {
            assert!(!profile_interface_ok(profile, &bad));
        }
    }
    #[test]
    fn nuphy_offsets_prefer_mode_then_func1_and_func0() {
        assert_eq!(nuphy_offsets(Some(0)), vec![0x20, 0x60]);
        assert_eq!(nuphy_offsets(Some(1)), vec![0x60, 0x20]);
        assert_eq!(nuphy_offsets(Some(2)), vec![0xA0, 0x60, 0x20]);
        assert_eq!(nuphy_offsets(None), vec![0x60, 0x20]);
    }

    #[test]
    fn rk_gcome_profile_uses_fixed_offset_20() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["rk-gcome"];
        assert_eq!(
            profile.request.payload,
            vec![0x00, 0x55, 0x05, 0x00, 0x21, 0x01, 0x20, 0x00, 0x00]
        );
        assert_eq!(profile.match_rule.usage_page, 0x0001);
        assert_eq!(profile.match_rule.usage, Some(0x0000));
        assert!(profile_interface_ok(
            profile,
            &virtual_interface("19F5", "8F1F", "", 0x0001, 0x0000, 65, 65)
        ));
        assert!(!profile_interface_ok(
            profile,
            &virtual_interface("19F5", "8F1F", "", 0x0001, 0x0000, 64, 64)
        ));
        let mut reply = vec![0u8; 64];
        reply[..8].copy_from_slice(&[0xAA, 0x05, 0x00, 0x00, 0x01, 0x20, 0x00, 0x00]);
        reply[8] = 0x80 | 65;
        reply[3] = reply[4..].iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        assert_eq!(parse_nuphy_battery(&reply, 0x20), Some((65, true)));
        assert_eq!(parse_report(profile, &reply, false), (Some(65), true));
        // 带前导 0 报告 ID 的 65B 缓冲也按 G-COME 解析。
        let mut prefixed = vec![0x00];
        prefixed.extend_from_slice(&reply);
        assert_eq!(parse_nuphy_battery(&prefixed, 0x20), Some((65, true)));
    }

    #[test]
    fn dareu_togran_report_zero_and_cable_detection() {
        assert!(dareu_togran_is_cable("0046"));
        assert!(dareu_togran_is_cable("1082"));
        assert!(dareu_togran_is_cable("1129"));
        assert!(!dareu_togran_is_cable("0042"));
        assert!(!dareu_togran_is_cable("0112"));
        assert!(!dareu_togran_is_cable("1131"));
        assert!(!dareu_togran_is_cable("0078"));
        let mut reply = dareu_togran_request_with_report(0x00, 0, [0x04, 0x07, 0x80]);
        reply[1] |= 2;
        reply[7..10].copy_from_slice(&[1, 82, 100]);
        assert!(dareu_togran_answered_with_report(
            &reply,
            0x00,
            0x00,
            [0x04, 0x07, 0x80]
        ));
        assert!(!dareu_togran_answered_with_report(
            &reply,
            0x00,
            0x10,
            [0x04, 0x07, 0x80]
        ));
        assert_eq!(dareu_togran_battery(&reply), Some((82, true)));
        // report 0 的应答不能被 report 0x0A 误认。
        assert!(!dareu_togran_answered(&reply, [0x04, 0x07, 0x80]));
    }

    #[test]
    fn iqunix_itx_pro_parser_and_profile_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["iqunix-itx-pro"];
        let mut frame = vec![0x55u8, 0x65, 60, 0x03];
        frame.resize(64, 0);
        assert_eq!(parse_report(profile, &frame, false), (Some(60), true));
        assert_eq!(parse_iqunix_itx_pro(&frame), (Some(60), true));
        frame[3] = 0x04;
        assert_eq!(parse_report(profile, &frame, false), (Some(60), false));
        frame[3] = 0x1A;
        assert_eq!(parse_report(profile, &frame, false).0, None);
        let mut echo = vec![0x55u8, 0x65, 0x01, 0x00];
        echo.resize(64, 0);
        assert_eq!(parse_report(profile, &echo, false).0, None);
        let mut disconnected = vec![0x55u8, 0x65, 0xFE, 0x00];
        disconnected.resize(64, 0);
        assert_eq!(parse_report(profile, &disconnected, false).0, None);
        assert!(profile_interface_ok(
            profile,
            &virtual_interface("3869", "60EA", "", 0xFF90, 0x0001, 8, 64)
        ));
        assert!(!profile_interface_ok(
            profile,
            &virtual_interface("3869", "60EA", "", 0xFF90, 0x0001, 7, 64)
        ));
    }

    #[test]
    fn gravastar_kc_profile_gate_rejects_standard_collections() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["gravastar-kc"];
        assert!(profile_interface_ok(
            profile,
            &virtual_interface("362D", "FF1C", "", 0xFFC1, 0x0001, 64, 64)
        ));
        assert!(profile_interface_ok(
            profile,
            &virtual_interface("362D", "FF1C", "", 0xFF00, 0x0001, 21, 21)
        ));
        assert!(!profile_interface_ok(
            profile,
            &virtual_interface("362D", "FF1C", "", 0x0001, 0x0002, 64, 64)
        ));
        assert!(!profile_interface_ok(
            profile,
            &virtual_interface("362D", "FF1C", "", 0xFFC1, 0x0001, 20, 64)
        ));
    }
    #[test]
    fn shinetek_and_gravastar_kc_profiles_parse_frames() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // Shinetek 鼠标线材：AA 55 CC 33 <cmd> <percent> <link> <charging>，前导 0 报告 ID。
        let mouse = &table["shinetek-mouse"];
        let mut frame = vec![0u8; 65];
        frame[1..5].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33]);
        frame[5] = 0xFD;
        frame[6] = 64;
        frame[7] = 3;
        frame[8] = 1;
        assert_eq!(parse_report(mouse, &frame, false), (Some(64), true));
        frame[8] = 0;
        assert_eq!(parse_report(mouse, &frame, false), (Some(64), false));
        frame[7] = 0;
        assert_eq!(parse_report(mouse, &frame, false).0, None);
        frame[7] = 1;
        frame[6] = 0;
        assert_eq!(parse_report(mouse, &frame, false).0, None);
        // Shinetek 键盘（复用 ajazz-ak820-max-plus）：[6] 电量 / [7] 链路 / [8] 充电。
        let keyboard = &table["ajazz-ak820-max-plus"];
        let mut kb = vec![0u8; 65];
        kb[1..6].copy_from_slice(&[0xAA, 0x55, 0xCC, 0x33, 0x0E]);
        kb[6] = 58;
        kb[7] = 1;
        kb[8] = 1;
        assert_eq!(parse_report(keyboard, &kb, false), (Some(58), true));
        kb[8] = 0;
        assert_eq!(parse_report(keyboard, &kb, false), (Some(58), false));
        // GravaStar KC 鼠：B4 06 … [20] 低 7 位电量、bit7 充电。
        let kc = &table["gravastar-kc"];
        let mut kc_frame = vec![0u8; 64];
        kc_frame[0] = 0xB4;
        kc_frame[1] = 0x06;
        kc_frame[20] = 0x80 | 73;
        assert_eq!(parse_report(kc, &kc_frame, false), (Some(73), true));
        kc_frame[20] = 73;
        assert_eq!(parse_report(kc, &kc_frame, false), (Some(73), false));
    }

    #[test]
    fn battery_hub_214_protocol_fixes_parse() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");

        // HyperX Cloud III S：06 回包 [6] 电量、[6..8] 全零为无读数；48 回包 [6] 1 充电。
        let cloud3s = &table["hyperx-cloud-iii-s-02cc"];
        let mut c3s = vec![0u8; 52];
        c3s[..6].copy_from_slice(&[0x0C, 0x02, 0x03, 0x01, 0x00, 0x06]);
        c3s[6] = 78;
        assert_eq!(parse_report(cloud3s, &c3s, false), (Some(78), false));
        let mut zero = c3s.clone();
        zero[6] = 0;
        assert_eq!(parse_report(cloud3s, &zero, false).0, None);
        let mut charge = vec![0u8; 52];
        charge[..6].copy_from_slice(&[0x0C, 0x02, 0x03, 0x01, 0x00, 0x48]);
        charge[6] = 1;
        assert_eq!(parse_frames(cloud3s, &[c3s.clone(), charge.clone()], false), (Some(78), true));
        charge[6] = 2;
        assert_eq!(parse_frames(cloud3s, &[c3s, charge], false), (Some(78), false));

        // Cloud III / II Core：66 89 零帧跳过；66 8A 充电。
        let cloud3 = &table["hyperx-cloud3-wireless"];
        let mut c3 = vec![0u8; 62];
        c3[..5].copy_from_slice(&[0x66, 0x89, 0x00, 0x01, 77]);
        assert_eq!(parse_report(cloud3, &c3, false), (Some(77), false));
        let mut zero66 = vec![0u8; 62];
        zero66[..5].copy_from_slice(&[0x66, 0x89, 0, 0, 0]);
        assert_eq!(parse_report(cloud3, &zero66, false).0, None);
        let mut charging66 = vec![0u8; 62];
        charging66[..3].copy_from_slice(&[0x66, 0x8A, 1]);
        assert_eq!(parse_frames(cloud3, &[c3, charging66], false), (Some(77), true));

        // Cloud II Wireless：[5..7] 全零零帧拒绝。
        let cloud2 = &table["hyperx-cloud2-wireless"];
        let mut c2 = vec![0u8; 52];
        c2[..4].copy_from_slice(&[0x06, 0xFF, 0xBB, 0x02]);
        c2[5] = 1;
        c2[6] = 1;
        c2[7] = 64;
        assert_eq!(parse_report(cloud2, &c2, false), (Some(64), false));
        c2[5] = 0;
        c2[6] = 0;
        c2[7] = 0;
        assert_eq!(parse_report(cloud2, &c2, false).0, None);

        // ROG Cetra SpeedNova：左右耳取有效较低值；CC 12 08 [5]&3 充电，0xFF 未知。
        let cetra = &table["asus-rog-cetra"];
        let mut ct = vec![0u8; 64];
        ct[..3].copy_from_slice(&[0xCC, 0x12, 0x07]);
        ct[6] = 60;
        ct[7] = 41;
        assert_eq!(parse_report(cetra, &ct, false), (Some(41), false));
        ct[6] = 0;
        ct[7] = 0;
        assert_eq!(parse_report(cetra, &ct, false).0, None);
        let mut nak = vec![0u8; 64];
        nak[..3].copy_from_slice(&[0xCC, 0xFF, 0xAA]);
        assert_eq!(parse_report(cetra, &nak, false).0, None);
        let mut ctc = vec![0u8; 64];
        ctc[..3].copy_from_slice(&[0xCC, 0x12, 0x07]);
        ctc[6] = 60;
        ctc[7] = 41;
        let mut chg = vec![0u8; 64];
        chg[..3].copy_from_slice(&[0xCC, 0x12, 0x08]);
        chg[5] = 1;
        assert_eq!(parse_frames(cetra, &[ctc.clone(), chg.clone()], false), (Some(41), true));
        chg[5] = 0xFF;
        assert_eq!(parse_frames(cetra, &[ctc.clone(), chg], false), (Some(41), false));
        assert!(asus_rog_cetra_charging(&[0xCC, 0x12, 0x08, 0, 0, 0x02]));

        // SteelSeries Rival 3 / 650：离线、越界、1830 充电字节约束。
        let rival3 = &table["steelseries-rival3-wireless"];
        assert_eq!(parse_report(rival3, &[25, 0, 1], false), (Some(25), true));
        assert_eq!(parse_report(rival3, &[25, 0xFF, 1], false).0, None);
        assert_eq!(parse_report(rival3, &[0x40, 0xFF, 1], false).0, None);
        assert_eq!(parse_report(rival3, &[0, 0, 0], false).0, None);
        assert_eq!(rival3_reply(&[25, 0, 1], "1830"), Some((25, true)));
        assert_eq!(rival3_reply(&[25, 0, 2], "1830"), None);
        assert_eq!(rival3_reply(&[25, 0, 2], "1872"), Some((25, true)));
        let rival650 = &table["steelseries-rival650-wireless"];
        assert_eq!(parse_report(rival650, &[80, 0, 1], false), (Some(80), true));
        assert_eq!(parse_report(rival650, &[0x40, 0xFF, 1], false).0, None);
        assert_eq!(parse_report(rival650, &[0, 0, 0], false).0, None);
        assert_eq!(parse_report(rival650, &[101, 0, 0], false).0, None);

        // Cloud Flight：电压低于 3000mV 视为无活电池。
        let flight = &table["hyperx-cloud-flight-16c4"];
        let mut cf = vec![0u8; 20];
        cf[..3].copy_from_slice(&[0x21, 0xFF, 0x05]);
        cf[3] = 0x0B;
        cf[4] = 0xB7; // 2999mV
        assert_eq!(parse_report(flight, &cf, false).0, None);
        cf[3] = 0x0F;
        cf[4] = 0xA0; // 4000mV
        assert_eq!(parse_report(flight, &cf, false).0, Some(100));

        // MCHOSE 反码：配对 VID/休眠/电量校验，支持 0x12/0x11 与 5253 L7 Ultra+。
        let mut p = [0u8; 11];
        p[0] = 0x37;
        p[1] = 0x38;
        p[9] = 55;
        p[10] = 1;
        let mut raw = [0u8; 65];
        raw[0] = 0x12;
        raw[1] = 0xF9;
        for (index, byte) in p.iter().enumerate() {
            raw[2 + index] = byte ^ 0xFF;
        }
        assert_eq!(
            parse_mchose_inverted_reply(&raw, 0x12, "3837", "4011"),
            MchoseInvertedReply::Reading { level: 55, charging: true }
        );
        assert_eq!(
            parse_mchose_inverted_reply(&raw, 0x11, "3837", "4011"),
            MchoseInvertedReply::Invalid
        );
        assert_eq!(
            parse_mchose_inverted_reply(&raw, 0x12, "5253", "1001"),
            MchoseInvertedReply::Invalid
        );
        let mut l7 = p;
        l7[2] = 0x16;
        l7[3] = 0x40; // model 0x4016
        let mut l7_raw = raw;
        for (index, byte) in l7.iter().enumerate() {
            l7_raw[2 + index] = byte ^ 0xFF;
        }
        assert_eq!(
            parse_mchose_inverted_reply(&l7_raw, 0x12, "5253", "1020"),
            MchoseInvertedReply::Reading { level: 55, charging: true }
        );
        let mut sleeping = [0u8; 65];
        sleeping[0] = 0x12;
        sleeping[1] = 0xF9;
        sleeping[2..13].fill(0xFF);
        assert_eq!(
            parse_mchose_inverted_reply(&sleeping, 0x12, "3837", "4011"),
            MchoseInvertedReply::Asleep
        );
        let mut decoded = [0u8; 65];
        decoded[0] = 0xEE;
        decoded[1] = 0x06;
        decoded[2..13].copy_from_slice(&p);
        assert_eq!(parse_mchose_inverted_decoded(&decoded), Ok((55, true)));

        // Delux M800 Pro 帧解析与 NVIDIA SHIELD / Arctis 7 2018 应答解析。
        let mut delux = [0u8; 33];
        delux[0] = 0x0C;
        delux[2] = 0x20;
        delux[18] = 55;
        delux[19] = 1;
        assert_eq!(parse_delux_m800_reply(&delux), Some((55, true)));
        delux[19] = 0;
        assert_eq!(parse_delux_m800_reply(&delux), Some((55, false)));
        delux[18] = 0;
        assert_eq!(parse_delux_m800_reply(&delux), None);

        let mut shield = [0u8; 64];
        shield[0] = 0x03;
        shield[1] = 0x07;
        shield[5] = 3;
        assert_eq!(nvidia_shield_level_reply(&shield, "7210"), Some((60, false)));
        shield[14] = 88;
        assert_eq!(nvidia_shield_level_reply(&shield, "7214"), Some((88, false)));
        assert_eq!(nvidia_shield_level_reply(&shield, "7210"), Some((60, false)));
        let mut shield_chg = [0u8; 64];
        shield_chg[..2].copy_from_slice(&[0x03, 0x3A]);
        shield_chg[3] = 1;
        assert_eq!(nvidia_shield_charging_reply(&shield_chg), Some(true));
        shield_chg[3] = 0;
        assert_eq!(nvidia_shield_charging_reply(&shield_chg), Some(false));

        assert_eq!(arctis7_2018_link_reply(&[0x06, 0x14, 0x03]), Some(true));
        assert_eq!(arctis7_2018_link_reply(&[0x06, 0x14, 0x02]), Some(false));
        assert_eq!(arctis7_2018_level_reply(&[0x06, 0x18, 0]), Some(None));
        assert_eq!(arctis7_2018_level_reply(&[0x06, 0x18, 85]), Some(Some(85)));
        assert_eq!(arctis7_2018_level_reply(&[0x06, 0x18, 0xFF]), Some(Some(100)));
    }

    #[test]
    fn rongyuan_keyboard_accepts_slots_one_and_three_and_rejects_bad_bits() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["rongyuan-keyboard"];
        let mut frame = [0u8; 65];
        frame[2] = 55;
        frame[4] = 0;
        frame[7] = 1;
        assert_eq!(parse_report(profile, &frame, false), (Some(55), false));
        frame[7] = 3;
        assert_eq!(parse_report(profile, &frame, false), (Some(55), false));
        // [7]==2 为鼠标槽，键盘 profile 必须拒绝，鼠标 profile 读 [3]。
        frame[7] = 2;
        frame[3] = 66;
        frame[5] = 0;
        assert_eq!(parse_report(profile, &frame, false).0, None);
        let mouse = &table["rongyuan-mouse"];
        assert_eq!(parse_report(mouse, &frame, false), (Some(66), false));
        frame[7] = 1;
        frame[3] = 0;
        // 休眠位 [4]==1、回显/0 值、[1]&0xFE、[9]&0x01 均拒绝。
        frame[4] = 1;
        assert_eq!(parse_report(profile, &frame, false).0, None);
        frame[4] = 0;
        frame[2] = 0;
        assert_eq!(parse_report(profile, &frame, false).0, None);
        frame[2] = 55;
        frame[1] = 0x02;
        assert_eq!(parse_report(profile, &frame, false).0, None);
        frame[1] = 0x01;
        assert_eq!(parse_report(profile, &frame, false), (Some(55), false));
        frame[1] = 0;
        frame[9] = 0x01;
        assert_eq!(parse_report(profile, &frame, false).0, None);
        frame[9] = 0x02;
        assert_eq!(parse_report(profile, &frame, false), (Some(55), false));
        let mut echo = [0u8; 65];
        echo[1] = 0xF7;
        assert_eq!(parse_report(profile, &echo, false).0, None);
    }

    #[test]
    fn langtu_t87_reply_and_shared_pid_product_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["langtu-t87-2g4"];
        assert!(profile_needs_product_strings(profile));
        assert!(profile_needs_product_strings(&table["scyrox-8k-eweadn-8k"]));
        let mut raw = [0u8; 33];
        raw[1..4].copy_from_slice(&[0x55, 0x10, 0x18]);
        raw[26] = 56;
        assert_eq!(parse_langtu_t87_reply(&raw), Some((56, false)));
        let short = &raw[1..];
        assert_eq!(parse_langtu_t87_reply(short), Some((56, false)));
        raw[26] = 0;
        assert_eq!(parse_langtu_t87_reply(&raw), None);
        raw[26] = 101;
        assert_eq!(parse_langtu_t87_reply(&raw), None);
        raw[26] = 56;
        raw[1] = 0xAA;
        assert_eq!(parse_langtu_t87_reply(&raw), None);
        // 同 PID 隔离：接口 3 + 双向 33B + 精确产品串，EWEADN/SONiX 产品不得触发 AA 10 18。
        let mut good = virtual_interface(
            "0C45",
            "FEFE",
            "Langtu T87-2.4G",
            0xFF60,
            0x0061,
            33,
            33,
        );
        good.dev.interface_no = Some(3);
        assert!(profile_interface_ok(profile, &good));
        for (product, interface_no, in_len, out_len) in [
            ("EWEADN X87 Pro", Some(3), 33, 33),
            ("AULA F87ProV2D Dongle", Some(3), 33, 33),
            ("Langtu T87-2.4G", Some(2), 33, 33),
            ("Langtu T87-2.4G", Some(3), 65, 65),
        ] {
            let mut bad = virtual_interface(
                "0C45",
                "FEFE",
                product,
                0xFF60,
                0x0061,
                in_len,
                out_len,
            );
            bad.dev.interface_no = interface_no;
            assert!(
                !profile_interface_ok(profile, &bad),
                "{product} iface {interface_no:?} {in_len}/{out_len}"
            );
        }
    }

    #[test]
    fn rapoo_vpr8_dock_filters_low_nibble_without_touching_vt_passive() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let dock = &table["rapoo-vpr8-dock-passive"];
        let mut frame = [0u8; 19];
        frame[0] = 0x07;
        frame[1] = 0x00;
        frame[7] = 0x01;
        frame[8] = 42;
        assert_eq!(parse_report(dock, &frame, false), (Some(42), false));
        frame[7] = 2;
        assert_eq!(parse_report(dock, &frame, false), (Some(42), true));
        frame[7] = 3;
        assert_eq!(parse_report(dock, &frame, false), (Some(42), true));
        frame[7] = 1;
        frame[1] = 0x10;
        assert_eq!(parse_report(dock, &frame, false), (Some(42), false));
        frame[1] = 0x02;
        assert_eq!(parse_report(dock, &frame, false).0, None);
        frame[1] = 0x01;
        assert_eq!(parse_report(dock, &frame, false).0, None);
        frame[1] = 0;
        frame[8] = 101;
        assert_eq!(parse_report(dock, &frame, false).0, None);
        frame[8] = 42;
        frame[0] = 0x08;
        assert_eq!(parse_report(dock, &frame, false).0, None);
        // 既有 24AE 通配 VT profile 行为不变（raw[1] 低 4 位不参与过滤）。
        let vt = &table["raptoo-vt-passive"];
        let mut vt_frame = [0u8; 19];
        vt_frame[0] = 0x07;
        vt_frame[1] = 0x02;
        vt_frame[7] = 1;
        vt_frame[8] = 50;
        assert_eq!(parse_report(vt, &vt_frame, false), (Some(50), false));
        // Voltide：byte7=2 充满 / 3 充电均算充电；其他值拒绝。
        vt_frame[7] = 2;
        assert_eq!(parse_report(vt, &vt_frame, false), (Some(50), true));
        vt_frame[7] = 3;
        assert_eq!(parse_report(vt, &vt_frame, false), (Some(50), true));
        vt_frame[7] = 0;
        assert_eq!(parse_report(vt, &vt_frame, false), (Some(50), false));
        vt_frame[7] = 4;
        assert_eq!(parse_report(vt, &vt_frame, false).0, None);
    }

    #[test]
    fn delux_inphic_passive_matches_beken_parse_frame() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["delux-inphic-passive"];
        let fa60 = |frame: [u8; 5]| parse_report_pid(profile, &frame, false, Some("FA60"));
        let fa65 = |frame: [u8; 5]| parse_report_pid(profile, &frame, false, Some("FA65"));
        let other = |frame: [u8; 5]| parse_report_pid(profile, &frame, false, Some("FA55"));
        // 正常放电 / 十分位缩放只对 FA60/FA61 的 0x10、0x4D、0x85 生效。
        assert_eq!(fa60([3, 0x4d, 0x40, 1, 75]), (Some(75), false));
        assert_eq!(fa60([3, 0x10, 0x40, 1, 6]), (Some(60), false));
        assert_eq!(fa60([3, 0x4d, 0x40, 1, 6]), (Some(60), false));
        assert_eq!(fa60([3, 0x85, 0x40, 1, 7]), (Some(70), false));
        assert_eq!(fa60([3, 0x10, 0x40, 1, 10]), (Some(100), false));
        assert_eq!(fa60([3, 0x10, 0x40, 1, 11]), (Some(11), false));
        assert_eq!(fa60([3, 0x85, 0x40, 1, 11]), (Some(11), false));
        assert_eq!(other([3, 0x10, 0x40, 1, 6]), (Some(6), false));
        assert_eq!(other([3, 0x4d, 0x40, 1, 6]), (Some(6), false));
        assert_eq!(other([3, 0x85, 0x40, 1, 7]), (Some(7), false));
        assert_eq!(parse_report(profile, &[3, 0x4d, 0x40, 1, 6], false), (Some(6), false));
        // X3 Max（0x4E）state=2 视为充电且取原始电量；其他非 8K 型号 state=2 仅取电量。
        assert_eq!(fa60([3, 0x4e, 0x40, 2, 75]), (Some(75), true));
        assert_eq!(fa60([3, 0x2a, 0x40, 2, 90]), (Some(90), false));
        assert_eq!(fa60([3, 0x8e, 0x40, 2, 100]), (Some(100), false));
        // 8K（FA65）state=2 固定 100% 非充电。
        assert_eq!(fa65([3, 0x4e, 0x40, 2, 75]), (Some(100), false));
        assert_eq!(fa65([3, 0x4e, 0x40, 1, 75]), (Some(75), false));
        assert_eq!(fa65([3, 0x10, 0x40, 1, 6]), (Some(6), false));
        // state=3 一律充电，满电也保留充电。
        assert_eq!(fa60([3, 0x10, 0x40, 3, 10]), (Some(100), true));
        assert_eq!(fa60([3, 0x2a, 0x40, 3, 90]), (Some(90), true));
        assert_eq!(fa60([3, 0x0e, 0x40, 3, 96]), (Some(96), true));
        // 其它 event/state 行为对齐 battery-hub parseFrame。
        assert_eq!(fa60([3, 0x07, 0x40, 0, 60]), (Some(60), false));
        assert_eq!(fa60([3, 0x07, 0x40, 4, 60]), (Some(60), false));
        assert_eq!(fa60([3, 0x07, 0x40, 1, 60]), (Some(60), false));
        assert_eq!(fa60([3, 0x07, 0x40, 3, 60]), (Some(60), true));
        assert_eq!(fa60([3, 0x95, 0x41, 1, 80]), (Some(80), false));
        assert_eq!(fa60([3, 0x07, 0x42, 1, 60]), (None, false));
        assert_eq!(fa60([3, 0x07, 0x40, 1, 0]), (None, false));
        assert_eq!(fa60([3, 0x07, 0x40, 1, 101]), (None, false));
        assert_eq!(fa60([3, 0x07, 0x01, 0, 0]), (None, false));
        // ARDOR GAMING Fury V2：model 0x00 按 state 高 4 位映射 25/50/75/100，非充电。
        for (state, capacity) in [
            (0x13, 25),
            (0x33, 50),
            (0x73, 75),
            (0xF3, 100),
            (0x17, 25),
            (0x37, 50),
            (0x77, 75),
            (0xF7, 100),
        ] {
            assert_eq!(
                fa60([3, 0x00, 0x40, state, 0]),
                (Some(capacity), false),
                "Fury state 0x{state:02X}"
            );
        }
        assert_eq!(fa60([3, 0x00, 0x41, 0x13, 0]), (None, false));
        assert_eq!(fa60([3, 0x00, 0x40, 0x23, 0]), (None, false));
    }

    #[test]
    fn corsair_nxp_battery_parses_level_and_status() {
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 4, 1]), Some((100, false)));
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 3, 1]), Some((50, false)));
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 2, 1]), Some((30, false)));
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 1, 1]), Some((15, false)));
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 4, 2]), Some((100, true)));
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 4, 3]), Some((100, false)));
        assert_eq!(
            parse_corsair_nxp_battery(&[0x00, 0x0E, 0x50, 0, 0, 4, 3]),
            Some((100, false))
        );
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 0, 1]), None);
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 5, 1]), None);
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 1, 0]), None);
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 1, 4]), None);
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x51, 0, 0, 1, 1]), None);
        assert_eq!(parse_corsair_nxp_battery(&[0x0E, 0x50, 0, 0, 1]), None);
    }

    #[test]
    fn cherry_xtrfy_k63w_builds_checksum_and_parses_states() {
        let online = cherry_k63w_request(&[0x04, 0x00, 0x00, 0xAA]);
        assert_eq!(&online[..4], &[0x04, 0xAA, 0x00, 0xAA]);
        let battery = cherry_k63w_request(&[0x04, 0x00, 0x00, 0x9A, 0x06]);
        assert_eq!(&battery[..5], &[0x04, 0xA0, 0x00, 0x9A, 0x06]);
        let fallback = cherry_k63w_request(&[0x04, 0x00, 0x00, 0x1A, 0x06]);
        assert_eq!(&fallback[..5], &[0x04, 0x20, 0x00, 0x1A, 0x06]);

        let mut frame = [0u8; 10];
        frame[0] = 0x04;
        frame[3] = 0xAA;
        frame[7] = 0x00;
        frame[8] = 0xFF;
        assert_eq!(parse_cherry_k63w_online(&frame), Some(CherryK63wOnline::Online));
        frame[7] = 0xFF;
        assert_eq!(parse_cherry_k63w_online(&frame), Some(CherryK63wOnline::Unsupported));
        frame[7] = 0x00;
        frame[8] = 0x00;
        assert_eq!(parse_cherry_k63w_online(&frame), Some(CherryK63wOnline::Offline));

        let mut battery_frame = [0u8; 10];
        battery_frame[0] = 0x04;
        battery_frame[3] = 0x9A;
        battery_frame[7] = 0x00;
        battery_frame[8] = 75;
        battery_frame[9] = 1;
        assert_eq!(
            parse_cherry_k63w_battery(&battery_frame, 0x9A),
            Some(CherryK63wBattery::Reading { level: 75, charging: true })
        );
        battery_frame[7] = 0xFE;
        assert_eq!(
            parse_cherry_k63w_battery(&battery_frame, 0x9A),
            Some(CherryK63wBattery::Unsupported)
        );
        battery_frame[7] = 0x00;
        battery_frame[8] = 0;
        assert_eq!(
            parse_cherry_k63w_battery(&battery_frame, 0x9A),
            Some(CherryK63wBattery::Offline)
        );
        assert_eq!(parse_cherry_k63w_battery(&battery_frame, 0x1A), None);
        assert_eq!(parse_cherry_k63w_battery(&battery_frame[..9], 0x9A), None);
    }

    #[test]
    fn vgn_v98pro_v4_parser_handles_report_prefix_and_bounds() {
        let with_id = [0x09, 0x87, 0x00, 0x00, 0x01, 0x00, 0x20, 80, 0x10];
        assert_eq!(parse_vgn_v98pro_v4(&with_id), (Some(80), true));
        let without_id = [0x87, 0x00, 0x00, 0x01, 0x00, 0x20, 80, 0x00];
        assert_eq!(parse_vgn_v98pro_v4(&without_id), (Some(80), false));
        assert_eq!(parse_vgn_v98pro_v4(&with_id[..8]), (None, false));
        let mut bad = with_id;
        bad[7] = 0;
        assert_eq!(parse_vgn_v98pro_v4(&bad), (None, false));
        let mut bad = with_id;
        bad[6] = 57;
        assert_eq!(parse_vgn_v98pro_v4(&bad), (None, false));
        let mut flags = with_id;
        flags[8] = 0x01;
        assert_eq!(parse_vgn_v98pro_v4(&flags), (Some(80), false));
    }

    #[test]
    fn eweadn_8k_applies_vgn_y2_voltage_curve_only_to_exact_product() {
        fn frame(level: u8, charging: u8, mv: u16) -> [u8; 17] {
            let mut f = [0u8; 17];
            f[0] = 0x08;
            f[1] = 0x04;
            f[6] = level;
            f[7] = charging;
            f[8..10].copy_from_slice(&mv.to_be_bytes());
            let sum: u32 = f[..16].iter().map(|byte| u32::from(*byte)).sum();
            f[16] = (0x55u32.wrapping_sub(sum) & 0xFF) as u8;
            f
        }
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["scyrox-8k-eweadn-8k"];
        let request = prepare_request_frame(profile, &profile.request.payload, 17).unwrap();
        assert_eq!(request.len(), 17);
        assert_eq!(request[16], 0x49);
        assert_eq!(
            parse_report(profile, &frame(65, 0, 3988), false),
            (Some(72), false)
        );
        assert_eq!(
            parse_report(profile, &frame(65, 1, 4200), false),
            (Some(100), true),
            "充电无 99% 上限"
        );
        assert_eq!(
            parse_report(profile, &frame(65, 0, 0), false),
            (Some(65), false),
            "电压为 0 时回退原始百分比"
        );
        assert_eq!(
            parse_report(profile, &frame(65, 0, 4900), false),
            (Some(65), false),
            "电压超范围时回退原始百分比"
        );
        let mut bad = frame(65, 0, 3988);
        bad[16] ^= 1;
        assert_eq!(parse_report(profile, &bad, false).0, None);
        let sample = frame(65, 0, 3988);
        assert_eq!(parse_report(profile, &sample[..16], false).0, None);
        assert_eq!(vgn_y2_voltage_percent(2500, false), Some(1));
        assert_eq!(vgn_y2_voltage_percent(3420, false), Some(5));
        assert_eq!(vgn_y2_voltage_percent(3988, false), Some(72));
        assert_eq!(vgn_y2_voltage_percent(4200, false), Some(100));
        assert_eq!(vgn_y2_voltage_percent(4200, true), Some(99));
        assert_eq!(vgn_y2_voltage_percent(2400, false), None);
        let mut good =
            virtual_interface("3554", "F517", "EWEADN 8K", 0xFF02, 0x0002, 17, 17);
        assert!(profile_interface_ok(profile, &good));
        for (product, in_len, out_len) in [
            ("Scyrox V8 8K", 17, 17),
            ("EWEADN 8K", 16, 17),
            ("EWEADN 8K", 17, 16),
        ] {
            let bad = virtual_interface(
                "3554",
                "F517",
                product,
                0xFF02,
                0x0002,
                in_len,
                out_len,
            );
            assert!(
                !profile_interface_ok(profile, &bad),
                "{product} {in_len}/{out_len}"
            );
        }
        // Scyrox 同 PID 不换算，仍取原始 [6] 百分比。
        let scyrox = &table["scyrox-8k"];
        assert_eq!(
            parse_report(scyrox, &frame(65, 0, 3988), false),
            (Some(65), false)
        );
        good.dev.product = "Scyrox V8 8K".to_string();
        assert!(!profile_interface_ok(profile, &good));
    }

    #[test]
    fn octans_20261227_parsers_and_interface_gates() {
        // FL-ESPORTS 0xFB：正常电量、休眠 0 样本、拒绝超范围/全零。
        assert_eq!(parse_fl_esports_kb_fb(&[0, 0, 55, 0, 0]), (Some(55), false));
        assert_eq!(parse_fl_esports_kb_fb(&[0, 0, 55, 1, 0]), (Some(0), false));
        assert_eq!(parse_fl_esports_kb_fb(&[0, 0, 101, 0, 0]), (None, false));
        assert_eq!(parse_fl_esports_kb_fb(&[0, 0, 0, 0, 0]), (None, false));
        assert_eq!(parse_fl_esports_kb_fb(&[0, 0, 55, 2, 0]), (None, false));

        // 联想 M600：无线直接取 raw_pct；有线按电压分档，满电不算充电。
        let mut lenovo = [0u8; 65];
        lenovo[1] = 0x0B;
        lenovo[3] = 0x92;
        lenovo[4] = 0x0E;
        lenovo[5] = 55;
        assert_eq!(parse_lenovo_m600(&lenovo, false, true), (Some(55), false));
        assert_eq!(parse_lenovo_m600(&lenovo, true, true), (Some(20), true));
        lenovo[3] = 0x0E;
        lenovo[4] = 0x10;
        lenovo[5] = 55;
        assert_eq!(parse_lenovo_m600(&lenovo, true, true), (Some(100), false));
        // M600s 第二张电压表边界：0x0ED8→20、0x0F3C→60、0x1003→80、0x1004→100。
        for (mv, expected) in [
            (0x0ED8u16, 20),
            (0x0F3Cu16, 60),
            (0x1003u16, 80),
            (0x1004u16, 100),
        ] {
            lenovo[3] = mv as u8;
            lenovo[4] = (mv >> 8) as u8;
            lenovo[5] = 55;
            assert_eq!(
                parse_lenovo_m600(&lenovo, true, false),
                (Some(expected), expected < 100),
                "{mv:#06X}"
            );
        }
        let mut lenovo_sleep = [0u8; 65];
        lenovo_sleep[1] = 0x0E;
        assert_eq!(parse_lenovo_m600(&lenovo_sleep, false, true), (None, false));
        lenovo[1] = 0x0B;
        lenovo[3] = 0;
        lenovo[4] = 0;
        lenovo[5] = 0;
        assert_eq!(parse_lenovo_m600(&lenovo, false, true), (None, false));

        // 凌豹 M9 被动 0x09：byte1 bit7 充电，byte2 高/低半字节上限。
        assert_eq!(parse_lingbao_m9(&[0x09, 0x45, 0x12]), (Some(69), false));
        assert_eq!(parse_lingbao_m9(&[0x09, 0xC5, 0x12]), (Some(69), true));
        assert_eq!(parse_lingbao_m9(&[0x09, 0xE5, 0x12]), (None, false));
        assert_eq!(parse_lingbao_m9(&[0x09, 0x45, 0x60]), (None, false));
        assert_eq!(parse_lingbao_m9(&[0x09, 0x45, 0x17]), (None, false));

        // 北通 KP40A：高半字节反查表 + 低半字节 bit3 翻转。
        let encode_kp40a = |value: u8| {
            (0..=255u8)
                .find(|byte| {
                    const HI: [u8; 16] = [0, 4, 6, 9, 12, 14, 2, 10, 15, 7, 1, 13, 5, 11, 8, 3];
                    ((HI[usize::from(byte >> 4)] << 4) | ((byte ^ 8) & 0x0F)) == value
                })
                .unwrap()
        };
        let mut kp40a = [0u8; 64];
        kp40a[0] = 0x02;
        kp40a[1] = 0xAD;
        kp40a[2] = encode_kp40a(65);
        kp40a[4] = encode_kp40a(1);
        assert_eq!(parse_beitong_kp40a(&kp40a), (Some(65), true));
        kp40a[4] = encode_kp40a(0);
        assert_eq!(parse_beitong_kp40a(&kp40a), (Some(65), false));
        kp40a[2] = encode_kp40a(0);
        assert_eq!(parse_beitong_kp40a(&kp40a), (None, false));
        kp40a[2] = encode_kp40a(101);
        assert_eq!(parse_beitong_kp40a(&kp40a), (None, false));

        // HECATE 单耳机（D0/E0）与 TWS（双耳掩码取较低电量）。
        assert_eq!(
            parse_hecate_headset_reply(&[0xD0, 0x35, 0xBB, 4, 0, 1, 77, 1], false),
            Some((77, true))
        );
        assert_eq!(
            parse_hecate_headset_reply(&[0xD0, 0x35, 0xBB, 4, 0, 0, 77, 1], false),
            None
        );
        assert_eq!(
            parse_hecate_headset_reply(&[0xE0, 0x35, 0xBB, 3, 1, 88, 1], true),
            Some((88, true))
        );
        assert_eq!(
            parse_hecate_tws_reply(&[0xD0, 0x35, 0xBB, 3, 0, 3, 80, 0x80 | 60]),
            Some((60, true))
        );
        assert_eq!(
            parse_hecate_tws_reply(&[0xD0, 0x35, 0xBB, 3, 0, 1, 0x80 | 88, 0]),
            Some((88, true))
        );
        assert_eq!(
            parse_hecate_tws_reply(&[0xD0, 0x35, 0xBB, 3, 0, 0, 80, 60]),
            None
        );

        // 新协议接口门控。
        let (profiles, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let fl = &profiles["fl-esports-kb-fb"];
        let mut fl_iface = virtual_interface("05AC", "024F", "FL-ESPORTS", 1, 6, 0, 0);
        fl_iface.dev.feat_len = 65;
        fl_iface.feat_len = 65;
        assert!(profile_interface_ok(fl, &fl_iface));
        fl_iface.dev.feat_len = 64;
        fl_iface.feat_len = 64;
        assert!(!profile_interface_ok(fl, &fl_iface));

        let lenovo_profile = &profiles["lenovo-legion-m600"];
        assert!(profile_interface_ok(
            lenovo_profile,
            &virtual_interface("17EF", "60E6", "", 1, 0, 65, 65)
        ));
        let lenovo_bad = virtual_interface("17EF", "60E6", "", 1, 0, 64, 65);
        assert!(!profile_interface_ok(lenovo_profile, &lenovo_bad));

        let lingbao = &profiles["lingbao-m9-passive"];
        assert!(profile_needs_product_strings(lingbao));
        assert!(profile_interface_ok(
            lingbao,
            &virtual_interface("379A", "0CF0", "LEOBOG M9", 0xFF05, 1, 33, 0)
        ));
        assert!(profile_interface_ok(
            lingbao,
            &virtual_interface("379A", "0CF0", "LEOBOG M9", 0xFF05, 4, 33, 0)
        ));
        assert!(!profile_interface_ok(
            lingbao,
            &virtual_interface("379A", "0CF0", "LEOBOG M9", 0xFF05, 1, 64, 0)
        ));
        assert!(!profile_interface_ok(
            lingbao,
            &virtual_interface("093A", "522C", "INCOTT G23", 0xFF05, 1, 33, 0)
        ));
        assert!(profile_interface_ok(
            lingbao,
            &virtual_interface("093A", "522C", "LINGBAO M9", 0xFF05, 1, 33, 0)
        ));

        let kp40a = &profiles["beitong-kp40a"];
        assert!(profile_interface_ok(
            kp40a,
            &virtual_interface("20BC", "5155", "", 0x00FF, 3, 64, 64)
        ));
        let kp40a_bad = virtual_interface("20BC", "5155", "", 0x00FF, 3, 64, 64);
        assert!(!profile_interface_ok(kp40a, &{
            let mut bad = kp40a_bad.clone();
            bad.feat_len = 9;
            bad
        }));

        let hecate = &profiles["hecate-headset-ff02"];
        assert!(profile_interface_ok(
            hecate,
            &virtual_interface("35BB", "A24A", "HECATE G2 MAX Standard", 0xFF02, 2, 64, 64)
        ));
        assert!(!profile_interface_ok(
            hecate,
            &virtual_interface("35BB", "A24A", "HECATE G2 MAX Standard", 0xFF02, 2, 32, 64)
        ));

        let rsr = &profiles["jamesdonkey-rsr5s"];
        let mut rsr_iface = virtual_interface("362D", "D028", "JamesDonkey RSR5S", 0xFFC1, 1, 64, 64);
        rsr_iface.dev.interface_no = Some(4);
        assert!(profile_interface_ok(rsr, &rsr_iface));
        assert_eq!(rsr.match_rule.interface, Some(4));
    }
    #[test]
    fn compx_writes_policy_checksum_and_echo_guard() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let v3 = &table["vxe-v3-nk"];
        assert_eq!(
            compx_write_policy(v3, "373B", "10C9"),
            CompxWritePolicy::SetOutputReport
        );
        assert_eq!(
            compx_write_policy(v3, "373B", "126C"),
            CompxWritePolicy::WriteFile
        );
        assert_eq!(
            compx_write_policy(v3, "25A7", "FA7B"),
            CompxWritePolicy::WriteFile
        );
        assert_eq!(
            compx_write_policy(&table["atk-a9-air"], "373B", "1278"),
            CompxWritePolicy::SetOutputReport
        );
        assert_eq!(
            compx_write_policy(&table["atk-f1-family"], "373B", "1303"),
            CompxWritePolicy::WriteFileThenSetOutputReport
        );
        assert_eq!(
            compx_write_policy(&table["compx-report8"], "373B", "129D"),
            CompxWritePolicy::WriteFileThenSetOutputReport
        );
        let request = prepare_request_frame(v3, &v3.request.payload, 17).unwrap();
        assert_eq!(request.len(), 17);
        assert_eq!(request, COMPX_POWER_QUERY);

        let fix = |frame: &mut [u8; 17]| {
            frame[16] = 0;
            let sum = frame[..16]
                .iter()
                .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
            frame[16] = 0x55u8.wrapping_sub(sum);
        };
        let mut reply = [0u8; 17];
        reply[..8].copy_from_slice(&[0x09, 0x04, 0x00, 0x00, 0x00, 0x02, 0x50, 0x00]);
        fix(&mut reply);
        assert_eq!(parse_report(v3, &reply, false), (Some(80), false));
        reply[7] = 1;
        fix(&mut reply);
        assert_eq!(parse_report(v3, &reply, false), (Some(80), true));
        let mut bad = reply;
        bad[16] ^= 1;
        assert_eq!(parse_report(v3, &bad, false), (None, false));
        // 回显查询（整包和 0x55）与全零载荷都必须拒绝。
        let mut echo = COMPX_POWER_QUERY;
        assert_eq!(parse_report(v3, &echo, false), (None, false));
        echo[0] = 0x09;
        fix(&mut echo);
        assert_eq!(parse_report(v3, &echo, false), (None, false));
    }

    #[test]
    fn ganss_cherry_xiberia_ak966_yjx_and_g7max_profiles_decode_and_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let ganss = &table["ganss-gs3104"];
        let mut frame = [0u8; 33];
        frame[0] = 0x55;
        frame[1] = 0x10;
        frame[2] = 0x18;
        frame[25] = 77;
        assert_eq!(parse_report(ganss, &frame, false), (Some(77), false));
        frame[26] = 1;
        assert_eq!(parse_report(ganss, &frame, false), (Some(77), true));
        frame[26] = 2;
        assert_eq!(parse_report(ganss, &frame, false), (Some(77), true));
        frame[26] = 3;
        assert_eq!(parse_report(ganss, &frame, false), (Some(77), false));
        frame[25] = 0;
        frame[26] = 1;
        assert_eq!(parse_report(ganss, &frame, false), (None, false));
        let request = prepare_request_frame(ganss, &ganss.request.payload, 33).unwrap();
        assert_eq!(request.len(), 33);
        assert_eq!(&request[..4], &[0x00, 0xAA, 0x10, 0x18]);
        assert!(profile_interface_ok(
            ganss,
            &virtual_interface("05AC", "024F", "  GS3104T-PRO  ", 0xFF60, 0x0061, 33, 33)
        ));
        assert!(!profile_interface_ok(
            ganss,
            &virtual_interface("05AC", "024F", "AULA F108 Pro", 0xFF60, 0x0061, 33, 33)
        ));
        assert!(!profile_interface_ok(
            ganss,
            &virtual_interface("05AC", "024F", "GS3075T", 0xFF60, 0x0061, 33, 33)
        ));

        let cherry = &table["cherry-pixiu75"];
        assert_eq!(cherry.request.transport, Transport::WriteRead);
        let request = prepare_request_frame(cherry, &cherry.request.payload, 64).unwrap();
        assert_eq!(&request[..5], &[0x04, 0x00, 0x00, 0x1A, 0x04]);
        let mut reply = [0u8; 64];
        reply[0] = 0x04;
        reply[3] = 0x1A;
        reply[4] = 0x04;
        reply[8] = 64;
        assert_eq!(parse_report(cherry, &reply, false), (Some(64), false));
        reply[9] = 1;
        assert_eq!(parse_report(cherry, &reply, false), (Some(64), true));
        reply[8] = 101;
        assert_eq!(parse_report(cherry, &reply, false), (None, false));
        reply[8] = 64;
        reply[0] = 0;
        assert_eq!(parse_report(cherry, &reply, false), (None, false));
        reply[0] = 0x04;
        assert_eq!(parse_report(cherry, &reply[..9], false), (None, false));

        let t7 = &table["xiberia-t7"];
        assert_eq!(t7.request.payload, vec![0x55, 0x65, 0x01]);
        assert!(!t7.known_ids.iter().any(|id| id.vid == "36F9" && id.pid.is_empty()));
        let mut reply = [0u8; 64];
        reply[0] = 0x55;
        reply[1] = 0x65;
        reply[2] = 52;
        reply[3] = 0x02;
        assert_eq!(parse_xiberia_5565(&reply), (Some(52), false));
        reply[3] = 0x03;
        assert_eq!(parse_xiberia_5565(&reply), (Some(52), true));
        reply[3] = 0x00;
        assert_eq!(parse_xiberia_5565(&reply), (Some(52), true));
        reply[2] = 100;
        reply[3] = 0x04;
        assert_eq!(parse_xiberia_5565(&reply), (Some(100), true));
        reply[2] = 52;
        reply[3] = 0x04;
        assert_eq!(parse_xiberia_5565(&reply), (None, false));
        reply[3] = 0x1A;
        assert_eq!(parse_xiberia_5565(&reply), (None, false));
        let mut echo = [0u8; 64];
        echo[0] = 0x55;
        echo[1] = 0x65;
        echo[2] = 0x01;
        assert_eq!(parse_xiberia_5565(&echo), (None, false));
        assert_eq!(parse_xiberia_5565(&reply[..63]), (None, false));

        // Actions 方案 55 10 01 状态帧：byte[4] 1=2.4G/2=有线，byte[7]&0x7F 电量。
        let mut status = [0u8; 64];
        status[0] = 0x55;
        status[1] = 0x10;
        status[2] = 0x01;
        status[4] = 1;
        status[7] = 79;
        assert_eq!(parse_xiberia_actions_status(&status), (Some(79), false));
        assert_eq!(parse_xiberia_t7(&status), (Some(79), false));
        assert_eq!(parse_report(t7, &status, false), (Some(79), false));
        status[4] = 2;
        status[7] = 0x80 | 64;
        assert_eq!(parse_xiberia_actions_status(&status), (Some(64), false));
        status[4] = 0;
        assert_eq!(parse_xiberia_actions_status(&status), (None, false));
        status[4] = 1;
        status[7] = 0;
        assert_eq!(parse_xiberia_actions_status(&status), (None, false));
        status[7] = 101;
        assert_eq!(parse_xiberia_actions_status(&status), (None, false));
        for (vid, pid, expected) in [
            ("36F9", "C010", false),
            ("36F9", "C009", true),
            ("36F9", "F039", true),
            ("36F9", "F009", true),
            ("36F9", "F027", true),
            ("10D6", "4801", true),
            ("36F9", "F016", false),
            ("36F9", "C001", false),
            ("36F9", "F008", false),
        ] {
            let dev = vxe_core::battery::DeviceSpec {
                vid: vid.to_string(),
                pid: pid.to_string(),
                ..vxe_core::battery::DeviceSpec::default()
            };
            assert_eq!(
                is_xiberia_actions_device(&dev),
                expected,
                "{vid}:{pid}"
            );
        }
        for (pid, product, ok) in [
            ("F016", "XIBERIA K03S", true),
            ("F016", "XIBERIA K03S PRO", false),
            ("F002", "XIBERIA K06S Wireless", true),
            ("F002", "XIBERIA K06S", false),
            ("F001", "XIBERIA T10 Wireless", true),
            ("F001", "XIBERIA T10", false),
            ("F008", "XIBERIA T7", true),
        ] {
            let iface = virtual_interface("36F9", pid, product, 0xFF90, 1, 64, 64);
            assert_eq!(profile_interface_ok(t7, &iface), ok, "{pid} {product}");
        }
        assert!(!profile_interface_ok(
            t7,
            &virtual_interface("36F9", "F008", "XIBERIA T7", 0xFF90, 1, 32, 64)
        ));
        assert!(t7.match_rule.usage_page == 0xFF90 && t7.match_rule.usage == Some(1));

        let k03s = &table["xiberia-k03s"];
        for product in [
            "XIBERIA K03S Wireless 7.1",
            "XIBERIA K03S Wireless 7.1 Headset",
            "K02S PRO",
            "XIBERIA K02S PRO",
            "K05S",
            "XIBERIA S21 Wireless 7.1",
        ] {
            assert!(profile_interface_ok(
                k03s,
                &virtual_interface("36F9", "C001", product, 0xFF90, 1, 64, 64)
            ));
        }
        assert!(!profile_interface_ok(
            k03s,
            &virtual_interface("36F9", "C001", "XIBERIA K03S PRO", 0xFF90, 1, 64, 64)
        ));

        let v75x = &table["atk-v75x"];
        let mut reply = [0u8; 64];
        reply[..4].copy_from_slice(&[0x04, 0x01, 0x00, 0x1A]);
        reply[8] = 85;
        reply[9] = 1;
        assert_eq!(parse_atk_v75x(&reply), (Some(85), true));
        reply[9] = 0;
        assert_eq!(parse_atk_v75x(&reply), (Some(85), false));
        reply[9] = 2;
        assert_eq!(parse_atk_v75x(&reply), (Some(85), true));
        reply[9] = 3;
        assert_eq!(parse_atk_v75x(&reply), (None, false));
        reply[9] = 1;
        reply[3] = 0xFF;
        assert_eq!(parse_atk_v75x(&reply), (None, false));
        reply[3] = 0x1A;
        reply[5] = 1;
        assert_eq!(parse_atk_v75x(&reply), (None, false));
        reply[5] = 0;
        reply[8] = 0;
        assert_eq!(parse_atk_v75x(&reply), (None, false));
        assert!(profile_interface_ok(
            v75x,
            &virtual_interface("320F", "5088", "AJAZZ AK966", 0xFF1C, 0x0092, 64, 64)
        ));
        assert!(!profile_interface_ok(
            v75x,
            &virtual_interface("320F", "5088", "RAINY 75", 0xFF1C, 0x0092, 64, 64)
        ));
        assert!(profile_interface_ok(
            v75x,
            &virtual_interface("320F", "5055", "ATK V75X", 0xFF1C, 0x0092, 64, 64)
        ));

        let yjx = &table["yjx-mouse-f0"];
        assert!(profile_needs_product_strings(yjx));
        let mut reply = [0u8; 64];
        reply[0] = 0xF0;
        reply[1] = 0x30;
        reply[2] = 1;
        reply[8] = 63;
        assert_eq!(parse_yjx_mouse(&reply), (Some(63), false));
        reply[9] = 1;
        assert_eq!(parse_yjx_mouse(&reply), (Some(63), true));
        reply[9] = 2;
        assert_eq!(parse_yjx_mouse(&reply), (None, false));
        reply[9] = 0;
        reply[2] = 2;
        assert_eq!(parse_yjx_mouse(&reply), (None, false));
        reply[2] = 1;
        reply[8] = 0;
        assert_eq!(parse_yjx_mouse(&reply), (None, false));
        for (product, ok) in [
            ("YJX Mouse", true),
            ("EWEADN A5 Pro", false),
            ("MCHOSE G7", false),
            ("ML MX301_2.4G", false),
        ] {
            assert_eq!(
                profile_interface_ok(
                    yjx,
                    &virtual_interface("A8A5", "2255", product, 0xFF01, 0x0010, 64, 64)
                ),
                ok,
                "{product}"
            );
        }
        assert!(!profile_interface_ok(
            yjx,
            &virtual_interface("A8A5", "2255", "YJX Mouse", 0xFF01, 0x0010, 65, 65)
        ));
        assert!(profile_interface_ok(
            yjx,
            &virtual_interface("A8A4", "2255", "", 0xFF01, 0x0010, 64, 64)
        ));

        let g7max = &table["mchose-g7-max"];
        let request = prepare_request_frame(g7max, &g7max.request.payload, 64).unwrap();
        assert_eq!(&request[..7], &[0x03, 0x22, 0x50, 0x00, 0x02, 0x4F, 0x81]);
        let mut reply = [0u8; 64];
        reply[..7].copy_from_slice(&[0x03, 0x50, 0x00, 0x0B, 0x02, 0x01, 0x40]);
        assert_eq!(parse_report(g7max, &reply, false), (Some(64), false));
        reply[6] = 0x80 | 72;
        assert_eq!(parse_report(g7max, &reply, false), (Some(72), true));
        reply[4] = 1;
        assert_eq!(parse_report(g7max, &reply, false), (None, false));
        reply[4] = 0;
        reply[6] = 0;
        assert_eq!(parse_report(g7max, &reply, false), (None, false));
        reply[6] = 0x80;
        assert_eq!(parse_report(g7max, &reply, false), (None, false));
        reply[6] = 64;
        reply[1] = 0x22;
        assert_eq!(parse_report(g7max, &reply, false), (None, false));
        let mut g7_iface = virtual_interface("41E4", "1001", "", 0xFF00, 1, 64, 64);
        g7_iface.feat_len = 64;
        g7_iface.dev.feat_len = 64;
        assert!(profile_interface_ok(g7max, &g7_iface));
        g7_iface.feat_len = 63;
        g7_iface.dev.feat_len = 63;
        assert!(!profile_interface_ok(g7max, &g7_iface));
    }

    #[test]
    fn blackshark_nari_eweadn_and_keychron_8k_helpers() {
        let request = razer_blackshark_request(0x80, 0x21);
        assert_eq!(request.len(), 64);
        assert_eq!(&request[..11], &[0x02, 0x00, 0x60, 0, 0, 0, 0x04, 0, 0, 0x80, 0x21]);
        assert_eq!(request[62], 0xC7);
        assert_eq!(razer_blackshark_request(0x00, 0x21)[62], 0x47);

        let mut battery = vec![0u8; 64];
        battery[..14].copy_from_slice(&
            [0x02, 0x02, 0x60, 0, 0, 0, 0x05, 0, 0, 0x80, 0x21, 0x01, 0x01, 35]);
        assert_eq!(parse_razer_blackshark_battery(&battery, 0x80), Some(35));
        assert_eq!(parse_razer_blackshark_battery(&battery, 0x00), Some(35));
        battery[13] = 0x66;
        assert_eq!(parse_razer_blackshark_battery(&battery, 0x80), None);
        battery[13] = 35;
        battery[10] = 0x60;
        assert_eq!(parse_razer_blackshark_battery(&battery, 0x80), None);
        let mut charging = vec![0u8; 64];
        charging[..14].copy_from_slice(&
            [0x02, 0x02, 0x60, 0, 0, 0, 0x05, 0, 0, 0x80, 0x2A, 0x01, 0x01, 0x01]);
        assert_eq!(parse_razer_blackshark_charging(&charging, 0x80), Some(true));
        charging[13] = 0;
        assert_eq!(parse_razer_blackshark_charging(&charging, 0x80), Some(false));
        charging[13] = 2;
        assert_eq!(parse_razer_blackshark_charging(&charging, 0x80), None);
        charging[13] = 1;
        charging[10] = 0x21;
        assert_eq!(parse_razer_blackshark_charging(&charging, 0x80), None);

        let mut nari = vec![0u8; 15];
        nari[0] = 0xFF;
        nari[1] = 0x0F;
        nari[3] = 0xFE;
        nari[9] = 0;
        nari[11] = 1;
        nari[12] = 0x0F;
        nari[13] = 0xA0;
        nari[14] = 50;
        assert_eq!(parse_razer_avnera_nari(&nari), AvneraReading::Level(50, false));
        nari[9] = 0x05;
        assert_eq!(parse_razer_avnera_nari(&nari), AvneraReading::ChargingOnly);
        nari[9] = 0x06;
        assert_eq!(parse_razer_avnera_nari(&nari), AvneraReading::Full);
        nari[9] = 0;
        nari[11] = 0x09;
        assert_eq!(parse_razer_avnera_nari(&nari), AvneraReading::ChargingOnly);
        nari[11] = 0x06;
        assert_eq!(parse_razer_avnera_nari(&nari), AvneraReading::Full);
        nari[11] = 1;
        nari[1] = 0x00;
        assert_eq!(parse_razer_avnera_nari(&nari), AvneraReading::Stale);
        nari[1] = 0x0F;
        nari[3] = 0x00;
        assert_eq!(parse_razer_avnera_nari(&nari), AvneraReading::Invalid);
        nari[3] = 0xFE;
        nari[12] = 0;
        nari[13] = 0;
        assert_eq!(parse_razer_avnera_nari(&nari), AvneraReading::Offline);

        let full = eweadn_a5pro_result(0xFF, false).unwrap();
        assert_eq!(full.state, BatteryState::Ok);
        assert_eq!(full.level, None);
        assert!(full.charging);
        let wired = eweadn_a5pro_result(64, true).unwrap();
        assert_eq!(wired.level, None);
        assert!(wired.charging);
        let normal = eweadn_a5pro_result(64, false).unwrap();
        assert_eq!(normal.level, Some(64));
        assert!(!normal.charging);
        assert!(eweadn_a5pro_result(101, false).is_none());

        let payload = keychron_8k_payload(0x01);
        assert_eq!(&payload[..4], &[0x01, 0x00, 0x81, 0x01]);
        let sum = payload[..63]
            .iter()
            .fold(0u16, |acc, byte| acc.wrapping_add(u16::from(*byte)));
        assert_eq!(payload[63], (0xA1u16.wrapping_sub(sum) & 0xFF) as u8);
        let mut legacy = vec![0u8; 64];
        legacy[0] = 0x01;
        legacy[3] = 0x01;
        legacy[6] = 0x34;
        legacy[7] = 0x34;
        legacy[10] = 0;
        legacy[11] = 77;
        assert_eq!(decode_keychron_8k(Some(&legacy), None), Some((77, false)));
        legacy[10] = 1;
        assert_eq!(decode_keychron_8k(Some(&legacy), None), Some((77, true)));
        let mut receiver = vec![0u8; 64];
        receiver[0] = 0x41;
        receiver[3] = 0x01;
        receiver[10] = 3;
        receiver[11] = 65;
        assert_eq!(decode_keychron_8k(None, Some(&receiver)), Some((65, false)));
        receiver[10] = 1;
        assert_eq!(decode_keychron_8k(None, Some(&receiver)), Some((65, true)));
        let mut cable = vec![0u8; 64];
        cable[0] = 0x01;
        cable[3] = 0x01;
        cable[5] = 5;
        cable[10] = 1;
        cable[11] = 55;
        assert_eq!(decode_keychron_8k(Some(&cable), None), Some((55, true)));
        let mut echo = vec![0u8; 64];
        echo[0] = 0x41;
        echo[2] = 0x81;
        echo[3] = 0x01;
        assert!(keychron_8k_echo(&echo));
        assert_eq!(decode_keychron_8k(None, Some(&echo)), None);
        echo[0] = 0x01;
        assert_eq!(decode_keychron_8k(Some(&echo), None), None);
    }

    #[test]
    fn new_20261228_profiles_parse_and_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");

        let mchose = &table["mchose-qhw-wired"];
        let mut frame = vec![0u8; 64];
        frame[..8].copy_from_slice(&[0x4D, 0x01, 0x03, 0x02, 0x04, 0x09, 0x00, 0x01]);
        for (state, charging) in [(0, false), (1, true), (2, true)] {
            frame[8] = state;
            frame[9] = 77;
            assert_eq!(parse_report(mchose, &frame, false), (Some(77), charging));
        }
        frame[8] = 3;
        assert_eq!(parse_report(mchose, &frame, false), (None, false));
        frame[8] = 0;
        frame[9] = 101;
        assert_eq!(parse_report(mchose, &frame, false), (None, false));
        let mut echo = vec![0u8; 64];
        echo[..9].copy_from_slice(&[0x4D, 0x01, 0x03, 0x00, 0x04, 0x09, 0x00, 0x01, 0x0F]);
        assert_eq!(parse_report(mchose, &echo, false), (None, false));
        let mut leading = vec![0x00];
        leading.extend_from_slice(&frame);
        leading[10] = 55;
        assert_eq!(parse_report(mchose, &leading, false), (Some(55), false));
        assert!(profile_interface_ok(
            mchose,
            &virtual_interface("3837", "2025", "", 0xFF80, 1, 64, 64)
        ));
        assert!(!profile_interface_ok(
            mchose,
            &virtual_interface("3837", "2025", "", 0xFF80, 1, 33, 33)
        ));

        let v9 = &table["aula-v9pro-plus"];
        let mut report = vec![0u8; 64];
        report[0] = 0x04;
        report[3] = 0x1A;
        report[8] = 80;
        report[9] = 1;
        assert_eq!(parse_report(v9, &report, false), (Some(80), true));
        report[9] = 0;
        assert_eq!(parse_report(v9, &report, false), (Some(80), false));
        report[8] = 0;
        assert_eq!(parse_report(v9, &report, false), (None, false));
        let mut v9_iface =
            virtual_interface("320F", "22BA", "AULA-V9Pro+", 0xFF1C, 0x0092, 64, 64);
        v9_iface.dev.interface_no = Some(1);
        assert!(profile_interface_ok(v9, &v9_iface));
        let mut wrong_iface = v9_iface.clone();
        wrong_iface.dev.interface_no = Some(2);
        assert!(!profile_interface_ok(v9, &wrong_iface));
        assert!(!profile_interface_ok(
            v9,
            &virtual_interface("320F", "22BA", "AULA V9", 0xFF1C, 0x0092, 64, 64)
        ));

        let f99 = &table["sonix-f99-max"];
        let f87 = &table["sonix-f87-prov2d"];
        let mut aa = vec![0u8; 33];
        aa[0] = 0x00;
        aa[1] = 0x55;
        aa[2] = 0x10;
        aa[3] = 0x18;
        aa[4] = 0x00;
        aa[26] = 66;
        aa[27] = 1;
        assert_eq!(parse_report(f99, &aa, false), (Some(66), true));
        assert_eq!(parse_report(f87, &aa, false), (Some(66), false));
        aa[27] = 2;
        assert_eq!(parse_report(f99, &aa, false), (Some(66), true));
        aa[26] = 0;
        assert_eq!(parse_report(f99, &aa, false), (None, false));
        let mut f99_iface = virtual_interface("05AC", "024F", "F99 MAX Dongle", 0xFF60, 0x61, 33, 33);
        f99_iface.dev.interface_no = Some(3);
        assert!(profile_interface_ok(f99, &f99_iface));
        let mut f99_wrong = f99_iface.clone();
        f99_wrong.dev.interface_no = Some(2);
        assert!(!profile_interface_ok(f99, &f99_wrong));
        let mut f87_iface = virtual_interface(
            "0C45",
            "FEFE",
            "AULA F87ProV2D Dongle",
            0xFF60,
            0x61,
            33,
            33,
        );
        f87_iface.dev.interface_no = Some(3);
        assert!(profile_interface_ok(f87, &f87_iface));
        let mut f87_wrong = f87_iface.clone();
        f87_wrong.dev.product = "AULA F87 Dongle".to_string();
        assert!(!profile_interface_ok(f87, &f87_wrong));

        let r5026 = &table["rongyuan-5026"];
        let mut shine = vec![0u8; 65];
        shine[3] = 100;
        shine[2] = 64;
        assert_eq!(parse_report(r5026, &shine, false), (Some(64), false));
        let mut kb = vec![0u8; 65];
        kb[2] = 55;
        kb[4] = 0;
        kb[7] = 1;
        assert_eq!(parse_report(r5026, &kb, false), (Some(55), false));
        kb[7] = 3;
        assert_eq!(parse_report(r5026, &kb, false), (Some(55), false));
        kb[4] = 1;
        assert_eq!(parse_report(r5026, &kb, false), (None, false));
        kb[4] = 0;
        kb[7] = 9;
        assert_eq!(parse_report(r5026, &kb, false), (None, false));
        kb[7] = 2;
        kb[3] = 66;
        kb[5] = 0;
        assert_eq!(parse_report(r5026, &kb, false), (Some(66), false));
        kb[5] = 1;
        assert_eq!(parse_report(r5026, &kb, false), (None, false));

        let ext = &table["rongyuan-ext"];
        let mut rf = vec![0u8; 65];
        rf[2] = 55;
        rf[4] = 0;
        rf[7] = 1;
        assert_eq!(parse_report(ext, &rf, false), (Some(55), false));
        rf[7] = 3;
        assert_eq!(parse_report(ext, &rf, false), (Some(55), false));
        rf[7] = 2;
        rf[3] = 66;
        rf[5] = 0;
        assert_eq!(parse_report(ext, &rf, false), (Some(66), false));
        rf[7] = 1;
        rf[3] = 0;
        rf[4] = 1;
        assert_eq!(parse_report(ext, &rf, false), (None, false));
        rf[4] = 0;
        rf[1] = 0x02;
        assert_eq!(parse_report(ext, &rf, false), (None, false));
        rf[1] = 0;
        rf[9] = 1;
        assert_eq!(parse_report(ext, &rf, false), (None, false));
        let mut feat = virtual_interface("3151", "4007", "", 0xFFFF, 0x0002, 0, 0);
        feat.feat_len = 65;
        assert!(profile_interface_ok(ext, &feat));
        feat.feat_len = 64;
        assert!(!profile_interface_ok(ext, &feat));
        let mut shine_iface = virtual_interface("3151", "5026", "", 0xFFFF, 0x0002, 0, 0);
        shine_iface.feat_len = 65;
        assert!(profile_interface_ok(r5026, &shine_iface));

        let xiberia = &table["xiberia-t7"];
        for (vid, pid, product, ok) in [
            ("36F9", "F039", "S21GS", true),
            ("36F9", "F039", "XIBERIA S21GS", true),
            ("36F9", "F039", "XIBERIA K03S", false),
            ("36F9", "C009", "XIBERIA K03S", true),
            ("36F9", "C009", "XIBERIA K03S V2 PRO", false),
            ("36F9", "C010", "XIBERIA K03S", false),
            ("36F9", "F009", "CROCIRIS T7 GT", true),
            ("36F9", "F009", "XIBERIA K03S", false),
            ("36F9", "F027", "XIBERIA K03S V2 PRO", true),
            ("36F9", "F027", "XIBERIA K03S", false),
            ("10D6", "4801", "XIBERIA K03S", true),
            ("10D6", "4801", "Other", false),
        ] {
            assert_eq!(
                profile_interface_ok(
                    xiberia,
                    &virtual_interface(vid, pid, product, 0xFF00, 1, 64, 64)
                ),
                ok,
                "{vid}:{pid} {product}"
            );
        }
        assert!(!profile_interface_ok(
            xiberia,
            &virtual_interface("36F9", "F039", "XIBERIA S21GS", 0xFF00, 1, 63, 64)
        ));
    }

    #[test]
    fn flydigi_v1_writes_at_interface_output_report_length() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = profiles::for_ids("04B4", "2412", "", &table)
            .expect("04B4:2412 应落到 flydigi-vader4");
        let iface = virtual_interface("04B4", "2412", "Flydigi 2.4G Android", 0xFFA0, 0x0001, 32, 12);
        let out_len = clamp_out_len(
            profile
                .request
                .out_len
                .map_or(usize::from(iface.out_len), usize::from),
            iface.out_len,
        );
        let frame = prepare_request_frame(profile, &profile.request.payload, out_len).unwrap();
        assert_eq!(out_len, 12);
        assert_eq!(frame.len(), 12);
        assert_eq!(&frame[..2], &[0x05, 0xEC]);
    }

    #[test]
    fn akko_2420_fb_reply_handles_awake_idle_asleep_and_r87_charging() {
        let mut awake = [0u8; 64];
        awake[..5].copy_from_slice(&[0x01, 0x3A, 0x00, 0x01, 0x00]);
        assert_eq!(parse_akko_2420_fb(&awake), Some((58, false)));

        let mut idle = [0u8; 64];
        idle[..5].copy_from_slice(&[0x01, 0x3D, 0x01, 0x01, 0x00]);
        assert_eq!(parse_akko_2420_fb(&idle), Some((61, false)));

        let mut asleep = [0u8; 64];
        asleep[..5].copy_from_slice(&[0x00, 0x3F, 0x00, 0x01, 0x00]);
        assert_eq!(parse_akko_2420_fb(&asleep), None);

        let mut r87_charging = [0u8; 64];
        r87_charging[..6].copy_from_slice(&[0x01, 0x3D, 0x01, 0x01, 0x00, 0x01]);
        assert_eq!(parse_akko_2420_fb(&r87_charging), Some((61, true)));

        let mut zero_level = [0u8; 64];
        zero_level[..4].copy_from_slice(&[0x01, 0x00, 0x00, 0x01]);
        assert_eq!(parse_akko_2420_fb(&zero_level), None);

        let mut bad_flag = [0u8; 64];
        bad_flag[..4].copy_from_slice(&[0x01, 0x3F, 0x02, 0x01]);
        assert_eq!(parse_akko_2420_fb(&bad_flag), None);
    }


    #[test]
    fn incott_g23_identity_battery_and_interface_gate() {
        assert!(incott_identity_ok(&[
            0x09, 0x8F, 0x01, 0x02, 0x01, 0x00, 0xF0, 0x00, 0x00
        ]));
        assert!(!incott_identity_ok(&[
            0x09, 0x8F, 0x01, 0x03, 0x01, 0x00, 0xF0, 0x00, 0x00
        ]));
        assert_eq!(
            incott_level(&[0x09, 0x89, 0x43, 0x01, 0x00, 0x01, 0x00, 0x01, 0x5A]),
            Some(67)
        );
        // bit7 不表示充电，掩码后仍取低 7 位。
        assert_eq!(
            incott_level(&[0x09, 0x89, 0xC3, 0x01, 0x00, 0x01, 0x00, 0x01, 0x5A]),
            Some(67)
        );
        assert_eq!(
            incott_level(&[0x09, 0x89, 0x44, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00]),
            Some(68)
        );
        // online=0、echo 不符、Report ID 错、电量越界与短帧全部拒绝。
        assert_eq!(
            incott_level(&[0x09, 0x89, 0x43, 0x01, 0x00, 0x01, 0x00, 0x00, 0x5A]),
            None
        );
        assert_eq!(
            incott_level(&[0x09, 0x65, 0x01, 0x00, 0x01, 0x00, 0x01, 0x5A, 0x00]),
            None
        );
        assert_eq!(
            incott_level(&[0x08, 0x89, 0x43, 0x01, 0x00, 0x01, 0x00, 0x01, 0x5A]),
            None
        );
        assert_eq!(
            incott_level(&[0x09, 0x89, 0x65, 0x01, 0x00, 0x01, 0x00, 0x01, 0x5A]),
            None
        );
        assert_eq!(incott_level(&[0x09, 0x89, 0x43]), None);

        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["incott-g23"];
        assert!(profile_needs_product_strings(profile));
        let make = || {
            let mut iface = virtual_interface(
                "093A",
                "522C",
                "Wireless Gaming Mouse",
                0xFF05,
                0x0001,
                33,
                33,
            );
            iface.feat_len = 9;
            iface.dev.interface_no = Some(2);
            iface.dev.collection_no = Some(2);
            iface.dev.manufacturer = "PIXART".to_string();
            iface
        };
        assert!(profile_interface_ok(profile, &make()));
        for mutate in [
            |i: &mut Interface| i.dev.pid = "622C".to_string(),
            |i: &mut Interface| i.feat_len = 8,
            |i: &mut Interface| i.in_len = 64,
            |i: &mut Interface| i.out_len = 65,
            |i: &mut Interface| i.dev.interface_no = Some(1),
            |i: &mut Interface| i.dev.collection_no = Some(1),
            |i: &mut Interface| i.dev.product = "LINGBAO M9".to_string(),
            |i: &mut Interface| i.dev.manufacturer = "PixArt Imaging".to_string(),
        ] {
            let mut bad = make();
            mutate(&mut bad);
            assert!(!profile_interface_ok(profile, &bad));
        }
    }

    #[test]
    fn sora_v2_8k_state_retry_legacy_profile_and_compact_settings() {
        let query = sora_state_query(true);
        assert_eq!(&query[..8], &[0x05, 0x15, 0x00, 0x00, 0x01, 0x00, 0x00, 0x04]);
        assert_eq!(parse_sora_v2_state(&query), None);
        assert!(!sora_state_retryable(&query));
        assert_eq!(parse_sora_v2_state(&sora_state_query(false)), None);
        assert_eq!(
            &sora_profile_request()[..8],
            &[0x05, 0x0D, 0x00, 0x00, 0x01, 0x00, 0x00, 0x16]
        );

        let mut state = [0u8; 32];
        state[..2].copy_from_slice(&[0x05, 0x15]);
        state[9] = 0x43;
        state[10] = 1;
        state[12] = 1;
        assert_eq!(parse_sora_v2_state(&state), Some((67, true)));
        state[10] = 0;
        assert_eq!(parse_sora_v2_state(&state), Some((67, false)));
        state[12] = 0;
        assert_eq!(parse_sora_v2_state(&state), None);
        state[12] = 1;
        state[9] = 100;
        state[11] = 1;
        assert_eq!(parse_sora_v2_state(&state), Some((100, false)));
        state[9] = 50;
        assert_eq!(parse_sora_v2_state(&state), None);
        state[9] = 0;
        assert_eq!(parse_sora_v2_state(&state), Some((100, false)));
        state[11] = 0;
        assert_eq!(parse_sora_v2_state(&state), None);
        assert!(sora_state_retryable(&state));
        state[9] = 1;
        assert_eq!(parse_sora_v2_state(&state), Some((1, false)));
        assert!(!sora_state_retryable(&state));
        state[9] = 101;
        assert_eq!(parse_sora_v2_state(&state), None);
        state[9] = 50;
        state[10] = 2;
        assert_eq!(parse_sora_v2_state(&state), None);

        let mut profile_reply = [0u8; 32];
        profile_reply[0] = 0x05;
        profile_reply[9] = 7;
        assert_eq!(parse_sora_v2_profile(&profile_reply), Some(7));
        profile_reply[9] = 0;
        assert_eq!(parse_sora_v2_profile(&profile_reply), None);
        profile_reply[9] = 7;
        profile_reply[0] = 0x04;
        assert_eq!(parse_sora_v2_profile(&profile_reply), None);
        assert_eq!(parse_sora_v2_profile(&[0x05]), None);

        let request = sora_settings_request(7);
        assert_eq!(request.len(), 74);
        assert_eq!(&request[..7], &[0x04, 0x26, 0x00, 0x00, 0x01, 0x00, 7]);
        assert!(request[7..].iter().all(|&byte| byte == 0));

        let mut frame = [0u8; 74];
        frame[..7].copy_from_slice(&[0x04, 0x26, 0x00, 0x00, 0x01, 0x00, 7]);
        frame[16] = 67;
        frame[17] = 1;
        let seal = |frame: &mut [u8; 74]| {
            let sum: u32 = frame[..71].iter().map(|&byte| u32::from(byte)).sum();
            frame[72] = sum as u8;
            frame[73] = (sum >> 8) as u8;
        };
        seal(&mut frame);
        assert_eq!(parse_sora_v2_settings(&frame), Some((67, true)));
        frame[17] = 0;
        seal(&mut frame);
        assert_eq!(parse_sora_v2_settings(&frame), Some((67, false)));
        frame[17] = 2;
        seal(&mut frame);
        assert_eq!(parse_sora_v2_settings(&frame), None);
        frame[17] = 0;
        frame[16] = 101;
        seal(&mut frame);
        assert_eq!(parse_sora_v2_settings(&frame), None);
        frame[16] = 0;
        seal(&mut frame);
        assert_eq!(parse_sora_v2_settings(&frame), Some((0, false)));
        frame[16] = 67;
        frame[71] = 0xFF; // 上游校验和不含 [71]。
        seal(&mut frame);
        assert_eq!(parse_sora_v2_settings(&frame), Some((67, false)));
        frame[72] ^= 1;
        assert_eq!(parse_sora_v2_settings(&frame), None);
        assert_eq!(parse_sora_v2_settings(&frame[..73]), None);
    }

    #[test]
    fn hyperx_cf2_active_frame_passive_fallback_and_gate() {
        let request = hyperx_cf2_request();
        assert_eq!(&request[..2], &[0x50, 0x02]);
        assert!(request[2..].iter().all(|&byte| byte == 0));

        let mut frame = vec![0u8; 64];
        frame[0] = 0x51;
        frame[1] = 0x02;
        frame[2] = 85;
        frame[3] = 0;
        frame[6] = 0xB8;
        frame[7] = 0x0F;
        assert_eq!(parse_hyperx_cf2_active(&frame), Some((85, false)));
        frame[3] = 1;
        assert_eq!(parse_hyperx_cf2_active(&frame), Some((85, true)));
        frame[3] = 2;
        assert_eq!(parse_hyperx_cf2_active(&frame), Some((85, true)));
        frame[3] = 3;
        assert_eq!(parse_hyperx_cf2_active(&frame), Some((85, false)));
        frame[3] = 0;
        frame[2] = 0;
        assert_eq!(parse_hyperx_cf2_active(&frame), None);
        frame[2] = 101;
        assert_eq!(parse_hyperx_cf2_active(&frame), None);
        frame[2] = 100;
        frame[6] = 0;
        frame[7] = 0;
        assert_eq!(parse_hyperx_cf2_active(&frame), None);
        frame[6] = 0x10;
        frame[0] = 0x50;
        assert_eq!(parse_hyperx_cf2_active(&frame), None);
        frame[0] = 0x51;
        frame[1] = 1;
        assert_eq!(parse_hyperx_cf2_active(&frame), None);
        frame[1] = 2;
        assert_eq!(parse_hyperx_cf2_active(&frame[..63]), None);

        let mut passive = [0u8; 64];
        passive[0] = 0xFB;
        passive[1] = 0x13;
        passive[3] = 85;
        assert_eq!(parse_hyperx_cf2_passive(&passive), Some(85));
        passive[3] = 0;
        assert_eq!(parse_hyperx_cf2_passive(&passive), None);
        passive[3] = 101;
        assert_eq!(parse_hyperx_cf2_passive(&passive), None);
        passive[3] = 85;
        passive[1] = 0x12;
        assert_eq!(parse_hyperx_cf2_passive(&passive), None);
        assert_eq!(parse_hyperx_cf2_passive(&passive[..3]), None);

        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["hyperx-cf2-passive"];
        let good = virtual_interface("03F0", "0AC1", "", 0xFF90, 0xFF00, 64, 64);
        assert!(profile_interface_ok(profile, &good));
        assert!(!profile_interface_ok(
            profile,
            &virtual_interface("03F0", "0AC1", "", 0xFF90, 0xFF00, 63, 64)
        ));
        let mut wrong_out = good.clone();
        wrong_out.out_len = 65;
        assert!(!profile_interface_ok(profile, &wrong_out));
        let mut has_feature = good.clone();
        has_feature.feat_len = 1;
        assert!(!profile_interface_ok(profile, &has_feature));
    }

    #[test]
    fn betop_kp20_plain_and_corsair_bragi_frames() {
        let mut kp20 = [0u8; 64];
        kp20[0] = 0x02;
        kp20[1] = 0x15;
        kp20[2] = 69;
        kp20[4] = 0x51;
        assert_eq!(parse_betop_kp20_plain(&kp20, 64), Some((69, true)));
        kp20[4] = 0x50;
        assert_eq!(parse_betop_kp20_plain(&kp20, 64), Some((69, false)));
        kp20[4] = 0x60;
        assert_eq!(parse_betop_kp20_plain(&kp20, 64), None);
        kp20[4] = 0x51;
        kp20[3] = 1;
        assert_eq!(parse_betop_kp20_plain(&kp20, 64), None);
        kp20[3] = 0;
        kp20[1] = 0x16;
        assert_eq!(parse_betop_kp20_plain(&kp20, 64), None);
        kp20[1] = 0x15;
        kp20[2] = 0;
        assert_eq!(parse_betop_kp20_plain(&kp20, 64), None);
        kp20[2] = 101;
        assert_eq!(parse_betop_kp20_plain(&kp20, 64), None);
        kp20[2] = 69;
        kp20[0] = 0x01;
        assert_eq!(parse_betop_kp20_plain(&kp20, 64), None);
        kp20[0] = 0x02;
        assert_eq!(parse_betop_kp20_plain(&kp20, 63), None);
        kp20[..5].copy_from_slice(&[0x02, 0x15, 69, 0, 0x50]);
        assert_eq!(parse_betop_kp20_plain(&kp20[..5], 5), Some((69, false)));
        assert_eq!(parse_betop_kp20_plain(&kp20[..4], 4), None);

        let request = corsair_bragi_request(0x09, 0x0F);
        assert_eq!(&request[..4], &[0x02, 0x09, 0x02, 0x0F]);
        assert!(request[4..].iter().all(|&byte| byte == 0));
        let good = virtual_interface("1B1C", "0A73", "", 0xFF42, 0x0001, 64, 64);
        assert!(corsair_bragi_interface_ok(&good));
        let mut notice = good.clone();
        notice.dev.usage = 0x0002;
        assert!(!corsair_bragi_interface_ok(&notice));
        let mut wrong_in = good.clone();
        wrong_in.in_len = 65;
        assert!(!corsair_bragi_interface_ok(&wrong_in));
        let mut wrong_out = good.clone();
        wrong_out.out_len = 65;
        assert!(!corsair_bragi_interface_ok(&wrong_out));

        // Dark Core 形：01 02 00 <u16le>。
        let mut a = [0u8; 64];
        a[..3].copy_from_slice(&[0x01, 0x02, 0x00]);
        a[3..5].copy_from_slice(&765u16.to_le_bytes());
        assert_eq!(corsair_bragi_value(&a), Some(765));
        assert_eq!(parse_corsair_bragi_level(&a), Some(76));
        a[3..5].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(parse_corsair_bragi_level(&a), Some(0));
        a[3..5].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(parse_corsair_bragi_level(&a), None);
        a[3..5].copy_from_slice(&1001u16.to_le_bytes());
        assert_eq!(parse_corsair_bragi_level(&a), None);
        a[0] = 0x02;
        assert_eq!(corsair_bragi_value(&a), None);
        // HS80/Virtuoso 形：01 <src> 02 00 <u16le>；65B 带前导报告 ID 时先剥 1 字节。
        let mut b = [0u8; 65];
        b[..5].copy_from_slice(&[0x00, 0x01, 0x01, 0x02, 0x00]);
        b[5..7].copy_from_slice(&1000u16.to_le_bytes());
        assert_eq!(corsair_bragi_value(&b), Some(1000));
        assert_eq!(parse_corsair_bragi_level(&b), Some(100));
        let mut b64 = [0u8; 64];
        b64[..4].copy_from_slice(&[0x01, 0x01, 0x02, 0x00]);
        b64[4..6].copy_from_slice(&850u16.to_le_bytes());
        assert_eq!(corsair_bragi_value(&b64), Some(850));

        let mut charge = [0u8; 64];
        charge[..3].copy_from_slice(&[0x01, 0x02, 0x00]);
        charge[3] = 1;
        assert_eq!(parse_corsair_bragi_charge(&charge), Some(true));
        charge[3] = 2;
        assert_eq!(parse_corsair_bragi_charge(&charge), Some(false));
        charge[3] = 3;
        assert_eq!(parse_corsair_bragi_charge(&charge), None);
    }

    #[test]
    fn astro_a30_battery_event_parser() {
        let f2 = |hex: &str| {
            let mut frame: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
                .collect();
            frame.resize(271, 0);
            frame
        };
        assert_eq!(
            g735_a30_event(&f2("f200000c1e82400000f20006000000000200433c02")),
            Some((67, true))
        );
        assert_eq!(
            g735_a30_event(&f2("f200000c1e82400000f20006000000000200505000")),
            Some((80, false))
        );
        for other in [
            "f200000c1e82400000f200080000000009000200000100",
            "f200000c1e82400000f20004000000000a000a",
            "f200000c1e82400000f200050000000007001f01",
            "f200000c1e82400000f20006000000000210433c02",
            "f200000c1e82400000f20006000000000200000000",
            "f200000c1e82400000f2000600000000020065c802",
        ] {
            assert_eq!(g735_a30_event(&f2(other)), None, "{other}");
        }
        assert_eq!(g735_a30_event(&[]), None);
        let mut g735_reply = vec![0u8; 271];
        g735_reply[0] = 0xF2;
        g735_reply[16..21].copy_from_slice(&[0x02, 0x0B, 41, 40, 1]);
        assert_eq!(g735_a30_event(&g735_reply), None);
    }

    #[test]
    fn product_string_gates_are_scanned_for_aula_and_sonix() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        for id in ["aula-v9pro-plus", "sonix-f99-max", "sonix-f87-prov2d", "incott-g23"] {
            assert!(
                profile_needs_product_strings(&table[id]),
                "{id} 的接口门控读 product/manufacturer，扫描时必须读字符串"
            );
        }
    }

    #[test]
    fn plan19_new_json_profiles_parse_frames() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");

        // GamePower ULTIMA：55 65 <level> <state>；2 电池 / 3 充电 / 4 满电均合法。
        let gp = for_ids("0600", "036C", "", &table).expect("GamePower ULTIMA");
        let mut frame = [0u8; 64];
        frame[0] = 0x55;
        frame[1] = 0x65;
        frame[2] = 75;
        frame[3] = 2;
        assert_eq!(parse_report(gp, &frame, false), (Some(75), false));
        frame[3] = 3;
        assert_eq!(parse_report(gp, &frame, false), (Some(75), true));
        frame[3] = 4;
        assert_eq!(parse_report(gp, &frame, false), (Some(75), false));
        frame[3] = 1;
        assert_eq!(parse_report(gp, &frame, false), (None, false));
        frame[3] = 2;
        frame[2] = 0;
        assert_eq!(parse_report(gp, &frame, false), (None, false));
        frame[2] = 101;
        assert_eq!(parse_report(gp, &frame, false), (None, false));
        frame[2] = 75;
        frame[1] = 0x64;
        assert_eq!(parse_report(gp, &frame, false), (None, false));

        // MelGeek MADE90 PW：65B 被动帧，电量 [11]，无充电。
        let mg = for_ids("3854", "0303", "", &table).expect("MelGeek MADE90 PW");
        let mut frame = [0u8; 65];
        frame[..7].copy_from_slice(&[0x00, 0x08, 0x08, 0x13, 0x00, 0x01, 0x00]);
        frame[9] = 1;
        frame[10] = 0x0A;
        frame[11] = 77;
        assert_eq!(parse_report(mg, &frame, false), (Some(77), false));
        frame[11] = 101;
        assert_eq!(parse_report(mg, &frame, false), (None, false));
        frame[11] = 77;
        frame[10] = 0x0B;
        assert_eq!(parse_report(mg, &frame, false), (None, false));
        assert_eq!(parse_report(mg, &frame[..64], false), (None, false));

        // G-Wolves 3619 有线：CompX 17B，status[1]=4，level[6] 1..100，charge[7]，
        // checksum = (0x55 - sum(frame[0..16])) & 0xFF。
        let gw = for_ids("33E4", "3619", "", &table).expect("G-Wolves 3619");
        assert!(is_compx_17b_profile(gw));
        let seal_gw = |frame: &mut [u8; 17]| {
            let sum: u8 = frame[..16]
                .iter()
                .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
            frame[16] = 0x55u8.wrapping_sub(sum);
        };
        let mut frame = [0u8; 17];
        frame[..8].copy_from_slice(&[0x08, 0x04, 0, 0, 0, 0, 80, 0]);
        seal_gw(&mut frame);
        assert_eq!(parse_report(gw, &frame, false), (Some(80), false));
        frame[7] = 1;
        seal_gw(&mut frame);
        assert_eq!(parse_report(gw, &frame, false), (Some(80), true));
        frame[6] = 0;
        seal_gw(&mut frame);
        assert_eq!(parse_report(gw, &frame, false), (None, false));
        frame[6] = 101;
        seal_gw(&mut frame);
        assert_eq!(parse_report(gw, &frame, false), (None, false));
        // 原样回显请求帧（level 0）必须拒绝。
        let echo = [0x08, 0x04, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x49];
        assert_eq!(parse_report(gw, &echo, false), (None, false));
        let mut bad_crc = frame;
        bad_crc[6] = 80;
        bad_crc[7] = 0;
        bad_crc[16] ^= 1;
        assert_eq!(parse_report(gw, &bad_crc, false), (None, false));

        // Lunafury TYPE33EVO：93 锚点后 charge +1、level +2；兼容 65B 带 ID 与 64B 无 ID。
        let lf = for_ids("373E", "0054", "", &table).expect("Lunafury TYPE33EVO");
        let mut frame = [0u8; 65];
        frame[0] = 0x00;
        frame[1] = 0xA1;
        frame[4] = 0x02;
        frame[6] = 0x83;
        frame[7] = 0x01;
        frame[8] = 87;
        assert_eq!(parse_report(lf, &frame, false), (Some(87), true));
        frame[7] = 0;
        frame[8] = 64;
        assert_eq!(parse_report(lf, &frame, false), (Some(64), false));
        frame[8] = 101;
        assert_eq!(parse_report(lf, &frame, false), (None, false));
        let mut frame64 = [0u8; 64];
        frame64[0] = 0xA1;
        frame64[3] = 0x02;
        frame64[5] = 0x83;
        frame64[6] = 0x01;
        frame64[7] = 55;
        assert_eq!(parse_report(lf, &frame64, false), (Some(55), true));
    }
}
