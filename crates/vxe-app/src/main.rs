// Release builds are a tray app: no console window (and no conhost.exe in the
// process tree). Debug keeps the console for the capture/log scripts.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod fluid;
mod services;
mod shell;
mod state;
mod views;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{AsyncApp, Entity, GraphicalEnvironment, QuitMode, WindowingRequest};
use services::alerts::{AlertMode, AlertTick};
use services::window_motion::{
    HoverAction, PopupBlur, TooltipDwell, start_ticker as start_motion_ticker,
};
use shell::Shell;
use state::{AppState, MainPage};
use vxe_core::battery::BatteryState;
use vxe_core::events::ThemeId;
use vxe_core::surface::{SurfaceId, window_spec};
use vxe_core::tray_icon::{IconStyle, render_neutral};
use vxe_win::single_instance::{Acquire, SingleInstance, acquire};
use vxe_win::tray::{TrayOptions, start as start_tray};

type SharedShell = Rc<RefCell<Option<Shell>>>;

struct Args {
    surface: SurfaceId,
    rows: usize,
    all: bool,
    explicit: bool,
    smoke_ms: u64,
    hide_after_ms: Option<u64>,
    reopen_after_ms: Option<u64>,
    cold_reopen_after_ms: Option<u64>,
    cycle_open: Option<u32>,
    page: Option<MainPage>,
    hotkey: Option<String>,
    theme_toggle_after: Option<u64>,
    refresh_after: Option<u64>,
    page_freeze: Option<f32>,
    page_switch: Option<(MainPage, u64)>,
    sidebar_freeze: Option<f32>,
    motion_freeze: Option<f32>,
    hide_anim_after: Option<u64>,
    tray_hover_after: Option<u64>,
}

fn parse_args() -> Args {
    let mut args = Args {
        surface: SurfaceId::Main,
        rows: 3,
        all: false,
        explicit: false,
        smoke_ms: 0,
        hide_after_ms: None,
        reopen_after_ms: None,
        cold_reopen_after_ms: None,
        cycle_open: None,
        page: None,
        hotkey: None,
        theme_toggle_after: None,
        refresh_after: None,
        page_freeze: None,
        page_switch: None,
        sidebar_freeze: None,
        motion_freeze: None,
        hide_anim_after: None,
        tray_hover_after: None,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--tray" => {}
            "--surface" => {
                let label = iter.next().expect("--surface needs a label");
                args.surface = SurfaceId::from_label(&label)
                    .unwrap_or_else(|| panic!("unknown surface: {label}"));
                args.rows = match args.surface {
                    SurfaceId::Tooltip => 6,
                    SurfaceId::Popup => 3,
                    _ => 1,
                };
                args.explicit = true;
            }
            "--rows" => {
                args.rows = iter
                    .next()
                    .expect("--rows needs a number")
                    .parse()
                    .expect("--rows must be a number");
            }
            "--all" => {
                args.all = true;
                args.explicit = true;
            }
            "--smoke-ms" => {
                args.smoke_ms = iter
                    .next()
                    .expect("--smoke-ms needs milliseconds")
                    .parse()
                    .expect("--smoke-ms must be a number");
            }
            "--hide-after" if cfg!(debug_assertions) => {
                args.hide_after_ms = Some(
                    iter.next()
                        .expect("--hide-after needs milliseconds")
                        .parse()
                        .expect("--hide-after must be a number"),
                );
            }
            "--reopen-after" if cfg!(debug_assertions) => {
                args.reopen_after_ms = Some(
                    iter.next()
                        .expect("--reopen-after needs milliseconds")
                        .parse()
                        .expect("--reopen-after must be a number"),
                );
            }
            "--cold-reopen-after" if cfg!(debug_assertions) => {
                args.cold_reopen_after_ms = Some(
                    iter.next()
                        .expect("--cold-reopen-after needs milliseconds")
                        .parse()
                        .expect("--cold-reopen-after must be a number"),
                );
            }
            "--cycle-open" if cfg!(debug_assertions) => {
                args.cycle_open = Some(
                    iter.next()
                        .expect("--cycle-open needs a count")
                        .parse()
                        .expect("--cycle-open must be a number"),
                );
            }
            "--page" => {
                args.page = Some(match iter.next().expect("--page needs a value").as_str() {
                    "summary" => MainPage::Summary,
                    "devices" => MainPage::Devices,
                    "settings" => MainPage::Settings,
                    other => panic!("unknown page: {other}"),
                });
            }
            "--hotkey" => {
                args.hotkey = Some(iter.next().expect("--hotkey needs a combo"));
            }
            "--theme-toggle-after" if cfg!(debug_assertions) => {
                args.theme_toggle_after = Some(
                    iter.next()
                        .expect("--theme-toggle-after needs milliseconds")
                        .parse()
                        .expect("--theme-toggle-after must be a number"),
                );
            }
            "--refresh-after" if cfg!(debug_assertions) => {
                args.refresh_after = Some(
                    iter.next()
                        .expect("--refresh-after needs milliseconds")
                        .parse()
                        .expect("--refresh-after must be a number"),
                );
            }
            "--page-freeze" if cfg!(debug_assertions) => {
                args.page_freeze = Some(
                    iter.next()
                        .expect("--page-freeze needs milliseconds")
                        .parse::<f32>()
                        .expect("--page-freeze must be a number")
                        .clamp(0.0, 340.0),
                );
            }
            "--sidebar-freeze" if cfg!(debug_assertions) => {
                args.sidebar_freeze = Some(
                    iter.next()
                        .expect("--sidebar-freeze needs a 0..1 progress")
                        .parse::<f32>()
                        .expect("--sidebar-freeze must be a number")
                        .clamp(0.0, 1.0),
                );
            }
            "--tray-hover-after" if cfg!(debug_assertions) => {
                args.tray_hover_after = Some(
                    iter.next()
                        .expect("--tray-hover-after needs milliseconds")
                        .parse()
                        .expect("--tray-hover-after must be a number"),
                );
            }
            "--hide-anim-after" if cfg!(debug_assertions) => {
                args.hide_anim_after = Some(
                    iter.next()
                        .expect("--hide-anim-after needs milliseconds")
                        .parse()
                        .expect("--hide-anim-after must be a number"),
                );
            }
            "--motion-freeze" if cfg!(debug_assertions) => {
                args.motion_freeze = Some(
                    iter.next()
                        .expect("--motion-freeze needs a 0..1 progress")
                        .parse::<f32>()
                        .expect("--motion-freeze must be a number")
                        .clamp(0.0, 1.0),
                );
            }
            "--page-switch" if cfg!(debug_assertions) => {
                let page = match iter.next().expect("--page-switch needs a page").as_str() {
                    "summary" => MainPage::Summary,
                    "devices" => MainPage::Devices,
                    "settings" => MainPage::Settings,
                    other => panic!("unknown page: {other}"),
                };
                let delay = iter
                    .next()
                    .expect("--page-switch needs milliseconds")
                    .parse()
                    .expect("--page-switch must be a number");
                args.page_switch = Some((page, delay));
            }
            "--help" | "-h" => {
                println!(
                    "VXE GPUI shell\n\
                     --surface main|popup|tooltip|add|library|inspector|alert|menu|bg\n\
                     --rows N\n\
                     --all (open the 8 physical surfaces)\n\
                     --hide-after N (debug: hide all, then reaper destroys after 5 s)\n\
                     --reopen-after N (debug: hide at N, show main 500 ms later)\n\
                     --cold-reopen-after N (debug: hide at N, cold-show main after the 5 s reap)\n\
                     --cycle-open N (debug: open/close main N times, then quit)\n\
                     --page summary|devices|settings (initial main page)\n\
                     --hotkey ctrl+alt+d\n\
                     --theme-toggle-after N (debug: request a theme reveal N ms after start)\n\
                     --refresh-after N (debug: start a manual refresh N ms after start)\n\
                     --page-freeze N (debug: pin the page transition at N ms; <140 = exit)\n\
                     --sidebar-freeze P (debug: pin the sidebar collapse width at P)\n\
                     --motion-freeze T (debug: pin the window enter/leave at T)\n\
                     --hide-anim-after N (debug: animate a main-window leave after N ms)\n\
                     --page-switch page N (debug: switch page N ms after start)\n\
                     --smoke-ms N  (0 = stay until Ctrl+C; >0 closes/detaches/quits)"
                );
                std::process::exit(0);
            }
            other => panic!("unknown argument: {other}"),
        }
    }
    args
}

/// Debug builds keep the console subsystem for capture logs. When the process
/// owns its console (double-click launch), hide that window so the huge black
/// console cannot sit on top of the UI; shared terminals and
/// VXE_KEEP_CONSOLE=1 stay visible.
#[cfg(all(debug_assertions, windows))]
fn hide_own_console() {
    if std::env::var_os("VXE_KEEP_CONSOLE").is_some() {
        return;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleWindow() -> isize;
        fn GetConsoleProcessList(process_list: *mut u32, count: u32) -> u32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ShowWindow(hwnd: isize, command: i32) -> i32;
    }
    unsafe {
        let hwnd = GetConsoleWindow();
        if hwnd == 0 {
            return;
        }
        let mut pids = [0u32; 16];
        let count = GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32);
        if count == 1 {
            ShowWindow(hwnd, 0); // SW_HIDE
        }
    }
}

#[cfg(windows)]
unsafe fn set_cursor_pos(x: i32, y: i32) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetCursorPos(x: i32, y: i32) -> i32;
    }
    unsafe {
        SetCursorPos(x, y);
    }
}

#[cfg(not(windows))]
unsafe fn set_cursor_pos(_x: i32, _y: i32) {}

#[cfg(not(all(debug_assertions, windows)))]
fn hide_own_console() {}

fn startup_needs_windowing(explicit: bool, all: bool, cycle_open: Option<u32>) -> bool {
    explicit || all || cycle_open.is_some_and(|cycles| cycles > 0)
}

