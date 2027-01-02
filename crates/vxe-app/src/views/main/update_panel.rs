//! 设置页「关于」卡片与在线更新面板（按 `previews/vxe-update-flow-demo.html` 定稿）。

use super::*;
use crate::services::update::{
    CURRENT_VERSION, UpdatePhase, format_size_mb, format_speed, short_hash,
};
use gpui::{
    AnyElement, BoxShadow, Div, FontWeight, HighlightStyle, Hsla, ImageSource, IntoElement,
    ObjectFit, Rgba, SharedString, StyledText, TextAlign, Transformation, div, img,
    linear_color_stop, linear_gradient, px, radians, relative, solid_background, svg,
};
use vxe_core::events::ThemeId;
use vxe_core::update::{NoteBlock, NoteDocument, NoteListItem, NoteSpan, ReleaseInfo};

// ---------------------------------------------------------------------------
// IconMCP 图标（viewBox 0 0 16 16，stroke 1.375，圆头圆角，MIT）
// ---------------------------------------------------------------------------

const ICON_REFRESH: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<path d="M13.75 8 A5.75 5.75 0 1 1 8 2.25 C9.6 2.25 11.1 2.9 12.25 4 L13.75 5.5"/>"#,
    r#"<polyline points="13.75,2.25 13.75,5.5 10.5,5.5"/>"#,
    r#"</g></svg>"#,
);
const ICON_REFRESH_PAD: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2 -2 20 20" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<path d="M13.75 8 A5.75 5.75 0 1 1 8 2.25 C9.6 2.25 11.1 2.9 12.25 4 L13.75 5.5"/>"#,
    r#"<polyline points="13.75,2.25 13.75,5.5 10.5,5.5"/>"#,
    r#"</g></svg>"#,
);
const ICON_DOWNLOAD: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<line x1="8" y1="2.25" x2="8" y2="9.25"/>"#,
    r#"<polyline points="4.75,6 8,9.25 11.25,6"/>"#,
    r#"<polyline points="2.5,10.5 2.5,13.5 13.5,13.5 13.5,10.5"/>"#,
    r#"</g></svg>"#,
);
pub(super) const ICON_CLOUD_DOWNLOAD: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<path d="M4.75 10 A2.75 2.75 0 0 1 4.5 4.5 A3.5 3.5 0 0 1 11 4 A3 3 0 0 1 11 10 Z"/>"#,
    r#"<path d="M8 6.5 V14 M5.75 11.75 L8 14 L10.25 11.75"/>"#,
    r#"</g></svg>"#,
);
const ICON_LOADER_CIRCLE: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<path d="M14 8 A6 6 0 1 1 8 2"/>"#,
    r#"</g></svg>"#,
);
const ICON_LOADER_CIRCLE_PAD: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2 -2 20 20" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<path d="M14 8 A6 6 0 1 1 8 2"/>"#,
    r#"</g></svg>"#,
);
const ICON_CIRCLE_CHECK: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<circle cx="8" cy="8" r="6"/>"#,
    r#"<polyline points="5.25,8.25 7.25,10.25 10.75,6.25"/>"#,
    r#"</g></svg>"#,
);
const ICON_ALERT: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<polygon points="8,2 14.25,13.25 1.75,13.25"/>"#,
    r#"<line x1="8" y1="6.25" x2="8" y2="8.75"/>"#,
    r#"<circle cx="8" cy="10.9" r="0.9" fill="currentColor" stroke="none"/>"#,
    r#"</g></svg>"#,
);
const ICON_CHECK: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<polyline points="2.75,8.5 6.25,12 13.25,4.5"/>"#,
    r#"</g></svg>"#,
);
const ICON_SYNC: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<path d="M2.25 8 A5.75 5.75 0 0 1 8 2.25 C9.6 2.25 11.1 2.9 12.25 4 L13.75 5.5"/>"#,
    r#"<polyline points="13.75,2.25 13.75,5.5 10.5,5.5"/>"#,
    r#"<path d="M13.75 8 A5.75 5.75 0 0 1 8 13.75 C6.4 13.75 4.9 13.1 3.75 12 L2.25 10.5"/>"#,
    r#"<polyline points="2.25,13.75 2.25,10.5 5.5,10.5"/>"#,
    r#"</g></svg>"#,
);
const ICON_SYNC_PAD: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-2 -2 20 20" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<path d="M2.25 8 A5.75 5.75 0 0 1 8 2.25 C9.6 2.25 11.1 2.9 12.25 4 L13.75 5.5"/>"#,
    r#"<polyline points="13.75,2.25 13.75,5.5 10.5,5.5"/>"#,
    r#"<path d="M13.75 8 A5.75 5.75 0 0 1 8 13.75 C6.4 13.75 4.9 13.1 3.75 12 L2.25 10.5"/>"#,
    r#"<polyline points="2.25,13.75 2.25,10.5 5.5,10.5"/>"#,
    r#"</g></svg>"#,
);
const ICON_ARROW_UP_RIGHT: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.375" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<line x1="3.5" y1="12.5" x2="12.5" y2="3.5"/>"#,
    r#"<polyline points="6,3.5 12.5,3.5 12.5,10"/>"#,
    r#"</g></svg>"#,
);

#[derive(Clone, Copy)]
enum Icon {
    Refresh,
    Download,
    CloudDownload,
    LoaderCircle,
    CircleCheck,
    Alert,
    Check,
    Sync,
    ArrowUpRight,
}

fn icon_svg(icon: Icon) -> &'static str {
    match icon {
        Icon::Refresh => ICON_REFRESH,
        Icon::Download => ICON_DOWNLOAD,
        Icon::CloudDownload => ICON_CLOUD_DOWNLOAD,
        Icon::LoaderCircle => ICON_LOADER_CIRCLE,
        Icon::CircleCheck => ICON_CIRCLE_CHECK,
        Icon::Alert => ICON_ALERT,
        Icon::Check => ICON_CHECK,
        Icon::Sync => ICON_SYNC,
        Icon::ArrowUpRight => ICON_ARROW_UP_RIGHT,
    }
}

fn padded_icon_svg(icon: Icon) -> &'static str {
    match icon {
        Icon::Refresh => ICON_REFRESH_PAD,
        Icon::LoaderCircle => ICON_LOADER_CIRCLE_PAD,
        Icon::Sync => ICON_SYNC_PAD,
        other => icon_svg(other),
    }
}

fn static_icon(icon: Icon, size: f32, color: Hsla) -> AnyElement {
    svg()
        .data(icon_svg(icon).as_bytes())
        .flex_none()
        .size(px(size.max(1.0)))
        .text_color(color)
        .into_any_element()
}

/// 更新提示用的云下载图标（导航胶囊与总览页提示共用）。
pub(super) fn cloud_download_icon(size: f32, color: Hsla) -> AnyElement {
    static_icon(Icon::CloudDownload, size, color)
}

