//! Minimal UI style ("极简"): solid surfaces, no glass/wallpaper, no sidebar,
//! summary + settings only. Buttons use instant hover/press states.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{ElementId, relative};

use super::*;
use crate::views::minimal_style::{pal, status_visual, sync_button_motion, Pal};
use vxe_ui::icons::device_icon;

const WHITE: Hsla = Hsla {
    h: 0.0,
    s: 0.0,
    l: 1.0,
    a: 1.0,
};

type SegChangeCallback = Rc<dyn Fn(&str, &mut Window, &mut App)>;
type StepCallback = Rc<dyn Fn(i32, &mut Window, &mut App)>;

// 极简风格控件与 vxe-ui::primitives 刻意保持独立实现：固定实色调色板、即时悬停
// （无渐变/阴影/过渡动画）以及更紧凑的尺寸（34px 主按钮、32px 步进胶囊等）。
// 这里只复用无视觉差异的纯逻辑 helper（stepper_step / stepper_direction_for_wheel），
// 避免为合并实现而改变现有像素表现。

/// Horizontal page padding of the minimal summary / settings pages (design px).
const MINIMAL_PAGE_PAD_X: f32 = 28.0;

const BACK_SVG: &str = concat!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none">"#,
    r#"<g stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">"#,
    r#"<path d="M14.4 7 L9 12 L14.4 17"/></g></svg>"#
);

fn txt(
    text: impl Into<SharedString>,
    size: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    text_el(
        text,
        TextSpec::new(FONT_BODY, size, weight).scaled(metrics),
        color,
    )
}

fn num(
    text: impl Into<SharedString>,
    size: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    text_el(
        text,
        TextSpec::new(FONT_NUM, size, weight).scaled(metrics),
        color,
    )
}

fn wrapped(
    text: impl Into<SharedString>,
    size: f32,
    weight: FontWeight,
    color: Hsla,
    metrics: Metrics,
) -> Div {
    let spec = TextSpec::new(FONT_BODY, size, weight).scaled(metrics);
    div()
        .font_family(spec.family)
        .text_size(px(spec.size))
        .line_height(px(spec.size * 1.45))
        .font_weight(spec.weight)
        .text_color(color)
        .child(text.into())
}

fn icon_button(
    id: String,
    icon: LineIconName,
    size: f32,
    glyph: f32,
    pal: Pal,
    metrics: Metrics,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex_none()
        .size(px(metrics.s(size)))
        .rounded(px(metrics.s(9.0)))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(pal.hover))
        .on_click(on_click)
        .child(line_icon(icon, metrics.s(glyph), pal.ink2))
        .into_any_element()
}

fn primary_button(
    id: String,
    label: &'static str,
    icon: Option<LineIconName>,
    pal: Pal,
    metrics: Metrics,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let mut inner = div().flex().items_center().gap(px(metrics.s(6.0)));
    if let Some(icon) = icon {
        inner = inner.child(line_icon(icon, metrics.s(12.0), pal.on_accent));
    }
    inner = inner.child(txt(label, 13.0, FontWeight::SEMIBOLD, pal.on_accent, metrics));
    div()
        .id(id)
        .flex_none()
        .h(px(metrics.s(34.0)))
        .px(px(metrics.s(14.0)))
        .rounded(px(metrics.s(9.0)))
        .bg(pal.accent)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.opacity(0.88))
        .on_click(on_click)
        .child(inner)
        .into_any_element()
}

/// 极简总览页页头的更新提示胶囊：仅在已发现新版本时由调用方渲染。
fn update_hint_button(
    pal: Pal,
    metrics: Metrics,
    state: &Entity<AppState>,
    version: &str,
    compact: bool,
) -> AnyElement {
    let version = version.to_owned();
    let st = state.clone();
    let mut inner = div().flex().items_center().gap(px(metrics.s(6.0)));
    inner = inner.child(
        svg()
            .data(update_panel::ICON_CLOUD_DOWNLOAD.as_bytes())
            .flex_none()
            .size(px(metrics.s(14.0)))
            .text_color(pal.accent),
    );
    inner = inner.child(txt(
        "发现新版本",
        12.5,
        FontWeight::SEMIBOLD,
        pal.accent,
        metrics,
    ));
    if !compact {
        inner = inner.child(num(version, 12.5, FontWeight::BOLD, pal.accent, metrics));
    }
    div()
        .id("min-update-pill")
        .flex_none()
        .h(px(metrics.s(34.0)))
        .px(px(metrics.s(11.0)))
        .rounded_full()
        .border_1()
        .border_color(pal.accent.opacity(0.32))
        .bg(pal.accent_soft)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(pal.accent.opacity(0.20)))
        .on_click(move |_, _, cx| {
            let st = st.clone();
            st.update(cx, |app, cx| {
                app.open_settings_about();
                cx.notify();
                println!("[main] page -> {}", MainPage::Settings.label());
            });
        })
        .child(inner)
        .into_any_element()
}

fn ghost_button(
    id: String,
    label: impl Into<SharedString>,
    danger: bool,
    pal: Pal,
    metrics: Metrics,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    ghost_button_state(id, label, danger, false, pal, metrics, on_click)
}

fn ghost_button_state(
    id: String,
    label: impl Into<SharedString>,
    danger: bool,
    disabled: bool,
    pal: Pal,
    metrics: Metrics,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let color = if danger { pal.low } else { pal.ink2 };
    let button = div()
        .id(id)
        .flex_none()
        .h(px(metrics.s(30.0)))
        .px(px(metrics.s(11.0)))
        .rounded(px(metrics.s(8.0)))
        .border_1()
        .border_color(if danger {
            pal.line.opacity(0.0)
        } else {
            pal.line
        })
        .flex()
        .items_center();
    let button = if disabled {
        button.cursor_default().opacity(0.45)
    } else {
        button
            .cursor_pointer()
            .hover(move |s| s.bg(pal.hover))
            .on_click(on_click)
    };
    button
        .child(txt(label, 12.5, FontWeight::NORMAL, color, metrics))
        .into_any_element()
}

fn seg_control(
    id: &str,
    options: &[(&'static str, &'static str)],
    selected: &str,
    pal: Pal,
    metrics: Metrics,
    on_change: impl Fn(&str, &mut Window, &mut App) + 'static,
) -> AnyElement {
    seg_control_state(id, options, selected, &[], "", pal, metrics, on_change)
}

struct MinimalHintTip(SharedString, Pal, Metrics);

impl Render for MinimalHintTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(self.2.s(10.0)))
            .py(px(self.2.s(6.0)))
            .rounded(px(self.2.s(8.0)))
            .border_1()
            .border_color(self.1.line)
            .bg(self.1.surface3)
            .text_color(self.1.ink)
            .child(txt(
                self.0.clone(),
                11.5,
                FontWeight::NORMAL,
                self.1.ink,
                self.2,
            ))
    }
}

#[allow(clippy::too_many_arguments)]
fn seg_control_state(
    id: &str,
    options: &[(&'static str, &'static str)],
    selected: &str,
    disabled: &[&'static str],
    disabled_hint: &'static str,
    pal: Pal,
    metrics: Metrics,
    on_change: impl Fn(&str, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let on_change: SegChangeCallback = Rc::new(on_change);
    let disabled: Rc<Vec<&'static str>> = Rc::new(disabled.to_vec());
    let hint: SharedString = disabled_hint.into();
    let mut seg = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(metrics.s(2.0)))
        .p(px(metrics.s(2.0)))
        .rounded(px(metrics.s(8.0)))
        .bg(pal.surface2);
    for (value, label) in options {
        let active = *value == selected;
        let off = disabled.contains(value);
        let cb = on_change.clone();
        let val = *value;
        let mut item = div()
            .id(format!("{id}-{value}"))
            .h(px(metrics.s(28.0)))
            .px(px(metrics.s(11.0)))
            .rounded(px(metrics.s(6.0)))
            .flex()
            .items_center()
            .when(active, |el| el.bg(pal.knob))
            .child(txt(
                *label,
                12.5,
                if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                },
                if active { pal.ink } else { pal.ink3 },
                metrics,
            ));
        if off {
            let hint = hint.clone();
            item = item.opacity(0.45).cursor_default().tooltip(move |_, cx| {
                cx.new(|_| MinimalHintTip(hint.clone(), pal, metrics))
                    .into()
            });
        } else {
            item = item
                .cursor_pointer()
                .when(!active, move |el| el.hover(move |s| s.bg(pal.hover)))
                .on_click(move |_, window, cx| cb(val, window, cx));
        }
        seg = seg.child(item);
    }
    seg.into_any_element()
}

fn stepper_control(
    id: &str,
    value_label: impl Into<SharedString>,
    wide: bool,
    pal: Pal,
    metrics: Metrics,
    on_step: impl Fn(i32, &mut Window, &mut App) + 'static,
) -> AnyElement {
    stepper_control_state(id, value_label, wide, false, pal, metrics, on_step)
}

/// [`stepper_control`] with a disabled state: ± buttons and wheel are inert,
/// the capsule dims to 0.45 opacity and the value stays visible.
fn stepper_control_state(
    id: &str,
    value_label: impl Into<SharedString>,
    wide: bool,
    disabled: bool,
    pal: Pal,
    metrics: Metrics,
    on_step: impl Fn(i32, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let on_step: StepCallback = Rc::new(on_step);
    let minus = on_step.clone();
    let wheel = on_step.clone();
    let plus = on_step;
    let step_btn = |suffix: &str,
                    icon: LineIconName,
                    dir: i32,
                    cb: StepCallback| {
        let btn = div()
            .id(format!("{id}-{suffix}"))
            .flex_none()
            .size(px(metrics.s(30.0)))
            .flex()
            .items_center()
            .justify_center()
            .child(line_icon(icon, metrics.s(10.0), pal.ink2));
        if disabled {
            btn.cursor_default()
        } else {
            btn.cursor_pointer()
                .hover(move |s| s.bg(pal.hover))
                .on_click(move |_, window, cx| cb(dir, window, cx))
        }
    };
    let capsule = div()
        .id(id.to_owned())
        .flex_none()
        .flex()
        .items_center()
        .h(px(metrics.s(32.0)))
        .rounded(px(metrics.s(8.0)))
        .border_1()
        .border_color(pal.line)
        .bg(pal.surface)
        .child(step_btn("minus", LineIconName::Minus, -1, minus))
        .child(
            div()
                .flex_none()
                .min_w(px(metrics.s(if wide { 96.0 } else { 56.0 })))
                .px(px(metrics.s(4.0)))
                .flex()
                .justify_center()
                .child(num(value_label, 13.0, FontWeight::SEMIBOLD, pal.ink, metrics)),
        )
        .child(step_btn("plus", LineIconName::Plus, 1, plus));
    if disabled {
        capsule.opacity(0.45).cursor_default().into_any_element()
    } else {
        capsule
            .on_scroll(move |event, window, cx| {
                let delta = f32::from(event.delta.pixel_delta(px(20.0)).y);
                let direction = vxe_ui::primitives::stepper_direction_for_wheel(delta);
                if direction != 0 {
                    cx.stop_propagation();
                    wheel(direction, window, cx);
                }
            })
            .into_any_element()
    }
}

fn toggle_control(
    id: &str,
    checked: bool,
    pal: Pal,
    metrics: Metrics,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id.to_owned())
        .flex_none()
        .relative()
        .w(px(metrics.s(36.0)))
        .h(px(metrics.s(20.0)))
        .rounded_full()
        .bg(if checked { pal.accent } else { pal.surface3 })
        .cursor_pointer()
        .on_click(move |_, window, cx| on_toggle(!checked, window, cx))
        .child(
            div()
                .absolute()
                .top(px(metrics.s(2.0)))
                .left(px(metrics.s(if checked { 18.0 } else { 2.0 })))
                .size(px(metrics.s(16.0)))
                .rounded_full()
                .bg(WHITE),
        )
        .into_any_element()
}

