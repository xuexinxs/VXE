//! Device diagnostics UI: card mode popover + in-window test/result modal.
//!
//! 入口只在设备页卡片右上角；模式选择层和测试窗口复用主窗主题 token 与组件。
//! 不提供复制文本、不自动上传日志；打开反馈收集表直接调用系统默认浏览器。

use gpui::prelude::*;
use gpui::{
    AnyElement, App, BoxShadow, ClickEvent, Div, Entity, FontWeight, Hsla, IntoElement,
    MouseButton, Rgba, SharedString, Window, div, px, svg,
};
use vxe_ui::Theme;
use vxe_ui::metrics::{Metrics, main_outer_size};
use vxe_ui::primitives::{
    ControlStyle, PillButtonVariant, PressExt, ScrollViewState, TextField, icon_button,
    scroll_delta_px, scroll_view,
};
use vxe_ui::text::{FONT_BODY, FONT_MONO};
use vxe_ui::tokens::Tokens;

use crate::services::diagnose::{DiagMode, DiagResult, FEEDBACK_URL, StageStatus};
use crate::state::{AppState, DiagOrigin, DiagPopover, DiagSession};

pub(crate) const DIAG_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12h4l2.2-5 4.2 10 2.2-5H21"/></svg>"#;

pub(crate) fn diag_icon(size_px: f32, color: impl Into<Hsla>) -> impl IntoElement {
    svg()
        .data(DIAG_ICON_SVG.as_bytes())
        .size(px(size_px))
        .text_color(color)
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn text(
    text: impl Into<SharedString>,
    size_design: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    let size = metrics.font(size_design);
    div()
        .flex_none()
        .font_family(FONT_BODY)
        .text_size(px(size))
        .line_height(px((size * 1.28).max(1.0)))
        .font_weight(weight)
        .text_color(color)
        .child(text.into())
}

fn text_block(
    text: impl Into<SharedString>,
    size_design: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    let size = metrics.font(size_design);
    div()
        .flex_none()
        .min_w(px(0.0))
        .whitespace_normal()
        .font_family(FONT_BODY)
        .text_size(px(size))
        .line_height(px((size * 1.45).max(1.0)))
        .font_weight(weight)
        .text_color(color)
        .child(text.into())
}

/// Same metrics as [`text`] but allowed to wrap inside a constrained width.
fn text_wrap(
    text: impl Into<SharedString>,
    size_design: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    let size = metrics.font(size_design);
    div()
        .flex_none()
        .min_w(px(0.0))
        .whitespace_normal()
        .font_family(FONT_BODY)
        .text_size(px(size))
        .line_height(px((size * 1.28).max(1.0)))
        .font_weight(weight)
        .text_color(color)
        .child(text.into())
}

fn monospace_block(
    text: impl Into<SharedString>,
    size_design: f32,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    let size = metrics.font(size_design);
    div()
        .flex_none()
        .min_w(px(0.0))
        .whitespace_normal()
        .font_family(FONT_MONO)
        .text_size(px(size))
        .line_height(px((size * 1.42).max(1.0)))
        .text_color(color)
        .child(text.into())
}

fn breakable_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    for ch in path.chars() {
        out.push(ch);
        if matches!(ch, '\\' | '/' | '_' | '-') {
            out.push('\u{200B}');
        }
    }
    out
}

fn truncate_detail(detail: &str, limit: usize) -> String {
    let count = detail.chars().count();
    if count <= limit {
        return detail.to_string();
    }
    let head: String = detail.chars().take(limit).collect();
    format!("{head}…")
}