fn spinning_icon(icon: Icon, size: f32, color: Hsla, now_ms: f64) -> AnyElement {
    let angle_deg = (now_ms.rem_euclid(1000.0) / 1000.0 * 360.0) as f32;
    let side = size.max(1.0);
    let padded = side * 1.25;
    let offset = -side * 0.125;
    div()
        .relative()
        .flex_none()
        .size(px(side))
        .child(
            svg()
                .data(padded_icon_svg(icon).as_bytes())
                .absolute()
                .left(px(offset))
                .top(px(offset))
                .size(px(padded))
                .text_color(color)
                .with_transformation(Transformation::rotate(radians(angle_deg.to_radians()))),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Design tokens（对照演示稿 dark / light）
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct UpColors {
    ink: Hsla,
    ink2: Hsla,
    ink3: Hsla,
    accent: Hsla,
    accent_rgba: Rgba,
    accent_fg: Hsla,
    ok: Hsla,
    ok_bg: Hsla,
    ok_line: Hsla,
    err: Hsla,
    err_bg: Hsla,
    err_line: Hsla,
    ver_ink: Hsla,
    ver_bg: Hsla,
    ver_line: Hsla,
    inset_bg: Hsla,
    inset_line: Hsla,
    soft_bg: Hsla,
    soft_line: Hsla,
    track_bg: Hsla,
    divider: Hsla,
    ctrl_rest_top: Rgba,
    ctrl_rest_bottom: Rgba,
    ctrl_hover_top: Rgba,
    ctrl_hover_bottom: Rgba,
    ctrl_line: Rgba,
    ctrl_line_hover: Rgba,
    ctrl_highlight: Hsla,
    link_hover_bg: Rgba,
}

fn colors(tokens: &Tokens) -> UpColors {
    let light = tokens.theme().is_light();
    let white = |a: f32| Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a,
    };
    let dark_tint = |a: f32| Rgba {
        r: 22.0 / 255.0,
        g: 24.0 / 255.0,
        b: 29.0 / 255.0,
        a,
    };
    let accent_rgba = tokens.accent();
    let accent: Hsla = accent_rgba.into();
    let ok_base: Rgba = if light {
        gpui::rgb(0x129a62)
    } else {
        gpui::rgb(0x42d392)
    };
    let err_base: Rgba = if light {
        gpui::rgb(0xd64545)
    } else {
        gpui::rgb(0xff7b7b)
    };
    let ok = Hsla::from(ok_base);
    let err = Hsla::from(err_base);
    UpColors {
        ink: tokens.ink().into(),
        ink2: tokens.ink2().into(),
        ink3: tokens.ink3().into(),
        accent,
        accent_rgba,
        accent_fg: tokens.accent_fg().into(),
        ok,
        ok_bg: Hsla::from(Rgba {
            a: if light { 0.10 } else { 0.14 },
            ..ok_base
        }),
        ok_line: Hsla::from(Rgba {
            a: if light { 0.26 } else { 0.30 },
            ..ok_base
        }),
        err,
        err_bg: Hsla::from(Rgba {
            a: if light { 0.09 } else { 0.13 },
            ..err_base
        }),
        err_line: Hsla::from(Rgba {
            a: if light { 0.24 } else { 0.28 },
            ..err_base
        }),
        ver_ink: if light {
            gpui::rgb(0x1f62c4).into()
        } else {
            gpui::rgb(0x9cc4fb).into()
        },
        ver_bg: Hsla::from(accent_rgba.opacity(if light { 0.12 } else { 0.16 })),
        ver_line: Hsla::from(accent_rgba.opacity(if light { 0.30 } else { 0.34 })),
        inset_bg: Hsla::from(if light { white(0.42) } else { white(0.055) }),
        inset_line: Hsla::from(if light { dark_tint(0.07) } else { white(0.08) }),
        soft_bg: Hsla::from(if light { dark_tint(0.055) } else { white(0.07) }),
        soft_line: Hsla::from(if light { dark_tint(0.09) } else { white(0.10) }),
        track_bg: Hsla::from(if light { dark_tint(0.10) } else { white(0.10) }),
        divider: Hsla::from(if light { dark_tint(0.10) } else { white(0.14) }),
        ctrl_rest_top: if light { white(0.64) } else { white(0.16) },
        ctrl_rest_bottom: if light { white(0.52) } else { white(0.09) },
        ctrl_hover_top: if light { white(0.86) } else { white(0.24) },
        ctrl_hover_bottom: if light { white(0.72) } else { white(0.14) },
        ctrl_line: if light { white(0.78) } else { white(0.20) },
        ctrl_line_hover: if light { white(0.98) } else { white(0.30) },
        ctrl_highlight: Hsla::from(if light { white(0.70) } else { white(0.14) }),
        link_hover_bg: accent_rgba.opacity(0.10),
    }
}

fn ctrl_bg(c: &UpColors, progress: f32) -> Background {
    let p = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let top = lerp_color(c.ctrl_rest_top, c.ctrl_hover_top, p);
    let bottom = lerp_color(c.ctrl_rest_bottom, c.ctrl_hover_bottom, p);
    linear_gradient(
        180.0,
        linear_color_stop(top, 0.0),
        linear_color_stop(bottom, 1.0),
    )
}

fn transparent() -> Hsla {
    Hsla::from(Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    })
}

// ---------------------------------------------------------------------------
// 文案 / 标签 / 图标块
// ---------------------------------------------------------------------------

fn up_text(
    text: impl Into<SharedString>,
    size: f32,
    line_h: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    div()
        .flex_none()
        .font_family(FONT_BODY)
        .text_size(px(metrics.font(size)))
        .line_height(px(metrics.s(line_h)))
        .font_weight(weight)
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}

fn num_text(
    text: impl Into<SharedString>,
    size: f32,
    line_h: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    div()
        .flex_none()
        .font_family(FONT_NUM)
        .text_size(px(metrics.font(size)))
        .line_height(px(metrics.s(line_h)))
        .font_weight(weight)
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}

fn ver_tag(
    text: impl Into<SharedString>,
    ok: bool,
    metrics: Metrics,
    c: &UpColors,
) -> Div {
    let (color, bg, line) = if ok {
        (c.ok, c.ok_bg, c.ok_line)
    } else {
        (c.ver_ink, c.ver_bg, c.ver_line)
    };
    div()
        .flex_none()
        .h(px(metrics.s(22.0)))
        .px(px(metrics.s(8.0)))
        .rounded_full()
        .border_1()
        .border_color(line)
        .bg(solid_background(bg))
        .flex()
        .items_center()
        .justify_center()
        .child(tracked_text(
            text,
            TextSpec::new(FONT_NUM, 11.5, FontWeight::BOLD).scaled(metrics),
            0.02,
            color,
        ))
}

fn soft_tag(
    text: impl Into<SharedString>,
    ok: bool,
    metrics: Metrics,
    c: &UpColors,
) -> Div {
    let (color, bg, line) = if ok {
        (c.ok, c.ok_bg, c.ok_line)
    } else {
        (c.ink3, c.soft_bg, c.soft_line)
    };
    div()
        .flex_none()
        .h(px(metrics.s(20.0)))
        .px(px(metrics.s(7.0)))
        .rounded_full()
        .border_1()
        .border_color(line)
        .bg(solid_background(bg))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .font_family(FONT_BODY)
                .text_size(px(metrics.font(10.5)))
                .line_height(px(metrics.font(10.5)))
                .font_weight(FontWeight(600.0))
                .text_color(color)
                .whitespace_nowrap()
                .child(text.into()),
        )
}

pub(super) fn updated_tag(metrics: Metrics, tokens: &'static Tokens) -> Div {
    let c = colors(tokens);
    div()
        .flex_none()
        .h(px(metrics.s(20.0)))
        .px(px(metrics.s(8.0)))
        .rounded_full()
        .border_1()
        .border_color(c.ok_line)
        .bg(solid_background(c.ok_bg))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .font_family(FONT_BODY)
                .text_size(px(metrics.font(10.5)))
                .line_height(px(metrics.font(10.5)))
                .font_weight(FontWeight(650.0))
                .text_color(c.ok)
                .whitespace_nowrap()
                .child("已更新"),
        )
}

pub(super) fn divider(metrics: Metrics, tokens: &'static Tokens) -> Div {
    let c = colors(tokens);
    div()
        .flex_none()
        .w_full()
        .h(px(metrics.s(1.0).max(1.0)))
        .mt(px(metrics.s(16.0)))
        .bg(solid_background(c.divider))
}

// ---------------------------------------------------------------------------
// 检查更新胶囊（高 24 / 左右内边距 10 / 字号 12 / 刷新图标）
// ---------------------------------------------------------------------------

pub(super) fn check_update_pill(
    metrics: Metrics,
    tokens: &'static Tokens,
    state: &Entity<AppState>,
    update: &UpdatePhase,
    now: f64,
) -> AnyElement {
    let c = colors(tokens);
    let busy = update.is_busy();
    let checking = update.is_checking();
    let label: SharedString = if checking {
        "检查中…".into()
    } else if busy {
        "更新中…".into()
    } else {
        "检查更新".into()
    };
    let click_state = state.clone();
    let fade = hover_fade("settings-about-check-update", 180.0, move |progress| {
        let p = if busy {
            0.0
        } else if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let ink: Rgba = c.ink.into();
        let ink2: Rgba = c.ink2.into();
        let text: Hsla = lerp_color(ink2, ink, p).into();
        let mut pill = div()
            .id("settings-about-check-update")
            .flex_none()
            .h(px(metrics.s(24.0)))
            .px(px(metrics.s(10.0)))
            .rounded_full()
            .border_1()
            .border_color(lerp_color(c.ctrl_line, c.ctrl_line_hover, p))
            .bg(ctrl_bg(&c, p))
            .shadow(vec![
                BoxShadow::new(px(0.0), px(metrics.s(1.0)), c.ctrl_highlight).inset(),
            ])
            .flex()
            .items_center()
            .justify_center()
            .gap(px(metrics.s(5.0)))
            .font_family(FONT_BODY)
            .text_size(px(metrics.font(12.0)))
            .line_height(px(metrics.font(12.0)))
            .font_weight(FontWeight(600.0))
            .text_color(text)
            .whitespace_nowrap();
        if busy {
            pill = pill
                .opacity(0.72)
                .cursor_default()
                .child(spinning_icon(
                    Icon::LoaderCircle,
                    metrics.s(13.0),
                    text,
                    now,
                ));
        } else {
            let click_state = click_state.clone();
            pill = pill
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    click_state.update(cx, |app, cx| {
                        app.update.check_now();
                        cx.notify();
                    });
                })
                .child(static_icon(Icon::Refresh, metrics.s(13.0), text));
        }
        pill.child(div().flex_none().child(label.clone()))
    });
    if busy {
        fade.into_any_element()
    } else {
        fade.with_press(metrics).into_any_element()
    }
}