fn row(
    id: impl Into<SharedString>,
    title: &'static str,
    hint: Option<String>,
    control: AnyElement,
    pal: Pal,
    metrics: Metrics,
) -> AnyElement {
    let mut left = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .child(txt(title, 14.0, FontWeight::SEMIBOLD, pal.ink, metrics));
    if let Some(hint) = hint {
        left = left.child(
            div()
                .mt(px(metrics.s(3.0)))
                .child(wrapped(hint, 12.0, FontWeight::NORMAL, pal.ink3, metrics)),
        );
    }
    div()
        .id(ElementId::Name(id.into().into()))
        .w_full()
        .min_h(px(metrics.s(50.0)))
        .py(px(metrics.s(8.0)))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(metrics.s(24.0)))
        .border_b_1()
        .border_color(pal.line)
        .child(left)
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(metrics.s(8.0)))
                .child(control),
        )
        .into_any_element()
}

fn sec_label(text: &'static str, pal: Pal, metrics: Metrics) -> AnyElement {
    div()
        .mt(px(metrics.s(14.0)))
        .mb(px(metrics.s(4.0)))
        .w_full()
        .child(txt(text, 16.0, FontWeight::BOLD, pal.ink, metrics))
        .into_any_element()
}

fn sec_label_first(text: &'static str, pal: Pal, metrics: Metrics) -> AnyElement {
    div()
        .mt(px(metrics.s(2.0)))
        .mb(px(metrics.s(4.0)))
        .w_full()
        .child(txt(text, 16.0, FontWeight::BOLD, pal.ink, metrics))
        .into_any_element()
}

fn fold_chevron(expanded: bool) -> String {
    let rotation = if expanded { 90 } else { 0 };
    format!(
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none">"#,
            r#"<g transform="rotate({rotation} 12 12)" stroke="currentColor" stroke-width="1.6" "#,
            r#"stroke-linecap="round" stroke-linejoin="round"><path d="M9.6 7 L15 12 L9.6 17"/></g></svg>"#
        ),
        rotation = rotation
    )
}

fn fold_header(
    id: &str,
    title: &'static str,
    expanded: bool,
    pal: Pal,
    metrics: Metrics,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    fold_header_state(id, title, expanded, false, pal, metrics, on_toggle)
}

#[allow(clippy::too_many_arguments)]
fn fold_header_state(
    id: &str,
    title: &'static str,
    expanded: bool,
    disabled: bool,
    pal: Pal,
    metrics: Metrics,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let data = fold_chevron(expanded);
    let hint = if disabled {
        "已关闭"
    } else if expanded {
        "收起"
    } else {
        "展开设置"
    };
    let mut header = div()
        .id(id.to_owned())
        .w_full()
        .min_h(px(metrics.s(46.0)))
        .py(px(metrics.s(8.0)))
        .px(px(metrics.s(4.0)))
        .flex()
        .items_center()
        .gap(px(metrics.s(10.0)))
        .border_b_1()
        .border_color(pal.line)
        .child(
            svg()
                .data(data.as_bytes())
                .size(px(metrics.s(14.0)))
                .text_color(pal.ink2),
        )
        .child(txt(title, 14.0, FontWeight::SEMIBOLD, pal.ink, metrics))
        .child(div().ml_auto().child(txt(
            hint,
            12.0,
            FontWeight::NORMAL,
            pal.ink3,
            metrics,
        )));
    if disabled {
        header = header.opacity(0.45).cursor_default();
    } else {
        header = header
            .cursor_pointer()
            .hover(move |s| s.bg(pal.hover))
            .on_click(on_toggle);
    }
    header.into_any_element()
}

fn fold_body(rows: Vec<AnyElement>, indent: f32, metrics: Metrics) -> AnyElement {
    div()
        .w_full()
        .pl(px(metrics.s(indent)))
        .flex()
        .flex_col()
        .children(rows)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn minimal_taskbar_pills(
    snap: &Snapshot,
    state: &Entity<AppState>,
    view: &Entity<MainView>,
    pal: Pal,
    metrics: Metrics,
    drag_source: Option<&str>,
    drag_target: Option<(&str, bool)>,
) -> AnyElement {
    let devices = device_options_with_online(&snap.device_options, &snap.statuses);
    let selected = taskbar_selected_entries(&snap.taskbar_selected, &devices);
    let unselected = taskbar_unselected_entries(&snap.taskbar_selected, &devices);
    let any_online = devices.iter().any(|(_, _, online)| *online);
    let mut col = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(metrics.s(8.0)))
        .py(px(metrics.s(10.0)))
        .px(px(metrics.s(4.0)))
        .border_b_1()
        .border_color(pal.line);
    if snap.statuses.is_empty() {
        return col
            .child(txt(
                taskbar_empty_text(&snap.statuses),
                12.5,
                FontWeight::NORMAL,
                pal.ink3,
                metrics,
            ))
            .into_any_element();
    }

    if snap.taskbar_device_mode == "selected" || !selected.is_empty() {
        let mut selected_block = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(metrics.s(8.0)))
            .child(txt(
                "已选 · 按显示顺序（拖拽或 ‹ › 调顺序，点设备名移除）",
                11.5,
                FontWeight::NORMAL,
                pal.ink3,
                metrics,
            ));
        if selected.is_empty() {
            selected_block = selected_block.child(txt(
                "还未选择设备（任务栏不显示）",
                12.5,
                FontWeight::NORMAL,
                pal.ink3,
                metrics,
            ));
        } else {
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(metrics.s(8.0)));
            for (index, (id, label, online)) in selected.iter().enumerate() {
                row = row.child(minimal_selected_pill(
                    index,
                    selected.len(),
                    id,
                    label,
                    *online,
                    state,
                    view,
                    pal,
                    metrics,
                    drag_source,
                    drag_target,
                ));
            }
            selected_block = selected_block.child(row);
        }
        col = col.child(selected_block);
    }

    if !any_online {
        col = col.child(txt(
            taskbar_empty_text(&snap.statuses),
            12.5,
            FontWeight::NORMAL,
            pal.ink3,
            metrics,
        ));
    } else if !unselected.is_empty() {
        let mut add_block = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(metrics.s(8.0)))
            .child(txt(
                "添加设备（点击加入末尾）",
                11.5,
                FontWeight::NORMAL,
                pal.ink3,
                metrics,
            ));
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(metrics.s(8.0)));
        for (id, label) in &unselected {
            let add_state = state.clone();
            let add_id = id.clone();
            row = row.child(
                div()
                    .id(format!("min-taskbar-add-{id}"))
                    .flex_none()
                    .h(px(metrics.s(30.0)))
                    .px(px(metrics.s(14.0)))
                    .rounded_full()
                    .border_1()
                    .border_color(pal.line)
                    .bg(pal.surface)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(move |el| el.bg(pal.hover))
                    .on_click(move |_, _, cx| {
                        toggle_taskbar_selected(&add_state, &add_id, cx);
                    })
                    .child(txt(
                        label.clone(),
                        12.5,
                        FontWeight::SEMIBOLD,
                        pal.ink,
                        metrics,
                    )),
            );
        }
        add_block = add_block.child(row);
        col = col.child(add_block);
    }
    col.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn minimal_selected_pill(
    index: usize,
    count: usize,
    id: &str,
    label: &str,
    online: bool,
    state: &Entity<AppState>,
    view: &Entity<MainView>,
    pal: Pal,
    metrics: Metrics,
    drag_source: Option<&str>,
    drag_target: Option<(&str, bool)>,
) -> AnyElement {
    let dragged = drag_source == Some(id);
    let before = !dragged && matches!(drag_target, Some((target, false)) if target == id);
    let after = !dragged && matches!(drag_target, Some((target, true)) if target == id);

    let remove_state = state.clone();
    let remove_id = id.to_owned();
    let name = div()
        .id(format!("min-taskbar-name-{id}"))
        .flex_none()
        .flex()
        .items_center()
        .pr(px(metrics.s(3.0)))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            toggle_taskbar_selected(&remove_state, &remove_id, cx);
        })
        .child(txt(
            label,
            12.5,
            FontWeight::SEMIBOLD,
            if online { pal.ink } else { pal.ink3 },
            metrics,
        ));

    let arrow = |direction: i32, disabled: bool| -> AnyElement {
        taskbar_move_button(
            "min",
            id,
            direction,
            disabled,
            pal.hover,
            pal.ink,
            state,
            metrics,
        )
    };

    let pill = div()
        .id(format!("min-taskbar-pill-{id}"))
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(metrics.s(1.0)))
        .h(px(metrics.s(30.0)))
        .pl(px(metrics.s(12.0)))
        .pr(px(metrics.s(5.0)))
        .rounded_full()
        .border_1()
        .border_color(pal.accent)
        .bg(pal.accent_soft)
        .cursor_pointer()
        .when(dragged, |el| el.opacity(0.4))
        .when(!online, |el| el.opacity(0.6))
        .child(name)
        .child(arrow(-1, index == 0))
        .child(arrow(1, index + 1 >= count));
    let mut pill = with_taskbar_pill_drag(pill, id, label, view);
    if before {
        pill = pill.child(
            div()
                .absolute()
                .top(px(metrics.s(4.0)))
                .bottom(px(metrics.s(4.0)))
                .left(px(metrics.s(-6.0)))
                .w(px(metrics.s(2.0)))
                .rounded(px(metrics.s(2.0)))
                .bg(pal.accent),
        );
    }
    if after {
        pill = pill.child(
            div()
                .absolute()
                .top(px(metrics.s(4.0)))
                .bottom(px(metrics.s(4.0)))
                .right(px(metrics.s(-6.0)))
                .w(px(metrics.s(2.0)))
                .rounded(px(metrics.s(2.0)))
                .bg(pal.accent),
        );
    }
    pill.into_any_element()
}

