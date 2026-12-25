//! Win32 tray icon pipeline (production port of spike S7).
//!
//! One dedicated thread owns a hidden *top-level* `WS_POPUP` window, the message
//! loop, the `HICON`s and the blink timer. It is deliberately **not** an
//! `HWND_MESSAGE` window: message-only windows do not receive broadcasts, and
//! `TaskbarCreated` (sent by explorer after a restart / crash) is a broadcast.
//!
//! * `Shell_NotifyIconW` v4 (`NIM_SETVERSION`), re-added on `TaskbarCreated`.
//! * Left click arrives as the `NIN_SELECT` / `NIN_KEYSELECT` callback code,
//!   right click as the `WM_CONTEXTMENU` callback code. The legacy mouse
//!   messages v4 also sends are ignored so one physical click reports once.
//! * `HICON` is built from 64×64 straight-alpha RGBA (no premultiply) through a
//!   top-down `BITMAPV5HEADER` DIB and an all-zero AND mask.
//! * `Shell_NotifyIconGetRect` is exposed raw. On Win10 the icon may live in the
//!   overflow flyout and the call returns the chevron rect; [`rect_looks_like_chevron`]
//!   tells the caller when the rect must not be used for anchoring.
//!
//! The handle is `Send + Sync`; every mutation is a command on an `mpsc`
//! channel and the tray thread answers through a short-lived reply channel.
//! Events flow the other way through the [`TrayEvent`] receiver.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use vxe_core::tray_icon::{self, IconStyle};
use windows::Win32::Devices::HumanInterfaceDevice::GUID_DEVINTERFACE_HID;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_BITFIELDS, BITMAPINFO, BITMAPV5HEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject, HGDIOBJ,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_STATE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NIN_POPUPCLOSE, NIN_POPUPOPEN, NIN_SELECT, NOTIFY_ICON_DATA_FLAGS,
    NOTIFY_ICON_STATE, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
    Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateIconIndirect, DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE,
    DBT_DEVTYP_DEVICEINTERFACE, DEVICE_NOTIFY_WINDOW_HANDLE, DEV_BROADCAST_DEVICEINTERFACE_W,
    DEV_BROADCAST_HDR, DefWindowProcW, DestroyIcon, DestroyWindow, HDEVNOTIFY, HICON, ICONINFO,
    KillTimer, MSGFLT_ALLOW, PostMessageW, PostQuitMessage, RegisterDeviceNotificationW,
    RegisterWindowMessageW, SetTimer, UnregisterDeviceNotification, WM_APP, WM_CLOSE,
    WM_CONTEXTMENU, WM_DESTROY, WM_DEVICECHANGE, WM_TIMER,
};
use windows::core::{GUID, PCWSTR};

use crate::hidden_window::{HiddenWindow, message_loop, unique_class, wide};

/// Side length of every tray frame (matches `vxe_core::tray_icon`).
pub const ICON_SIDE: u32 = tray_icon::ICON_SIZE;
/// Exact byte length of one straight-alpha RGBA frame.
pub const ICON_BYTES: usize = (ICON_SIDE * ICON_SIDE * 4) as usize;
/// `NIF_TIP` capacity in UTF-16 code units, including the terminating NUL.
pub const TIP_UNITS: usize = 128;

const ICON_ID: u32 = 1;
const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_WAKE: u32 = WM_APP + 2;
const BLINK_TIMER_ID: usize = 1;
const BLINK_INTERVAL_MS: u32 = 500;
/// Duration of the low-battery blink, two 500 ms frames per second.
const MAX_BLINK_SECONDS: u32 = 600;
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// `NIN_KEYSELECT` is absent from the windows 0.62 metadata; shellapi.h defines
/// it as `NIN_SELECT + 1`.
const NIN_KEYSELECT: u32 = 1025;

/// `NIS_HIDDEN` (shellapi.h) used in `NOTIFYICONDATAW::dwState`: keeps a shell
/// tray slot registered while hiding its icon. Clearing the state later
/// restores the same slot/uID without creating a new icon that the shell would
/// collapse into the overflow panel.
const NIS_HIDDEN: NOTIFY_ICON_STATE = NOTIFY_ICON_STATE(0x0000_0001);
const NIS_VISIBLE: NOTIFY_ICON_STATE = NOTIFY_ICON_STATE(0);

/// First uID assigned to per-device tray slots (uID 1 stays the classic icon).
const DEVICE_UID_BASE: u32 = 100;

/// User-visible tray interactions. The raw icon rect is queried on demand via
/// [`TrayHandle::icon_rect`] instead of being pushed with every event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    LeftClick,
    RightClick,
    /// Cursor entered the icon (`NIN_POPUPOPEN`) — opens the hover card.
    HoverEnter,
    /// Cursor left the icon / overflow (`NIN_POPUPCLOSE`).
    HoverLeave,
    /// USB / HID 设备插拔（`WM_DEVICECHANGE`）：请求应用刷新一次设备状态。
    DeviceChanged,
}

/// One per-device tray icon payload (64×64 straight-alpha RGBA).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayIconPayload {
    pub key: String,
    pub rgba: Vec<u8>,
    pub tooltip: String,
    pub visible: bool,
    /// Low-battery slot: blinks red when the tray blink command fires.
    pub alert: bool,
}

/// Startup options. `icon_rgba` must be exactly 64×64 straight-alpha RGBA
/// (16384 bytes); `blink_seconds` > 0 starts a low-battery blink immediately.
#[derive(Debug, Clone)]
pub struct TrayOptions {
    pub tooltip: String,
    pub icon_rgba: Vec<u8>,
    pub blink_seconds: u32,
}

impl Default for TrayOptions {
    fn default() -> Self {
        Self {
            tooltip: "VXE".to_owned(),
            icon_rgba: tray_icon::render_neutral(IconStyle::Bolt),
            blink_seconds: 0,
        }
    }
}

/// Tray startup / command failures. No panic paths on caller input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayError {
    /// The tray thread could not be spawned.
    Spawn(String),
    /// Hidden window / message registration failed.
    Window(String),
    /// `icon_rgba` is not 64×64 RGBA.
    IconSize { len: usize },
    /// The thread did not answer the startup handshake.
    StartupTimeout,
}

impl std::fmt::Display for TrayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(message) => write!(f, "spawn tray thread failed: {message}"),
            Self::Window(message) => write!(f, "tray window setup failed: {message}"),
            Self::IconSize { len } => write!(
                f,
                "tray icon is {len} bytes, expected {ICON_BYTES} (64x64 straight-alpha RGBA)"
            ),
            Self::StartupTimeout => write!(f, "tray thread did not signal ready in time"),
        }
    }
}

impl std::error::Error for TrayError {}

/// Which of the two alert frames a blink tick shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlinkFrame {
    AlertOn,
    AlertOff,
}

impl BlinkFrame {
    /// Tick 0 is shown immediately when the blink starts; every following
    /// 500 ms tick alternates off/on.
    #[must_use]
    pub fn for_tick(tick: u32) -> Self {
        if tick % 2 == 1 {
            Self::AlertOff
        } else {
            Self::AlertOn
        }
    }
}

