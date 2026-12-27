//! 任务栏电量效果：纯布局函数 + 单个原生分层窗口（`UpdateLayeredWindow`）。
//!
//! 只贴主屏 `Shell_TrayWnd` 托盘旁；窗口为 `WS_POPUP + WS_EX_LAYERED |
//! WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST`（不加 `WS_EX_TRANSPARENT`，
//! 需要接收鼠标事件；透明区域靠 per-pixel alpha 穿透）。渲染走 Direct2D
//! （DC render target 直接写 32bpp DIB，输出预乘 alpha）+ DirectWrite 文字，
//! 图标由 `vxe_core::taskbar_icon` 纯函数栅格化。视觉 key 不变不重绘；
//! 1 秒定时校验任务栏/托盘矩形与自动隐藏收起并重排。
//!
//! 线程模型同 [`crate::tray`]：专用线程持有窗口、消息循环与图形资源；
//! 命令/事件通过 mpsc 通道往返，窗口线程内用 `RefCell<Option<OverlayState>>`
//! 保证 Win32 调用（可能重入派发消息）期间不持有借用。

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::fmt;
use std::ptr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use vxe_core::taskbar::{TaskbarColor, TaskbarItem, TaskbarStyle};
use vxe_core::taskbar_icon::{self, DeviceIcon, RgbaImage};
use vxe_core::tray_icon::BLUE;
use vxe_core::ui_logic::{ColorKey, band_of};
use windows_numerics::Vector2;
use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateDIBSection, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HDC,
    HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TRACKMOUSEEVENT_FLAGS,
    TrackMouseEvent, VK_LBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetMessageW, GetSystemMetrics, HWND_TOPMOST,
    IDC_ARROW, KillTimer, LoadCursorW, MA_NOACTIVATE, MSG, MSGFLT_ALLOW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXDRAG, SM_CYDRAG, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_APP, WM_CAPTURECHANGED, WM_CLOSE,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, SW_HIDE,
    SW_SHOWNOACTIVATE,
};
use windows::core::{PCWSTR, w};

use crate::hidden_window::{unique_class, wide};
use crate::winutil::{Rect, foreground_fullscreen, taskbar_state};

const OVERLAY_CLASS_PREFIX: &str = "VXE.TaskbarOverlay.";
const OVERLAY_TIMER_ID: usize = 1;
const OVERLAY_TIMER_MS: u32 = 1000;
/// Z 序巡检：任务栏被激活/前台变化抬到覆盖窗之上时，重新插回任务栏上方。
const ZORDER_TIMER_ID: usize = 2;
const ZORDER_TIMER_MS: u32 = 100;
/// 拖动中轮询左键与光标：非前台窗口的 SetCapture 在窗口外不可靠。
const DRAG_TIMER_ID: usize = 3;
const DRAG_TIMER_MS: u32 = 16;
const WM_APP_WAKE: u32 = WM_APP + 0x31;
const START_TIMEOUT: Duration = Duration::from_millis(2000);
const SCRATCH_W: u32 = 512;
const SCRATCH_H: u32 = 96;
const SCRATCH_ORIGIN: f32 = 8.0;

// ---------------------------------------------------------------------------
// Public data types
// ---------------------------------------------------------------------------

/// 空态品牌图标（调用方从 `src/assets/app-icon-*.png` 解码并缩放到 dx 物理边长）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrandIcon {
    pub side: u32,
    /// 直通 alpha RGBA，长度 = side × side × 4。
    pub rgba: Vec<u8>,
}

/// 一次任务栏效果更新（内容 / 样式 / 主题 / DPI / 空态 / 品牌图标）。
#[derive(Clone, Debug, PartialEq)]
pub struct TaskbarUpdate {
    /// `false` = 隐藏窗口（托盘-任务栏 = 托盘或自选设备空选）。
    pub visible: bool,
    pub empty: bool,
    pub style: TaskbarStyle,
    pub color: TaskbarColor,
    /// DPI 百分比（100 = 96 DPI）。
    pub scale_percent: u32,
    /// 用户拖动偏移（逻辑 px，相对默认贴托盘位置）。
    pub offset: i32,
    pub good: u8,
    pub warn: u8,
    pub items: Vec<TaskbarItem>,
    pub brand: Option<BrandIcon>,
}

/// 任务栏效果窗口产生的交互事件（物理像素屏幕坐标）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskbarEvent {
    RightClick,
    /// 按住沿任务栏拖动结束；`offset` 为相对默认贴托盘位置的逻辑 px 偏移。
    Dragged {
        offset: i32,
    },
    /// 指针悬停在某个设备芯片上；`rect` 为该芯片的屏幕矩形（物理像素）。
    HoverEnter {
        id: String,
        rect: (i32, i32, i32, i32),
    },
    /// 指针离开此前悬停的设备芯片（移出覆盖窗、移到缝隙或芯片被移除）。
    HoverLeave {
        id: String,
    },
    /// 左键短按（未达到拖动阈值）命中某个设备芯片。
    Click {
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskbarError {
    Window(String),
    Graphics(String),
    Spawn(String),
    StartupTimeout,
}

impl fmt::Display for TaskbarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Window(message) => write!(f, "任务栏效果窗口失败: {message}"),
            Self::Graphics(message) => write!(f, "任务栏效果绘制初始化失败: {message}"),
            Self::Spawn(message) => write!(f, "任务栏效果线程失败: {message}"),
            Self::StartupTimeout => write!(f, "任务栏效果线程启动超时"),
        }
    }
}

impl std::error::Error for TaskbarError {}

// ---------------------------------------------------------------------------
// Pure layout maths
// ---------------------------------------------------------------------------

/// 横向任务栏：窗口右缘贴托盘区左缘 −8px（读不到托盘区用任务栏右缘），
/// 与任务栏上的第三方贴片（deskband / 工具栏）重叠时逐片左移到贴片左侧 −8px，
/// 在任务栏厚度内垂直居中；叠加用户拖动偏移（逻辑 px）后夹到任务栏左右边缘 +8px。
#[must_use]
pub fn place_horizontal(
    taskbar: Rect,
    tray: Option<Rect>,
    obstacles: &[Rect],
    content_size: (i32, i32),
    dpi: f32,
    offset: i32,
) -> (i32, i32) {
    let edge = (8.0 * dpi).round().max(1.0) as i32;
    let (width, height) = content_size;
    let y = taskbar.top + (taskbar.height() - height) / 2;
    let min_x = taskbar.left + edge;
    let max_x = (taskbar.right - edge - width).max(min_x);
    let mut anchor = tray.map_or(taskbar.right, |tray| tray.left);
    let mut x = anchor - edge - width;
    for _ in 0..=obstacles.len() {
        if x < min_x {
            break;
        }
        let right = x + width;
        let blocker = obstacles
            .iter()
            .filter(|ob| {
                ob.left < anchor
                    && ob.left < right
                    && ob.right > x
                    && ob.bottom > y
                    && ob.top < y + height
            })
            .map(|ob| ob.left)
            .min();
        match blocker {
            Some(left) if left < anchor => {
                anchor = left;
                x = anchor - edge - width;
            }
            _ => break,
        }
    }
    let default_x = x.max(min_x);
    let shift = (offset as f32 * dpi).round() as i32;
    ((default_x + shift).clamp(min_x, max_x), y)
}

/// 垂直任务栏：窗口下缘贴托盘区上缘 −8px（读不到托盘区用任务栏下缘），
/// 逐片上移避让第三方贴片，在任务栏宽度内水平居中；叠加拖动偏移后夹到任务栏上下边缘 +8px。
#[must_use]
pub fn place_vertical(
    taskbar: Rect,
    tray: Option<Rect>,
    obstacles: &[Rect],
    content_size: (i32, i32),
    dpi: f32,
    offset: i32,
) -> (i32, i32) {
    let edge = (8.0 * dpi).round().max(1.0) as i32;
    let (width, height) = content_size;
    let x = taskbar.left + (taskbar.width() - width) / 2;
    let min_y = taskbar.top + edge;
    let max_y = (taskbar.bottom - edge - height).max(min_y);
    let mut anchor = tray.map_or(taskbar.bottom, |tray| tray.top);
    let mut y = anchor - edge - height;
    for _ in 0..=obstacles.len() {
        if y < min_y {
            break;
        }
        let bottom = y + height;
        let blocker = obstacles
            .iter()
            .filter(|ob| {
                ob.top < anchor
                    && ob.top < bottom
                    && ob.bottom > y
                    && ob.right > x
                    && ob.left < x + width
            })
            .map(|ob| ob.top)
            .min();
        match blocker {
            Some(top) if top < anchor => {
                anchor = top;
                y = anchor - edge - height;
            }
            _ => break,
        }
    }
    let default_y = y.max(min_y);
    let shift = (offset as f32 * dpi).round() as i32;
    (x, (default_y + shift).clamp(min_y, max_y))
}

