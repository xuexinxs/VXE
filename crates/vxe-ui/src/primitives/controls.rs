//! Control primitives for the VXE surfaces (Step 4b2).
//!
//! Every control is a plain function returning `impl IntoElement`, so callers can
//! compose them freely inside cards, rows and toolbars. The visual values come from
//! the embedded [`Tokens`] table (`src/styles/tokens.css`) and every design pixel is
//! scaled through [`Metrics`]; no raw design pixel reaches GPUI.
//!
//! # Theme and scaling
//!
//! GPUI has no global VXE design-system registry, so each constructor takes a
//! [`ControlStyle`] (a [`Theme`] plus the surface [`Metrics`]). It is a `Copy` value:
//!
//! ```ignore
//! let style = ControlStyle::new(Theme::dark(), Metrics::main(1.0));
//! let button = pill_button("apply", "应用", PillButtonVariant::Primary, ButtonSize::Md,
//!     Some(LineIconName::Check), false, |_, _, _| {}, style);
//! ```
//!
//! # Hover, focus and motion
//!
//! Hover states use GPUI's built-in `hover()` style refinement (the same final
//! background, border and shadow colours as the original baseline, including the
//! `--ctrl-bg-hover`, `--seg-on-bg` and `--focus-shadow` tokens). `gpui-pre 0.3.14`
//! exposes no CSS transition, `transform: translateY()` or `filter: brightness()`
//! on a `Div`: an element's transform API exists only for SVG sprites. The original
//! `translateY(-1px)` lift and `brightness(1.06)` are therefore approximated with
//! brighter hover fills (`brighten(accent, 1.06)`), and the 180 ms token is exposed
//! by [`interaction_motion`] for callers that drive a `with_animation` themselves.
//! Focus rings are painted from `--focus` / `--focus-shadow` and are handled by the
//! owning view where a `FocusHandle` is required (only [`TextField`] owns one).
//!
//! # Motion durations
//!
//! Button presses use an independent 80 ms downstroke and 280 ms release.
//! Hover transitions are 180 ms (`--speed` / `--dur-fast`,
//! [`MotionKind::Hover`]). The segmented control's selected item, the toggle knob
//! and the fold chevron use the same duration.

#![allow(clippy::too_many_arguments, clippy::type_complexity)]

use std::{cell::{Cell, RefCell}, rc::Rc, sync::Arc};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Background, Bounds, BoxShadow, ClickEvent, Context, CursorStyle,
    DispatchPhase, Edges, Element, ElementId, Entity, Focusable, FontWeight, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render, Rgba, ScrollDelta, SharedString,
    Style, Subscription, TextAlign, Window, div, fill, font, linear_color_stop, linear_gradient,
    point, px, quad, relative, size, solid_background, svg,
};
use gpui_base::input::{Input, InputEditorStyle, InputEvent, InputState};

use crate::icons::{self, DeviceIconName, LineIconName, TrayStyleIcon};
use crate::metrics::Metrics;
use crate::motion::{MotionKind, MotionSpec};
use crate::text::FONT_BODY;
use crate::theme::Theme;
use crate::tokens::{Tokens, mix, parse_color as parse_css_color, split_top_level};

use super::hover::{hover_fade, lerp_color};
use super::press::PressParts;

// -------------------------------------------------------------------------
// Design geometry (design pixels; scaled by Metrics)
// -------------------------------------------------------------------------

/// Toggle switch track width.
pub const TOGGLE_WIDTH: f32 = 40.0;
/// Toggle switch track height.
pub const TOGGLE_HEIGHT: f32 = 22.0;
/// Toggle knob diameter (16 px inside the 40×22 track).
pub const TOGGLE_KNOB: f32 = 16.0;
/// Toggle border width.
pub const TOGGLE_BORDER: f32 = 1.0;
/// Inset of the knob from the track padding box.
pub const TOGGLE_INSET: f32 = 2.0;

/// Segmented control width.
pub const SEGMENTED_WIDTH: f32 = 300.0;
/// Segmented control height.
pub const SEGMENTED_HEIGHT: f32 = 40.0;
/// Segmented control inner padding.
pub const SEGMENTED_PADDING: f32 = 3.0;
/// Segmented control expander cell.
pub const SEGMENTED_EXPANDER: f32 = 16.0;

/// Stepper control width.
pub const STEPPER_WIDTH: f32 = 150.0;
/// Stepper control height.
pub const STEPPER_HEIGHT: f32 = 44.0;
/// Stepper +/- button diameter.
pub const STEPPER_BUTTON: f32 = 32.0;

/// Default icon button side.
#[cfg(test)]
pub const ICON_BUTTON_SIZE: u16 = 44;
/// Text field height.
pub const TEXT_FIELD_HEIGHT: f32 = 44.0;

/// Interactive transition duration in milliseconds (`--speed`, 180 ms).
pub const CONTROL_TRANSITION_MS: f32 = 180.0;

/// The motion spec shared by every interactive control (180 ms, `--ease-out`).
pub fn interaction_motion() -> MotionSpec {
    MotionKind::Hover.spec()
}

// -------------------------------------------------------------------------
// Style context
// -------------------------------------------------------------------------

/// Theme plus per-surface metrics for one control.
///
/// `Metrics` carries the surface zoom (main `0.8 × ui_scale`, popups, fixed 1×).
/// Pass the same value the surrounding surface uses so controls align with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlStyle {
    /// Theme whose token table is used.
    pub theme: Theme,
    /// Surface zoom / reduced-motion state.
    pub metrics: Metrics,
}

impl ControlStyle {
    /// Build a style context.
    pub fn new(theme: Theme, metrics: Metrics) -> Self {
        Self { theme, metrics }
    }

    /// Dark theme at 1× (handy for tests and fixed surfaces).
    pub fn dark() -> Self {
        Self::new(Theme::dark(), Metrics::default())
    }

    /// Light theme at 1×.
    pub fn light() -> Self {
        Self::new(Theme::light(), Metrics::default())
    }

    /// The static token table for this theme.
    pub fn tokens(self) -> &'static Tokens {
        self.theme.tokens()
    }

    /// Scale a design-pixel length into layout pixels.
    pub fn px(self, design_px: f32) -> Pixels {
        px(self.metrics.s(design_px))
    }

    /// Scale a design font size.
    pub fn font_size(self, design_px: f32) -> f32 {
        self.metrics.font(design_px)
    }

    /// A token colour as `Hsla`.
    pub fn color(self, name: &str) -> Hsla {
        self.tokens().color(name).into()
    }

    /// Resolve a two-stop gradient token, falling back to a solid token color.
    pub fn background(self, name: &str, fallback: &str) -> Background {
        gradient_or(self.tokens(), name, self.tokens().color(fallback))
    }

    /// Resolve and scale an inset or outer shadow token.
    pub fn shadows(self, name: &str) -> Vec<BoxShadow> {
        box_shadows(self, name)
    }
}

impl Default for ControlStyle {
    fn default() -> Self {
        Self::dark()
    }
}

/// Scale a design shadow list into GPUI box shadows.
fn box_shadows(style: ControlStyle, token: &str) -> Vec<BoxShadow> {
    style
        .tokens()
        .raw(token)
        .map(parse_shadow_list)
        .unwrap_or_default()
        .into_iter()
        .map(|shadow| shadow.to_gpui(style.metrics.zoom))
        .collect()
}

// -------------------------------------------------------------------------
// Pill button
// -------------------------------------------------------------------------

/// Pill button visual variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PillButtonVariant {
    /// Accent fill, accent foreground.
    Primary,
    /// Neutral dark control gradient.
    Dark,
    /// Neutral light control gradient (default).
    Soft,
    /// Neutral titlebar control.
    Caption,
    /// Titlebar control with danger styling on hover only.
    CaptionClose,
    /// Transparent until hovered.
    Ghost,
    /// Low-battery tint.
    Danger,
    /// Theme toggle with a static neutral control surface.
    Switch,
}

/// Pill button sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ButtonSize {
    /// 34 px tall, 13 px text, 108 px minimum width.
    Sm,
    /// SettingsPage's scoped 128 × 34 px small pill with 15 px text.
    SettingsSm,
    /// 40 px tall, 15 px text.
    Md,
    /// 44 px tall, 18 px text.
    Lg,
}

/// Design metrics for one [`ButtonSize`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonMetrics {
    /// Button height.
    pub height: f32,
    /// Horizontal padding.
    pub padding_x: f32,
    /// Label font size.
    pub font_size: f32,
    /// Leading icon size.
    pub icon_size: f32,
    /// Minimum width (`Sm` only, 108 px).
    pub min_width: Option<f32>,
}

/// Design metrics for a pill size.
pub fn button_metrics(size: ButtonSize) -> ButtonMetrics {
    match size {
        ButtonSize::Sm => ButtonMetrics {
            height: 34.0,
            padding_x: 16.0,
            font_size: 13.0,
            icon_size: 13.0,
            min_width: Some(108.0),
        },
        ButtonSize::SettingsSm => ButtonMetrics {
            min_width: Some(128.0),
            font_size: 15.0,
            ..button_metrics(ButtonSize::Sm)
        },
        ButtonSize::Md => ButtonMetrics {
            height: 40.0,
            padding_x: 18.0,
            font_size: 15.0,
            icon_size: 16.0,
            min_width: None,
        },
        ButtonSize::Lg => ButtonMetrics {
            height: 44.0,
            padding_x: 22.0,
            font_size: 18.0,
            icon_size: 18.0,
            min_width: None,
        },
    }
}

/// A resolved fill/border/text/shadow set for one variant and hover phase.
#[derive(Clone, Debug, PartialEq)]
struct Paint {
    background: Background,
    border: Rgba,
    text: Rgba,
    shadows: Vec<ShadowSpec>,
}

fn variant_paint(style: ControlStyle, variant: PillButtonVariant, hovered: bool) -> Paint {
    let tokens = style.tokens();
    let transparent = Rgba::default();
    let white = Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };

    match variant {
        PillButtonVariant::Primary => Paint {
            background: solid_background(if hovered {
                brighten(tokens.accent(), 1.06)
            } else {
                tokens.accent()
            }),
            border: transparent,
            text: tokens.accent_fg(),
            shadows: vec![ShadowSpec {
                inset: true,
                x: 0.0,
                y: 1.0,
                blur: 0.0,
                spread: 0.0,
                color: Rgba { a: 0.16, ..white },
            }],
        },
        PillButtonVariant::Dark | PillButtonVariant::Soft => Paint {
            background: gradient_or(
                tokens,
                if hovered { "ctrl-bg-hover" } else { "ctrl-bg" },
                tokens.color("card-hi"),
            ),
            border: tokens.color(if hovered {
                "ctrl-line-hover"
            } else {
                "ctrl-line"
            }),
            text: tokens.ink(),
            shadows: parse_shadow_token(
                tokens,
                if hovered {
                    "ctrl-shadow-hover"
                } else {
                    "ctrl-shadow"
                },
            ),
        },
        PillButtonVariant::Caption | PillButtonVariant::CaptionClose => {
            let mut paint = variant_paint(style, PillButtonVariant::Soft, hovered);
            if !hovered {
                paint.text = tokens.color("icon-muted");
            } else if variant == PillButtonVariant::CaptionClose {
                paint.background = solid_background(tokens.color("danger-bg"));
                paint.border = tokens.color("danger-line");
                paint.text = tokens.color("red-text");
            }
            paint
        }
        PillButtonVariant::Switch => variant_paint(style, PillButtonVariant::Soft, false),
        PillButtonVariant::Ghost => Paint {
            background: if hovered {
                solid_background(tokens.color("card-hi"))
            } else {
                solid_background(transparent)
            },
            border: transparent,
            text: tokens.ink(),
            shadows: Vec::new(),
        },
        PillButtonVariant::Danger => {
            let low = tokens.low();
            let card = tokens.color("card");
            let mix_percent = if hovered { 0.22 } else { 0.14 };
            Paint {
                background: solid_background(mix(low, mix_percent, card, 1.0 - mix_percent)),
                border: with_alpha(low, 0.24),
                text: tokens.color("ink-low"),
                shadows: Vec::new(),
            }
        }
    }
}