fn main() {
    hide_own_console();
    let args = parse_args();
    let start_windowed = startup_needs_windowing(args.explicit, args.all, args.cycle_open);

    let instance_name =
        std::env::var("VXE_GPUI_INSTANCE").unwrap_or_else(|_| "VXE.SingleInstance".to_owned());
    let instance: Rc<RefCell<Option<SingleInstance>>> =
        Rc::new(RefCell::new(match acquire(&instance_name) {
            Ok(Acquire::First(guard)) => Some(guard),
            Ok(Acquire::Second { forwarded }) => {
                println!("[main] second instance forwarded={forwarded}; exiting");
                return;
            }
            Err(error) => {
                eprintln!("[main] single-instance unavailable: {error}");
                None
            }
        }));

    let (tray_handle, tray_rx) = match start_tray(TrayOptions {
        tooltip: String::new(),
        icon_rgba: render_neutral(IconStyle::Bolt),
        blink_seconds: 0,
    }) {
        Ok((handle, rx)) => (Some(handle), Some(rx)),
        Err(error) => {
            eprintln!("[main] tray unavailable: {error}");
            (None, None)
        }
    };

    let (taskbar_handle, taskbar_rx) = match vxe_win::taskbar::start() {
        Ok((handle, rx)) => (Some(handle), Some(rx)),
        Err(error) => {
            eprintln!("[main] taskbar effect unavailable: {error}");
            (None, None)
        }
    };

    let shell: SharedShell = Rc::new(RefCell::new(None));
    let shell_for_run = shell.clone();
    let instance_for_run = instance.clone();
    let instance_name_for_run = instance_name.clone();

    let startup_windowing = if start_windowed {
        WindowingRequest::Windowed(GraphicalEnvironment::detect())
    } else {
        WindowingRequest::Headless
    };
    gpui_platform::application()
        .with_windowing(startup_windowing)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            // gpui-base 组件（输入框、按钮按下时的文本选择抑制）依赖 GlobalState；
            // 之前只在背景编辑器里初始化过，添加窗等表面点击会 panic。
            gpui_base::init(cx);
            let state = AppState::load(cx);
            // 自定义 background.dat 的首次读取+旋转放到后台，冷启动 UI 线程不阻塞。
            if state.read(cx).cached_saved_background().is_none()
                && state.read(cx).has_saved_background()
            {
                let preload_state = state.clone();
                let rotation = state.read(cx).background_rotation();
                let source_revision = state.read(cx).background_revision;
                cx.spawn(async move |cx| {
                    let loaded = cx
                        .background_executor()
                        .spawn(async move { AppState::decode_saved_background_file(rotation) })
                        .await;
                    let _ = cx.update(|cx| {
                        preload_state.update(cx, |app, cx| {
                            // A clear/save bumped the revision while decoding: drop the stale read.
                            if app.background_revision != source_revision {
                                return;
                            }
                            app.adopt_saved_background(loaded);
                            cx.notify();
                        });
                    });
                })
                .detach();
            }
            use vxe_ui::primitives::PressTheme;
            cx.set_global(PressTheme(state.read(cx).theme == ThemeId::Dark));
            cx.observe(&state, |state, cx| {
                let dark = state.read(cx).theme == ThemeId::Dark;
                if cx.global::<PressTheme>().0 != dark {
                    cx.set_global(PressTheme(dark));
                }
            })
            .detach();
            let state_for_loop = state.clone();
            let motion_state = state.clone();
            if let Some(freeze) = args.page_freeze {
                state.update(cx, |app, cx| {
                    app.page_freeze = Some(freeze);
                    cx.notify();
                });
            }
            if let Some(freeze) = args.sidebar_freeze {
                state.update(cx, |app, cx| {
                    app.sidebar_freeze = Some(freeze);
                    cx.notify();
                });
            }
            if let Some(delay) = args.hide_anim_after {
                let state = state.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(delay))
                        .await;
                    cx.update(|cx| {
                        state.update(cx, |app, cx| {
                            app.send_action(state::AppAction::Hide(SurfaceId::Main));
                            cx.notify();
                        });
                    });
                    println!("[main] hide-anim-after fired");
                })
                .detach();
            }
            if let Some(delay) = args.tray_hover_after {
                let shell = shell_for_run.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(delay))
                        .await;
                    let rect =
                        cx.update(|_| shell.borrow().as_ref().and_then(|shell| shell.tray_rect()));
                    if let Some(rect) = rect {
                        let x = (rect.0 + rect.2) / 2;
                        let y = (rect.1 + rect.3) / 2;
                        cx.update(|_| unsafe { set_cursor_pos(x, y) });
                        println!("[qa] tray hover cursor -> {x},{y}");
                        cx.background_executor()
                            .timer(Duration::from_millis(1800))
                            .await;
                        cx.update(|_| unsafe { set_cursor_pos(200, 200) });
                        println!("[qa] tray hover cursor moved away");
                    } else {
                        println!("[qa] tray rect unavailable");
                    }
                })
                .detach();
            }
            if let Some(freeze) = args.motion_freeze {
                state.update(cx, |app, cx| {
                    app.motion_freeze = Some(freeze);
                    cx.notify();
                });
            }
            if let Some(page) = args.page {
                state.update(cx, |app, cx| {
                    app.set_page(page);
                    cx.notify();
                });
            }
            let startup_hotkey = args.hotkey.clone().or_else(|| {
                let store = &state.read(cx).store;
                (store
                    .get("hotkey_enabled")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true))
                .then(|| {
                    store
                        .get("hotkey")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("ctrl+alt+d")
                        .to_owned()
                })
            });
            let mut app_shell =
                Shell::new(tray_handle, taskbar_handle, state.clone(), start_windowed);
            if let Some(name) = startup_hotkey
                && !app_shell.rebind_hotkey(&name)
            {
                state.update(cx, |app, cx| {
                    app.hotkey_rebind_error = Some("该快捷键被占用或无效".to_owned());
                    cx.notify();
                });
            }
            *shell_for_run.borrow_mut() = Some(app_shell);
            cx.set_global(fluid::PanelHost(Rc::downgrade(&shell_for_run)));
            // One real device read right after the tray / state exist; the
            // 50 ms loop below polls it and repaints tray + views. QA captures
            // may inject the original baseline's fixture statuses instead (debug).
            let fixture_statuses = qa_fixture_statuses();
            state_for_loop.update(cx, |app, cx| {
                match fixture_statuses {
                    Some(statuses) => {
                        println!("[main] QA fixture statuses injected ({})", statuses.len());
                        app.apply_refresh(statuses);
                    }
                    None => {
                        app.begin_refresh();
                    }
                }
                cx.notify();
            });
            if let Some(payload) = qa_fixture_alert() {
                println!("[main] QA fixture alert injected ({})", payload.device);
                state_for_loop.update(cx, |app, cx| {
                    app.current_alert = Some(payload);
                    cx.notify();
                });
            }

            let mut guard = shell_for_run.borrow_mut();
            let Some(shell) = guard.as_mut() else {
                return;
            };
            if args.all {
                let plan = [
                    (SurfaceId::Main, 1usize),
                    (SurfaceId::Popup, 3),
                    (SurfaceId::Add, 1),
                    (SurfaceId::Library, 1),
                    (SurfaceId::Inspector, 1),
                    (SurfaceId::Alert, 1),
                    (SurfaceId::Menu, 1),
                    (SurfaceId::Bg, 1),
                ];
                for (index, (id, rows)) in plan.into_iter().enumerate() {
                    let offset = Some((40.0 + index as f32 * 26.0, 40.0 + index as f32 * 22.0));
                    shell.open(cx, id, rows, offset);
                }
            } else if args.explicit {
                shell.open(cx, args.surface, args.rows, None);
            }
            drop(guard);
            start_motion_ticker(cx, &motion_state);

            if let Some(cycles) = args.cycle_open {
                let shell = shell_for_run.clone();
                cx.spawn(async move |cx| {
                    for index in 0..cycles {
                        cx.update(|cx| {
                            if let Some(shell) = shell.borrow_mut().as_mut() {
                                shell.open(cx, SurfaceId::Main, 1, None);
                            }
                        });
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                        cx.update(|cx| {
                            if let Some(shell) = shell.borrow_mut().as_mut() {
                                shell.close_all(cx);
                            }
                        });
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                        if index % 20 == 19 {
                            println!("[main] cycle {}/{}", index + 1, cycles);
                        }
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(350))
                        .await;
                    if gpu_attached(&shell) {
                        let detach = cx
                            .update(|cx| cx.request_windowing(WindowingRequest::Headless))
                            .await;
                        match detach {
                            Ok(()) => {
                                cx.update(|cx| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.on_detached(cx);
                                    }
                                });
                                println!("[main] cycle-open detached to headless");
                            }
                            Err(error) => println!("[main] cycle-open detach failed: {error:#}"),
                        }
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }

            if let Some((page, delay)) = args.page_switch {
                let state = state_for_loop.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(delay))
                        .await;
                    cx.update(|cx| {
                        state.update(cx, |app, cx| {
                            app.set_page(page);
                            cx.notify();
                        });
                    });
                    println!("[main] page-switch fired {page:?}");
                })
                .detach();
            }

            if let Some(delay) = args.refresh_after {
                let state = state_for_loop.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(delay))
                        .await;
                    cx.update(|cx| {
                        state.update(cx, |app, cx| {
                            app.begin_refresh();
                            cx.notify();
                        });
                    });
                    println!("[main] refresh-after fired");
                })
                .detach();
            }

            if let Some(hide_after) = args.hide_after_ms {
                let shell = shell_for_run.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(hide_after))
                        .await;
                    cx.update(|_| {
                        if let Some(shell) = shell.borrow_mut().as_mut() {
                            shell.hide_all();
                        }
                    });
                    println!("[main] hide-after fired");
                })
                .detach();
            }

            if let Some(reopen_after) = args.reopen_after_ms {
                let shell = shell_for_run.clone();
                let motion_state_reopen = motion_state.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(reopen_after))
                        .await;
                    cx.update(|_| {
                        if let Some(shell) = shell.borrow_mut().as_mut() {
                            shell.hide_all();
                        }
                    });
                    println!("[main] reopen: hidden");
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    show_surface(cx, &shell, &motion_state_reopen, SurfaceId::Main, 1).await;
                    println!("[main] reopen: shown");
                })
                .detach();
            }

            if let Some(cold_after) = args.cold_reopen_after_ms {
                let shell = shell_for_run.clone();
                let motion_state_cold = motion_state.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(cold_after))
                        .await;
                    cx.update(|_| {
                        if let Some(shell) = shell.borrow_mut().as_mut() {
                            shell.hide_all();
                        }
                    });
                    println!("[main] cold-reopen: hidden");
                    // Reaper destroys hidden windows after 5 s and the loop then
                    // releases the GPU; leave margin for the detach round-trip.
                    cx.background_executor()
                        .timer(Duration::from_millis(11_000))
                        .await;
                    show_surface(cx, &shell, &motion_state_cold, SurfaceId::Main, 1).await;
                    println!("[main] cold-reopen: shown");
                })
                .detach();
            }

            if let Some(delay) = args.theme_toggle_after {
                let shell = shell_for_run.clone();
                let state = state_for_loop.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(delay))
                        .await;
                    let origin = cx.update(|cx| {
                        let hwnd = shell
                            .borrow()
                            .as_ref()
                            .and_then(|s| s.surface_handle(SurfaceId::Main))
                            .map(|(hwnd, _)| hwnd)?;
                        let ui_scale = state.read(cx).ui_scale();
                        services::theme_reveal::debug_header_origin(hwnd, ui_scale)
                    });
                    match origin {
                        Some(origin) => {
                            println!(
                                "[main] theme-toggle-after origin=({:.1},{:.1})",
                                origin.0, origin.1
                            );
                            state::send_global_action(state::AppAction::ThemeReveal { origin });
                        }
                        None => println!("[main] theme-toggle-after: no main window"),
                    }
                })
                .detach();
            }

            if args.smoke_ms > 0 {
                let shell = shell_for_run.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(args.smoke_ms))
                        .await;
                    cx.update(|cx| {
                        if let Some(shell) = shell.borrow_mut().as_mut() {
                            shell.close_all(cx);
                        }
                    });
                    cx.background_executor()
                        .timer(Duration::from_millis(350))
                        .await;
                    if gpu_attached(&shell) {
                        let detach = cx
                            .update(|cx| cx.request_windowing(WindowingRequest::Headless))
                            .await;
                        match detach {
                            Ok(()) => {
                                cx.update(|cx| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.on_detached(cx);
                                    }
                                });
                                println!("[main] detached to headless");
                            }
                            Err(error) => println!("[main] detach failed: {error:#}"),
                        }
                    } else {
                        println!("[main] already headless");
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }

            let shell = shell_for_run.clone();
            let refresh_state = state_for_loop.clone();
            let instance = instance_for_run.clone();
            cx.spawn(async move |cx| {
                // Repairs the Run entry if the exe moved since autostart was enabled;
                // always migrates the legacy Run value on release startup.
                if !cfg!(debug_assertions) {
                    let enabled = cx.update(|cx| {
                        refresh_state
                            .read(cx)
                            .store
                            .get("autostart")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false)
                    });
                    match std::env::current_exe()
                        .and_then(|exe| vxe_win::autostart::migrate(enabled, &exe))
                    {
                        Ok(()) => {}
                        Err(error) if enabled => cx.update(|cx| {
                            refresh_state.update(cx, |app, cx| {
                                app.autostart_error = Some(format!("开机启动注册失败：{error}"));
                                cx.notify();
                            })
                        }),
                        Err(error) => println!("[main] autostart legacy cleanup failed: {error}"),
                    }
                }
                let mut last_left = Instant::now() - Duration::from_secs(1);
                let mut popup_blur = PopupBlur::default();
                let mut tooltip_dwell = TooltipDwell::default();
                let mut tray_hovered = false;
                let mut hover_poll = Instant::now();
                let prewarming = Rc::new(Cell::new(false));
                let mut last_theme_check = Instant::now() - Duration::from_secs(5);
                let mut last_periodic = Instant::now();
                let mut last_resize_poll = Instant::now() - Duration::from_secs(1);
                let mut pending_device_refresh: Option<Instant> = None;
                // USB 拔除后无线/蓝牙链路需要一点时间恢复，再补扫一次设备状态。
                let mut pending_followup_rescan: Option<Instant> = None;
                let mut scheduled_interval =
                    cx.update(|cx| refresh_state.read(cx).store.refresh_seconds());
                let mut pending_update_quit: Option<Instant> = None;
                'main_loop: loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;

                    if let Some(deadline) = pending_update_quit
                        && Instant::now() >= deadline
                    {
                        pending_update_quit = None;
                        state::send_global_action(state::AppAction::Quit);
                    }

                    // Drain every queued action per tick; one action per 50 ms
                    // queued up fast clicks and held arrow keys.
                    let actions = cx.update(|cx| {
                        refresh_state.update(cx, |app, _| {
                            let mut actions = Vec::new();
                            while let Some(action) = app.poll_action() {
                                actions.push(action);
                            }
                            actions
                        })
                    });
                    for action in actions {
                        match action {
                            state::AppAction::ThemeReveal { origin } => {
                                let target_dark =
                                    cx.update(|cx| refresh_state.read(cx).theme != ThemeId::Dark);
                                let direction =
                                    services::theme_reveal::Direction::for_target(target_dark);
                                let target = if target_dark {
                                    ThemeId::Dark
                                } else {
                                    ThemeId::Light
                                };
                                let shell = shell.clone();
                                let state = refresh_state.clone();
                                cx.spawn(async move |cx| {
                                    let t0 = std::time::Instant::now();
                                    // Capture + spawn the overlay (fast, synchronous) and
                                    // kick off the target-theme texture pre-bake.
                                    let prepared = cx.update(|app| {
                                        let Some((hwnd, true)) = shell
                                            .borrow()
                                            .as_ref()
                                            .and_then(|s| s.surface_handle(SurfaceId::Main))
                                        else {
                                            return services::theme_reveal::PrepareOutcome::Unavailable;
                                        };
                                        let outcome = services::theme_reveal::prepare(
                                            hwnd, origin, direction,
                                        );
                                        if matches!(
                                            outcome,
                                            services::theme_reveal::PrepareOutcome::Prepared(_)
                                        ) && let Some(view) = shell
                                            .borrow()
                                            .as_ref()
                                            .and_then(|s| s.main_view(app))
                                        {
                                            view.update(app, |view, cx| {
                                                view.prebake_theme(target, cx);
                                            });
                                        }
                                        outcome
                                    });
                                    let (ready_rx, go_tx) = match prepared {
                                        services::theme_reveal::PrepareOutcome::Prepared(
                                            services::theme_reveal::PreparedReveal {
                                                ready_rx,
                                                go_tx,
                                            },
                                        ) => (ready_rx, go_tx),
                                        services::theme_reveal::PrepareOutcome::Busy => {
                                            println!(
                                                "[main] theme reveal already running; duplicate click ignored"
                                            );
                                            return;
                                        }
                                        services::theme_reveal::PrepareOutcome::Unavailable => {
                                            cx.update(|cx| {
                                                state.update(cx, |app, cx| {
                                                    app.toggle_theme_deferred(cx);
                                                    cx.notify();
                                                });
                                            });
                                            println!(
                                                "[main] theme reveal unavailable; instant toggle"
                                            );
                                            return;
                                        }
                                    };
                                    // Await readiness off the foreground thread so the
                                    // message pump keeps running (a blocking wait here
                                    // used to surface the Windows busy cursor).
                                    let ready = cx
                                        .background_executor()
                                        .spawn(async move {
                                            ready_rx
                                                .recv_timeout(
                                                    services::theme_reveal::READY_TIMEOUT,
                                                )
                                                .unwrap_or(false)
                                        })
                                        .await;
                                    let ready_ms = t0.elapsed().as_secs_f64() * 1000.0;
                                    // Wait for the background pre-bake so the first
                                    // frame under the overlay is cheap to paint.
                                    let mut baked = false;
                                    for _ in 0..160 {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(25))
                                            .await;
                                        baked = cx.update(|app| {
                                            shell
                                                .borrow()
                                                .as_ref()
                                                .and_then(|s| s.main_view(app))
                                                .is_some_and(|v| {
                                                    v.read(app).prebaked_ready(target)
                                                })
                                        });
                                        if baked {
                                            break;
                                        }
                                    }
                                    if ready && baked {
                                        let baked_ms = t0.elapsed().as_secs_f64() * 1000.0;
                                        cx.update(|app| {
                                            services::theme_reveal::complete(go_tx, || {
                                                state.update(app, |app, cx| {
                                                    if app.theme != target {
                                                        app.toggle_theme_deferred(cx);
                                                        cx.notify();
                                                    }
                                                });
                                            });
                                        });
                                        println!(
                                            "[main] theme reveal started direction={direction:?} ready_ms={ready_ms:.1} baked_ms={baked_ms:.1} switch_ms={:.1}",
                                            t0.elapsed().as_secs_f64() * 1000.0
                                        );
                                        // Gate the region animation on the main view
                                        // having painted the new theme under the overlay.
                                        let mut painted = false;
                                        for _ in 0..160 {
                                            cx.background_executor()
                                                .timer(Duration::from_millis(25))
                                                .await;
                                            let (painted_now, cancelled) = cx.update(|app| {
                                                if state.read(app).theme != target {
                                                    return (false, true);
                                                }
                                                let painted_now = shell
                                                    .borrow()
                                                    .as_ref()
                                                    .and_then(|s| s.main_baked_theme(app))
                                                    == Some(target);
                                                (painted_now, false)
                                            });
                                            if cancelled {
                                                println!(
                                                    "[main] theme changed during reveal gate; overlay cancelled"
                                                );
                                                services::theme_reveal::cancel_active();
                                                break;
                                            }
                                            if painted_now {
                                                painted = true;
                                                break;
                                            }
                                        }
                                        if painted {
                                            services::theme_reveal::begin_animation();
                                        } else {
                                            services::theme_reveal::cancel_active();
                                        }
                                    } else {
                                        services::theme_reveal::abort(go_tx);
                                        cx.update(|cx| {
                                            state.update(cx, |app, cx| {
                                                app.toggle_theme_deferred(cx);
                                                cx.notify();
                                            });
                                        });
                                        println!("[main] theme reveal unavailable; instant toggle");
                                    }
                                })
                                .detach();
                            }
                            state::AppAction::ImportCardImage(id, path) => {
                                let app_state = refresh_state.clone();
                                cx.spawn(async move |cx| {
                                    let prepared = cx
                                        .background_executor()
                                        .spawn(async move {
                                            services::images::prepare_card_image_from_path(&path)
                                        })
                                        .await;
                                    let result = prepared.and_then(|image| {
                                        cx.update(|cx| {
                                            app_state.update(cx, |app, cx| {
                                                if !app.devices.iter().any(|device| {
                                                    device
                                                        .get("id")
                                                        .and_then(serde_json::Value::as_str)
                                                        == Some(id.as_str())
                                                }) {
                                                    return Err("设备已移除".to_owned());
                                                }
                                                services::images::write_card_image(&id, &image)?;
                                                app.save_device_fields(
                                                    &id,
                                                    serde_json::Map::from_iter([(
                                                        "card_img".to_owned(),
                                                        serde_json::Value::from("custom"),
                                                    )]),
                                                )?;
                                                cx.notify();
                                                app.send_action(state::AppAction::OpenInspector(
                                                    id.clone(),
                                                ));
                                                Ok(())
                                            })
                                        })
                                    });
                                    if let Err(error) = result {
                                        eprintln!("[card] image import failed: {error}");
                                    }
                                })
                                .detach();
                            }
                            state::AppAction::OpenMain(page) => {
                                if let Some(page) = page {
                                    cx.update(|cx| {
                                        refresh_state.update(cx, |app, cx| {
                                            if app.set_page(page) {
                                                cx.notify();
                                            }
                                        });
                                    });
                                }
                                show_surface(cx, &shell, &refresh_state, SurfaceId::Main, 1).await;
                            }
                            state::AppAction::OpenAdd => {
                                show_surface(cx, &shell, &refresh_state, SurfaceId::Add, 1).await;
                            }
                            state::AppAction::OpenInspector(id) => {
                                let exists = cx.update(|cx| {
                                    refresh_state
                                        .update(cx, |app, cx| app.select_inspector(&id, cx))
                                });
                                if exists {
                                    show_surface(
                                        cx,
                                        &shell,
                                        &refresh_state,
                                        SurfaceId::Inspector,
                                        1,
                                    )
                                    .await;
                                }
                            }
                            state::AppAction::ResetSettings => {
                                let reset = cx.update(|cx| {
                                    let result = refresh_state.update(cx, |app, cx| {
                                        app.reset_settings()?;
                                        cx.notify();
                                        Ok::<_, vxe_core::config::StoreError>(())
                                    });
                                    if result.is_ok()
                                        && let Some(shell) = shell.borrow_mut().as_mut()
                                    {
                                        shell.release_hotkey();
                                        for id in [
                                            SurfaceId::Main,
                                            SurfaceId::Add,
                                            SurfaceId::Inspector,
                                            SurfaceId::Bg,
                                        ] {
                                            shell.relayout_surface(cx, id);
                                        }
                                        let app = refresh_state.read(cx);
                                        let rows = (app.statuses.len().clamp(1, 4), tooltip_rows(app));
                                        shell.refresh_tray_card_sizes(cx, rows.0, rows.1);
                                    }
                                    result
                                });
                                match reset {
                                    Ok(()) => {
                                        last_periodic = Instant::now();
                                        if !cfg!(debug_assertions)
                                            && let Ok(exe) = std::env::current_exe()
                                        {
                                            let _ = vxe_win::autostart::sync(false, &exe);
                                        }
                                        let wallpaper = services::images::background_path();
                                        if wallpaper.is_file() {
                                            let stamp = std::time::SystemTime::now()
                                                .duration_since(std::time::UNIX_EPOCH)
                                                .unwrap_or_default()
                                                .as_nanos();
                                            let backup = wallpaper.with_file_name(format!(
                                                "background.reset-{stamp}.dat"
                                            ));
                                            if let Err(error) = std::fs::rename(&wallpaper, backup)
                                            {
                                                eprintln!("[settings] background reset: {error}");
                                            } else {
                                                cx.update(|cx| {
                                                    refresh_state.update(cx, |app, cx| {
                                                        app.background_revision =
                                                            app.background_revision.wrapping_add(1);
                                                        cx.notify();
                                                    })
                                                });
                                            }
                                        }
                                        println!("[main] settings reset (devices kept)");
                                    }
                                    Err(error) => {
                                        eprintln!("[main] settings reset failed: {error}")
                                    }
                                }
                            }
                            state::AppAction::DeleteAllDevices => {
                                let removed = cx.update(|cx| {
                                    let result = refresh_state.update(cx, |app, cx| {
                                        let result = app.delete_all_devices();
                                        match &result {
                                            Ok(count) => {
                                                println!("[main] all devices deleted ({count})")
                                            }
                                            Err(error) => {
                                                eprintln!(
                                                    "[main] delete all devices failed: {error}"
                                                )
                                            }
                                        }
                                        cx.notify();
                                        result
                                    });
                                    if result.is_ok()
                                        && let Some(shell) = shell.borrow_mut().as_mut()
                                    {
                                        let app = refresh_state.read(cx);
                                        let rows =
                                            (app.statuses.len().clamp(1, 4), tooltip_rows(app));
                                        shell.refresh_tray_card_sizes(cx, rows.0, rows.1);
                                    }
                                    result
                                });
                                if let Ok(count) = removed
                                    && count > 0
                                {
                                    let inspector_open = shell
                                        .borrow()
                                        .as_ref()
                                        .is_some_and(|shell| {
                                            shell.surface_visible(SurfaceId::Inspector)
                                        });
                                    if inspector_open {
                                        hide_with_motion(
                                            cx,
                                            &shell,
                                            &refresh_state,
                                            SurfaceId::Inspector,
                                        );
                                    }
                                }
                            }
                            state::AppAction::TestAlert => {
                                cx.update(|cx| {
                                    refresh_state.update(cx, |app, cx| {
                                        let sound = app
                                            .store
                                            .alert_sound()
                                            .then(|| app.store.alert_sound_file());
                                        services::alerts::enqueue_test(&mut app.alerts, sound);
                                        cx.notify();
                                    });
                                });
                                println!("[main] test alert queued");
                            }
                            state::AppAction::TestTrayBlink => {
                                let (seconds, style) = cx.update(|cx| {
                                    let app = refresh_state.read(cx);
                                    (
                                        app.store.tray_blink_seconds() as u32,
                                        IconStyle::parse(app.store.tray_icon_style()),
                                    )
                                });
                                let blinked = cx.update(|_| {
                                    shell
                                        .borrow()
                                        .as_ref()
                                        .is_some_and(|shell| shell.blink_tray(seconds, style))
                                });
                                println!("[main] test tray blink {seconds}s ok={blinked}");
                            }
                            state::AppAction::PreviewSound(file) => {
                                let played = cx.update(|_| {
                                    shell
                                        .borrow()
                                        .as_ref()
                                        .is_some_and(|shell| shell.play_alert_sound(&file))
                                });
                                println!("[main] preview sound {file} played={played}");
                            }
                            state::AppAction::RebindHotkey(accelerator) => {
                                let ok = cx.update(|_| {
                                    shell
                                        .borrow_mut()
                                        .as_mut()
                                        .is_some_and(|shell| shell.rebind_hotkey(&accelerator))
                                });
                                if ok {
                                    cx.update(|cx| {
                                        refresh_state.update(cx, |app, cx| {
                                            let _ = app
                                                .store
                                                .set("hotkey", serde_json::json!(accelerator));
                                            let _ = app
                                                .store
                                                .set("hotkey_enabled", serde_json::json!(true));
                                            app.hotkey_rebind_error = None;
                                            cx.notify();
                                        });
                                    });
                                } else {
                                    cx.update(|cx| {
                                        refresh_state.update(cx, |app, cx| {
                                            app.hotkey_rebind_error =
                                                Some("该快捷键被占用或无效，沿用上一个".to_owned());
                                            cx.notify();
                                        });
                                    });
                                }
                                println!("[main] hotkey rebind {accelerator} ok={ok}");
                            }
                            state::AppAction::DisableHotkey => {
                                cx.update(|cx| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.release_hotkey();
                                    }
                                    refresh_state.update(cx, |app, cx| {
                                        let _ = app
                                            .store
                                            .set("hotkey_enabled", serde_json::json!(false));
                                        app.hotkey_rebind_error = None;
                                        cx.notify();
                                    });
                                });
                            }
                            state::AppAction::ClearAlertPos => {
                                cx.update(|cx| {
                                    let hide = refresh_state.update(cx, |app, cx| {
                                        if let Err(error) =
                                            app.store.set("alert_pos", serde_json::Value::Null)
                                        {
                                            eprintln!("[settings] alert position: {error}");
                                            return false;
                                        }
                                        let positioning =
                                            std::mem::take(&mut app.alert_position_mode);
                                        let preview = app.scale_preview == Some(SurfaceId::Alert);
                                        if positioning {
                                            app.alert_showing = false;
                                            app.alert_started = None;
                                            app.current_alert = None;
                                        }
                                        if preview {
                                            app.scale_preview = None;
                                        }
                                        cx.notify();
                                        positioning || preview
                                    });
                                    if hide && let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.hide_alert(cx);
                                    }
                                });
                            }
                            state::AppAction::AlertPositionStart => {
                                cx.update(|cx| {
                                    refresh_state.update(cx, |app, cx| {
                                        if app.scale_preview == Some(SurfaceId::Alert) {
                                            app.scale_preview = None;
                                        }
                                        if !app.alert_position_mode {
                                            if app.current_alert.is_none() {
                                                app.current_alert =
                                                    Some(crate::services::alerts::preview_alert(
                                                        &app.statuses,
                                                        app.store.notify_level(),
                                                    ));
                                            }
                                            app.alert_showing = true;
                                            app.alert_started = None;
                                            app.alert_position_mode = true;
                                        }
                                        cx.notify();
                                    });
                                });
                                cx.update(|cx| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.show_alert(cx);
                                        shell.enter_alert_position(cx);
                                    }
                                });
                                println!("[main] alert position mode start");
                            }
                            state::AppAction::AlertPositionMove(dx, dy) => {
                                cx.update(|_| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.alert_move_by(dx, dy);
                                    }
                                });
                            }
                            state::AppAction::AlertPositionCommit => {
                                cx.update(|cx| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.save_alert_position(cx);
                                    }
                                    refresh_state.update(cx, |app, cx| {
                                        app.alert_position_mode = false;
                                        app.alert_showing = false;
                                        app.alert_started = None;
                                        app.current_alert = None;
                                        cx.notify();
                                    });
                                });
                                println!("[main] alert position committed");
                            }
                            state::AppAction::AlertPositionCancel => {
                                cx.update(|cx| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.cancel_alert_position(cx);
                                    }
                                    refresh_state.update(cx, |app, cx| {
                                        app.alert_position_mode = false;
                                        app.alert_showing = false;
                                        app.alert_started = None;
                                        app.current_alert = None;
                                        cx.notify();
                                    });
                                });
                                println!("[main] alert position cancelled");
                            }
                            state::AppAction::ScalePreviewShow(id) => {
                                cx.update(|cx| {
                                    let app = refresh_state.read(cx);
                                    if id == SurfaceId::Alert
                                        && (app.alert_showing || app.alert_position_mode)
                                    {
                                        return;
                                    }
                                    let old = app.scale_preview;
                                    if let Some(old) = old.filter(|old| *old != id)
                                        && let Some(shell) = shell.borrow_mut().as_mut()
                                    {
                                        if old == SurfaceId::Alert {
                                            shell.hide_alert(cx);
                                        } else {
                                            shell.hide(old);
                                        }
                                    }
                                    refresh_state.update(cx, |app, cx| {
                                        app.scale_preview = Some(id);
                                        cx.notify();
                                    });
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        let rows = match id {
                                            SurfaceId::Popup => {
                                                refresh_state.read(cx).statuses.len().clamp(1, 4)
                                            }
                                            SurfaceId::Tooltip => {
                                                tooltip_rows(refresh_state.read(cx))
                                            }
                                            _ => 1,
                                        };
                                        shell.open(cx, id, rows, None);
                                    }
                                });
                                println!("[main] scale preview show {id:?}");
                            }
                            state::AppAction::ScalePreviewHide(id) => {
                                let held = cx.update(|cx| {
                                    let held = refresh_state.update(cx, |app, cx| {
                                        if app.scale_preview != Some(id) {
                                            return false;
                                        }
                                        app.scale_preview = None;
                                        cx.notify();
                                        true
                                    });
                                    if held
                                        && id != SurfaceId::Tooltip
                                        && let Some(shell) = shell.borrow_mut().as_mut()
                                    {
                                        if id == SurfaceId::Alert {
                                            shell.hide_alert(cx);
                                        } else {
                                            shell.hide(id);
                                        }
                                    }
                                    held
                                });
                                if held && id == SurfaceId::Tooltip {
                                    hide_with_motion(cx, &shell, &refresh_state, id);
                                }
                                println!("[main] scale preview hide {id:?}");
                            }
                            state::AppAction::RelayoutSettingsSurface(id) => {
                                cx.update(|cx| {
                                    let rewarm = {
                                        let mut shell_ref = shell.borrow_mut();
                                        let Some(shell) = shell_ref.as_mut() else {
                                            return;
                                        };
                                        let app = refresh_state.read(cx);
                                        match id {
                                            SurfaceId::Popup | SurfaceId::Tooltip => {
                                                let rows = (
                                                    app.statuses.len().clamp(1, 4),
                                                    tooltip_rows(app),
                                                );
                                                shell.refresh_tray_card_sizes(cx, rows.0, rows.1);
                                                // Scale / row changes invalidate the warm
                                                // backdrop keys; warm them again off the UI.
                                                shell.main_view(cx)
                                            }
                                            SurfaceId::Alert if app.scale_preview == Some(id) => {
                                                shell.relayout_surface(cx, id);
                                                None
                                            }
                                            _ => None,
                                        }
                                    };
                                    if let Some(view) = rewarm {
                                        view.update(cx, |view, cx| view.request_panel_warm(cx));
                                    }
                                });
                            }
                            state::AppAction::MainScaleChanged => {
                                cx.update(|cx| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.relayout_surface(cx, SurfaceId::Main);
                                    }
                                });
                                println!("[main] main window resized for ui_scale");
                            }
                            state::AppAction::Hide(id) => {
                                if id == SurfaceId::Main {
                                    let preview = cx.update(|cx| {
                                        refresh_state.update(cx, |app, cx| {
                                            let preview = app.scale_preview.take();
                                            if preview.is_some() {
                                                cx.notify();
                                            }
                                            preview
                                        })
                                    });
                                    if let Some(preview) = preview {
                                        cx.update(|cx| {
                                            if let Some(shell) = shell.borrow_mut().as_mut() {
                                                if preview == SurfaceId::Alert {
                                                    shell.hide_alert(cx);
                                                } else {
                                                    shell.hide(preview);
                                                }
                                            }
                                        });
                                    }
                                }
                                if id == SurfaceId::Bg {
                                    cx.update(|cx| {
                                        refresh_state.update(cx, |app, cx| {
                                            if app.clear_background_preview() {
                                                cx.notify();
                                            }
                                        })
                                    });
                                }
                                if id == SurfaceId::Alert {
                                    // The alert spec has no reaper; parking it hidden
                                    // would strand the GPU attached forever. 直接关窗
                                    // （Alt+F4）同时复位定位/显示状态，避免 tick 早退。
                                    cx.update(|cx| {
                                        refresh_state.update(cx, |app, cx| {
                                            app.finish_alert_window_closed();
                                            cx.notify();
                                        });
                                        if let Some(shell) = shell.borrow_mut().as_mut() {
                                            shell.hide_alert(cx);
                                        }
                                    });
                                } else {
                                    hide_with_motion(cx, &shell, &refresh_state, id);
                                }
                            }
                            state::AppAction::CloseNow(id) => {
                                cx.update(|cx| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        if id == SurfaceId::Alert {
                                            shell.hide_alert(cx);
                                        } else {
                                            shell.close_surface(cx, id);
                                        }
                                    }
                                    refresh_state.update(cx, |app, cx| {
                                        app.clear_window_motion(id);
                                        if id == SurfaceId::Inspector {
                                            app.clear_card_preview();
                                        }
                                        cx.notify();
                                    });
                                    if crate::fluid::panel(id) {
                                        cx.default_global::<crate::fluid::Triggers>().release(id);
                                    }
                                });
                            }
                            state::AppAction::Quit => {
                                cx.update(|cx| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.shutdown_taskbar();
                                    }
                                    cx.quit();
                                });
                                break 'main_loop;
                            }
                            state::AppAction::RefreshNow => {
                                // 手动刷新：清掉成功读数的最小间隔节流，立刻重新询问设备。
                                vxe_win::hid::clear_read_throttle();
                                cx.update(|cx| {
                                    refresh_state.update(cx, |app, cx| {
                                        app.begin_refresh();
                                        cx.notify();
                                    });
                                });
                            }
                            state::AppAction::OpenConfigDir => {
                                let dir = vxe_core::config::app_dir().to_path_buf();
                                let _ = std::process::Command::new("explorer").arg(dir).spawn();
                            }
                            state::AppAction::SetAutostart(enabled) => {
                                cx.update(|cx| {
                                    refresh_state.update(cx, |app, cx| {
                                        let previous = app
                                            .store
                                            .get("autostart")
                                            .and_then(serde_json::Value::as_bool)
                                            .unwrap_or(false);
                                        let result = app
                                            .store
                                            .set("autostart", serde_json::json!(enabled))
                                            .map_err(|error| error.to_string())
                                            .and_then(|()| {
                                                if cfg!(debug_assertions) {
                                                    return Ok(());
                                                }
                                                if let Err(error) = std::env::current_exe()
                                                    .and_then(|exe| {
                                                        vxe_win::autostart::sync(enabled, &exe)
                                                    })
                                                {
                                                    let rollback = app.store.set(
                                                        "autostart",
                                                        serde_json::json!(previous),
                                                    );
                                                    return Err(match rollback {
                                                        Ok(()) => error.to_string(),
                                                        Err(rollback) => format!(
                                                            "{error}；回滚配置失败：{rollback}"
                                                        ),
                                                    });
                                                }
                                                Ok(())
                                            });
                                        app.autostart_error = result
                                            .err()
                                            .map(|error| format!("开机启动设置失败：{error}"));
                                        cx.notify();
                                    })
                                });
                            }
                        }
                    }

                    // Theme mode (manual / system / schedule): 5 s loop plus an
                    // immediate re-check after settings write a theme key.
                    let recheck = cx.update(|cx| refresh_state.read(cx).theme_recheck);
                    if recheck || last_theme_check.elapsed() >= Duration::from_secs(5) {
                        last_theme_check = Instant::now();
                        let switched = cx.update(|cx| {
                            refresh_state.update(cx, |app, cx| {
                                app.theme_recheck = false;
                                let switched = app.apply_resolved_theme();
                                if switched || recheck {
                                    cx.notify();
                                }
                                switched
                            })
                        });
                        if switched {
                            println!("[theme] scheduler switched theme");
                        }
                    }

                    cx.update(|cx| {
                        if let Some(shell) = shell.borrow_mut().as_mut() {
                            shell.sync_taskbar_icons(refresh_state.read(cx).theme);
                        }
                    });

                    // Periodic refresh (15–600 s from Store); manual refresh actions
                    // reset `last_periodic` through the running-refresh guard.
                    let interval = cx.update(|cx| refresh_state.read(cx).store.refresh_seconds());
                    if interval != scheduled_interval {
                        scheduled_interval = interval;
                        last_periodic = Instant::now();
                    }
                    let busy = cx.update(|cx| refresh_state.read(cx).refreshing);
                    let mut started_refresh = false;
                    // USB 拔插：等设备枚举稳定 300ms 后再刷新；上一轮还在读取则继续挂起。
                    if let Some(at) = pending_device_refresh
                        && at.elapsed() >= Duration::from_millis(300)
                        && !busy
                    {
                        pending_device_refresh = None;
                        vxe_win::hid::clear_read_throttle();
                        cx.update(|cx| {
                            refresh_state.update(cx, |app, cx| {
                                app.begin_refresh();
                                cx.notify();
                            });
                        });
                        last_periodic = Instant::now();
                        started_refresh = true;
                    }
                    // USB 拔除后的补扫：重新枚举耳机蓝牙连接与鼠标无线状态。
                    if !started_refresh
                        && let Some(at) = pending_followup_rescan
                        && Instant::now() >= at
                        && !busy
                    {
                        pending_followup_rescan = None;
                        vxe_win::hid::clear_read_throttle();
                        cx.update(|cx| {
                            refresh_state.update(cx, |app, cx| {
                                app.begin_refresh();
                                cx.notify();
                            });
                        });
                        last_periodic = Instant::now();
                        started_refresh = true;
                    }
                    if !busy
                        && !started_refresh
                        && last_periodic.elapsed() >= Duration::from_secs(interval.max(1))
                    {
                        cx.update(|cx| {
                            refresh_state.update(cx, |app, cx| {
                                app.begin_refresh();
                                cx.notify();
                            });
                        });
                        last_periodic = Instant::now();
                    }

                    if let Some(rx) = &tray_rx {
                        while let Ok(event) = rx.try_recv() {
                            match event {
                                vxe_win::tray::TrayEvent::LeftClick => {
                                    if last_left.elapsed() < Duration::from_millis(200) {
                                        continue;
                                    }
                                    last_left = Instant::now();
                                    popup_blur = PopupBlur::default();
                                    open_tray_popup(cx, &shell, &refresh_state).await;
                                }
                                vxe_win::tray::TrayEvent::HoverEnter => {
                                    tray_hovered = true;
                                    println!("[hover] tray enter");
                                }
                                vxe_win::tray::TrayEvent::HoverLeave => {
                                    tray_hovered = false;
                                    println!("[hover] tray leave");
                                    if cx.update(|cx| {
                                        refresh_state.read(cx).scale_preview
                                            != Some(SurfaceId::Tooltip)
                                    }) {
                                        hide_with_motion(
                                            cx,
                                            &shell,
                                            &refresh_state,
                                            SurfaceId::Tooltip,
                                        );
                                    }
                                }
                                vxe_win::tray::TrayEvent::RightClick => {
                                    open_tray_menu(cx, &shell, &refresh_state).await;
                                }
                                vxe_win::tray::TrayEvent::DeviceChanged => {
                                    pending_device_refresh = Some(Instant::now());
                                    // 插拔后无线/蓝牙链路恢复需要一点时间，再补扫一次。
                                    pending_followup_rescan =
                                        Some(Instant::now() + Duration::from_millis(2000));
                                }
                            }
                        }
                    }

                    if let Some(rx) = &taskbar_rx {
                        while let Ok(event) = rx.try_recv() {
                            match event {
                                // 左键只用于拖动，短按无内容；右键与托盘图标右键一致：打开托盘菜单。
                                vxe_win::taskbar::TaskbarEvent::RightClick => {
                                    open_tray_menu(cx, &shell, &refresh_state).await;
                                }
                                vxe_win::taskbar::TaskbarEvent::Dragged { offset } => {
                                    cx.update(|cx| {
                                        refresh_state.update(cx, |app, cx| {
                                            if let Err(error) = app
                                                .store
                                                .set("taskbar_offset", serde_json::json!(offset))
                                            {
                                                eprintln!("[settings] taskbar_offset: {error}");
                                            }
                                            cx.notify();
                                        });
                                    });
                                }
                            }
                        }
                    }

                    let popup_focus = cx.update(|cx| {
                        let app = refresh_state.read(cx);
                        if app.scale_preview == Some(SurfaceId::Popup)
                            || app.window_is_leaving(SurfaceId::Popup)
                        {
                            return None;
                        }
                        shell.borrow().as_ref().and_then(Shell::popup_focused)
                    });
                    if popup_blur.update(Instant::now(), popup_focus) {
                        hide_with_motion(cx, &shell, &refresh_state, SurfaceId::Popup);
                    }

                    if hover_poll.elapsed() >= Duration::from_millis(80) {
                        hover_poll = Instant::now();
                        let (anchor, hold, open, leaving, delay, rows) = cx.update(|cx| {
                            let app = refresh_state.read(cx);
                            let current = shell.borrow();
                            let current = current.as_ref();
                            (
                                current.and_then(|shell| tray_hover_target(shell, tray_hovered)),
                                app.scale_preview == Some(SurfaceId::Tooltip),
                                current.is_some_and(|s| s.surface_visible(SurfaceId::Tooltip)),
                                app.window_is_leaving(SurfaceId::Tooltip),
                                Duration::from_secs_f64(app.store.hover_delay()),
                                tooltip_rows(app),
                            )
                        });
                        let action = tooltip_dwell.update(
                            hover_poll,
                            delay,
                            !hold && anchor.is_some(),
                            open && !hold,
                            leaving,
                        );
                        if action == HoverAction::Hide {
                            hide_with_motion(cx, &shell, &refresh_state, SurfaceId::Tooltip);
                        }
                        if !hold
                            && anchor.is_some()
                            && !gpu_attached(&shell)
                            && !prewarming.replace(true)
                        {
                            let prewarming = prewarming.clone();
                            let shell = shell.clone();
                            cx.spawn(async move |cx| {
                                attach_windowing(cx, &shell).await;
                                prewarming.set(false);
                            })
                            .detach();
                        }
                        if action == HoverAction::Show && gpu_attached(&shell) {
                            cx.update(|cx| {
                                if let Some(current) = shell.borrow_mut().as_mut()
                                    && let Some(rect) = tray_hover_target(current, tray_hovered)
                                {
                                    current.open_hover(cx, rows, rect);
                                    start_motion_ticker(cx, &refresh_state);
                                }
                            });
                        }
                    }

                    let hotkey_pressed = shell
                        .borrow()
                        .as_ref()
                        .is_some_and(Shell::take_hotkey_event);
                    if hotkey_pressed {
                        show_surface(cx, &shell, &refresh_state, SurfaceId::Main, 1).await;
                    }

                    let mut forwarded_args = Vec::new();
                    if let Some(guard) = instance.borrow().as_ref() {
                        while let Ok(forwarded) = guard.second_args_rx().try_recv() {
                            forwarded_args.push(forwarded);
                        }
                    }
                    for forwarded in forwarded_args {
                        if !forwarded.iter().any(|arg| arg == "--tray") {
                            show_surface(cx, &shell, &refresh_state, SurfaceId::Main, 1).await;
                        }
                    }

                    // Real refresh results arrive here; notify every observing view.
                    // The tray is re-derived every tick so settings changes
                    // (style, good/warn tiers, level source) land in 50 ms;
                    // `Shell::refresh_tray` skips unchanged keys. The same beat
                    // advances the Step 7C alert queue (5850 ms per capsule).
                    let (ticks, update_poll) = cx.update(|cx| {
                        let (refreshed, ticks, update_poll) = refresh_state.update(cx, |app, cx| {
                            let refreshed = app.poll_refresh();
                            let diag = app.poll_diag(Instant::now());
                            // The capsule's 5850 ms timer starts only after its
                            // first frame is visible; a vanished window rolls back.
                            if app.alert_showing
                                && app.alert_started.is_none()
                                && !app.alert_position_mode
                            {
                                match shell.borrow().as_ref().and_then(Shell::alert_first_frame) {
                                    Some(true) => {
                                        app.mark_alert_visible(Instant::now());
                                    }
                                    None => {
                                        app.rollback_alert_show();
                                    }
                                    Some(false) => {}
                                }
                            }
                            let update_frequency = app.store.update_frequency();
                            let update_poll = app.update.poll(Instant::now(), update_frequency);
                            let ticks = app.poll_alert_tick(Instant::now());
                            if refreshed || diag || !ticks.is_empty() || update_poll.changed {
                                cx.notify();
                            }
                            (refreshed, ticks, update_poll)
                        });
                        if let Some(shell) = shell.borrow_mut().as_mut() {
                            let app = refresh_state.read(cx);
                            shell.refresh_tray(app);
                            shell.refresh_taskbar_effect(app);
                            if refreshed {
                                let rows = (app.statuses.len(), tooltip_rows(app));
                                shell.refresh_tray_card_sizes(cx, rows.0, rows.1);
                            }
                        }
                        if refreshed {
                            last_periodic = Instant::now();
                        }
                        (ticks, update_poll)
                    });
                    if update_poll.found_update {
                        // 发现可用新版本：沿用现有托盘闪烁样式/时长，图标不可见时不闪。
                        let (seconds, style) = cx.update(|cx| {
                            let app = refresh_state.read(cx);
                            (
                                app.store.tray_blink_seconds() as u32,
                                IconStyle::parse(app.store.tray_icon_style()),
                            )
                        });
                        let blinked = cx.update(|_| {
                            shell
                                .borrow()
                                .as_ref()
                                .is_some_and(|shell| shell.blink_tray(seconds, style))
                        });
                        println!(
                            "[update] new version found; tray blink {seconds}s style={} ok={blinked}",
                            style.as_str()
                        );
                    }
                    if let Some(exe_path) = update_poll.launch {
                        // 先释放单实例互斥体，新进程才能作为首个实例启动。
                        let released = instance.borrow_mut().take();
                        drop(released);
                        let spawn_result = std::process::Command::new(&exe_path)
                            .args(["--surface", "main", "--page", "settings"])
                            .current_dir(
                                exe_path
                                    .parent()
                                    .unwrap_or_else(|| std::path::Path::new(".")),
                            )
                            .spawn();
                        match spawn_result {
                            Ok(_) => {
                                println!("[update] launched {}", exe_path.display());
                                pending_update_quit =
                                    Some(Instant::now() + Duration::from_millis(320));
                            }
                            Err(error) => {
                                println!("[update] launch failed: {error}");
                                cx.update(|cx| {
                                    refresh_state.update(cx, |app, cx| {
                                        app.update
                                            .launch_failed(&exe_path, &error.to_string());
                                        cx.notify();
                                    });
                                });
                                if instance.borrow().is_none()
                                    && let Ok(Acquire::First(guard)) =
                                        acquire(&instance_name_for_run)
                                {
                                    *instance.borrow_mut() = Some(guard);
                                }
                            }
                        }
                    }

                    // Window / tray / sound effects for the alert timeline. The
                    // `alert_mode` mapping is applied on every shown capsule:
                    // popup = window + sound, tray = blink only, both = all three.
                    for tick in ticks {
                        match tick {
                            AlertTick::Show(payload) => {
                                let (mode, sound, sound_file, blink_seconds, icon_style) = cx
                                    .update(|cx| {
                                        let app = refresh_state.read(cx);
                                        (
                                            AlertMode::from_store(&app.store),
                                            app.store.alert_sound(),
                                            app.store.alert_sound_file(),
                                            app.store.tray_blink_seconds() as u32,
                                            IconStyle::parse(app.store.tray_icon_style()),
                                        )
                                    });
                                println!(
                                    "[alert] show device={} level={} mode={:?}",
                                    payload.device, payload.battery, mode
                                );
                                if mode.shows_popup() {
                                    let shown =
                                        show_alert_surface(cx, &shell, &refresh_state).await;
                                    if !shown {
                                        cx.update(|cx| {
                                            refresh_state.update(cx, |app, _| {
                                                app.rollback_alert_show();
                                            });
                                        });
                                    }
                                    if sound {
                                        let played = cx.update(|_| {
                                            shell.borrow().as_ref().is_some_and(|shell| {
                                                shell.play_alert_sound(&sound_file)
                                            })
                                        });
                                        println!("[alert] sound file={sound_file} played={played}");
                                    }
                                } else {
                                    cx.update(|cx| {
                                        refresh_state.update(cx, |app, _| {
                                            app.rollback_alert_show();
                                        });
                                    });
                                }
                                if mode.blinks_tray() {
                                    let blinked = cx.update(|_| {
                                        shell.borrow().as_ref().is_some_and(|shell| {
                                            shell.blink_tray(blink_seconds, icon_style)
                                        })
                                    });
                                    println!(
                                        "[alert] tray blink {blink_seconds}s style={} ok={blinked}",
                                        icon_style.as_str()
                                    );
                                }
                            }
                            AlertTick::ShowTest { payload, sound } => {
                                println!(
                                    "[alert] test popup device={} level={}",
                                    payload.device, payload.battery
                                );
                                let shown = show_alert_surface(cx, &shell, &refresh_state).await;
                                if !shown {
                                    cx.update(|cx| {
                                        refresh_state.update(cx, |app, _| {
                                            app.rollback_alert_show();
                                        });
                                    });
                                }
                                if let Some(file) = sound {
                                    let played = shell
                                        .borrow()
                                        .as_ref()
                                        .is_some_and(|shell| shell.play_alert_sound(&file));
                                    println!("[alert] test sound played={played}");
                                }
                            }
                            AlertTick::Hide => {
                                cx.update(|cx| {
                                    if let Some(shell) = shell.borrow_mut().as_mut() {
                                        shell.hide_alert(cx);
                                    }
                                });
                                println!("[alert] hide");
                            }
                            AlertTick::Blink { seconds, style } => {
                                let blinked = cx.update(|_| {
                                    shell
                                        .borrow()
                                        .as_ref()
                                        .is_some_and(|shell| shell.blink_tray(seconds, style))
                                });
                                println!(
                                    "[alert] tray blink {seconds}s style={} ok={blinked}",
                                    style.as_str()
                                );
                            }
                        }
                    }

                    cx.update(|cx| {
                        if let Some(shell) = shell.borrow_mut().as_mut() {
                            // 空闲窗口尺寸检测降为 200ms 一次，减少每 50ms 的 Win32 查询。
                            if last_resize_poll.elapsed() >= Duration::from_millis(200) {
                                last_resize_poll = Instant::now();
                                shell.poll_resize(cx);
                            }
                            shell.sync_diag_fit(cx);
                        }
                    });

                    let detach = cx.update(|cx| {
                        shell
                            .borrow_mut()
                            .as_mut()
                            .is_some_and(|shell| shell.reap(cx))
                    });
                    if detach {
                        let result = cx
                            .update(|cx| cx.request_windowing(WindowingRequest::Headless))
                            .await;
                        match result {
                            Ok(()) => cx.update(|cx| {
                                if let Some(shell) = shell.borrow_mut().as_mut() {
                                    shell.on_detached(cx);
                                }
                            }),
                            Err(error) => println!("[main] idle detach failed: {error:#}"),
                        }
                    }
                }
            })
            .detach();
        });

    if let Some(mut shell) = shell.borrow_mut().take() {
        shell.shutdown();
    }
    if let Some(guard) = instance.borrow_mut().take() {
        guard.shutdown();
    }
}

