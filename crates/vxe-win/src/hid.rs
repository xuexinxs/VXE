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
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceInterfaceDetailW,
    SetupDiGetDeviceRegistryPropertyW,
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
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{GUID, PCWSTR};

use vxe_core::battery::decode;
use vxe_core::battery::profiles::{
    Access, Anchor, ByteTransform, ChargingRule, LevelEncoding, MatchRule, Pick, Profile, Step,
    StepAction, Transport, WriteMode,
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
    low_path.contains("bthenum") || low_path.contains("bluetooth")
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

/// 按显式访问权限打开设备接口。
fn open_path_with(path: &str, access: Access, overlapped: bool) -> Option<Handle> {
    if diag::enabled() && diag::should_abort() {
        return None;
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
    let access_text = match access {
        Access::Zero => "零权限",
        Access::Read => "只读",
        Access::Write => "读写",
    };
    if diag::enabled() {
        let error = if ok { None } else { last_error_code() };
        diag::opened(path, handle_key(handle), ok, access_text, overlapped, error);
    }
    ok.then_some(Handle(handle))
}

/// `open_handle`: read/write first, read-only fallback when allowed.
fn open_interface(path: &str, read_only: bool) -> Option<Handle> {
    if let Some(handle) = open_path(path, true, false) {
        return Some(handle);
    }
    if read_only {
        open_path(path, false, false)
    } else {
        None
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
/// battery pages usually reject writes).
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
    Read(&'a mut [u8]),
}

struct IoOutcome {
    transferred: Option<u32>,
    /// Cancellation could not be confirmed; the caller must leak its buffer.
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

/// One overlapped `WriteFile` / `ReadFile` bounded by `timeout_ms`.
///
/// On timeout the request is cancelled and awaited. If the driver still has not
/// completed the cancellation after `CANCEL_WAIT_MS`, this deliberately leaks the
/// `OVERLAPPED` and reports `leaked` so the caller can leak the buffer too. A
/// one-time leak is the only safe option: freeing the buffer while the kernel may
/// still write into it would be a use-after-free.
fn io_once(handle: HANDLE, mut op: IoOp<'_>, timeout_ms: u32) -> IoOutcome {
    let diag_on = diag::enabled();
    let key = handle_key(handle);
    let mut timeout_ms = timeout_ms;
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

    // SAFETY: NULL attributes / name create a fresh unnamed manual-reset event.
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if event.is_invalid() {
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
    }

    let mut overlapped = Box::new(OVERLAPPED {
        hEvent: event,
        ..Default::default()
    });
    let mut transferred = 0u32;

    // SAFETY: `handle` is open with FILE_FLAG_OVERLAPPED, the buffers outlive the
    // call (and the wait below) and `overlapped` is a valid, zeroed structure with a
    // private event.
    let started = match &mut op {
        IoOp::Write(buffer) => unsafe {
            WriteFile(
                handle,
                Some(*buffer),
                Some(&mut transferred),
                Some(&mut *overlapped),
            )
        },
        IoOp::Read(buffer) => unsafe {
            ReadFile(
                handle,
                Some(*buffer),
                Some(&mut transferred),
                Some(&mut *overlapped),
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
                let _ = unsafe { CancelIoEx(handle, Some(&*overlapped)) };
                // SAFETY: same private event, bounded wait for the cancellation.
                if unsafe { WaitForSingleObject(event, CANCEL_WAIT_MS) } != WAIT_OBJECT_0 {
                    eprintln!(
                        "[hid] cancellation not confirmed; leaking overlapped/buffer to avoid UAF"
                    );
                    std::mem::forget(overlapped);
                    outcome.leaked = true;
                    outcome.status = IoStatus::TimedOut;
                } else {
                    // SAFETY: reaps the (aborted) result so the kernel is done with the
                    // buffer; the error code is intentionally ignored (aborted I/O).
                    let _ = unsafe {
                        GetOverlappedResult(handle, &*overlapped, &mut transferred, false)
                    };
                    outcome.status = IoStatus::TimedOut;
                }
            } else {
                // SAFETY: the event signalled completion, so this only collects the
                // transferred byte count.
                let result = unsafe {
                    GetOverlappedResult(handle, &*overlapped, &mut transferred, false)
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

    // SAFETY: the event handle is owned by this function and closed exactly once.
    let _ = unsafe { CloseHandle(event) };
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

fn query_matching(
    path: &str,
    payload: &[u8],
    out_len: usize,
    in_len: usize,
    timeout_ms: u32,
    profile: Option<&Profile>,
    write_mode: WriteMode,
) -> Option<Vec<u8>> {
    let mut write_buffer = vec![0u8; out_len.max(1)];
    let copied = payload.len().min(write_buffer.len());
    write_buffer[..copied].copy_from_slice(&payload[..copied]);

    let handle = if write_mode == WriteMode::SetOutputReport {
        // 先打开读句柄，确保控制输出发出的回包能被该句柄排队接收。
        let handle = open_path(path, true, true)?;
        if !set_output_report(path, &write_buffer) {
            return None;
        }
        handle
    } else {
        let handle = open_path(path, true, true)?;
        let write_timeout = if profile.is_some_and(|p| p.id == "atk-a87-pro") {
            400
        } else {
            timeout_ms
        };
        let write = io_once(handle.raw(), IoOp::Write(&write_buffer), write_timeout);
        if write.leaked {
            std::mem::forget(write_buffer);
            return None;
        }
        let written = write.transferred? as usize;
        if profile.is_some() && written != write_buffer.len() {
            return None;
        }
        handle
    };

    let deadline = std::time::Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let mut read_buffer = vec![0u8; in_len.max(1)];
        let read = io_once(
            handle.raw(),
            IoOp::Read(&mut read_buffer),
            remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32,
        );
        if read.leaked {
            std::mem::forget(read_buffer);
            return None;
        }
        let count = read.transferred? as usize;
        // Preserve legacy zero-byte behavior only for existing unfiltered queries.
        if count == 0 && profile.is_some() {
            return None;
        }
        let count = if count == 0 {
            read_buffer.len()
        } else {
            count.min(read_buffer.len())
        };
        read_buffer.truncate(count);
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
fn read_passive(path: &str, in_len: usize, timeout_ms: u32, profile: &Profile) -> Option<Vec<u8>> {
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
            std::mem::forget(buffer);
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
        if parse_report(profile, &buffer, false).0.is_some() {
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
        "mchose-v9-headset" | "xiberia-k03s" | "nuphy-io"
    )
}

/// 协议私有接口门控：按报告长度、usage 和产品串排除同 VID:PID 下的错误集合。
fn profile_interface_ok(profile: &Profile, interface: &Interface) -> bool {
    match profile.id.as_str() {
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
        "xiberia-k03s" => {
            interface.in_len == 64
                && interface.out_len == 64
                && interface.dev.product.trim().eq_ignore_ascii_case("XIBERIA K03S Wireless 7.1")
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
        "ninjutso-ten-sora3" => interface.dev.usage_page == 0xFF01 && interface.feat_len == 16,
        "sprime-pm1" => interface.feat_len >= 32,
        "pulsar-fusion2" => interface.feat_len >= 65,
        "pulsar-b4" => interface.in_len >= 65 && interface.out_len >= 65,
        "8bitdo-retro87" => interface.in_len >= 64 && interface.out_len >= 64,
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
        "durgod-k330w-passive" => interface.in_len == 65,
        "rog-raikiri-2" => interface.in_len >= 64 && interface.out_len >= 64,
        "turtle-beach-stealth600" => interface.out_len >= 62 && interface.in_len >= 4,
        "cosmic-byte-orbit" => interface.in_len >= 2,
        "io-graphite-2-pro" => interface.feat_len == 64,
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
        _ => true,
    }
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

/// HID++ 长报告（`0x11`，20B）的一次问答。
///
/// 写一帧后循环读，直到收到「report id + 设备号 + 特性号 + 功能号」都对得上的应答，
/// 或超时。HID++ 接收器会在同一条链路上推别的设备的帧，所以必须按这四项过滤，
/// 不能拿第一帧就当应答。
pub(crate) fn hidpp_exchange(
    path: &str,
    request: &[u8],
    timeout_ms: u32,
    long_report: bool,
) -> Option<Vec<u8>> {
    let report_len = if long_report { 20 } else { 7 };
    let handle = open_path_with(path, Access::Write, true)?;
    let mut frame = vec![0u8; report_len];
    let copied = request.len().min(report_len);
    frame[..copied].copy_from_slice(&request[..copied]);

    let write = io_once(handle.raw(), IoOp::Write(&frame), timeout_ms);
    if write.leaked {
        std::mem::forget(frame);
        return None;
    }
    if write.transferred? as usize != report_len {
        return None;
    }

    let deadline = std::time::Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let mut buffer = vec![0u8; report_len];
        let read = io_once(
            handle.raw(),
            IoOp::Read(&mut buffer),
            remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32,
        );
        if read.leaked {
            std::mem::forget(buffer);
            return None;
        }
        let count = read.transferred? as usize;
        if count < 4 {
            continue;
        }
        buffer.truncate(count.min(report_len));
        // [0]=report id、[1]=设备号、[2]=特性号、[3]=(func<<4)|swId。
        if buffer[0] == request[0]
            && buffer[1] == request[1]
            && buffer[2] == request[2]
            && buffer[3] == request[3]
        {
            return Some(buffer);
        }
    }
}

/// 带超时的同步读；读不到或超时返回 `None`。
fn read_bounded(path: &str, in_len: usize, access: Access, timeout_ms: u32) -> Option<Vec<u8>> {
    let handle = open_path_with(path, access, true)?;
    let mut buffer = vec![0u8; in_len.max(1)];
    let outcome = io_once(handle.raw(), IoOp::Read(&mut buffer), timeout_ms);
    if outcome.leaked {
        std::mem::forget(buffer);
        return None;
    }
    let count = outcome.transferred? as usize;
    if count == 0 {
        return None;
    }
    buffer.truncate(count.min(buffer.len()));
    Some(buffer)
}

/// 按顺序执行多步请求；返回所有读步骤的应答（按出现顺序）。
///
/// 任一步失败、任一步的 `expect` 不匹配，整条序列就失败——多步协议里
/// 中间步骤失败后继续读只会拿到上一条命令的残留帧。
fn run_steps(interface: &Interface, profile: &Profile, steps: &[Step]) -> Option<Vec<Vec<u8>>> {
    let path = interface.dev.path.as_str();
    let access = profile.request.access;
    let timeout_ms = profile.sampling.request_timeout_ms as u32;
    let mut reads: Vec<Vec<u8>> = Vec::new();

    for step in steps {
        let frame = if step.payload.is_empty() {
            Vec::new()
        } else {
            let out_len = or_len(Some(step.payload.len()), interface.out_len as usize)
                .max(step.payload.len());
            let mut buffer = vec![0u8; out_len];
            buffer[..step.payload.len()].copy_from_slice(&step.payload);
            buffer
        };

        let produced = match step.action {
            StepAction::Write => {
                let written = if profile.request.write_mode == WriteMode::SetOutputReport {
                    set_output_report(path, &frame)
                } else {
                    write_bounded(path, &frame, access, timeout_ms)
                };
                written.then(Vec::new)
            }
            StepAction::Read => {
                let in_len = or_len(
                    step.in_len.map(|len| len as usize),
                    interface.in_len as usize,
                );
                read_bounded(path, in_len, access, timeout_ms)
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
        let bytes = produced?;

        if !step.expect.is_empty()
            && !step
                .expect
                .iter()
                .all(|(offset, byte)| bytes.get(usize::from(*offset)) == Some(byte))
        {
            return None;
        }
        if matches!(step.action, StepAction::Read | StepAction::GetFeature) {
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
            let frame = match prepare_request_frame(profile, payload, out_len) {
                Ok(frame) => frame,
                Err(_) => return (None, wired),
            };
            if !set_feature(&interface.dev.path, &frame, out_len) {
                return (None, wired);
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
            let mut in_len = or_len(
                request.in_len.map(|len| len as usize),
                interface.feat_len as usize,
            );
            if in_len == 0 {
                in_len = 64;
            }
            read_feature(&interface.dev.path, report_id, in_len, request.access)
        }
        Transport::WriteRead => {
            let out_len = or_len(
                request.out_len.map(|len| len as usize),
                interface.out_len as usize,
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
            query_matching(
                &interface.dev.path,
                &frame,
                out_len,
                in_len,
                timeout_ms,
                request.read_matching.then_some(profile),
                request.write_mode,
            )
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
            read_passive(&interface.dev.path, in_len, wait_ms, profile)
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
    parse_report(profile, &raw, wired)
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
/// `level.frame` / `charging.frame` 缺失时沿用旧行为（最后一个读应答同时提供两者）。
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
    let Some(level_frame) = frames.get(level_index) else {
        return (None, wired);
    };
    let (level, same_frame_charging) = parse_report(profile, level_frame, wired);
    let Some(charge_index) = profile.response.charging.frame.map(usize::from) else {
        return (level, same_frame_charging);
    };
    let Some(charge_frame) = frames.get(charge_index) else {
        return (level, false);
    };
    (
        level,
        charging_from_frame(&profile.response.charging, charge_frame, profile.response.transform, wired),
    )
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
        rule.mask,
        wired,
    )
}

fn parse_xiberia_k03s(raw: &[u8]) -> (Option<i64>, bool) {
    if raw.len() != 64 || raw[0] != 0x55 || raw[1] != 0x65 {
        return (None, false);
    }
    let level = i64::from(raw[2]);
    if level > 100 {
        return (None, false);
    }
    match raw[3] {
        0x02 => (Some(level), false),
        0x00 if level > 1 => (Some(level), true),
        _ => (None, false),
    }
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
        if raw[0] == 0xBD && raw[1] == 0x01 && matches!(state, 1 | 2) && level <= 100 {
            return (Some(i64::from(level)), state == 2);
        }
        if raw[0] == 0x07 && matches!(state, 1 | 2 | 3) && level <= 100 {
            return (Some(i64::from(level)), matches!(state, 2 | 3));
        }
    }
    (None, false)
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

fn special_reject_reason(profile: &Profile, raw: &[u8]) -> String {
    match profile.id.as_str() {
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

fn parse_report(profile: &Profile, raw: &[u8], wired: bool) -> (Option<i64>, bool) {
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
    if profile.id == "mchose-v9-headset" {
        special!(parse_mchose_v9(raw));
    }
    if profile.id == "durgod-k330w-passive" {
        special!(parse_durgod_k330w(raw));
    }
    if profile.id == "xiberia-k03s" {
        special!(parse_xiberia_k03s(raw));
    }
    if profile.id == "vgn-zhouting-pro" {
        special!(parse_vgn_zhouting(raw));
    }
    if profile.id == "skn-qinglong" {
        special!(parse_skn_qinglong(raw));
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
        let level = raw[18];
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

    if profile.id == "mchose-qhw-keyboard" {
        let raw = raw.strip_prefix(&[0]).unwrap_or(raw);
        if let Some(push) = raw.strip_prefix(&[0xFA, 0xFB, 0x07])
            && let [level, charging, ..] = push
        {
            if !(2..=100).contains(level) {
                diag::parse_reject(&profile.id, &format!("电量越界（{level}，允许 2..=100）"));
            }
            return (
                (2..=100).contains(level).then_some(i64::from(*level)),
                (2..=100).contains(level) && *charging != 0,
            );
        }
        if raw.get(..6) != Some(&[0x4D, 0x01, 0x03, 0x00, 0x04, 0x09]) {
            reject!("标记不符（期望 FA FB 07 推送或 4D 01 03 00 04 09）");
        }
        let (Some(&charging), Some(&level)) = (raw.get(8), raw.get(9)) else {
            reject!("长度不足（缺少充电/电量字节）");
        };
        if !(2..=100).contains(&level) || charging > 2 {
            diag::parse_reject(
                &profile.id,
                &format!("电量/状态越界（电量 {level}，充电标志 {charging}）"),
            );
        }
        return (
            ((2..=100).contains(&level) && charging <= 2).then_some(i64::from(level)),
            (2..=100).contains(&level) && charging != 0,
        );
    }

    if profile.id == "betop-t9-passive" {
        // The last byte is a link flag, not a battery level.
        let (Some(&status), Some(&link)) = (raw.get(1), raw.get(23)) else {
            reject!("长度不足（缺少状态/链路字节）");
        };
        let level = if matches!(link, 0x10 | 0x50) {
            None
        } else {
            [0, 50, 80, 100, 100].get(usize::from(status & 7)).copied()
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
        return match u16::from_be_bytes([raw[3], raw[4]]) {
            0 => {
                diag::parse_reject(&profile.id, "电量越界/不可用（电压 0）");
                (None, false)
            }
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
    let Some(level_offset) =
        resolve_offset(raw, level_rule.anchor.as_ref(), level_rule.offset as usize)
    else {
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

/// 枚举当前在位的 PnP 设备（实例路径小写 + 友好名/设备描述小写），短暂缓存避免同一次刷新重复枚举。
pub fn pnp_devices() -> Vec<(String, String)> {
    static CACHE: OnceLock<Mutex<Option<(Instant, Vec<(String, String)>)>>> = OnceLock::new();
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

fn enumerate_pnp_devices() -> Vec<(String, String)> {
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
                for chunk in bytes[..byte_len - byte_len % 2].chunks_exact(2) {
                    let code = u16::from_le_bytes([chunk[0], chunk[1]]);
                    if code == 0 {
                        break;
                    }
                    units.push(code);
                }
                if !units.is_empty() {
                    name = String::from_utf16_lossy(&units).to_ascii_lowercase();
                    break;
                }
            }
        }
        out.push((id, name));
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

/// 当前在位的 PnP/USB 设备中是否存在指定 VID:PID（不含蓝牙节点）。
pub fn present_usb_device(vid: &str, pid: &str) -> bool {
    pnp_devices()
        .iter()
        .any(|(id, _)| usb_instance_has(id, vid, pid))
}

/// 当前在位的 USB/HID 设备中是否存在指定厂商 VID（不限 PID）。
pub fn present_usb_vendor(vid: &str) -> bool {
    let needle = format!("vid_{}&", vid.to_ascii_lowercase());
    pnp_devices().iter().any(|(id, _)| {
        is_usb_instance(id) && !is_bluetooth_instance(id) && id.contains(&needle)
    })
}

/// 当前在位的蓝牙节点中是否有名称包含任一关键词的设备。
pub fn present_bluetooth_name_contains(needles: &[&str]) -> bool {
    pnp_devices().iter().any(|(id, name)| {
        is_bluetooth_instance(id)
            && needles
                .iter()
                .any(|needle| !needle.is_empty() && name.contains(&needle.to_ascii_lowercase()))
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
        let devices = pnp_devices();
        if pid.is_empty() {
            if present_usb_vendor(vid) {
                return true;
            }
        } else if devices
            .iter()
            .any(|(id, _)| usb_instance_has(id, vid, pid))
        {
            return true;
        }
    }
    let needle = dev.wired_match.trim();
    if !needle.is_empty() {
        let needle = needle.to_ascii_lowercase();
        if pnp_devices().iter().any(|(id, name)| {
            is_usb_instance(id)
                && !is_bluetooth_instance(id)
                && (name.contains(&needle) || id.contains(&needle))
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
    let command = list_interfaces(0xFF00, true, false)
        .into_iter()
        .find(|interface| {
            interface.dev.vid == dev.vid
                && interface.dev.usage_page == 0xFF03
                && interface.out_len == 16
                && matches_instance_for(&interface.dev, dev)
        });
    let reply = list_interfaces(0xFF00, true, false)
        .into_iter()
        .find(|interface| {
            interface.dev.vid == dev.vid
                && interface.dev.usage_page == 0xFF04
                && interface.in_len == 16
                && matches_instance_for(&interface.dev, dev)
        });
    let (Some(command), Some(reply)) = (command, reply) else {
        return None;
    };
    let input = open_path_with(&reply.dev.path, Access::Read, true)?;
    if !write_bounded(
        &command.dev.path,
        &profile.request.payload,
        Access::Write,
        1000,
    ) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let mut buffer = vec![0u8; 16];
        let read = io_once(
            input.raw(),
            IoOp::Read(&mut buffer),
            remaining.as_millis() as u32,
        );
        if read.leaked {
            std::mem::forget(buffer);
            return None;
        }
        let count = read.transferred? as usize;
        buffer.truncate(count.min(buffer.len()));
        let (level, charging) = parse_report(profile, &buffer, false);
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

/// shortcut: 只检查系统级空闲（GetLastInputInfo，鼠标移动也算输入），未做键盘单独静默通道；有需要时再补 Raw Input。
fn evision_wait_idle(limit_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(limit_ms);
    loop {
        if read_should_abort() {
            return false;
        }
        if system_idle_ms() >= 2_500 {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(80));
    }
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
            if !evision_wait_idle(1_500) {
                continue;
            }
            let frame = evision_frame(6, false);
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline && !read_should_abort() {
                if !evision_wait_idle(1_500) {
                    break;
                }
                if let Some(raw) = query_matching(
                    &interface.dev.path,
                    &frame,
                    64,
                    64,
                    1_500,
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
            continue;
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
        std::mem::forget(owned);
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
        std::mem::forget(buffer);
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
    let total = (command.len() + HERO_FRAGMENT_PAYLOAD - 1) / HERO_FRAGMENT_PAYLOAD;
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
            && step.payload.len() >= 89
            && step.payload[1] == 0x1F
        {
            step.payload[1] = txid;
            step.payload[88] = step.payload[2..88]
                .iter()
                .fold(0u8, |acc, byte| acc ^ byte);
        }
    }
    Some(variant)
}

fn read_razer_90b(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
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
        std::mem::forget(buffer);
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
        let mut offset = 0x20u16;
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
                break;
            }
            if let Some(mode) = parse_nuphy_mode(&raw) {
                offset = u16::from(mode) * 64 + 32;
                break;
            }
        }
        let mut offsets = vec![offset];
        if offset != 0x20 {
            offsets.push(0x20);
        }
        for try_offset in offsets {
            let func_request = nuphy_func_request(try_offset);
            if !handle_write(&handle, &func_request, 400) {
                break;
            }
            let deadline = Instant::now() + Duration::from_millis(600);
            let mut answered = false;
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
                    answered = true;
                    break;
                }
                if let Some((level, charging)) = parse_nuphy_battery(&raw, try_offset) {
                    return Some(ok_reading(level, charging));
                }
                answered = true;
            }
            if answered {
                break;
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

fn g735_reply(raw: &[u8], index: u8, function: u8) -> Option<Option<Vec<u8>>> {
    let fnsw = (function << 4) | 0x0B;
    if raw.len() < 20 || raw[0] != 0xF2 || raw[1] != 0x00 {
        return None;
    }
    let message = &raw[16..];
    if message[0] == index && message[1] == fnsw {
        return Some(Some(message[2..].to_vec()));
    }
    (message[0] == 0xFF && message[1] == index && message[2] == fnsw).then_some(None)
}

fn g735_battery(data: &[u8]) -> Option<(u8, bool)> {
    let level = *data.first()?;
    if level > 100 {
        return None;
    }
    let state = data.get(2).copied().unwrap_or(0);
    Some((level, state == 1 || state == 2))
}

fn g735_call(
    handle: &Handle,
    deadline: Instant,
    index: u8,
    function: u8,
    params: &[u8],
) -> Option<Vec<u8>> {
    drain_handle(handle, G735_LEN, 4);
    let request = g735_request(index, function, params);
    if !handle_write(handle, &request, 250) {
        return None;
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
        match g735_reply(&raw, index, function) {
            Some(Some(data)) => return Some(data),
            Some(None) => return None,
            None => {}
        }
    }
    None
}

fn read_logitech_g735(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    for interface in custom_interfaces(dev, profile) {
        let Some(handle) = open_path_with(&interface.dev.path, Access::Write, true) else {
            continue;
        };
        let deadline = Instant::now() + Duration::from_millis(1000);
        let Some(index) = g735_call(&handle, deadline, 0x00, 0, &[0x01, 0x04])
            .and_then(|data| data.first().copied())
        else {
            continue;
        };
        if index == 0 {
            continue;
        }
        let Some(data) = g735_call(&handle, deadline, index, 0, &[]) else {
            continue;
        };
        if let Some((level, charging)) = g735_battery(&data) {
            return Some(ok_reading(level, charging));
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
    let ok = if em901x {
        raw[0] == 0x09 && raw[2] == 0
    } else {
        (raw[0] == 0x08 || raw[0] == 0x09) && raw[6] >= 1 && raw[7] <= 1
    };
    ok.then_some((raw[6], raw[7] != 0))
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
    if matches!(frame[19], 101 | 102 | 103 | 151) {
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
        // 上游请求长度：默认 56 字节载荷；33 字节报告（32B 载荷）时钳到 26。
        let command_len = if report_bytes == 33 { 26u8 } else { 56u8 };
        if pmo_rdr_exchange(&handle, 0x10, 0, command_len, report_bytes).is_none() {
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
            && frame.len() >= 10
        {
            let level = frame[8];
            let charge = frame[9];
            if (1..=100).contains(&level) && charge <= 1 {
                reading = Some((level, charge == 1));
            }
        }
        // STOP_COMM 只写不等回包。
        let _ = handle_write(
            &handle,
            &pmo_rdr_frame(0x11, 0, command_len, report_bytes),
            500,
        );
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

fn dareu_togran_request(slot: u8, cmd: [u8; 3]) -> [u8; 65] {
    let mut request = [0u8; 65];
    request[..5].copy_from_slice(&[0x0A, slot << 4, cmd[0], cmd[1], cmd[2]]);
    request
}

fn dareu_togran_answered(raw: &[u8], cmd: [u8; 3]) -> bool {
    raw.len() >= 11 && raw[0] == 0x0A && raw[1] & 0x0F == 2 && raw[3] == cmd[1] && raw[4] == cmd[2]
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

fn dareu_togran_query(path: &str, slot: u8, cmd: [u8; 3]) -> Option<Vec<u8>> {
    let request = dareu_togran_request(slot, cmd);
    if !set_feature_access(path, &request, 65, Access::Zero) {
        return None;
    }
    for _ in 0..15 {
        thread::sleep(Duration::from_millis(30));
        if let Some(reply) = read_feature_compat(path, 0x0A, 65)
            && dareu_togran_answered(&reply, cmd)
        {
            return Some(reply);
        }
    }
    None
}

fn read_dareu_togran(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    const PAIRED: [u8; 3] = [0x06, 0x00, 0xA0];
    const BATTERY: [u8; 3] = [0x04, 0x07, 0x80];
    let cable = matches!(dev.pid.to_ascii_uppercase().as_str(), "0046" | "1148");
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        let slots = if cable {
            vec![0]
        } else {
            let Some(paired) = dareu_togran_query(path, 0, PAIRED) else {
                continue;
            };
            dareu_togran_slots(&paired)
        };
        for slot in slots {
            if let Some(reply) = dareu_togran_query(path, slot, BATTERY)
                && let Some((level, charging)) = dareu_togran_battery(&reply)
            {
                return Some(ok_reading(level, charging));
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

fn parse_hyperx_haste(raw: &[u8]) -> Option<Option<(u8, bool)>> {
    let raw = strip_report_zero(raw);
    if raw.len() < 6 || raw[0] != 0x51 || raw[1..].iter().all(|&byte| byte == 0) {
        return None;
    }
    Some(
        (1..=100)
            .contains(&raw[4])
            .then(|| (raw[4], matches!(raw[5], 1 | 2))),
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
    let dart = dev.pid.eq_ignore_ascii_case("16E1");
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

fn read_razer_avnera(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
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
        && matches!(raw[14], 1 | 2)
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

fn parse_aula_hfd_reply(raw: &[u8]) -> Option<u8> {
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
    (1..=100).contains(&level).then_some(level)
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
                    && let Some(level) = parse_aula_hfd_reply(&raw)
                {
                    return Some(ok_reading(level, false));
                }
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
        let Some(reply) = read_feature_compat(path, 0x00, 65) else {
            return None;
        };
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
            Some(Some(reply)) => {
                if reply[0] > 1
                    || reply[2] > 1
                    || reply[3] > 1
                    || !(1..=100).contains(&reply[1])
                {
                    None
                } else if reply[0] == 1 && reply[2] == 0 {
                    Some(ok_reading(reply[1], false))
                } else {
                    None
                }
            }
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

/// HID++ 1.0 短报告寄存器读（老 Unifying 鼠标/键盘，`10 <dev> 81 <reg> 00 00 00`）。
pub(crate) fn hidpp_old_register(
    path: &str,
    dev_idx: u8,
    register: u8,
    timeout_ms: u32,
) -> Option<Vec<u8>> {
    let handle = open_path_with(path, Access::Write, true)?;
    let frame = [0x10u8, dev_idx, 0x81, register, 0x00, 0x00, 0x00];
    let write = io_once(handle.raw(), IoOp::Write(&frame), timeout_ms);
    if write.leaked {
        return None;
    }
    if write.transferred? as usize != 7 {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let mut buffer = vec![0u8; 7];
        let read = io_once(
            handle.raw(),
            IoOp::Read(&mut buffer),
            remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32,
        );
        if read.leaked {
            return None;
        }
        let count = read.transferred? as usize;
        if count < 4 {
            continue;
        }
        buffer.truncate(count.min(7));
        if buffer[0] != 0x10 || buffer[1] != dev_idx {
            continue;
        }
        if buffer[2] == 0x81 && buffer[3] == register {
            return Some(buffer);
        }
        if buffer.len() >= 6 && buffer[2] == 0x8F && buffer[3] == 0x81 && buffer[4] == register {
            return Some(buffer);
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
    let receiver = dev.pid.eq_ignore_ascii_case("2B1B");
    let endpoint = if receiver { 1u8 } else { 0u8 };
    for interface in custom_interfaces(dev, profile) {
        let in_len = usize::from(interface.in_len).max(64);
        if receiver && interface.out_len < 64 {
            continue;
        }
        let size = if receiver {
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
        let charging = corsair_slipstream_ask(&handle, in_len, endpoint, 0x10, size)
            .is_some_and(|(status, data)| status == 0 && data.first() == Some(&1));
        return Some(ok_reading((raw_level / 10) as u8, charging));
    }
    None
}

fn raw81_window(value: u8) -> bool {
    matches!(value, 0x5A | 0x5B | 0x5C | 0x61)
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
            let Some(request) = raw81_build_request(seed) else {
                return None;
            };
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
    let ten = matches!(dev.pid.to_ascii_uppercase().as_str(), "EB01" | "E020");
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        if ten {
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

fn read_eweadn_a5pro(dev: &DeviceSpec, profile: &Profile) -> Option<ReadResult> {
    let wired = dev.pid.eq_ignore_ascii_case("0136");
    for interface in custom_interfaces(dev, profile) {
        let path = interface.dev.path.as_str();
        let len = usize::from(interface.feat_len).clamp(11, 520);
        if !wired {
            let Some(probe) = eweadn_a5pro_query(path, len, 0x07, 0x00) else {
                continue;
            };
            if probe.get(8) == Some(&0) {
                continue;
            }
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
        let raw = reply[8];
        if raw == 0xFF {
            return Some(ok_reading(100, true));
        }
        if raw <= 100 {
            return Some(ok_reading(raw, wired && raw < 100));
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
    for pair in raw[5..end].chunks_exact(4) {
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
    let custom: Option<fn(&DeviceSpec, &Profile) -> Option<ReadResult>> = match profile.id.as_str() {
        "nuphy-io" => Some(read_nuphy_io),
        "finalmouse-xpanel" => Some(read_finalmouse_xpanel),
        "keychron-qmk" => Some(read_keychron_qmk),
        "rog-strix-go" => Some(read_rog_strix_go),
        "logitech-g735" => Some(read_logitech_g735),
        "logitech-g435-0adf" => Some(read_logitech_g435_adf),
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
        "hyperx-pulsefire-wireless" => Some(read_hyperx_dart_or_haste),
        "razer-avnera-headset" => Some(read_razer_avnera),
        "razer-barracuda-2-4" => Some(read_razer_barracuda_pa),
        "razer-kraken-v4" => Some(read_razer_kraken_v4),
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
        "vgn-siren-v2" => Some(read_vgn_siren),
        "valkyrie-vk-m3-lite-wired" => Some(read_ajazz_5c2f),
        "orbital-pathfinder" => Some(read_orbital_pathfinder),
        "rawm-mouse" => Some(read_rawm_mouse),
        "turtle-beach-stealth-pro" => Some(read_turtle_beach_swarm2),
        "razer-blackshark-hyperspeed" => Some(read_razer_hyperspeed),
        "razer-blackshark-v3x" => Some(read_razer_v3x),
        "hecate-g5m-pro-dual8k" => Some(read_hecate_dual8k),
        "aula-hfd-2g4-keyboard" => Some(read_aula_hfd),
        "gamebooster-gb" => Some(read_gamebooster),
        "scuf-blitzwave" => Some(read_scuf),
        "akko-hfd-receiver" => Some(read_akko_2420),
        "xiaomi-mouse4-pro" => Some(read_xiaomi_mouse4),
        "atk-nearlink-evision" => Some(read_atk_nearlink),
        "zhuaudio-dailing" => Some(read_zhuaudio),
        "turtle-beach-stealth600" => Some(read_turtle_beach_600),
        "cosmic-byte-orbit" => Some(read_cosmic_byte),
        "io-graphite-2-pro" => Some(read_graphite),
        "sony-inzone-mouse-a" => Some(read_sony_inzone_mouse),
        "corsair-slipstream-v2" => Some(read_corsair_slipstream_v2),
        "ajazz-ak820-pro-qmk" => Some(read_ajazz_raw81),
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
    let mut write_buffer = vec![0u8; out_len.max(1)];
    let copied = payload.len().min(write_buffer.len());
    write_buffer[..copied].copy_from_slice(&payload[..copied]);
    let handle = if write_mode == WriteMode::SetOutputReport {
        let handle = open_path(path, true, true)?;
        if !set_output_report(path, &write_buffer) {
            return None;
        }
        handle
    } else {
        let handle = open_path(path, true, true)?;
        let write = io_once(handle.raw(), IoOp::Write(&write_buffer), timeout_ms);
        if write.leaked {
            std::mem::forget(write_buffer);
            return None;
        }
        if write.transferred? as usize != write_buffer.len() {
            return None;
        }
        handle
    };
    let mut read_buffer = vec![0u8; in_len.max(1)];
    let read = io_once(handle.raw(), IoOp::Read(&mut read_buffer), timeout_ms);
    if read.leaked {
        std::mem::forget(read_buffer);
        return None;
    }
    let count = read.transferred? as usize;
    if count == 0 {
        return None;
    }
    read_buffer.truncate(count.min(read_buffer.len()));
    Some(read_buffer)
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
        Transport::FeatureRead => {
            let report_id = request.report_id.unwrap_or(0);
            let mut length = or_len(
                request.in_len.map(|len| len as usize),
                interface.feat_len as usize,
            );
            if length == 0 {
                length = 64;
            }
            read_feature(&interface.dev.path, report_id, length, request.access)?
        }
        Transport::FeatureWriteRead => {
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
            thread::sleep(Duration::from_millis(80));
            let mut in_len = or_len(
                request.in_len.map(|len| len as usize),
                interface.feat_len as usize,
            );
            if in_len == 0 {
                in_len = 64;
            }
            read_feature(&interface.dev.path, report_id, in_len, request.access)?
        }
        Transport::WriteRead => {
            let out_len = or_len(
                request.out_len.map(|len| len as usize),
                interface.out_len as usize,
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
    let owned_dev = dev.clone();
    let owned_profile = profile.clone();
    let (sender, receiver) = mpsc::channel();

    let spawned = thread::Builder::new()
        .name("battery-read".to_string())
        .spawn(move || {
            let deadline = Instant::now() + Duration::from_secs_f64(timeout);
            READ_DEADLINE.with(|slot| slot.set(Some(deadline)));
            let result = read_once(&owned_dev, &owned_profile);
            READ_DEADLINE.with(|slot| slot.set(None));
            let _ = sender.send(result);
        });

    let result = match spawned {
        Err(_) => ReadResult {
            state: BatteryState::Error,
            level: None,
            charging: false,
        },
        Ok(_detached) => match receiver.recv_timeout(Duration::from_secs_f64(timeout)) {
            Ok(result) => result,
            // Still running after the budget: treat as sleep (`t.is_alive()`).
            Err(RecvTimeoutError::Timeout) => ReadResult {
                state: BatteryState::Sleep,
                level: None,
                charging: false,
            },
            // The worker died (panic): map the exception to `error`.
            Err(RecvTimeoutError::Disconnected) => ReadResult {
                state: BatteryState::Error,
                level: None,
                charging: false,
            },
        },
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
}

impl PassiveReader {
    pub fn open(path: &str) -> Option<Self> {
        open_path(path, false, true).map(|handle| Self { handle })
    }

    /// 在 `timeout_ms` 内等待一帧能通过 profile 解析的 Input Report。
    pub fn read(&self, in_len: usize, timeout_ms: u32, profile: &Profile) -> Option<(u8, bool)> {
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
                self.handle.raw(),
                IoOp::Read(&mut buffer),
                remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32,
            );
            if read.leaked {
                std::mem::forget(buffer);
                return None;
            }
            let count = read.transferred? as usize;
            if count == 0 {
                continue;
            }
            buffer.truncate(count.min(buffer.len()));
            let (level, charging) = parse_report(profile, &buffer, false);
            if let Some(level) = level {
                return Some((level.clamp(0, 100) as u8, charging));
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
    if raw.len() < 17 || !matches!(raw[0], 0x08 | 0x09) || raw[1] != 0x10 || raw[2] != 0 {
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
        evision_needs_slow, finalmouse_decode, finalmouse_frame, finalmouse_percent, g435_frame,
        g435_pa, g435_parse_mv, g435_percent, g735_battery, g735_reply, g735_request,
        gamesir_query, hero_ack_frame, hero_battery_from_packet, hero_command, hero_identity_ok,
        hero_parse_fragment, hero_response_matches, hero_wire_packet, keychron_parse_keyboard,
        keychron_parse_slots, nuphy_func_request, nuphy_mode_request, nuphy_refused, parse_areson_reply,
        parse_bloody_report, parse_compx_identity, parse_compx_model, parse_feature17_reply,
        parse_frames, parse_ids, parse_mchose_paired_pid, parse_mchose_v9, parse_mi_col,
        parse_nuphy_battery, parse_nuphy_mode, parse_report,
        parse_scyrox_v12m, parse_xiberia_k03s, pmo_rdr_frame, pmo_rdr_known_model, pmo_rdr_valid,
        profile_needs_product_strings, profile_interface_ok, rog_strix_go_hold,
        rog_strix_go_request, rog_strix_go_step,
        scyrox_v12m_request, strip_report_zero, turtle_find_level, bytech_wired_request,
        parse_bytech_wired_reply, ikf_linkcodec_request, parse_ikf_reply,
        parse_rainy75_v2, wlmouse_4k_request, parse_wlmouse_4k,
        LEVEL_UNKNOWN_CHARGING, is_bluetooth_instance, is_usb_instance, parse_iton_l8_air,
        retries_silent, usb_instance_has, wired_identity, matches_instance_for,
        akko_request, crc16_akko, parse_akko_link, parse_akko_battery,
        parse_ajazz_5c2f, parse_elan_000a, parse_havit_dexp, parse_keychron_nape_battery,
        parse_keychron_nape_slot, parse_niceboy_zircon, parse_raigor_status,
        parse_royal_kludge, parse_waizowl_ogm, parse_xiaomi_mouse2, waizowl_request,
        dareu_togran_answered, dareu_togran_battery, dareu_togran_request,
        dareu_togran_slots, hyperx_cloud2_is_reply, hyperx_cloud2_request,
        poly_battery, poly_frame, parse_hyperx_dart, parse_hyperx_haste,
        parse_razer_avnera, parse_razer_kraken, parse_razer_pa, razer_kraken_request,
        razer_pa_query, razer_pa_remote, parse_roccat_kone_pro, parse_roccat_syn,
        parse_roccat_xp_battery, roccat_syn_percent, barracuda_x_chunk, barracuda_x_feed,
        barracuda_x_frame, barracuda_x_get_value, parse_jbl_hidv3, parse_gamesir_sapjoy,
        parse_maono, maono_request, parse_asus_tuf_h3, asus_tuf_percent, parse_rapoo_v700diy,
        parse_dareu_2033, parse_vgn_siren, pulsar_fusion2_request, parse_rawm_stream,
        parse_turtle_gsi_stream, rawm_info_request, rawm_status_request, prepare_request_frame,
        BatteryState, parse_durgod_k330w, parse_hecate_dual8k_reply, parse_aula_hfd_reply,
        parse_razer_mtk_reply, scuf_build_frame, scuf_parse_frame, parse_gamebooster_reply,
        parse_xiaomi_mouse4_reply, parse_atk_nearlink_reply, parse_zhuaudio_level,
        parse_nuphy_dongle, turtle_find_charging, sony_mouse_parse, sabre_v3_reply,
        raw81_build_request, parse_raw81_reply,
    };
    use crate::util::{crc16_modbus, crc16_xmodem};
    use vxe_core::battery::profiles::{self, ByteTransform, ChargingRule, Transport, for_ids};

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
        assert_eq!(parse_report(profile, &report, false), (Some(100), true));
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
            (0x00, 0x78, Some(0)),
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
    fn mchose_qhw_keyboard_queries_battery_without_using_compx_frames() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["mchose-qhw-keyboard"];
        let models = vxe_core::battery::models::load(&table);
        assert_eq!(models["mchose-g87-v2"].profile, profile.id);
        let steps = profile
            .request
            .steps
            .as_ref()
            .expect("QHW handshake and query");
        assert_eq!(steps[1].payload, [0x4D, 0x01, 0x03, 0, 4, 9, 0, 0, 0x0F]);
        for (frame, want) in [
            (vec![0x4D, 1, 3, 0, 4, 9, 0, 1, 1, 80], (Some(80), true)),
            (vec![0x00, 0xFA, 0xFB, 7, 70, 0], (Some(70), false)),
            (vec![0xFA, 0xFB, 7, 1, 1], (None, false)),
            (vec![0x4D, 1, 3, 0, 4, 9, 0, 1, 0, 70], (Some(70), false)),
            (vec![0x4D, 1, 3, 0, 0, 9, 0, 1, 1, 70], (None, false)),
        ] {
            assert_eq!(parse_report(profile, &frame, false), want, "{frame:02X?}");
        }
    }

    #[test]
    fn gamesir_queries_keep_charging_and_state_stream_layouts_distinct() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let nova = &table["gamesir-nova"];
        assert_eq!(nova.request.payload, [0, 1, 1]);
        for (frame, want) in [
            (
                {
                    let mut r = [0; 19];
                    r[0] = 1;
                    r[18] = 80;
                    r
                },
                (Some(80), false),
            ),
            (
                {
                    let mut r = [0; 19];
                    r[0] = 1;
                    r[18] = 255;
                    r
                },
                (None, true),
            ),
            (
                {
                    let mut r = [0; 19];
                    r[0] = 1;
                    r[18] = 101;
                    r
                },
                (None, false),
            ),
            (
                {
                    let mut r = [0; 19];
                    r[0] = 0xf4;
                    r[18] = 80;
                    r
                },
                (None, false),
            ),
        ] {
            assert_eq!(parse_report(nova, &frame, false), want, "{frame:02X?}");
        }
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
            parse_report(attack_shark, &report, false),
            (Some(75), false)
        );
        assert_eq!(
            parse_report(attack_shark, &[3, 0x4d, 0x40, 4, 75], false),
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
            ("045E".to_string(), "02FD".to_string(), false)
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

        // AULA HFD：前导 0 + 32B 回包，[25] 电量。
        let mut aula = [0u8; 33];
        aula[1] = 0x55;
        aula[2] = 0x10;
        aula[3] = 0x18;
        aula[26] = 56;
        assert_eq!(parse_aula_hfd_reply(&aula), Some(56));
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
        assert!(request.iter().all(|&b| !matches!(b, 0x5A | 0x5B | 0x5C | 0x61)));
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
        frame[2] = 52;
        frame[3] = 0x04;
        assert_eq!(parse_xiberia_k03s(&frame), (None, false));
    }

    #[test]
    fn mchose_old_a7_accepts_new_percent_and_scales_legacy_raw_values() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["mchose-a7-compatible"];
        let mut report = [0xFFu8; 21]; // response transform=invert
        report[9] = !85u8;
        assert_eq!(parse_report(profile, &report, false), (Some(85), false));
        report[9] = !8u8;
        assert_eq!(parse_report(profile, &report, false), (Some(80), false));
        report[9] = !0u8;
        assert_eq!(parse_report(profile, &report, false), (Some(0), false));
        // 超过 100 的原始值仍应拒绝。
        report[9] = !120u8;
        assert_eq!(parse_report(profile, &report, false), (None, false));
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
        for step in steps.iter().filter(|step| matches!(step.action, profiles::StepAction::SetFeature)) {
            assert_eq!(step.payload.len(), 91);
            assert_eq!(step.payload[1], 0x3F);
            let xor = step.payload[2..88].iter().fold(0u8, |a, b| a ^ b);
            assert_eq!(step.payload[88], xor);
        }
    }

    #[test]
    fn auxiliary_charging_frame_uses_its_own_offset_and_values() {
        let rule = ChargingRule {
            offset: Some(5),
            nonzero: false,
            when_charging: Some(1),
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
        // 重试序列 1F→3F→9F→FF：每个变体重算 XOR，原 profile 不被改动。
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
                assert_eq!(step.payload[1], txid);
                assert_eq!(
                    step.payload[88],
                    step.payload[2..88].iter().fold(0u8, |a, b| a ^ b)
                );
            }
        }
        assert_eq!(profile.request.steps.as_ref().unwrap()[0].payload[1], 0x1F);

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
    }

    #[test]
    fn virtual_mchose_41e4_receiver_and_evision_keyboard_reports() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // 41E4:2001 接收器：20B 应答，[4]=2 有效、[5] 电量、[6]=16 充电。
        let ff04 = &table["mchose-kb-ff04"];
        let mut report = [0u8; 20];
        report[0] = 0x13;
        report[1] = 0x4A;
        report[4] = 2;
        report[5] = 76;
        report[6] = 16;
        assert_eq!(parse_report(ff04, &report, false), (Some(76), true));
        report[6] = 0;
        assert_eq!(parse_report(ff04, &report, false), (Some(76), false));
        report[4] = 1;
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
        for id in ["mchose-v9-headset", "xiberia-k03s", "nuphy-io"] {
            assert!(profile_needs_product_strings(&table[id]), "{id}");
        }
        assert!(!profile_needs_product_strings(&table["vxe-v3-nk"]));
        assert!(!profile_needs_product_strings(&table["mchose-kb-ff04"]));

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

        // CompX Feature 17B：EM901X 口径要求 [0]=09、[2]=0；其它允许 08/09。
        let mut reply = [0u8; 17];
        reply[..8].copy_from_slice(&[0x09, 0x04, 0x00, 0, 0, 0, 77, 1]);
        assert_eq!(parse_feature17_reply(&reply, true), Some((77, true)));
        assert_eq!(parse_feature17_reply(&reply, false), Some((77, true)));
        reply[2] = 1;
        assert_eq!(parse_feature17_reply(&reply, true), None);
        reply[0] = 0x08;
        assert_eq!(parse_feature17_reply(&reply, false), Some((77, true)));
        reply[2] = 0;
        assert_eq!(parse_feature17_reply(&reply, true), None);
        reply[6] = 101;
        assert_eq!(parse_feature17_reply(&reply, false), None);
        assert_eq!(parse_feature17_reply(&reply[..16], false), None);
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

        // Fractal Scape：64B report 02，请求 02 F1 21，回包 [15] 电量，无充电位。
        let fractal = &table["fractal-scape"];
        let request = prepare_request_frame(fractal, &fractal.request.payload, 64).unwrap();
        assert_eq!(request.len(), 64);
        assert_eq!(&request[..3], &[0x02, 0xF1, 0x21]);
        let mut report = vec![0u8; 64];
        report[..4].copy_from_slice(&[0x02, 0xF1, 0x21, 0x00]);
        report[15] = 73;
        assert_eq!(parse_report(fractal, &report, false), (Some(73), false));
        report[15] = 0; // min=0：0% 合法
        assert_eq!(parse_report(fractal, &report, false), (Some(0), false));
        report[15] = 101;
        assert_eq!(parse_report(fractal, &report, false).0, None);
        report[15] = 73;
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
        // MCHOSE 反码 FF01：整包取反后 [11] 电量 [12] 充电。
        let mut mchose = [0xFFu8; 65];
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

        // Jabra GNP：05 00 08 00 .. 12 02，[7] bit0 充电、[8] 电量。
        let mut jabra = [0u8; 64];
        jabra[..7].copy_from_slice(&[0x05, 0x00, 0x08, 0x00, 0x46, 0x12, 0x02]);
        jabra[7] = 1;
        jabra[8] = 66;
        assert_eq!(parse_report(&table["jabra-gnp-headset"], &jabra, false), (Some(66), true));
        jabra[2] = 0x04;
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
}