/// The disabled-primary fallback: neutral control fill, muted text, no lift.
fn disabled_primary_paint(style: ControlStyle) -> Paint {
    let tokens = style.tokens();
    Paint {
        background: gradient_or(tokens, "ctrl-bg", tokens.color("card-hi")),
        border: tokens.color("ctrl-line"),
        text: tokens.color("muted"),
        shadows: Vec::new(),
    }
}

fn paint_shadows(style: ControlStyle, paint: &Paint) -> Vec<BoxShadow> {
    paint
        .shadows
        .iter()
        .copied()
        .map(|shadow| shadow.to_gpui(style.metrics.zoom))
        .collect()
}

/// A pill button.
///
/// Static theme paint; disabled buttons remain inert.
pub fn pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: PillButtonVariant,
    size: ButtonSize,
    icon: Option<LineIconName>,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    pill_button_inner(
        id, label, variant, size, icon, disabled, false, false, on_click, style,
    )
}

/// Full-width pill (`.row--single .pill { width: 100% }`).
#[allow(clippy::too_many_arguments)]
pub fn pill_button_fill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: PillButtonVariant,
    size: ButtonSize,
    icon: Option<LineIconName>,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    pill_button_inner(
        id, label, variant, size, icon, disabled, true, false, on_click, style,
    )
}

/// Full-width pill without the Sm 108 px minimum, for rows that must shrink
/// with very narrow windows (the button still fills its flex cell).
#[allow(clippy::too_many_arguments)]
pub fn pill_button_fill_compact(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: PillButtonVariant,
    size: ButtonSize,
    icon: Option<LineIconName>,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    pill_button_inner(
        id, label, variant, size, icon, disabled, true, true, on_click, style,
    )
}

#[allow(clippy::too_many_arguments)]
fn pill_button_inner(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: PillButtonVariant,
    size: ButtonSize,
    icon: Option<LineIconName>,
    disabled: bool,
    fill: bool,
    compact: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> gpui::AnyElement {
    let metrics = button_metrics(size);
    let label = label.into();
    let base = if disabled && variant == PillButtonVariant::Primary {
        disabled_primary_paint(style)
    } else {
        variant_paint(style, variant, false)
    };
    let mut button = div()
        .flex()
        .items_center()
        .justify_center()
        .gap(style.px(6.0))
        .h(style.px(metrics.height))
        .px(style.px(metrics.padding_x))
        .rounded_full()
        .border_1()
        .border_color(base.border)
        .bg(base.background)
        .shadow(paint_shadows(style, &base))
        .text_color(base.text)
        .font(font(FONT_BODY))
        .text_size(px(style.font_size(metrics.font_size)))
        .line_height(px(style.font_size(metrics.font_size)))
        .font_weight(FontWeight::BOLD)
        .whitespace_nowrap();
    button = button
        .when_some(metrics.min_width.filter(|_| !compact), |el, min_width| {
            el.min_w(style.px(min_width))
        })
        .when(fill, |el| el.w_full());
    let parts = PressParts::default();
    if let Some(name) = icon {
        button = button.child(parts.part(icons::line_icon(
            name,
            style.metrics.s(metrics.icon_size),
            base.text,
        )));
    }
    let button = button.child(parts.part(label)).id(id);
    if disabled {
        let opacity = if variant == PillButtonVariant::Primary {
            1.0
        } else {
            0.45
        };
        button.cursor_default().opacity(opacity).into_any_element()
    } else {
        parts
            .button(button.cursor_pointer().on_click(on_click), style.metrics)
            .into_any_element()
    }
}

// -------------------------------------------------------------------------
// Icon button
// -------------------------------------------------------------------------

/// The icon size used inside an [`icon_button`] of `size` design pixels.
///
/// The 44 px default maps to 18 px (the theme-toggle icon size).
pub fn icon_button_icon_size(size: f32) -> f32 {
    (size * 0.4091).round().clamp(12.0, 32.0)
}

/// A square icon-only button.
///
/// 44×44 by default, `--r-ctrl` radius, control gradient, control border and the
/// inset `--ctrl-shadow`. Variants reuse [`PillButtonVariant`] (`Soft`/`Dark` are
/// the neutral control fill).
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: LineIconName,
    size: u16,
    variant: PillButtonVariant,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    let glyph = icon_button_icon_size(f32::from(size.max(24)));
    let glyph_size = style.metrics.s(glyph);
    icon_button_with_glyph(
        id,
        size,
        variant,
        disabled,
        move |color| icons::line_icon(icon, glyph_size, color).into_any_element(),
        on_click,
        style,
    )
}

/// [`icon_button`] with a custom glyph that receives the variant text color.
///
/// Used by the header refresh button, whose arc rotates during a refresh.
pub fn icon_button_with_glyph(
    id: impl Into<ElementId>,
    size: u16,
    variant: PillButtonVariant,
    disabled: bool,
    glyph: impl Fn(Hsla) -> AnyElement + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    let size = f32::from(size.max(24));
    let tokens = style.tokens();
    let base = if disabled && variant == PillButtonVariant::Primary {
        disabled_primary_paint(style)
    } else {
        variant_paint(style, variant, false)
    };
    let id: ElementId = id.into();
    let glyph: Rc<dyn Fn(Hsla) -> AnyElement> = Rc::new(glyph);

    if disabled {
        return div()
            .flex()
            .items_center()
            .justify_center()
            .size(style.px(size))
            .rounded(style.px(tokens.r_ctrl()))
            .border_1()
            .border_color(base.border)
            .bg(base.background)
            .shadow(paint_shadows(style, &base))
            .text_color(base.text)
            .child(glyph(base.text.into()))
            .id(id)
            .cursor_default()
            .opacity(if variant == PillButtonVariant::Primary {
                1.0
            } else {
                0.45
            })
            .into_any_element();
    }

    let click: Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)> = Rc::new(on_click);
    if variant == PillButtonVariant::Switch {
        let parts = PressParts::default();
        let button = div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .size(style.px(size))
            .rounded(style.px(tokens.r_ctrl()))
            .border(style.px(1.0))
            .border_color(base.border)
            .bg(base.background)
            .shadow(paint_shadows(style, &base))
            .text_color(base.text)
            .cursor_pointer()
            .child(parts.glyph(glyph(base.text.into())))
            .on_click(move |event, window, cx| click(event, window, cx));
        return parts.button(button, style.metrics).into_any_element();
    }
    let hover = variant_paint(style, variant, true);
    let base_shadows = paint_shadows(style, &base);
    let hover_shadows = paint_shadows(style, &hover);
    let inner_id = id.clone();
    hover_fade(id, CONTROL_TRANSITION_MS, move |progress| {
        let text: Hsla = lerp_color(base.text, hover.text, progress).into();
        let border: Hsla = lerp_color(base.border, hover.border, progress).into();
        let mut shadows = base_shadows.clone();
        for (base, hover) in shadows.iter_mut().zip(&hover_shadows) {
            base.color = lerp_color(base.color.into(), hover.color.into(), progress).into();
        }
        let parts = PressParts::default();
        let layer = || {
            div()
                .absolute()
                .inset_0()
                .rounded(style.px(tokens.r_ctrl()))
        };
        let face = div()
            .id("face")
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .rounded(style.px(tokens.r_ctrl()))
            .border(style.px(1.0))
            .border_color(border)
            .text_color(text)
            .child(parts.part(layer().bg(base.background)))
            .child(parts.part(layer().bg(hover.background).opacity(progress)))
            .child(parts.part(layer().shadow(shadows)))
            .child(parts.glyph(glyph(text)));
        // HoverFade owns the stable outer div and its single hover listener.
        div()
            .id(inner_id.clone())
            .size(style.px(size))
            .cursor_pointer()
            .child(parts.button(face, style.metrics))
            .on_click({
                let click = click.clone();
                move |event, window, cx| (click)(event, window, cx)
            })
    })
    .into_any_element()
}

// `menu_svg` uses the animation's layer-local coordinates. Restore the
// composition's position minus anchor (+4, +4) without moving the layout box.
fn settings_menu_svg(progress: f32) -> String {
    icons::menu_svg_in_viewbox(progress, "-4 -4 32 32")
}

fn settings_menu_icon(side: Pixels, color: Rgba, progress: f32) -> impl IntoElement {
    svg()
        .data(settings_menu_svg(progress).as_bytes())
        .flex_none()
        .size(side)
        .text_color(color)
}

// -------------------------------------------------------------------------
// Segmented control
// -------------------------------------------------------------------------

/// Taskbar appearance preview styles (数值 / 填充 / 环形).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskbarStylePreview {
    Value,
    Fill,
    Ring,
}

/// Optional leading preview inside a segmented option.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SegmentedPreview {
    /// Tray style preview (bolt / ring / battery) at `level` 0..=100.
    Tray {
        /// Which tray style to draw.
        kind: TrayStyleIcon,
        /// Battery level used by the preview (`0.0..=100.0`).
        level: f32,
    },
    /// Device silhouette (add window icon grid).
    Device(DeviceIconName),
    /// Taskbar appearance preview (数值 / 填充 / 环形 at 90% green); `side_px` = 物理边长.
    Taskbar {
        kind: TaskbarStylePreview,
        side_px: u32,
    },
}

/// One segmented control option (`options[]`).
#[derive(Clone, Debug, PartialEq)]
pub struct SegmentedOption {
    /// Stable option id (the value emitted by `on_select`).
    pub id: SharedString,
    /// Visible label.
    pub label: SharedString,
    /// Shows the hamburger/X expander inside the capsule.
    pub expandable: bool,
    /// Optional preview icon before the label.
    pub preview: Option<SegmentedPreview>,
    /// Disabled options render at 0.45 opacity and ignore clicks.
    pub disabled: bool,
    /// Hover tooltip shown on a disabled option.
    pub disabled_hint: Option<SharedString>,
}

impl SegmentedOption {
    /// A plain text option.
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            expandable: false,
            preview: None,
            disabled: false,
            disabled_hint: None,
        }
    }

    /// Mark the option expandable (adds the menu-toggle glyph).
    pub fn expandable(mut self) -> Self {
        self.expandable = true;
        self
    }

    /// Attach a leading preview.
    pub fn with_preview(mut self, preview: SegmentedPreview) -> Self {
        self.preview = Some(preview);
        self
    }

    /// Whether this option is the selected one.
    pub fn is_active(&self, selected: &str) -> bool {
        self.id.as_ref() == selected
    }

    /// Expander progress: `1.0` when `expanded` names this option, else `0.0`.
    pub fn expand_progress(&self, expanded: Option<&str>) -> f32 {
        segmented_expand_progress(expanded, self.id.as_ref())
    }
}

/// Expander progress for the option `id` (`0.0` hamburger, `1.0` X).
pub fn segmented_expand_progress(expanded: Option<&str>, id: &str) -> f32 {
    if expanded == Some(id) { 1.0 } else { 0.0 }
}

/// Radius of one segmented item: `--seg-radius − 3` (the container padding).
pub fn segmented_item_radius(seg_radius: f32) -> f32 {
    (seg_radius - SEGMENTED_PADDING).max(0.0)
}