// ---------------------------------------------------------------------------
// Overlay handle (channel sender)
// ---------------------------------------------------------------------------

enum TaskbarCommand {
    Update(Box<TaskbarUpdate>),
    Shutdown,
}

/// 任务栏效果窗句柄。`Send + Sync`；每条命令排到 overlay 线程执行。
pub struct TaskbarHandle {
    commands: Sender<TaskbarCommand>,
    hwnd: isize,
    join: Option<JoinHandle<()>>,
}

impl TaskbarHandle {
    /// 推送一次更新；视觉/几何 key 由 overlay 线程去重。
    pub fn set_update(&self, update: TaskbarUpdate) -> bool {
        if self.commands.send(TaskbarCommand::Update(Box::new(update))).is_err() {
            return false;
        }
        wake(self.hwnd);
        true
    }

    /// 销毁窗口、结束线程并释放图形资源。
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let Some(join) = self.join.take() else {
            return;
        };
        let _ = self.commands.send(TaskbarCommand::Shutdown);
        wake(self.hwnd);
        // 主循环退出时可能正在渲染，给足时间；超时不阻塞退出。
        let deadline = std::time::Instant::now() + Duration::from_millis(500);
        while !join.is_finished() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        if join.is_finished() {
            let _ = join.join();
        }
        self.hwnd = 0;
    }
}

