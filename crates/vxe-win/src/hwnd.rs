//! Raw HWND shim for GPUI surfaces.
//!
//! gpui-pre has no public show/hide/move API and `WindowOptions` cannot express
//! no-activate/click-through, so the shell applies those Win32 styles here.
//! All calls must run on the GPUI foreground thread.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateRectRgn, InvalidateRect, ScreenToClient, SetWindowRgn};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetClientRect, GetWindowLongPtrW, GetWindowRect,
    HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, IsWindowVisible, IsZoomed, MINMAXINFO, SW_HIDE,
    SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WM_GETMINMAXINFO, WM_NCDESTROY, WM_NCHITTEST, WS_CAPTION, WS_EX_CLIENTEDGE, WS_EX_NOACTIVATE,
    WS_EX_STATICEDGE, WS_EX_TRANSPARENT, WS_MAXIMIZEBOX, WS_THICKFRAME, WindowFromPoint,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }
}

/// A borrowed top-level window handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface {
    hwnd: HWND,
}

#[derive(Clone, Copy)]
struct ResizeFrameRules {
    min_logical: (f32, f32),
    hit_inset: f32,
}

const RESIZE_SUBCLASS_ID: usize = 0x5658_4531;

thread_local! {
    static RESIZE_FRAMES: RefCell<HashMap<isize, ResizeFrameRules>> = RefCell::new(HashMap::new());
}

/// Hit code for the inner resize band of a resizable surface.
///
/// `(x, y)` is the pointer in physical client coordinates. The band extends
/// `inset` px inward from every client edge (and also covers the native frame
/// outside it) so the drag target includes the visible border instead of only
/// the thin frame on its outer side.
pub fn resize_hit_code(x: i32, y: i32, client_w: i32, client_h: i32, inset: i32) -> u32 {
    if client_w <= 0 || client_h <= 0 || inset <= 0 {
        return 0;
    }
    let left = x < inset;
    let right = x >= client_w - inset;
    let top = y < inset;
    let bottom = y >= client_h - inset;
    match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, ..) => HTLEFT,
        (_, true, ..) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => 0,
    }
}

fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    let raw = lparam.0;
    ((raw as i32 as i16) as i32, ((raw >> 16) as i32 as i16) as i32)
}