/// A segmented control: 300×40, `--seg-*` tokens.
///
/// The selected item paints the `--seg-on-bg` gradient, `--seg-on-line` border and
/// `--seg-on-shadow`; other items are transparent with `--ink-3` text. An
/// expandable option renders a 14 px menu icon whose Lottie progress is
/// `0.0`/`1.0`; clicking it stops propagation and only calls `on_toggle_expand`.
pub fn segmented(
    id: impl Into<SharedString>,
    options: &[SegmentedOption],
    selected: &str,
    expanded: Option<&str>,
    on_select: impl Fn(&str, &mut Window, &mut App) + 'static,
    on_toggle_expand: impl Fn(&str, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    let expanded = expanded.map(str::to_owned);
    segmented_with_progress(
        id,
        options,
        selected,
        move |option: &SegmentedOption| {
            segmented_expand_progress(expanded.as_deref(), option.id.as_ref())
        },
        on_select,
        on_toggle_expand,
        style,
    )
}

/// [`segmented`] with a caller-sampled Lottie progress for each expandable option
/// (the menu animation is 700 ms; the caller samples [`crate::motion::LottiePlay`]).
pub fn segmented_with_progress(
    id: impl Into<SharedString>,
    options: &[SegmentedOption],
    selected: &str,
    expand_progress: impl Fn(&SegmentedOption) -> f32 + 'static,
    on_select: impl Fn(&str, &mut Window, &mut App) + 'static,
    on_toggle_expand: impl Fn(&str, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    let tokens = style.tokens();
    let ink = tokens.ink();
    let ink3 = tokens.ink3();
    let transparent = Rgba::default();
    let seg_radius = tokens.r_ctrl();
    let item_radius = segmented_item_radius(seg_radius);
    let base: SharedString = id.into();
    let progress_of: Rc<dyn Fn(&SegmentedOption) -> f32> = Rc::new(expand_progress);

    let on_select: Rc<dyn Fn(&str, &mut Window, &mut App)> = Rc::new(on_select);
    let on_toggle: Rc<dyn Fn(&str, &mut Window, &mut App)> = Rc::new(on_toggle_expand);

    let active_background = gradient_or(tokens, "seg-on-bg", tokens.color("card-hi"));
    let active_border = tokens.color("seg-on-line");
    let active_shadow = box_shadows(style, "seg-on-shadow");

    let items: Vec<AnyElement> = options
        .iter()
        .enumerate()
        .map(|(index, option)| {
            let parts = PressParts::default();
            let active = option.is_active(selected);
            let item_color = if active { ink } else { ink3 };

            let mut item = div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .gap(style.px(6.0))
                .rounded(style.px(item_radius))
                .border_1()
                .font(font(FONT_BODY))
                .text_size(px(style.font_size(17.0)))
                .line_height(px(style.font_size(17.0)))
                .font_weight(FontWeight::BOLD)
                .whitespace_nowrap()
                .cursor_pointer();

            if active {
                item = item
                    .bg(active_background)
                    .border_color(active_border)
                    .shadow(active_shadow.clone())
                    .text_color(ink);
            } else {
                item = item
                    .bg(solid_background(transparent))
                    .border_color(transparent)
                    .text_color(ink3);
                if !option.disabled {
                    item = item.hover(move |refinement| refinement.text_color(ink));
                }
            }

            if option.expandable {
                let option_id = option.id.clone();
                let toggle = on_toggle.clone();
                let progress = progress_of(option);
                let mut expander = div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(style.px(SEGMENTED_EXPANDER))
                    .child(parts.part(settings_menu_icon(style.px(14.0), item_color, progress)))
                    .id(ElementId::named_usize(base.clone(), index * 2 + 1));
                if !option.disabled {
                    expander = expander.cursor_pointer().on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        (toggle)(option_id.as_ref(), window, cx);
                    });
                }
                item = item.child(expander);
            }

            if let Some(preview) = option.preview {
                item = item.child(segmented_preview(preview, item_color, style, &parts));
            }

            let option_id = option.id.clone();
            let select = on_select.clone();
            let item = item
                .child(parts.part(option.label.clone()))
                .id(ElementId::named_usize(base.clone(), index * 2));
            if option.disabled {
                let mut item = item.opacity(0.45).cursor_default();
                if let Some(hint) = option.disabled_hint.clone() {
                    item = item.tooltip(move |_, cx| {
                        cx.new(|_| DisabledHintTip(hint.clone(), style)).into()
                    });
                }
                return item.into_any_element();
            }
            let item = item
                .on_click(move |_, window, cx| (select)(option_id.as_ref(), window, cx));
            parts.button(item, style.metrics).into_any_element()
        })
        .collect();

    div()
        .flex()
        .items_center()
        .w(style.px(SEGMENTED_WIDTH))
        .h(style.px(SEGMENTED_HEIGHT))
        .p(style.px(SEGMENTED_PADDING))
        .rounded(style.px(seg_radius))
        .border_1()
        .border_color(tokens.color("seg-line"))
        .bg(solid_background(tokens.color("seg-bg")))
        .shadow(box_shadows(style, "seg-shadow"))
        .children(items)
}

struct DisabledHintTip(SharedString, ControlStyle);

impl Render for DisabledHintTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(self.1.px(9.0))
            .py(self.1.px(6.0))
            .rounded(self.1.px(8.0))
            .bg(self.1.color("menu-solid"))
            .text_color(self.1.color("ink"))
            .font(font(FONT_BODY))
            .text_size(px(self.1.font_size(11.5)))
            .line_height(px(self.1.font_size(11.5) * 1.45))
            .child(self.0.clone())
    }
}

thread_local! {
    static TASKBAR_PREVIEW_CACHE: RefCell<Vec<(u8, u32, Arc<gpui::RenderImage>)>> =
        const { RefCell::new(Vec::new()) };
}

fn taskbar_preview_image(kind: TaskbarStylePreview, side_px: u32) -> Arc<gpui::RenderImage> {
    use vxe_core::taskbar_icon::{DeviceIcon, render_fill, render_ring};
    use vxe_core::tray_icon::GREEN;
    let variant = match kind {
        TaskbarStylePreview::Fill => 0,
        TaskbarStylePreview::Ring => 1,
        TaskbarStylePreview::Value => 2,
    };
    TASKBAR_PREVIEW_CACHE.with_borrow_mut(|cache| {
        if let Some((_, _, image)) = cache
            .iter()
            .find(|(v, side, _)| *v == variant && *side == side_px)
        {
            return Arc::clone(image);
        }
        let raster = match kind {
            TaskbarStylePreview::Fill => {
                render_fill(DeviceIcon::Mouse, 90, false, GREEN, false, side_px)
            }
            TaskbarStylePreview::Ring => render_ring(DeviceIcon::Mouse, 90, false, GREEN, side_px),
            TaskbarStylePreview::Value => {
                unreachable!("Value 预览走独立线框绘制，不经缓存栅格化")
            }
        };
        let mut raw = raster.rgba;
        for pixel in raw.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let bgra = image::RgbaImage::from_raw(raster.width, raster.height, raw)
            .expect("BGRA swap keeps the buffer length");
        let image = Arc::new(gpui::RenderImage::new(vec![image::Frame::new(bgra)]));
        if cache.len() >= 12 {
            cache.remove(0);
        }
        cache.push((variant, side_px, Arc::clone(&image)));
        image
    })
}

fn segmented_preview(
    preview: SegmentedPreview,
    color: Rgba,
    style: ControlStyle,
    parts: &PressParts,
) -> impl IntoElement + use<> {
    use vxe_core::tray_icon::GREEN;
    let green = gpui::rgb(u32::from_be_bytes([0, GREEN[0], GREEN[1], GREEN[2]]));
    match preview {
        SegmentedPreview::Taskbar {
            kind: TaskbarStylePreview::Value,
            ..
        } => {
            // 45px 槽：24px 鼠标线框（与填充图标同高）+ 2px 间距 + 16px 粗体绿色「90」。
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(style.metrics.s(2.0)))
                .w(style.px(45.0))
                .h(style.px(24.0))
                .child(parts.part(icons::device_icon(
                    DeviceIconName::Mouse,
                    style.metrics.s(24.0),
                    gpui::rgb(0x9aa6b8),
                )))
                .child(parts.part(
                    div()
                        .font(font(FONT_BODY))
                        .text_size(px(style.font_size(16.0)))
                        .line_height(px(style.font_size(16.0)))
                        .font_weight(FontWeight::BOLD)
                        .text_color(green)
                        .child("90"),
                ))
        }
        SegmentedPreview::Taskbar { kind, side_px } => {
            // 按显示端物理像素栅格化（1:1 贴图），避免 GPU 缩小/直通 alpha 过滤出暗边黑点。
            let image = taskbar_preview_image(kind, side_px);
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(style.px(24.0))
                .child(parts.part(
                    gpui::img(gpui::ImageSource::Render(image))
                        .size(style.px(24.0))
                        .object_fit(gpui::ObjectFit::Contain),
                ))
        }
        SegmentedPreview::Tray { kind, level } => div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(style.px(24.0))
            .child(parts.part(icons::tray_style_icon(
                kind,
                level,
                style.metrics.s(24.0),
                green,
            ))),
        SegmentedPreview::Device(name) => div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(style.px(24.0))
            .child(parts.part(icons::device_icon(name, style.metrics.s(20.0), color))),
    }
}

// -------------------------------------------------------------------------
// Slider
// -------------------------------------------------------------------------

/// Slider track height (`input[type="range"]` 4 px).
pub const SLIDER_TRACK_H: f32 = 4.0;
/// Slider thumb diameter (15 px white circle).
pub const SLIDER_THUMB: f32 = 15.0;

/// Pointer offset on a slider → snapped value (`input[type=range]` math).
pub fn slider_value_at(position_px: f32, width_px: f32, min: f32, max: f32, step: f32) -> f32 {
    let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
    if !width_px.is_finite() || width_px <= 0.0 || !position_px.is_finite() {
        return lo;
    }
    let t = (position_px / width_px).clamp(0.0, 1.0);
    let raw = lo + t * (hi - lo);
    let snapped = if step.is_finite() && step > 0.0 {
        (raw / step).round() * step
    } else {
        raw
    };
    snapped.clamp(lo, hi)
}

/// CSS `left` of a slider thumb: the visible track spans `[thumb/2, W - thumb/2]`,
/// so the thumb centre sits at `thumb/2 + fraction * (W - thumb)` and its left
/// edge at `fraction * (W - thumb)`. Reversed bounds are normalised like
/// [`slider_value_at`].
pub fn slider_thumb_left(value: f32, min: f32, max: f32, track_width: f32, thumb_size: f32) -> f32 {
    let lo = min.min(max);
    let hi = max.max(min);
    let value = if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        lo
    };
    let span = (hi - lo).max(f32::EPSILON);
    let width = if track_width.is_finite() {
        track_width.max(0.0)
    } else {
        0.0
    };
    ((value - lo) / span) * (width - thumb_size).max(0.0)
}

/// Range slider (`input[type="range"]`): 4 px track and a
/// 15 px white thumb. Dragging previews through `on_preview`; releasing (or a
/// plain click) commits through `on_commit`.
pub fn slider(
    id: impl Into<SharedString>,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    on_preview: impl Fn(f32, &mut Window, &mut App) + 'static,
    on_commit: impl Fn(f32, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    Slider {
        id: ElementId::Name(id.into()),
        value,
        min: min.min(max),
        max: max.max(min),
        step,
        preview: Rc::new(on_preview),
        commit: Rc::new(on_commit),
        style,
    }
}

type SliderCallback = Rc<dyn Fn(f32, &mut Window, &mut App)>;

struct Slider {
    id: ElementId,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    preview: SliderCallback,
    commit: SliderCallback,
    style: ControlStyle,
}

#[derive(Clone, Default)]
struct SliderGesture(Rc<Cell<bool>>);

impl Element for Slider {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = Style {
            size: size(relative(1.0).into(), self.style.px(24.0).into()),
            ..Style::default()
        };
        (window.request_layout(layout, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> Hitbox {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        _: &mut App,
    ) {
        self.paint_track(bounds, window);
        window.set_cursor_style(CursorStyle::PointingHand, hitbox);

        // Preview rebuilds the inspector. The element ID survives that redraw,
        // unlike the event closures and hitbox ID created for this frame.
        let gesture = window.with_element_state(
            id.expect("a slider always supplies an element ID"),
            |state: Option<SliderGesture>, _| {
                let state = state.unwrap_or_default();
                (state.clone(), state)
            },
        );
        let (min, max, step) = (self.min, self.max, self.step);
        let value_at = move |x: Pixels| {
            slider_value_at(
                f32::from(x - bounds.origin.x),
                f32::from(bounds.size.width),
                min,
                max,
                step,
            )
        };

        let hitbox_id = hitbox.id;
        let down = gesture.clone();
        let preview = self.preview.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if event.button != MouseButton::Left {
                return;
            }
            if phase == DispatchPhase::Capture {
                // A new press also clears a gesture whose release was lost.
                down.0.set(false);
            } else if hitbox_id.is_hovered(window) {
                down.0.set(true);
                cx.stop_propagation();
                preview(value_at(event.position.x), window, cx);
            }
        });

        // Windows already captures the pointer to this window. Use window-level
        // listeners for an active gesture instead of capturing a per-frame GPUI
        // hitbox or starting a thresholded, app-wide GPUI drag-and-drop.
        let drag = gesture.clone();
        let preview = self.preview.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || !drag.0.get() {
                return;
            }
            match event.pressed_button {
                Some(MouseButton::Left) => {
                    cx.stop_propagation();
                    preview(value_at(event.position.x), window, cx);
                }
                None => drag.0.set(false),
                _ => {}
            }
        });

        let commit = self.commit.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && event.button == MouseButton::Left
                && gesture.0.replace(false)
            {
                cx.stop_propagation();
                commit(value_at(event.position.x), window, cx);
            }
        });
    }
}