fn size_text(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn chip(
    label: impl Into<SharedString>,
    fg: Hsla,
    border: Hsla,
    bg: Hsla,
    metrics: Metrics,
) -> Div {
    let size = metrics.font(12.5);
    div()
        .flex_none()
        .px(px(metrics.s(9.0)))
        .py(px(metrics.s(3.0)))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .font_family(FONT_BODY)
        .text_size(px(size))
        .line_height(px(size * 1.25))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .child(label.into())
}

#[derive(Clone, Copy)]
enum ButtonKind {
    Primary,
    Neutral,
    AccentGhost,
    DangerGhost,
}

#[allow(clippy::too_many_arguments)]
fn action_button(
    id: &'static str,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    disabled: bool,
    height_design: f32,
    metrics: Metrics,
    tokens: &'static Tokens,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let accent: Hsla = tokens.color("accent").into();
    let accent_fg: Hsla = tokens.color("accent-fg").into();
    let ink: Hsla = tokens.ink().into();
    let card_line: Hsla = tokens.color("card-line").into();
    let card_soft: Hsla = tokens.color("card-soft").into();
    let danger_line: Hsla = tokens.color("danger-line").into();
    let danger_bg: Hsla = tokens.color("danger-bg").into();
    let red_text: Hsla = tokens.color("red-text").into();
    let (bg, border, fg, hover_bg) = match kind {
        ButtonKind::Primary => (accent, accent, accent_fg, accent.opacity(0.88)),
        ButtonKind::Neutral => (card_soft, card_line, ink, tokens.color("card-hi").into()),
        ButtonKind::AccentGhost => (
            accent.opacity(0.14),
            accent.opacity(0.5),
            accent,
            accent.opacity(0.24),
        ),
        ButtonKind::DangerGhost => (danger_bg, danger_line, red_text, danger_bg.opacity(0.22)),
    };
    let size = metrics.font(15.0);
    let button = div()
        .id(id)
        .flex_none()
        .h(px(metrics.s(height_design)))
        .px(px(metrics.s(18.0)))
        .rounded(px(metrics.s(10.0)))
        .border_1()
        .border_color(border)
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_color(fg)
        .font_family(FONT_BODY)
        .text_size(px(size))
        .line_height(px((size * 1.2).max(1.0)))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label.into());
    if disabled {
        return button.opacity(0.45).into_any_element();
    }
    button
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .on_click(on_click)
        .press_feedback()
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_layers(
    state: &Entity<AppState>,
    field: &Entity<TextField>,
    app: &AppState,
    theme: &Theme,
    tokens: &'static Tokens,
    metrics: Metrics,
    window_size: (f32, f32),
    origin: DiagOrigin,
) -> Option<AnyElement> {
    if let Some(session) = app.diag.session.as_ref()
        && session.origin == origin
    {
        return Some(render_session(
            state,
            session,
            theme,
            tokens,
            metrics,
            window_size,
            app.ui_scale(),
        ));
    }
    app.diag
        .popover
        .as_ref()
        .filter(|popover| popover.origin == origin)
        .map(|popover| render_popover(state, popover, field, tokens, metrics, window_size))
}

// ---------------------------------------------------------------------------
// Mode selection popover
// ---------------------------------------------------------------------------

fn render_popover(
    state: &Entity<AppState>,
    popover: &DiagPopover,
    field: &Entity<TextField>,
    tokens: &'static Tokens,
    metrics: Metrics,
    window_size: (f32, f32),
) -> AnyElement {
    let ink: Hsla = tokens.ink().into();
    let ink2: Hsla = tokens.color("ink-2").into();
    let accent: Hsla = tokens.color("accent").into();
    let amber: Hsla = tokens.color("amber-text").into();
    let accent_soft: Hsla = tokens.color("accent-soft").into();
    let card_line: Hsla = tokens.color("card-line").into();
    let card_soft: Hsla = tokens.color("card-soft").into();
    let panel_bg: Hsla = tokens.color("menu-solid").into();
    let shadow_color = Hsla::from(Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.42,
    });

    // 模式选择层整体放大到原尺寸的 1.5 倍以上（334 → 510 设计像素）。
    // 添加设备窗更窄：左右各留 16，水平居中，垂直按面板高度居中。
    let (width, left, top) = if popover.origin == DiagOrigin::Add {
        let width = metrics.s(510.0).min((window_size.0 - 32.0).max(300.0));
        let left = ((window_size.0 - width) * 0.5).max(8.0);
        let top = ((window_size.1 - metrics.s(360.0)) * 0.5).max(8.0);
        (width, left, top)
    } else {
        let width = metrics.s(510.0).min((window_size.0 - 16.0).max(300.0));
        let panel_h = metrics.s(440.0);
        let mut left = popover.anchor.0 - width * 0.5;
        left = left.max(8.0).min((window_size.0 - width - 8.0).max(8.0));
        let mut top = popover.anchor.1 + 10.0;
        if top + panel_h > window_size.1 - 8.0 {
            top = (popover.anchor.1 - panel_h - 10.0).max(8.0);
        }
        (width, left, top)
    };

    let target = &popover.target;
    let device_summary = format!(
        "{} · {}{}\n匹配协议 {} · {} {}",
        target.name,
        if target.vid.is_empty() {
            "—".to_string()
        } else {
            format!("{}:{}", target.vid, target.pid)
        },
        if target.link.is_empty() {
            String::new()
        } else {
            format!(" · {}", target.link)
        },
        target.profile,
        target.identity_label,
        target.identity,
    );
    let blocked_line = popover
        .blocked
        .map(|reason| format!("在场 · 读不到 · {}", reason.summary()));

    let backdrop_state = state.clone();
    let normal_state = state.clone();
    let full_state = state.clone();
    let close_state = state.clone();

    let normal_button = div()
        .id("diag-mode-normal")
        .flex_1()
        .min_w(px(0.0))
        .px(px(metrics.s(10.0)))
        .py(px(metrics.s(15.0)))
        .rounded(px(metrics.s(12.0)))
        .border_1()
        .border_color(accent.opacity(0.45))
        .bg(accent.opacity(0.12))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(metrics.s(4.0)))
        .cursor_pointer()
        .hover(move |style| style.bg(accent.opacity(0.22)))
        .on_click(move |_, _, cx| {
            let state = normal_state.clone();
            state.update(cx, |app, cx| {
                let _ = app.start_diag(DiagMode::Normal);
                cx.notify();
            });
        })
        .child(text("普通测试", 17.0, FontWeight::BOLD, accent, metrics))
        .child(text(
            "≤ 3 秒 · 当前协议",
            13.0,
            FontWeight::NORMAL,
            ink2,
            metrics,
        ))
        .press_feedback();
    let full_button = div()
        .id("diag-mode-full")
        .flex_1()
        .min_w(px(0.0))
        .px(px(metrics.s(10.0)))
        .py(px(metrics.s(15.0)))
        .rounded(px(metrics.s(12.0)))
        .border_1()
        .border_color(card_line)
        .bg(card_soft)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(metrics.s(4.0)))
        .cursor_pointer()
        .hover(move |style| style.bg(tokens.color("card-hi")))
        .on_click(move |_, _, cx| {
            let state = full_state.clone();
            state.update(cx, |app, cx| {
                let _ = app.start_diag(DiagMode::Full);
                cx.notify();
            });
        })
        .child(text("全量测试", 17.0, FontWeight::BOLD, ink, metrics))
        .child(text(
            "≤ 30 秒 · 多轮采样",
            13.0,
            FontWeight::NORMAL,
            ink2,
            metrics,
        ))
        .press_feedback();

    let close_button = div()
        .id("diag-popover-close")
        .absolute()
        .top(px(metrics.s(10.0)))
        .right(px(metrics.s(10.0)))
        .size(px(metrics.s(28.0)))
        .rounded(px(metrics.s(8.0)))
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |style| style.bg(tokens.color("card-hi")))
        .on_click(move |_, _, cx| {
            let state = close_state.clone();
            state.update(cx, |app, cx| {
                if app.close_diag_popover() {
                    cx.notify();
                }
            });
        })
        .child(vxe_ui::icons::line_icon(
            vxe_ui::icons::LineIconName::Close,
            metrics.s(14.0),
            ink2,
        ))
        .press_feedback();

    let panel = div()
        .id("diag-mode-popover")
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .occlude()
        .px(px(metrics.s(22.0)))
        .py(px(metrics.s(20.0)))
        .rounded(px(metrics.s(16.0)))
        .border_1()
        .border_color(card_line)
        .bg(panel_bg)
        .shadow(vec![
            BoxShadow::new(px(0.0), px(metrics.s(14.0)), shadow_color)
                .blur_radius(px(metrics.s(40.0))),
        ])
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(close_button)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(metrics.s(10.0)))
                .child(text("诊断并反馈", 19.0, FontWeight::BOLD, ink, metrics))
                .child(chip(
                    "仅当前设备",
                    accent,
                    accent.opacity(0.45),
                    accent_soft,
                    metrics,
                )),
        )
        .child(
            div()
                .mt(px(metrics.s(10.0)))
                .child(text_block(device_summary, 14.3, FontWeight::NORMAL, ink2, metrics).text_center()),
        )
        .when_some(blocked_line, |el, line| {
            el.child(
                div()
                    .mt(px(metrics.s(4.0)))
                    .child(text_block(line, 14.3, FontWeight::NORMAL, amber, metrics).text_center()),
            )
        })
        .child(
            div()
                .mt(px(metrics.s(14.0)))
                .flex()
                .flex_col()
                .items_center()
                .child(text(
                    "实际型号（可选，用于判断显示型号是否认错）",
                    13.5,
                    FontWeight::NORMAL,
                    ink2,
                    metrics,
                ))
                .child(div().mt(px(metrics.s(7.0))).w_full().child(field.clone())),
        )
        .child(
            div()
                .mt(px(metrics.s(16.0)))
                .flex()
                .gap(px(metrics.s(10.0)))
                .child(normal_button)
                .child(full_button),
        )
        .child(
            div().mt(px(metrics.s(14.0))).child(
                text_block(
                    "只读查询，不写配置；日志写到 exe 同目录（diag-normal-设备名.txt / diag-full-设备名.txt，设备名空格用 _），完成后在测试窗口内显示日志路径与「打开反馈收集表」按钮。",
                    13.0,
                    FontWeight::NORMAL,
                    ink2,
                    metrics,
                )
                .text_center(),
            ),
        );

    let backdrop = div()
        .id("diag-popover-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let state = backdrop_state.clone();
            state.update(cx, |app, cx| {
                if app.close_diag_popover() {
                    cx.notify();
                }
            });
        });

    div()
        .absolute()
        .inset_0()
        .child(backdrop)
        .child(panel)
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Test window
// ---------------------------------------------------------------------------