/// Debug-build QA hook: load the original-baseline fixture statuses for pixel diffs.
///
/// `VXE_GPUI_STATUSES` points at `fixtures/device_statuses.json`;
/// `VXE_GPUI_SCENARIO` selects the scenario key (default `devices-3`). Ignored
/// entirely in release builds.
fn qa_fixture_statuses() -> Option<Vec<vxe_core::battery::DeviceStatus>> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let path = std::env::var("VXE_GPUI_STATUSES").ok()?;
    let scenario = std::env::var("VXE_GPUI_SCENARIO").unwrap_or_else(|_| "devices-3".to_owned());
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("[main] QA statuses unreadable ({path}): {error}");
            return None;
        }
    };
    let json: serde_json::Value = match serde_json::from_str(&text) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("[main] QA statuses invalid JSON: {error}");
            return None;
        }
    };
    let list = json.get(&scenario)?.clone();
    match serde_json::from_value(list) {
        Ok(statuses) => Some(statuses),
        Err(error) => {
            eprintln!("[main] QA statuses scenario {scenario} invalid: {error}");
            None
        }
    }
}

/// Debug-build QA hook: pin the alert payload for static parity captures.
///
/// `VXE_GPUI_ALERT="<device>:<level>[:<color>]"`, e.g. `设备:20:red` matches the
/// Original baseline alert golden. Ignored entirely in release builds.
fn qa_fixture_alert() -> Option<vxe_core::refresh_policy::AlertPayload> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let raw = std::env::var("VXE_GPUI_ALERT").ok()?;
    let mut parts = raw.split(':');
    let device = parts.next().filter(|part| !part.is_empty())?;
    let battery = parts.next().and_then(|part| part.parse::<u8>().ok())?;
    let color = parts
        .next()
        .filter(|part| !part.is_empty())
        .map(str::to_owned);
    Some(vxe_core::refresh_policy::AlertPayload::new(
        device, battery, color,
    ))
}