impl Slider {
    fn paint_track(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let thumb = self.style.px(SLIDER_THUMB);
        let track = self.style.px(SLIDER_TRACK_H);
        let width = f32::from(bounds.size.width);
        let thumb_size = f32::from(thumb);
        let left = slider_thumb_left(self.value, self.min, self.max, width, thumb_size)
            .clamp(0.0, (width - thumb_size).max(0.0));
        let track_bounds = Bounds {
            origin: bounds.origin + point(thumb * 0.5, (bounds.size.height - track) * 0.5),
            size: size((bounds.size.width - thumb).max(px(0.0)), track),
        };
        let thumb_bounds = Bounds {
            origin: bounds.origin + point(px(left), (bounds.size.height - thumb) * 0.5),
            size: size(thumb, thumb),
        };
        window.paint_quad(fill(track_bounds, gpui::rgba(0x7f7f7f47)).corner_radii(track * 0.5));
        window.paint_quad(quad(
            thumb_bounds,
            thumb * 0.5,
            gpui::rgb(0xffffff),
            px(1.0),
            gpui::rgba(0x191c2c2e),
            Default::default(),
        ));
    }
}

#[cfg(test)]
mod slider_tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "needs a Windows desktop and GPU, but the window stays hidden"]
    fn slider_drag_survives_redraw_and_release_outside() {
        use gpui::{PlatformInput, WindowOptions};
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        #[link(name = "user32")]
        unsafe extern "system" {
            fn SendMessageW(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize;
        }

        #[derive(Default)]
        struct SliderView {
            value: f32,
            previews: Vec<f32>,
            commits: Vec<f32>,
        }

        impl Render for SliderView {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let preview = cx.entity();
                let commit = cx.entity();
                div().w(px(100.0)).child(slider(
                    "test-slider",
                    self.value,
                    0.0,
                    100.0,
                    1.0,
                    move |value, _, cx| {
                        preview.update(cx, |view, cx| {
                            view.previews.push(value);
                            view.value = value;
                            cx.notify();
                        });
                    },
                    move |value, _, cx| {
                        commit.update(cx, |view, _| view.commits.push(value));
                    },
                    ControlStyle::dark(),
                ))
            }
        }

        let result = Rc::new(std::cell::RefCell::new(None));
        let output = result.clone();
        gpui::Application::new_inaccessible(gpui_platform::current_platform(false)).run(
            move |cx| {
                let handle = cx
                    .open_window(
                        WindowOptions {
                            show: false,
                            focus: false,
                            ..Default::default()
                        },
                        |_, cx| cx.new(|_| SliderView::default()),
                    )
                    .expect("open hidden slider test window");
                let hwnd = cx
                    .update_window(handle.into(), |_, window, _| {
                        match HasWindowHandle::window_handle(window)
                            .expect("get hidden slider test window handle")
                            .as_raw()
                        {
                            RawWindowHandle::Win32(handle) => handle.hwnd.get(),
                            _ => unreachable!("expected a Win32 window"),
                        }
                    })
                    .expect("access hidden slider test window");
                cx.spawn(async move |cx| {
                    // Hidden GPUI windows defer initial placement, so deliver the
                    // initial client size without showing or activating the window.
                    // SAFETY: hwnd is the live test window on this thread; WM_SIZE
                    // takes packed dimensions in LPARAM and no pointers.
                    unsafe { SendMessageW(hwnd, 0x0005, 0, (200 << 16) | 200) };
                    cx.update(|cx| {
                        cx.update_window(handle.into(), |_, window, cx| {
                            window.draw(cx).clear(cx);
                        })
                        .expect("draw resized slider test window");
                        let mut dispatch = |event| {
                            cx.update_window(handle.into(), |_, window, cx| {
                                window.dispatch_event(event, cx)
                            })
                            .expect("dispatch to slider test window");
                            cx.update_window(handle.into(), |_, window, cx| {
                                window.draw(cx).clear(cx)
                            })
                            .expect("redraw slider test window");
                        };
                        let down = |x| {
                            PlatformInput::MouseDown(MouseDownEvent {
                                button: MouseButton::Left,
                                position: point(px(x), px(12.0)),
                                modifiers: Default::default(),
                                click_count: 1,
                                first_mouse: false,
                            })
                        };
                        let movement = |x, y, pressed_button| {
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position: point(px(x), px(y)),
                                pressed_button,
                                modifiers: Default::default(),
                            })
                        };
                        let up = |x, y| {
                            PlatformInput::MouseUp(MouseUpEvent {
                                button: MouseButton::Left,
                                position: point(px(x), px(y)),
                                modifiers: Default::default(),
                                click_count: 1,
                            })
                        };

                        dispatch(down(20.0));
                        dispatch(movement(60.0, 12.0, Some(MouseButton::Left)));
                        dispatch(movement(80.0, 40.0, Some(MouseButton::Left)));
                        dispatch(up(120.0, 40.0));
                        dispatch(movement(50.0, 12.0, None));
                        dispatch(up(50.0, 12.0));
                        dispatch(down(30.0));
                        dispatch(up(30.0, 12.0));

                        *output.borrow_mut() = Some(
                            handle
                                .update(cx, |view, _, _| {
                                    (view.previews.clone(), view.commits.clone())
                                })
                                .expect("read slider callbacks"),
                        );
                        cx.quit();
                    });
                })
                .detach();
            },
        );
        let (previews, commits) = result.take().expect("slider test ran to completion");
        assert_eq!(previews, [20.0, 60.0, 80.0, 30.0]);
        assert_eq!(commits, [100.0, 30.0]);
    }

    #[test]
    fn slider_value_at_snaps_and_clamps() {
        // 240 px track, 1..100 step 1: half way → 50.
        assert_eq!(slider_value_at(120.0, 240.0, 1.0, 100.0, 1.0).round(), 51.0);
        assert_eq!(slider_value_at(-50.0, 240.0, 1.0, 100.0, 1.0), 1.0);
        assert_eq!(slider_value_at(9999.0, 240.0, 1.0, 100.0, 1.0), 100.0);
        // Offsets -40..40 step 1.
        assert_eq!(slider_value_at(120.0, 240.0, -40.0, 40.0, 1.0), 0.0);
        // Degenerate inputs stay finite.
        assert_eq!(slider_value_at(f32::NAN, 240.0, 0.0, 1.0, 0.1), 0.0);
        assert_eq!(slider_value_at(10.0, 0.0, 5.0, 1.0, 1.0), 1.0);
        assert!(slider_value_at(10.0, f32::NAN, 0.0, 1.0, 1.0).is_finite());
    }

    #[test]
    fn slider_thumb_left_maps_value_to_track_fraction() {
        // 80 of 0..100 across a 300 px track (15 px thumb) spans 285 px:
        // 0.8 * 285 = 228, so the thumb centre lands at 235.5 px.
        assert_eq!(slider_thumb_left(80.0, 0.0, 100.0, 300.0, 15.0), 228.0);
        // Value 0 keeps the thumb inside the track (left edge at 0).
        assert_eq!(slider_thumb_left(0.0, 0.0, 100.0, 300.0, 15.0), 0.0);
        // Half way: 0.5 * 285 = 142.5.
        assert_eq!(slider_thumb_left(50.0, 0.0, 100.0, 300.0, 15.0), 142.5);
        // Reversed bounds normalise like slider_value_at.
        assert_eq!(slider_thumb_left(80.0, 100.0, 0.0, 300.0, 15.0), 228.0);
        // Degenerate width stays finite instead of producing NaN.
        assert_eq!(slider_thumb_left(80.0, 0.0, 100.0, 0.0, 15.0), 0.0);
        assert_eq!(slider_thumb_left(80.0, 0.0, 100.0, 300.0, 15.0).max(0.0), 228.0);
    }
}

// -------------------------------------------------------------------------
// Stepper
// -------------------------------------------------------------------------

/// Decimal precision of a step (`0.1` → 1, `1` → 0, `1e-7` → 6).
pub fn step_precision(step: f32) -> u32 {
    if !step.is_finite() {
        return 0;
    }
    let text = format!("{step}");
    if text.contains('e') || text.contains('E') {
        return 6;
    }
    match text.find('.') {
        Some(dot) => (text.len() - dot - 1).min(6) as u32,
        None => 0,
    }
}

/// One clamped, precision-rounded stepper move.
///
/// `direction` is `+1` / `-1` / `0`. A non-finite or non-positive `step` falls back
/// to `1.0`. Non-finite bounds mean “unbounded”; when `min > max`, the CSS order
/// (max then min). Returns `value` unchanged
/// when the move is clamped away, so callers can test for a real change.
pub fn stepper_step(value: f32, min: f32, max: f32, step: f32, direction: i32) -> f32 {
    let step = if step.is_finite() && step > 0.0 {
        step
    } else {
        1.0
    };
    let precision = step_precision(step);
    let factor = 10f32.powi(precision as i32);
    let base = if value.is_finite() { value } else { 0.0 };
    let direction = direction.signum() as f32;
    let mut next = ((base + step * direction) * factor).round() / factor;
    if max.is_finite() {
        next = next.min(max);
    }
    if min.is_finite() {
        next = next.max(min);
    }
    next
}

/// Whether a stepper move would change the value.
pub fn stepper_can_step(value: f32, min: f32, max: f32, step: f32, direction: i32) -> bool {
    stepper_step(value, min, max, step, direction) != value
}

/// Wheel direction: up (`delta_y > 0`, as delivered by gpui-pre on Windows)
/// increases, down decreases, 0 does nothing.
pub fn stepper_direction_for_wheel(delta_y: f32) -> i32 {
    if delta_y > 0.0 {
        1
    } else if delta_y < 0.0 {
        -1
    } else {
        0
    }
}