fn stage_mark(status: StageStatus, metrics: Metrics, tokens: &'static Tokens) -> Div {
    let (glyph, color): (&str, Hsla) = match status {
        StageStatus::Ok => ("✓", tokens.color("green-text").into()),
        StageStatus::Fail => ("✗", tokens.color("red-text").into()),
        StageStatus::Wait => ("…", tokens.color("amber-text").into()),
        StageStatus::Info => ("i", tokens.color("accent").into()),
    };
    let size = metrics.s(22.0);
    let font = metrics.font(13.0);
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .bg(color.opacity(0.16))
        .flex()
        .items_center()
        .justify_center()
        .font_family(FONT_BODY)
        .text_size(px(font))
        .line_height(px(font * 1.1))
        .font_weight(FontWeight::BOLD)
        .text_color(color)
        .child(glyph)
}

fn char_units(ch: char) -> f32 {
    if ch.is_ascii() { 0.56 } else { 1.0 }
}

/// Row `border_1()` takes 1 unscaled px per edge (top+bottom / left+right).
const STAGE_ROW_BORDER: f32 = 2.0;

/// Estimated stage record height in logical px (matches the rendered row metrics).
fn estimate_stage_height(stages: &[crate::services::diagnose::DiagStage], text_width: f32, metrics: Metrics) -> f32 {
    if stages.is_empty() {
        return metrics.s(30.0);
    }
    let title_font = metrics.font(15.5);
    let detail_font = metrics.font(13.5);
    let title_line = (title_font * 1.28).max(1.0);
    let detail_line = (detail_font * 1.45).max(1.0);
    let row_chrome = metrics.s(8.0) * 2.0 + STAGE_ROW_BORDER;
    let width = text_width.max(1.0);
    let mut total = 0.0;
    for (index, stage) in stages.iter().enumerate() {
        let title_units: f32 = stage.title.chars().map(char_units).sum();
        let title_lines = (title_units * title_font / width).ceil().max(1.0);
        let detail = truncate_detail(&stage.detail, 150);
        let mut height = row_chrome + title_lines * title_line;
        if !detail.is_empty() {
            let detail_units: f32 = detail.chars().map(char_units).sum();
            let detail_lines = (detail_units * detail_font / width).ceil().max(1.0);
            height += metrics.s(2.0) + detail_lines * detail_line;
        }
        total += height;
        if index > 0 {
            total += metrics.s(7.0);
        }
    }
    total
}