fn band_level_color(level: Option<f32>, snap: &Snapshot, pal: Pal) -> Hsla {
    let Some(level) = level else {
        return pal.ink3;
    };
    match logic::band_of(
        Some(f64::from(level)),
        f64::from(snap.good),
        f64::from(snap.warn),
    ) {
        logic::BatteryBand::Good => pal.good,
        logic::BatteryBand::Mid => pal.mid,
        logic::BatteryBand::Low => pal.low,
    }
}

/// 设备卡片档位色：按该设备的三档颜色（覆盖 → 全局 → 出厂）着色。
fn minimal_device_band_color(
    level: Option<f32>,
    colors: &serde_json::Map<String, serde_json::Value>,
    snap: &Snapshot,
    pal: Pal,
) -> Hsla {
    let device = crate::views::surfaces::panels::band_colors_from(Some(colors));
    crate::views::minimal_style::device_band_color(
        level,
        snap.good,
        snap.warn,
        &snap.band_colors,
        &device,
        pal,
    )
}

fn device_icon_name(status: &BatteryStatus) -> vxe_ui::icons::DeviceIconName {
    use vxe_core::ui_logic::DeviceIcon as D;
    use vxe_ui::icons::DeviceIconName as N;
    match card_icon(status) {
        D::Mouse => N::Mouse,
        D::Keyboard => N::Keyboard,
        D::Headset => N::Headset,
        D::Earbuds => N::Earbuds,
        D::Gamepad => N::Gamepad,
    }
}

/// Fixed summary grid columns (the default 832 px layout keeps four).
const MINIMAL_CARD_COLS: usize = 4;
/// Design card size at the default 832×576 window.
const MINIMAL_CARD_BASE_W: f32 = 185.0;
const MINIMAL_CARD_BASE_H: f32 = 112.0;
const MINIMAL_CARD_GAP: f32 = 12.0;
/// Design chrome above/below the summary card grid (header, overview, footer).
const MINIMAL_SUMMARY_CHROME_H: f32 = 312.0;

/// Card size in design px: fixed four columns with the base aspect, fitted to
/// the summary grid region (same rule as the photo overview).
fn minimal_card_size(width: f32, height: f32, count: usize, metrics: Metrics) -> (f32, f32) {
    let zoom = metrics.zoom.max(0.01);
    let usable = (width / zoom - MINIMAL_PAGE_PAD_X * 2.0).max(1.0);
    let available_h = (height / zoom - MINIMAL_SUMMARY_CHROME_H).max(60.0);
    let rows = count.max(1).div_ceil(MINIMAL_CARD_COLS);
    let fit = logic::fixed_grid_fit(
        MINIMAL_CARD_COLS,
        rows,
        f64::from(usable),
        f64::from(available_h),
        f64::from(MINIMAL_CARD_GAP),
        f64::from(MINIMAL_CARD_BASE_W / MINIMAL_CARD_BASE_H),
    );
    (fit.card_width as f32, fit.card_height as f32)
}

fn dot(color: Hsla, size: f32, metrics: Metrics) -> Div {
    div()
        .flex_none()
        .size(px(metrics.s(size)))
        .rounded_full()
        .bg(color)
}

fn minimal_device_card(
    status: &BatteryStatus,
    snap: &Snapshot,
    pal: Pal,
    metrics: Metrics,
    card_w: f32,
    card_h: f32,
) -> AnyElement {
    let scale = (card_w / MINIMAL_CARD_BASE_W).max(0.2);
    let fields = card_display(status, snap.good, snap.warn);
    let level = fields.level;
    let band_color = minimal_device_band_color(level, &status.colors, snap, pal);
    let (state_color, state_text, charging) = status_visual(status, pal);
    let name = if status.label.is_empty() {
        status.id.clone()
    } else {
        logic::display_label(&status.label)
    };
    let name_tip: SharedString = name.clone().into();
    let low = matches!(
        level.map(|value| logic::band_of(
            Some(f64::from(value)),
            f64::from(snap.good),
            f64::from(snap.warn)
        )),
        Some(logic::BatteryBand::Low)
    );
    let fill = level.map_or(0.0, |value| (value / 100.0).clamp(0.0, 1.0));
    let pct_text = level.map_or_else(
        || "--".to_owned(),
        |value| format!("{}", value.round() as i64),
    );

    let mut bat = div()
        .flex()
        .items_baseline()
        .gap(px(metrics.s(2.0 * scale)));
    if charging {
        bat = bat.child(
            div().flex_none().mr(px(metrics.s(2.0 * scale))).child(line_icon(
                LineIconName::Bolt,
                metrics.s(11.0 * scale),
                pal.good,
            )),
        );
    }
    bat = bat.child(num(
        pct_text,
        24.0 * scale,
        FontWeight::BOLD,
        if low { band_color } else { pal.ink },
        metrics,
    ));
    if level.is_some() {
        bat = bat.child(txt(
            "%",
            12.0 * scale,
            FontWeight::SEMIBOLD,
            pal.ink3,
            metrics,
        ));
    }

    div()
        .id(format!("min-card-{}", status.id))
        .flex_none()
        .w(px(metrics.s(card_w)))
        .h(px(metrics.s(card_h)))
        .p(px(metrics.s(14.0 * scale)))
        .rounded(px(metrics.s(12.0 * scale)))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.line)
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(metrics.s(12.0 * scale)))
                .child(
                    div().flex_none().child(device_icon(
                        device_icon_name(status),
                        metrics.s(36.0 * scale),
                        pal.ink2,
                    )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .justify_end()
                        .child(
                            txt(name, 15.0 * scale, FontWeight::SEMIBOLD, pal.ink, metrics)
                                .id(format!("min-card-name-{}", status.id))
                                .flex_shrink_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .truncate()
                                .tooltip(move |_, cx| {
                                    cx.new(|_| MinimalHintTip(name_tip.clone(), pal, metrics))
                                        .into()
                                }),
                        ),
                ),
        )
        .child(
            div()
                .flex_none()
                .mt_auto()
                .pt(px(metrics.s(8.0 * scale)))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(metrics.s(10.0 * scale)))
                .child(bat)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(metrics.s(5.0 * scale)))
                        .child(dot(state_color, 6.0 * scale, metrics))
                        .child(txt(
                            state_text,
                            12.0 * scale,
                            FontWeight::NORMAL,
                            pal.ink3,
                            metrics,
                        )),
                ),
        )
        .child({
            let bar_h = metrics.s(3.0 * scale).max(1.0);
            let bar_r = (bar_h * 0.5).min(metrics.s(2.0 * scale));
            div()
                .flex_none()
                .mt(px(metrics.s(7.0 * scale)))
                .w_full()
                .h(px(bar_h))
                .rounded(px(bar_r))
                .bg(pal.surface2)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(fill))
                        .rounded(px(bar_r))
                        .bg(band_color),
                )
        })
        .into_any_element()
}

fn persist_step_closure(
    state: Entity<AppState>,
    key: &'static str,
    cur: f32,
    step: f32,
    min: f32,
    max: f32,
    integer: bool,
) -> impl Fn(i32, &mut Window, &mut App) + 'static {
    move |dir, _, cx| {
        let next = vxe_ui::primitives::stepper_step(cur, min, max, step, dir);
        if (next - cur).abs() > f32::EPSILON {
            let value = if integer {
                serde_json::json!(next as i64)
            } else {
                serde_json::json!(next)
            };
            persist_store(&state, key, value, cx);
        }
    }
}