/// A −/+ stepper: 150×44, `--r-ctrl`, 32 px round buttons.
///
/// `format` renders the value; `min`/`max` may be `f32::NAN` for “unbounded”.
/// The wheel increments/decrements like the `@wheel.prevent` handler.
/// [`stepper_with_width`] at the default 150 px.
pub fn stepper(
    id: impl Into<SharedString>,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    format: impl Fn(f32) -> String + 'static,
    on_change: impl Fn(f32, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    stepper_with_width(
        id,
        value,
        min,
        max,
        step,
        format,
        on_change,
        STEPPER_WIDTH,
        style,
    )
}

/// A ± / wheel stepper with a custom design width (the settings sound picker
/// widens to 210 px for `notify_plat.wav`).
#[allow(clippy::too_many_arguments)]
pub fn stepper_with_width(
    id: impl Into<SharedString>,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    format: impl Fn(f32) -> String + 'static,
    on_change: impl Fn(f32, &mut Window, &mut App) + 'static,
    width_design: f32,
    style: ControlStyle,
) -> impl IntoElement {
    let on_change = Rc::new(on_change);
    let wheel_change = on_change.clone();
    stepper_capsule(
        id.into(),
        width_design,
        stepper_value(style)
            .truncate()
            .whitespace_nowrap()
            .child(format(value)),
        [
            stepper_can_step(value, min, max, step, -1),
            stepper_can_step(value, min, max, step, 1),
        ],
        move |direction, window, cx| {
            on_change(stepper_step(value, min, max, step, direction), window, cx);
        },
        style,
    )
    .on_scroll(move |event, window, cx| {
        let delta = f32::from(event.delta.pixel_delta(px(20.0)).y);
        let direction = stepper_direction_for_wheel(delta);
        if direction == 0 {
            return;
        }
        let next = stepper_step(value, min, max, step, direction);
        if next != value {
            cx.stop_propagation();
            wheel_change(next, window, cx);
        }
    })
}

/// A disabled [`stepper`]: both buttons and the wheel are inert, the capsule
/// dims to 0.45 opacity and the current value stays readable.
pub fn stepper_disabled(
    id: impl Into<SharedString>,
    value: f32,
    format: impl Fn(f32) -> String + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    stepper_capsule(
        id.into(),
        STEPPER_WIDTH,
        stepper_value(style)
            .truncate()
            .whitespace_nowrap()
            .child(format(value)),
        [false, false],
        |_, _, _| {},
        style,
    )
    .opacity(0.45)
    .cursor_default()
}

/// A stepper with a persistent editable value, created with [`TextField::for_stepper`].
///
/// Both buttons remain enabled and pass a direction (`-1` or `1`) to `on_step`.
/// `on_wheel` returns whether it changed the value; only then does the capsule
/// consume the event instead of letting it reach the containing scroll view.
pub fn editable_stepper(
    id: impl Into<SharedString>,
    field: Entity<TextField>,
    on_step: impl Fn(i32, &mut Window, &mut App) + 'static,
    on_wheel: impl Fn(ScrollDelta, &mut Window, &mut App) -> bool + 'static,
    style: ControlStyle,
    window: &Window,
    cx: &App,
) -> gpui::Div {
    let focused = field
        .read(cx)
        .input()
        .read(cx)
        .focus_handle(cx)
        .is_focused(window);
    let value = stepper_value(style)
        .h_full()
        .flex()
        .items_center()
        .child(field);
    stepper_capsule(
        id.into(),
        STEPPER_WIDTH,
        value,
        [true, true],
        on_step,
        style,
    )
    .when(focused, |el| {
        el.border_color(style.color("focus"))
            .shadow(box_shadows(style, "focus-shadow"))
    })
    .on_scroll(move |event, window, cx| {
        if on_wheel(event.delta, window, cx) {
            cx.stop_propagation();
        }
    })
}

fn stepper_capsule(
    id: SharedString,
    width: f32,
    value: impl IntoElement,
    enabled: [bool; 2],
    on_step: impl Fn(i32, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> gpui::Div {
    let tokens = style.tokens();
    let on_step = Rc::new(on_step);
    let decrease = on_step.clone();
    div()
        .flex()
        .items_center()
        .w(style.px(width))
        .h(style.px(STEPPER_HEIGHT))
        .px(style.px(8.0))
        .rounded(style.px(tokens.r_ctrl()))
        .border_1()
        .border_color(tokens.color("ctrl-line"))
        .bg(gradient_or(tokens, "ctrl-bg", tokens.color("card-hi")))
        .shadow(box_shadows(style, "ctrl-shadow"))
        .child(stepper_button(
            ElementId::named_usize(id.clone(), 0),
            LineIconName::Minus,
            enabled[0],
            move |window, cx| decrease(-1, window, cx),
            style,
        ))
        .child(value)
        .child(stepper_button(
            ElementId::named_usize(id, 1),
            LineIconName::Plus,
            enabled[1],
            move |window, cx| on_step(1, window, cx),
            style,
        ))
}

fn stepper_value(style: ControlStyle) -> gpui::Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .text_color(style.tokens().ink())
        .font(font(FONT_BODY))
        .text_size(px(style.font_size(17.0)))
        .line_height(px(style.font_size(17.0) * 1.35))
        .font_weight(FontWeight::BOLD)
        .text_center()
}

fn stepper_button(
    id: ElementId,
    icon: LineIconName,
    enabled: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> AnyElement {
    let tokens = style.tokens();
    let parts = PressParts::default();
    let button = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(style.px(STEPPER_BUTTON))
        .rounded_full()
        .text_color(tokens.ink())
        .child(parts.part(icons::line_icon(icon, style.metrics.s(13.0), tokens.ink())))
        .id(id);
    if enabled {
        let button = button
            .cursor_pointer()
            .hover(|refinement| refinement.bg(solid_background(tokens.color("stepper-hover"))))
            .on_click(move |_, window, cx| on_click(window, cx));
        parts.button(button, style.metrics).into_any_element()
    } else {
        button.cursor_default().opacity(0.35).into_any_element()
    }
}

// -------------------------------------------------------------------------
// Toggle switch
// -------------------------------------------------------------------------

/// Knob x-offset inside the 40×22 track.
pub fn toggle_knob_offset(checked: bool) -> f32 {
    if checked {
        TOGGLE_WIDTH - 2.0 * TOGGLE_BORDER - TOGGLE_INSET - TOGGLE_KNOB
    } else {
        TOGGLE_INSET
    }
}

/// A 40×22 toggle switch with a centred 16 px knob.
///
/// Checked paints the accent track and border; unchecked uses `--toggle-track` /
/// `--toggle-line`. Disabled is 0.45 opacity and inert. The 180 ms knob travel is
/// the [`MotionKind::Hover`] duration; GPUI has no style transitions (module docs).
pub fn toggle_switch(
    id: impl Into<ElementId>,
    checked: bool,
    disabled: bool,
    on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> impl IntoElement {
    let tokens = style.tokens();
    let track = if checked {
        tokens.accent()
    } else {
        tokens.color("toggle-track")
    };
    let border = if checked {
        tokens.accent()
    } else {
        tokens.color("toggle-line")
    };
    let knob = tokens.color("toggle-knob");
    let hover_track = brighten(track, 1.06);
    let offset = toggle_knob_offset(checked);
    let parts = PressParts::default();

    let root = div()
        .relative()
        .flex_none()
        .w(style.px(TOGGLE_WIDTH))
        .h(style.px(TOGGLE_HEIGHT))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(solid_background(track))
        .child(
            // Full-height row + flex centering keeps the knob vertically exact at
            // fractional DPI; only the left inset moves between states.
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .pl(style.px(offset))
                .child(
                    parts.part(
                        div()
                            .flex_none()
                            .size(style.px(TOGGLE_KNOB))
                            .rounded_full()
                            .bg(solid_background(knob))
                            .shadow(vec![
                                BoxShadow::new(
                                    px(0.0),
                                    style.px(1.0),
                                    hsla(Rgba {
                                        r: 16.0 / 255.0,
                                        g: 24.0 / 255.0,
                                        b: 40.0 / 255.0,
                                        a: 0.28,
                                    }),
                                )
                                .blur_radius(style.px(2.0)),
                                BoxShadow::new(
                                    px(0.0),
                                    style.px(1.0),
                                    hsla(Rgba {
                                        r: 1.0,
                                        g: 1.0,
                                        b: 1.0,
                                        a: 0.85,
                                    }),
                                )
                                .inset(),
                            ]),
                    ),
                ),
        );

    if disabled {
        return root
            .id(id)
            .cursor_default()
            .opacity(0.45)
            .into_any_element();
    }

    let root = root
        .id(id)
        .cursor_pointer()
        .hover(move |refinement| refinement.bg(solid_background(hover_track)))
        .on_click(move |_, window, cx| on_change(!checked, window, cx));
    parts.button(root, style.metrics).into_any_element()
}

// -------------------------------------------------------------------------
// State chip
// -------------------------------------------------------------------------

/// Chip colour: charging always wins with `ink-good`, otherwise the caller colour.
pub fn state_chip_color(charging: bool, fallback: Rgba, good: Rgba) -> Rgba {
    if charging { good } else { fallback }
}

/// A device state label.
///
/// Bold 15 px `--font-body` text; `charging` forces the `--ink-good` colour and
/// prefixes the bolt glyph, otherwise `color` is used (the caller resolves
/// `ok`/`sleep`/`absent`/`error` from the device state).
#[cfg(test)]
pub fn state_chip(
    state_text: impl Into<SharedString>,
    charging: bool,
    color: Rgba,
    style: ControlStyle,
) -> impl IntoElement {
    let tokens = style.tokens();
    let resolved = state_chip_color(charging, color, tokens.color("ink-good"));
    let mut chip = div()
        .flex()
        .items_center()
        .gap(style.px(4.0))
        .font(font(FONT_BODY))
        .text_size(px(style.font_size(15.0)))
        .line_height(px(style.font_size(15.0)))
        .font_weight(FontWeight::BOLD)
        .text_color(resolved)
        .whitespace_nowrap();
    if charging {
        chip = chip.child(icons::line_icon(
            LineIconName::Bolt,
            style.metrics.s(11.0),
            resolved,
        ));
    }
    chip.child(state_text.into())
}

// -------------------------------------------------------------------------
// Fold section
// -------------------------------------------------------------------------

/// Row sizing shared by [`fold_section`] and [`setting_row`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowSize {
    /// Card-level row: 64 px tall, 18 px bold label.
    Row,
    /// Sub-row inside a fold: 48 px tall, 15 px bold label.
    Sub,
}

/// Hint colour tone (`hintTone`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HintTone {
    /// `--ink-3`.
    Muted,
    /// `--low` (errors).
    Low,
}

/// Resolve a hint colour.
pub fn hint_color(tokens: &Tokens, tone: HintTone) -> Rgba {
    match tone {
        HintTone::Muted => tokens.ink3(),
        HintTone::Low => tokens.low(),
    }
}

/// Fold header height (40 px sub, 64 px row).
pub fn fold_head_height(size: RowSize) -> f32 {
    match size {
        RowSize::Row => 64.0,
        RowSize::Sub => 40.0,
    }
}

/// Fold body left padding (34 px row, 32 px sub).
pub fn fold_body_padding(size: RowSize) -> f32 {
    match size {
        RowSize::Row => 34.0,
        RowSize::Sub => 32.0,
    }
}

/// Menu-toggle Lottie progress for a fold (`0.0` closed, `1.0` open).
pub fn fold_menu_progress(expanded: bool) -> f32 {
    if expanded { 1.0 } else { 0.0 }
}

/// A collapsible settings section.
///
/// The header carries the animated menu icon (progress `0.0`/`1.0`),
/// the title and a right-aligned `收起` / `展开设置` hint. The body is rendered
/// only while expanded: v1 has no height animation. Disabled folds are inert at
/// 0.45 opacity.
pub fn fold_section(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    expanded: bool,
    disabled: bool,
    size: RowSize,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    child: impl IntoElement,
    style: ControlStyle,
) -> impl IntoElement {
    fold_section_with_progress(
        id,
        title,
        expanded,
        disabled,
        size,
        fold_menu_progress(expanded),
        on_toggle,
        child,
        style,
    )
}

/// [`fold_section`] with a caller-sampled menu progress (`0.0..=1.0`).
pub fn fold_section_with_progress(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    expanded: bool,
    disabled: bool,
    size: RowSize,
    menu_progress: f32,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    child: impl IntoElement,
    style: ControlStyle,
) -> impl IntoElement {
    let tokens = style.tokens();
    let head_height = fold_head_height(size);
    let title_size = match size {
        RowSize::Row => 18.0,
        RowSize::Sub => 15.0,
    };
    let icon_size = match size {
        RowSize::Row => 20.0,
        RowSize::Sub => 18.0,
    };
    let body_padding = fold_body_padding(size);
    let hint_text = if disabled {
        "已关闭"
    } else if expanded {
        "收起"
    } else {
        "展开设置"
    };
    let hint_size = match size {
        RowSize::Row => 13.0,
        RowSize::Sub => 12.5,
    };
    let progress = if menu_progress.is_finite() {
        menu_progress.clamp(0.0, 1.0)
    } else {
        fold_menu_progress(expanded)
    };

    let head = div()
        .flex()
        .items_center()
        .gap(style.px(10.0))
        .w_full()
        .h(style.px(head_height))
        .pl(style.px(4.0))
        .pr(style.px(12.0))
        .text_color(tokens.ink())
        .font(font(FONT_BODY))
        .text_size(px(style.font_size(title_size)))
        .line_height(px(style.font_size(title_size)))
        .font_weight(FontWeight::BOLD)
        .child(settings_menu_icon(
            style.px(icon_size),
            tokens.ink(),
            progress,
        ))
        .child(div().child(title.into()))
        .child(
            div()
                .ml_auto()
                .text_color(tokens.ink3())
                .text_size(px(style.font_size(hint_size)))
                .line_height(px(style.font_size(hint_size)))
                .font_weight(FontWeight::NORMAL)
                .child(hint_text),
        )
        .id(id);

    let head = if disabled {
        head.cursor_default()
    } else {
        head.cursor_pointer().on_click(on_toggle)
    };

    div()
        .border_t_1()
        .border_color(tokens.card_line())
        .mt(style.px(2.0))
        .pt(style.px(2.0))
        .when(disabled, |el| el.opacity(0.45))
        .child(head)
        .when(expanded && !disabled, |el| {
            el.child(
                div()
                    .pt(style.px(4.0))
                    .pl(style.px(body_padding))
                    .child(child),
            )
        })
}

// -------------------------------------------------------------------------
// Setting row
// -------------------------------------------------------------------------

/// Callbacks fired when a settings row is hovered (`hover-start` / `hover-end`).
#[derive(Clone)]
pub struct HoverHooks {
    start: Rc<dyn Fn(&mut Window, &mut App)>,
    end: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl HoverHooks {
    /// Build the pair.
    pub fn new(
        start: impl Fn(&mut Window, &mut App) + 'static,
        end: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            start: Rc::new(start),
            end: Rc::new(end),
        }
    }
}

/// Setting row height (64 px row, 48 px sub).
pub fn setting_row_height(size: RowSize) -> f32 {
    match size {
        RowSize::Row => 64.0,
        RowSize::Sub => 48.0,
    }
}

/// A settings row: label + optional hint on the left, control right.
///
/// `hover` mirrors the `pointerenter` / `pointerleave` preview hooks.
pub fn setting_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    hint: Option<&str>,
    hint_tone: HintTone,
    size: RowSize,
    control: impl IntoElement,
    hover: Option<HoverHooks>,
    style: ControlStyle,
) -> impl IntoElement {
    let tokens = style.tokens();
    let height = setting_row_height(size);
    let (label_size, hint_size, gap) = match size {
        RowSize::Row => (18.0, 15.0, 16.0),
        // `.row--sub .row__label` 17 px / hint 14 px.
        RowSize::Sub => (17.0, 14.0, 12.0),
    };

    let text_block = div()
        .flex()
        .flex_col()
        .gap(style.px(match size {
            RowSize::Row => 8.0,
            RowSize::Sub => 6.0,
        }))
        .min_w(px(0.0))
        .child(
            div()
                .text_color(tokens.ink())
                .font(font(FONT_BODY))
                .text_size(px(style.font_size(label_size)))
                .line_height(px(style.font_size(label_size)))
                .font_weight(FontWeight::BOLD)
                .whitespace_nowrap()
                .child(label.into()),
        )
        .when_some(hint, |el, hint| {
            el.child(
                div()
                    .overflow_hidden()
                    .text_color(hint_color(tokens, hint_tone))
                    .font(font(FONT_BODY))
                    .text_size(px(style.font_size(hint_size)))
                    .line_height(px(style.font_size(hint_size)))
                    .child(SharedString::from(hint)),
            )
        });

    let mut row = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(style.px(gap))
        .w_full()
        .h(style.px(height))
        .child(text_block)
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_end()
                .gap(style.px(10.0))
                .child(control),
        )
        .id(id);

    if let Some(hooks) = hover {
        row = row.on_hover(move |hovered, window, cx| {
            if *hovered {
                (hooks.start)(window, cx);
            } else {
                (hooks.end)(window, cx);
            }
        });
    }
    row
}