/// Test modal size for a host window: 800-design width cap, never wider than the
/// host window minus 12 px; taller content scrolls inside the modal.
fn test_modal_size(window_size: (f32, f32), metrics: Metrics) -> (f32, f32) {
    let width = metrics.s(800.0).min((window_size.0 - 24.0).max(240.0));
    let max_h = (window_size.1 - metrics.s(24.0)).max(metrics.s(120.0));
    (width, max_h)
}

/// Device-page 「测试反馈」 window size: Add-flow reuses these exact dimensions.
pub(crate) fn device_page_test_modal_size(ui_scale: f32) -> (f32, f32) {
    test_modal_size(main_outer_size(ui_scale), Metrics::main(ui_scale))
}

#[allow(clippy::too_many_arguments)]
fn render_session(
    state: &Entity<AppState>,
    session: &DiagSession,
    theme: &Theme,
    tokens: &'static Tokens,
    metrics: Metrics,
    window_size: (f32, f32),
    ui_scale: f32,
) -> AnyElement {
    // 添加窗的测试窗口与设备页完全一致：尺寸与排版都复用主窗 metrics（zoom 0.8×ui_scale）。
    let metrics = if session.origin == DiagOrigin::Add {
        Metrics::main(ui_scale)
    } else {
        metrics
    };
    let ink: Hsla = tokens.ink().into();
    let ink2: Hsla = tokens.color("ink-2").into();
    let accent: Hsla = tokens.color("accent").into();
    let accent_soft: Hsla = tokens.color("accent-soft").into();
    let card_line: Hsla = tokens.color("card-line").into();
    let card_soft: Hsla = tokens.color("card-soft").into();
    let panel_bg: Hsla = tokens.color("menu-solid").into();
    let bar_track: Hsla = tokens.color("bar-track").into();
    let green: Hsla = tokens.color("green-text").into();
    let amber: Hsla = tokens.color("amber-text").into();
    let red: Hsla = tokens.color("red-text").into();
    let shadow_color = Hsla::from(Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.48,
    });

    let finished = session.finished.as_ref();
    let running = session.running();
    let cancelled = finished.is_some_and(|result| result.cancelled);
    let elapsed_ms = session.elapsed_ms();
    let limit_ms = session.limit_ms.max(1);
    let progress = (elapsed_ms as f32 / limit_ms as f32).clamp(0.0, 1.0);

    let (modal_width, modal_max_h) = if session.origin == DiagOrigin::Add {
        device_page_test_modal_size(ui_scale)
    } else {
        test_modal_size(window_size, metrics)
    };
    let pad_x = metrics.s(24.0);
    let inner_width = (modal_width - pad_x * 2.0).max(120.0);
    let fill_width = (inner_width * progress).max(0.0);

    let mode_label = session.mode.label();
    let limit_label = format!("{} 秒", limit_ms / 1000);

    // Header (centered).
    let header = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(metrics.s(5.0)))
        .px(px(pad_x))
        .pt(px(metrics.s(16.0)))
        .pb(px(metrics.s(10.0)))
        .child(text("设备测试", 12.5, FontWeight::SEMIBOLD, ink2, metrics))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(metrics.s(10.0)))
                .child(text(mode_label, 21.0, FontWeight::BOLD, ink, metrics))
                .child(chip(
                    format!("{mode_label} · ≤ {}", limit_label),
                    accent,
                    accent.opacity(0.4),
                    accent_soft,
                    metrics,
                )),
        );

    // Target strip.
    let target = &session.target;
    let blocked = session.blocked.is_some();
    let online_chip = if blocked {
        chip(
            "在场 · 读不到",
            amber,
            amber.opacity(0.38),
            Hsla::from(amber).opacity(0.12),
            metrics,
        )
    } else {
        match session.online {
            Some(true) => chip(
                "本次枚举在线",
                green,
                green.opacity(0.38),
                Hsla::from(green).opacity(0.12),
                metrics,
            ),
            Some(false) => chip(
                "本次未枚举到（仅配置记录）",
                red,
                red.opacity(0.38),
                Hsla::from(red).opacity(0.12),
                metrics,
            ),
            None => chip("正在匹配当前枚举…", ink2, card_line, card_soft, metrics),
        }
    };
    let target_icon = div()
        .flex_none()
        .size(px(metrics.s(40.0)))
        .rounded(px(metrics.s(11.0)))
        .border_1()
        .border_color(if blocked { amber.opacity(0.34) } else { card_line })
        .bg(if blocked {
            amber.opacity(0.12)
        } else {
            accent.opacity(0.12)
        })
        .flex()
        .items_center()
        .justify_center()
        .child(if blocked {
            vxe_ui::icons::locked_usb_icon(metrics.s(21.0), amber).into_any_element()
        } else {
            diag_icon(metrics.s(21.0), accent).into_any_element()
        });
    let target_info = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .child(text_wrap(
            target.name.clone(),
            16.5,
            FontWeight::SEMIBOLD,
            ink,
            metrics,
        ))
        .child(div().mt(px(metrics.s(2.0))).child(text_block(
            format!(
                "{} · {}{} · {} {}",
                if target.vid.is_empty() {
                    "—".to_string()
                } else {
                    format!("{}:{}", target.vid, target.pid)
                },
                target.profile,
                if target.link.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", target.link)
                },
                target.identity_label,
                target.identity,
            ),
            13.5,
            FontWeight::NORMAL,
            ink2,
            metrics,
        )));
    let current_chip = chip(
        "仅当前设备",
        accent,
        accent.opacity(0.4),
        accent_soft,
        metrics,
    );
    let target_strip = div()
        .mx(px(pad_x))
        .mt(px(metrics.s(4.0)))
        .px(px(metrics.s(14.0)))
        .py(px(metrics.s(12.0)))
        .rounded(px(metrics.s(12.0)))
        .border_1()
        .border_color(card_line)
        .bg(card_soft)
        .flex()
        .items_center()
        .gap(px(metrics.s(12.0)))
        .child(target_icon)
        .child(target_info)
        .child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(metrics.s(5.0)))
                .child(current_chip)
                .child(online_chip),
        );

    let show_wake =
        session.mode == DiagMode::Full && running && session.online != Some(false);
    let wake_banner = show_wake.then(|| {
        let mark_state = state.clone();
        let frames = session.observed_frames;
        div()
            .mx(px(pad_x))
            .mt(px(metrics.s(12.0)))
            .px(px(metrics.s(14.0)))
            .py(px(metrics.s(10.0)))
            .rounded(px(metrics.s(12.0)))
            .border_1()
            .border_color(amber.opacity(0.34))
            .bg(amber.opacity(0.08))
            .flex()
            .flex_col()
            .gap(px(metrics.s(6.0)))
            .child(text_block(
                "请现在操作设备：移动鼠标 / 按键 / 开关耳机 / 重新插拔接收器，便于捕捉状态变化。",
                14.0,
                FontWeight::MEDIUM,
                amber,
                metrics,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(metrics.s(10.0)))
                    .child(text(
                        format!("已收到 {frames} 条报告"),
                        13.0,
                        FontWeight::NORMAL,
                        ink2,
                        metrics,
                    ))
                    .child(action_button(
                        "diag-mark-action",
                        "标记：我已操作设备",
                        ButtonKind::AccentGhost,
                        false,
                        34.0,
                        metrics,
                        tokens,
                        move |_, _, cx| {
                            let state = mark_state.clone();
                            state.update(cx, |app, cx| {
                                if app.mark_diag_action() {
                                    cx.notify();
                                }
                            });
                        },
                    )),
            )
    });

    // Progress row.
    let progress_text = format!(
        "已用 {:.1} 秒 / 上限 {} 秒",
        elapsed_ms as f64 / 1000.0,
        limit_ms / 1000
    );
    let progress_state_text = if finished.is_some() {
        if cancelled {
            "测试已取消"
        } else {
            "测试完成"
        }
    } else if session.cancelling {
        "正在取消…"
    } else {
        "进行中"
    };
    let progress_row = div()
        .mx(px(pad_x))
        .mt(px(metrics.s(13.0)))
        .child(
            div()
                .w_full()
                .h(px(metrics.s(8.0)))
                .rounded_full()
                .bg(bar_track)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(px(fill_width))
                        .rounded_full()
                        .bg(accent),
                ),
        )
        .child(
            div()
                .mt(px(metrics.s(6.0)))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(metrics.s(10.0)))
                .child(text(
                    progress_text,
                    13.5,
                    FontWeight::NORMAL,
                    ink2,
                    metrics,
                ))
                .child(text(
                    progress_state_text,
                    13.5,
                    FontWeight::SEMIBOLD,
                    ink2,
                    metrics,
                )),
        );

    // Full stage record (all stages kept; scrollable after completion).
    let stage_h = if finished.is_some() { 132.0 } else { 152.0 };
    let stage_viewport = metrics.s(stage_h);
    let stage_text_w = (inner_width
        - metrics.s(10.0) * 2.0
        - STAGE_ROW_BORDER
        - metrics.s(22.0)
        - metrics.s(10.0))
    .max(metrics.s(120.0));
    let stage_content_h = estimate_stage_height(&session.stages, stage_text_w, metrics);
    let stage_max_offset = (stage_content_h - stage_viewport).max(0.0);
    let stage_offset = if session.stage_follow {
        stage_max_offset
    } else {
        session.stage_scroll.offset.clamp(0.0, stage_max_offset)
    };
    let scroll_state = ScrollViewState {
        offset: stage_offset,
        content_height: stage_content_h,
        viewport_height: stage_viewport,
        scroll_active_until_ms: session.stage_scroll.scroll_active_until_ms,
    };
    let mut stage_children: Vec<AnyElement> = Vec::with_capacity(session.stages.len() + 1);
    if session.stages.is_empty() {
        stage_children.push(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .child(text(
                    "正在准备测试…",
                    14.0,
                    FontWeight::NORMAL,
                    ink2,
                    metrics,
                ))
                .into_any_element(),
        );
    }
    for stage in &session.stages {
        let detail = truncate_detail(&stage.detail, 150);
        let row = div()
            .flex_none()
            .w_full()
            .px(px(metrics.s(10.0)))
            .py(px(metrics.s(8.0)))
            .rounded(px(metrics.s(10.0)))
            .border_1()
            .border_color(match stage.status {
                StageStatus::Ok => green.opacity(0.18),
                StageStatus::Fail => red.opacity(0.24),
                StageStatus::Wait => amber.opacity(0.22),
                StageStatus::Info => accent.opacity(0.16),
            })
            .bg(card_soft)
            .flex()
            .items_start()
            .gap(px(metrics.s(10.0)))
            .child(stage_mark(stage.status, metrics, tokens))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .child(text(
                        stage.title.clone(),
                        15.5,
                        FontWeight::SEMIBOLD,
                        ink,
                        metrics,
                    ))
                    .when(!detail.is_empty(), |el| {
                        el.child(div().mt(px(metrics.s(2.0))).child(text_block(
                            detail,
                            13.5,
                            FontWeight::NORMAL,
                            ink2,
                            metrics,
                        )))
                    }),
            );
        stage_children.push(row.into_any_element());
    }
    let stage_content = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(metrics.s(7.0)))
        .children(stage_children);
    let stage_scroll_entity = state.clone();
    let scroll_metrics = metrics;
    let scroll = scroll_view(
        theme,
        metrics,
        scroll_state,
        now_ms(),
        stage_h,
        stage_content,
    );
    let stage_list = div()
        .mx(px(pad_x))
        .mt(px(metrics.s(10.0)))
        .relative()
        .overflow_hidden()
        .id("diag-stage-scroll")
        .on_scroll(move |event, _, cx| {
            let delta = scroll_delta_px(event.delta);
            if delta == 0.0 {
                return;
            }
            stage_scroll_entity.update(cx, |app, cx| {
                if let Some(session) = app.diag.session.as_mut() {
                    let content_h =
                        estimate_stage_height(&session.stages, stage_text_w, scroll_metrics);
                    let max = (content_h - stage_viewport).max(0.0);
                    let base = if session.stage_follow {
                        max
                    } else {
                        session.stage_scroll.offset
                    };
                    session.stage_follow = false;
                    session.stage_scroll.offset = (base + delta).clamp(0.0, max);
                    session.stage_scroll.scroll_active_until_ms = now_ms() + 1200.0;
                    cx.notify();
                }
            });
        })
        .child(scroll);

    // Inline result block.
    let inline_result = finished.map(|result| {
        render_inline_result(state, result, tokens, metrics, pad_x, inner_width)
    });

    // Footer.
    let speed_note = if finished.is_some() {
        "测试已结束：仅读当前目标设备；日志已写入 exe 同目录，测试流程保留在上方可滚动查看。"
            .to_string()
    } else if session.mode == DiagMode::Full {
        "测试只读当前目标设备；原始帧与全部明细写入 diag-full-设备名.txt（上限 30 秒，可随时取消）。"
            .to_string()
    } else {
        "测试只读当前目标设备（固定 ≤ 3 秒）；原始帧与明细写入 diag-normal-设备名.txt。".to_string()
    };
    let cancel_state = state.clone();
    let cancel_label = if session.cancelling {
        "取消中…"
    } else {
        "取消测试"
    };
    let cancel_button = action_button(
        "diag-cancel-test",
        cancel_label,
        ButtonKind::DangerGhost,
        !running || session.cancelling,
        36.0,
        metrics,
        tokens,
        move |_, _, cx| {
            let state = cancel_state.clone();
            state.update(cx, |app, cx| {
                if app.cancel_diag() {
                    cx.notify();
                }
            });
        },
    );
    let footer_note = text_block(speed_note, 13.5, FontWeight::NORMAL, ink2, metrics);
    let footer = div()
        .mt(px(metrics.s(10.0)))
        .px(px(pad_x))
        .py(px(metrics.s(11.0)))
        .border_t_1()
        .border_color(card_line.opacity(0.7))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(metrics.s(12.0)))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(if running {
                    footer_note
                } else {
                    footer_note.text_center()
                }),
        )
        .when(running, |el| el.child(cancel_button));

    // Scrollable body: `flex_none` keeps the natural content height so the
    // modal's `max_h` scrolls instead of compressing/clipping children.
    let mut content = div()
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .child(header)
        .child(target_strip);
    if let Some(banner) = wake_banner {
        content = content.child(banner);
    }
    content = content.child(progress_row).child(stage_list);
    if let Some(result) = inline_result {
        content = content.child(result);
    }
    content = content.child(footer);

    let modal = div()
        .id("diag-test-modal")
        .w(px(modal_width))
        .max_h(px(modal_max_h))
        .overflow_hidden()
        .overflow_y_scroll()
        .track_scroll(&session.modal_scroll)
        .rounded(px(metrics.s(16.0)))
        .border_1()
        .border_color(card_line)
        .bg(panel_bg)
        // 添加窗里测试窗口独占窗口，矩形窗口会把阴影裁出直角，故只在设备页画阴影。
        .when(session.origin != DiagOrigin::Add, |el| {
            el.shadow(vec![
                BoxShadow::new(px(0.0), px(metrics.s(18.0)), shadow_color)
                    .blur_radius(px(metrics.s(52.0))),
            ])
        })
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(content);

    // 完成窗口右上角关闭按钮：复用添加窗/设备库的 Ghost 图标关闭按钮，
    // 固定在弹窗右上角，不随测试内容滚动。
    let close_state = state.clone();
    let close_button = icon_button(
        "diag-test-close",
        vxe_ui::icons::LineIconName::Close,
        31,
        PillButtonVariant::Ghost,
        false,
        move |_, _, cx| {
            let state = close_state.clone();
            state.update(cx, |app, cx| {
                if app.close_diag_session() {
                    cx.notify();
                }
            });
        },
        ControlStyle::new(*theme, metrics),
    );
    let modal = div()
        .relative()
        .child(modal)
        .when(finished.is_some(), |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(metrics.s(8.0)))
                    .right(px(metrics.s(8.0)))
                    .occlude()
                    .child(close_button),
            )
        });

    // No dark backdrop under the test window.
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(modal)
        .into_any_element()
}