// ---------------------------------------------------------------------------
// 总览页更新提示胶囊（仅在发现更新时渲染）
// ---------------------------------------------------------------------------

/// 总览页页头的更新提示胶囊：显示已发现的新版本，点击跳到设置页「关于」。
///
/// 图标 / 文案沿用「发现新版本」的蓝色强调配色；紧凑模式下省略版本号。
pub(super) fn overview_update_capsule(
    metrics: Metrics,
    tokens: &'static Tokens,
    state: &Entity<AppState>,
    version: &str,
    compact: bool,
) -> AnyElement {
    let c = colors(tokens);
    let accent_rgba = tokens.accent();
    let light = tokens.theme().is_light();
    let version = version.to_owned();
    let click_state = state.clone();
    let pill = hover_fade("header-update-pill", 180.0, move |progress| {
        let p = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let bg: Hsla = lerp_color(
            accent_rgba.opacity(if light { 0.10 } else { 0.16 }),
            accent_rgba.opacity(if light { 0.20 } else { 0.26 }),
            p,
        )
        .into();
        let line: Hsla = lerp_color(
            accent_rgba.opacity(if light { 0.30 } else { 0.36 }),
            accent_rgba.opacity(if light { 0.50 } else { 0.56 }),
            p,
        )
        .into();
        let highlight = Hsla::from(accent_rgba.opacity(if light { 0.22 } else { 0.28 }));
        let click_state = click_state.clone();
        let mut pill = div()
            .id("header-update-pill")
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(metrics.s(7.0)))
            .h(px(metrics.s(44.0)))
            .px(px(metrics.s(16.0)))
            .pb(px(metrics.s(2.0)))
            .rounded_full()
            .border(px(metrics.s(1.0)))
            .border_color(line)
            .bg(solid_background(bg))
            .shadow(vec![
                BoxShadow::new(px(0.0), px(metrics.s(1.0)), highlight).inset(),
            ])
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                click_state.update(cx, |app, cx| {
                    app.open_settings_about();
                    cx.notify();
                    println!("[main] page -> {}", crate::state::MainPage::Settings.label());
                });
            })
            .child(cloud_download_icon(metrics.s(16.0), c.ver_ink))
            .child(up_text(
                "发现新版本",
                13.0,
                18.0,
                FontWeight::BOLD,
                c.ver_ink,
                metrics,
            ));
        if !compact {
            pill = pill.child(num_text(
                version.clone(),
                13.0,
                18.0,
                FontWeight::BOLD,
                c.ver_ink,
                metrics,
            ));
        }
        pill
    });
    pill.with_press(metrics).into_any_element()
}

// ---------------------------------------------------------------------------
// 更新频率（300×36 四段分段控件，--seg-* token 配色）
// ---------------------------------------------------------------------------

pub(super) const UPDATE_FREQUENCY_OPTIONS: [(&str, &str); 4] = [
    ("6h", "每6小时"),
    ("12h", "每12小时"),
    ("daily", "每天"),
    ("never", "从不"),
];

pub(super) fn frequency_control(
    metrics: Metrics,
    tokens: &'static Tokens,
    state: &Entity<AppState>,
    frequency: &str,
    style: ControlStyle,
) -> Div {
    let c = colors(tokens);
    let seg_line: Hsla = tokens.color("seg-line").into();
    let seg_bg: Hsla = tokens.color("seg-bg").into();
    let seg_on_bg = gradient_bg(tokens, "seg-on-bg", tokens.color("card-hi"));
    let seg_on_line: Hsla = tokens.color("seg-on-line").into();
    let seg_shadow = style.shadows("seg-shadow");
    let seg_on_shadow = style.shadows("seg-on-shadow");
    let mut seg = div()
        .flex_none()
        .flex()
        .items_center()
        .w(px(metrics.s(300.0)))
        .h(px(metrics.s(36.0)))
        .p(px(metrics.s(3.0)))
        .rounded(px(metrics.s(12.0)))
        .border_1()
        .border_color(seg_line)
        .bg(solid_background(seg_bg))
        .shadow(seg_shadow);
    for (value, label) in UPDATE_FREQUENCY_OPTIONS {
        let active = value == frequency;
        let mut item = div()
            .id(format!("settings-about-update-freq-{value}"))
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(metrics.s(9.0)))
            .border_1()
            .border_color(if active { seg_on_line } else { transparent() })
            .bg(if active {
                seg_on_bg.clone()
            } else {
                solid_background(transparent())
            })
            .shadow(if active {
                seg_on_shadow.clone()
            } else {
                Vec::new()
            })
            .font_family(FONT_BODY)
            .text_size(px(metrics.font(14.0)))
            .line_height(px(metrics.font(14.0)))
            .font_weight(FontWeight::BOLD)
            .text_color(if active { c.ink } else { c.ink3 })
            .whitespace_nowrap()
            .child(label);
        if active {
            item = item.cursor_default();
        } else {
            let click_state = state.clone();
            item = item
                .cursor_pointer()
                .hover(move |s| s.text_color(c.ink))
                .on_click(move |_, _, cx| {
                    persist_store(
                        &click_state,
                        "update_frequency",
                        serde_json::json!(value),
                        cx,
                    );
                });
        }
        seg = seg.child(item);
    }
    seg
}

pub(super) fn about_footer(
    metrics: Metrics,
    tokens: &'static Tokens,
    state: &Entity<AppState>,
    update: &UpdatePhase,
    frequency: &str,
    now: f64,
    style: ControlStyle,
) -> Div {
    let c = colors(tokens);
    let freq_group = div()
        .flex_none()
        .ml_auto()
        .flex()
        .items_center()
        .gap(px(metrics.s(10.0)))
        .child(up_text(
            "更新频率",
            12.5,
            18.0,
            FontWeight::NORMAL,
            c.ink3,
            metrics,
        ))
        .child(frequency_control(
            metrics, tokens, state, frequency, style,
        ));
    div()
        .w_full()
        .mt(px(metrics.s(16.0)))
        .pt(px(metrics.s(16.0)))
        .border_t_1()
        .border_color(c.divider)
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(px(metrics.s(16.0)))
        .child(check_update_pill(metrics, tokens, state, update, now))
        .child(freq_group)
}

// ---------------------------------------------------------------------------
// 极简设置页等价控件（Pal 实色配色）
// ---------------------------------------------------------------------------

pub(super) fn check_update_pill_minimal(
    metrics: Metrics,
    pal: crate::views::minimal_style::Pal,
    state: &Entity<AppState>,
    update: &UpdatePhase,
    now: f64,
) -> AnyElement {
    let busy = update.is_busy();
    let checking = update.is_checking();
    let label: SharedString = if checking {
        "检查中…".into()
    } else if busy {
        "更新中…".into()
    } else {
        "检查更新".into()
    };
    let text = if busy { pal.ink3 } else { pal.ink2 };
    let mut pill = div()
        .id("min-about-check-update")
        .flex_none()
        .h(px(metrics.s(24.0)))
        .px(px(metrics.s(10.0)))
        .rounded_full()
        .border_1()
        .border_color(pal.line)
        .bg(if busy { pal.surface } else { pal.surface2 })
        .flex()
        .items_center()
        .justify_center()
        .gap(px(metrics.s(5.0)))
        .font_family(FONT_BODY)
        .text_size(px(metrics.font(12.0)))
        .line_height(px(metrics.font(12.0)))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(text)
        .whitespace_nowrap();
    if busy {
        pill = pill
            .opacity(0.72)
            .cursor_default()
            .child(spinning_icon(Icon::LoaderCircle, metrics.s(13.0), text, now));
    } else {
        let click_state = state.clone();
        pill = pill
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface3).text_color(pal.ink))
            .on_click(move |_, _, cx| {
                click_state.update(cx, |app, cx| {
                    app.update.check_now();
                    cx.notify();
                });
            })
            .child(static_icon(Icon::Refresh, metrics.s(13.0), text));
    }
    pill.child(div().flex_none().child(label))
        .into_any_element()
}