fn gpu_attached(shell: &SharedShell) -> bool {
    shell
        .borrow()
        .as_ref()
        .is_some_and(|shell| shell.gpu_attached())
}

/// Tooltip row count: 悬停面板始终隐去未连接条目，限制在卡片的 1..=6 行。
fn tooltip_rows(app: &AppState) -> usize {
    app.statuses
        .iter()
        .filter(|status| status.state != BatteryState::Absent)
        .count()
        .clamp(1, 6)
}

fn tray_hover_target(shell: &Shell, tray_hovered: bool) -> Option<(i32, i32, i32, i32)> {
    if [SurfaceId::Popup, SurfaceId::Menu, SurfaceId::Add]
        .into_iter()
        .any(|id| shell.surface_visible(id))
    {
        return None;
    }
    let rect = shell.tray_rect();
    let qa = shell::qa_tray_hover();
    let cursor = vxe_win::winutil::cursor_pos();
    let cursor_inside =
        rect.is_some_and(|rect| cursor.is_some_and(|pos| shell::point_in_rect(rect, pos)));
    // NIN_POPUPOPEN/CLOSE tell us the pointer is on the icon even when
    // `Shell_NotifyIconGetRect` fails (overflow panel); fall back to a small
    // cursor rect for anchoring in that case.
    if !qa && !tray_hovered && !cursor_inside {
        return None;
    }
    let anchor = match rect {
        Some(rect) if !vxe_win::tray::rect_looks_like_chevron(rect.2 - rect.0, rect.3 - rect.1) => {
            rect
        }
        _ => {
            let (x, y) = cursor?;
            (x - 16, y - 16, x + 16, y + 16)
        }
    };
    if qa {
        static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if LOGGED
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .is_multiple_of(10)
        {
            println!(
                "[hover] anchor={anchor:?} entered={tray_hovered} rect={rect:?} gpu={}",
                shell.gpu_attached()
            );
        }
    }
    Some(anchor)
}