// -------------------------------------------------------------------------
// Text field
// -------------------------------------------------------------------------

/// A VXE-styled single-line text field backed by `gpui-base`'s
/// [`InputState`] editing engine.
///
/// Create it as a view entity and render it where needed:
///
/// ```ignore
/// let field = cx.new(|cx| text_field(window, cx, "搜索…",
///     |text, _, _| { /* on_change */ },
///     |text, _, _| { /* Enter */ },
///     ControlStyle::dark()));
/// div().child(field)
/// ```
///
/// `on_change` fires on [`InputEvent::Change`]; submitting (Enter) fires
/// `on_submit`. Programmatic [`TextField::set_value`] deliberately stays silent,
/// exactly like `InputState::set_value`. Placeholder, caret, selection, focus ring
/// and disabled opacity are taken from the VXE tokens; the wrapper owns the
/// `--ctrl-bg` frame and the input itself paints no background.
pub struct TextField {
    input: Entity<InputState>,
    style: ControlStyle,
    disabled: bool,
    presentation: TextFieldPresentation,
    /// Fires on focus loss (settings commit-on-blur); set through
    /// [`TextField::with_on_blur`].
    on_blur: Rc<std::cell::RefCell<Option<Rc<dyn Fn(&str, &mut Window, &mut App)>>>>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextFieldPresentation {
    Framed,
    Bare,
    StepperValue,
    /// Centered text in an accent-bordered, transparent frame (diagnostic model input).
    CenteredAccent,
}

/// Build a [`TextField`] view entity (`cx.new(|cx| text_field(...))`).
pub fn text_field(
    window: &mut Window,
    cx: &mut Context<TextField>,
    placeholder: impl Into<SharedString>,
    on_change: impl Fn(&str, &mut Window, &mut App) + 'static,
    on_submit: impl Fn(&str, &mut Window, &mut App) + 'static,
    style: ControlStyle,
) -> TextField {
    TextField::new(window, cx, placeholder, on_change, on_submit, style)
}

impl TextField {
    /// Construct the field state (prefer [`text_field`] for symmetry).
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        placeholder: impl Into<SharedString>,
        on_change: impl Fn(&str, &mut Window, &mut App) + 'static,
        on_submit: impl Fn(&str, &mut Window, &mut App) + 'static,
        style: ControlStyle,
    ) -> Self {
        let editor_style = input_editor_style(style);
        let placeholder = placeholder.into();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx)
                .placeholder(placeholder)
                .submit_on_enter(true);
            state.set_editor_style(editor_style);
            state.set_editor_paddings(Edges::all(px(0.0)));
            state
        });

        let on_change: Rc<dyn Fn(&str, &mut Window, &mut App)> = Rc::new(on_change);
        let on_submit: Rc<dyn Fn(&str, &mut Window, &mut App)> = Rc::new(on_submit);
        let on_blur: Rc<std::cell::RefCell<Option<Rc<dyn Fn(&str, &mut Window, &mut App)>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let blur_handler = on_blur.clone();
        let subscription = cx.subscribe_in(&input, window, {
            let on_change = on_change.clone();
            let on_submit = on_submit.clone();
            move |_this, input: &Entity<InputState>, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let text = input.read(cx).value();
                    (on_change)(text.as_ref(), window, cx);
                }
                InputEvent::PressEnter {
                    secondary: false, ..
                } => {
                    let text = input.read(cx).value();
                    (on_submit)(text.as_ref(), window, cx);
                }
                InputEvent::Blur => {
                    cx.notify();
                    if let Some(handler) = blur_handler.borrow().as_ref() {
                        let text = input.read(cx).value();
                        handler(text.as_ref(), window, cx);
                    }
                }
                InputEvent::Focus => cx.notify(),
                _ => {}
            }
        });

        Self {
            input,
            style,
            disabled: false,
            presentation: TextFieldPresentation::Framed,
            on_blur,
            _subscriptions: vec![subscription],
        }
    }

    /// Borderless compact variant used inside popover search rows.
    pub fn with_bare(mut self) -> Self {
        self.presentation = TextFieldPresentation::Bare;
        self
    }

    /// Use the containing stepper's frame and typography, with centered input text.
    pub fn for_stepper(mut self, cx: &mut Context<Self>) -> Self {
        self.presentation = TextFieldPresentation::StepperValue;
        self.input
            .update(cx, |input, cx| input.set_text_align(TextAlign::Center, cx));
        self
    }

    /// Centered text in an accent-bordered field with no fill (diagnostic model input).
    pub fn with_centered_accent(mut self, cx: &mut Context<Self>) -> Self {
        self.presentation = TextFieldPresentation::CenteredAccent;
        self.input
            .update(cx, |input, cx| input.set_text_align(TextAlign::Center, cx));
        self
    }

    /// The underlying editing engine.
    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    /// Current text.
    pub fn value(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
    }

    /// Replace the text without firing `on_change` (matches `InputState::set_value`).
    pub fn set_value(
        &mut self,
        value: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = value.into();
        self.input
            .update(cx, |state, cx| state.set_value(value, window, cx));
        cx.notify();
    }

    /// Enable / disable editing and paint the 0.45 disabled opacity.
    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.disabled = disabled;
        self.input
            .update(cx, |state, cx| state.set_disabled(disabled, cx));
        cx.notify();
    }

    /// Install a focus-loss handler (commit-on-blur settings fields).
    pub fn with_on_blur(self, handler: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        *self.on_blur.borrow_mut() = Some(Rc::new(handler));
        self
    }

    /// Focus the editor.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.input.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    }

    pub fn set_style(&mut self, style: ControlStyle, cx: &mut Context<Self>) {
        if self.style != style {
            self.style = style;
            self.input.update(cx, |input, _| {
                input.set_editor_style(input_editor_style(style))
            });
            cx.notify();
        }
    }

    /// The style context used to paint this field.
    pub fn style(&self) -> ControlStyle {
        self.style
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = self.style;
        let disabled = self.disabled;
        let handle = self.input.read(cx).focus_handle(cx);
        let editor = div()
            .flex()
            .items_center()
            .w_full()
            .overflow_hidden()
            .when(disabled, |el| el.opacity(0.45));
        let editor = if self.presentation == TextFieldPresentation::StepperValue {
            editor.h_full()
        } else {
            let tokens = style.tokens();
            let bare = self.presentation == TextFieldPresentation::Bare;
            let mut editor = editor
                .font(font(FONT_BODY))
                .line_height(px(style.font_size(15.0) * 1.4))
                .text_color(tokens.ink());
            if bare {
                editor.h_full().text_size(px(style.font_size(11.9)))
            } else {
                let accent_frame = self.presentation == TextFieldPresentation::CenteredAccent;
                let (border, shadow) = if accent_frame {
                    (
                        tokens.color("accent"),
                        if handle.is_focused(window) {
                            box_shadows(style, "focus-shadow")
                        } else {
                            Vec::new()
                        },
                    )
                } else if handle.is_focused(window) {
                    (tokens.color("focus"), box_shadows(style, "focus-shadow"))
                } else {
                    (tokens.color("ctrl-line"), box_shadows(style, "ctrl-shadow"))
                };
                editor = editor
                    .h(style.px(TEXT_FIELD_HEIGHT))
                    .px(style.px(12.0))
                    .rounded(style.px(tokens.r_ctrl()))
                    .border_1()
                    .border_color(border)
                    .when(!accent_frame, |el| {
                        el.bg(gradient_or(tokens, "ctrl-bg", tokens.color("card-hi")))
                    })
                    .shadow(shadow)
                    .text_size(px(style.font_size(15.0)));
                editor
            }
        };

        editor
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if !disabled {
                    handle.focus(window, cx);
                }
            })
            .child(Input::new(&self.input))
    }
}

fn input_editor_style(style: ControlStyle) -> InputEditorStyle {
    let tokens = style.tokens();
    // `InputEditorStyle::resolved` treats a fully transparent colour as "unset"
    // and substitutes the gpui-base palette; a sliver of alpha keeps our frame
    // visible through the editor instead of painting its own background.
    let invisible = Hsla {
        a: 0.001,
        ..Hsla::transparent_black()
    };
    InputEditorStyle {
        foreground: tokens.ink().into(),
        muted_foreground: tokens.ink4().into(),
        background: invisible,
        border: invisible,
        selection: Hsla::from(tokens.accent()).alpha(0.30),
        caret: tokens.accent().into(),
        ..Default::default()
    }
}

// -------------------------------------------------------------------------
// Token value parsing (gradients / shadows)
// -------------------------------------------------------------------------

/// A two-stop CSS linear gradient in design pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct GradientSpec {
    /// CSS angle in degrees (`180deg` → `180.0`).
    angle: f32,
    from: Rgba,
    to: Rgba,
}

