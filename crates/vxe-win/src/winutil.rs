#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskbarEdge {
    Top,
    Bottom,
    Left,
    Right,
}

pub fn taskbar_edge(monitor: Rect, work: Rect) -> TaskbarEdge {
    if monitor.bottom - work.bottom > 2 {
        TaskbarEdge::Bottom
    } else if work.top - monitor.top > 2 {
        TaskbarEdge::Top
    } else if work.left - monitor.left > 2 {
        TaskbarEdge::Left
    } else if monitor.right - work.right > 2 {
        TaskbarEdge::Right
    } else {
        TaskbarEdge::Bottom
    }
}

pub fn anchor_for_rect(
    rect: Rect,
    width: i32,
    height: i32,
    gap: i32,
    monitor: Rect,
    work: Rect,
) -> (i32, i32) {
    let cx = (rect.left + rect.right) / 2;
    let cy = (rect.top + rect.bottom) / 2;
    let (mut x, mut y) = match taskbar_edge(monitor, work) {
        TaskbarEdge::Bottom => (cx - width / 2, rect.top - height - gap),
        TaskbarEdge::Top => (cx - width / 2, rect.bottom + gap),
        TaskbarEdge::Left => (rect.right + gap, cy - height / 2),
        TaskbarEdge::Right => (rect.left - width - gap, cy - height / 2),
    };
    x = x.max(work.left + 4).min(work.right - width - 4);
    y = y.max(work.top + 4).min(work.bottom - height - 4);
    (x, y)
}

/// Cursor-anchored placement for the tray overflow case: centred on the
/// cursor horizontally and kept just inside the work area for the taskbar edge.
pub fn anchor_for_cursor(
    cursor: (i32, i32),
    width: i32,
    height: i32,
    gap: i32,
    monitor: Rect,
    work: Rect,
) -> (i32, i32) {
    let (cx, cy) = cursor;
    let (mut x, mut y) = match taskbar_edge(monitor, work) {
        TaskbarEdge::Bottom => (cx - width / 2, work.bottom - height - gap),
        TaskbarEdge::Top => (cx - width / 2, work.top + gap),
        TaskbarEdge::Left => (work.left + gap, cy - height / 2),
        TaskbarEdge::Right => (work.right - width - gap, cy - height / 2),
    };
    x = x.max(work.left + 4).min(work.right - width - 4);
    y = y.max(work.top + 4).min(work.bottom - height - 4);
    (x, y)
}

#[cfg(windows)]
pub fn monitor_and_work_area_for_point(x: i32, y: i32) -> Option<(Rect, Rect)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };

    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: monitor/point are plain Win32 values; `info` is a valid out-parameter
    // whose cbSize is initialized as required by GetMonitorInfoW.
    let ok = unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info)
    };
    ok.as_bool().then_some((
        Rect {
            left: info.rcMonitor.left,
            top: info.rcMonitor.top,
            right: info.rcMonitor.right,
            bottom: info.rcMonitor.bottom,
        },
        Rect {
            left: info.rcWork.left,
            top: info.rcWork.top,
            right: info.rcWork.right,
            bottom: info.rcWork.bottom,
        },
    ))
}

/// Windows 应用主题（设置 → 个性化 → 颜色 → 应用模式）；读不到时 None。
pub fn system_apps_light() -> Option<bool> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE};

    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(
            r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            KEY_QUERY_VALUE,
        )
        .and_then(|key| key.get_value::<u32, _>("AppsUseLightTheme"))
        .ok()
        .map(|value| value != 0)
}

/// Windows 任务栏主题（`SystemUsesLightTheme`）；读不到时 None。
pub fn system_taskbar_light() -> Option<bool> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE};

    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(
            r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            KEY_QUERY_VALUE,
        )
        .and_then(|key| key.get_value::<u32, _>("SystemUsesLightTheme"))
        .ok()
        .map(|value| value != 0)
}