pub(super) fn frequency_control_minimal(
    metrics: Metrics,
    pal: crate::views::minimal_style::Pal,
    state: &Entity<AppState>,
    frequency: &str,
) -> Div {
    let mut seg = div()
        .flex_none()
        .flex()
        .items_center()
        .w(px(metrics.s(300.0)))
        .h(px(metrics.s(36.0)))
        .p(px(metrics.s(3.0)))
        .rounded(px(metrics.s(12.0)))
        .border_1()
        .border_color(pal.line)
        .bg(pal.surface2);
    for (value, label) in UPDATE_FREQUENCY_OPTIONS {
        let active = value == frequency;
        let mut item = div()
            .id(format!("min-about-update-freq-{value}"))
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(metrics.s(9.0)))
            .border_1()
            .border_color(if active { pal.line } else { transparent() })
            .bg(if active { pal.knob } else { transparent() })
            .font_family(FONT_BODY)
            .text_size(px(metrics.font(14.0)))
            .line_height(px(metrics.font(14.0)))
            .font_weight(FontWeight::BOLD)
            .text_color(if active { pal.ink } else { pal.ink3 })
            .whitespace_nowrap()
            .child(label);
        if active {
            item = item.cursor_default();
        } else {
            let click_state = state.clone();
            item = item
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3).text_color(pal.ink))
                .on_click(move |_, _, cx| {
                    persist_store(
                        &click_state,
                        "update_frequency",
                        serde_json::json!(value),
                        cx,
                    );
                });
        }
        seg = seg.child(item);
    }
    seg
}

pub(super) fn about_footer_minimal(
    metrics: Metrics,
    pal: crate::views::minimal_style::Pal,
    state: &Entity<AppState>,
    update: &UpdatePhase,
    frequency: &str,
    now: f64,
) -> Div {
    let freq_group = div()
        .flex_none()
        .ml_auto()
        .flex()
        .items_center()
        .gap(px(metrics.s(10.0)))
        .child(up_text(
            "更新频率",
            12.5,
            18.0,
            FontWeight::NORMAL,
            pal.ink3,
            metrics,
        ))
        .child(frequency_control_minimal(metrics, pal, state, frequency));
    div()
        .w_full()
        .mt(px(metrics.s(12.0)))
        .pt(px(metrics.s(12.0)))
        .border_t_1()
        .border_color(pal.line)
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(px(metrics.s(16.0)))
        .child(check_update_pill_minimal(metrics, pal, state, update, now))
        .child(freq_group)
}

// ---------------------------------------------------------------------------
// 按钮
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateButtonKind {
    Primary,
    Secondary,
    Link,
}

fn open_release_page(_app: &mut AppState) {
    let _ = vxe_win::winutil::open_url(VXE_RELEASES_URL);
}

#[allow(clippy::too_many_arguments)]
fn update_button(
    id: &'static str,
    label: impl Into<SharedString>,
    kind: UpdateButtonKind,
    small: bool,
    icon: Option<(Icon, bool)>,
    push_right: bool,
    now: f64,
    metrics: Metrics,
    tokens: &'static Tokens,
    state: &Entity<AppState>,
    action: fn(&mut AppState),
) -> AnyElement {
    let c = colors(tokens);
    let label: SharedString = label.into();
    let state = state.clone();
    hover_fade(id, 160.0, move |progress| {
        let p = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (height, pad_x, radius, font_size) = if kind == UpdateButtonKind::Link {
            (34.0, 4.0, 10.0, 12.5)
        } else if small {
            (30.0, 11.0, 9.0, 12.0)
        } else {
            (34.0, 14.0, 10.0, 12.5)
        };
        let (bg, border, text, shadows) = match kind {
            UpdateButtonKind::Primary => {
                let hovered = lerp_color(
                    c.accent_rgba,
                    Rgba {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 1.0,
                    },
                    0.08 * p,
                );
                (
                    solid_background(Hsla::from(hovered)),
                    transparent(),
                    c.accent_fg,
                    Vec::new(),
                )
            }
            UpdateButtonKind::Secondary => (
                ctrl_bg(&c, p),
                lerp_color(c.ctrl_line, c.ctrl_line_hover, p).into(),
                c.ink,
                vec![
                    BoxShadow::new(px(0.0), px(metrics.s(1.0)), c.ctrl_highlight).inset(),
                ],
            ),
            UpdateButtonKind::Link => (
                solid_background(lerp_color(
                    Rgba {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    },
                    c.link_hover_bg,
                    p,
                )),
                transparent(),
                c.accent,
                Vec::new(),
            ),
        };
        let click_state = state.clone();
        let mut button = div()
            .id(id)
            .flex_none()
            .h(px(metrics.s(height)))
            .px(px(metrics.s(pad_x)))
            .rounded(px(metrics.s(radius)))
            .border_1()
            .border_color(border)
            .bg(bg)
            .shadow(shadows)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(metrics.s(6.0)))
            .font_family(FONT_BODY)
            .text_size(px(metrics.font(font_size)))
            .line_height(px(metrics.font(font_size)))
            .font_weight(FontWeight(650.0))
            .text_color(text)
            .whitespace_nowrap()
            .cursor_pointer()
            .when(push_right, |el| el.ml_auto())
            .on_click(move |_, _, cx| {
                click_state.update(cx, |app, cx| {
                    action(app);
                    cx.notify();
                });
            });
        if let Some((icon, spin)) = icon {
            button = button.child(if spin {
                spinning_icon(icon, metrics.s(14.0), text, now)
            } else {
                static_icon(icon, metrics.s(14.0), text)
            });
        }
        button.child(div().flex_none().child(label.clone()))
    })
    .with_press(metrics)
    .into_any_element()
}

// ---------------------------------------------------------------------------
// 面板构件
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum StateTone {
    Default,
    Ok,
    Err,
}

fn title_row(metrics: Metrics, c: &UpColors) -> Div {
    div()
        .flex()
        .items_center()
        .justify_start()
        .flex_wrap()
        .gap(px(metrics.s(8.0)))
        .text_color(c.ink)
}

#[allow(clippy::too_many_arguments)]
fn panel_head(
    icon: Icon,
    spin: bool,
    tone: StateTone,
    title: Div,
    sub: impl Into<SharedString>,
    side: Option<AnyElement>,
    metrics: Metrics,
    c: &UpColors,
    now: f64,
) -> Div {
    let (bg, line, color) = match tone {
        StateTone::Default => (
            Hsla::from(c.accent_rgba.opacity(0.14)),
            Hsla::from(c.accent_rgba.opacity(0.28)),
            c.accent,
        ),
        StateTone::Ok => (c.ok_bg, c.ok_line, c.ok),
        StateTone::Err => (c.err_bg, c.err_line, c.err),
    };
    let icon_el = if spin {
        spinning_icon(icon, metrics.s(19.0), color, now)
    } else {
        static_icon(icon, metrics.s(19.0), color)
    };
    let sub = div()
        .mt(px(metrics.s(3.0)))
        .font_family(FONT_BODY)
        .text_size(px(metrics.font(12.0)))
        .line_height(px(metrics.s(18.0)))
        .font_weight(FontWeight::NORMAL)
        .text_color(c.ink3)
        .text_align(TextAlign::Left)
        .child(sub.into());
    let mut head = div()
        .w_full()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(metrics.s(12.0)))
        .child(
            div()
                .flex_none()
                .size(px(metrics.s(36.0)))
                .rounded(px(metrics.s(11.0)))
                .border_1()
                .border_color(line)
                .bg(solid_background(bg))
                .flex()
                .items_center()
                .justify_center()
                .child(icon_el),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .items_start()
                .child(title)
                .child(sub),
        );
    if let Some(side) = side {
        head = head.child(
            div()
                .flex_none()
                .ml_auto()
                .flex()
                .items_center()
                .gap(px(metrics.s(6.0)))
                .child(side),
        );
    }
    head
}

#[derive(Clone, Copy)]
struct NoteTextStyle {
    family: &'static str,
    size: f32,
    line_h: f32,
    weight: FontWeight,
    color: Hsla,
    bold_color: Hsla,
    code_color: Hsla,
}

fn note_body_style(c: &UpColors) -> NoteTextStyle {
    NoteTextStyle {
        family: FONT_BODY,
        size: 12.0,
        line_h: 18.0,
        weight: FontWeight::NORMAL,
        color: c.ink3,
        bold_color: c.ink2,
        code_color: c.ink2,
    }
}

fn note_heading_style(level: u8, c: &UpColors) -> (NoteTextStyle, bool) {
    if level <= 2 {
        (
            NoteTextStyle {
                family: FONT_BODY,
                size: 12.5,
                line_h: 18.0,
                weight: FontWeight::BOLD,
                color: c.ink,
                bold_color: c.ink2,
                code_color: c.ink2,
            },
            true,
        )
    } else {
        (
            NoteTextStyle {
                family: FONT_BODY,
                size: 12.0,
                line_h: 18.0,
                weight: FontWeight(650.0),
                color: c.ink2,
                bold_color: c.ink2,
                code_color: c.ink2,
            },
            false,
        )
    }
}