impl Drop for TaskbarHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 启动任务栏效果 overlay 线程。
pub fn start() -> Result<(TaskbarHandle, Receiver<TaskbarEvent>), TaskbarError> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, TaskbarError>>();
    let (events_tx, events_rx) = mpsc::channel::<TaskbarEvent>();
    let (commands_tx, commands_rx) = mpsc::channel::<TaskbarCommand>();
    let join = thread::Builder::new()
        .name("vxe-taskbar".to_owned())
        .spawn(move || overlay_thread(commands_rx, events_tx, ready_tx))
        .map_err(|error| TaskbarError::Spawn(error.to_string()))?;
    match ready_rx.recv_timeout(START_TIMEOUT) {
        Ok(Ok(hwnd)) => Ok((
            TaskbarHandle {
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
        Err(_) => Err(TaskbarError::StartupTimeout),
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

// ---------------------------------------------------------------------------
// Drawing primitives
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextKind {
    Value,
    Empty,
}

struct Formats {
    value: IDWriteTextFormat,
    empty: IDWriteTextFormat,
}

struct TextMeasure {
    advance: f32,
    ink_top: f32,
    ink_h: f32,
    layout: IDWriteTextLayout,
}

struct Surface {
    dc: HDC,
    bitmap: HGDIOBJ,
    old: HGDIOBJ,
    bits: *mut c_void,
    width: u32,
    height: u32,
}

impl Surface {
    unsafe fn new(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        // SAFETY: all handles are created/owned here; out-parameters are valid.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.0.is_null() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                bmiColors: [Default::default()],
            };
            let mut bits: *mut c_void = ptr::null_mut();
            let Ok(bitmap) =
                CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return None;
            };
            let bitmap = HGDIOBJ(bitmap.0);
            if bits.is_null() {
                let _ = DeleteObject(bitmap);
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            Some(Self {
                dc,
                bitmap,
                old,
                bits,
                width,
                height,
            })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: these GDI objects were created by this surface and are unused afterwards.
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

struct Scratch {
    surface: Surface,
    target: ID2D1DCRenderTarget,
    white: ID2D1SolidColorBrush,
}

impl Scratch {
    fn new(factory: &ID2D1Factory) -> Option<Self> {
        let target = create_dc_target(factory)?;
        // SAFETY: Surface owns its GDI objects; BindDC keeps the DC bound for drawing.
        let surface = unsafe { Surface::new(SCRATCH_W, SCRATCH_H) }?;
        let rect = RECT {
            left: 0,
            top: 0,
            right: SCRATCH_W as i32,
            bottom: SCRATCH_H as i32,
        };
        unsafe {
            target.BindDC(surface.dc, &rect).ok()?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }
        let white = unsafe {
            target
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 1.0,
                    },
                    None,
                )
                .ok()?
        };
        Some(Self {
            surface,
            target,
            white,
        })
    }

    /// 把 `layout` 画进临时位图并扫描 alpha 求墨迹包围盒（相对 layout 原点）。
    fn measure_ink(&self, layout: &IDWriteTextLayout) -> (f32, f32, f32, f32) {
        unsafe {
            self.target.BeginDraw();
            self.target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            self.target.DrawTextLayout(
                Vector2 {
                    X: SCRATCH_ORIGIN,
                    Y: SCRATCH_ORIGIN,
                },
                layout,
                &self.white,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            if self.target.EndDraw(None, None).is_err() {
                return (0.0, 0.0, 0.0, 0.0);
            }
        }
        let width = self.surface.width as usize;
        let height = self.surface.height as usize;
        let bytes =
            unsafe { std::slice::from_raw_parts(self.surface.bits.cast::<u8>(), width * height * 4) };
        let (mut min_x, mut min_y) = (usize::MAX, usize::MAX);
        let (mut max_x, mut max_y) = (0usize, 0usize);
        let mut found = false;
        for y in 0..height {
            let row = y * width * 4;
            for x in 0..width {
                if bytes[row + x * 4 + 3] > 8 {
                    found = true;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        if !found {
            return (0.0, 0.0, 0.0, 0.0);
        }
        (
            min_x as f32 - SCRATCH_ORIGIN,
            min_y as f32 - SCRATCH_ORIGIN,
            (max_x + 1 - min_x) as f32,
            (max_y + 1 - min_y) as f32,
        )
    }
}

fn create_dc_target(factory: &ID2D1Factory) -> Option<ID2D1DCRenderTarget> {
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    // SAFETY: props is a fully initialized out-of-line parameter.
    unsafe { factory.CreateDCRenderTarget(&props).ok() }
}

struct Gfx {
    _d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    screen: HDC,
    target: ID2D1DCRenderTarget,
    surface: Option<Surface>,
    scratch: Scratch,
    formats: Option<Formats>,
    formats_scale: f32,
}

impl Gfx {
    fn new() -> Result<Self, String> {
        // SAFETY: OS factories; Option pointer defaults to null.
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
                .map_err(|error| format!("D2D1CreateFactory: {error}"))?;
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .map_err(|error| format!("DWriteCreateFactory: {error}"))?;
        let target = create_dc_target(&factory).ok_or_else(|| "CreateDCRenderTarget".to_owned())?;
        let scratch = Scratch::new(&factory).ok_or_else(|| "text scratch target".to_owned())?;
        // SAFETY: GetDC(None) returns the screen DC; released in Drop.
        let screen = unsafe { GetDC(None) };
        if screen.0.is_null() {
            return Err("GetDC(None)".to_owned());
        }
        Ok(Self {
            _d2d: factory,
            dwrite,
            screen,
            target,
            surface: None,
            scratch,
            formats: None,
            formats_scale: 0.0,
        })
    }

    fn ensure_formats(&mut self, scale: f32) {
        if self.formats.is_some() && (self.formats_scale - scale).abs() < 1e-4 {
            return;
        }
        let formats = (|| {
            let make = |size: f32, bold: bool| -> Option<IDWriteTextFormat> {
                let weight = if bold {
                    DWRITE_FONT_WEIGHT_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_NORMAL
                };
                // SAFETY: font family / locale strings are NUL-terminated constants.
                let format = unsafe {
                    self.dwrite.CreateTextFormat(
                        w!("Microsoft YaHei UI"),
                        None::<&IDWriteFontCollection>,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        w!("zh-cn"),
                    )
                }
                .ok()?;
                unsafe {
                    let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                    let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                    let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                }
                Some(format)
            };
            Some(Formats {
                value: make(13.0 * scale, true)?,
                empty: make(12.0 * scale, false)?,
            })
        })();
        if let Some(formats) = formats {
            self.formats = Some(formats);
            self.formats_scale = scale;
        }
    }

    fn measure(&mut self, text: &str, kind: TextKind) -> Option<TextMeasure> {
        let format = {
            let formats = self.formats.as_ref()?;
            match kind {
                TextKind::Value => formats.value.clone(),
                TextKind::Empty => formats.empty.clone(),
            }
        };
        let utf16: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: utf16 slice and format are valid for the call.
        let layout = unsafe { self.dwrite.CreateTextLayout(&utf16, &format, 1000.0, 100.0) }
            .ok()?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            layout.GetMetrics(&mut metrics).ok()?;
        }
        let (_, ink_top, _, ink_h) = self.scratch.measure_ink(&layout);
        Some(TextMeasure {
            advance: metrics.width,
            ink_top,
            ink_h,
            layout,
        })
    }

    fn ensure_surface(&mut self, width: u32, height: u32) -> bool {
        if self
            .surface
            .as_ref()
            .is_some_and(|surface| surface.width == width && surface.height == height)
        {
            return true;
        }
        // SAFETY: Surface owns its DIB/DC.
        self.surface = unsafe { Surface::new(width, height) };
        self.surface.is_some()
    }

    fn draw_frame(&mut self, frame: &Frame) -> bool {
        let width = frame.width.max(1);
        let height = frame.height.max(1);
        if !self.ensure_surface(width, height) {
            return false;
        }
        let Some(surface) = self.surface.as_ref() else {
            return false;
        };
        let rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        // SAFETY: D2D DC target renders into the owned DIB DC; bounds match the DIB.
        unsafe {
            if self.target.BindDC(surface.dc, &rect).is_err() {
                return false;
            }
            self.target
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.target.BeginDraw();
            self.target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            let brush = match self
                .target
                .CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)
            {
                Ok(brush) => brush,
                Err(_) => {
                    let _ = self.target.EndDraw(None, None);
                    return false;
                }
            };
            for op in &frame.ops {
                match op {
                    DrawOp::Fill {
                        x,
                        y,
                        w,
                        h,
                        color,
                    } => {
                        brush.SetColor(&D2D1_COLOR_F {
                            r: color[0],
                            g: color[1],
                            b: color[2],
                            a: color[3],
                        });
                        let rect = D2D_RECT_F {
                            left: *x,
                            top: *y,
                            right: x + w,
                            bottom: y + h,
                        };
                        self.target.FillRectangle(&rect, &brush);
                    }
                    DrawOp::Image {
                        image,
                        x,
                        y,
                        w,
                        h,
                    } => {
                        draw_bitmap(&self.target, image, *x, *y, *w, *h);
                    }
                    DrawOp::Text {
                        layout,
                        x,
                        y,
                        color,
                        alpha,
                    } => {
                        brush.SetColor(&D2D1_COLOR_F {
                            r: f32::from(color[0]) / 255.0,
                            g: f32::from(color[1]) / 255.0,
                            b: f32::from(color[2]) / 255.0,
                            a: *alpha,
                        });
                        self.target.DrawTextLayout(
                            Vector2 { X: *x, Y: *y },
                            layout,
                            &brush,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                        );
                    }
                }
            }
            if self.target.EndDraw(None, None).is_err() {
                return false;
            }
        }
        true
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        // SAFETY: matches GetDC(None) above.
        unsafe {
            ReleaseDC(None, self.screen);
        }
    }
}

/// 直通 alpha RGBA → 预乘 BGRA（D2D premultiplied bitmap）。
fn premul_bgra(image: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::with_capacity(image.rgba.len());
    for pixel in image.rgba.as_chunks::<4>().0 {
        let alpha = u16::from(pixel[3]);
        let mix = |channel: u8| ((u16::from(channel) * alpha + 127) / 255) as u8;
        out.push(mix(pixel[2]));
        out.push(mix(pixel[1]));
        out.push(mix(pixel[0]));
        out.push(pixel[3]);
    }
    out
}

unsafe fn draw_bitmap(
    target: &ID2D1DCRenderTarget,
    image: &RgbaImage,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) {
    if image.width == 0 || image.height == 0 || width <= 0.0 || height <= 0.0 {
        return;
    }
    let pixels = premul_bgra(image);
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    let size = D2D_SIZE_U {
        width: image.width,
        height: image.height,
    };
    // SAFETY: pixels outlives the bitmap creation (CreateBitmap copies the data).
    let Ok(bitmap) = (unsafe {
        target.CreateBitmap(
            size,
            Some(pixels.as_ptr().cast::<c_void>()),
            image.width * 4,
            &props,
        )
    }) else {
        return;
    };
    let dest = D2D_RECT_F {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    };
    unsafe {
        target.DrawBitmap(
            &bitmap,
            Some(&dest),
            1.0,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            None,
        );
    }
}

// ---------------------------------------------------------------------------
// Frame building
// ---------------------------------------------------------------------------

struct Frame {
    width: u32,
    height: u32,
    ops: Vec<DrawOp>,
    /// 每个设备芯片的命中矩形（帧局部物理像素），按 `items` 顺序。
    hits: Vec<ChipHit>,
}

/// 单个设备芯片在覆盖窗内的命中矩形（物理像素，帧局部坐标）。
#[derive(Clone, Debug, PartialEq, Eq)]
struct ChipHit {
    id: String,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl ChipHit {
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

struct Chip {
    width: f32,
    ops: Vec<DrawOp>,
}

enum DrawOp {
    Fill {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: [f32; 4],
    },
    Image {
        image: RgbaImage,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Text {
        layout: IDWriteTextLayout,
        x: f32,
        y: f32,
        color: [u8; 3],
        alpha: f32,
    },
}

fn translate_op(op: &mut DrawOp, dx: f32, dy: f32) {
    match op {
        DrawOp::Fill { x, y, .. } | DrawOp::Image { x, y, .. } | DrawOp::Text { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
    }
}

fn raster_side(logical: f32, scale: f32) -> u32 {
    (logical * scale * 2.0).round().max(1.0) as u32
}

fn accent_color(item: &TaskbarItem, update: &TaskbarUpdate) -> [u8; 3] {
    if let Some(color) = update.color.fixed_rgb() {
        return color;
    }
    if item.charging {
        return BLUE;
    }
    match item.level {
        Some(level) => {
            let band = band_of(
                Some(f64::from(level)),
                f64::from(update.good),
                f64::from(update.warn),
            );
            item.colors.get(band).unwrap_or(ColorKey::Blue).rgb()
        }
        None => [0x9a, 0xa2, 0xad],
    }
}

fn build_chip(gfx: &mut Gfx, update: &TaskbarUpdate, item: &TaskbarItem, scale: f32) -> Option<Chip> {
    let px = |value: f32| value * scale;
    let kind = DeviceIcon::parse(&item.icon);
    let level = item.level.unwrap_or(0);
    let accent = accent_color(item, update);
    let mut ops = Vec::new();
    let width = match update.style {
        TaskbarStyle::Value => {
            let pad = px(2.0);
            let gap = px(4.0);
            let chip_h = px(24.0);
            let icon_side = px(16.5);
            let mut x = pad;
            let wire = taskbar_icon::render_wire(kind, accent, raster_side(16.5, scale));
            let lift = kind.optical_lift() * scale;
            ops.push(DrawOp::Image {
                image: wire,
                x,
                y: (chip_h - icon_side) / 2.0 - lift,
                w: icon_side,
                h: icon_side,
            });
            x += icon_side + gap;
            if item.charging {
                let bolt_w = px(7.7);
                let bolt_h = px(12.1);
                let bolt = taskbar_icon::render_bolt(
                    accent,
                    raster_side(7.7, scale),
                    raster_side(12.1, scale),
                );
                ops.push(DrawOp::Image {
                    image: bolt,
                    x,
                    y: (chip_h - bolt_h) / 2.0,
                    w: bolt_w,
                    h: bolt_h,
                });
                x += bolt_w + gap;
            }
            let text = match item.level {
                Some(level) => format!("{level}%"),
                None => "--%".to_owned(),
            };
            let measure = gfx.measure(&text, TextKind::Value)?;
            let origin_y = chip_h / 2.0 - (measure.ink_top + measure.ink_h / 2.0);
            let advance = measure.advance;
            ops.push(DrawOp::Text {
                layout: measure.layout,
                x,
                y: origin_y,
                color: accent,
                alpha: 1.0,
            });
            x + advance + pad
        }
        TaskbarStyle::Fill | TaskbarStyle::Ring => {
            let pad = px(2.0);
            let chip_h = px(24.0);
            let side = px(20.0);
            let mono = update.color.fixed_rgb().is_some();
            let image = if update.style == TaskbarStyle::Fill {
                taskbar_icon::render_fill(
                    kind,
                    level,
                    item.charging,
                    accent,
                    mono,
                    raster_side(20.0, scale),
                )
            } else {
                taskbar_icon::render_ring(
                    kind,
                    level,
                    item.charging,
                    accent,
                    raster_side(20.0, scale),
                )
            };
            ops.push(DrawOp::Image {
                image,
                x: pad,
                y: (chip_h - side) / 2.0,
                w: side,
                h: side,
            });
            pad + side + pad
        }
    };
    Some(Chip { width, ops })
}

fn build_empty_chip(gfx: &mut Gfx, update: &TaskbarUpdate, scale: f32) -> Option<Chip> {
    let px = |value: f32| value * scale;
    let chip_h = px(24.0);
    let pad = px(4.0);
    let gap = px(6.0);
    let ink = update.color.fixed_rgb().unwrap_or([0xf4, 0xf6, 0xf9]);
    let mut ops = Vec::new();
    let mut x = pad;
    if let Some(brand) = &update.brand
        && brand.side > 0
        && brand.rgba.len() == (brand.side as usize) * (brand.side as usize) * 4
    {
        let side = px(18.0);
        let image = RgbaImage {
            width: brand.side,
            height: brand.side,
            rgba: brand.rgba.clone(),
        };
        ops.push(DrawOp::Image {
            image,
            x,
            y: (chip_h - side) / 2.0,
            w: side,
            h: side,
        });
        x += side + gap;
    }
    let measure = gfx.measure("暂无在线设备", TextKind::Empty)?;
    let origin_y = chip_h / 2.0 - (measure.ink_top + measure.ink_h / 2.0);
    let advance = measure.advance;
    ops.push(DrawOp::Text {
        layout: measure.layout,
        x,
        y: origin_y,
        color: ink,
        alpha: 0.72,
    });
    Some(Chip {
        width: x + advance + pad,
        ops,
    })
}

fn build_frame(gfx: &mut Gfx, update: &TaskbarUpdate, vertical: bool) -> Option<Frame> {
    let scale = (update.scale_percent.max(10) as f32) / 100.0;
    gfx.ensure_formats(scale);
    let px = |value: f32| value * scale;
    let mut chips: Vec<Chip> = Vec::new();
    if update.empty {
        chips.push(build_empty_chip(gfx, update, scale)?);
    } else {
        for item in &update.items {
            chips.push(build_chip(gfx, update, item, scale)?);
        }
    }
    if chips.is_empty() {
        return None;
    }
    let sep_color: [f32; 4] = match update.color.fixed_rgb() {
        Some([r, g, b]) => [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            0.24,
        ],
        None => [1.0, 1.0, 1.0, 0.24],
    };
    let hit_color = [1.0, 1.0, 1.0, 1.0 / 255.0];
    let chip_h = px(24.0);
    let side_pad = px(6.0);
    let item_ids: Vec<&str> = if update.empty {
        Vec::new()
    } else {
        update.items.iter().map(|item| item.id.as_str()).collect()
    };
    let mut hits: Vec<ChipHit> = Vec::new();
    let mut ops: Vec<DrawOp> = Vec::new();
    let (width, height);
    if vertical {
        let pad_y = px(4.0);
        let gap = px(2.0);
        let margin = px(4.0);
        let sep_thick = scale.max(1.0);
        let sep_len = px(14.0);
        let inner_w = chips
            .iter()
            .map(|chip| chip.width)
            .fold(sep_len, f32::max);
        width = (inner_w + side_pad * 2.0).ceil().max(1.0) as u32;
        let mut y = pad_y;
        for (index, chip) in chips.into_iter().enumerate() {
            if index > 0 {
                let sep_x = ((width as f32 - sep_len) / 2.0).max(0.0);
                let sep_y = y + gap + margin;
                ops.push(DrawOp::Fill {
                    x: sep_x,
                    y: sep_y,
                    w: sep_len,
                    h: sep_thick,
                    color: sep_color,
                });
                y = sep_y + sep_thick + margin + gap;
            }
            let chip_x = ((width as f32 - chip.width) / 2.0).max(0.0);
            if let Some(id) = item_ids.get(index) {
                hits.push(ChipHit {
                    id: (*id).to_owned(),
                    left: chip_x.floor() as i32,
                    top: y.floor() as i32,
                    right: (chip_x + chip.width).ceil() as i32,
                    bottom: (y + chip_h).ceil() as i32,
                });
            }
            for mut op in chip.ops {
                translate_op(&mut op, chip_x, y);
                ops.push(op);
            }
            y += chip_h;
        }
        height = (y + pad_y).ceil().max(1.0) as u32;
        // 整条芯片带都接收鼠标（1/255 alpha 命中层）：缝隙/内边距右键也打开 VXE 菜单。
        ops.insert(
            0,
            DrawOp::Fill {
                x: 0.0,
                y: pad_y,
                w: width as f32,
                h: (y - pad_y).max(0.0),
                color: hit_color,
            },
        );
    } else {
        let row_h = px(38.0);
        let margin = px(4.0);
        let sep_w = scale.max(1.0);
        let sep_h = px(14.0);
        let separators = chips.len().saturating_sub(1) as f32;
        let inner_w: f32 = chips.iter().map(|chip| chip.width).sum::<f32>()
            + separators * (margin * 2.0 + sep_w);
        width = (inner_w + side_pad * 2.0).ceil().max(1.0) as u32;
        height = row_h.ceil().max(1.0) as u32;
        let chip_y = ((row_h - chip_h) / 2.0).round();
        let sep_y = (row_h - sep_h) / 2.0;
        // 整条芯片带都接收鼠标（1/255 alpha 命中层）：缝隙/内边距右键也打开 VXE 菜单。
        ops.push(DrawOp::Fill {
            x: 0.0,
            y: chip_y,
            w: width as f32,
            h: chip_h,
            color: hit_color,
        });
        let mut x = side_pad;
        for (index, chip) in chips.into_iter().enumerate() {
            if index > 0 {
                ops.push(DrawOp::Fill {
                    x: x + margin,
                    y: sep_y,
                    w: sep_w,
                    h: sep_h,
                    color: sep_color,
                });
                x += margin * 2.0 + sep_w;
            }
            let chip_x = x;
            if let Some(id) = item_ids.get(index) {
                hits.push(ChipHit {
                    id: (*id).to_owned(),
                    left: chip_x.floor() as i32,
                    top: chip_y.floor() as i32,
                    right: (chip_x + chip.width).ceil() as i32,
                    bottom: (chip_y + chip_h).ceil() as i32,
                });
            }
            for mut op in chip.ops {
                translate_op(&mut op, chip_x, chip_y);
                ops.push(op);
            }
            x += chip.width;
        }
    }
    Some(Frame {
        width,
        height,
        ops,
        hits,
    })
}

// ---------------------------------------------------------------------------
// Overlay window thread
// ---------------------------------------------------------------------------

thread_local! {
    static OVERLAY: RefCell<Option<OverlayState>> = const { RefCell::new(None) };
    /// Main overlay HWND on this thread; messages before it is published fall through.
    static OVERLAY_HWND: Cell<isize> = const { Cell::new(0) };
}

struct DragState {
    start_cursor: (i32, i32),
    start_pos: (i32, i32),
    vertical: bool,
    min_axis: i32,
    max_axis: i32,
    moved: bool,
}

fn cursor_screen_pos() -> (i32, i32) {
    let mut point = POINT::default();
    // SAFETY: out-parameter is a valid POINT.
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    (point.x, point.y)
}

/// 拖动阈值（物理像素）：系统 `SM_CXDRAG`/`SM_CYDRAG`（默认 4px），读不到按 DIP 兜底。
fn drag_threshold(scale: f32, vertical: bool) -> i32 {
    let metric = if vertical { SM_CYDRAG } else { SM_CXDRAG };
    // SAFETY: pure system metric query.
    let sys = unsafe { GetSystemMetrics(metric) };
    if sys > 0 {
        sys
    } else {
        (4.0 * scale).round().max(1.0) as i32
    }
}

/// 任务栏轴向上窗口可停放的坐标范围（离任务栏边缘 8 逻辑 px）。
fn axis_limits(taskbar: Rect, size: (u32, u32), scale: f32, vertical: bool) -> (i32, i32) {
    let edge = (8.0 * scale).round().max(1.0) as i32;
    if vertical {
        let min = taskbar.top + edge;
        (min, (taskbar.bottom - edge - size.1 as i32).max(min))
    } else {
        let min = taskbar.left + edge;
        (min, (taskbar.right - edge - size.0 as i32).max(min))
    }
}

struct OverlayState {
    hwnd: HWND,
    hinstance: HINSTANCE,
    class_name: Vec<u16>,
    class_registered: bool,
    taskbar_created: u32,
    commands: Receiver<TaskbarCommand>,
    events: Sender<TaskbarEvent>,
    update: Option<TaskbarUpdate>,
    gfx: Gfx,
    window_size: (u32, u32),
    visual_key: Option<(TaskbarUpdate, bool)>,
    pos: (i32, i32),
    shown: bool,
    vertical: bool,
    drag: Option<DragState>,
    /// 当前帧各设备芯片的命中矩形（帧局部物理像素）。
    hits: Vec<ChipHit>,
    /// 当前悬停的芯片：`(设备 id, 屏幕矩形)`。
    hovered: Option<(String, (i32, i32, i32, i32))>,
    /// 已向系统登记 `WM_MOUSELEAVE` 追踪（离开后系统会清掉，需要重新登记）。
    mouse_tracked: bool,
}

impl OverlayState {
    fn create(
        commands: Receiver<TaskbarCommand>,
        events: Sender<TaskbarEvent>,
    ) -> Result<Self, TaskbarError> {
        let gfx = Gfx::new().map_err(TaskbarError::Graphics)?;
        let class = unique_class(OVERLAY_CLASS_PREFIX);
        let class_name = wide(&class);
        // SAFETY: window class registration on this thread; class_name is kept alive in Self.
        let (hwnd, hinstance) = unsafe {
            let module = GetModuleHandleW(None)
                .map_err(|error| TaskbarError::Window(format!("GetModuleHandleW: {error}")))?;
            let hinstance = HINSTANCE(module.0);
            // 类光标必须显式给箭头：hCursor 为 NULL 时系统在悬停时显示忙碌（等待）指针。
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let wndclass = WNDCLASSW {
                lpfnWndProc: Some(overlay_proc),
                hInstance: hinstance,
                hCursor: cursor,
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..std::mem::zeroed()
            };
            if RegisterClassW(&wndclass) == 0 {
                return Err(TaskbarError::Window(format!(
                    "RegisterClassW: {}",
                    windows::core::Error::from_thread()
                )));
            }
            let title = wide("VXE taskbar effect");
            let hwnd = match CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(hinstance),
                None,
            ) {
                Ok(hwnd) => hwnd,
                Err(error) => {
                    let _ = windows::Win32::UI::WindowsAndMessaging::UnregisterClassW(
                        PCWSTR(class_name.as_ptr()),
                        Some(hinstance),
                    );
                    return Err(TaskbarError::Window(format!(
                        "CreateWindowExW: {error}"
                    )));
                }
            };
            (hwnd, hinstance)
        };
        OVERLAY_HWND.with(|cell| cell.set(hwnd.0 as isize));
        let taskbar_name = wide("TaskbarCreated");
        // SAFETY: NUL-terminated string; window is live on this thread.
        let taskbar_created = unsafe { RegisterWindowMessageW(PCWSTR(taskbar_name.as_ptr())) };
        if taskbar_created != 0 {
            // SAFETY: optional filter struct is null; a failure only blocks elevated broadcasts.
            unsafe {
                let _ = ChangeWindowMessageFilterEx(
                    hwnd,
                    taskbar_created,
                    MSGFLT_ALLOW,
                    None,
                );
            }
        }
        // SAFETY: timer id is scoped to our live window and handled on this thread.
        let timer = unsafe { SetTimer(Some(hwnd), OVERLAY_TIMER_ID, OVERLAY_TIMER_MS, None) };
        if timer == 0 {
            // SAFETY: window just created by us; destroy it and unregister the class
            // before returning the error (state is not constructed, Drop will not run).
            unsafe {
                let _ = DestroyWindow(hwnd);
                let _ = windows::Win32::UI::WindowsAndMessaging::UnregisterClassW(
                    PCWSTR(class_name.as_ptr()),
                    Some(hinstance),
                );
            }
            OVERLAY_HWND.with(|cell| cell.set(0));
            return Err(TaskbarError::Window("SetTimer failed".to_owned()));
        }
        // SAFETY: second timer id scoped to the same owned window on this thread.
        unsafe {
            let _ = SetTimer(Some(hwnd), ZORDER_TIMER_ID, ZORDER_TIMER_MS, None);
        }
        Ok(Self {
            hwnd,
            hinstance,
            class_name,
            class_registered: true,
            taskbar_created,
            commands,
            events,
            update: None,
            gfx,
            window_size: (1, 1),
            visual_key: None,
            pos: (0, 0),
            shown: false,
            vertical: false,
            drag: None,
            hits: Vec::new(),
            hovered: None,
            mouse_tracked: false,
        })
    }

    fn emit(&self, event: TaskbarEvent) {
        let _ = self.events.send(event);
    }

    /// 切换悬停芯片，按需发出 `HoverLeave` / `HoverEnter`。
    fn set_hover(&mut self, next: Option<(String, (i32, i32, i32, i32))>) {
        if self.hovered == next {
            return;
        }
        if let Some((id, _)) = self.hovered.take() {
            self.emit(TaskbarEvent::HoverLeave { id });
        }
        if let Some((id, rect)) = &next {
            self.emit(TaskbarEvent::HoverEnter {
                id: id.clone(),
                rect: *rect,
            });
        }
        self.hovered = next;
    }

    /// 按当前光标位置与命中矩形重算悬停芯片（拖动中或隐藏时清空）。
    fn refresh_hover(&mut self) {
        if self.drag.is_some() || !self.shown {
            self.set_hover(None);
            return;
        }
        let (cx, cy) = cursor_screen_pos();
        let local_x = cx - self.pos.0;
        let local_y = cy - self.pos.1;
        let next = self.hits.iter().find(|hit| hit.contains(local_x, local_y)).map(|hit| {
            (
                hit.id.clone(),
                (
                    self.pos.0 + hit.left,
                    self.pos.1 + hit.top,
                    self.pos.0 + hit.right,
                    self.pos.1 + hit.bottom,
                ),
            )
        });
        self.set_hover(next);
    }

    /// 登记一次 `WM_MOUSELEAVE` 追踪；每次进入窗口只需登记一次。
    fn arm_mouse_leave(&mut self) {
        if self.mouse_tracked {
            return;
        }
        self.mouse_tracked = true;
        let mut track = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TRACKMOUSEEVENT_FLAGS(TME_LEAVE.0),
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: track is a valid TRACKMOUSEEVENT for the owned window on this thread.
        unsafe {
            let _ = TrackMouseEvent(&mut track);
        }
    }

    fn drain_commands(&mut self) -> bool {
        let mut latest: Option<TaskbarUpdate> = None;
        let mut shutdown = false;
        loop {
            match self.commands.try_recv() {
                Ok(TaskbarCommand::Update(update)) => latest = Some(*update),
                Ok(TaskbarCommand::Shutdown) => {
                    shutdown = true;
                    break;
                }
                Err(_) => break,
            }
        }
        if let Some(update) = latest {
            self.update = Some(update);
            self.revalidate(false);
        }
        !shutdown
    }

    fn hide(&mut self) {
        self.set_hover(None);
        self.mouse_tracked = false;
        if self.shown {
            self.shown = false;
            // SAFETY: owned top-level window.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn present(&self, pos: (i32, i32)) -> bool {
        let Some(surface) = self.gfx.surface.as_ref() else {
            return false;
        };
        let dst = POINT {
            x: pos.0,
            y: pos.1,
        };
        let size = SIZE {
            cx: self.window_size.0 as i32,
            cy: self.window_size.1 as i32,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: handles belong to this thread's surface; size matches the DIB.
        let ok = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                Some(self.gfx.screen),
                Some(&dst),
                Some(&size),
                Some(surface.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
        .is_ok();
        if ok {
            // SAFETY: owned window; SW_SHOWNOACTIVATE avoids stealing focus.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.ensure_above_taskbar();
        }
        ok
    }

    fn revalidate(&mut self, force_present: bool) {
        if self.drag.is_some() {
            return;
        }
        let Some(update) = self.update.clone() else {
            self.hide();
            return;
        };
        if !update.visible {
            self.hide();
            return;
        }
        let Some(state) = taskbar_state() else {
            self.hide();
            return;
        };
        if state.collapsed {
            self.hide();
            return;
        }
        if foreground_fullscreen() {
            self.hide();
            return;
        }
        self.vertical = state.vertical;
        let scale = (update.scale_percent.max(10) as f32) / 100.0;
        let visual_key = (update.clone(), state.vertical);
        let mut redrawn = false;
        if self.visual_key.as_ref() != Some(&visual_key) {
            let Some(frame) = build_frame(&mut self.gfx, &update, state.vertical) else {
                self.hide();
                return;
            };
            if !self.gfx.draw_frame(&frame) {
                self.hide();
                return;
            }
            self.window_size = (frame.width, frame.height);
            self.hits = frame.hits;
            self.visual_key = Some(visual_key);
            redrawn = true;
        }
        let size = (self.window_size.0 as i32, self.window_size.1 as i32);
        let pos = if state.vertical {
            place_vertical(
                state.taskbar,
                state.tray,
                &state.obstacles,
                size,
                scale,
                update.offset,
            )
        } else {
            place_horizontal(
                state.taskbar,
                state.tray,
                &state.obstacles,
                size,
                scale,
                update.offset,
            )
        };
        if force_present || redrawn || !self.shown || pos != self.pos {
            if self.present(pos) {
                self.pos = pos;
                self.shown = true;
            } else {
                self.hide();
            }
        }
        self.refresh_hover();
    }

    fn begin_drag(&mut self) {
        let Some(update) = self.update.as_ref() else {
            return;
        };
        let Some(state) = taskbar_state() else {
            return;
        };
        if !update.visible || !self.shown {
            return;
        }
        let scale = (update.scale_percent.max(10) as f32) / 100.0;
        let (min_axis, max_axis) =
            axis_limits(state.taskbar, self.window_size, scale, state.vertical);
        self.set_hover(None);
        self.drag = Some(DragState {
            start_cursor: cursor_screen_pos(),
            start_pos: self.pos,
            vertical: state.vertical,
            min_axis,
            max_axis,
            moved: false,
        });
        // SAFETY: owned window on this thread; polling timer keeps the drag alive even when
        // the non-foreground window cannot hold mouse capture outside its rect.
        unsafe {
            let _ = SetCapture(self.hwnd);
            let _ = SetTimer(Some(self.hwnd), DRAG_TIMER_ID, DRAG_TIMER_MS, None);
        }
    }

    fn drag_move(&mut self) {
        let Some(update) = self.update.as_ref() else {
            return;
        };
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let scale = (update.scale_percent.max(10) as f32) / 100.0;
        let (cx, cy) = cursor_screen_pos();
        let dx = cx - drag.start_cursor.0;
        let dy = cy - drag.start_cursor.1;
        let threshold = drag_threshold(scale, drag.vertical);
        if !drag.moved && dx.abs().max(dy.abs()) < threshold {
            return;
        }
        drag.moved = true;
        let delta = if drag.vertical { dy } else { dx };
        let start_axis = if drag.vertical {
            drag.start_pos.1
        } else {
            drag.start_pos.0
        };
        let new_axis = (start_axis + delta).clamp(drag.min_axis, drag.max_axis);
        let pos = if drag.vertical {
            (self.pos.0, new_axis)
        } else {
            (new_axis, self.pos.1)
        };
        if pos != self.pos {
            // SAFETY: owned layered window; move without resizing or changing z-order.
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    pos.0,
                    pos.1,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.pos = pos;
        }
    }

    fn end_drag(&mut self) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        // SAFETY: releases the capture/timer taken in begin_drag.
        unsafe {
            let _ = ReleaseCapture();
            let _ = KillTimer(Some(self.hwnd), DRAG_TIMER_ID);
        }
        if !drag.moved {
            // 短按视为点击命中的设备芯片（左键按住并移动仍是拖动）。
            let local_x = drag.start_cursor.0 - self.pos.0;
            let local_y = drag.start_cursor.1 - self.pos.1;
            if let Some(hit) = self.hits.iter().find(|hit| hit.contains(local_x, local_y)) {
                self.emit(TaskbarEvent::Click { id: hit.id.clone() });
            }
            self.refresh_hover();
            return;
        }
        let Some(update) = self.update.as_ref() else {
            return;
        };
        let scale = (update.scale_percent.max(10) as f32) / 100.0;
        let Some(state) = taskbar_state() else {
            return;
        };
        let size = (self.window_size.0 as i32, self.window_size.1 as i32);
        let default = if state.vertical {
            place_vertical(state.taskbar, state.tray, &state.obstacles, size, scale, 0).1
        } else {
            place_horizontal(state.taskbar, state.tray, &state.obstacles, size, scale, 0).0
        };
        let current = if state.vertical {
            self.pos.1
        } else {
            self.pos.0
        };
        let offset = ((current - default) as f32 / scale).round() as i32;
        if let Some(update) = self.update.as_mut() {
            update.offset = offset;
        }
        self.emit(TaskbarEvent::Dragged { offset });
        self.refresh_hover();
    }

    fn drag_tick(&mut self) {
        if self.drag.is_none() {
            // SAFETY: stops an orphaned drag timer on the owned window.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), DRAG_TIMER_ID);
            }
            return;
        }
        // SAFETY: GetAsyncKeyState is a side-effect-free key state query.
        let down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000 != 0;
        if down {
            self.drag_move();
        } else {
            self.end_drag();
        }
    }

    /// 任务栏被激活/前台变化（开始菜单、点击任务栏等）时会抬到覆盖窗之上；不先用
    /// `GetWindow`/`EnumWindows` 判断当前次序：任务栏刚被激活的瞬间这些枚举拿不到
    /// 任务栏窗口，判断会失效。由 Z 序巡检重放分层内容后调用。
    fn ensure_above_taskbar(&self) {
        if !self.shown {
            return;
        }
        // SAFETY: owned layered window; only z-order is adjusted.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }
}

impl Drop for OverlayState {
    fn drop(&mut self) {
        // SAFETY: window is already destroyed or being torn down on its own thread.
        if self.class_registered {
            self.class_registered = false;
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::UnregisterClassW(
                    PCWSTR(self.class_name.as_ptr()),
                    Some(self.hinstance),
                );
            }
        }
    }
}

fn overlay_thread(
    commands: Receiver<TaskbarCommand>,
    events: Sender<TaskbarEvent>,
    ready: Sender<Result<isize, TaskbarError>>,
) {
    let state = match OverlayState::create(commands, events) {
        Ok(state) => state,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let hwnd = state.hwnd.0 as isize;
    OVERLAY.with(|slot| *slot.borrow_mut() = Some(state));
    let _ = ready.send(Ok(hwnd));

    let mut message = MSG::default();
    loop {
        // SAFETY: `message` is a valid MSG; (None, 0, 0) retrieves all thread messages.
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == 0 || result.0 == -1 {
            break;
        }
        // SAFETY: standard dispatch for the retrieved message.
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    let taken = OVERLAY.with(|slot| slot.borrow_mut().take());
    drop(taken);
    OVERLAY_HWND.with(|cell| cell.set(0));
}

unsafe extern "system" fn overlay_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let main_hwnd = OVERLAY_HWND.with(|cell| cell.get());
    if hwnd.0 as isize != main_hwnd {
        // Creation-time messages before OVERLAY_HWND is set: plain default handling (no quit).
        // SAFETY: generic default window procedure.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_DESTROY {
        // SAFETY: PostQuitMessage is safe on the window thread.
        unsafe {
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    let taken = OVERLAY.with(|slot| slot.borrow_mut().take());
    let Some(mut state) = taken else {
        // SAFETY: default handling while no state is installed (teardown/reentrancy).
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    let mut keep = true;
    let result = if state.taskbar_created != 0 && msg == state.taskbar_created {
        state.revalidate(true);
        LRESULT(0)
    } else {
        match msg {
            WM_CLOSE => {
                // SAFETY: owned window; WM_DESTROY then posts WM_QUIT.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                keep = false;
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == OVERLAY_TIMER_ID => {
                state.revalidate(false);
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == ZORDER_TIMER_ID => {
                // 开始菜单/快速设置等系统界面弹出时，任务栏会临时盖住分层覆盖窗，
                // 仅调 SetWindowPos 无法把已置顶的覆盖窗抬回；重放一次分层内容可恢复。
                if state.shown && !state.present(state.pos) {
                    state.hide();
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == DRAG_TIMER_ID => {
                state.drag_tick();
                LRESULT(0)
            }
            WM_APP_WAKE => {
                if !state.drain_commands() {
                    // SAFETY: owned window; destroy triggers WM_DESTROY/WM_QUIT.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    keep = false;
                }
                LRESULT(0)
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
                state.revalidate(false);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                state.begin_drag();
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if state.drag.is_some() {
                    state.drag_move();
                } else {
                    state.refresh_hover();
                    state.arm_mouse_leave();
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                state.mouse_tracked = false;
                state.set_hover(None);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                state.end_drag();
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                if state.drag.is_some() {
                    // 非前台窗口的捕获本就不可靠；按键仍按住时交给轮询继续拖，松开才收尾。
                    // SAFETY: side-effect-free key state query.
                    let down =
                        unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000 != 0;
                    if !down {
                        state.end_drag();
                    }
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                state.emit(TaskbarEvent::RightClick);
                LRESULT(0)
            }
            _ => {
                // SAFETY: default handling for messages we do not consume.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
    };
    if keep {
        OVERLAY.with(|slot| *slot.borrow_mut() = Some(state));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use vxe_core::ui_logic::{BandColors, BatteryBand};
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
        D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
        D2D1_RENDER_TARGET_USAGE_NONE, D2D1CreateFactory, ID2D1Factory,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_WEIGHT_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, CreateCompatibleDC, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, HGDIOBJ, SelectObject,
    };

    const MONITOR: Rect = Rect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };

    #[test]
    fn horizontal_placement_hugs_the_tray_left_edge_and_clamps() {
        let taskbar = Rect {
            top: 1040,
            ..MONITOR
        };
        let tray = Rect {
            left: 1500,
            top: 1040,
            right: 1900,
            bottom: 1080,
        };
        // 右缘贴托盘区左缘 −8：x = 1500 − 8 − 120 = 1372；垂直居中 y = 1040 + (40−38)/2 = 1041。
        assert_eq!(
            place_horizontal(taskbar, Some(tray), &[], (120, 38), 1.0, 0),
            (1372, 1041)
        );
        // 读不到托盘区用任务栏右缘。
        assert_eq!(
            place_horizontal(taskbar, None, &[], (120, 38), 1.0, 0),
            (1792, 1041)
        );
        // 内容过宽夹到任务栏左缘 +8。
        assert_eq!(
            place_horizontal(taskbar, Some(tray), &[], (1600, 38), 1.0, 0),
            (8, 1041)
        );
        // DPI 125%：gap 8×1.25 = 10。
        assert_eq!(
            place_horizontal(taskbar, Some(tray), &[], (120, 48), 1.25, 0),
            (1370, 1036)
        );
    }

    #[test]
    fn horizontal_placement_skips_deskband_obstacles_and_applies_offset() {
        // 本机实测布局：置顶任务栏 1920×40，托盘区左缘 1592，联想电源管理 deskband 1530..1592。
        let taskbar = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 40,
        };
        let tray = Rect {
            left: 1592,
            top: 0,
            right: 1920,
            bottom: 40,
        };
        let deskband = Rect {
            left: 1530,
            top: 5,
            right: 1592,
            bottom: 35,
        };
        // 初始 1592−8−135=1449..1584 压住 deskband → 左移到 1530−8−135=1387..1522。
        assert_eq!(
            place_horizontal(taskbar, Some(tray), &[deskband], (135, 38), 1.0, 0),
            (1387, 1)
        );
        // 第二块贴片紧邻第一块时逐片跳过：anchor 1530 的候选压住 1450..1530 → 移到 1450 左侧。
        let second = Rect {
            left: 1450,
            top: 5,
            right: 1530,
            bottom: 35,
        };
        assert_eq!(
            place_horizontal(taskbar, Some(tray), &[deskband, second], (135, 38), 1.0, 0),
            (1450 - 8 - 135, 1)
        );
        // 不在同一垂直带的贴片不避让（与任务栏无交集）。
        let elsewhere = Rect {
            left: 1500,
            top: 100,
            right: 1592,
            bottom: 130,
        };
        assert_eq!(
            place_horizontal(taskbar, Some(tray), &[elsewhere], (135, 38), 1.0, 0),
            (1449, 1)
        );
        // 拖动偏移：负值左移、正值右移，均夹在任务栏 [-8px] 内。
        assert_eq!(
            place_horizontal(taskbar, Some(tray), &[deskband], (135, 38), 1.0, -60),
            (1327, 1)
        );
        assert_eq!(
            place_horizontal(taskbar, Some(tray), &[deskband], (135, 38), 1.0, 2000),
            (1920 - 8 - 135, 1)
        );
        assert_eq!(
            place_horizontal(taskbar, Some(tray), &[deskband], (135, 38), 1.0, -2000),
            (8, 1)
        );
    }

    #[test]
    fn vertical_placement_hugs_the_tray_top_edge_and_centers() {
        let taskbar = Rect {
            left: 0,
            top: 0,
            right: 62,
            bottom: 1080,
        };
        let tray = Rect {
            left: 0,
            top: 900,
            right: 62,
            bottom: 1060,
        };
        // 下缘贴托盘区上缘 −8：y = 900 − 8 − 200 = 692；水平居中 x = (62−29)/2 = 16。
        assert_eq!(
            place_vertical(taskbar, Some(tray), &[], (29, 200), 1.0, 0),
            (16, 692)
        );
        assert_eq!(
            place_vertical(taskbar, None, &[], (29, 200), 1.0, 0),
            (16, 872)
        );
        // 过高夹到任务栏上缘 +8。
        assert_eq!(
            place_vertical(taskbar, Some(tray), &[], (29, 1200), 1.0, 0),
            (16, 8)
        );
        // 纵向贴片（托盘上方 820..900）逐片上移避让，拖动偏移夹在任务栏内。
        let band = Rect {
            left: 10,
            top: 820,
            right: 52,
            bottom: 900,
        };
        assert_eq!(
            place_vertical(taskbar, Some(tray), &[band], (29, 200), 1.0, 0),
            (16, 820 - 8 - 200)
        );
        assert_eq!(
            place_vertical(taskbar, Some(tray), &[band], (29, 200), 1.0, 40),
            (16, 820 - 8 - 200 + 40)
        );
        assert_eq!(
            place_vertical(taskbar, Some(tray), &[band], (29, 200), 1.0, 5000),
            (16, 1080 - 8 - 200)
        );
    }

    fn probe_dc_target(
        target: &ID2D1DCRenderTarget,
        dc: HDC,
        width: i32,
        height: i32,
    ) -> (*mut u8, HGDIOBJ, HGDIOBJ, HDC) {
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
        let mut bits: *mut c_void = ptr::null_mut();
        let bitmap = unsafe {
            CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        }
        .unwrap();
        let bitmap = HGDIOBJ(bitmap.0);
        let old = unsafe { SelectObject(dc, bitmap) };
        let rect = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        unsafe {
            target.BindDC(dc, &rect).expect("bind");
        }
        (bits.cast::<u8>(), old, bitmap, dc)
    }

    #[test]
    fn d2d_dc_render_target_keeps_premultiplied_alpha() {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .expect("D2D factory");
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let target = factory
                .CreateDCRenderTarget(&props)
                .expect("DC render target");
            let width = 32i32;
            let height = 16i32;
            let screen = CreateCompatibleDC(None);
            let (bits, old, bitmap, screen) = probe_dc_target(&target, screen, width, height);
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            let brush = target
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 0.5,
                        g: 0.0,
                        b: 0.0,
                        a: 0.5,
                    },
                    None,
                )
                .expect("brush");
            let r = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: 8.0,
                bottom: 8.0,
            };
            target.FillRectangle(&r, &brush);
            target.EndDraw(None, None).expect("end");
            let pixels = std::slice::from_raw_parts(bits, (width * height * 4) as usize);
            assert!((126..=128).contains(&pixels[3]), "premultiplied alpha: {pixels:?}");
            assert!((63..=64).contains(&pixels[2]), "premultiplied blue: {pixels:?}");
            let empty = (8 * width * 4 + 16 * 4) as usize;
            assert_eq!(pixels[empty + 3], 0, "clear stays transparent");
            let _ = SelectObject(screen, old);
            let _ = DeleteObject(bitmap);
            let _ = DeleteDC(screen);
        }
    }

    fn sample_update(style: TaskbarStyle, empty: bool) -> TaskbarUpdate {
        let item = |id: &str, icon: &str, level: Option<u8>, charging: bool| TaskbarItem {
            id: id.to_owned(),
            label: format!("设备 {id}"),
            icon: icon.to_owned(),
            level,
            charging,
            link: "2.4G".to_owned(),
            colors: BandColors::FACTORY,
        };
        TaskbarUpdate {
            visible: true,
            empty,
            style,
            color: TaskbarColor::Color,
            scale_percent: 100,
            offset: 0,
            good: 80,
            warn: 20,
            items: if empty {
                Vec::new()
            } else {
                vec![
                    item("mouse", "mouse", Some(86), false),
                    item("keyboard", "keyboard", Some(42), true),
                ]
            },
            brand: if empty {
                Some(BrandIcon {
                    side: 4,
                    rgba: [0x3c, 0xe2, 0x8a, 255].repeat(16),
                })
            } else {
                None
            },
        }
    }

    #[test]
    fn build_and_draw_covers_all_styles_orientations_and_empty() {
        let mut gfx = Gfx::new().expect("gfx");
        for style in [TaskbarStyle::Value, TaskbarStyle::Fill, TaskbarStyle::Ring] {
            for vertical in [false, true] {
                let update = sample_update(style, false);
                let frame = build_frame(&mut gfx, &update, vertical).expect("frame");
                assert!(frame.width as i32 > 0 && frame.height as i32 > 0);
                // 数值样式以两段电量文字为锚点，填充/环形以 20px 图标为锚点。
                let anchors: Vec<(f32, f32)> = frame
                    .ops
                    .iter()
                    .filter_map(|op| match op {
                        DrawOp::Text { x, y, .. } => Some((*x, *y)),
                        DrawOp::Image { x, y, w, .. } if (*w - 20.0).abs() < 0.01 => Some((*x, *y)),
                        _ => None,
                    })
                    .collect();
                assert_eq!(anchors.len(), 2, "{style:?} vertical={vertical}");
                if vertical {
                    assert!(
                        anchors[1].1 > anchors[0].1,
                        "vertical chips stack down {style:?}"
                    );
                } else {
                    assert_eq!(frame.height, 38, "horizontal row height {style:?}");
                    assert!(
                        anchors[1].0 > anchors[0].0,
                        "horizontal chips flow right {style:?}"
                    );
                }
                assert!(gfx.draw_frame(&frame), "draw {style:?} vertical={vertical}");
                let surface = gfx.surface.as_ref().unwrap();
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        surface.bits.cast::<u8>(),
                        (surface.width * surface.height * 4) as usize,
                    )
                };
                let solid = bytes.as_chunks::<4>().0.iter().filter(|pixel| pixel[3] > 200).count();
                assert!(solid > 50, "{style:?} vertical={vertical} produced too few pixels");
            }
        }
        let empty = sample_update(TaskbarStyle::Value, true);
        for vertical in [false, true] {
            let frame = build_frame(&mut gfx, &empty, vertical).expect("empty frame");
            assert!(frame.width as i32 > 0 && frame.height as i32 > 0);
            assert!(gfx.draw_frame(&frame));
        }
    }

    #[test]
    fn chip_hits_follow_layout_and_skip_empty_chip() {
        let mut gfx = Gfx::new().expect("gfx");
        for style in [TaskbarStyle::Value, TaskbarStyle::Fill, TaskbarStyle::Ring] {
            for vertical in [false, true] {
                let update = sample_update(style, false);
                let frame = build_frame(&mut gfx, &update, vertical).expect("frame");
                assert_eq!(frame.hits.len(), 2, "{style:?} vertical={vertical}");
                assert_eq!(frame.hits[0].id, "mouse");
                assert_eq!(frame.hits[1].id, "keyboard");
                let (a, b) = (&frame.hits[0], &frame.hits[1]);
                for hit in [a, b] {
                    assert!(hit.left >= 0 && hit.top >= 0, "{style:?} {hit:?}");
                    assert!(
                        hit.right <= frame.width as i32 && hit.bottom <= frame.height as i32,
                        "{style:?} {hit:?} outside {}x{}",
                        frame.width,
                        frame.height
                    );
                }
                if vertical {
                    assert!(b.top >= a.bottom, "{style:?} vertical chips overlap");
                } else {
                    assert!(b.left >= a.right, "{style:?} horizontal chips overlap");
                }
                let (ax, ay) = ((a.left + a.right) / 2, (a.top + a.bottom) / 2);
                assert!(a.contains(ax, ay));
                assert!(!a.contains(b.left, b.top));
                assert!(b.contains(b.left, b.top));
            }
        }
        let empty = sample_update(TaskbarStyle::Value, true);
        let frame = build_frame(&mut gfx, &empty, false).expect("empty frame");
        assert!(frame.hits.is_empty(), "empty chip is not hoverable");
    }

    #[test]
    fn accent_color_respects_taskbar_color_mode() {
        let mut update = sample_update(TaskbarStyle::Value, false);
        let low = TaskbarItem {
            id: "low".to_owned(),
            label: "low".to_owned(),
            icon: "mouse".to_owned(),
            level: Some(10),
            charging: false,
            link: "2.4G".to_owned(),
            colors: BandColors::FACTORY,
        };
        let charging = TaskbarItem {
            charging: true,
            level: Some(50),
            ..low.clone()
        };
        assert_eq!(accent_color(&low, &update), ColorKey::Red.rgb());
        assert_eq!(accent_color(&charging, &update), BLUE);
        let mut custom = TaskbarItem {
            level: Some(60),
            ..low.clone()
        };
        custom.colors = BandColors::FACTORY.with(BatteryBand::Mid, ColorKey::Amber);
        assert_eq!(accent_color(&custom, &update), ColorKey::Amber.rgb());
        update.color = TaskbarColor::White;
        assert_eq!(accent_color(&low, &update), [255, 255, 255]);
        assert_eq!(accent_color(&charging, &update), [255, 255, 255]);
        update.color = TaskbarColor::Black;
        assert_eq!(accent_color(&low, &update), [0, 0, 0]);
        assert_eq!(accent_color(&charging, &update), [0, 0, 0]);
    }

    #[test]
    fn overlay_thread_starts_and_stops() {
        let (handle, _events) = match start() {
            Ok(pair) => pair,
            Err(error) => panic!("overlay start failed on this desktop: {error}"),
        };
        handle.shutdown();
    }

    #[test]
    fn dwrite_measures_ink_and_advance_for_value_text() {
        unsafe {
            let factory: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).expect("dwrite");
            let format = factory
                .CreateTextFormat(
                    w!("Microsoft YaHei UI"),
                    None::<&IDWriteFontCollection>,
                    DWRITE_FONT_WEIGHT_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    13.0,
                    w!("zh-cn"),
                )
                .expect("format");
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING).unwrap();
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR).unwrap();
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP).unwrap();
            let utf16: Vec<u16> = "90%".encode_utf16().collect();
            let layout = factory.CreateTextLayout(&utf16, &format, 400.0, 60.0).unwrap();
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics).unwrap();
            assert!(metrics.width > 20.0 && metrics.width < 40.0, "advance {}", metrics.width);
            let d2d: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();
            let scratch = Scratch::new(&d2d).unwrap();
            let (left, top, width, height) = scratch.measure_ink(&layout);
            assert!(left > -2.0 && left < 6.0, "ink left {left}");
            assert!(top > -2.0 && top < 14.0, "ink top {top}");
            assert!(width > 8.0 && width < metrics.width + 2.0, "ink width {width}");
            assert!(height > 8.0 && height < 16.0, "ink height {height}");
        }
    }
}