/// 用系统默认浏览器直接打开固定链接（只允许 http/https，不拼接任何参数）。
///
/// 不走 ShellExecuteW：在界面线程回调里它可能因 DDE / 关联对话框阻塞整个
/// 消息循环导致 VXE 卡死；直接拉起独立进程交给系统协议处理器。
#[cfg(windows)]
pub fn open_url(url: &str) -> bool {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return false;
    }
    std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn()
        .is_ok()
        || std::process::Command::new("explorer.exe").arg(url).spawn().is_ok()
}

#[cfg(not(windows))]
pub fn open_url(_url: &str) -> bool {
    false
}

/// 在系统资源管理器中打开并选中指定文件。
#[cfg(windows)]
pub fn reveal_in_explorer(path: &std::path::Path) -> bool {
    use std::os::windows::process::CommandExt;
    let mut command = std::process::Command::new("explorer.exe");
    command.raw_arg(format!("/select,\"{}\"", path.display()));
    command.spawn().is_ok()
}

#[cfg(not(windows))]
pub fn reveal_in_explorer(_path: &std::path::Path) -> bool {
    false
}

#[cfg(test)]
mod open_url_tests {
    use super::open_url;

    #[test]
    fn open_url_only_accepts_http_links() {
        assert!(!open_url(""));
        assert!(!open_url("file:///C:/Windows/System32/calc.exe"));
        assert!(!open_url("javascript:alert(1)"));
        assert!(!open_url("cmd://calc"));
    }
}

/// 日志头里的系统标识：注册表读 Windows 产品名/版本，读不到退回架构说明。
pub fn os_version_string() -> String {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE};
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "x86" => "x86",
        other => other,
    };
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            KEY_QUERY_VALUE,
        )
        .ok()
        .and_then(|key| {
            let product = key.get_value::<String, _>("ProductName").ok()?;
            let build = key.get_value::<String, _>("CurrentBuildNumber").unwrap_or_default();
            let display = key
                .get_value::<String, _>("DisplayVersion")
                .ok()
                .or_else(|| key.get_value::<String, _>("ReleaseId").ok())
                .unwrap_or_default();
            Some(if display.is_empty() {
                format!("{product} (Build {build}) {arch}")
            } else {
                format!("{product} {display} (Build {build}) {arch}")
            })
        })
        .unwrap_or_else(|| format!("Windows ({arch})"))
}

/// 当前光标屏幕坐标（物理像素）。
#[cfg(windows)]
pub fn cursor_pos() -> Option<(i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut point = POINT::default();
    // SAFETY: GetCursorPos writes one POINT into a valid out-parameter.
    unsafe { GetCursorPos(&mut point).ok()? };
    Some((point.x, point.y))
}

#[cfg(windows)]
pub fn primary_screen_size() -> (i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    // SAFETY: GetSystemMetrics is a pure query with no pointer arguments.
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

pub fn notification_area_rect() -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW, GetWindowRect};
    use windows::core::w;
    // SAFETY: Explorer class names are terminated and each out pointer is valid until return.
    unsafe {
        let taskbar = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
        let area = FindWindowExW(Some(taskbar), None, w!("TrayNotifyWnd"), None).ok()?;
        let mut rect = RECT::default();
        GetWindowRect(area, &mut rect).ok()?;
        Some((rect.left, rect.top, rect.right, rect.bottom))
    }
}

/// 桌面窗口（Progman / WorkerW / 桌面图标宿主）不是全屏应用：点击桌面、刷新或显示桌面时
/// 前台就是它，不能因此把任务栏效果当成全屏隐藏。
#[cfg(windows)]
fn desktop_window(window: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetDesktopWindow, GetShellWindow,
    };
    // SAFETY: window handle comes from the OS; class buffer is valid for the call.
    unsafe {
        if window == GetDesktopWindow() || window == GetShellWindow() {
            return true;
        }
        let mut class = [0u16; 32];
        let len = GetClassNameW(window, &mut class).max(0) as usize;
        is_desktop_class(&String::from_utf16_lossy(&class[..len]))
    }
}