fn note_inline_text(
    spans: &[NoteSpan],
    style: NoteTextStyle,
    metrics: Metrics,
    c: &UpColors,
) -> Option<Div> {
    let mut text = String::new();
    let mut highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
    let mut font_overrides: Vec<(std::ops::Range<usize>, SharedString)> = Vec::new();
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let start = text.len();
        text.push_str(&span.text);
        let end = text.len();
        if span.bold || span.code {
            let mut highlight = HighlightStyle::default();
            if span.bold {
                highlight.font_weight = Some(FontWeight::BOLD);
                highlight.color = Some(style.bold_color);
            }
            if span.code {
                highlight.font_weight = Some(if span.bold {
                    FontWeight::BOLD
                } else {
                    FontWeight::SEMIBOLD
                });
                highlight.color = Some(style.code_color);
                highlight.background_color = Some(c.soft_bg);
                font_overrides.push((start..end, SharedString::from(FONT_MONO)));
            }
            highlights.push((start..end, highlight));
        }
    }
    if text.is_empty() {
        return None;
    }
    let base = div()
        .w_full()
        .font_family(style.family)
        .text_size(px(metrics.font(style.size)))
        .line_height(px(metrics.s(style.line_h)))
        .font_weight(style.weight)
        .text_color(style.color)
        .text_align(TextAlign::Left);
    if highlights.is_empty() {
        Some(base.child(SharedString::from(text)))
    } else {
        let mut styled = StyledText::new(SharedString::from(text)).with_highlights(highlights);
        if !font_overrides.is_empty() {
            styled = styled.with_font_family_overrides(font_overrides);
        }
        Some(base.child(styled))
    }
}

fn note_list_div(
    ordered: bool,
    items: &[NoteListItem],
    depth: u8,
    metrics: Metrics,
    c: &UpColors,
) -> Option<Div> {
    let mut list = div()
        .w_full()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(metrics.s(3.0)));
    let mut rendered = false;
    for (index, item) in items.iter().enumerate() {
        if let Some(el) = note_list_item(ordered, index + 1, item, depth, metrics, c) {
            list = list.child(el);
            rendered = true;
        }
    }
    rendered.then_some(list)
}

fn note_list_item(
    ordered: bool,
    number: usize,
    item: &NoteListItem,
    depth: u8,
    metrics: Metrics,
    c: &UpColors,
) -> Option<Div> {
    let inline = note_inline_text(&item.spans, note_body_style(c), metrics, c);
    let has_text = inline.is_some();
    let mut has_children = false;
    let mut row = div()
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .items_start()
        .pl(px(metrics.s(if ordered { 18.0 } else { 12.0 })));
    if ordered {
        row = row.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(metrics.s(14.0)))
                .font_family(FONT_NUM)
                .text_size(px(metrics.font(11.5)))
                .line_height(px(metrics.s(18.0)))
                .font_weight(FontWeight::BOLD)
                .text_color(c.accent)
                .child(format!("{number}.")),
        );
    } else {
        let bullet_color = Hsla::from(Rgba {
            a: 0.85,
            ..c.accent_rgba
        });
        let ring_color = Hsla::from(Rgba {
            a: 0.80,
            ..c.accent_rgba
        });
        let mut dot = div()
            .absolute()
            .left(px(metrics.s(2.0)))
            .top(px(metrics.s(7.0)))
            .size(px(metrics.s(4.0)))
            .rounded_full();
        dot = if depth == 0 {
            dot.bg(solid_background(bullet_color))
        } else {
            dot.border_1().border_color(ring_color)
        };
        row = row.child(dot);
    }
    if let Some(inline) = inline {
        row = row.child(inline);
    }
    for child in &item.children {
        if let Some(child_list) = note_list_div(
            child.ordered,
            &child.items,
            depth.saturating_add(1),
            metrics,
            c,
        ) {
            row = row.child(
                div()
                    .w_full()
                    .mt(px(metrics.s(3.0)))
                    .pl(px(metrics.s(12.0)))
                    .child(child_list),
            );
            has_children = true;
        }
    }
    (has_text || has_children).then_some(row)
}

fn note_block(
    block: &NoteBlock,
    first: bool,
    last: bool,
    metrics: Metrics,
    c: &UpColors,
) -> Option<Div> {
    match block {
        NoteBlock::Heading { level, spans } => {
            let (style, is_h2) = note_heading_style(*level, c);
            let text = note_inline_text(spans, style, metrics, c)?;
            let top = if first {
                0.0
            } else if is_h2 {
                12.0
            } else {
                8.0
            };
            let bottom = if is_h2 { 5.0 } else { 2.0 };
            let mut heading = div()
                .flex_none()
                .w_full()
                .mt(px(metrics.s(top)))
                .mb(px(metrics.s(bottom)));
            if is_h2 {
                heading = heading
                    .pb(px(metrics.s(4.0)))
                    .border_b_1()
                    .border_color(c.inset_line);
            }
            Some(heading.child(text))
        }
        NoteBlock::Paragraph { spans } => {
            let text = note_inline_text(spans, note_body_style(c), metrics, c)?;
            Some(
                div()
                    .flex_none()
                    .w_full()
                    .mt(px(metrics.s(if first { 0.0 } else { 4.0 })))
                    .mb(px(metrics.s(if last { 0.0 } else { 4.0 })))
                    .child(text),
            )
        }
        NoteBlock::List { ordered, items } => {
            let list = note_list_div(*ordered, items, 0, metrics, c)?;
            Some(
                div()
                    .flex_none()
                    .w_full()
                    .mt(px(metrics.s(if first { 0.0 } else { 3.0 })))
                    .child(list),
            )
        }
    }
}

fn notes_block(
    title: &str,
    notes: &NoteDocument,
    metrics: Metrics,
    c: &UpColors,
) -> Option<Div> {
    if notes.is_empty() {
        return None;
    }
    let mut body = div().w_full().flex().flex_col().items_start();
    let mut rendered = false;
    let total = notes.blocks.len();
    for (index, block) in notes.blocks.iter().enumerate() {
        if let Some(el) = note_block(block, index == 0, index + 1 == total, metrics, c) {
            body = body.child(el);
            rendered = true;
        }
    }
    if !rendered {
        return None;
    }
    Some(
        div()
            .w_full()
            .mt(px(metrics.s(12.0)))
            .px(px(metrics.s(12.0)))
            .py(px(metrics.s(10.0)))
            .rounded(px(metrics.s(11.0)))
            .bg(solid_background(c.inset_bg))
            .border_1()
            .border_color(c.inset_line)
            .flex()
            .flex_col()
            .items_start()
            .child(
                div()
                    .mb(px(metrics.s(4.0)))
                    .font_family(FONT_BODY)
                    .text_size(px(metrics.font(11.5)))
                    .line_height(px(metrics.s(16.0)))
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.ink2)
                    .child(title.to_owned()),
            )
            .child(body),
    )
}

fn skeleton_line(metrics: Metrics, c: &UpColors, now: f64) -> Div {
    let cycle = now.rem_euclid(1400.0) as f32 / 1400.0;
    let left = -0.45 + 1.9 * cycle;
    let highlight = Hsla::from(Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 0.10,
    });
    let clear = Hsla::from(Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 0.0,
    });
    let base = if c.ink.l < 0.5 {
        Hsla::from(Rgba {
            r: 22.0 / 255.0,
            g: 24.0 / 255.0,
            b: 29.0 / 255.0,
            a: 0.06,
        })
    } else {
        Hsla::from(Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.07,
        })
    };
    div()
        .relative()
        .w(relative(0.68))
        .h(px(metrics.s(8.0)))
        .mt(px(metrics.s(13.0)))
        .rounded_full()
        .bg(solid_background(base))
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(left))
                .w(relative(0.42))
                .rounded_full()
                .bg(linear_gradient(
                    90.0,
                    linear_color_stop(highlight, 0.0),
                    linear_color_stop(clear, 1.0),
                )),
        )
}

fn progress_bar(pct: f32, error: bool, metrics: Metrics, c: &UpColors) -> Div {
    let pct = if pct.is_finite() {
        pct.clamp(0.0, 100.0) / 100.0
    } else {
        0.0
    };
    let fill = if error {
        linear_gradient(
            90.0,
            linear_color_stop(gpui::rgb(0xd85757), 0.0),
            linear_color_stop(gpui::rgb(0xff9090), 1.0),
        )
    } else {
        linear_gradient(
            90.0,
            linear_color_stop(gpui::rgb(0x3f86e0), 0.0),
            linear_color_stop(gpui::rgb(0x7bb8ff), 1.0),
        )
    };
    div()
        .relative()
        .w_full()
        .h(px(metrics.s(6.0)))
        .rounded_full()
        .bg(solid_background(c.track_bg))
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(relative(pct))
                .rounded_full()
                .bg(fill),
        )
}