/// Number of 500 ms timer ticks for a blink of `seconds`. 0 means "no blink";
/// the duration is clamped to 10 minutes like the old Tauri app.
#[must_use]
pub fn blink_frames(seconds: u32) -> u32 {
    seconds.min(MAX_BLINK_SECONDS).saturating_mul(2)
}

/// `true` when `len` is exactly one valid 64×64 RGBA frame.
#[must_use]
pub fn icon_len_ok(len: usize) -> bool {
    len == ICON_BYTES
}

/// Maps a v4 notification callback code to a semantic tray event.
///
/// Legacy mouse messages (`WM_LBUTTONUP`, `WM_RBUTTONUP`, …) return `None`:
/// v4 delivers both representations and only the semantic codes are acted on.
#[must_use]
pub fn classify_notify(code: u32) -> Option<TrayEvent> {
    match code {
        NIN_SELECT | NIN_KEYSELECT => Some(TrayEvent::LeftClick),
        WM_CONTEXTMENU => Some(TrayEvent::RightClick),
        NIN_POPUPOPEN => Some(TrayEvent::HoverEnter),
        NIN_POPUPCLOSE => Some(TrayEvent::HoverLeave),
        _ => None,
    }
}

/// Heuristic for the Win10 shell bug where `Shell_NotifyIconGetRect` returns the
/// overflow chevron instead of the icon (observed 24×40 on a 100% bottom
/// taskbar). Chevrons are noticeably taller/wider than they are broad and at
/// least one side is small. Genuine icon rects are near-square (16/24/32/40 px).
#[must_use]
pub fn rect_looks_like_chevron(width: i32, height: i32) -> bool {
    if width <= 0 || height <= 0 {
        return false;
    }
    let short = width.min(height);
    let long = width.max(height);
    short <= 32 && long >= 32 && long - short >= 8
}

/// A tray handle. Commands are serialized on the tray thread; every method
/// waits for the thread's reply with a short timeout.
pub struct TrayHandle {
    commands: Sender<TrayCommand>,
    hwnd: isize,
    join: Option<JoinHandle<()>>,
}

impl TrayHandle {
    /// Replaces the icon. `rgba` must be 64×64 straight-alpha RGBA.
    ///
    /// While a blink is running the new icon is stored and restored when the
    /// blink ends, matching the old app (battery updates are skipped mid-blink).
    pub fn set_icon(&self, rgba: &[u8]) -> bool {
        if !icon_len_ok(rgba.len()) {
            return false;
        }
        let (reply, reply_rx) = mpsc::channel();
        self.exec_bool(
            TrayCommand::SetIcon {
                rgba: rgba.to_vec(),
                reply,
            },
            reply_rx,
        )
    }

    /// Replaces the `NIF_TIP` text (truncated to 127 UTF-16 units + NUL).
    pub fn set_tooltip(&self, text: &str) -> bool {
        let (reply, reply_rx) = mpsc::channel();
        self.exec_bool(
            TrayCommand::SetTooltip {
                text: text.to_owned(),
                reply,
            },
            reply_rx,
        )
    }

    /// Shows or hides the notification-area icon (`NIM_DELETE` / `NIM_ADD`).
    /// Hidden keeps the tray thread and hidden window alive; `TaskbarCreated`
    /// only re-adds while visible, and `icon_rect` reports `None`.
    pub fn set_visible(&self, visible: bool) -> bool {
        let (reply, reply_rx) = mpsc::channel();
        self.exec_bool(TrayCommand::SetVisible { visible, reply }, reply_rx)
    }

    /// Synchronizes the per-device tray slots. Each key owns a stable uID for
    /// the lifetime of the tray thread; `visible: false` hides the slot via
    /// `NIS_HIDDEN` instead of deleting it so reconnecting reuses its slot.
    pub fn set_icons(&self, payloads: &[TrayIconPayload]) -> bool {
        if payloads.iter().any(|payload| !icon_len_ok(payload.rgba.len())) {
            return false;
        }
        let (reply, reply_rx) = mpsc::channel();
        self.exec_bool(
            TrayCommand::SetIcons {
                payloads: payloads.to_vec(),
                reply,
            },
            reply_rx,
        )
    }

    /// Starts (or restarts) a blink with explicit alert frames.
    pub fn blink_with_style(&self, seconds: u32, style: IconStyle) -> bool {
        if seconds == 0 {
            return false;
        }
        let (reply, reply_rx) = mpsc::channel();
        self.exec_bool(
            TrayCommand::Blink {
                seconds,
                style,
                reply,
            },
            reply_rx,
        )
    }