fn is_desktop_class(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW" | "SHELLDLL_DefView")
}

/// 前台窗口是否全屏覆盖了它所在的显示器（全屏游戏 / 视频时隐藏任务栏效果）。
///
/// 普通最大化窗口不会覆盖到显示器底边（工作区在任务栏上方留出空间），
/// 所以只有真正铺满整个显示器的窗口才算全屏；桌面窗口不算全屏。
#[cfg(windows)]
pub fn foreground_fullscreen() -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetForegroundWindow, GetWindowRect};
    use windows::core::w;
    // SAFETY: window handles are queried; rect is a valid out-parameter.
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() || desktop_window(foreground) {
            return false;
        }
        if let Ok(shell) = FindWindowW(w!("Shell_TrayWnd"), None)
            && foreground == shell
        {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(foreground, &mut rect).is_err() {
            return false;
        }
        let Some((monitor, _)) = monitor_and_work_area_for_point(rect.left, rect.top) else {
            return false;
        };
        covers_monitor(
            Rect {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            },
            monitor,
        )
    }
}

/// 窗口矩形是否覆盖了整个显示器（用于判定全屏）。
#[must_use]
pub fn covers_monitor(window: Rect, monitor: Rect) -> bool {
    window.left <= monitor.left
        && window.top <= monitor.top
        && window.right >= monitor.right
        && window.bottom >= monitor.bottom
}

/// 主屏任务栏矩形（`Shell_TrayWnd`，物理像素）。
// shortcut: 只读主屏 Shell_TrayWnd；Win10 副屏 Shell_SecondaryTrayWnd 不处理，后续需要再扩。
#[cfg(windows)]
pub fn taskbar_rect() -> Option<Rect> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect};
    use windows::core::w;
    // SAFETY: class name is NUL-terminated and the out rect is valid for the call.
    unsafe {
        let taskbar = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
        let mut rect = RECT::default();
        GetWindowRect(taskbar, &mut rect).ok()?;
        Some(Rect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        })
    }
}

/// 任务栏形态：任务栏矩形、托盘区矩形、需避让的第三方贴片矩形、横向/纵向、自动隐藏收起判定。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskbarState {
    pub taskbar: Rect,
    pub tray: Option<Rect>,
    /// 任务栏上贴着托盘的第三方贴片（如联想电源管理 deskband）；效果窗默认位置会逐片左移避让。
    pub obstacles: Vec<Rect>,
    pub vertical: bool,
    /// 任务栏厚度 ≤ 4px 视为自动隐藏收起（此时隐藏任务栏效果窗）。
    pub collapsed: bool,
}

/// 读取主屏任务栏状态；任务栏不存在（explorer 重启间隙）时返回 `None`。
#[cfg(windows)]
pub fn taskbar_state() -> Option<TaskbarState> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW, GetWindowRect};
    use windows::core::w;
    // SAFETY: Explorer class names are NUL-terminated and each out rect is valid.
    unsafe {
        let taskbar_window = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
        let mut rect = RECT::default();
        GetWindowRect(taskbar_window, &mut rect).ok()?;
        let taskbar = Rect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        let tray = FindWindowExW(Some(taskbar_window), None, w!("TrayNotifyWnd"), None)
            .ok()
            .and_then(|area| {
                let mut tray_rect = RECT::default();
                GetWindowRect(area, &mut tray_rect)
                    .ok()
                    .map(|_| Rect {
                        left: tray_rect.left,
                        top: tray_rect.top,
                        right: tray_rect.right,
                        bottom: tray_rect.bottom,
                    })
            });
        let obstacles = taskbar_obstacles(taskbar_window);
        let vertical = taskbar.height() > taskbar.width();
        let thickness = if vertical {
            taskbar.width()
        } else {
            taskbar.height()
        };
        Some(TaskbarState {
            taskbar,
            tray,
            obstacles,
            vertical,
            collapsed: thickness <= 4,
        })
    }
}