fn meta_text(text: impl Into<SharedString>, metrics: Metrics, c: &UpColors) -> Div {
    div()
        .font_family(FONT_NUM)
        .text_size(px(metrics.font(11.5)))
        .line_height(px(metrics.s(16.0)))
        .text_color(c.ink3)
        .whitespace_nowrap()
        .child(text.into())
}

fn dl_meta(left: impl Into<SharedString>, right: impl Into<SharedString>, metrics: Metrics, c: &UpColors) -> Div {
    div()
        .w_full()
        .mt(px(metrics.s(7.0)))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(metrics.s(12.0)))
        .child(meta_text(left, metrics, c))
        .child(meta_text(right, metrics, c))
}

fn code_text(text: impl Into<SharedString>, metrics: Metrics, color: Hsla) -> Div {
    div()
        .font_family(FONT_NUM)
        .text_size(px(metrics.font(11.5)))
        .line_height(px(metrics.s(20.0)))
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}

fn hash_line(hash: &str, metrics: Metrics, c: &UpColors) -> Div {
    div()
        .w_full()
        .mt(px(metrics.s(12.0)))
        .flex()
        .items_center()
        .gap(px(metrics.s(8.0)))
        .px(px(metrics.s(10.0)))
        .py(px(metrics.s(8.0)))
        .rounded(px(metrics.s(9.0)))
        .bg(solid_background(c.inset_bg))
        .border_1()
        .border_color(c.inset_line)
        .child(
            div()
                .font_family(FONT_BODY)
                .text_size(px(metrics.font(11.5)))
                .line_height(px(metrics.s(16.0)))
                .text_color(c.ink3)
                .child("SHA-256"),
        )
        .child(code_text(short_hash(hash), metrics, c.ink2))
}

fn hash_box_line(label: &str, hash: &str, metrics: Metrics, c: &UpColors) -> Div {
    div()
        .flex()
        .items_center()
        .child(
            div()
                .w(px(metrics.s(38.0)))
                .font_family(FONT_BODY)
                .text_size(px(metrics.font(11.5)))
                .text_color(c.ink3)
                .child(label.to_owned()),
        )
        .child(code_text(short_hash(hash), metrics, c.ink2))
}

fn hash_box(rows: Vec<Div>, wide: bool, neutral: bool, metrics: Metrics, c: &UpColors) -> Div {
    let (bg, line, text_color) = if neutral {
        (c.inset_bg, c.inset_line, c.ink3)
    } else {
        (c.err_bg, c.err_line, c.ink2)
    };
    let max_w = if wide { 460.0 } else { 420.0 };
    let mut box_el = div()
        .w_full()
        .max_w(px(metrics.s(max_w)))
        .mt(px(metrics.s(12.0)))
        .px(px(metrics.s(10.0)))
        .py(px(metrics.s(8.0)))
        .rounded(px(metrics.s(9.0)))
        .bg(solid_background(bg))
        .border_1()
        .border_color(line)
        .text_color(text_color)
        .flex()
        .flex_col()
        .items_start();
    for row in rows {
        box_el = box_el.child(row);
    }
    box_el
}

#[derive(Clone, Copy)]
enum ChipState {
    Pending,
    Active,
    Done,
}

fn apply_chip(
    label: &'static str,
    state: ChipState,
    icon: Option<(Icon, bool)>,
    metrics: Metrics,
    c: &UpColors,
    now: f64,
) -> Div {
    let (bg, line, color) = match state {
        ChipState::Pending => (c.soft_bg, c.soft_line, c.ink3),
        ChipState::Active => (
            Hsla::from(c.accent_rgba.opacity(0.16)),
            Hsla::from(c.accent_rgba.opacity(0.40)),
            c.ver_ink,
        ),
        ChipState::Done => (c.ok_bg, c.ok_line, c.ok),
    };
    let mut chip = div()
        .flex_none()
        .h(px(metrics.s(24.0)))
        .px(px(metrics.s(9.0)))
        .rounded_full()
        .border_1()
        .border_color(line)
        .bg(solid_background(bg))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(metrics.s(5.0)))
        .font_family(FONT_BODY)
        .text_size(px(metrics.font(11.0)))
        .line_height(px(metrics.font(11.0)))
        .font_weight(FontWeight(600.0))
        .text_color(color)
        .whitespace_nowrap();
    if let Some((icon, spin)) = icon {
        chip = chip.child(if spin {
            spinning_icon(icon, metrics.s(12.0), color, now)
        } else {
            static_icon(icon, metrics.s(12.0), color)
        });
    }
    chip.child(div().flex_none().child(label))
}

fn apply_steps(metrics: Metrics, c: &UpColors, now: f64) -> Div {
    div()
        .w_full()
        .mt(px(metrics.s(12.0)))
        .flex()
        .items_center()
        .justify_start()
        .flex_wrap()
        .gap(px(metrics.s(8.0)))
        .child(apply_chip(
            "保存设置",
            ChipState::Done,
            Some((Icon::Check, false)),
            metrics,
            c,
            now,
        ))
        .child(apply_chip(
            "替换 VXE.exe",
            ChipState::Active,
            Some((Icon::Refresh, true)),
            metrics,
            c,
            now,
        ))
        .child(apply_chip("重新启动", ChipState::Pending, None, metrics, c, now))
}

fn actions_row(children: Vec<AnyElement>, end: bool, metrics: Metrics) -> Div {
    let mut row = div()
        .w_full()
        .mt(px(metrics.s(14.0)))
        .flex()
        .items_center()
        .gap(px(metrics.s(10.0)))
        .flex_wrap();
    row = if end { row.justify_end() } else { row.justify_start() };
    for child in children {
        row = row.child(child);
    }
    row
}

fn area_with(children: Vec<AnyElement>, metrics: Metrics) -> Div {
    let mut area = div().w_full().flex().flex_col().items_start().pt(px(metrics.s(13.0)));
    for child in children {
        area = area.child(child);
    }
    area
}

fn percent_side(pct: f32, metrics: Metrics, c: &UpColors) -> AnyElement {
    num_text(
        format!("{:.0}%", pct.clamp(0.0, 100.0)),
        18.0,
        22.0,
        FontWeight::EXTRA_BOLD,
        c.accent,
        metrics,
    )
    .into_any_element()
}

fn download_progress_text(downloaded: u64, total: u64) -> String {
    format!("{:.1} / {}", downloaded as f64 / 1_000_000.0, format_size_mb(total))
}

fn release_size_text(release: &ReleaseInfo) -> String {
    format!(
        "当前版本 {} · 更新包 VXE.exe · {}",
        CURRENT_VERSION,
        format_size_mb(release.size)
    )
}

// ---------------------------------------------------------------------------
// 更新区
// ---------------------------------------------------------------------------