    /// Raw physical-pixel rect from `Shell_NotifyIconGetRect`. On Win10 this may
    /// be the overflow chevron; check [`rect_looks_like_chevron`] before
    /// anchoring a popup to it.
    pub fn icon_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let (reply, reply_rx) = mpsc::channel();
        if self.commands.send(TrayCommand::IconRect { reply }).is_err() {
            return None;
        }
        wake(self.hwnd);
        reply_rx.recv_timeout(REPLY_TIMEOUT).ok().flatten()
    }

    /// Deletes the icon, destroys the hidden window and stops the tray thread.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn exec_bool(&self, command: TrayCommand, reply_rx: Receiver<bool>) -> bool {
        if self.commands.send(command).is_err() {
            return false;
        }
        wake(self.hwnd);
        reply_rx.recv_timeout(REPLY_TIMEOUT).unwrap_or(false)
    }

    fn stop(&mut self) {
        let Some(join) = self.join.take() else {
            return;
        };
        let _ = self.commands.send(TrayCommand::Shutdown);
        wake(self.hwnd);
        let _ = join.join();
        self.hwnd = 0;
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start the tray thread.
///
/// Returns the handle plus the event receiver. The receiver is `Send` but not
/// `Sync`; the app should hand it to the thread that bridges into
/// `AppEvent::Tray`.
pub fn start(options: TrayOptions) -> Result<(TrayHandle, Receiver<TrayEvent>), TrayError> {
    if !icon_len_ok(options.icon_rgba.len()) {
        return Err(TrayError::IconSize {
            len: options.icon_rgba.len(),
        });
    }

    let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, TrayError>>();
    let (events_tx, events_rx) = mpsc::channel::<TrayEvent>();
    let (commands_tx, commands_rx) = mpsc::channel::<TrayCommand>();

    let join = thread::Builder::new()
        .name("vxe-tray".to_owned())
        .spawn(move || tray_thread(options, commands_rx, events_tx, ready_tx))
        .map_err(|error| TrayError::Spawn(error.to_string()))?;

    match ready_rx.recv_timeout(START_TIMEOUT) {
        Ok(Ok(hwnd)) => Ok((
            TrayHandle {
                commands: commands_tx,
                hwnd,
                join: Some(join),
            },
            events_rx,
        )),
        Ok(Err(error)) => {
            let _ = join.join();
            Err(error)
        }
        Err(_) => {
            // Startup handshake lost; the thread is detached rather than joined
            // so a wedged Win32 call cannot hang the caller.
            Err(TrayError::StartupTimeout)
        }
    }
}

enum TrayCommand {
    SetIcon {
        rgba: Vec<u8>,
        reply: Sender<bool>,
    },
    SetIcons {
        payloads: Vec<TrayIconPayload>,
        reply: Sender<bool>,
    },
    SetTooltip {
        text: String,
        reply: Sender<bool>,
    },
    Blink {
        seconds: u32,
        style: IconStyle,
        reply: Sender<bool>,
    },
    SetVisible {
        visible: bool,
        reply: Sender<bool>,
    },
    IconRect {
        reply: Sender<Option<(i32, i32, i32, i32)>>,
    },
    Shutdown,
}

thread_local! {
    static TRAY: RefCell<Option<TrayState>> = const { RefCell::new(None) };
}

/// State borrowed by the window procedure. Lives only on the tray thread.
struct TrayState {
    tray: Tray,
    commands: Receiver<TrayCommand>,
    events: Sender<TrayEvent>,
}

impl TrayState {
    /// Drains queued commands. Returns `false` when the thread must exit.
    fn drain_commands(&mut self) -> bool {
        loop {
            let command = match self.commands.try_recv() {
                Ok(command) => command,
                Err(_) => return true,
            };
            match command {
                TrayCommand::SetIcon { rgba, reply } => {
                    let _ = reply.send(self.tray.set_icon(&rgba));
                }
                TrayCommand::SetIcons { payloads, reply } => {
                    let _ = reply.send(self.tray.set_icons(&payloads));
                }
                TrayCommand::SetTooltip { text, reply } => {
                    let _ = reply.send(self.tray.set_tooltip(&text));
                }
                TrayCommand::Blink {
                    seconds,
                    style,
                    reply,
                } => {
                    let _ = reply.send(self.tray.start_blink(seconds, style));
                }
                TrayCommand::SetVisible { visible, reply } => {
                    let _ = reply.send(self.tray.set_visible(visible));
                }
                TrayCommand::IconRect { reply } => {
                    let _ = reply.send(self.tray.icon_rect());
                }
                TrayCommand::Shutdown => return false,
            }
        }
    }
}

/// One per-device tray slot. The uID is assigned once per key and kept across
/// hide/show transitions so Windows preserves the slot's promoted placement.
struct DeviceSlot {
    key: String,
    uid: u32,
    icon: HICON,
    rgba: Vec<u8>,
    tooltip: String,
    visible: bool,
    added: bool,
    alert: bool,
    blink_on: Option<HICON>,
    blink_off: Option<HICON>,
}

struct Tray {
    window: HiddenWindow,
    device_notify: Vec<HDEVNOTIFY>,
    taskbar_created: u32,
    icon: HICON,
    tooltip: String,
    added: bool,
    visible: bool,
    blink_left: u32,
    blink_tick: u32,
    blink_on: Option<HICON>,
    blink_off: Option<HICON>,
    blink_timer: bool,
    device_mode: bool,
    device_slots: Vec<DeviceSlot>,
    device_uids: HashMap<String, u32>,
    next_device_uid: u32,
    hovered_uid: Option<u32>,
}

impl Tray {
    fn nid(&self, uid: u32) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window.hwnd,
            uID: uid,
            ..Default::default()
        }
    }

    fn base_nid(&self) -> NOTIFYICONDATAW {
        self.nid(ICON_ID)
    }

    fn shell_add(
        &self,
        uid: u32,
        icon: HICON,
        tooltip: &str,
        hidden: bool,
    ) -> bool {
        let mut nid = self.nid(uid);
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        if hidden {
            nid.uFlags |= NIF_STATE;
            nid.dwState = NIS_HIDDEN;
            nid.dwStateMask = NIS_HIDDEN;
        }
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = icon;
        nid.szTip = tip_units(tooltip);
        // SAFETY: `nid` is fully initialized and only read by the shell.
        unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool()
    }

    fn shell_modify(
        &self,
        uid: u32,
        flags: NOTIFY_ICON_DATA_FLAGS,
        icon: HICON,
        tooltip: &str,
    ) -> bool {
        self.shell_modify_state(uid, flags, icon, tooltip, None)
    }

    /// `hidden: Some(true)` sets `NIS_HIDDEN`, `Some(false)` clears it while
    /// keeping the same shell slot/uID.
    fn shell_modify_state(
        &self,
        uid: u32,
        flags: NOTIFY_ICON_DATA_FLAGS,
        icon: HICON,
        tooltip: &str,
        hidden: Option<bool>,
    ) -> bool {
        let mut nid = self.nid(uid);
        nid.uFlags = flags;
        if let Some(hidden) = hidden {
            nid.uFlags |= NIF_STATE;
            nid.dwState = if hidden { NIS_HIDDEN } else { NIS_VISIBLE };
            nid.dwStateMask = NIS_HIDDEN;
        }
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = icon;
        nid.szTip = tip_units(tooltip);
        // SAFETY: `nid` is fully initialized and only read by the shell.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool()
    }

    fn shell_set_version(&self, uid: u32) -> bool {
        let mut nid = self.nid(uid);
        nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        // SAFETY: `nid` is fully initialized; NIM_SETVERSION only reads it.
        unsafe { Shell_NotifyIconW(NIM_SETVERSION, &nid) }.as_bool()
    }

    fn shell_delete(&self, uid: u32) -> bool {
        let nid = self.nid(uid);
        // SAFETY: `nid` is fully initialized and only read by the shell.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) }.as_bool()
    }

    fn shell_rect(&self, uid: u32) -> Option<(i32, i32, i32, i32)> {
        let identifier = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.window.hwnd,
            uID: uid,
            guidItem: GUID::default(),
        };
        // SAFETY: `identifier` is fully initialized; the API writes one RECT.
        let rect = unsafe { Shell_NotifyIconGetRect(&identifier) }.ok()?;
        Some((rect.left, rect.top, rect.right, rect.bottom))
    }

    /// `NIM_ADD` + v4 version + standard tooltip. Safe to call again after
    /// `TaskbarCreated`; hidden icons do not re-add.
    fn readd(&mut self) -> bool {
        if !self.visible {
            self.added = false;
            for slot in &mut self.device_slots {
                slot.added = false;
            }
            return false;
        }
        if self.device_mode {
            let mut ok = true;
            for index in 0..self.device_slots.len() {
                let uid = self.device_slots[index].uid;
                let icon = self.device_slots[index].icon;
                let tooltip = self.device_slots[index].tooltip.clone();
                let visible = self.device_slots[index].visible;
                let added = self.shell_add(uid, icon, &tooltip, !visible);
                self.device_slots[index].added = added;
                if added {
                    let _ = self.shell_set_version(uid);
                    if visible {
                        let _ = self.shell_modify(
                            uid,
                            NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                            icon,
                            &tooltip,
                        );
                    }
                } else {
                    ok = false;
                }
            }
            return ok;
        }
        let added = self.add_icon();
        self.added = added;
        if added {
            let _ = self.set_version();
            let _ = self.show_standard_tooltip();
        }
        added
    }

    fn set_visible(&mut self, visible: bool) -> bool {
        if self.visible == visible {
            if !visible {
                return true;
            }
            if self.device_mode {
                return if self.device_slots.iter().any(|slot| !slot.added) {
                    self.readd()
                } else {
                    true
                };
            }
            return if !self.added { self.readd() } else { true };
        }
        self.visible = visible;
        if visible {
            self.readd()
        } else {
            self.clear_blink();
            if self.device_mode {
                for index in 0..self.device_slots.len() {
                    if self.device_slots[index].added {
                        let uid = self.device_slots[index].uid;
                        let _ = self.shell_delete(uid);
                        self.device_slots[index].added = false;
                    }
                }
            } else if self.added {
                let _ = self.delete_icon();
                self.added = false;
            }
            true
        }
    }

    fn add_icon(&mut self) -> bool {
        let mut nid = self.base_nid();
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = self.current_icon();
        nid.szTip = tip_units(&self.tooltip);
        // SAFETY: `nid` is fully initialized and only read by the shell.
        unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool()
    }

    fn set_version(&self) -> bool {
        self.shell_set_version(ICON_ID)
    }

    fn show_standard_tooltip(&self) -> bool {
        self.modify(NIF_ICON | NIF_TIP | NIF_SHOWTIP)
    }

    fn modify_icon(&mut self, hicon: HICON) -> bool {
        self.modify_with_icon(NIF_ICON, hicon)
    }

    fn modify(&self, flags: NOTIFY_ICON_DATA_FLAGS) -> bool {
        self.modify_with_icon(flags, self.current_icon())
    }

    fn modify_with_icon(&self, flags: NOTIFY_ICON_DATA_FLAGS, hicon: HICON) -> bool {
        let mut nid = self.base_nid();
        nid.uFlags = flags;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = hicon;
        nid.szTip = tip_units(&self.tooltip);
        // SAFETY: `nid` is fully initialized and only read by the shell.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool()
    }

    fn delete_icon(&self) -> bool {
        self.shell_delete(ICON_ID)
    }

    /// Synchronizes the per-device tray slots. Unchanged keys/visible flags
    /// skip shell calls; hidden slots stay registered with `NIS_HIDDEN`.
    fn set_icons(&mut self, payloads: &[TrayIconPayload]) -> bool {
        let was_blinking = self.blink_timer;
        if was_blinking {
            self.clear_blink();
        }
        if !self.device_mode {
            if self.added {
                let _ = self.delete_icon();
                self.added = false;
            }
            self.device_mode = true;
        }

        let mut ok = true;
        let mut index = 0;
        while index < self.device_slots.len() {
            if payloads.iter().any(|payload| payload.key == self.device_slots[index].key) {
                index += 1;
                continue;
            }
            let mut slot = self.device_slots.remove(index);
            if slot.added {
                let _ = self.shell_delete(slot.uid);
            }
            destroy_slot_icons(&mut slot);
        }

        for payload in payloads {
            let uid = if let Some(&uid) = self.device_uids.get(&payload.key) {
                uid
            } else {
                let uid = self.next_device_uid;
                self.next_device_uid = self.next_device_uid.saturating_add(1);
                self.device_uids.insert(payload.key.clone(), uid);
                uid
            };
            let existing = self
                .device_slots
                .iter()
                .position(|slot| slot.key == payload.key);
            if let Some(index) = existing {
                let changed_rgba = self.device_slots[index].rgba != payload.rgba;
                let changed_tip = self.device_slots[index].tooltip != payload.tooltip;
                let changed_alert = self.device_slots[index].alert != payload.alert;
                let changed_vis = self.device_slots[index].visible != payload.visible;
                let slot_added = self.device_slots[index].added;
                if changed_alert {
                    self.device_slots[index].alert = payload.alert;
                }
                if !changed_rgba && !changed_tip && !changed_vis && !was_blinking {
                    continue;
                }
                let next_icon = if changed_rgba {
                    let Some(next) = make_hicon(&payload.rgba) else {
                        ok = false;
                        continue;
                    };
                    Some(next)
                } else {
                    None
                };
                let icon = next_icon.unwrap_or(self.device_slots[index].icon);
                let visible = payload.visible;
                let applied = if !slot_added {
                    let added = self.shell_add(uid, icon, &payload.tooltip, !visible);
                    if added {
                        let _ = self.shell_set_version(uid);
                        if visible {
                            let _ = self.shell_modify(
                                uid,
                                NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                                icon,
                                &payload.tooltip,
                            );
                        }
                    }
                    added
                } else if visible {
                    self.shell_modify_state(
                        uid,
                        NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP,
                        icon,
                        &payload.tooltip,
                        Some(false),
                    )
                } else {
                    self.shell_modify_state(
                        uid,
                        NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                        icon,
                        &payload.tooltip,
                        Some(true),
                    )
                };
                if !applied {
                    if let Some(next) = next_icon {
                        // SAFETY: `next` was created above and never exposed.
                        unsafe {
                            let _ = DestroyIcon(next);
                        }
                    }
                    ok = false;
                    continue;
                }
                if !slot_added {
                    self.device_slots[index].added = true;
                }
                self.device_slots[index].rgba = payload.rgba.clone();
                self.device_slots[index].tooltip = payload.tooltip.clone();
                self.device_slots[index].visible = visible;
                if let Some(next) = next_icon {
                    let previous = self.device_slots[index].icon;
                    self.device_slots[index].icon = next;
                    // SAFETY: previous is no longer referenced by the shell.
                    unsafe {
                        let _ = DestroyIcon(previous);
                    }
                }
            } else {
                let Some(icon) = make_hicon(&payload.rgba) else {
                    ok = false;
                    continue;
                };
                let added = self.shell_add(uid, icon, &payload.tooltip, !payload.visible);
                if added {
                    let _ = self.shell_set_version(uid);
                    if payload.visible {
                        let _ = self.shell_modify(
                            uid,
                            NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                            icon,
                            &payload.tooltip,
                        );
                    }
                } else {
                    // SAFETY: `icon` was never accepted by the shell.
                    unsafe {
                        let _ = DestroyIcon(icon);
                    }
                    ok = false;
                    continue;
                }
                self.device_slots.push(DeviceSlot {
                    key: payload.key.clone(),
                    uid,
                    icon,
                    rgba: payload.rgba.clone(),
                    tooltip: payload.tooltip.clone(),
                    visible: payload.visible,
                    added,
                    alert: payload.alert,
                    blink_on: None,
                    blink_off: None,
                });
            }
        }
        ok
    }

    fn clear_device_slots(&mut self) {
        self.clear_blink();
        self.hovered_uid = None;
        while let Some(mut slot) = self.device_slots.pop() {
            if slot.added {
                let _ = self.shell_delete(slot.uid);
            }
            destroy_slot_icons(&mut slot);
        }
    }

    fn set_tooltip(&mut self, text: &str) -> bool {
        self.tooltip = text.to_owned();
        if !self.added {
            return true;
        }
        self.modify(NIF_ICON | NIF_TIP | NIF_SHOWTIP)
    }

    fn set_icon(&mut self, rgba: &[u8]) -> bool {
        let Some(next) = make_hicon(rgba) else {
            return false;
        };
        if self.device_mode {
            self.clear_device_slots();
            self.device_mode = false;
            self.added = false;
            let previous = self.icon;
            self.icon = next;
            // SAFETY: `previous` is no longer referenced.
            unsafe {
                let _ = DestroyIcon(previous);
            }
            return if self.visible { self.readd() } else { true };
        }
        let previous = self.icon;
        if self.blink_timer || !self.added {
            // 闪烁中或图标隐藏/未挂上：只替换存图标，显示时再 `NIM_ADD`/切回。
            self.icon = next;
            // SAFETY: `previous` was created by `make_hicon` on this thread and
            // is no longer referenced anywhere.
            unsafe {
                let _ = DestroyIcon(previous);
            }
            return true;
        }
        if !self.modify_icon(next) {
            // SAFETY: the shell rejected/wouldn't take `next`; it was never exposed.
            unsafe {
                let _ = DestroyIcon(next);
            }
            return false;
        }
        self.icon = next;
        // SAFETY: `previous` is no longer referenced by the shell after the
        // successful replacement above.
        unsafe {
            let _ = DestroyIcon(previous);
        }
        true
    }

    fn start_blink(&mut self, seconds: u32, style: IconStyle) -> bool {
        if seconds == 0 || !self.visible || blink_frames(seconds) == 0 {
            return false;
        }
        if self.device_mode {
            return self.start_device_blink(seconds);
        }
        self.clear_blink();
        let Some(on) = make_hicon(&tray_icon::render_alert_on(style)) else {
            return false;
        };
        let Some(off) = make_hicon(&tray_icon::render_alert_off(style)) else {
            // SAFETY: `on` was created above and is not referenced anywhere yet.
            unsafe {
                let _ = DestroyIcon(on);
            }
            return false;
        };
        self.blink_on = Some(on);
        self.blink_off = Some(off);
        self.blink_left = blink_frames(seconds);
        self.blink_tick = 0;
        self.blink_timer = true;

        // SAFETY: the timer id is scoped to our live hidden window and WM_TIMER
        // is handled on this thread.
        let timer = unsafe {
            SetTimer(
                Some(self.window.hwnd),
                BLINK_TIMER_ID,
                BLINK_INTERVAL_MS,
                None,
            )
        };
        if timer == 0 {
            self.clear_blink();
            let _ = self.modify_icon(self.icon);
            return false;
        }
        if !self.modify_icon(on) {
            self.clear_blink();
            let _ = self.modify_icon(self.icon);
            return false;
        }
        true
    }

    /// Per-device blink: every low-battery (`alert`) visible slot flashes red
    /// while other slots keep their normal frames.
    fn start_device_blink(&mut self, seconds: u32) -> bool {
        if seconds == 0 || !self.visible || blink_frames(seconds) == 0 {
            return false;
        }
        self.clear_blink();
        let targets: Vec<usize> = self
            .device_slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.alert && slot.visible && slot.added)
            .map(|(index, _)| index)
            .collect();
        if targets.is_empty() {
            return false;
        }
        for &index in &targets {
            let Some(on) = make_hicon(&tint_color(&self.device_slots[index].rgba, tray_icon::RED))
            else {
                self.clear_blink();
                return false;
            };
            let Some(off) = make_hicon(&tray_icon::blank()) else {
                // SAFETY: `on` was created above and not exposed.
                unsafe {
                    let _ = DestroyIcon(on);
                }
                self.clear_blink();
                return false;
            };
            self.device_slots[index].blink_on = Some(on);
            self.device_slots[index].blink_off = Some(off);
        }
        // SAFETY: the timer id is scoped to our live hidden window and WM_TIMER
        // is handled on this thread.
        let timer = unsafe {
            SetTimer(
                Some(self.window.hwnd),
                BLINK_TIMER_ID,
                BLINK_INTERVAL_MS,
                None,
            )
        };
        if timer == 0 {
            self.clear_blink();
            return false;
        }
        self.blink_left = blink_frames(seconds);
        self.blink_tick = 0;
        self.blink_timer = true;
        for &index in &targets {
            let Some(on) = self.device_slots[index].blink_on else {
                continue;
            };
            let uid = self.device_slots[index].uid;
            let tooltip = self.device_slots[index].tooltip.clone();
            if !self.shell_modify(uid, NIF_ICON | NIF_TIP | NIF_SHOWTIP, on, &tooltip) {
                self.finish_blink();
                return false;
            }
        }
        true
    }

    fn blink_tick(&mut self) {
        if !self.blink_timer {
            return;
        }
        self.blink_tick = self.blink_tick.wrapping_add(1);
        self.blink_left = self.blink_left.saturating_sub(1);
        if self.blink_left == 0 {
            self.finish_blink();
            return;
        }
        let frame = BlinkFrame::for_tick(self.blink_tick);
        if self.device_mode {
            for index in 0..self.device_slots.len() {
                if !self.device_slots[index].visible || !self.device_slots[index].added {
                    continue;
                }
                let hicon = match frame {
                    BlinkFrame::AlertOn => self.device_slots[index].blink_on,
                    BlinkFrame::AlertOff => self.device_slots[index].blink_off,
                };
                if let Some(hicon) = hicon {
                    let uid = self.device_slots[index].uid;
                    let tooltip = self.device_slots[index].tooltip.clone();
                    let _ = self.shell_modify(uid, NIF_ICON | NIF_TIP | NIF_SHOWTIP, hicon, &tooltip);
                }
            }
            return;
        }
        let hicon = match frame {
            BlinkFrame::AlertOn => self.blink_on,
            BlinkFrame::AlertOff => self.blink_off,
        };
        if let Some(hicon) = hicon {
            let _ = self.modify_icon(hicon);
        }
    }

    fn finish_blink(&mut self) {
        self.clear_blink();
        if self.device_mode {
            for index in 0..self.device_slots.len() {
                if !self.device_slots[index].visible || !self.device_slots[index].added {
                    continue;
                }
                let uid = self.device_slots[index].uid;
                let icon = self.device_slots[index].icon;
                let tooltip = self.device_slots[index].tooltip.clone();
                let _ = self.shell_modify(uid, NIF_ICON | NIF_TIP | NIF_SHOWTIP, icon, &tooltip);
            }
            return;
        }
        let icon = self.icon;
        let _ = self.modify_icon(icon);
    }

    /// 订阅 HID、蓝牙与音频接口的插拔通知；蓝牙耳机连上/断开也会触发即时刷新。
    fn register_device_notify(&mut self) {
        let interfaces = [
            GUID_DEVINTERFACE_HID,
            // GUID_DEVINTERFACE_BLUETOOTH
            GUID::from_u128(0x0850302A_B344_4FDA_9BE9_90576B8D46F0),
            // GUID_DEVINTERFACE_AUDIO_RENDER
            GUID::from_u128(0xE6327CAD_DCEC_4949_AE8A_991E976A79D2),
            // GUID_DEVINTERFACE_AUDIO_CAPTURE
            GUID::from_u128(0x2EEF81BE_33FA_4800_9670_1CD474972C3F),
            // GUID_DEVINTERFACE_USB_DEVICE：任意 USB 插拔（有线设备/接收器）都触发刷新
            GUID::from_u128(0xA5DCBF10_6530_11D2_901F_00C04FB951ED),
        ];
        for classguid in interfaces {
            let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
                dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
                dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
                dbcc_classguid: classguid,
                ..Default::default()
            };
            // SAFETY: `filter` outlives the call; the window belongs to this thread.
            if let Ok(notify) = unsafe {
                RegisterDeviceNotificationW(
                    HANDLE(self.window.hwnd.0),
                    (&raw const filter).cast(),
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                )
            } {
                self.device_notify.push(notify);
            }
        }
    }

    fn clear_blink(&mut self) {
        if self.blink_timer {
            // SAFETY: the timer id was armed on this window above.
            unsafe {
                let _ = KillTimer(Some(self.window.hwnd), BLINK_TIMER_ID);
            }
            self.blink_timer = false;
        }
        self.blink_left = 0;
        self.blink_tick = 0;
        destroy_hicon(&mut self.blink_on);
        destroy_hicon(&mut self.blink_off);
        for slot in &mut self.device_slots {
            destroy_hicon(&mut slot.blink_on);
            destroy_hicon(&mut slot.blink_off);
        }
    }

    /// Icon to display right now (blink frame or the stored icon).
    fn current_icon(&self) -> HICON {
        if self.blink_timer {
            let frame = BlinkFrame::for_tick(self.blink_tick);
            let frame_icon = match frame {
                BlinkFrame::AlertOn => self.blink_on,
                BlinkFrame::AlertOff => self.blink_off,
            };
            if let Some(hicon) = frame_icon {
                return hicon;
            }
        }
        self.icon
    }

    fn icon_rect(&self) -> Option<(i32, i32, i32, i32)> {
        if !self.visible {
            return None;
        }
        if self.device_mode {
            let cursor = crate::winutil::cursor_pos();
            let mut fallback = None;
            for slot in &self.device_slots {
                if !slot.added || !slot.visible {
                    continue;
                }
                if let Some(rect) = self.shell_rect(slot.uid) {
                    if let Some((x, y)) = cursor
                        && x >= rect.0
                        && x < rect.2
                        && y >= rect.1
                        && y < rect.3
                    {
                        return Some(rect);
                    }
                    if self.hovered_uid == Some(slot.uid) {
                        fallback = Some(rect);
                    } else if fallback.is_none() {
                        fallback = Some(rect);
                    }
                }
            }
            return fallback;
        }
        if !self.added {
            return None;
        }
        self.shell_rect(ICON_ID)
    }

    /// Deletes the shell icon before the window is destroyed.
    fn shutdown_icon(&mut self) {
        self.clear_blink();
        if self.device_mode {
            for index in 0..self.device_slots.len() {
                if self.device_slots[index].added {
                    let uid = self.device_slots[index].uid;
                    let _ = self.shell_delete(uid);
                    self.device_slots[index].added = false;
                }
            }
        } else if self.added {
            let _ = self.delete_icon();
            self.added = false;
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        for notify in self.device_notify.drain(..) {
            // SAFETY: handle from RegisterDeviceNotificationW on this thread.
            let _ = unsafe { UnregisterDeviceNotification(notify) };
        }
        self.clear_blink();
        if self.device_mode {
            for index in 0..self.device_slots.len() {
                if self.device_slots[index].added {
                    let uid = self.device_slots[index].uid;
                    let _ = self.shell_delete(uid);
                    self.device_slots[index].added = false;
                }
                destroy_slot_icons(&mut self.device_slots[index]);
            }
        } else if self.added {
            let _ = self.delete_icon();
            self.added = false;
        }
        // SAFETY: the main HICON was created by `make_hicon` on this thread and
        // is owned here; `window` is destroyed by its own drop afterwards.
        unsafe {
            let _ = DestroyIcon(self.icon);
        }
    }
}

