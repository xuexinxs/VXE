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
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HidD_FreePreparsedData, HidD_GetFeature, HidD_GetManufacturerString,
    HidD_GetPreparsedData, HidD_GetProductString, HidD_SetFeature, HidD_SetOutputReport,
    HidP_GetCaps, PHIDP_PREPARSED_DATA,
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

/// HID device interface class `{4D1E55B2-F16F-11CF-88CB-001111000030}`.
const HID_INTERFACE_GUID: GUID = GUID::from_u128(0x4D1E55B2_F16F_11CF_88CB_001111000030);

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
fn parse_ids(path: &str) -> (String, String, bool) {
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
fn instance_of(path: &str) -> String {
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
    (!handle.is_invalid()).then_some(Handle(handle))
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
/// 扫描列表用：不读产品/厂商字符串（个别驱动会阻塞），只要 VID/PID/usage。
pub fn list_hid_basic(read_only: bool) -> Vec<HidDevice> {
    list_interfaces(0, read_only, false)
        .into_iter()
        .map(|interface| interface.dev)
        .collect()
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
}

/// One overlapped `WriteFile` / `ReadFile` bounded by `timeout_ms`.
///
/// On timeout the request is cancelled and awaited. If the driver still has not
/// completed the cancellation after `CANCEL_WAIT_MS`, this deliberately leaks the
/// `OVERLAPPED` and reports `leaked` so the caller can leak the buffer too. A
/// one-time leak is the only safe option: freeing the buffer while the kernel may
/// still write into it would be a use-after-free.
fn io_once(handle: HANDLE, op: IoOp<'_>, timeout_ms: u32) -> IoOutcome {
    // SAFETY: NULL attributes / name create a fresh unnamed manual-reset event.
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if event.is_invalid() {
        return IoOutcome {
            transferred: None,
            leaked: false,
        };
    }

    let mut overlapped = Box::new(OVERLAPPED {
        hEvent: event,
        ..Default::default()
    });
    let mut transferred = 0u32;

    // SAFETY: `handle` is open with FILE_FLAG_OVERLAPPED, the buffers outlive the
    // call (and the wait below) and `overlapped` is a valid, zeroed structure with a
    // private event.
    let started = match op {
        IoOp::Write(buffer) => unsafe {
            WriteFile(
                handle,
                Some(buffer),
                Some(&mut transferred),
                Some(&mut *overlapped),
            )
        },
        IoOp::Read(buffer) => unsafe {
            ReadFile(
                handle,
                Some(buffer),
                Some(&mut transferred),
                Some(&mut *overlapped),
            )
        },
    };

    let mut outcome = IoOutcome {
        transferred: None,
        leaked: false,
    };
    match started {
        Ok(()) => outcome.transferred = Some(transferred),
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
                    return outcome;
                }
                // SAFETY: reaps the (aborted) result so the kernel is done with the
                // buffer; the error code is intentionally ignored (aborted I/O).
                let _ =
                    unsafe { GetOverlappedResult(handle, &*overlapped, &mut transferred, false) };
            } else {
                // SAFETY: the event signalled completion, so this only collects the
                // transferred byte count.
                let _ =
                    unsafe { GetOverlappedResult(handle, &*overlapped, &mut transferred, false) };
                outcome.transferred = Some(transferred);
            }
        }
        Err(_) => {}
    }

    // SAFETY: the event handle is owned by this function and closed exactly once.
    let _ = unsafe { CloseHandle(event) };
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
        if !set_output_report(path, &write_buffer) {
            return None;
        }
        open_path(path, true, true)?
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
    unsafe { HidD_SetOutputReport(handle.raw(), frame.as_ptr().cast(), frame.len() as u32) }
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
    ok.then_some(buffer)
}

/// `feature_write_read` 的写半程：`HidD_SetFeature` 把查询帧写进 feature 报告。
fn set_feature(path: &str, payload: &[u8], length: usize) -> bool {
    let Some(handle) = open_path(path, true, false) else {
        return false;
    };
    let size = length.clamp(1, 1024);
    let mut buffer = vec![0u8; size];
    let n = payload.len().min(size);
    buffer[..n].copy_from_slice(&payload[..n]);
    // SAFETY: `buffer` is `size` bytes and matches the length passed; the handle
    // comes from a successful read-write open.
    unsafe { HidD_SetFeature(handle.raw(), buffer.as_ptr().cast(), size as u32) }
}