pub(super) fn update_area(
    metrics: Metrics,
    tokens: &'static Tokens,
    state: &Entity<AppState>,
    update: &UpdatePhase,
    now: f64,
) -> Div {
    let c = colors(tokens);
    match update {
        UpdatePhase::Idle => div(),
        UpdatePhase::Checking => {
            let title = title_row(metrics, &c).child(up_text(
                "正在检查更新…",
                15.0,
                22.0,
                FontWeight::BOLD,
                c.ink,
                metrics,
            ));
            area_with(
                vec![
                    panel_head(
                        Icon::LoaderCircle,
                        true,
                        StateTone::Default,
                        title,
                        "连接 GitHub Releases 获取最新版本信息",
                        None,
                        metrics,
                        &c,
                        now,
                    )
                    .into_any_element(),
                    skeleton_line(metrics, &c, now).into_any_element(),
                ],
                metrics,
            )
        }
        UpdatePhase::UpToDate { current, .. } => {
            let title = title_row(metrics, &c)
                .child(up_text(
                    "已是最新版本",
                    15.0,
                    22.0,
                    FontWeight::BOLD,
                    c.ink,
                    metrics,
                ))
                .child(ver_tag(current.clone(), false, metrics, &c));
            let side = update_button(
                "update-action-recheck",
                "重新检查",
                UpdateButtonKind::Secondary,
                true,
                Some((Icon::Refresh, false)),
                false,
                now,
                metrics,
                tokens,
                state,
                |app| app.update.check_now(),
            );
            area_with(
                vec![
                    panel_head(
                        Icon::CircleCheck,
                        false,
                        StateTone::Ok,
                        title,
                        "当前已是最新正式版，无需更新。",
                        Some(side),
                        metrics,
                        &c,
                        now,
                    )
                    .into_any_element(),
                ],
                metrics,
            )
        }
        UpdatePhase::Available { release } => {
            let title = title_row(metrics, &c)
                .child(up_text(
                    "发现新版本",
                    15.0,
                    22.0,
                    FontWeight::BOLD,
                    c.ink,
                    metrics,
                ))
                .child(ver_tag(release.version.clone(), false, metrics, &c))
                .child(soft_tag("正式版", false, metrics, &c));
            let mut children = vec![
                panel_head(
                    Icon::CloudDownload,
                    false,
                    StateTone::Default,
                    title,
                    release_size_text(release),
                    None,
                    metrics,
                    &c,
                    now,
                )
                .into_any_element(),
            ];
            if let Some(notes) = notes_block("更新说明", &release.notes, metrics, &c) {
                children.push(notes.into_any_element());
            }
            children.push(
                actions_row(
                    vec![
                        update_button(
                            "update-action-primary",
                            "立即更新",
                            UpdateButtonKind::Primary,
                            false,
                            Some((Icon::Download, false)),
                            false,
                            now,
                            metrics,
                            tokens,
                            state,
                            |app| app.update.start_download(),
                        ),
                        update_button(
                            "update-action-secondary",
                            "跳过此版本",
                            UpdateButtonKind::Secondary,
                            false,
                            None,
                            false,
                            now,
                            metrics,
                            tokens,
                            state,
                            |app| app.update.skip_version(),
                        ),
                        update_button(
                            "update-action-release",
                            "前往发布页",
                            UpdateButtonKind::Link,
                            false,
                            Some((Icon::ArrowUpRight, false)),
                            true,
                            now,
                            metrics,
                            tokens,
                            state,
                            open_release_page,
                        ),
                    ],
                    false,
                    metrics,
                )
                .into_any_element(),
            );
            area_with(children, metrics)
        }
        UpdatePhase::Downloading(view) => {
            let pct = if view.total > 0 {
                view.downloaded as f32 * 100.0 / view.total as f32
            } else {
                0.0
            };
            let title = title_row(metrics, &c).child(up_text(
                format!("正在下载 {}", view.release.version),
                15.0,
                22.0,
                FontWeight::BOLD,
                c.ink,
                metrics,
            ));
            let progress = div()
                .w_full()
                .mt(px(metrics.s(13.0)))
                .flex()
                .flex_col()
                .child(progress_bar(pct, false, metrics, &c))
                .child(dl_meta(
                    download_progress_text(view.downloaded, view.total),
                    format_speed(view.speed_bps),
                    metrics,
                    &c,
                ));
            let actions = actions_row(
                vec![update_button(
                    "update-action-secondary",
                    "取消",
                    UpdateButtonKind::Secondary,
                    false,
                    None,
                    false,
                    now,
                    metrics,
                    tokens,
                    state,
                    |app| app.update.cancel_download(),
                )],
                false,
                metrics,
            );
            area_with(
                vec![
                    panel_head(
                        Icon::Download,
                        false,
                        StateTone::Default,
                        title,
                        "正在从 GitHub Releases 下载更新包",
                        Some(percent_side(pct, metrics, &c)),
                        metrics,
                        &c,
                        now,
                    )
                    .into_any_element(),
                    progress.into_any_element(),
                    actions.into_any_element(),
                ],
                metrics,
            )
        }
        UpdatePhase::Verifying { release } => {
            let title = title_row(metrics, &c).child(up_text(
                "正在校验更新包…",
                15.0,
                22.0,
                FontWeight::BOLD,
                c.ink,
                metrics,
            ));
            area_with(
                vec![
                    panel_head(
                        Icon::LoaderCircle,
                        true,
                        StateTone::Default,
                        title,
                        "核对文件大小与 SHA-256 校验值",
                        None,
                        metrics,
                        &c,
                        now,
                    )
                    .into_any_element(),
                    hash_line(&release.sha256, metrics, &c).into_any_element(),
                ],
                metrics,
            )
        }
        UpdatePhase::Applying { .. } | UpdatePhase::Restarting { .. } => {
            let title = title_row(metrics, &c).child(up_text(
                "正在应用更新…",
                15.0,
                22.0,
                FontWeight::BOLD,
                c.ink,
                metrics,
            ));
            area_with(
                vec![
                    panel_head(
                        Icon::Sync,
                        true,
                        StateTone::Default,
                        title,
                        "保存设置并退出，替换 VXE.exe 后自动重新启动",
                        None,
                        metrics,
                        &c,
                        now,
                    )
                    .into_any_element(),
                    apply_steps(metrics, &c, now).into_any_element(),
                ],
                metrics,
            )
        }
        UpdatePhase::Success { to, notes, .. } => {
            let title = title_row(metrics, &c)
                .child(up_text(
                    "已更新到",
                    15.0,
                    22.0,
                    FontWeight::BOLD,
                    c.ink,
                    metrics,
                ))
                .child(ver_tag(to.clone(), true, metrics, &c))
                .child(soft_tag("刚刚更新", true, metrics, &c));
            let mut children = vec![
                panel_head(
                    Icon::CircleCheck,
                    false,
                    StateTone::Ok,
                    title,
                    "更新完成，当前运行的是最新正式版。",
                    None,
                    metrics,
                    &c,
                    now,
                )
                .into_any_element(),
            ];
            if let Some(notes) = notes_block("本次更新", notes, metrics, &c) {
                children.push(notes.into_any_element());
            }
            children.push(
                actions_row(
                    vec![update_button(
                        "update-action-done",
                        "完成",
                        UpdateButtonKind::Secondary,
                        true,
                        None,
                        false,
                        now,
                        metrics,
                        tokens,
                        state,
                        |app| app.update.dismiss_success(),
                    )],
                    true,
                    metrics,
                )
                .into_any_element(),
            );
            area_with(children, metrics)
        }
        UpdatePhase::CheckFailed { message } => {
            let title = title_row(metrics, &c).child(up_text(
                "检查更新失败",
                15.0,
                22.0,
                FontWeight::BOLD,
                c.ink,
                metrics,
            ));
            let actions = actions_row(
                vec![
                    update_button(
                        "update-action-primary",
                        "重试",
                        UpdateButtonKind::Primary,
                        false,
                        Some((Icon::Refresh, false)),
                        false,
                        now,
                        metrics,
                        tokens,
                        state,
                        |app| app.update.check_now(),
                    ),
                    update_button(
                        "update-action-release",
                        "前往发布页",
                        UpdateButtonKind::Secondary,
                        false,
                        Some((Icon::ArrowUpRight, false)),
                        true,
                        now,
                        metrics,
                        tokens,
                        state,
                        open_release_page,
                    ),
                ],
                false,
                metrics,
            );
            area_with(
                vec![
                    panel_head(
                        Icon::Alert,
                        false,
                        StateTone::Err,
                        title,
                        message.clone(),
                        None,
                        metrics,
                        &c,
                        now,
                    )
                    .into_any_element(),
                    actions.into_any_element(),
                ],
                metrics,
            )
        }
        UpdatePhase::DownloadFailed {
            downloaded,
            total,
            message,
        } => {
            let pct = if *total > 0 {
                *downloaded as f32 * 100.0 / *total as f32
            } else {
                0.0
            };
            let title = title_row(metrics, &c).child(up_text(
                "下载失败",
                15.0,
                22.0,
                FontWeight::BOLD,
                c.ink,
                metrics,
            ));
            let progress = div()
                .w_full()
                .mt(px(metrics.s(13.0)))
                .flex()
                .flex_col()
                .child(progress_bar(pct, true, metrics, &c))
                .child(dl_meta(
                    format!(
                        "已下载 {}（{:.0}%）",
                        download_progress_text(*downloaded, *total),
                        pct
                    ),
                    "已停止",
                    metrics,
                    &c,
                ));
            let actions = actions_row(
                vec![
                    update_button(
                        "update-action-primary",
                        "重试下载",
                        UpdateButtonKind::Primary,
                        false,
                        Some((Icon::Download, false)),
                        false,
                        now,
                        metrics,
                        tokens,
                        state,
                        |app| app.update.start_download(),
                    ),
                    update_button(
                        "update-action-release",
                        "前往发布页",
                        UpdateButtonKind::Link,
                        false,
                        Some((Icon::ArrowUpRight, false)),
                        true,
                        now,
                        metrics,
                        tokens,
                        state,
                        open_release_page,
                    ),
                ],
                false,
                metrics,
            );
            area_with(
                vec![
                    panel_head(
                        Icon::Alert,
                        false,
                        StateTone::Err,
                        title,
                        message.clone(),
                        None,
                        metrics,
                        &c,
                        now,
                    )
                    .into_any_element(),
                    progress.into_any_element(),
                    actions.into_any_element(),
                ],
                metrics,
            )
        }
        UpdatePhase::VerifyFailed {
            expected,
            actual,
            message,
        } => {
            let title = title_row(metrics, &c).child(up_text(
                "更新包校验失败",
                15.0,
                22.0,
                FontWeight::BOLD,
                c.ink,
                metrics,
            ));
            let box_el = hash_box(
                vec![
                    hash_box_line("期望", expected, metrics, &c),
                    hash_box_line("实际", actual, metrics, &c),
                ],
                false,
                false,
                metrics,
                &c,
            );
            let actions = actions_row(
                vec![
                    update_button(
                        "update-action-primary",
                        "重新下载",
                        UpdateButtonKind::Primary,
                        false,
                        Some((Icon::Download, false)),
                        false,
                        now,
                        metrics,
                        tokens,
                        state,
                        |app| app.update.start_download(),
                    ),
                    update_button(
                        "update-action-release",
                        "前往发布页",
                        UpdateButtonKind::Link,
                        false,
                        Some((Icon::ArrowUpRight, false)),
                        true,
                        now,
                        metrics,
                        tokens,
                        state,
                        open_release_page,
                    ),
                ],
                false,
                metrics,
            );
            area_with(
                vec![
                    panel_head(
                        Icon::Alert,
                        false,
                        StateTone::Err,
                        title,
                        message.clone(),
                        None,
                        metrics,
                        &c,
                        now,
                    )
                    .into_any_element(),
                    box_el.into_any_element(),
                    actions.into_any_element(),
                ],
                metrics,
            )
        }
        UpdatePhase::ApplyFailed {
            message,
            rolled_back,
        } => {
            let title = title_row(metrics, &c).child(up_text(
                "更新未完成",
                15.0,
                22.0,
                FontWeight::BOLD,
                c.ink,
                metrics,
            ));
            let (prefix, code) = if *rolled_back {
                ("已恢复备份：", "VXE.exe.old → VXE.exe")
            } else {
                ("程序文件保持原样：", "VXE.exe")
            };
            let row = div()
                .flex()
                .items_center()
                .gap(px(metrics.s(2.0)))
                .child(
                    div()
                        .font_family(FONT_BODY)
                        .text_size(px(metrics.font(11.5)))
                        .line_height(px(metrics.s(20.0)))
                        .text_color(c.ink3)
                        .child(prefix),
                )
                .child(code_text(code, metrics, c.ink2));
            let box_el = hash_box(vec![row], true, true, metrics, &c);
            let actions = actions_row(
                vec![
                    update_button(
                        "update-action-primary",
                        "重试",
                        UpdateButtonKind::Primary,
                        false,
                        Some((Icon::Refresh, false)),
                        false,
                        now,
                        metrics,
                        tokens,
                        state,
                        |app| app.update.retry_apply(),
                    ),
                    update_button(
                        "update-action-release",
                        "前往发布页",
                        UpdateButtonKind::Link,
                        false,
                        Some((Icon::ArrowUpRight, false)),
                        true,
                        now,
                        metrics,
                        tokens,
                        state,
                        open_release_page,
                    ),
                ],
                false,
                metrics,
            );
            area_with(
                vec![
                    panel_head(
                        Icon::Alert,
                        false,
                        StateTone::Err,
                        title,
                        message.clone(),
                        None,
                        metrics,
                        &c,
                        now,
                    )
                    .into_any_element(),
                    box_el.into_any_element(),
                    actions.into_any_element(),
                ],
                metrics,
            )
        }
    }
}