fn destroy_slot_icons(slot: &mut DeviceSlot) {
    destroy_hicon(&mut slot.blink_on);
    destroy_hicon(&mut slot.blink_off);
    // SAFETY: slot.icon was created by `make_hicon` on the tray thread.
    unsafe {
        let _ = DestroyIcon(slot.icon);
    }
}

fn tray_thread(
    options: TrayOptions,
    commands: Receiver<TrayCommand>,
    events: Sender<TrayEvent>,
    ready: Sender<Result<isize, TrayError>>,
) {
    let state = match build_state(options, commands, events) {
        Ok(state) => state,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let hwnd = state.tray.window.hwnd;
    TRAY.with(|slot| *slot.borrow_mut() = Some(state));
    let _ = ready.send(Ok(hwnd.0 as isize));

    message_loop();

    // Drop outside the thread-local borrow: the window is already gone and the
    // HICONs are destroyed here.
    let taken = TRAY.with(|slot| slot.borrow_mut().take());
    drop(taken);
}

fn build_state(
    options: TrayOptions,
    commands: Receiver<TrayCommand>,
    events: Sender<TrayEvent>,
) -> Result<TrayState, TrayError> {
    let class = unique_class("VXE.Tray.");
    let window = HiddenWindow::create(&class, "VXE tray icon", Some(window_proc))
        .map_err(TrayError::Window)?;

    let taskbar_name = wide("TaskbarCreated");
    // SAFETY: the string is NUL-terminated and only read by the call.
    let taskbar_created = unsafe { RegisterWindowMessageW(PCWSTR(taskbar_name.as_ptr())) };
    if taskbar_created == 0 {
        return Err(TrayError::Window(format!(
            "RegisterWindowMessageW(TaskbarCreated): {}",
            windows::core::Error::from_thread()
        )));
    }
    // UIPI: allow the explorer broadcast through when we run elevated. A
    // failure is not fatal — the icon still works, only the re-add after an
    // explorer restart would be missed.
    // SAFETY: the window is live; a null CHANGEFILTERSTRUCT is optional.
    let _ =
        unsafe { ChangeWindowMessageFilterEx(window.hwnd, taskbar_created, MSGFLT_ALLOW, None) };

    let Some(icon) = make_hicon(&options.icon_rgba) else {
        return Err(TrayError::IconSize {
            len: options.icon_rgba.len(),
        });
    };

    let mut tray = Tray {
        window,
        device_notify: Vec::new(),
        taskbar_created,
        icon,
        tooltip: options.tooltip,
        added: false,
        visible: true,
        blink_left: 0,
        blink_tick: 0,
        blink_on: None,
        blink_off: None,
        blink_timer: false,
        device_mode: false,
        device_slots: Vec::new(),
        device_uids: HashMap::new(),
        next_device_uid: DEVICE_UID_BASE,
        hovered_uid: None,
    };
    let _ = tray.readd();
    tray.register_device_notify();
    if options.blink_seconds > 0 {
        // Startup blink has no style in the options; bolt frames are the old
        // app default. Runtime blinks use `blink_with_style`.
        let _ = tray.start_blink(options.blink_seconds, IconStyle::Bolt);
    }

    Ok(TrayState {
        tray,
        commands,
        events,
    })
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE => {
            TRAY.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.tray.shutdown_icon();
                    state.tray.window.mark_destroyed();
                }
            });
            // SAFETY: `hwnd` belongs to this window procedure and stays valid
            // until DestroyWindow returns.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: WM_DESTROY is always dispatched on the owning thread.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let raw = lparam.0 as u32;
            let code = raw & 0xFFFF;
            // NOTIFYICON_VERSION_4 carries the icon uID in lParam's high word.
            let uid = (raw >> 16) & 0xFFFF;
            if let Some(event) = classify_notify(code) {
                TRAY.with(|slot| {
                    if let Some(state) = slot.borrow_mut().as_mut() {
                        match event {
                            TrayEvent::HoverEnter => state.tray.hovered_uid = Some(uid),
                            TrayEvent::HoverLeave => {
                                if state.tray.hovered_uid == Some(uid) {
                                    state.tray.hovered_uid = None;
                                }
                            }
                            _ => {}
                        }
                        let _ = state.events.send(event);
                    }
                });
            }
            LRESULT(0)
        }
        WM_APP_WAKE => {
            let keep_running = TRAY.with(|slot| {
                slot.borrow_mut()
                    .as_mut()
                    .map(|state| state.drain_commands())
                    .unwrap_or(false)
            });
            if !keep_running {
                // SAFETY: posted to our own live window; WM_CLOSE performs the
                // icon delete + DestroyWindow + PostQuitMessage sequence.
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_DEVICECHANGE => {
            let kind = wparam.0 as u32;
            if (kind == DBT_DEVICEARRIVAL || kind == DBT_DEVICEREMOVECOMPLETE) && lparam.0 != 0 {
                // SAFETY: lparam is a DEV_BROADCAST_HDR* owned by the system for
                // the duration of this message; we only read its device type.
                let device_type =
                    unsafe { (*(lparam.0 as *const DEV_BROADCAST_HDR)).dbch_devicetype };
                if device_type == DBT_DEVTYP_DEVICEINTERFACE {
                    TRAY.with(|slot| {
                        if let Some(state) = slot.borrow().as_ref() {
                            let _ = state.events.send(TrayEvent::DeviceChanged);
                        }
                    });
                }
            }
            // SAFETY: default handling for messages the tray pipeline does not consume.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TIMER if wparam.0 == BLINK_TIMER_ID => {
            TRAY.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.tray.blink_tick();
                }
            });
            LRESULT(0)
        }
        _ => {
            let handled = TRAY.with(|slot| -> Option<LRESULT> {
                let mut slot = slot.borrow_mut();
                let state = slot.as_mut()?;
                if msg == state.tray.taskbar_created {
                    // Explorer restarted: the shell-side icon is gone, re-add
                    // icon + tooltip + v4 version (S7 procedure).
                    let _ = state.tray.readd();
                    return Some(LRESULT(0));
                }
                None
            });
            handled.unwrap_or_else(|| {
                // SAFETY: default handling for messages the tray pipeline does not consume.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            })
        }
    }
}