/// `ReBarWindow32` 下除运行中应用列表（`MSTaskSwWClass` / `MSTaskListWClass`）外的可见子窗口，
/// 即任务栏上的第三方贴片/工具栏（本机实测联想电源管理为 `MgrDeskBandClass`）。
#[cfg(windows)]
fn taskbar_obstacles(taskbar_window: windows::Win32::Foundation::HWND) -> Vec<Rect> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetClassNameW, GetWindowRect, IsWindowVisible,
    };
    use windows::core::w;
    let mut obstacles = Vec::new();
    // SAFETY: handles come from the live taskbar; out rects/buffers are valid for each call.
    unsafe {
        let Ok(rebar) = FindWindowExW(Some(taskbar_window), None, w!("ReBarWindow32"), None) else {
            return obstacles;
        };
        // 用 FindWindowExW 逐个子窗枚举：GetWindow(GW_CHILD/GW_HWNDNEXT) 在开始菜单打开、
        // 窗口最小化/最大化等任务栏重排瞬间会瞬时返回空，避让列表变空会导致效果窗跳位。
        let mut child = FindWindowExW(Some(rebar), None, None::<&windows::core::PCWSTR>, None);
        while let Ok(current) = child {
            let mut class = [0u16; 64];
            let len = GetClassNameW(current, &mut class).max(0) as usize;
            let class = String::from_utf16_lossy(&class[..len]);
            let is_task_list = class == "MSTaskSwWClass" || class == "MSTaskListWClass";
            if !is_task_list && IsWindowVisible(current).as_bool() {
                let mut rect = RECT::default();
                if GetWindowRect(current, &mut rect).is_ok() {
                    let rect = Rect {
                        left: rect.left,
                        top: rect.top,
                        right: rect.right,
                        bottom: rect.bottom,
                    };
                    if rect.width() > 0 && rect.height() > 0 {
                        obstacles.push(rect);
                    }
                }
            }
            child = FindWindowExW(Some(rebar), Some(current), None::<&windows::core::PCWSTR>, None);
        }
    }
    obstacles
}

/// Native HMONITOR handle under a physical screen point (matches GPUI `DisplayId`).
#[cfg(windows)]
pub fn monitor_id_for_point(x: i32, y: i32) -> Option<u64> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};

    // SAFETY: MonitorFromPoint is a pure query with plain values in/out.
    let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    (!monitor.is_invalid()).then_some(monitor.0 as u64)
}

pub fn scale_for_point(x: i32, y: i32) -> f32 {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (mut x_dpi, mut y_dpi) = (0, 0);
    // SAFETY: The monitor handle comes from Win32 and both DPI out pointers are valid.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x_dpi, &mut y_dpi).is_ok() && x_dpi > 0
        {
            return x_dpi as f32 / 96.0;
        }
    }
    system_scale_factor()
}