/// 更新阶段分组键：阶段切换且发生在设置页时滚到底部，进度刷新不重复触发。
pub(super) fn update_scroll_key(update: &UpdatePhase) -> u8 {
    match update {
        UpdatePhase::Idle => 0,
        UpdatePhase::Checking => 1,
        UpdatePhase::UpToDate { .. } => 2,
        UpdatePhase::Available { .. } => 3,
        UpdatePhase::Downloading(_) => 4,
        UpdatePhase::Verifying { .. } => 5,
        UpdatePhase::Applying { .. } | UpdatePhase::Restarting { .. } => 6,
        UpdatePhase::Success { .. } => 7,
        UpdatePhase::CheckFailed { .. } => 8,
        UpdatePhase::DownloadFailed { .. } => 9,
        UpdatePhase::VerifyFailed { .. } => 10,
        UpdatePhase::ApplyFailed { .. } => 11,
    }
}

// ---------------------------------------------------------------------------
// 重启遮罩与 Toast
// ---------------------------------------------------------------------------

pub(super) fn restart_overlay(
    theme: ThemeId,
    metrics: Metrics,
    tokens: &'static Tokens,
    scale: f32,
    update: &UpdatePhase,
    now: f64,
) -> Option<AnyElement> {
    let UpdatePhase::Restarting { release } = update else {
        return None;
    };
    let c = colors(tokens);
    let light = theme.is_light();
    let mask_bg = if light {
        Hsla::from(Rgba {
            r: 236.0 / 255.0,
            g: 242.0 / 255.0,
            b: 252.0 / 255.0,
            a: 0.78,
        })
    } else {
        Hsla::from(Rgba {
            r: 8.0 / 255.0,
            g: 11.0 / 255.0,
            b: 17.0 / 255.0,
            a: 0.74,
        })
    };
    let logo_px = metrics.s(56.0);
    let icon = crate::views::assets::app_icon_at(theme, true, logo_px, scale);
    let mut box_el = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(metrics.s(12.0)))
        .p(px(metrics.s(24.0)));
    if let Some(image) = icon {
        box_el = box_el.child(
            img(ImageSource::Render(image))
                .w(px(logo_px))
                .h(px(logo_px))
                .object_fit(ObjectFit::Contain),
        );
    }
    box_el = box_el
        .child(spinning_icon(
            Icon::LoaderCircle,
            metrics.s(26.0),
            c.accent,
            now,
        ))
        .child(
            div()
                .font_family(FONT_BODY)
                .text_size(px(metrics.font(16.0)))
                .line_height(px(metrics.s(22.0)))
                .font_weight(FontWeight::BOLD)
                .text_color(c.ink)
                .text_align(TextAlign::Center)
                .child(format!("正在重启到 {}…", release.version)),
        )
        .child(
            div()
                .font_family(FONT_BODY)
                .text_size(px(metrics.font(12.0)))
                .line_height(px(metrics.s(18.0)))
                .text_color(c.ink3)
                .text_align(TextAlign::Center)
                .child("正在替换程序文件并重新启动 VXE"),
        );
    Some(
        div()
            .absolute()
            .inset_0()
            .rounded(px(metrics.s(vxe_ui::metrics::MAIN_CORNER_RADIUS)))
            .bg(solid_background(mask_bg))
            .flex()
            .items_center()
            .justify_center()
            .child(box_el)
            .into_any_element(),
    )
}

pub(super) fn toast_layer(
    metrics: Metrics,
    tokens: &'static Tokens,
    text: Option<&str>,
) -> Option<AnyElement> {
    let text = text?;
    let light = tokens.theme().is_light();
    let bg = if light {
        Hsla::from(Rgba {
            r: 30.0 / 255.0,
            g: 35.0 / 255.0,
            b: 45.0 / 255.0,
            a: 0.92,
        })
    } else {
        Hsla::from(Rgba {
            r: 15.0 / 255.0,
            g: 18.0 / 255.0,
            b: 25.0 / 255.0,
            a: 0.94,
        })
    };
    let white = Hsla::from(Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    });
    let border = Hsla::from(Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 0.16,
    });
    Some(
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(metrics.s(18.0)))
            .flex()
            .justify_center()
            .child(
                div()
                    .px(px(metrics.s(14.0)))
                    .py(px(metrics.s(8.0)))
                    .rounded_full()
                    .bg(solid_background(bg))
                    .border_1()
                    .border_color(border)
                    .shadow(vec![BoxShadow::new(
                        px(0.0),
                        px(metrics.s(10.0)),
                        Hsla::from(Rgba {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.35,
                        }),
                    )])
                    .font_family(FONT_BODY)
                    .text_size(px(metrics.font(12.0)))
                    .line_height(px(metrics.s(16.0)))
                    .text_color(white)
                    .whitespace_nowrap()
                    .child(SharedString::from(text.to_owned())),
            )
            .into_any_element(),
    )
}