fn wake(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    // SAFETY: PostMessageW is thread-safe; a dead HWND only makes it fail.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut c_void)),
            WM_APP_WAKE,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

fn destroy_hicon(icon: &mut Option<HICON>) {
    if let Some(icon) = icon.take() {
        // SAFETY: the HICON was created by `make_hicon` and is owned here.
        unsafe {
            let _ = DestroyIcon(icon);
        }
    }
}

/// Builds a `NIF_TIP` buffer: UTF-16, NUL-terminated, at most 127 units so the
/// terminator always fits. Characters are never split across the limit.
fn tip_units(text: &str) -> [u16; TIP_UNITS] {
    let mut tip = [0u16; TIP_UNITS];
    let mut index = 0;
    let mut buffer = [0u16; 2];
    for character in text.chars() {
        let encoded = character.encode_utf16(&mut buffer);
        if index + encoded.len() > TIP_UNITS - 1 {
            break;
        }
        tip[index..index + encoded.len()].copy_from_slice(encoded);
        index += encoded.len();
    }
    tip
}

/// Replaces every pixel's RGB with `color`, keeping its alpha (blink frame).
fn tint_color(rgba: &[u8], color: [u8; 3]) -> Vec<u8> {
    let mut tinted = rgba.to_vec();
    for pixel in tinted.as_chunks_mut::<4>().0 {
        pixel[0] = color[0];
        pixel[1] = color[1];
        pixel[2] = color[2];
    }
    tinted
}

/// Straight-alpha RGBA → BGRA. Alpha and colour are copied verbatim: no
/// premultiplication, no alpha inversion (S7 finding).
fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = Vec::with_capacity(rgba.len());
    for pixel in rgba.as_chunks::<4>().0 {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    bgra
}

/// Creates a 64×64 32-bpp alpha icon. The AND mask is all zero because
/// transparency comes from the DIB alpha channel.
fn make_hicon(rgba: &[u8]) -> Option<HICON> {
    if !icon_len_ok(rgba.len()) {
        return None;
    }
    make_square_alpha_icon(rgba, ICON_SIDE)
}

pub(crate) fn make_square_alpha_icon(rgba: &[u8], side: u32) -> Option<HICON> {
    if !(1..=512).contains(&side) || rgba.len() != (side * side * 4) as usize {
        return None;
    }
    let bgra = rgba_to_bgra(rgba);

    let header = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: side as i32,
        bV5Height: -(side as i32), // top-down, same row order as the buffer
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: the header is a valid BITMAPV5HEADER (BITMAPINFO-compatible); the
    // returned DIB holds ICON_SIDE^2 * 4 writable bytes.
    let color = unsafe {
        CreateDIBSection(
            None,
            &header as *const BITMAPV5HEADER as *const BITMAPINFO,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )
    }
    .ok()?;
    if bits.is_null() {
        // SAFETY: `color` is an owned HBITMAP not attached anywhere.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(color.0));
        }
        return None;
    }
    // SAFETY: the DIB allocated exactly ICON_BYTES and `bgra` is that long.
    unsafe {
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len());
    }

    // CreateBitmap requires WORD-aligned monochrome rows.
    let mask_stride = side.div_ceil(16) * 2;
    let mask_bits = vec![0u8; (mask_stride * side) as usize];
    // SAFETY: dimensions are positive; CreateBitmap copies the bits into
    // GDI-owned storage before `mask_bits` is dropped.
    let mask = unsafe {
        CreateBitmap(
            side as i32,
            side as i32,
            1,
            1,
            Some(mask_bits.as_ptr().cast::<c_void>()),
        )
    };
    if mask.is_invalid() {
        // SAFETY: `color` is owned and not attached to a DC.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(color.0));
        }
        return None;
    }

    let info = ICONINFO {
        fIcon: windows::core::BOOL(1),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    // SAFETY: `info` holds valid, unselected bitmaps of identical dimensions.
    let hicon = unsafe { CreateIconIndirect(&info) }.ok();
    // CreateIconIndirect copies both bitmaps, so the originals can go now.
    // SAFETY: both bitmaps are owned here and no longer needed.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
    }
    hicon
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_size_must_be_one_64_square_rgba_frame() {
        assert!(icon_len_ok(ICON_BYTES));
        assert_eq!(ICON_BYTES, 64 * 64 * 4);
        assert!(!icon_len_ok(0));
        assert!(!icon_len_ok(ICON_BYTES - 1));
        assert!(!icon_len_ok(ICON_BYTES + 4));
        assert!(!icon_len_ok(64 * 64 * 3));
    }

    #[test]
    fn core_blank_frame_stays_alpha_one_after_bgra_swap() {
        // The blink "off" frame for the bolt style is the core blank frame: black
        // with alpha=1, because GDI paints an all-zero alpha DIB as a black square.
        let rgba = tray_icon::render_alert_off(IconStyle::Bolt);
        assert_eq!(rgba.len(), ICON_BYTES);
        assert!(
            rgba.as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [0, 0, 0, 1]),
            "core blank frame must be black with alpha=1"
        );
        let bgra = rgba_to_bgra(&rgba);
        assert!(
            bgra.as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [0, 0, 0, 1]),
            "BGRA conversion must not premultiply or blank the alpha"
        );
    }

    #[test]
    fn bgra_swap_keeps_straight_alpha_for_semi_transparent_pixels() {
        let rgba = [0x3C, 0xE2, 0x8A, 140];
        assert_eq!(rgba_to_bgra(&rgba), vec![0x8A, 0xE2, 0x3C, 140]);
        assert_eq!(rgba_to_bgra(&rgba)[3], 140, "alpha must not be scaled");
    }

    #[test]
    fn blink_frame_selection_alternates_from_on() {
        assert_eq!(BlinkFrame::for_tick(0), BlinkFrame::AlertOn);
        assert_eq!(BlinkFrame::for_tick(1), BlinkFrame::AlertOff);
        assert_eq!(BlinkFrame::for_tick(2), BlinkFrame::AlertOn);
        assert_eq!(BlinkFrame::for_tick(3), BlinkFrame::AlertOff);
        assert_eq!(BlinkFrame::for_tick(10), BlinkFrame::AlertOn);
    }

    #[test]
    fn blink_frames_are_two_per_second_and_clamped() {
        assert_eq!(blink_frames(0), 0);
        assert_eq!(blink_frames(1), 2);
        assert_eq!(blink_frames(3), 6);
        assert_eq!(blink_frames(MAX_BLINK_SECONDS), MAX_BLINK_SECONDS * 2);
        assert_eq!(blink_frames(u32::MAX), MAX_BLINK_SECONDS * 2);
    }

    #[test]
    fn tooltip_truncates_to_127_units_with_nul() {
        let long = "x".repeat(200);
        let tip = tip_units(&long);
        assert_eq!(tip.len(), TIP_UNITS);
        assert_eq!(tip[TIP_UNITS - 1], 0, "last unit is the NUL terminator");
        assert_eq!(tip.iter().filter(|unit| **unit == 0).count(), 1);
        assert_eq!(&tip[..3], &[b'x' as u16; 3]);
        assert_eq!(tip[127], 0);
    }

    #[test]
    fn tooltip_never_splits_a_utf16_surrogate_pair() {
        // '😀' is a surrogate pair (2 units). 64 emoji = 128 units, so only 63
        // fit in 127 units and the last slot stays the NUL terminator.
        let text: String = std::iter::repeat_n('😀', 64).collect();
        let tip = tip_units(&text);
        assert_eq!(tip[TIP_UNITS - 1], 0);
        assert_eq!(tip[126], 0, "a lone high surrogate would occupy unit 126");
        let units: Vec<u16> = tip[..126].to_vec();
        let decoded = String::from_utf16(&units).expect("whole surrogate pairs only");
        assert_eq!(decoded.chars().count(), 63);
    }

    #[test]
    fn tooltip_keeps_short_text_and_terminates() {
        let tip = tip_units("VXE 电量 87%");
        let end = tip.iter().position(|unit| *unit == 0).unwrap();
        let decoded = String::from_utf16(&tip[..end]).unwrap();
        assert_eq!(decoded, "VXE 电量 87%");
    }

    #[test]
    fn chevron_rect_heuristic_matches_s7_finding() {
        // Win10 19045 overflow chevron: 24x40.
        assert!(rect_looks_like_chevron(24, 40));
        assert!(rect_looks_like_chevron(40, 24), "vertical taskbar");
        assert!(rect_looks_like_chevron(24, 48), "two-row taskbar");
        // Genuine icons are square-ish.
        assert!(!rect_looks_like_chevron(16, 16));
        assert!(!rect_looks_like_chevron(24, 24));
        assert!(!rect_looks_like_chevron(32, 32));
        assert!(!rect_looks_like_chevron(40, 40));
        assert!(!rect_looks_like_chevron(0, 40));
        assert!(!rect_looks_like_chevron(24, 0));
        assert!(!rect_looks_like_chevron(-24, 40));
        assert!(!rect_looks_like_chevron(16, 24), "small non-chevron");
    }

    #[test]
    fn version4_codes_map_to_left_and_right_only() {
        assert_eq!(classify_notify(NIN_SELECT), Some(TrayEvent::LeftClick));
        assert_eq!(classify_notify(NIN_KEYSELECT), Some(TrayEvent::LeftClick));
        assert_eq!(classify_notify(WM_CONTEXTMENU), Some(TrayEvent::RightClick));
        assert_eq!(classify_notify(NIN_POPUPOPEN), Some(TrayEvent::HoverEnter));
        assert_eq!(classify_notify(NIN_POPUPCLOSE), Some(TrayEvent::HoverLeave));
        // Legacy mouse messages v4 also delivers must not double-report.
        assert_eq!(classify_notify(0x0202), None); // WM_LBUTTONUP
        assert_eq!(classify_notify(0x0205), None); // WM_RBUTTONUP
        assert_eq!(classify_notify(0), None);
    }

    #[test]
    fn tray_errors_display_without_panicking() {
        let errors = [
            TrayError::Spawn("io".to_owned()),
            TrayError::Window("class".to_owned()),
            TrayError::IconSize { len: 3 },
            TrayError::StartupTimeout,
        ];
        for error in errors {
            let text = error.to_string();
            assert!(!text.is_empty(), "Display must not be empty");
            assert!(!format!("{error:?}").is_empty());
        }
    }
}