/// System DPI scale (`GetDpiForSystem / 96`), falling back to `1.0`.
#[cfg(windows)]
pub fn system_scale_factor() -> f32 {
    use windows::Win32::UI::HiDpi::GetDpiForSystem;

    // SAFETY: GetDpiForSystem is a pure query with no pointer arguments.
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

#[cfg(test)]
mod tests {
    use super::{Rect, TaskbarEdge, anchor_for_rect, taskbar_edge};

    const MONITOR: Rect = Rect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };

    #[test]
    fn taskbar_edge_follows_the_work_area_inset() {
        assert_eq!(
            taskbar_edge(
                MONITOR,
                Rect {
                    right: 1920,
                    bottom: 1040,
                    ..MONITOR
                }
            ),
            TaskbarEdge::Bottom
        );
        assert_eq!(
            taskbar_edge(
                MONITOR,
                Rect {
                    top: 40,
                    right: 1920,
                    bottom: 1080,
                    ..MONITOR
                }
            ),
            TaskbarEdge::Top
        );
        assert_eq!(
            taskbar_edge(
                MONITOR,
                Rect {
                    left: 40,
                    right: 1920,
                    bottom: 1080,
                    ..MONITOR
                }
            ),
            TaskbarEdge::Left
        );
        assert_eq!(
            taskbar_edge(
                MONITOR,
                Rect {
                    right: 1880,
                    bottom: 1080,
                    ..MONITOR
                }
            ),
            TaskbarEdge::Right
        );
        // 没有任务栏（工作区 == 显示器）时按底部处理。
        assert_eq!(taskbar_edge(MONITOR, MONITOR), TaskbarEdge::Bottom);
    }

    #[test]
    fn anchor_above_bottom_taskbar_clamps_to_four_px() {
        let work = Rect {
            right: 1920,
            bottom: 1040,
            ..MONITOR
        };
        let tray_icon = Rect {
            left: 1800,
            top: 1030,
            right: 1830,
            bottom: 1060,
        };
        // cx=1815 → 1665 会被右边界 1920-300-4=1616 夹住；y=1030-200-8=822 不动。
        assert_eq!(
            anchor_for_rect(tray_icon, 300, 200, 8, MONITOR, work),
            (1616, 822)
        );
    }

    #[test]
    fn anchor_below_top_taskbar_keeps_four_px_gap() {
        let work = Rect {
            top: 40,
            right: 1920,
            bottom: 1080,
            ..MONITOR
        };
        let tray_icon = Rect {
            left: 900,
            top: 0,
            right: 930,
            bottom: 30,
        };
        // y=30+6=36 被工作区上沿 40+4=44 夹住。
        assert_eq!(
            anchor_for_rect(tray_icon, 200, 100, 6, MONITOR, work),
            (815, 44)
        );
    }

    #[test]
    fn anchor_beside_right_taskbar_uses_rect_side() {
        let work = Rect {
            right: 1880,
            bottom: 1080,
            ..MONITOR
        };
        let tray_icon = Rect {
            left: 1900,
            top: 500,
            right: 1920,
            bottom: 530,
        };
        // x=1900-200-6=1694 被右边界 1880-200-4=1676 夹住；y=515-50=465。
        assert_eq!(
            anchor_for_rect(tray_icon, 200, 100, 6, MONITOR, work),
            (1676, 465)
        );
    }

    #[test]
    fn covers_monitor_only_for_true_fullscreen_bounds() {
        let monitor = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert!(super::covers_monitor(monitor, monitor));
        assert!(super::covers_monitor(
            Rect {
                left: -8,
                top: -8,
                right: 1928,
                bottom: 1088,
            },
            monitor
        ));
        // 普通最大化窗口止于任务栏上沿，不算全屏。
        assert!(!super::covers_monitor(
            Rect {
                left: -8,
                top: -8,
                right: 1928,
                bottom: 1040,
            },
            monitor
        ));
    }

    #[test]
    fn desktop_classes_are_not_fullscreen() {
        for class in ["Progman", "WorkerW", "SHELLDLL_DefView"] {
            assert!(super::is_desktop_class(class), "{class}");
        }
        for class in ["Shell_TrayWnd", "Chrome_WidgetWin_1", "Zed::Window", ""] {
            assert!(!super::is_desktop_class(class), "{class}");
        }
    }

    #[test]
    fn cursor_anchor_follows_the_taskbar_edge() {
        let top_work = Rect { top: 40, ..MONITOR };
        let (x, y) = super::anchor_for_cursor((1604, 20), 243, 170, 7, MONITOR, top_work);
        assert_eq!(x, 1604 - 121);
        assert_eq!(y, top_work.top + 7);
        let (x, _) = super::anchor_for_cursor((1910, 20), 243, 170, 7, MONITOR, top_work);
        assert_eq!(x, top_work.right - 243 - 4);

        let bottom_work = Rect {
            bottom: 1040,
            ..MONITOR
        };
        let (_, y) = super::anchor_for_cursor((960, 1060), 243, 170, 7, MONITOR, bottom_work);
        assert_eq!(y, bottom_work.bottom - 170 - 7);
    }
}