/// 只监听 Input Report，不向设备写任何请求（被动 profile 的单次探测）。
fn read_passive(path: &str, in_len: usize, timeout_ms: u32, profile: &Profile) -> Option<Vec<u8>> {
    let handle = open_path(path, false, true)?;
    let deadline = std::time::Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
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

/// FF02/0002 命令集合只写 Feature、FF01/0000 回传集合只读中断 IN 的双集合协议
/// （达尔优 A950 1074/1084 等 CompX 同族）。判据看 profile 规则、接口能力与
/// `write_read` transport，不绑定具体 VID/PID。
fn needs_paired_feature_reply(profile: &Profile, interface: &Interface) -> bool {
    let rule = &profile.match_rule;
    profile.request.transport == Transport::WriteRead
        && rule.usage_page == 0xFF02
        && rule.usage == Some(0x0002)
        && interface.dev.usage_page == 0xFF02
        && interface.dev.usage == 0x0002
        && interface.in_len == 0
        && interface.out_len == 0
        && interface.feat_len > 0
}

/// 同一接收器内为命令接口找配对回传接口：同 VID/PID/实例，usage_page 0xFF01 且有
/// 输入报表；优先 usage 0，找不到时退而取同页任意输入集合。
fn paired_reply_interface<'a>(
    command: &Interface,
    interfaces: &'a [Interface],
) -> Option<&'a Interface> {
    let matches = |reply: &&Interface| {
        let reply = *reply;
        reply.dev.vid == command.dev.vid
            && reply.dev.pid == command.dev.pid
            && reply.dev.instance == command.dev.instance
            && reply.dev.is_bluetooth == command.dev.is_bluetooth
            && reply.dev.usage_page == 0xFF01
            && reply.in_len > 0
    };
    let mut fallback = None;
    for reply in interfaces.iter().filter(matches) {
        if reply.dev.usage == 0 {
            return Some(reply);
        }
        if fallback.is_none() {
            fallback = Some(reply);
        }
    }
    fallback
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