unsafe extern "system" fn resize_frame_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid: usize,
    _refdata: usize,
) -> LRESULT {
    if uid == RESIZE_SUBCLASS_ID {
        if msg == WM_NCDESTROY {
            RESIZE_FRAMES.with(|rules| rules.borrow_mut().remove(&(hwnd.0 as isize)));
        }
        if msg == WM_GETMINMAXINFO {
            // Let GPUI fill the struct, then replace its stale creation-time
            // minimum with the current one (scaled by the live DPI and the
            // actual frame inset).
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            let rules = RESIZE_FRAMES.with(|rules| rules.borrow().get(&(hwnd.0 as isize)).copied());
            if let Some(rules) = rules {
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
                let mut outer = RECT::default();
                let mut client = RECT::default();
                let (inset_w, inset_h) = if unsafe { GetWindowRect(hwnd, &mut outer) }.is_ok()
                    && unsafe { GetClientRect(hwnd, &mut client) }.is_ok()
                {
                    (
                        (outer.right - outer.left) - (client.right - client.left),
                        (outer.bottom - outer.top) - (client.bottom - client.top),
                    )
                } else {
                    (0, 0)
                };
                let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                info.ptMinTrackSize.x = (rules.min_logical.0 * scale).round() as i32 + inset_w;
                info.ptMinTrackSize.y = (rules.min_logical.1 * scale).round() as i32 + inset_h;
            }
            return result;
        }
        if msg == WM_NCHITTEST {
            let rules = RESIZE_FRAMES.with(|rules| rules.borrow().get(&(hwnd.0 as isize)).copied());
            if let Some(rules) = rules
                && !unsafe { IsZoomed(hwnd) }.as_bool()
            {
                let (x, y) = lparam_xy(lparam);
                let mut point = POINT { x, y };
                let mut client = RECT::default();
                let converted = unsafe { ScreenToClient(hwnd, &mut point).as_bool() };
                let has_client = unsafe { GetClientRect(hwnd, &mut client) }.is_ok();
                if converted && has_client {
                    let dpi = unsafe { GetDpiForWindow(hwnd) };
                    let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
                    let inset = (rules.hit_inset * scale).round().max(1.0) as i32;
                    let hit = resize_hit_code(
                        point.x,
                        point.y,
                        client.right - client.left,
                        client.bottom - client.top,
                        inset,
                    );
                    if hit != 0 {
                        return LRESULT(hit as isize);
                    }
                }
            }
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

impl Surface {
    pub fn from_raw(hwnd: isize) -> Self {
        Self {
            hwnd: HWND(hwnd as *mut core::ffi::c_void),
        }
    }

    pub fn raw(self) -> isize {
        self.hwnd.0 as isize
    }

    pub fn is_valid(self) -> bool {
        !self.hwnd.0.is_null()
    }

    pub fn is_visible(self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    pub fn is_minimized(self) -> bool {
        unsafe { IsIconic(self.hwnd).as_bool() }
    }

    pub fn dpi(self) -> u32 {
        unsafe { GetDpiForWindow(self.hwnd) }
    }

    pub fn scale_factor(self) -> f32 {
        let dpi = self.dpi();
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    pub fn ex_style(self) -> u32 {
        unsafe { GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32 }
    }

    pub fn set_no_activate(self, on: bool) {
        self.update_ex_style(WS_EX_NOACTIVATE.0, on);
    }

    pub fn set_click_through(self, on: bool) {
        self.update_ex_style(WS_EX_TRANSPARENT.0, on);
    }

    pub fn set_topmost(self, on: bool) {
        unsafe {
            let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
            let _ = SetWindowPos(
                self.hwnd,
                Some(after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn move_by(self, dx: i32, dy: i32) {
        if (dx, dy) == (0, 0) {
            return;
        }
        if let Some(rect) = self.outer_rect() {
            // SAFETY: The call uses a borrowed HWND and does not change its size or activation.
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    rect.left + dx,
                    rect.top + dy,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub fn show(self, activate: bool) {
        unsafe {
            if self.is_minimized() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            } else if activate {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            } else {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            if activate {
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
    }

    pub fn hide(self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn move_resize(self, x: i32, y: i32, width: i32, height: i32) {
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, x, y, width, height, SWP_NOACTIVATE);
        }
    }

    /// Move/resize with a guaranteed WM_SIZE round-trip.
    ///
    /// gpui-pre's Windows backend applies creation bounds through
    /// `SetWindowPlacement`; when the caller's raw `SetWindowPos` repeats the
    /// same size, Windows sends no `WM_SIZE` and GPUI can be left with the
    /// default 1536×1080 viewport (observed as right-anchored panel content
    /// clipped away). A 1 px jiggle forces both resize messages.
    pub fn sync_resize(self, x: i32, y: i32, width: i32, height: i32) {
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, x, y, width, height + 1, SWP_NOACTIVATE);
            let _ = SetWindowPos(self.hwnd, None, x, y, width, height, SWP_NOACTIVATE);
        }
    }

    /// Clip the window to an empty region.
    ///
    /// The window stays `WS_VISIBLE` so it keeps receiving paints and presenting
    /// frames, but nothing reaches the screen until [`Surface::clear_shape`].
    /// Used by the cold-start handshake: bake and build the first frame while
    /// the window already sits at its final position, then reveal it instantly.
    pub fn hide_shape(self) {
        unsafe {
            let region = CreateRectRgn(0, 0, 0, 0);
            if !region.is_invalid() && SetWindowRgn(self.hwnd, Some(region), false) == 0 {
                // SetWindowRgn only takes ownership of the region on success.
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(region.into());
            }
        }
    }

    /// Drop the clip region, revealing the already-presented frame.
    pub fn clear_shape(self) {
        unsafe {
            let _ = SetWindowRgn(self.hwnd, None, true);
        }
    }

    pub fn thumbnail_clip(self, [x, y, w, h]: [i32; 4]) {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::System::Com::CLSCTX_INPROC_SERVER;
        use windows::Win32::System::Com::CoCreateInstance;
        use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
        // SAFETY: GPUI initializes the UI thread's STA before surface creation.
        unsafe {
            let Ok(taskbar) =
                CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            else {
                return;
            };
            if taskbar.HrInit().is_ok() {
                let rect = RECT {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                };
                let _ = taskbar.SetThumbnailClip(self.hwnd, &rect);
            }
        }
    }

    /// Queue a paint. A shape-clipped window never receives the desktop's
    /// WM_PAINT, so the shell asks for the first frame explicitly.
    pub fn invalidate(self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Remove standard and extended non-client edge styles before measuring the client inset.
    /// Does not change the window shape, activation, or taskbar styles.
    pub fn remove_standard_frame(self) {
        self.strip_frame(true);
    }

    /// Like [`Self::remove_standard_frame`], but keeps `WS_THICKFRAME` so the
    /// window keeps a native resize border on its edges and corners.
    /// `WS_MAXIMIZEBOX` is removed so maximize/snap shortcuts stay off.
    pub fn remove_standard_frame_resizable(self) {
        self.strip_frame(false);
    }

    /// Install the custom resize hit band and the dynamic minimum-track handler
    /// on a resizable surface. `min_logical` is the minimum client size in
    /// logical px (96 DPI); `hit_inset` is how far inside the client edge the
    /// resize zone reaches (logical px).
    pub fn install_resize_frame(self, min_logical: (f32, f32), hit_inset: f32) {
        if !self.is_valid() {
            return;
        }
        let key = self.raw();
        let fresh = RESIZE_FRAMES.with(|rules| {
            rules
                .borrow_mut()
                .insert(
                    key,
                    ResizeFrameRules {
                        min_logical,
                        hit_inset,
                    },
                )
                .is_none()
        });
        if fresh {
            unsafe {
                let _ = SetWindowSubclass(self.hwnd, Some(resize_frame_proc), RESIZE_SUBCLASS_ID, 0);
            }
        }
    }

    /// Update the minimum client size enforced by `WM_GETMINMAXINFO` (e.g.
    /// after `ui_scale` changes). No-op without an installed resize frame.
    pub fn set_min_logical_size(self, min_logical: (f32, f32)) {
        let key = self.raw();
        RESIZE_FRAMES.with(|rules| {
            if let Some(entry) = rules.borrow_mut().get_mut(&key) {
                entry.min_logical = min_logical;
            }
        });
    }

    fn strip_frame(self, strip_resize: bool) {
        // SAFETY: The shell calls this with a live HWND on its owning thread;
        // SetWindowPos only recalculates the non-client frame.
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32;
            let ex_style = self.ex_style();
            let next_style = if strip_resize {
                strip_caption_style(style)
            } else {
                strip_caption_keep_resize(style)
            };
            let next_ex_style = strip_frame_styles(ex_style);
            if (style, ex_style) == (next_style, next_ex_style) {
                return;
            }
            if next_style != style {
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, next_style as isize);
            }
            if next_ex_style != ex_style {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next_ex_style as isize);
            }
            let _ = SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }

    /// Client area size in physical pixels.
    pub fn client_size(self) -> Option<(i32, i32)> {
        let mut rect = RECT::default();
        unsafe { GetClientRect(self.hwnd, &mut rect).ok()? };
        Some((rect.right - rect.left, rect.bottom - rect.top))
    }

    pub fn outer_rect(self) -> Option<PixelRect> {
        let mut rect = RECT::default();
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &mut rect).ok()?
        };
        Some(PixelRect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        })
    }

    /// Outer-frame minus client-area size (the invisible non-client inset).
    pub fn frame_inset(self) -> Option<(i32, i32)> {
        let outer = self.outer_rect()?;
        let mut client = RECT::default();
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetClientRect(self.hwnd, &mut client).ok()?
        };
        Some((
            outer.width() - (client.right - client.left),
            outer.height() - (client.bottom - client.top),
        ))
    }

    fn update_ex_style(self, bits: u32, on: bool) {
        let current = self.ex_style();
        let next = if on { current | bits } else { current & !bits };
        if next != current {
            unsafe {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next as isize);
            }
        }
    }
}

/// 短暂顶层快照：把屏幕 `[x, y, w, h]` 此刻的画面原样盖在面板位置，
/// 遮住窗口移动/改尺寸那 1~2 帧空白（交换链重置），随后自行销毁。
/// 仅支持在当前 UI 线程创建/释放；150ms 定时兜底销毁。
pub struct SnapshotCover {
    hwnd: HWND,
}

impl SnapshotCover {
    pub fn capture_and_show([x, y, width, height]: [i32; 4]) -> Option<Self> {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{COLORREF, HINSTANCE, POINT, SIZE};
        use windows::Win32::Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
            GetDC, HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
        };
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, RegisterClassW, SetTimer, ShowWindow,
            UpdateLayeredWindow, ULW_ALPHA, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        };

        if width <= 0 || height <= 0 || width > 8192 || height > 8192 {
            return None;
        }
        unsafe extern "system" fn cover_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            if msg == WM_TIMER {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(
                    hwnd, msg, wparam, lparam,
                )
            }
        }

        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let hinstance = HINSTANCE(module.0);
            static CLASS_NAME: std::sync::OnceLock<Vec<u16>> = std::sync::OnceLock::new();
            let class_name = CLASS_NAME.get_or_init(|| {
                "VXE.SnapshotCover"
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect()
            });
            static REGISTERED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let registered = *REGISTERED.get_or_init(|| {
                let wndclass = WNDCLASSW {
                    lpfnWndProc: Some(cover_proc),
                    hInstance: hinstance,
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..std::mem::zeroed()
                };
                RegisterClassW(&wndclass) != 0
            });
            if !registered {
                return None;
            }

            let screen = GetDC(None);
            if screen.0.is_null() {
                return None;
            }
            let mem = CreateCompatibleDC(Some(screen));
            if mem.0.is_null() {
                ReleaseDC(None, screen);
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                bmiColors: [Default::default()],
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(bitmap) =
                CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(mem);
                ReleaseDC(None, screen);
                return None;
            };
            let old = SelectObject(mem, HGDIOBJ(bitmap.0));
            let copied = BitBlt(mem, 0, 0, width, height, Some(screen), x, y, SRCCOPY).is_ok();
            if copied && !bits.is_null() {
                let pixels = std::slice::from_raw_parts_mut(
                    bits as *mut u8,
                    (width as usize) * (height as usize) * 4,
                );
                for pixel in pixels.chunks_exact_mut(4) {
                    pixel[3] = 255;
                }
            }
            let hwnd = if copied {
                let title: Vec<u16> = vec![0];
                CreateWindowExW(
                    WS_EX_LAYERED
                        | WS_EX_TRANSPARENT
                        | WS_EX_NOACTIVATE
                        | WS_EX_TOOLWINDOW
                        | WS_EX_TOPMOST,
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WS_POPUP,
                    x,
                    y,
                    width,
                    height,
                    None,
                    None,
                    Some(hinstance),
                    None,
                )
                .ok()
            } else {
                None
            };
            let shown = hwnd.filter(|hwnd| {
                let dst = POINT { x, y };
                let size = SIZE { cx: width, cy: height };
                let src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let ok = UpdateLayeredWindow(
                    *hwnd,
                    Some(screen),
                    Some(&dst),
                    Some(&size),
                    Some(mem),
                    Some(&src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .is_ok();
                if ok {
                    let _ = ShowWindow(*hwnd, SW_SHOWNOACTIVATE);
                    let _ = SetTimer(Some(*hwnd), 1, 150, None);
                } else {
                    let _ = DestroyWindow(*hwnd);
                }
                ok
            });
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            shown.map(|hwnd| Self { hwnd })
        }
    }
}

impl Drop for SnapshotCover {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
fn thumbnail_rect([x, y, w, h]: [i32; 4]) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// Pure bit operations, kept testable without touching a real HWND.
/// Point hit test: the top-level ancestor of the window at `(x, y)` is `target`.
///
/// `WindowFromPoint` may return a child window; `GetAncestor(GA_ROOT)` maps it
/// to the top-level window that currently owns the point on screen.
pub fn point_hits_window(x: i32, y: i32, target: isize) -> bool {
    if target == 0 {
        return false;
    }
    unsafe {
        let hit = WindowFromPoint(POINT { x, y });
        if hit.0.is_null() {
            return false;
        }
        let root = GetAncestor(hit, GA_ROOT);
        let root = if root.0.is_null() { hit } else { root };
        root.0 as isize == target
    }
}

/// Pure decision for a closing fluid panel retracting into the main window.
#[must_use]
pub fn closing_target_visible_parts(
    main_visible: bool,
    main_minimized: bool,
    point_on_main: bool,
) -> bool {
    main_visible && !main_minimized && point_on_main
}

/// Whether a closing fluid panel may retract into the main window: the main
/// window is visible, not minimized, and the trigger point's topmost window is
/// still the main window (not covered by another app).
#[cfg(test)]
pub fn closing_target_visible(main_hwnd: isize, main_visible: bool, point: (i32, i32)) -> bool {
    closing_target_visible_owned(main_hwnd, 0, main_visible, point)
}

/// Same check, but the closing panel covering the trigger point itself is
/// allowed: centered panels can overlap their source button (for example the
/// minimal-layout header button) while retracting into it. The main window must
/// still be exposed somewhere on screen; a panel that hides the whole main
/// window (the device library, an app covering it) falls back to fading instead
/// of retracting into a main panel nobody can see.
pub fn closing_target_visible_owned(
    main_hwnd: isize,
    owner_hwnd: isize,
    main_visible: bool,
    point: (i32, i32),
) -> bool {
    if main_hwnd == 0 {
        return false;
    }
    let minimized = Surface::from_raw(main_hwnd).is_minimized();
    let on_main = point_hits_window(point.0, point.1, main_hwnd);
    let on_owner = !on_main
        && owner_hwnd != 0
        && point_hits_window(point.0, point.1, owner_hwnd)
        && closing_main_exposed(main_hwnd, owner_hwnd);
    closing_target_visible_parts(main_visible, minimized, on_main || on_owner)
}

/// Like [`closing_target_visible_owned`], but the closing panel itself may hide
/// the entire main window (the device library): the trigger point only has to
/// rest on the visible closing panel while the main window is still visible and
/// unminimized, because the panel shrinks away to reveal the capsule again.
pub fn closing_target_visible_covered(
    main_hwnd: isize,
    owner_hwnd: isize,
    main_visible: bool,
    point: (i32, i32),
) -> bool {
    if main_hwnd == 0 {
        return false;
    }
    let minimized = Surface::from_raw(main_hwnd).is_minimized();
    let on_owner = owner_hwnd != 0 && point_hits_window(point.0, point.1, owner_hwnd);
    closing_target_visible_parts(main_visible, minimized, on_owner)
}

/// Whether some pixel of the main window is actually on screen: a probe point
/// inside `main` but outside `owner` (and the topmost window there is `main`).
fn closing_main_exposed(main_hwnd: isize, owner_hwnd: isize) -> bool {
    let Some(main) = Surface::from_raw(main_hwnd).outer_rect() else {
        return false;
    };
    let owner = Surface::from_raw(owner_hwnd).outer_rect();
    closing_probe_points(main, owner)
        .into_iter()
        .any(|(x, y)| point_hits_window(x, y, main_hwnd))
}

/// Pure candidate probe points for [`closing_main_exposed`]: a 3×3 grid inset
/// 2 px from the main window's edges plus the midpoint of each edge strip left
/// uncovered by `owner`, minus any point `owner` still covers.
fn closing_probe_points(main: PixelRect, owner: Option<PixelRect>) -> Vec<(i32, i32)> {
    let w = main.width();
    let h = main.height();
    if w < 4 || h < 4 {
        return Vec::new();
    }
    let mut points = Vec::with_capacity(13);
    for fx in [0.0_f32, 0.5, 1.0] {
        for fy in [0.0_f32, 0.5, 1.0] {
            points.push((
                main.left + 2 + ((w - 4) as f32 * fx).round() as i32,
                main.top + 2 + ((h - 4) as f32 * fy).round() as i32,
            ));
        }
    }
    if let Some(owner) = owner {
        let (cx, cy) = (main.left + w / 2, main.top + h / 2);
        if owner.left > main.left {
            points.push((main.left + (owner.left - main.left) / 2, cy));
        }
        if owner.right < main.right {
            points.push((owner.right + (main.right - owner.right) / 2, cy));
        }
        if owner.top > main.top {
            points.push((cx, main.top + (owner.top - main.top) / 2));
        }
        if owner.bottom < main.bottom {
            points.push((cx, owner.bottom + (main.bottom - owner.bottom) / 2));
        }
        points.retain(|&(x, y)| {
            !(x >= owner.left && x < owner.right && y >= owner.top && y < owner.bottom)
        });
    }
    points.retain(|&(x, y)| x >= main.left && x < main.right && y >= main.top && y < main.bottom);
    points
}

#[cfg(test)]
pub fn ex_style_update(current: u32, bits: u32, on: bool) -> u32 {
    if on { current | bits } else { current & !bits }
}

/// Caption + resize frame bits (DWM draws a square border for these).
pub fn strip_caption_style(current: u32) -> u32 {
    current & !(WS_CAPTION.0 | WS_THICKFRAME.0)
}

/// Caption + maximize bits only: `WS_THICKFRAME` survives for native resizing.
pub fn strip_caption_keep_resize(current: u32) -> u32 {
    current & !(WS_CAPTION.0 | WS_MAXIMIZEBOX.0)
}

/// Frame styles that must never survive on VXE surfaces.
pub const UNWANTED_FRAME_STYLES: u32 = WS_EX_CLIENTEDGE.0 | WS_EX_STATICEDGE.0;

pub fn strip_frame_styles(current: u32) -> u32 {
    current & !UNWANTED_FRAME_STYLES
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{WS_EX_TOOLWINDOW, WS_EX_TOPMOST};

    #[test]
    fn thumbnail_excludes_canvas_margins_in_client_pixels() {
        for (clip, expected) in [
            ([147, 0, 400, 630], [147, 0, 547, 630]),
            ([443, 0, 400, 630], [443, 0, 843, 630]),
            ([0, 115, 459, 587], [0, 115, 459, 702]),
        ] {
            let rect = thumbnail_rect(clip);
            assert_eq!([rect.left, rect.top, rect.right, rect.bottom], expected);
        }
    }

    #[test]
    fn caption_and_thick_frame_are_stripped() {
        // WS_CAPTION (border + dlgframe) and WS_THICKFRAME produce the square DWM
        // border; every other bit (visible / system menu / min box) survives.
        let style = 0x14CA_0000u32;
        let stripped = strip_caption_style(style);
        assert_eq!(stripped & WS_CAPTION.0, 0);
        assert_eq!(stripped & WS_THICKFRAME.0, 0);
        assert_ne!(stripped & 0x1000_0000, 0, "WS_VISIBLE kept");
        assert_ne!(stripped & 0x0008_0000, 0, "WS_SYSMENU kept");
        assert_eq!(strip_caption_style(stripped), stripped, "idempotent");
    }

    #[test]
    fn resizable_strip_keeps_thick_frame_but_drops_caption_and_maximize() {
        let style = 0x14CA_0000u32 | WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0;
        let stripped = strip_caption_keep_resize(style);
        assert_eq!(stripped & WS_CAPTION.0, 0);
        assert_eq!(stripped & WS_MAXIMIZEBOX.0, 0);
        assert_ne!(stripped & WS_THICKFRAME.0, 0, "WS_THICKFRAME kept");
        assert_ne!(stripped & 0x1000_0000, 0, "WS_VISIBLE kept");
        assert_ne!(stripped & 0x0008_0000, 0, "WS_SYSMENU kept");
        assert_eq!(strip_caption_keep_resize(stripped), stripped, "idempotent");
        // GPUI's resizable Normal style is WS_SYSMENU | WS_THICKFRAME | WS_MAXIMIZEBOX.
        let gpui = (WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0 | 0x0008_0000) | 0x1000_0000;
        let kept = strip_caption_keep_resize(gpui);
        assert_ne!(kept & WS_THICKFRAME.0, 0);
        assert_eq!(kept & WS_MAXIMIZEBOX.0, 0);
    }

    #[test]
    fn ex_style_bits_round_trip() {
        let base = 0x200188u32;
        let all = ex_style_update(
            base,
            WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0,
            true,
        );
        assert_eq!(
            all,
            base | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0
        );
        let cleared = ex_style_update(all, WS_EX_TRANSPARENT.0, false);
        assert_eq!(cleared & WS_EX_TRANSPARENT.0, 0);
        assert_eq!(cleared & WS_EX_NOACTIVATE.0, WS_EX_NOACTIVATE.0);
    }

    #[test]
    fn topmost_bit_is_tracked_by_style() {
        let style = WS_EX_TOPMOST.0;
        assert_eq!(ex_style_update(0, style, true), style);
        assert_eq!(ex_style_update(style, style, false), 0);
    }

    #[test]
    fn frame_styles_are_stripped() {
        let style = WS_EX_CLIENTEDGE.0 | WS_EX_STATICEDGE.0 | WS_EX_TOOLWINDOW.0;
        let stripped = strip_frame_styles(style);
        assert_eq!(stripped, WS_EX_TOOLWINDOW.0);
    }

    #[test]
    fn hidden_window_loses_extended_edges_even_without_a_caption() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        use windows::core::w;

        // SAFETY: STATIC is a system class. The test owns the HWND on this thread;
        // no WS_VISIBLE is requested and no focus or presentation is needed.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_CLIENTEDGE | WS_EX_STATICEDGE | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                -10000,
                -10000,
                160,
                120,
                None,
                None,
                None,
                None,
            )
        }
        .expect("create a hidden Win32 test window");
        let surface = Surface { hwnd };
        let before = surface.frame_inset();
        surface.remove_standard_frame();
        let after_style = surface.ex_style();
        let after_inset = surface.frame_inset();
        let visible = surface.is_visible();
        // SAFETY: The same thread owns the HWND created above.
        unsafe { DestroyWindow(hwnd) }.expect("destroy the hidden test window");

        assert!(before.is_some_and(|(w, h)| w > 0 && h > 0));
        assert_eq!(after_style & UNWANTED_FRAME_STYLES, 0);
        assert_ne!(after_style & WS_EX_TOOLWINDOW.0, 0);
        assert_ne!(after_style & WS_EX_NOACTIVATE.0, 0);
        assert_eq!(after_inset, Some((0, 0)));
        assert!(!visible);
    }

    #[test]
    fn closing_target_must_be_visible_unminimized_and_on_top() {
        assert!(closing_target_visible_parts(true, false, true));
        assert!(!closing_target_visible_parts(false, false, true));
        assert!(!closing_target_visible_parts(true, true, true));
        assert!(!closing_target_visible_parts(true, false, false));
        assert!(!closing_target_visible_parts(false, true, false));
        assert!(!point_hits_window(0, 0, 0));
        assert!(!closing_target_visible(0, true, (0, 0)));
        assert!(!closing_target_visible_covered(0, 1, true, (0, 0)));
    }

    #[test]
    fn closing_probes_only_cover_main_pixels_the_closing_panel_leaves_exposed() {
        let main = PixelRect {
            left: 544,
            top: 272,
            right: 1390,
            bottom: 855,
        };
        // Add-sized panel centered on main: the left and right strips stay exposed.
        let add = PixelRect {
            left: 730,
            top: 266,
            right: 1203,
            bottom: 860,
        };
        let probes = closing_probe_points(main, Some(add));
        assert!(!probes.is_empty());
        assert!(probes.iter().all(|&(x, y)| {
            !(x >= add.left && x < add.right && y >= add.top && y < add.bottom)
        }));
        assert!(probes.iter().any(|&(x, _)| x < add.left));
        assert!(probes.iter().any(|&(x, _)| x >= add.right));
        // A panel covering the whole main window (the device library) exposes nothing.
        let library = PixelRect {
            left: 530,
            top: 184,
            right: 1404,
            bottom: 942,
        };
        assert!(closing_probe_points(main, Some(library)).is_empty());
        // A panel leaving only a thin left strip still yields a probe inside it.
        let sliver = PixelRect {
            left: 552,
            top: 270,
            right: 1400,
            bottom: 860,
        };
        let probes = closing_probe_points(main, Some(sliver));
        assert!(!probes.is_empty());
        assert!(probes.iter().all(|&(x, _)| x < sliver.left));
        // No owner: the plain 3×3 grid.
        assert_eq!(closing_probe_points(main, None).len(), 9);
    }

    #[test]
    fn resize_hit_band_covers_inside_edges_and_corners() {
        // 400×300 client with an 8 px inward band.
        assert_eq!(resize_hit_code(0, 150, 400, 300, 8), HTLEFT);
        assert_eq!(resize_hit_code(7, 150, 400, 300, 8), HTLEFT);
        assert_eq!(resize_hit_code(-3, 150, 400, 300, 8), HTLEFT, "native frame outside");
        assert_eq!(resize_hit_code(8, 150, 400, 300, 8), 0);
        assert_eq!(resize_hit_code(392, 150, 400, 300, 8), HTRIGHT);
        assert_eq!(resize_hit_code(391, 150, 400, 300, 8), 0);
        assert_eq!(resize_hit_code(200, 0, 400, 300, 8), HTTOP);
        assert_eq!(resize_hit_code(200, 7, 400, 300, 8), HTTOP);
        assert_eq!(resize_hit_code(200, 8, 400, 300, 8), 0);
        assert_eq!(resize_hit_code(200, 292, 400, 300, 8), HTBOTTOM);
        assert_eq!(resize_hit_code(200, 291, 400, 300, 8), 0);
        assert_eq!(resize_hit_code(2, 2, 400, 300, 8), HTTOPLEFT);
        assert_eq!(resize_hit_code(397, 2, 400, 300, 8), HTTOPRIGHT);
        assert_eq!(resize_hit_code(2, 297, 400, 300, 8), HTBOTTOMLEFT);
        assert_eq!(resize_hit_code(397, 297, 400, 300, 8), HTBOTTOMRIGHT);
        assert_eq!(resize_hit_code(200, 150, 400, 300, 8), 0);
        assert_eq!(resize_hit_code(0, 150, 0, 300, 8), 0);
        assert_eq!(resize_hit_code(0, 150, 400, 300, 0), 0);
    }

    #[test]
    fn rect_dimensions_are_clamped() {
        let rect = PixelRect {
            left: 10,
            top: 20,
            right: 5,
            bottom: 30,
        };
        assert_eq!(rect.width(), 0);
        assert_eq!(rect.height(), 10);
    }
}