fn render_inline_result(
    state: &Entity<AppState>,
    result: &DiagResult,
    tokens: &'static Tokens,
    metrics: Metrics,
    pad_x: f32,
    inner_width: f32,
) -> AnyElement {
    let ink: Hsla = tokens.ink().into();
    let ink2: Hsla = tokens.color("ink-2").into();
    let accent: Hsla = tokens.color("accent").into();
    let card_line: Hsla = tokens.color("card-line").into();
    let card_soft: Hsla = tokens.color("card-soft").into();
    let green: Hsla = tokens.color("green-text").into();
    let amber: Hsla = tokens.color("amber-text").into();
    let red: Hsla = tokens.color("red-text").into();
    let danger_line: Hsla = tokens.color("danger-line").into();
    let danger_bg: Hsla = tokens.color("danger-bg").into();
    // Card content width: modal inner minus modal/card borders and card padding.
    let card_inner_w = (inner_width - 4.0 - metrics.s(14.0) * 2.0).max(metrics.s(80.0));
    // Status icon (34) + row gap (12) leave this much width for header text.
    let head_text_w = (card_inner_w - metrics.s(34.0) - metrics.s(12.0)).max(metrics.s(80.0));
    let close_state = state.clone();
    let close_button = action_button(
        "diag-inline-close",
        "关闭",
        ButtonKind::Neutral,
        false,
        36.0,
        metrics,
        tokens,
        move |_, _, cx| {
            let state = close_state.clone();
            state.update(cx, |app, cx| {
                if app.close_diag_session() {
                    cx.notify();
                }
            });
        },
    );

    if let Some(error) = &result.error {
        return div()
            .mx(px(pad_x))
            .mt(px(metrics.s(12.0)))
            .p(px(metrics.s(14.0)))
            .rounded(px(metrics.s(12.0)))
            .border_1()
            .border_color(danger_line)
            .bg(danger_bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(metrics.s(10.0)))
                    .child(
                        div()
                            .flex_none()
                            .size(px(metrics.s(34.0)))
                            .rounded(px(metrics.s(10.0)))
                            .bg(Hsla::from(red).opacity(0.18))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(text("!", 17.0, FontWeight::BOLD, red, metrics)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.0))
                            .max_w(px(head_text_w))
                            .child(text_wrap(
                                "日志写入失败，无法生成反馈日志",
                                17.0,
                                FontWeight::SEMIBOLD,
                                ink,
                                metrics,
                            ))
                            .child(div().mt(px(metrics.s(2.0))).child(text_block(
                                breakable_path(error),
                                13.8,
                                FontWeight::NORMAL,
                                ink2,
                                metrics,
                            ))),
                    ),
            )
            .child(
                div()
                    .mt(px(metrics.s(12.0)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(metrics.s(8.0)))
                    .child(close_button),
            )
            .into_any_element();
    }

    let cancelled = result.cancelled;
    let accent_color = if cancelled { amber } else { green };
    let card_border = if cancelled {
        amber.opacity(0.34)
    } else {
        green.opacity(0.30)
    };
    let card_bg = Hsla::from(accent_color).opacity(0.07);
    let log_name = result
        .log_path
        .as_ref()
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| result.mode.log_name().to_string());
    let kicker = if cancelled {
        "测试已取消"
    } else {
        "测试完成"
    };
    let icon = if cancelled { "!" } else { "✓" };
    let breakable_log_name = breakable_path(&log_name);
    let title = if cancelled {
        format!("部分日志已生成：{breakable_log_name}")
    } else {
        format!("日志已生成：{breakable_log_name}")
    };
    let path = result
        .log_path
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| format!("（未知路径）{log_name}"));
    let path_click = result.log_path.clone();
    let meta = format!(
        "日志大小 {}（上限 1 MB · {}）· 测试时长 {:.1} 秒 / 上限 {} 秒",
        size_text(result.log_size),
        if result.truncated { "已截断" } else { "未截断" },
        result.elapsed_ms as f64 / 1000.0,
        result.limit_ms / 1000
    );

    let open_form_button = action_button(
        "diag-open-feedback-form",
        "打开反馈收集表",
        ButtonKind::Primary,
        false,
        36.0,
        metrics,
        tokens,
        |_, _, _| {
            let _ = vxe_win::winutil::open_url(FEEDBACK_URL);
        },
    );

    let location_row = div()
        .id("diag-log-path")
        .mt(px(metrics.s(10.0)))
        .px(px(metrics.s(12.0)))
        .py(px(metrics.s(9.0)))
        .rounded(px(metrics.s(10.0)))
        .border_1()
        .border_color(card_line)
        .bg(card_soft)
        .flex()
        .items_center()
        .gap(px(metrics.s(10.0)))
        .cursor_pointer()
        .hover(move |style| {
            style
                .bg(accent.opacity(0.12))
                .border_color(accent.opacity(0.45))
        })
        .on_click(move |_, _, _| {
            if let Some(path) = &path_click {
                let _ = vxe_win::winutil::reveal_in_explorer(path);
            }
        })
        .child(text("日志位置", 13.5, FontWeight::NORMAL, ink2, metrics))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(monospace_block(breakable_path(&path), 14.0, ink, metrics)),
        )
        .child(text("打开位置", 13.5, FontWeight::SEMIBOLD, accent, metrics));

    div()
        .mx(px(pad_x))
        .mt(px(metrics.s(12.0)))
        .p(px(metrics.s(14.0)))
        .rounded(px(metrics.s(12.0)))
        .border_1()
        .border_color(card_border)
        .bg(card_bg)
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(metrics.s(12.0)))
                .child(
                    div()
                        .flex_none()
                        .size(px(metrics.s(34.0)))
                        .rounded(px(metrics.s(10.0)))
                        .bg(Hsla::from(accent_color).opacity(0.16))
                        .border_1()
                        .border_color(accent_color.opacity(0.34))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(text(icon, 17.0, FontWeight::BOLD, accent_color, metrics)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.0))
                        .max_w(px(head_text_w))
                        .child(text(kicker, 13.0, FontWeight::SEMIBOLD, ink2, metrics))
                        .child(text_wrap(title, 18.5, FontWeight::SEMIBOLD, ink, metrics)),
                ),
        )
        .child(location_row)
        .child(
            div()
                .mt(px(metrics.s(8.0)))
                .child(
                    text_block(
                        format!("测试结论：{}", result.summary),
                        14.5,
                        FontWeight::NORMAL,
                        ink2,
                        metrics,
                    )
                    .text_center(),
                ),
        )
        .child(
            div().mt(px(metrics.s(4.0))).child(
                text_block(
                    meta,
                    13.2,
                    FontWeight::NORMAL,
                    ink2,
                    metrics,
                )
                .text_center(),
            ),
        )
        .child(
            div()
                .mt(px(metrics.s(12.0)))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap(px(metrics.s(10.0)))
                .child(open_form_button)
                .child(close_button),
        )
        .child(
            div().mt(px(metrics.s(8.0))).child(
                text_block(
                    format!("反馈收集表：{FEEDBACK_URL}（点击后直接调用默认浏览器打开）"),
                    13.0,
                    FontWeight::NORMAL,
                    ink2,
                    metrics,
                )
                .text_center(),
            ),
        )
        .child(
            div().mt(px(metrics.s(6.0))).child(
                text_block(
                    "VXE 不会自动上传日志或附带文件；打开收集表只会用默认浏览器跳转，由你自行选择该日志文件。",
                    13.0,
                    FontWeight::NORMAL,
                    ink2,
                    metrics,
                )
                .text_center(),
            ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::diagnose::DiagStage;

    fn one_line_stage() -> DiagStage {
        DiagStage {
            id: "s".to_string(),
            status: StageStatus::Ok,
            title: "标题".to_string(),
            detail: "详情".to_string(),
        }
    }

    #[test]
    fn stage_estimate_counts_row_border_and_gap() {
        let metrics = Metrics::main(1.0);
        // zoom 0.8：上下内边距 6.4×2 + 边框 1×2 + 标题 16.0 + 间距 1.6 + 详情 15.95
        let row = 14.8 + 16.0 + 1.6 + 15.95;
        let one = estimate_stage_height(&[one_line_stage()], 560.0, metrics);
        assert!((one - row).abs() < 0.01, "single row height = {one}");
        let two = estimate_stage_height(&[one_line_stage(), one_line_stage()], 560.0, metrics);
        assert!((two - (row * 2.0 + 5.6)).abs() < 0.01, "two rows height = {two}");
    }

    #[test]
    fn modal_size_matches_device_page_on_add_and_main() {
        // 添加窗测试窗口直接复用设备页尺寸：主窗 832×576 @ 0.8 → 640×556.8。
        let (add_w, add_h) = device_page_test_modal_size(1.0);
        assert!((add_w - 640.0).abs() < 0.01, "add modal width = {add_w}");
        assert!((add_h - 556.8).abs() < 0.01, "add modal height = {add_h}");
        let (wide_w, wide_h) = device_page_test_modal_size(1.25);
        assert!((wide_w - 800.0).abs() < 0.01, "wide modal width = {wide_w}");
        assert!((wide_h - 696.0).abs() < 0.01, "wide modal height = {wide_h}");
        let add = Metrics::default();
        assert_eq!(test_modal_size((320.0, 380.0), add), (296.0, 356.0));
        // 主窗（zoom 0.8）：维持 800 设计宽上限（640 逻辑 px）。
        let (main_w, _) = test_modal_size((832.0, 576.0), Metrics::main(1.0));
        assert!((main_w - 640.0).abs() < 0.01, "main modal width = {main_w}");
    }
}