impl GradientSpec {
    fn background(self) -> Background {
        linear_gradient(
            self.angle,
            linear_color_stop(self.from, 0.0),
            linear_color_stop(self.to, 1.0),
        )
    }
}

/// One CSS box shadow in design pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ShadowSpec {
    inset: bool,
    x: f32,
    y: f32,
    blur: f32,
    spread: f32,
    color: Rgba,
}

impl ShadowSpec {
    fn to_gpui(self, zoom: f32) -> BoxShadow {
        let mut shadow = BoxShadow::new(px(self.x * zoom), px(self.y * zoom), hsla(self.color));
        shadow.blur_radius = px(self.blur * zoom);
        shadow.spread_radius = px(self.spread * zoom);
        shadow.inset = self.inset;
        shadow
    }
}

fn hsla(color: Rgba) -> Hsla {
    color.into()
}

fn brighten(color: Rgba, factor: f32) -> Rgba {
    Rgba {
        r: (color.r * factor).min(1.0),
        g: (color.g * factor).min(1.0),
        b: (color.b * factor).min(1.0),
        a: color.a,
    }
}

fn with_alpha(color: Rgba, alpha: f32) -> Rgba {
    Rgba {
        a: alpha.clamp(0.0, 1.0),
        ..color
    }
}

fn token_gradient(tokens: &Tokens, name: &str) -> Option<GradientSpec> {
    parse_linear_gradient(tokens.raw(name)?)
}

fn gradient_or(tokens: &Tokens, name: &str, fallback: Rgba) -> Background {
    token_gradient(tokens, name)
        .map(GradientSpec::background)
        .unwrap_or_else(|| solid_background(fallback))
}

fn parse_shadow_token(tokens: &Tokens, name: &str) -> Vec<ShadowSpec> {
    tokens.raw(name).map(parse_shadow_list).unwrap_or_default()
}

fn parse_linear_gradient(text: &str) -> Option<GradientSpec> {
    let inner = text
        .trim()
        .strip_prefix("linear-gradient(")?
        .strip_suffix(')')?;
    let parts = split_top_level(inner, ',');
    if parts.len() < 2 {
        return None;
    }
    let (angle, stop_start) = match parts[0]
        .trim()
        .strip_suffix("deg")
        .and_then(|value| value.trim().parse::<f32>().ok())
    {
        Some(angle) => (angle, 1),
        None => (180.0, 0),
    };
    let stops = &parts[stop_start..];
    if stops.len() < 2 {
        return None;
    }
    let from = parse_color_stop(stops[0])?;
    let to = parse_color_stop(stops[stops.len() - 1])?;
    Some(GradientSpec { angle, from, to })
}

fn parse_color_stop(text: &str) -> Option<Rgba> {
    let text = text.trim();
    if let Some(space) = text.rfind(' ')
        && text[space + 1..].ends_with('%')
    {
        return parse_css_color(text[..space].trim());
    }
    parse_css_color(text)
}

fn parse_shadow_list(text: &str) -> Vec<ShadowSpec> {
    split_top_level(text, ',')
        .into_iter()
        .filter_map(parse_shadow)
        .collect()
}

fn parse_shadow(text: &str) -> Option<ShadowSpec> {
    let mut rest = text.trim();
    let inset = rest.starts_with("inset ");
    if inset {
        rest = rest["inset ".len()..].trim();
    }
    let color_start = rest
        .find("rgba(")
        .or_else(|| rest.find("rgb("))
        .or_else(|| rest.find('#'))?;
    let (geometry, color_text) = rest.split_at(color_start);
    let color = parse_css_color(color_text.trim())?;
    let numbers: Vec<f32> = geometry
        .split_whitespace()
        .map(|token| {
            token
                .strip_suffix("px")
                .unwrap_or(token)
                .trim()
                .parse::<f32>()
        })
        .collect::<Result<_, _>>()
        .ok()?;
    if numbers.len() < 3 {
        return None;
    }
    Some(ShadowSpec {
        inset,
        x: numbers[0],
        y: numbers[1],
        blur: numbers[2],
        spread: numbers.get(3).copied().unwrap_or(0.0),
        color,
    })
}