impl MainView {
    pub(super) fn style_fade_opacity(&mut self, style: &str, cx: &mut Context<Self>) -> f32 {
        if self.last_ui_style.as_deref() != Some(style) {
            let first = self.last_ui_style.is_none();
            self.last_ui_style = Some(style.to_owned());
            if !first {
                self.style_fade_started = Some(Instant::now());
                cx.spawn(async move |view, cx| loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    let cont = view
                        .update(cx, |view, cx| {
                            if let Some(start) = view.style_fade_started
                                && start.elapsed().as_millis() >= 180
                            {
                                view.style_fade_started = None;
                            }
                            cx.notify();
                            view.style_fade_started.is_some()
                        })
                        .unwrap_or(false);
                    if !cont {
                        break;
                    }
                })
                .detach();
            }
        }
        self.style_fade_started.map_or(1.0, |start| {
            let t = (start.elapsed().as_secs_f32() * 1000.0 / 180.0).clamp(0.0, 1.0);
            EASE_OUT.sample(t)
        })
    }

    pub(super) fn render_minimal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        snap: Snapshot,
    ) -> Div {
        sync_button_motion(true);
        let view = cx.entity();
        let state = self.state.clone();
        let mut metrics = Metrics::main(snap.ui_scale);
        // The main canvas renders at zoom 0.8; minimal design values follow the
        // 1x preview so scale them back up to the original focus-capsule sizes.
        metrics.zoom *= 1.25;
        let window_scale = window.scale_factor();
        if (self.observed_scale - window_scale).abs() > f32::EPSILON {
            self.observed_scale = window_scale;
            crate::state::send_global_action(AppAction::MainScaleChanged);
        }
        let viewport = window.viewport_size();
        let mut width = f32::from(viewport.width);
        let mut height = f32::from(viewport.height);
        if width <= 0.0 || height <= 0.0 {
            width = metrics.s(CANVAS_W);
            height = metrics.s(CANVAS_H);
        }
        // Before `ready` flips, a viewport other than the shell-placed size is
        // the transient creation viewport; user resizes arrive after reveal.
        let expected = self.expected_viewport.get();
        if !self.ready.get()
            && ((width - expected.0).abs() > 1.0 || (height - expected.1).abs() > 1.0)
        {
            return div().size_full();
        }
        if !self.ready.get() {
            let ready = self.ready.clone();
            window.on_next_frame(move |_, _| ready.set(true));
        }

        self.hotkey_rebind_error = state.read(cx).hotkey_rebind_error.clone();
        let min_theme = Theme::minimal(snap.theme);
        let min_style = ControlStyle::new(min_theme, metrics);
        for field in [
            &self.settings_fields.light_at,
            &self.settings_fields.dark_at,
            &self.settings_fields.alert_title,
            &self.settings_fields.alert_subtitle,
            &self.settings_fields.hotkey,
        ] {
            field.update(cx, |field, cx| field.set_style(min_style, cx));
        }
        let page = snap.page;
        if page == MainPage::Settings {
            let enabled = snap.hotkey_enabled;
            self.settings_fields
                .hotkey
                .update(cx, |field, cx| field.set_disabled(!enabled, cx));
        }
        let pal = pal(snap.theme);
        let update_phase = state.read(cx).update.phase.clone();
        let update_busy = update_phase.is_busy();
        self.anim_update_busy = update_busy;
        let about_request = self.state.read(cx).settings_about_request;
        if page == MainPage::Settings && about_request != self.settings_about_seen {
            self.settings_about_seen = about_request;
            self.settings_scroll.scroll_to_bottom();
        }
        let update_now = now_ms();
        let fade = self.style_fade_opacity("minimal", cx);
        let motion = window_motion::frame(self.state.read(cx), SurfaceId::Main);
        let refresh_started = state.read(cx).refresh_started;
        let spin_ms = refresh_started.map(|start| start.elapsed().as_secs_f32() * 1000.0);
        let reduce_motion = cx.reduce_motion();
        let spin_active = !reduce_motion && spin_ms.is_some_and(|ms| ms < 1330.0);
        let spin_deg = if reduce_motion {
            0.0
        } else {
            spin_ms
                .map(vxe_ui::motion::refresh_spin_rotation)
                .unwrap_or(0.0)
        };
        self.anim_page_orbs = false;
        self.anim_spin = spin_active;

        let is_settings = page == MainPage::Settings;
        let mut head_left = div()
            .flex()
            .items_center()
            .gap(px(metrics.s(13.0)))
            .min_w(px(0.0));
        if is_settings {
            let st_back = state.clone();
            head_left = head_left.child(
                div()
                    .id("min-back")
                    .flex_none()
                    .size(px(metrics.s(42.0)))
                    .rounded(px(metrics.s(11.0)))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.line)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface2))
                    .on_click(move |_, _, cx| {
                        let st = st_back.clone();
                        st.update(cx, |app, cx| {
                            if app.set_page(MainPage::Summary) {
                                cx.notify();
                            }
                        });
                    })
                    .child(
                        svg()
                            .data(BACK_SVG.as_bytes())
                            .size(px(metrics.s(20.0)))
                            .text_color(pal.ink),
                    ),
            );
            head_left = head_left.child(
                div()
                    .flex()
                    .flex_col()
                    .child(txt("设置", 25.0, FontWeight::BOLD, pal.ink, metrics))
                    .child(div().mt(px(metrics.s(4.0))).child(txt(
                        "刷新、电量区间与提醒",
                        12.5,
                        FontWeight::NORMAL,
                        pal.ink3,
                        metrics,
                    ))),
            );
        } else {
            let icon_px = metrics.s(34.0);
            // Pre-warm both theme variants so the first light/dark toggle does not
            // pay PNG decode time on the UI thread (especially visible in debug).
            let current_icon = assets::app_icon_at(snap.theme, false, icon_px, window_scale);
            let _ = assets::app_icon_at(
                if snap.theme.is_light() {
                    ThemeId::Dark
                } else {
                    ThemeId::Light
                },
                false,
                icon_px,
                window_scale,
            );
            if let Some(icon) = current_icon {
                head_left = head_left.child(
                    img(ImageSource::Render(icon))
                        .flex_none()
                        .w(px(icon_px))
                        .h(px(icon_px))
                        .object_fit(ObjectFit::Contain),
                );
            }
            let visible_count = statuses_for_display(&snap.statuses, &snap.display_summary).len();
            let mut title = div()
                .flex()
                .flex_col()
                .child(txt("总览", 25.0, FontWeight::BOLD, pal.ink, metrics));
            if width / metrics.zoom >= 600.0 {
                title = title.child(div().mt(px(metrics.s(4.0))).child(txt(
                    format!("{} · {} 台设备", date_line_today(), visible_count),
                    12.5,
                    FontWeight::NORMAL,
                    pal.ink3,
                    metrics,
                )));
            }
            head_left = head_left.child(title);
        }

        let mut actions = div().flex().items_center().gap(px(metrics.s(4.0)));
        if !is_settings {
            if let Some(version) = update_phase
                .pending_release()
                .map(|release| release.version.clone())
            {
                // 窄窗口省略版本号，避免与左侧标题/「添加设备」按钮重叠。
                let compact_update = width / metrics.zoom < 680.0;
                actions = actions.child(update_hint_button(
                    pal,
                    metrics,
                    &state,
                    &version,
                    compact_update,
                ));
            }
            actions = actions.child(Triggers::wrap(
                "header-add",
                primary_button(
                    "min-add".to_owned(),
                    "添加设备",
                    Some(LineIconName::Plus),
                    pal,
                    metrics,
                    |_, _, cx| Triggers::open(cx, "header-add"),
                ),
            ));
            actions = actions.child(
                div()
                    .flex_none()
                    .w(px(metrics.s(1.0)))
                    .h(px(metrics.s(18.0)))
                    .mx(px(metrics.s(5.0)))
                    .bg(pal.line),
            );
            let st_settings = state.clone();
            actions = actions.child(icon_button(
                "min-settings".to_owned(),
                LineIconName::Sliders,
                34.0,
                18.0,
                pal,
                metrics,
                move |_, _, cx| {
                    let st = st_settings.clone();
                    st.update(cx, |app, cx| {
                        if app.set_page(MainPage::Settings) {
                            cx.notify();
                        }
                    });
                },
            ));
        }
        let st_theme = state.clone();
        actions = actions.child(icon_button(
            "min-theme".to_owned(),
            if snap.theme.is_light() {
                LineIconName::Moon
            } else {
                LineIconName::Sun
            },
            34.0,
            18.0,
            pal,
            metrics,
            move |_, _, cx| {
                let st = st_theme.clone();
                st.update(cx, |app, cx| {
                    app.toggle_theme_deferred(cx);
                    cx.notify();
                });
            },
        ));
        let v_refresh = view.clone();
        let refresh_color = if spin_active { pal.accent } else { pal.ink2 };
        actions = actions.child(
            div()
                .id("min-refresh")
                .flex_none()
                .size(px(metrics.s(34.0)))
                .rounded(px(metrics.s(9.0)))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.hover))
                .on_click(move |_, _, cx| {
                    let v = v_refresh.clone();
                    v.update(cx, |view, cx| view.refresh(cx));
                })
                .child(caption_refresh_icon(
                    metrics.s(17.0),
                    metrics.s(1.8),
                    refresh_color,
                    spin_deg,
                )),
        );
        actions = actions.child(icon_button(
            "min-min".to_owned(),
            LineIconName::Minus,
            34.0,
            18.0,
            pal,
            metrics,
            |_, window, _| {
                window.minimize_window();
            },
        ));
        actions = actions.child(icon_button(
            "min-close".to_owned(),
            LineIconName::Close,
            34.0,
            18.0,
            pal,
            metrics,
            |_, _, _| crate::state::send_global_action(AppAction::Hide(SurfaceId::Main)),
        ));

        let header = div()
            .flex_none()
            .h(px(metrics.s(76.0)))
            .px(px(metrics.s(MINIMAL_PAGE_PAD_X)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(metrics.s(16.0)))
            .on_mouse_down(gpui::MouseButton::Left, crate::shell::drag_caption)
            .child(head_left)
            .child(actions);

        let content = if is_settings {
            self.minimal_settings_page(
                &snap,
                pal,
                metrics,
                &state,
                &view,
                &update_phase,
                update_now,
            )
        } else {
            self.minimal_summary_page(&snap, pal, metrics, width, height)
        };

        let root = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded(px(metrics.s(16.0)))
            .bg(pal.bg)
            .font_family(FONT_BODY)
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .opacity(fade)
                    .child(header)
                    .child(content),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(metrics.s(16.0)))
                    .border_1()
                    .border_color(pal.line),
            );

        // Drive the refresh spin from the compositor's frame clock instead of a
        // 16 ms timer, matching the glass styles' smooth cadence.
        if self.anim_spin || update_busy {
            window.request_animation_frame();
        }
        window_motion::wrap(root, &motion, metrics)
    }

    fn minimal_summary_page(
        &self,
        snap: &Snapshot,
        pal: Pal,
        metrics: Metrics,
        width: f32,
        height: f32,
    ) -> AnyElement {
        let visible = statuses_for_display(&snap.statuses, &snap.display_summary);
        let (card_w, card_h) = minimal_card_size(width, height, visible.len(), metrics);
        let figures = summary_figures_for(&visible);
        let total = visible.len();
        let avg_level = figures.avg_level();
        let avg_color = band_level_color(avg_level, snap, pal);
        let avg_fill = avg_level.map_or(0.0, |value| (value / 100.0).clamp(0.0, 1.0));
        let min_text = figures.min_text();
        let min_has_percent = min_text.ends_with('%');
        let min_number = min_text.trim_end_matches('%').to_owned();
        let min_is_low = figures
            .min
            .map(|value| {
                matches!(
                    logic::band_of(
                        Some(value),
                        f64::from(snap.good),
                        f64::from(snap.warn)
                    ),
                    logic::BatteryBand::Low
                )
            })
            .unwrap_or(false);

        let overview = div()
            .flex()
            .items_end()
            .gap(px(metrics.s(24.0)))
            .pt(px(metrics.s(10.0)))
            .pb(px(metrics.s(20.0)))
            .border_b_1()
            .border_color(pal.line)
            .child(
                div()
                    .flex_none()
                    .min_w(px(metrics.s(236.0)))
                    .flex()
                    .flex_col()
                    .child(txt("平均电量", 12.0, FontWeight::NORMAL, pal.ink3, metrics))
                    .child(
                        div()
                            .mt(px(metrics.s(7.0)))
                            .flex()
                            .items_baseline()
                            .child(num(
                                figures.avg_text(),
                                46.0,
                                FontWeight::BOLD,
                                pal.ink,
                                metrics,
                            ))
                            .child(txt("%", 19.0, FontWeight::SEMIBOLD, pal.ink3, metrics)),
                    )
                    .child(
                        div()
                            .mt(px(metrics.s(14.0)))
                            .w(px(metrics.s(220.0)))
                            .h(px(metrics.s(4.0)))
                            .rounded(px(metrics.s(2.0)))
                            .bg(pal.surface2)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(avg_fill))
                                    .rounded(px(metrics.s(2.0)))
                                    .bg(avg_color),
                            ),
                    ),
            )
            .child(
                div()
                    .ml_auto()
                    .pb(px(metrics.s(6.0)))
                    .flex()
                    .items_end()
                    .gap(px(metrics.s(46.0)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(txt("在线设备", 12.0, FontWeight::NORMAL, pal.ink3, metrics))
                            .child(
                                div()
                                    .mt(px(metrics.s(6.0)))
                                    .flex()
                                    .items_baseline()
                                    .child(num(
                                        format!("{}", figures.online),
                                        20.0,
                                        FontWeight::SEMIBOLD,
                                        pal.ink,
                                        metrics,
                                    ))
                                    .child(txt(
                                        format!("/ {} 台", total),
                                        12.5,
                                        FontWeight::NORMAL,
                                        pal.ink3,
                                        metrics,
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(txt("最低电量", 12.0, FontWeight::NORMAL, pal.ink3, metrics))
                            .child(
                                div()
                                    .mt(px(metrics.s(6.0)))
                                    .flex()
                                    .items_baseline()
                                    .child(num(
                                        min_number,
                                        20.0,
                                        FontWeight::SEMIBOLD,
                                        if min_is_low { pal.low } else { pal.ink },
                                        metrics,
                                    ))
                                    .when(min_has_percent, |el| {
                                        el.child(txt(
                                            "%",
                                            12.5,
                                            FontWeight::NORMAL,
                                            if min_is_low { pal.low } else { pal.ink3 },
                                            metrics,
                                        ))
                                    }),
                            ),
                    ),
            );

        let mut grid = div().flex().flex_col().gap(px(metrics.s(12.0)));
        if visible.is_empty() {
            grid = grid.child(
                div()
                    .w_full()
                    .py(px(metrics.s(36.0)))
                    .flex()
                    .justify_center()
                    .child(txt(
                        "还没有添加设备",
                        13.0,
                        FontWeight::NORMAL,
                        pal.ink3,
                        metrics,
                    )),
            );
        } else {
            let cols = MINIMAL_CARD_COLS;
            for chunk in visible.chunks(cols) {
                let mut line = div()
                    .flex()
                    .items_start()
                    .justify_center()
                    .gap(px(metrics.s(MINIMAL_CARD_GAP)));
                for status in chunk {
                    line = line.child(minimal_device_card(
                        status, snap, pal, metrics, card_w, card_h,
                    ));
                }
                for _ in chunk.len()..cols {
                    line = line.child(div().flex_none().w(px(metrics.s(card_w))));
                }
                grid = grid.child(line);
            }
        }

        let footer = div()
            .mt_auto()
            .pt(px(metrics.s(13.0)))
            .border_t_1()
            .border_color(pal.line)
            .flex()
            .items_center()
            .justify_between()
            .child(txt(
                if snap.refreshing {
                    "正在刷新…".to_owned()
                } else {
                    format!(
                        "上次刷新 {} · 自动刷新 {} 秒",
                        snap.last_refresh.as_deref().unwrap_or("--:--:--"),
                        snap.refresh_seconds
                    )
                },
                12.0,
                FontWeight::NORMAL,
                if snap.refreshing { pal.accent } else { pal.ink3 },
                metrics,
            ))
            .child(txt(
                "数据来源：USB HID · 仅在本机处理",
                12.0,
                FontWeight::NORMAL,
                pal.ink3,
                metrics,
            ));

        div()
            .id("min-summary-scroll")
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .px(px(metrics.s(MINIMAL_PAGE_PAD_X)))
            .pt(px(metrics.s(6.0)))
            .pb(px(metrics.s(22.0)))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(overview)
            .child(
                div()
                    .flex_none()
                    .mt(px(metrics.s(20.0)))
                    .mb(px(metrics.s(12.0)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(txt("设备", 14.0, FontWeight::SEMIBOLD, pal.ink, metrics))
                    .child(txt(
                        format!("{} 台", total),
                        12.0,
                        FontWeight::NORMAL,
                        pal.ink3,
                        metrics,
                    )),
            )
            .child(grid)
            .child(footer)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn minimal_settings_page(
        &self,
        snap: &Snapshot,
        pal: Pal,
        metrics: Metrics,
        state: &Entity<AppState>,
        view: &Entity<MainView>,
        update: &crate::services::update::UpdatePhase,
        now: f64,
    ) -> AnyElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        let fold_display = self.fold_display;
        let fold_scale = self.fold_scale;
        let fold_popup_alert = self.fold_popup_alert;
        let fold_tray_alert = self.fold_tray_alert;

        // ---- 外观与尺寸 ---------------------------------------------------
        rows.push(sec_label_first("外观与尺寸", pal, metrics));
        {
            let st = state.clone();
            rows.push(row(
                "min-style-row",
                "界面风格",
                Some("焦点画廊仅改变总览页，设备页保留原有风格".to_owned()),
                seg_control(
                    "min-style",
                    &[
                        ("minimal", "极简"),
                        ("photo", "实物卡片"),
                        ("gallery", "焦点画廊"),
                    ],
                    &snap.ui_style,
                    pal,
                    metrics,
                    move |id, _, cx| {
                        let id = id.to_owned();
                        let st = st.clone();
                        persist_store(&st, "ui_style", serde_json::json!(id), cx);
                        persist_store(
                            &st,
                            "summary_gallery",
                            serde_json::json!(id == "gallery"),
                            cx,
                        );
                        if id == "minimal" {
                            st.update(cx, |app, cx| {
                                if app.page == MainPage::Devices {
                                    app.page = MainPage::Summary;
                                }
                                cx.notify();
                            });
                        }
                    },
                ),
                pal,
                metrics,
            ));
        }
        {
            let st = state.clone();
            rows.push(row(
                "min-theme-mode-row",
                "颜色模式",
                None,
                seg_control(
                    "min-theme-mode",
                    &[
                        ("manual", "手动"),
                        ("system", "跟随系统"),
                        ("schedule", "定时"),
                    ],
                    &snap.theme_mode,
                    pal,
                    metrics,
                    move |id, _, cx| {
                        persist_store(&st, "theme_mode", serde_json::json!(id), cx);
                    },
                ),
                pal,
                metrics,
            ));
        }
        if snap.theme_mode == "schedule" {
            rows.push(row(
                "min-light-at-row",
                "浅色时段开始",
                Some("每天此时刻起切换到浅色".to_owned()),
                div()
                    .w(px(metrics.s(120.0)))
                    .child(self.settings_fields.light_at.clone())
                    .into_any_element(),
                pal,
                metrics,
            ));
            rows.push(row(
                "min-dark-at-row",
                "深色时段开始",
                Some("每天此时刻起切换到深色".to_owned()),
                div()
                    .w(px(metrics.s(120.0)))
                    .child(self.settings_fields.dark_at.clone())
                    .into_any_element(),
                pal,
                metrics,
            ));
        }

        // 显示设备 fold
        let fold_display_toggle = {
            let view = view.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let view = view.clone();
                view.update(cx, |view, cx| {
                    view.fold_display = !view.fold_display;
                    cx.notify();
                });
            }
        };
        rows.push(fold_header(
            "min-fold-display",
            "显示设备",
            fold_display,
            pal,
            metrics,
            fold_display_toggle,
        ));
        if fold_display {
            let mut sub: Vec<AnyElement> = Vec::new();
            for (title, key, value, hint) in [
                (
                    "总览显示设备",
                    "display_summary",
                    snap.display_summary.as_str(),
                    "显示全部：含未连接设备；显示已连接：只列接在本机上的",
                ),
                (
                    "设备页显示设备",
                    "display_devices",
                    snap.display_devices.as_str(),
                    "显示全部：含未连接设备；显示已连接：只列接在本机上的",
                ),
            ] {
                let st = state.clone();
                sub.push(row(
                    format!("min-row-{key}"),
                    title,
                    Some(hint.to_owned()),
                    seg_control(
                        &format!("min-{key}"),
                        &[("all", "显示全部"), ("connected", "显示已连接")],
                        value,
                        pal,
                        metrics,
                        move |id, _, cx| {
                            persist_store(&st, key, serde_json::json!(id), cx);
                        },
                    ),
                    pal,
                    metrics,
                ));
            }
            rows.push(fold_body(sub, 34.0, metrics));
        }

        // 页面缩放 fold
        let fold_scale_toggle = {
            let view = view.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let view = view.clone();
                view.update(cx, |view, cx| {
                    view.fold_scale = !view.fold_scale;
                    cx.notify();
                });
            }
        };
        rows.push(fold_header(
            "min-fold-scale",
            "页面缩放",
            fold_scale,
            pal,
            metrics,
            fold_scale_toggle,
        ));
        if fold_scale {
            let mut sub: Vec<AnyElement> = Vec::new();
            // A user-dragged main window size replaces the scale-driven size:
            // the stepper is disabled and the save slot shows reset instead.
            let custom_main = snap.custom_main_size;
            let pending = if custom_main {
                snap.ui_scale_saved
            } else {
                self.pending_ui_scale.unwrap_or(snap.ui_scale_saved)
            };
            let dirty = !custom_main
                && self
                    .pending_ui_scale
                    .is_some_and(|value| (value - snap.ui_scale_saved).abs() > 0.0001);
            let v_step = view.clone();
            let mut ctrl = div()
                .flex()
                .items_center()
                .gap(px(metrics.s(8.0)));
            if custom_main {
                let v_reset = view.clone();
                ctrl = ctrl.child(primary_button(
                    "min-ui-scale-reset".to_owned(),
                    "重置",
                    Some(LineIconName::Refresh),
                    pal,
                    metrics,
                    move |_, _, cx| {
                        let v = v_reset.clone();
                        v.update(cx, |view, cx| view.reset_main_window_size(cx));
                    },
                ));
            } else if dirty {
                let v_save = view.clone();
                ctrl = ctrl.child(primary_button(
                    "min-ui-scale-save".to_owned(),
                    "保存",
                    Some(LineIconName::Check),
                    pal,
                    metrics,
                    move |_, _, cx| {
                        let v = v_save.clone();
                        v.update(cx, |view, cx| view.save_pending_scale(cx));
                    },
                ));
            }
            ctrl = ctrl.child(stepper_control_state(
                "min-ui-scale",
                format!("{pending:.2}×"),
                false,
                custom_main,
                pal,
                metrics,
                move |dir, _, cx| {
                    let next = ((pending + dir as f32 * 0.05) * 100.0).round() / 100.0;
                    let next = next.clamp(0.5, 2.0);
                    let v = v_step.clone();
                    v.update(cx, |view, cx| {
                        view.pending_ui_scale = Some(next);
                        cx.notify();
                    });
                },
            ));
            sub.push(row(
                "min-ui-scale-row",
                "主面板缩放",
                Some(if custom_main {
                    "已按拖动后的窗口尺寸显示；重置后回到此处倍率对应的大小".to_owned()
                } else {
                    "1× 为 832 × 576；总览 / 设备 / 设置共用，点「保存」生效".to_owned()
                }),
                ctrl.into_any_element(),
                pal,
                metrics,
            ));
            for (title, key, value, hint, surface) in [
                (
                    "预览卡片缩放",
                    "popup_scale",
                    snap.popup_scale,
                    "托盘左键弹出的电量卡片大小，点「预览」查看",
                    SurfaceId::Popup,
                ),
                (
                    "悬停卡片缩放",
                    "tip_scale",
                    snap.tip_scale,
                    "托盘图标悬停显示的卡片大小，点「预览」查看",
                    SurfaceId::Tooltip,
                ),
            ] {
                let st = state.clone();
                let active = snap.scale_preview == Some(surface);
                let mut ctrl = div()
                    .flex()
                    .items_center()
                    .gap(px(metrics.s(8.0)))
                    .child(ghost_button(
                        format!("min-{key}-preview"),
                        if active { "收起" } else { "预览" },
                        false,
                        pal,
                        metrics,
                        move |_, _, _| {
                            crate::state::send_global_action(if active {
                                AppAction::ScalePreviewHide(surface)
                            } else {
                                AppAction::ScalePreviewShow(surface)
                            });
                        },
                    ));
                ctrl = ctrl.child(stepper_control(
                    &format!("min-{key}"),
                    format!("{value:.2}×"),
                    false,
                    pal,
                    metrics,
                    persist_step_closure(st.clone(), key, value, 0.05, 0.5, 2.0, false),
                ));
                sub.push(row(
                    format!("min-row-{key}"),
                    title,
                    Some(hint.to_owned()),
                    ctrl.into_any_element(),
                    pal,
                    metrics,
                ));
            }
            rows.push(fold_body(sub, 34.0, metrics));
        }
        // ---- 刷新 ---------------------------------------------------------
        rows.push(sec_label("刷新", pal, metrics));
        {
            let st = state.clone();
            rows.push(row(
                "min-refresh-row",
                "电量刷新间隔",
                Some("越短越及时，也更费电".to_owned()),
                stepper_control(
                    "min-refresh",
                    format!("{} 秒", snap.refresh_seconds),
                    false,
                    pal,
                    metrics,
                    persist_step_closure(
                        st,
                        "refresh_seconds",
                        snap.refresh_seconds as f32,
                        15.0,
                        15.0,
                        600.0,
                        true,
                    ),
                ),
                pal,
                metrics,
            ));
        }
        {
            let st = state.clone();
            rows.push(row(
                "min-hover-delay-row",
                "悬停提示延迟",
                Some("鼠标停在托盘图标上多久弹出".to_owned()),
                stepper_control(
                    "min-hover-delay",
                    format!("{:.1} 秒", snap.hover_delay),
                    false,
                    pal,
                    metrics,
                    persist_step_closure(
                        st,
                        "hover_delay",
                        snap.hover_delay as f32,
                        0.1,
                        0.0,
                        2.0,
                        false,
                    ),
                ),
                pal,
                metrics,
            ));
        }

        // ---- 电量区间 -----------------------------------------------------
        rows.push(sec_label("电量区间", pal, metrics));
        {
            let st = state.clone();
            rows.push(row(
                "min-good-row",
                "电量充足",
                Some("高于此值算电量充足".to_owned()),
                stepper_control(
                    "min-good",
                    format!("{}%", snap.good),
                    false,
                    pal,
                    metrics,
                    persist_step_closure(
                        st,
                        "good_level",
                        snap.good as f32,
                        5.0,
                        (snap.warn + 5) as f32,
                        100.0,
                        true,
                    ),
                ),
                pal,
                metrics,
            ));
        }
        rows.push(row(
            "min-mid-row",
            "正常使用",
            Some("介于两值之间算正常使用".to_owned()),
            num(
                format!("{}% – {}%", snap.warn, snap.good),
                13.0,
                FontWeight::SEMIBOLD,
                pal.ink2,
                metrics,
            )
            .into_any_element(),
            pal,
            metrics,
        ));
        {
            let st = state.clone();
            rows.push(row(
                "min-warn-row",
                "电量不足",
                Some("低于此值算电量不足".to_owned()),
                stepper_control(
                    "min-warn",
                    format!("{}%", snap.warn),
                    false,
                    pal,
                    metrics,
                    persist_step_closure(
                        st,
                        "warn_level",
                        snap.warn as f32,
                        5.0,
                        0.0,
                        (snap.good - 5).max(0) as f32,
                        true,
                    ),
                ),
                pal,
                metrics,
            ));
        }

        // ---- 低电量提醒 ---------------------------------------------------
        rows.push(sec_label("低电量提醒", pal, metrics));
        {
            let st = state.clone();
            rows.push(row(
                "min-notify-low-row",
                "低电量通知",
                Some("低于设定数值时按提醒方式通知；持续低电量按通知时间重复提醒".to_owned()),
                toggle_control(
                    "min-notify-low",
                    snap.notify_low,
                    pal,
                    metrics,
                    move |checked, _, cx| {
                        persist_store(&st, "notify_low", serde_json::json!(checked), cx);
                    },
                ),
                pal,
                metrics,
            ));
        }
        {
            let st = state.clone();
            rows.push(row(
                "min-notify-level-row",
                "通知阈值",
                Some("电量等于或低于此值算低电量并触发提醒".to_owned()),
                stepper_control(
                    "min-notify-level",
                    format!("{}%", snap.notify_level),
                    false,
                    pal,
                    metrics,
                    persist_step_closure(
                        st,
                        "notify_level",
                        snap.notify_level as f32,
                        5.0,
                        5.0,
                        50.0,
                        true,
                    ),
                ),
                pal,
                metrics,
            ));
        }
        {
            let st = state.clone();
            let label = if snap.notify_interval == 0 {
                "仅一次".to_owned()
            } else {
                format!("{} 分钟", snap.notify_interval)
            };
            rows.push(row(
                "min-notify-interval-row",
                "通知时间",
                Some("持续低电量时，每隔多久再提醒一次；0 = 仅提醒一次".to_owned()),
                stepper_control(
                    "min-notify-interval",
                    label,
                    false,
                    pal,
                    metrics,
                    persist_step_closure(
                        st,
                        "notify_interval_minutes",
                        snap.notify_interval as f32,
                        5.0,
                        0.0,
                        120.0,
                        true,
                    ),
                ),
                pal,
                metrics,
            ));
        }
        let tray_hidden = snap.tray_taskbar_mode == "taskbar";
        let effective_alert =
            vxe_core::taskbar::effective_alert_mode(&snap.alert_mode, &snap.tray_taskbar_mode);
        let disabled_alert_modes: &[&str] = if tray_hidden { &["tray", "both"] } else { &[] };
        {
            let st = state.clone();
            rows.push(row(
                "min-alert-mode-row",
                "提醒方式",
                Some("弹窗提醒 / 托盘图标提醒，或两者同时提醒".to_owned()),
                seg_control_state(
                    "min-alert-mode",
                    &[
                        ("popup", "弹窗提醒"),
                        ("tray", "托盘闪烁"),
                        ("both", "两者同时"),
                    ],
                    effective_alert,
                    disabled_alert_modes,
                    "托盘图标隐藏时不可用",
                    pal,
                    metrics,
                    move |id, _, cx| {
                        if tray_hidden {
                            return;
                        }
                        persist_store(&st, "alert_mode", serde_json::json!(id), cx);
                    },
                ),
                pal,
                metrics,
            ));
        }

        // ---- 托盘-任务栏 ---------------------------------------------------
        {
            let st = state.clone();
            rows.push(row(
                "min-tray-taskbar-row",
                "托盘-任务栏",
                Some("开启托盘样式、任务栏样式，或两者同时".to_owned()),
                seg_control(
                    "min-tray-taskbar",
                    &[("tray", "托盘"), ("taskbar", "任务栏"), ("both", "两者同时")],
                    &snap.tray_taskbar_mode,
                    pal,
                    metrics,
                    move |id, _, cx| {
                        persist_store(&st, "tray_taskbar_mode", serde_json::json!(id), cx);
                    },
                ),
                pal,
                metrics,
            ));
        }
        if snap.tray_taskbar_mode != "taskbar" {
            {
                let st = state.clone();
                rows.push(row(
                    "min-tray-level-row",
                    "托盘图标取值方式",
                    Some("托盘图标显示哪一路电量".to_owned()),
                    seg_control(
                        "min-tray-level",
                        &[
                            ("average", "设备平均值"),
                            ("device", "自选设备"),
                            ("min", "最低电量"),
                        ],
                        &snap.tray_level_mode,
                        pal,
                        metrics,
                        move |id, _, cx| {
                            let id = id.to_owned();
                            st.update(cx, |app, cx| {
                                if let Err(error) =
                                    app.store.set("tray_level_mode", serde_json::json!(id.clone()))
                                {
                                    eprintln!("[settings] tray_level_mode: {error}");
                                }
                                if id == "device"
                                    && app.store.tray_level_device().is_empty()
                                    && let Some(first) = app
                                        .devices
                                        .first()
                                        .and_then(|device| device.get("id"))
                                        .and_then(|value| value.as_str())
                                    && let Err(error) = app
                                        .store
                                        .set("tray_level_device", serde_json::json!(first))
                                {
                                    eprintln!("[settings] tray_level_device: {error}");
                                }
                                cx.notify();
                            });
                        },
                    ),
                    pal,
                    metrics,
                ));
            }
            if snap.tray_level_mode == "device" {
                let mut pick = div().flex().items_center().gap(px(metrics.s(6.0)));
                if snap.device_options.is_empty() {
                    pick = pick.child(txt(
                        "尚未选择",
                        12.5,
                        FontWeight::NORMAL,
                        pal.ink2,
                        metrics,
                    ));
                } else {
                    for (id, label) in &snap.device_options {
                        let active = *id == snap.tray_level_device;
                        let st = state.clone();
                        let id_owned = id.clone();
                        pick = pick.child(
                            div()
                                .id(format!("min-tray-device-{id}"))
                                .flex_none()
                                .h(px(metrics.s(28.0)))
                                .px(px(metrics.s(10.0)))
                                .rounded(px(metrics.s(7.0)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(active, |el| el.bg(pal.accent_soft))
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover))
                                .on_click(move |_, _, cx| {
                                    persist_store(
                                        &st,
                                        "tray_level_device",
                                        serde_json::json!(id_owned.clone()),
                                        cx,
                                    );
                                })
                                .child(txt(
                                    label.clone(),
                                    12.5,
                                    if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    },
                                    if active { pal.accent } else { pal.ink2 },
                                    metrics,
                                )),
                        );
                    }
                }
                rows.push(row(
                    "min-tray-device-row",
                    "自选设备",
                    Some("选择用于托盘显示电量的设备".to_owned()),
                    pick.into_any_element(),
                    pal,
                    metrics,
                ));
            }
            {
                let st = state.clone();
                rows.push(row(
                    "min-tray-style-row",
                    "托盘图标样式",
                    Some("托盘图标外观：闪电 / 圆环 / 电池".to_owned()),
                    seg_control(
                        "min-tray-style",
                        &[("bolt", "闪电"), ("ring", "圆环"), ("battery", "电池")],
                        &snap.tray_icon_style,
                        pal,
                        metrics,
                        move |id, _, cx| {
                            persist_store(&st, "tray_icon_style", serde_json::json!(id), cx);
                        },
                    ),
                    pal,
                    metrics,
                ));
            }
        }
        if snap.tray_taskbar_mode != "tray" {
            {
                let st = state.clone();
                rows.push(row(
                    "min-taskbar-style-row",
                    "任务栏外观",
                    Some("任务栏电量外观：数值 / 填充 / 环形".to_owned()),
                    seg_control(
                        "min-taskbar-style",
                        &[("value", "数值"), ("fill", "填充"), ("ring", "环形")],
                        &snap.taskbar_style,
                        pal,
                        metrics,
                        move |id, _, cx| {
                            persist_store(&st, "taskbar_style", serde_json::json!(id), cx);
                        },
                    ),
                    pal,
                    metrics,
                ));
            }
            {
                let st = state.clone();
                rows.push(row(
                    "min-taskbar-color-row",
                    "任务栏颜色",
                    Some("任务栏电量配色：彩色 / 纯白 / 纯黑".to_owned()),
                    seg_control(
                        "min-taskbar-color",
                        &[("color", "彩色"), ("white", "纯白"), ("black", "纯黑")],
                        &snap.taskbar_color,
                        pal,
                        metrics,
                        move |id, _, cx| {
                            persist_store(&st, "taskbar_color", serde_json::json!(id), cx);
                        },
                    ),
                    pal,
                    metrics,
                ));
            }
            {
                let st = state.clone();
                let first_online = online_device_options(&snap.statuses)
                    .first()
                    .map(|(id, _)| id.clone());
                rows.push(row(
                    "min-taskbar-device-row",
                    "显示设备",
                    Some("全部设备按电量从低到高；自选可排序".to_owned()),
                    seg_control(
                        "min-taskbar-device",
                        &[("all", "全部设备"), ("selected", "自选设备")],
                        &snap.taskbar_device_mode,
                        pal,
                        metrics,
                        move |id, _, cx| {
                            let id = id.to_owned();
                            let first = first_online.clone();
                            st.update(cx, |app, cx| {
                                if let Err(error) = app.store.set(
                                    "taskbar_device_mode",
                                    serde_json::json!(id),
                                ) {
                                    eprintln!("[settings] taskbar_device_mode: {error}");
                                }
                                if id == "selected"
                                    && app.store.taskbar_selected().is_empty()
                                    && let Some(first) = first
                                    && let Err(error) = app.store.set(
                                        "taskbar_selected",
                                        serde_json::json!([first]),
                                    )
                                {
                                    eprintln!("[settings] taskbar_selected: {error}");
                                }
                                cx.notify();
                            });
                        },
                    ),
                    pal,
                    metrics,
                ));
            }
            if snap.taskbar_device_mode == "selected" {
                rows.push(minimal_taskbar_pills(
                    snap,
                    state,
                    view,
                    pal,
                    metrics,
                    self.taskbar_drag_source.as_deref(),
                    self.taskbar_drag_target
                        .as_ref()
                        .map(|(id, after)| (id.as_str(), *after)),
                ));
            }
        }

        let fold_popup_disabled = effective_alert == "tray";
        let fold_tray_disabled = effective_alert == "popup";
        let fold_popup_toggle = {
            let view = view.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let view = view.clone();
                view.update(cx, |view, cx| {
                    view.fold_popup_alert = !view.fold_popup_alert;
                    cx.notify();
                });
            }
        };
        rows.push(fold_header_state(
            "min-fold-popup-alert",
            "弹窗提醒",
            fold_popup_alert,
            fold_popup_disabled,
            pal,
            metrics,
            fold_popup_toggle,
        ));
        if fold_popup_alert && !fold_popup_disabled {
            let mut sub: Vec<AnyElement> = Vec::new();
            {
                let st = state.clone();
                sub.push(row(
                    "min-alert-scale-row",
                    "提醒弹窗缩放",
                    Some("只影响低电量弹窗的大小，鼠标停在这行即时预览".to_owned()),
                    stepper_control(
                        "min-alert-scale",
                        format!("{:.2}×", snap.alert_scale),
                        false,
                        pal,
                        metrics,
                        persist_step_closure(
                            st,
                            "alert_scale",
                            snap.alert_scale,
                            0.05,
                            0.5,
                            2.0,
                            false,
                        ),
                    ),
                    pal,
                    metrics,
                ));
            }
            {
                let st = state.clone();
                sub.push(row(
                    "min-alert-sound-row",
                    "启用提示音",
                    Some("内置提示音随软件打包；sound 文件夹里的同名 wav 优先".to_owned()),
                    toggle_control(
                        "min-alert-sound",
                        snap.alert_sound,
                        pal,
                        metrics,
                        move |checked, _, cx| {
                            persist_store(&st, "alert_sound", serde_json::json!(checked), cx);
                        },
                    ),
                    pal,
                    metrics,
                ));
            }
            {
                let sound_names = self.sound_names.clone();
                let index = sound_names
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(&snap.alert_sound_file))
                    .unwrap_or(0);
                let label = sound_names
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| "系统提示音".to_owned());
                let st = state.clone();
                let count = sound_names.len();
                sub.push(row(
                    "min-alert-sound-file-row",
                    "提示音文件",
                    Some("内置 3 个提示音；放同名 wav 到 sound 文件夹可自定义覆盖".to_owned()),
                    stepper_control(
                        "min-alert-sound-file",
                        label,
                        true,
                        pal,
                        metrics,
                        move |dir, _, cx| {
                            if count == 0 {
                                return;
                            }
                            let next =
                                ((index as i32 + dir) % count as i32 + count as i32) % count as i32;
                            let name = sound_names[next as usize].clone();
                            persist_store(
                                &st,
                                "alert_sound_file",
                                serde_json::json!(name.clone()),
                                cx,
                            );
                            crate::state::send_global_action(AppAction::PreviewSound(name));
                        },
                    ),
                    pal,
                    metrics,
                ));
            }
            sub.push(row(
                "min-alert-title-row",
                "弹窗标题",
                Some("留空用默认；支持 {device} / {battery}".to_owned()),
                div()
                    .w(px(metrics.s(240.0)))
                    .child(self.settings_fields.alert_title.clone())
                    .into_any_element(),
                pal,
                metrics,
            ));
            sub.push(row(
                "min-alert-subtitle-row",
                "弹窗副标题",
                Some("留空用默认模板".to_owned()),
                div()
                    .w(px(metrics.s(300.0)))
                    .child(self.settings_fields.alert_subtitle.clone())
                    .into_any_element(),
                pal,
                metrics,
            ));
            sub.push(row(
                "min-alert-test-row",
                "测试弹窗",
                Some("立即弹一次示例，不改变电量状态".to_owned()),
                ghost_button(
                    "min-test-alert".to_owned(),
                    "测试",
                    false,
                    pal,
                    metrics,
                    |_, _, _| crate::state::send_global_action(AppAction::TestAlert),
                ),
                pal,
                metrics,
            ));
            {
                let mut pos = div().flex().items_center().gap(px(metrics.s(8.0)));
                pos = pos.child(txt(
                    if snap.alert_pos.is_some() {
                        "已自定义"
                    } else {
                        "底部居中"
                    },
                    12.5,
                    FontWeight::NORMAL,
                    pal.ink2,
                    metrics,
                ));
                pos = pos.child(ghost_button(
                    "min-alert-pos-locate".to_owned(),
                    "定位",
                    false,
                    pal,
                    metrics,
                    |_, _, _| crate::state::send_global_action(AppAction::AlertPositionStart),
                ));
                pos = pos.child(ghost_button(
                    "min-alert-pos-center".to_owned(),
                    "居中",
                    false,
                    pal,
                    metrics,
                    |_, _, _| crate::state::send_global_action(AppAction::ClearAlertPos),
                ));
                sub.push(row(
                    "min-alert-pos-row",
                    "弹窗位置",
                    Some("定位：方向键调整 · Enter 保存 · Esc 取消；居中恢复默认".to_owned()),
                    pos.into_any_element(),
                    pal,
                    metrics,
                ));
            }
            rows.push(fold_body(sub, 32.0, metrics));
        }

        let fold_tray_toggle = {
            let view = view.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let view = view.clone();
                view.update(cx, |view, cx| {
                    view.fold_tray_alert = !view.fold_tray_alert;
                    cx.notify();
                });
            }
        };
        rows.push(fold_header_state(
            "min-fold-tray-alert",
            "托盘图标提醒",
            fold_tray_alert,
            fold_tray_disabled,
            pal,
            metrics,
            fold_tray_toggle,
        ));
        if fold_tray_alert && !fold_tray_disabled {
            let mut sub: Vec<AnyElement> = Vec::new();
            {
                let st = state.clone();
                sub.push(row(
                    "min-tray-blink-row",
                    "闪烁时长",
                    Some("低电量时托盘图标变红并闪烁的持续时间".to_owned()),
                    stepper_control(
                        "min-tray-blink",
                        format!("{} 秒", snap.tray_blink_seconds),
                        false,
                        pal,
                        metrics,
                        persist_step_closure(
                            st,
                            "tray_blink_seconds",
                            snap.tray_blink_seconds as f32,
                            5.0,
                            5.0,
                            120.0,
                            true,
                        ),
                    ),
                    pal,
                    metrics,
                ));
            }
            sub.push(row(
                "min-tray-test-row",
                "测试",
                Some("立即试一次托盘图标闪烁".to_owned()),
                ghost_button(
                    "min-test-blink".to_owned(),
                    "测试",
                    false,
                    pal,
                    metrics,
                    |_, _, _| crate::state::send_global_action(AppAction::TestTrayBlink),
                ),
                pal,
                metrics,
            ));
            rows.push(fold_body(sub, 32.0, metrics));
        }

        // ---- 启动与配置 ---------------------------------------------------
        rows.push(sec_label("启动与配置", pal, metrics));
        rows.push(row(
            "min-autostart-row",
            "开机自动启动",
            Some(
                snap.autostart_error
                    .clone()
                    .unwrap_or_else(|| "登录 Windows 后静默运行在托盘".to_owned()),
            ),
            toggle_control(
                "min-autostart",
                snap.autostart,
                pal,
                metrics,
                |checked, _, _| {
                    crate::state::send_global_action(AppAction::SetAutostart(checked));
                },
            ),
            pal,
            metrics,
        ));
        {
            let path = vxe_core::config::config_path().display().to_string();
            let reset_confirm = self.reset_confirm.clone();
            let delete_confirm = self.delete_all_confirm.clone();
            let reset_view = view.clone();
            let delete_view = view.clone();
            let open_view = view.clone();
            let delete_for_reset = delete_confirm.clone();
            let reset_for_delete = reset_confirm.clone();
            let reset_for_open = reset_confirm.clone();
            let delete_for_open = delete_confirm.clone();
            let has_devices = snap.devices > 0;
            let reset_label = reset_confirm_label(reset_confirm.get());
            let delete_label = delete_all_confirm_label(delete_confirm.get() && has_devices);
            let mut ctrl = div().flex().items_center().gap(px(metrics.s(8.0)));
            ctrl = ctrl.child(ghost_button(
                "min-reset".to_owned(),
                reset_label,
                true,
                pal,
                metrics,
                move |_, _, cx| {
                    if !reset_confirm.get() {
                        reset_confirm.set(true);
                        delete_for_reset.set(false);
                        cx.notify(reset_view.entity_id());
                    } else {
                        reset_confirm.set(false);
                        cx.notify(reset_view.entity_id());
                        crate::state::send_global_action(AppAction::ResetSettings);
                    }
                },
            ));
            ctrl = ctrl.child(ghost_button_state(
                "min-delete-all-devices".to_owned(),
                delete_label,
                true,
                !has_devices,
                pal,
                metrics,
                move |_, _, cx| {
                    if !delete_confirm.get() {
                        delete_confirm.set(true);
                        reset_for_delete.set(false);
                        cx.notify(delete_view.entity_id());
                    } else {
                        delete_confirm.set(false);
                        cx.notify(delete_view.entity_id());
                        crate::state::send_global_action(AppAction::DeleteAllDevices);
                    }
                },
            ));
            ctrl = ctrl.child(ghost_button(
                "min-open-config".to_owned(),
                "打开目录",
                false,
                pal,
                metrics,
                move |_, _, cx| {
                    reset_for_open.set(false);
                    delete_for_open.set(false);
                    cx.notify(open_view.entity_id());
                    crate::state::send_global_action(AppAction::OpenConfigDir);
                },
            ));
            rows.push(row(
                "min-config-row",
                "配置目录",
                Some(path),
                ctrl.into_any_element(),
                pal,
                metrics,
            ));
        }

        // ---- 快捷键 -------------------------------------------------------
        rows.push(sec_label("快捷键", pal, metrics));
        {
            let v_toggle = view.clone();
            let hotkey_enabled = snap.hotkey_enabled;
            let mut ctrl = div().flex().items_center().gap(px(metrics.s(8.0)));
            ctrl = ctrl.child(toggle_control(
                "min-hotkey-toggle",
                hotkey_enabled,
                pal,
                metrics,
                move |checked, window, cx| {
                    let v = v_toggle.clone();
                    if checked {
                        v.update(cx, |view, cx| view.apply_hotkey(window, cx));
                    } else {
                        v.update(cx, |view, cx| {
                            if view.hotkey_recording {
                                view.toggle_hotkey_recording(cx);
                            }
                        });
                        crate::state::send_global_action(AppAction::DisableHotkey);
                    }
                },
            ));
            ctrl = ctrl.child(
                div()
                    .w(px(metrics.s(150.0)))
                    .child(self.settings_fields.hotkey.clone()),
            );
            let v_record = view.clone();
            let focus = self.settings_focus.clone();
            let record_enabled = hotkey_enabled;
            ctrl = ctrl.child(ghost_button_state(
                "min-hotkey-record".to_owned(),
                if self.hotkey_recording { "停止" } else { "录制" },
                false,
                !record_enabled,
                pal,
                metrics,
                move |_, window, cx| {
                    if !record_enabled {
                        return;
                    }
                    let v = v_record.clone();
                    v.update(cx, |view, cx| view.toggle_hotkey_recording(cx));
                    focus.focus(window, cx);
                },
            ));
            let v_apply = view.clone();
            let apply_enabled = hotkey_enabled;
            ctrl = ctrl.child(ghost_button_state(
                "min-hotkey-apply".to_owned(),
                "应用",
                false,
                !apply_enabled,
                pal,
                metrics,
                move |_, window, cx| {
                    if !apply_enabled {
                        return;
                    }
                    let v = v_apply.clone();
                    v.update(cx, |view, cx| view.apply_hotkey(window, cx));
                },
            ));
            let err = self
                .hotkey_error
                .as_deref()
                .or(self.hotkey_rebind_error.as_deref());
            let hint = err.unwrap_or("启用后按组合键直接唤起主窗").to_owned();
            rows.push(row(
                "min-hotkey-row",
                "全局快捷键",
                Some(hint),
                ctrl.into_any_element(),
                pal,
                metrics,
            ));
        }

        // ---- 关于 ---------------------------------------------------------
        rows.push(sec_label("关于", pal, metrics));
        rows.push(
            div()
                .w_full()
                .min_h(px(metrics.s(56.0)))
                .py(px(metrics.s(8.0)))
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(metrics.s(24.0)))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap(px(metrics.s(6.0)))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(metrics.s(8.0)))
                                        .child(txt(
                                            "VXE",
                                            14.0,
                                            FontWeight::SEMIBOLD,
                                            pal.ink,
                                            metrics,
                                        ))
                                        .child(about_version_pill(
                                            metrics,
                                            pal.accent,
                                            snap.theme.is_light(),
                                        )),
                                )
                                .child(wrapped(
                                    ABOUT_DESCRIPTION,
                                    12.0,
                                    FontWeight::NORMAL,
                                    pal.ink3,
                                    metrics,
                                )),
                        )
                        .child(about_action_buttons(metrics)),
                )
                .child(update_panel::about_footer_minimal(
                    metrics,
                    pal,
                    state,
                    update,
                    &snap.update_frequency,
                    now,
                ))
                .into_any_element(),
        );

        let scroll = self.settings_scroll.clone();
        let focus = self.settings_focus.clone();
        let key_view = view.clone();
        let key_view2 = view.clone();
        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .track_focus(&focus)
            .on_key_down(move |event, window, cx| {
                let recording = key_view.read(cx).hotkey_recording;
                if !recording {
                    return;
                }
                let key = event.keystroke.key.to_ascii_lowercase();
                if key == "escape" {
                    key_view.update(cx, |view, cx| view.toggle_hotkey_recording(cx));
                    return;
                }
                if matches!(
                    key.as_str(),
                    "control" | "alt" | "shift" | "super" | "win" | "meta" | "fn"
                ) {
                    return;
                }
                if let Some(accelerator) = hotkey_accelerator(&event.keystroke) {
                    key_view2.update(cx, |view, cx| {
                        view.capture_hotkey(accelerator, window, cx)
                    });
                }
            })
            .child(
                div()
                    .id("min-settings-scroll")
                    .size_full()
                    .px(px(metrics.s(22.0)))
                    .pl(px(metrics.s(68.0)))
                    .pt(px(0.0))
                    .pb(px(metrics.s(8.0)))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(
                        div()
                            .w_full()
                            .pb(px(metrics.s(8.0)))
                            .flex()
                            .flex_col()
                            .children(rows),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_metrics(ui_scale: f32) -> Metrics {
        let mut metrics = Metrics::main(ui_scale);
        metrics.zoom *= 1.25;
        metrics
    }

    #[test]
    fn minimal_card_size_scales_with_the_window() {
        let metrics = minimal_metrics(1.0);
        let close = |a: f32, b: f32| assert!((a - b).abs() < 0.01, "{a} != {b}");
        let aspect = 112.0 / 185.0;
        let (w, h) = minimal_card_size(832.0, 576.0, 4, metrics);
        close(w, 185.0);
        close(h, 112.0);
        let (wide_w, wide_h) = minimal_card_size(1200.0, 576.0, 4, metrics);
        assert!(wide_w > w && wide_h > h, "wider window grows the whole card");
        close(wide_h, wide_w * aspect);
        let (narrow_w, narrow_h) = minimal_card_size(560.0, 400.0, 4, metrics);
        assert!(narrow_w < w && narrow_h < h, "narrower window shrinks the card");
        close(narrow_h, narrow_w * aspect);
        // Short windows cap the card height (and scale width to keep the aspect).
        let (short_w, short_h) = minimal_card_size(832.0, 400.0, 4, metrics);
        close(short_h, 88.0);
        close(short_w, 88.0 * MINIMAL_CARD_BASE_W / MINIMAL_CARD_BASE_H);
        // More devices add rows inside the same height region instead of reflowing.
        let (rows_w, rows_h) = minimal_card_size(832.0, 400.0, 8, metrics);
        close(rows_h, (88.0 - MINIMAL_CARD_GAP) / 2.0);
        close(rows_w, rows_h * MINIMAL_CARD_BASE_W / MINIMAL_CARD_BASE_H);
        // At 1.5× the logical minimum behaves like 640×480 at 1×.
        let scaled = minimal_card_size(960.0, 720.0, 4, minimal_metrics(1.5));
        let base = minimal_card_size(640.0, 480.0, 4, metrics);
        close(scaled.0, base.0);
        close(scaled.1, base.1);
    }
}