/// 双集合 FF02/FF01 协议的一次问答：先打开回传句柄，再用 `HidD_SetFeature`
/// 把查询帧写进命令集合，然后从回传集合循环读中断 IN，直到拿到能通过当前
/// profile 校验（status/level 有效）的帧或超时。
fn paired_feature_query(
    command: &Interface,
    reply: &Interface,
    profile: &Profile,
    frame: &[u8],
    wired: bool,
) -> Option<Vec<u8>> {
    let request = &profile.request;
    let timeout_ms = profile.sampling.request_timeout_ms as u32;
    let length = nonzero(request.out_len.map(|len| len as usize))
        .or_else(|| nonzero(Some(command.feat_len as usize)))
        .unwrap_or(frame.len())
        .max(frame.len())
        .clamp(1, 1024);
    let mut request_frame = vec![0u8; length];
    let copied = frame.len().min(length);
    request_frame[..copied].copy_from_slice(&frame[..copied]);

    // Windows 只给已经打开的句柄排队输入报表；必须先开回传句柄再写命令。
    let handle = open_path_with(&reply.dev.path, Access::Read, true)?;
    if !set_feature(&command.dev.path, &request_frame, length) {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let mut buffer = vec![0u8; (reply.in_len as usize).max(1)];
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
        if count == 0 {
            continue;
        }
        buffer.truncate(count.min(buffer.len()));
        if parse_report(profile, &buffer, wired).0.is_some() {
            return Some(buffer);
        }
    }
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
            StepAction::SetFeature => set_feature(path, &frame, frame.len().max(1)).then(Vec::new),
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
    reply: Option<&Interface>,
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
            if needs_paired_feature_reply(profile, interface)
                && let Some(reply) = reply
            {
                paired_feature_query(interface, reply, profile, &frame, wired)
            } else {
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

fn parse_report(profile: &Profile, raw: &[u8], wired: bool) -> (Option<i64>, bool) {
    let response = &profile.response;
    let decoded = decode::transform(raw, response.transform);
    if let Some(spec) = &response.checksum
        && !decode::verify_checksum(&decoded, spec)
    {
        return (None, wired);
    }
    let raw = decoded.as_ref();
    if raw.len() < response.min_length
        || response
            .exact_length
            .is_some_and(|length| raw.len() != length)
        || response
            .markers
            .iter()
            .any(|(offset, byte)| raw.get(usize::from(*offset)) != Some(byte))
        || (profile.id == "atk-a87-pro" && raw.get(4) == Some(&0) && raw.get(5) == Some(&0))
    {
        return (None, wired);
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
        return (None, wired);
    }
    if profile.id == "hyperx-cloud-alpha-wireless" && !raw.starts_with(&[0x21, 0xBB, 0x0B]) {
        return (None, wired);
    }
    if let Some(offset) = response.status.offset.map(|offset| offset as usize) {
        let Some(byte) = raw.get(offset) else {
            return (None, wired);
        };
        // A status byte outside ok_values invalidates this sample.
        if !response
            .status
            .ok_values
            .iter()
            .any(|value| *value as i64 == i64::from(*byte))
        {
            return (None, wired);
        }
    }

    if profile.id == "zowie-dw" {
        if raw.get(1) == Some(&0xE6) {
            return (None, false);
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
        return (level, mv >= 4250);
    }

    if profile.id == "gamesir-g7-pro" {
        if raw.len() != 64 || raw[0] != 0x12 || !raw[1..5].iter().any(|byte| *byte != 0) {
            return (None, false);
        }
        let level = raw[36];
        return (
            (1..=100).contains(&level).then_some(i64::from(level)),
            (1..=100).contains(&level) && raw[35] == 1,
        );
    }
    if profile.id == "gamesir-nova" {
        let level = raw[18];
        return match level {
            0xFF => (None, true),
            0..=100 => (Some(i64::from(level)), false),
            _ => (None, false),
        };
    }

    if profile.id == "mchose-qhw-keyboard" {
        let raw = raw.strip_prefix(&[0]).unwrap_or(raw);
        if let Some(push) = raw.strip_prefix(&[0xFA, 0xFB, 0x07])
            && let [level, charging, ..] = push
        {
            return (
                (2..=100).contains(level).then_some(i64::from(*level)),
                (2..=100).contains(level) && *charging != 0,
            );
        }
        if raw.get(..6) != Some(&[0x4D, 0x01, 0x03, 0x00, 0x04, 0x09]) {
            return (None, false);
        }
        let (Some(&charging), Some(&level)) = (raw.get(8), raw.get(9)) else {
            return (None, false);
        };
        return (
            ((2..=100).contains(&level) && charging <= 2).then_some(i64::from(level)),
            (2..=100).contains(&level) && charging != 0,
        );
    }

    if profile.id == "betop-t9-passive" {
        // The last byte is a link flag, not a battery level.
        let (Some(&status), Some(&link)) = (raw.get(1), raw.get(23)) else {
            return (None, false);
        };
        let level = if matches!(link, 0x10 | 0x50) {
            None
        } else {
            [0, 50, 80, 100, 100].get(usize::from(status & 7)).copied()
        };
        return (level, false);
    }

    if profile.id.starts_with("steelseries-") {
        let raw = raw.strip_prefix(&[0]).unwrap_or(raw);
        let Some((&echo, payload)) = raw.split_first() else {
            return (None, false);
        };
        if profile.id == "steelseries-aerox-wireless" {
            if echo != 0xD2 {
                return (None, false);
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
            return (level, charging);
        }
        if echo != 0xB0 {
            return (None, false);
        }
        if profile.id == "steelseries-nova3-wireless" {
            let (Some(&link), Some(&level), Some(&charge)) =
                (payload.first(), payload.get(2), payload.get(3))
            else {
                return (None, false);
            };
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
            return (level.map(i64::from), false);
        }
    }

    if STINGER_PROFILES.contains(&profile.id.as_str()) {
        if raw.len() < 13 || raw[0] != 0xFF || raw[1] != 0x12 || raw[2] != 0x05 {
            return (None, wired);
        }
        let mv = i64::from(u16::from_le_bytes([raw[11], raw[12]]));
        return match raw[9] {
            0x06 => (Some(100), false),
            state @ (0x03 | 0x05) => {
                let charging = state == 0x05;
                (Some(stinger_percent(mv, charging)), charging)
            }
            _ => (None, wired),
        };
    }

    if CLOUD_FLIGHT_PROFILES.contains(&profile.id.as_str()) {
        if !matches!(raw.len(), 15 | 20) {
            return (None, false);
        }
        return match u16::from_be_bytes([raw[3], raw[4]]) {
            0 => (None, false),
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
        return (None, wired);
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
    let Some(level) = level else {
        return (None, wired);
    };

    let charging_rule = &response.charging;
    // 充电位带锚点时，锚点定位不到说明这不是本协议的帧，直接判无效。
    let charging_offset = match charging_rule.offset {
        Some(offset) => match resolve_offset(raw, charging_rule.anchor.as_ref(), offset as usize) {
            Some(resolved) => Some(resolved),
            None => return (None, wired),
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
            continue;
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

fn matches_profile_pid(device: &HidDevice, profile: &Profile) -> bool {
    // New filtered protocols never widen a read to another product of the vendor.
    !profile.request.read_matching
        || profile.known_ids.iter().any(|id| {
            device.vid.eq_ignore_ascii_case(&id.vid)
                && (device.pid.eq_ignore_ascii_case(&id.pid)
                    || (!id.wired_pid.is_empty() && device.pid.eq_ignore_ascii_case(&id.wired_pid)))
        })
}

/// Try every candidate interface in order; the first one that answers wins.
///
/// `None` means the candidate list was empty (`found` stays false).
fn try_interfaces(
    candidates: &[&Interface],
    interfaces: &[Interface],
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

    for interface in candidates {
        let reply = needs_paired_feature_reply(profile, interface)
            .then(|| paired_reply_interface(interface, interfaces))
            .flatten();
        if CLOUD_FLIGHT_PROFILES.contains(&profile.id.as_str()) {
            if interface.in_len == 20
                && interface.out_len == 20
                && let Some(result) =
                    cloud_flight_result(sample(interface, None, false, profile, payload))
            {
                return Some(result);
            }
            continue;
        }
        // An interface whose PID is the wired PID is charging by definition.
        let wired_by_pid = !wired_pid.is_empty() && interface.dev.pid == wired_pid;
        let (samples, charging) = collect_samples(attempts, stable, wired_by_pid, |wired| {
            sample(interface, reply, wired, profile, payload)
        });
        let result = if profile.request.read_matching && !samples.is_empty() {
            // These new protocols validate sleep before sampling; a valid 0 is 0%.
            Some(ReadResult {
                state: BatteryState::Ok,
                level: Some(pick_level(&samples, pick).clamp(0, 100) as u8),
                charging,
            })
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
                && matches_instance(&interface.dev, &dev.instance)
        });
    let reply = list_interfaces(0xFF00, true, false)
        .into_iter()
        .find(|interface| {
            interface.dev.vid == dev.vid
                && interface.dev.usage_page == 0xFF04
                && interface.in_len == 16
                && matches_instance(&interface.dev, &dev.instance)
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

/// The actual read; runs on the throw-away thread owned by [`read_by_profile`].
fn read_once(dev: &DeviceSpec, profile: &Profile) -> ReadResult {
    if profile.id == "zowie-dw" {
        return read_zowie_dw(dev, profile).unwrap_or(ReadResult {
            state: BatteryState::Absent,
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
    let interfaces = list_interfaces(floor, true, false);
    // 已绑定的接收器必须严格匹配；拔出或换端口后由添加页重新绑定，
    // 不得静默读取另一台同 VID/PID 接收器。旧配置未存实例时保留兼容。
    let matching: Vec<&Interface> = interfaces
        .iter()
        .filter(|interface| interface_ok(interface, &vid, rule, want_bluetooth))
        .filter(|interface| matches_instance(&interface.dev, &dev.instance))
        .filter(|interface| matches_profile_pid(&interface.dev, profile))
        .collect();

    // `require_pid_hit` is inverted: `false` means "exact PID first, then widen".
    if (!pid.is_empty() || !wired_pid.is_empty()) && !rule.require_pid_hit {
        let exact: Vec<&Interface> = matching
            .iter()
            .copied()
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
        if let Some(result) = try_interfaces(&exact, &interfaces, profile, payload, &wired_pid) {
            return result;
        }
    }
    try_interfaces(&matching, &interfaces, profile, payload, &wired_pid).unwrap_or(ReadResult {
        state: BatteryState::Absent,
        level: None,
        charging: false,
    })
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
            let _ = sender.send(read_once(&owned_dev, &owned_profile));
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
    let mut matching: Vec<Interface> = list_interfaces(floor, true, false)
        .into_iter()
        .filter(|interface| interface_ok(interface, &vid, rule, want_bluetooth))
        .filter(|interface| matches_instance(&interface.dev, &dev.instance))
        .filter(|interface| matches_profile_pid(&interface.dev, profile))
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
        HidDevice, Interface, charging_from_frame, gamesir_query, needs_paired_feature_reply,
        paired_reply_interface, parse_compx_model, parse_ids, parse_mi_col, parse_report,
    };
    use vxe_core::battery::profiles::{self, ByteTransform, ChargingRule, Transport, for_ids};

    fn hid_device(
        vid: &str,
        pid: &str,
        usage_page: u16,
        usage: u16,
        instance: &str,
    ) -> HidDevice {
        HidDevice {
            path: format!("\\\\?\\hid#vid_{}&pid_{}&col#{}", vid.to_lowercase(), pid.to_lowercase(), instance),
            vid: vid.to_string(),
            pid: pid.to_string(),
            usage_page,
            usage,
            product: String::new(),
            manufacturer: String::new(),
            is_bluetooth: false,
            interface_no: Some(1),
            collection_no: None,
            instance: instance.to_string(),
        }
    }

    fn hid_interface(
        dev: HidDevice,
        in_len: u16,
        out_len: u16,
        feat_len: u16,
    ) -> Interface {
        Interface {
            dev,
            in_len,
            out_len,
            feat_len,
        }
    }

    #[test]
    fn paired_feature_reply_pairs_only_same_receiver_ff01_input() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["dareu-a950-air"];
        let command = hid_interface(
            hid_device("260D", "1074", 0xFF02, 0x0002, "7&367F5458"),
            0,
            0,
            17,
        );
        assert!(needs_paired_feature_reply(profile, &command));
        assert!(!needs_paired_feature_reply(
            profile,
            &hid_interface(
                hid_device("260D", "1074", 0xFF02, 0x0002, "7&367F5458"),
                17,
                17,
                17,
            )
        ));

        let other_receiver = hid_interface(
            hid_device("260D", "1074", 0xFF01, 0x0000, "7&AAAAAAAA"),
            17,
            0,
            0,
        );
        let same_receiver_usage1 = hid_interface(
            hid_device("260D", "1074", 0xFF01, 0x0001, "7&367F5458"),
            17,
            0,
            0,
        );
        let reply = hid_interface(
            hid_device("260D", "1074", 0xFF01, 0x0000, "7&367F5458"),
            17,
            0,
            0,
        );
        let reply_path = reply.dev.path.clone();
        let interfaces = vec![command, other_receiver, same_receiver_usage1, reply];
        let found = paired_reply_interface(&interfaces[0], &interfaces)
            .expect("FF01 input collection paired by instance");
        assert_eq!(found.dev.path, reply_path);
        assert_eq!(found.dev.usage, 0);

        let missing = vec![
            hid_interface(
                hid_device("260D", "1074", 0xFF02, 0x0002, "7&367F5458"),
                0,
                0,
                17,
            ),
            hid_interface(
                hid_device("260D", "1074", 0xFF01, 0x0000, "7&AAAAAAAA"),
                17,
                0,
                0,
            ),
        ];
        assert!(paired_reply_interface(&missing[0], &missing).is_none());
    }

    #[test]
    fn dareu_a950_paired_reply_frames_decode_level_and_charging() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let profile = &table["dareu-a950-air"];
        assert_eq!(profile.id, "dareu-a950-air");
        for (vid, pid, wired_pid) in [
            ("260D", "1074", ""),
            ("260D", "1074", "1084"),
            ("260D", "1084", ""),
        ] {
            assert_eq!(
                for_ids(vid, pid, wired_pid, &table).map(|p| p.id.as_str()),
                Some("dareu-a950-air"),
                "{vid}:{pid}/{wired_pid}"
            );
        }
        let discharging = [
            0x09, 0x04, 0x00, 0x00, 0x00, 0x02, 0x41, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x05,
        ];
        assert_eq!(
            parse_report(profile, &discharging, false),
            (Some(65), false)
        );
        let charging = [
            0x09, 0x04, 0x00, 0x00, 0x00, 0x02, 0x32, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x13,
        ];
        assert_eq!(parse_report(profile, &charging, false), (Some(50), true));
        // ping 回复（[5]=1）不是电量帧，不能当结果。
        let ping = [
            0x09, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x48,
        ];
        assert_eq!(parse_report(profile, &ping, false), (None, false));
        // 有线/充电按有线 PID 规则恒为充电中。
        assert_eq!(parse_report(profile, &discharging, true), (Some(65), true));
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
}