// -------------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn dark() -> ControlStyle {
        ControlStyle::dark()
    }

    #[test]
    fn pill_switch_keeps_the_current_theme_without_hover() {
        for style in [ControlStyle::light(), ControlStyle::dark()] {
            let soft = variant_paint(style, PillButtonVariant::Soft, false);
            for hovered in [false, true] {
                assert_eq!(
                    variant_paint(style, PillButtonVariant::Switch, hovered),
                    soft
                );
            }
            assert_ne!(
                variant_paint(style, PillButtonVariant::Caption, true),
                variant_paint(style, PillButtonVariant::Caption, false)
            );
        }
    }

    #[test]
    fn pill_cta_matches_the_current_control_palette() {
        for style in [ControlStyle::light(), ControlStyle::dark()] {
            assert_eq!(style.color("cta-fg"), style.color("ink"));
            assert_eq!(
                style.background("cta-bg", "ink"),
                style.background("ctrl-bg", "card-hi")
            );
            assert_eq!(style.color("cta-line"), style.color("ctrl-line"));
        }
    }

    #[test]
    fn pill_metrics_match_the_vue_sizes() {
        let sm = button_metrics(ButtonSize::Sm);
        assert_eq!(
            (sm.height, sm.padding_x, sm.font_size, sm.icon_size),
            (34.0, 16.0, 13.0, 13.0)
        );
        assert_eq!(sm.min_width, Some(108.0));
        let md = button_metrics(ButtonSize::Md);
        assert_eq!(
            (md.height, md.padding_x, md.font_size, md.icon_size),
            (40.0, 18.0, 15.0, 16.0)
        );
        assert_eq!(md.min_width, None);
        let lg = button_metrics(ButtonSize::Lg);
        assert_eq!(
            (lg.height, lg.padding_x, lg.font_size, lg.icon_size),
            (44.0, 22.0, 18.0, 18.0)
        );
        assert_eq!(lg.min_width, None);
    }

    #[test]
    fn settings_small_pills_override_only_the_scoped_dimensions() {
        let settings = button_metrics(ButtonSize::SettingsSm);
        assert_eq!(
            (settings.min_width, settings.height, settings.font_size),
            (Some(128.0), 34.0, 15.0)
        );
        assert_eq!(button_metrics(ButtonSize::Sm).min_width, Some(108.0));
    }

    #[test]
    fn pill_variants_resolve_text_and_border_colours() {
        let style = dark();
        let tokens = style.tokens();
        let primary = variant_paint(style, PillButtonVariant::Primary, false);
        assert_eq!(primary.text, tokens.accent_fg());
        assert_eq!(primary.border, Rgba::default());
        assert_eq!(primary.shadows.len(), 1);
        assert!(primary.shadows[0].inset);

        for variant in [PillButtonVariant::Dark, PillButtonVariant::Soft] {
            let paint = variant_paint(style, variant, false);
            assert_eq!(paint.text, tokens.ink(), "{variant:?}");
            assert_eq!(paint.border, tokens.color("ctrl-line"), "{variant:?}");
            assert!(!paint.shadows.is_empty(), "{variant:?}");
        }

        let ghost = variant_paint(style, PillButtonVariant::Ghost, false);
        assert_eq!(ghost.text, tokens.ink());
        assert_eq!(ghost.border, Rgba::default());
        assert!(ghost.shadows.is_empty());

        let danger = variant_paint(style, PillButtonVariant::Danger, false);
        assert_eq!(danger.text, tokens.color("ink-low"));
        assert!((danger.border.a - 0.24).abs() < 1e-6);

        let disabled = disabled_primary_paint(style);
        assert_eq!(disabled.text, tokens.color("muted"));
        assert_eq!(disabled.border, tokens.color("ctrl-line"));
        assert!(disabled.shadows.is_empty());
    }

    #[test]
    fn icon_button_hover_paints_follow_the_css_rules() {
        let style = dark();
        let tokens = style.tokens();
        let base = variant_paint(style, PillButtonVariant::Primary, false);
        let hover = variant_paint(style, PillButtonVariant::Primary, true);
        assert_ne!(base.background, hover.background);
        let brightened = brighten(tokens.accent(), 1.06);
        assert_eq!(brightened.a, tokens.accent().a);
        assert!(brightened.r >= tokens.accent().r);
        assert_eq!(hover.text, tokens.accent_fg());

        let soft = variant_paint(style, PillButtonVariant::Soft, false);
        let soft_hover = variant_paint(style, PillButtonVariant::Soft, true);
        assert_ne!(soft.background, soft_hover.background);
        assert_eq!(soft_hover.border, tokens.color("ctrl-line-hover"));
        assert_ne!(soft.shadows, soft_hover.shadows);

        let ghost = variant_paint(style, PillButtonVariant::Ghost, true);
        assert_eq!(ghost.border, Rgba::default());
        assert!(ghost.shadows.is_empty());
        assert_eq!(ghost.text, tokens.ink());
    }

    #[test]
    fn control_gradients_parse_in_both_themes() {
        let dark_style = dark();
        let dark_gradient = token_gradient(dark_style.tokens(), "ctrl-bg").expect("ctrl-bg");
        assert_eq!(dark_gradient.angle, 180.0);
        assert!((dark_gradient.from.a - 0.16).abs() < 1e-6);
        assert!((dark_gradient.to.a - 0.09).abs() < 1e-6);
        assert_eq!(dark_gradient.from.r, 1.0);

        let light_style = ControlStyle::light();
        let light_gradient = token_gradient(light_style.tokens(), "ctrl-bg").expect("ctrl-bg");
        assert!((light_gradient.from.a - 0.64).abs() < 1e-6);
        assert!((light_gradient.to.a - 0.52).abs() < 1e-6);
        assert_ne!(dark_gradient, light_gradient);

        let seg = token_gradient(dark_style.tokens(), "seg-on-bg").expect("seg-on-bg");
        assert_eq!(seg.angle, 180.0);
        assert!(token_gradient(dark_style.tokens(), "nope").is_none());
        assert!(token_gradient(dark_style.tokens(), "accent").is_none());
    }

    #[test]
    fn photo_card_and_header_tokens_keep_their_alpha_in_both_themes() {
        for (style, top, bottom, shadow) in [
            (ControlStyle::dark(), 0.14, 0.08, 0.14),
            (ControlStyle::light(), 0.86, 0.70, 0.72),
        ] {
            let tokens = style.tokens();
            let photo = token_gradient(tokens, "pcard-bg").expect("photo card gradient");
            assert_eq!(
                (photo.angle, photo.from.a, photo.to.a),
                (180.0, top, bottom)
            );
            let shadows = style.shadows("card-shadow");
            assert_eq!(shadows.len(), 1);
            assert!(shadows[0].inset);
            assert_eq!(shadows[0].color.a, shadow);
            let caption = variant_paint(style, PillButtonVariant::Caption, false);
            assert_eq!(caption.text, tokens.ink3());
        }
    }

    #[test]
    fn shadow_tokens_parse_inset_multi_and_hex() {
        let style = dark();
        let tokens = style.tokens();
        let ctrl = parse_shadow_token(tokens, "ctrl-shadow");
        assert_eq!(ctrl.len(), 1);
        assert!(ctrl[0].inset);
        assert_eq!((ctrl[0].x, ctrl[0].y, ctrl[0].blur), (0.0, 1.0, 0.0));

        let seg_on = parse_shadow_token(tokens, "seg-on-shadow");
        assert_eq!(seg_on.len(), 2);
        assert!(!seg_on[0].inset);
        assert_eq!((seg_on[0].x, seg_on[0].y, seg_on[0].blur), (0.0, 2.0, 6.0));
        assert!(seg_on[1].inset);

        let focus = parse_shadow_token(tokens, "focus-shadow");
        assert_eq!(focus.len(), 2);
        assert_eq!(focus[0].spread, 3.0);

        let light = ControlStyle::light();
        let light_on = parse_shadow_token(light.tokens(), "seg-on-shadow");
        assert_eq!(light_on.len(), 2);
        assert_eq!(light_on[1].color.a, 1.0, "#fff hex stop");

        assert_eq!(parse_css_color("rgba(255, 255, 255, 12%)").unwrap().a, 0.12);
        assert_eq!(parse_css_color("#4f97ee").unwrap().b, 238.0 / 255.0);
        assert_eq!(parse_css_color("nope"), None);
        assert!(parse_shadow_list("").is_empty());
    }

    #[test]
    fn stepper_clamps_rounds_and_formats() {
        assert_eq!(stepper_step(10.0, 0.0, 20.0, 1.0, 1), 11.0);
        assert_eq!(stepper_step(10.0, 0.0, 20.0, 1.0, -1), 9.0);
        assert_eq!(stepper_step(20.0, 0.0, 20.0, 1.0, 1), 20.0);
        assert_eq!(stepper_step(0.0, 0.0, 20.0, 1.0, -1), 0.0);
        assert!(!stepper_can_step(0.0, 0.0, 20.0, 1.0, -1));
        assert!(stepper_can_step(0.0, 0.0, 20.0, 1.0, 1));

        assert!((stepper_step(0.3, 0.0, 1.0, 0.1, -1) - 0.2).abs() < 1e-6);
        assert!((stepper_step(1.0, 0.0, 1.0, 0.1, 1) - 1.0).abs() < 1e-6);
        assert!((stepper_step(2.0, f32::NAN, f32::NAN, 0.5, 1) - 2.5).abs() < 1e-6);
        assert_eq!(stepper_step(5.0, 10.0, 0.0, 1.0, 0), 10.0);
        assert_eq!(stepper_step(5.0, 0.0, 20.0, f32::NAN, 1), 6.0);
        assert_eq!(stepper_step(5.0, 0.0, 20.0, 0.0, 1), 6.0);

        assert_eq!(step_precision(0.1), 1);
        assert_eq!(step_precision(0.25), 2);
        assert_eq!(step_precision(1.0), 0);
        assert_eq!(step_precision(1e-7), 6);

        // gpui-pre on Windows reports wheel-up as positive delta.y (events.rs:578).
        assert_eq!(stepper_direction_for_wheel(12.0), 1);
        assert_eq!(stepper_direction_for_wheel(-12.0), -1);
        assert_eq!(stepper_direction_for_wheel(0.0), 0);
        assert_eq!(interaction_motion().duration_ms, CONTROL_TRANSITION_MS);
    }

    #[test]
    fn toggle_geometry_matches_the_40_by_22_track() {
        assert_eq!(
            (TOGGLE_WIDTH, TOGGLE_HEIGHT, TOGGLE_KNOB),
            (40.0, 22.0, 16.0)
        );
        assert_eq!(toggle_knob_offset(false), 2.0);
        assert_eq!(toggle_knob_offset(true), 20.0);
        assert_eq!(toggle_knob_offset(true) - toggle_knob_offset(false), 18.0);
        assert_eq!(
            TOGGLE_KNOB + 2.0 * (TOGGLE_BORDER + TOGGLE_INSET),
            TOGGLE_HEIGHT
        );
        assert_eq!(
            2.0 * TOGGLE_BORDER + toggle_knob_offset(true) + TOGGLE_KNOB + TOGGLE_INSET,
            TOGGLE_WIDTH
        );
    }

    #[test]
    fn toggle_track_colours_switch_with_checked() {
        let style = dark();
        let tokens = style.tokens();
        let checked = tokens.accent();
        let unchecked = tokens.color("toggle-track");
        assert_ne!(checked, unchecked);
        assert_eq!(brighten(checked, 1.06).a, checked.a);
        assert!(brighten(checked, 1.06).r >= checked.r);
        assert_eq!(tokens.color("toggle-knob").a, 1.0);
    }

    #[test]
    fn settings_menu_ink_matches_vue_at_both_animation_endpoints() {
        let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(()));
        // Menu animation: measure the 32×32 composition at 4×, including its round caps.
        for (progress, expected) in [(0.0, [28, 38, 100, 91]), (1.0, [37, 38, 91, 91])] {
            let image = renderer
                .render_single_frame(settings_menu_svg(progress).as_bytes(), 2.0)
                .expect("settings menu SVG should rasterize");
            let side = 128;
            assert_eq!(
                image.size(0),
                size(gpui::DevicePixels(128), gpui::DevicePixels(128))
            );
            let mut ink = [side, side, 0, 0];
            for (i, pixel) in image
                .as_bytes(0)
                .expect("one frame")
                .chunks_exact(4)
                .enumerate()
            {
                if pixel[3] >= 128 {
                    let (x, y) = (i % side, i / side);
                    ink = [
                        ink[0].min(x),
                        ink[1].min(y),
                        ink[2].max(x + 1),
                        ink[3].max(y + 1),
                    ];
                }
            }
            assert!(
                ink.into_iter()
                    .zip(expected)
                    .all(|(actual, expected)| actual.abs_diff(expected) <= 1),
                "progress {progress}: expected ink bounds near {expected:?}, got {ink:?}"
            );
        }
    }

    #[test]
    fn segmented_selection_and_expander_helpers() {
        let options = [
            SegmentedOption::new("average", "设备平均值"),
            SegmentedOption::new("device", "自选设备").expandable(),
            SegmentedOption::new("min", "最低电量"),
        ];
        assert!(options[0].is_active("average"));
        assert!(!options[1].is_active("average"));
        assert!(options[1].expandable);
        assert_eq!(options[1].expand_progress(Some("device")), 1.0);
        assert_eq!(options[1].expand_progress(None), 0.0);
        assert_eq!(options[1].expand_progress(Some("average")), 0.0);
        assert_eq!(segmented_expand_progress(Some("x"), "x"), 1.0);
        assert_eq!(segmented_expand_progress(None, "x"), 0.0);

        let tokens = dark().tokens();
        assert_eq!(segmented_item_radius(tokens.r_ctrl()), 9.0);
        assert_eq!(segmented_item_radius(2.0), 0.0);
    }

    #[test]
    fn segmented_preview_variants_carry_their_payload() {
        let tray = SegmentedPreview::Tray {
            kind: TrayStyleIcon::Ring,
            level: 42.0,
        };
        let device = SegmentedPreview::Device(DeviceIconName::Gamepad);
        assert_ne!(tray, device);
        let option = SegmentedOption::new("ring", "圆环").with_preview(tray);
        assert_eq!(option.preview, Some(tray));
        assert!(matches!(
            option.preview,
            Some(SegmentedPreview::Tray {
                kind: TrayStyleIcon::Ring,
                ..
            })
        ));
        assert_eq!(option.label.as_ref(), "圆环");
    }

    #[test]
    fn state_chip_charging_wins() {
        let fallback = Rgba {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        };
        let good = Rgba {
            r: 0.0,
            g: 1.0,
            b: 0.0,
            a: 1.0,
        };
        assert_eq!(state_chip_color(false, fallback, good), fallback);
        assert_eq!(state_chip_color(true, fallback, good), good);
        let tokens = dark().tokens();
        assert_eq!(
            state_chip_color(true, tokens.ink4(), tokens.color("ink-good")),
            tokens.color("ink-good")
        );
    }

    #[test]
    fn fold_progress_heights_and_body_padding() {
        assert_eq!(fold_menu_progress(false), 0.0);
        assert_eq!(fold_menu_progress(true), 1.0);
        assert_eq!(fold_head_height(RowSize::Row), 64.0);
        assert_eq!(fold_head_height(RowSize::Sub), 40.0);
        assert_eq!(fold_body_padding(RowSize::Row), 34.0);
        assert_eq!(fold_body_padding(RowSize::Sub), 32.0);
        assert_eq!(setting_row_height(RowSize::Row), 64.0);
        assert_eq!(setting_row_height(RowSize::Sub), 48.0);
    }

    #[test]
    fn setting_row_hint_tones_use_ink3_and_low() {
        let tokens = dark().tokens();
        assert_eq!(hint_color(tokens, HintTone::Muted), tokens.ink3());
        assert_eq!(hint_color(tokens, HintTone::Low), tokens.low());
        assert_ne!(
            hint_color(tokens, HintTone::Muted),
            hint_color(tokens, HintTone::Low)
        );
        assert_eq!(RowSize::Sub, RowSize::Sub);
        assert_ne!(RowSize::Row, RowSize::Sub);
    }

    #[test]
    fn icon_button_geometry_is_44_with_an_18px_glyph() {
        assert_eq!(ICON_BUTTON_SIZE, 44);
        assert_eq!(icon_button_icon_size(44.0), 18.0);
        assert_eq!(icon_button_icon_size(24.0), 12.0);
        assert_eq!(icon_button_icon_size(56.0), 23.0);
        assert_eq!(dark().tokens().r_ctrl(), 12.0);
        assert_eq!(dark().tokens().length("r-pill"), 999.0);
    }

    #[test]
    fn press_disabled_buttons_keep_the_plain_inert_div() {
        let is_plain = |mut element: AnyElement| {
            element
                .downcast_mut::<gpui::Stateful<gpui::Div>>()
                .is_some()
        };
        for disabled in [true, false] {
            let pill = pill_button_inner(
                "pill",
                "A",
                PillButtonVariant::Primary,
                ButtonSize::Md,
                None,
                disabled,
                true,
                false,
                |_, _, _| {},
                dark(),
            );
            assert_eq!(is_plain(pill), disabled);
            for variant in [PillButtonVariant::Soft, PillButtonVariant::Switch] {
                let icon = icon_button(
                    "icon",
                    LineIconName::Power,
                    44,
                    variant,
                    disabled,
                    |_, _, _| {},
                    dark(),
                );
                assert_eq!(is_plain(icon.into_any_element()), disabled);
            }
            let step = stepper_button(
                "step".into(),
                LineIconName::Plus,
                !disabled,
                |_, _| {},
                dark(),
            );
            assert_eq!(is_plain(step.into_any_element()), disabled);
            let toggle = toggle_switch("toggle", true, disabled, |_, _, _| {}, dark());
            assert_eq!(is_plain(toggle.into_any_element()), disabled);
        }
    }

    #[test]
    fn control_builders_construct_without_a_window() {
        let style = dark();
        for variant in [
            PillButtonVariant::Primary,
            PillButtonVariant::Dark,
            PillButtonVariant::Soft,
            PillButtonVariant::Ghost,
            PillButtonVariant::Danger,
        ] {
            for size in [ButtonSize::Sm, ButtonSize::Md, ButtonSize::Lg] {
                let _ = pill_button(
                    "pill",
                    "应用",
                    variant,
                    size,
                    Some(LineIconName::Check),
                    false,
                    |_, _, _| {},
                    style,
                );
                let _ = pill_button(
                    "pill-disabled",
                    "应用",
                    variant,
                    size,
                    None,
                    true,
                    |_, _, _| {},
                    style,
                );
            }
            let _ = icon_button(
                "icon",
                LineIconName::Power,
                ICON_BUTTON_SIZE,
                variant,
                false,
                |_, _, _| {},
                style,
            );
            let _ = icon_button(
                "icon-disabled",
                LineIconName::Power,
                ICON_BUTTON_SIZE,
                variant,
                true,
                |_, _, _| {},
                style,
            );
        }

        let options = [
            SegmentedOption::new("a", "A"),
            SegmentedOption::new("b", "B").expandable(),
        ];
        let _ = segmented(
            "seg",
            &options,
            "a",
            Some("b"),
            |_, _, _| {},
            |_, _, _| {},
            style,
        );
        let _ = stepper(
            "stepper",
            50.0,
            0.0,
            100.0,
            5.0,
            |v| format!("{v}%"),
            |_, _, _| {},
            style,
        );
        let _ = toggle_switch("toggle", true, false, |_, _, _| {}, style);
        let _ = state_chip("充电中", true, style.tokens().good(), style);
        let _ = fold_section(
            "fold",
            "高级",
            true,
            false,
            RowSize::Sub,
            |_, _, _| {},
            div().child("body"),
            style,
        );
        let _ = setting_row(
            "row",
            "主题",
            Some("跟随系统"),
            HintTone::Muted,
            RowSize::Row,
            toggle_switch("row-toggle", true, false, |_, _, _| {}, style),
            Some(HoverHooks::new(|_, _| {}, |_, _| {})),
            style,
        );
    }
}