fn hide_with_motion(
    cx: &mut AsyncApp,
    shell: &SharedShell,
    state: &Entity<AppState>,
    id: SurfaceId,
) {
    let generation = cx.update(|cx| {
        if !shell
            .borrow()
            .as_ref()
            .is_some_and(|shell| shell.surface_visible(id))
            || state.read(cx).window_is_leaving(id)
        {
            return None;
        }
        let candidate = {
            let borrowed = shell.borrow();
            borrowed.as_ref().and_then(|s| s.flight(cx, id, true))
        };
        // 收回目标按触发点所属窗口判定（主窗或添加窗）：目标窗可见、未最小化，
        // 且触发点中心的最上层窗口仍是正在关闭的面板（或目标窗本身）才回飞；否则原地淡出。
        let target_surface = cx
            .try_global::<crate::fluid::Triggers>()
            .and_then(|triggers| {
                triggers
                    .active
                    .get(&id)
                    .map(|key| crate::fluid::trigger_surface(key))
            })
            .unwrap_or(SurfaceId::Main);
        let flight = candidate.filter(|f| {
            if !crate::fluid::panel(id) {
                return true;
            }
            let Some((target_hwnd, target_visible)) = shell
                .borrow()
                .as_ref()
                .and_then(|s| s.surface_handle(target_surface))
            else {
                return false;
            };
            let point = (
                (f.source[0] + f.source[2] * 0.5).round() as i32,
                (f.source[1] + f.source[3] * 0.5).round() as i32,
            );
            // 设备库会盖满来源窗，但它是从来源窗胶囊展开的，关闭时按「添加设备」同样回飞。
            if id == SurfaceId::Library {
                let covered = vxe_win::hwnd::closing_target_visible_covered(
                    target_hwnd,
                    f.hwnd,
                    target_visible,
                    point,
                );
                covered
                    || (target_surface == SurfaceId::Add
                        && vxe_win::hwnd::closing_target_visible_owned(
                            target_hwnd,
                            f.hwnd,
                            target_visible,
                            point,
                        ))
            } else {
                vxe_win::hwnd::closing_target_visible_owned(
                    target_hwnd,
                    f.hwnd,
                    target_visible,
                    point,
                )
            }
        });
        let handle = shell.borrow().as_ref().and_then(|s| s.motion_window(id));
        let landing_request = flight.and_then(|f| {
            let (hwnd, true) = shell
                .borrow()
                .as_ref()?
                .surface_handle(target_surface)?
            else {
                return None;
            };
            Some((hwnd, f.source))
        });
        let generation = state.update(cx, |app, cx| {
            let generation = app.begin_window_leave(id);
            if let Some(motion) = app.window_motion.get_mut(&id) {
                motion.flight = flight;
                motion.landing = None;
                if flight.is_some() {
                    motion.fade_from = None;
                }
                motion.window = handle;
            }
            cx.notify();
            generation
        });
        if let (Some(f), Some(handle)) = (flight, handle) {
            let state_for_frame = state.clone();
            let _ = handle.update(cx, |_, window, _cx| {
                // Expand back to the flight canvas inside the frame callback so
                // the first retract frame is drawn/presented right after the
                // resize (resizing the swapchain outside a draw flashes blank).
                window.on_next_frame(move |window, cx| {
                    let current = {
                        let app = state_for_frame.read(cx);
                        app.is_current_motion(id, generation)
                            && app
                                .window_motion
                                .get(&id)
                                .is_some_and(|m| m.flight.is_some())
                    };
                    if !current {
                        return;
                    }
                    let surface = vxe_win::hwnd::Surface::from_raw(f.hwnd);
                    let canvas = f.canvas();
                    let inset = surface.frame_inset().unwrap_or((0, 0));
                    let target = [
                        canvas[0],
                        canvas[1],
                        canvas[2] + inset.0,
                        canvas[3] + inset.1,
                    ];
                    let cover = surface.outer_rect().and_then(|rect| {
                        (rect.left != target[0] || rect.top != target[1])
                            .then(|| {
                                vxe_win::hwnd::SnapshotCover::capture_and_show([
                                    rect.left,
                                    rect.top,
                                    rect.right - rect.left,
                                    rect.bottom - rect.top,
                                ])
                            })
                            .flatten()
                    });
                    if cover.is_some() {
                        surface.hide_shape();
                    }
                    f.set_bounds(f.canvas(), window, cx);
                    if cover.is_none() {
                        surface.clear_shape();
                    }
                    if let Some(cover) = cover {
                        let hwnd = f.hwnd;
                        window.on_next_frame(move |_, _| {
                            drop(cover);
                            vxe_win::hwnd::Surface::from_raw(hwnd).clear_shape();
                        });
                    }
                    window.refresh();
                });
                window.refresh();
            });
        }
        start_motion_ticker(cx, state);
        Some((
            generation,
            state.read(cx).window_motion[&id].duration_ms(),
            target_surface,
            landing_request,
        ))
    });
    let Some((generation, ms, target_surface, landing_request)) = generation else {
        return;
    };
    if let Some((hwnd, source)) = landing_request {
        let landing_state = state.clone();
        cx.spawn(async move |cx| {
            let landing = cx
                .background_executor()
                .spawn(async move { services::theme_reveal::landing_backdrop(hwnd, source) })
                .await;
            let _ = cx.update(|cx| {
                landing_state.update(cx, |app, cx| {
                    if !app.is_current_motion(id, generation) {
                        return;
                    }
                    if let Some(motion) = app.window_motion.get_mut(&id)
                        && motion.flight.is_some()
                    {
                        motion.landing = landing;
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }
    let shell = shell.clone();
    let state = state.clone();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(ms))
            .await;
        let queued = cx.update(|cx| {
            let app = state.read(cx);
            if app.motion_freeze.is_some()
                || !app.is_current_motion(id, generation)
                || app.window_motion[&id].flight.is_none()
            {
                return false;
            }
            let source_window = {
                let borrowed = shell.borrow();
                let shell_ref = borrowed.as_ref();
                shell_ref
                    .and_then(|s| s.motion_window(target_surface))
                    .or_else(|| shell_ref.and_then(|s| s.motion_window(SurfaceId::Main)))
            };
            let Some(source_window) = source_window else {
                return false;
            };
            let shell = shell.clone();
            let state = state.clone();
            source_window
                .update(cx, |_, window, _| {
                    window.on_next_frame(move |window, cx| {
                        let app = state.read(cx);
                        if app.motion_freeze.is_some() || !app.is_current_motion(id, generation) {
                            return;
                        }
                        cx.default_global::<fluid::Triggers>().release(id);
                        window.refresh();
                        // GPUI presents the dirty window before the next foreground task runs.
                        cx.spawn(async move |cx| {
                            cx.update(|cx| finish_leave(cx, &shell, &state, id, generation));
                        })
                        .detach();
                    });
                    window.refresh();
                })
                .is_ok()
        });
        if queued {
            // A minimized or closed source window may never get the requested frame.
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
        }
        cx.update(|cx| finish_leave(cx, &shell, &state, id, generation));
    })
    .detach();
}

fn finish_leave(
    cx: &mut gpui::App,
    shell: &SharedShell,
    state: &Entity<AppState>,
    id: SurfaceId,
    generation: u64,
) {
    let app = state.read(cx);
    if app.motion_freeze.is_some() || !app.is_current_motion(id, generation) {
        return;
    }
    if let Some(shell) = shell.borrow_mut().as_mut() {
        // Fluid panels are recreated fresh on every open: destroy them right away
        // instead of leaving a hidden taskbar entry for the 5 s reaper.
        if app.window_motion[&id].flight.is_some() || crate::fluid::panel(id) {
            shell.close_surface(cx, id);
        } else {
            shell.hide(id);
        }
    }
    if fluid::panel(id) {
        cx.default_global::<fluid::Triggers>().release(id);
    }
    state.update(cx, |app, cx| {
        app.clear_window_motion(id);
        if id == SurfaceId::Inspector {
            app.clear_card_preview();
        }
        cx.notify();
    });
}

async fn attach_windowing(cx: &mut AsyncApp, shell: &SharedShell) -> bool {
    if !gpu_attached(shell) {
        let attached = cx
            .update(|cx| {
                cx.request_windowing(WindowingRequest::Windowed(GraphicalEnvironment::detect()))
            })
            .await;
        match attached {
            Ok(()) => {
                cx.update(|_| {
                    if let Some(shell) = shell.borrow_mut().as_mut() {
                        shell.on_attached();
                    }
                });
            }
            Err(error) => {
                println!("[main] attach failed: {error:#}");
                return false;
            }
        }
    }
    true
}

/// 托盘左键：隐藏 Tooltip/Menu 后打开设备弹层并触发刷新。
async fn open_tray_popup(cx: &mut AsyncApp, shell: &SharedShell, state: &Entity<AppState>) {
    let rows = cx.update(|cx| {
        state.update(cx, |app, cx| {
            if matches!(
                app.scale_preview,
                Some(SurfaceId::Popup | SurfaceId::Tooltip)
            ) {
                app.scale_preview = None;
            }
            app.clear_window_motion(SurfaceId::Tooltip);
            app.clear_window_motion(SurfaceId::Menu);
            cx.notify();
        });
        if let Some(shell) = shell.borrow_mut().as_mut() {
            shell.hide(SurfaceId::Tooltip);
            shell.hide(SurfaceId::Menu);
        }
        let app = state.read(cx);
        app.statuses.len()
    });
    show_surface(cx, shell, state, SurfaceId::Popup, rows).await;
    cx.update(|cx| {
        state.update(cx, |app, cx| {
            if app.begin_refresh() {
                cx.notify();
            }
        })
    });
}

/// 托盘右键 / 任务栏效果右键：隐藏 Tooltip/Popup 后打开托盘菜单。
async fn open_tray_menu(cx: &mut AsyncApp, shell: &SharedShell, state: &Entity<AppState>) {
    cx.update(|cx| {
        if let Some(shell) = shell.borrow_mut().as_mut() {
            shell.hide(SurfaceId::Tooltip);
            shell.hide(SurfaceId::Popup);
        }
        state.update(cx, |app, cx| {
            if matches!(
                app.scale_preview,
                Some(SurfaceId::Popup | SurfaceId::Tooltip)
            ) {
                app.scale_preview = None;
            }
            app.clear_window_motion(SurfaceId::Tooltip);
            app.clear_window_motion(SurfaceId::Popup);
            cx.notify();
        });
    });
    show_surface(cx, shell, state, SurfaceId::Menu, 1).await;
}

async fn show_surface(
    cx: &mut AsyncApp,
    shell: &SharedShell,
    state: &Entity<AppState>,
    id: SurfaceId,
    rows: usize,
) {
    if !attach_windowing(cx, shell).await {
        return;
    }
    cx.update(|cx| {
        if let Some(shell) = shell.borrow_mut().as_mut() {
            shell.open(cx, id, rows, None);
        }
        start_motion_ticker(cx, state);
    });
    let spec = window_spec(id);
    println!("[main] opened {} (rows={rows})", spec.api_label());
}

/// Show the low-battery capsule from the alert queue (Step 7C).
///
/// Attaches the GPU when the idle reaper detached it, then lets
/// [`Shell::show_alert`] drop the previous hidden capsule (its NotificationView
/// timeline has already settled) and open a fresh one for the queued payload.
async fn show_alert_surface(
    cx: &mut AsyncApp,
    shell: &SharedShell,
    state: &Entity<AppState>,
) -> bool {
    if !attach_windowing(cx, shell).await {
        return false;
    }
    let opened = cx.update(|cx| {
        let was_preview = state.update(cx, |app, cx| {
            if app.scale_preview != Some(SurfaceId::Alert) {
                return false;
            }
            app.scale_preview = None;
            cx.notify();
            true
        });
        let opened = if let Some(shell) = shell.borrow_mut().as_mut() {
            if was_preview {
                shell.hide_alert(cx);
            }
            shell.show_alert(cx);
            shell.alert_first_frame().is_some()
        } else {
            false
        };
        start_motion_ticker(cx, state);
        opened
    });
    if opened {
        println!("[main] opened alert (notification capsule)");
    }
    opened
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn only_immediate_window_requests_need_gpu_at_launch() {
        for (explicit, all, cycle_open, wants_window) in [
            (false, false, None, false),
            (true, false, None, true),
            (false, true, None, true),
            (false, false, Some(1), true),
        ] {
            assert_eq!(
                startup_needs_windowing(explicit, all, cycle_open),
                wants_window
            );
        }
    }
}

#[cfg(all(test, windows))]
mod icon_tests {
    use windows::Win32::System::LibraryLoader::{FindResourceW, GetModuleHandleW};
    use windows::Win32::UI::WindowsAndMessaging::RT_GROUP_ICON;
    use windows::core::PCWSTR;

    #[test]
    fn application_pe_contains_all_three_icon_groups() {
        // SAFETY: The null name selects the current executable; the group names
        // are numeric resource IDs, not pointers to strings.
        unsafe {
            let module = GetModuleHandleW(None).expect("test executable has a module handle");
            for id in [1u16, 2, 3] {
                assert!(
                    !FindResourceW(Some(module), PCWSTR(id as _), RT_GROUP_ICON).is_invalid(),
                    "missing icon group {id} from the executable"
                );
            }
        }
    }
}
