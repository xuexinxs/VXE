//! Motion timelines sampled per frame by GPUI callers.
//!
//! Values follow the original design baseline (`src/styles/tokens.css` and the
//! original component styles). Nothing here uses CSS easing shortcuts: a
//! [`Cubic`] solves the CSS `cubic-bezier(x1, y1, x2, y2)` curve (x via binary
//! search) and callers sample the returned numbers once per frame.
//!
//! # Units
//!
//! - [`Cubic::sample`] takes progress in `0.0..=1.0`.
//! - [`window_enter`] / [`window_leave`] / [`page_enter`] / [`page_exit`] /
//!   [`theme_circle_radius`] / [`refresh_sweep_radius`] take normalized progress
//!   (`0.0..=1.0`). [`MotionSpec::progress`] converts elapsed milliseconds into
//!   that normalized form, so callers pass `spec.progress(elapsed_ms)`.
//! - [`alert_channels`] and [`orb`] take elapsed milliseconds because their
//!   channels have staggered delays and absolute keyframe times.
//! - [`refresh_spin_rotation`] takes elapsed milliseconds and returns degrees.
//!
//! All functions clamp out-of-range and non-finite input and never panic; the
//! returned values are finite.
//!
//! # Durations
//!
//! [`DUR_FAST_MS`], [`DUR_BASE_MS`], [`DUR_ENTER_MS`], [`DUR_EXIT_MS`],
//! [`DUR_PAGE_ENTER_MS`] and [`DUR_PAGE_EXIT_MS`] mirror the CSS custom properties
//! `--dur-fast`, `--dur-base`, `--dur-enter`, `--dur-exit`, `--dur-page-enter` and
//! `--dur-page-exit`; the `tokens_tie_to_css` test keeps them in sync.
//!
//! # Reduced motion
//!
//! [`effective_reduced_motion`] reports the frozen mapping: window/page/theme/
//! refresh (sweep, spin, skeleton sheen) and orb motion stop; the alert timeline
//! and the interaction transitions keep running, matching the old CSS.

/// A CSS `cubic-bezier(x1, y1, x2, y2)` easing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cubic([f32; 4]);

/// Minimal style disables button / control transition animations.
static INSTANT_BUTTONS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn set_instant_buttons(on: bool) {
    INSTANT_BUTTONS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn instant_buttons() -> bool {
    INSTANT_BUTTONS.load(std::sync::atomic::Ordering::Relaxed)
}

impl Cubic {
    /// Build from the four CSS control-point coordinates.
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self([x1, y1, x2, y2])
    }

    /// The raw control points.
    #[cfg(test)]
    pub const fn control_points(self) -> [f32; 4] {
        self.0
    }

    /// Sample the easing at progress `t` (`0.0..=1.0`).
    ///
    /// CSS fixes both endpoints (`0` and `1`); between them the curve is solved by
    /// binary-searching the monotonic x component, then evaluating y at that
    /// parameter. Overshoot curves (e.g. [`EASE_POP`]) may return values above `1.0`
    /// and below `0.0` in the middle, which is intended.
    pub fn sample(&self, t: f32) -> f32 {
        if t.is_nan() {
            return 0.0;
        }
        if t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }

        let [x1, y1, x2, y2] = self.0;
        if ![x1, y1, x2, y2].iter().all(|v| v.is_finite()) {
            return t;
        }

        // x(s) is monotonic for x1, x2 in 0..=1; bisection is allocation-free.
        let mut low = 0.0_f32;
        let mut high = 1.0_f32;
        for _ in 0..32 {
            let mid = (low + high) * 0.5;
            if bezier(mid, x1, x2) < t {
                low = mid;
            } else {
                high = mid;
            }
        }

        let value = bezier((low + high) * 0.5, y1, y2);
        if value.is_finite() { value } else { t }
    }
}

impl From<[f32; 4]> for Cubic {
    fn from(points: [f32; 4]) -> Self {
        Self(points)
    }
}

impl Default for Cubic {
    fn default() -> Self {
        LINEAR
    }
}

/// Cubic bezier component from 0 to 1 with inner controls `p1`/`p2`.
fn bezier(t: f32, p1: f32, p2: f32) -> f32 {
    let mt = 1.0 - t;
    3.0 * mt * mt * t * p1 + 3.0 * mt * t * t * p2 + t * t * t
}

// -------------------------------------------------------------------------
// Easings (CSS cubic-bezier)
// -------------------------------------------------------------------------

/// `linear`.
pub const LINEAR: Cubic = Cubic::new(0.0, 0.0, 1.0, 1.0);
/// `--ease` / `--ease-out` — `cubic-bezier(0.22, 1, 0.36, 1)`.
pub const EASE: Cubic = Cubic::new(0.22, 1.0, 0.36, 1.0);
/// `--ease-out`; the tokens define it identically to `--ease`.
pub const EASE_OUT: Cubic = Cubic::new(0.22, 1.0, 0.36, 1.0);
/// `--ease-in-out` — `cubic-bezier(0.65, 0, 0.35, 1)`.
pub const EASE_IN_OUT: Cubic = Cubic::new(0.65, 0.0, 0.35, 1.0);
/// CSS `ease-in` (used by alert `text-out`).
pub const EASE_IN: Cubic = Cubic::new(0.42, 0.0, 1.0, 1.0);
/// Alert `follow-pill` / `follow-glow` / `pill-expand` — `(0.33, 1, 0.68, 1)`.
pub const EASE_FOLLOW: Cubic = Cubic::new(0.33, 1.0, 0.68, 1.0);
/// Alert `pill-shrink` / `badge-out` — `(0.55, 0, 1, 0.45)`.
pub const EASE_EXIT: Cubic = Cubic::new(0.55, 0.0, 1.0, 0.45);
/// Alert `pill-pop` / `badge-pop` — `(0.34, 1.56, 0.64, 1)` (overshoot).
pub const EASE_POP: Cubic = Cubic::new(0.34, 1.56, 0.64, 1.0);
/// Nav glider — `(0.37, 1.95, 0.66, 0.56)` (overshoot).
pub const EASE_NAV: Cubic = Cubic::new(0.37, 1.95, 0.66, 0.56);
/// Alert ring — `(0.2, 0.7, 0.3, 1)`.
pub const EASE_RING: Cubic = Cubic::new(0.2, 0.7, 0.3, 1.0);
/// Drag shift/settle — `(0.2, 0.8, 0.2, 1)`.
pub const EASE_DRAG: Cubic = Cubic::new(0.2, 0.8, 0.2, 1.0);
/// Orb ripple — `(0.2, 0.6, 0.4, 1)`.
pub const EASE_RIPPLE: Cubic = Cubic::new(0.2, 0.6, 0.4, 1.0);
/// Refresh spin segments after the pull-back — `(0.42, 0, 0.58, 1)`.
pub const EASE_SPIN: Cubic = Cubic::new(0.42, 0.0, 0.58, 1.0);
/// Refresh spin pull-back — `(0, 0, 0.58, 1)`.
pub const EASE_SPIN_START: Cubic = Cubic::new(0.0, 0.0, 0.58, 1.0);

// -------------------------------------------------------------------------
// Durations
// -------------------------------------------------------------------------

/// `--dur-fast` / `--speed` (ms).
pub const DUR_FAST_MS: f32 = 180.0;
/// `--dur-base` (ms).
pub const DUR_BASE_MS: f32 = 200.0;
/// `--dur-enter` (ms).
pub const DUR_ENTER_MS: f32 = 200.0;
/// `--dur-exit` (ms).
pub const DUR_EXIT_MS: f32 = 140.0;
/// `--dur-page-enter` (ms).
pub const DUR_PAGE_ENTER_MS: f32 = 200.0;
/// `--dur-page-exit` (ms).
pub const DUR_PAGE_EXIT_MS: f32 = 140.0;

/// Window enter travel: opacity 0→1, scale 0.99→1, y +5→0.
pub const WINDOW_ENTER_OFFSET_Y: f32 = 5.0;
/// Window leave travel: opacity 1→0, scale 1→0.995, y 0→+3.
pub const WINDOW_LEAVE_OFFSET_Y: f32 = 3.0;
/// Page enter offset (`translateY(6px)`).
pub const PAGE_ENTER_OFFSET_Y: f32 = 6.0;
/// Page exit offset (`translateY(-4px)`).
pub const PAGE_EXIT_OFFSET_Y: f32 = -4.0;

// -------------------------------------------------------------------------
// Motion kinds
// -------------------------------------------------------------------------

/// Every animation/timer the Step 4b surfaces need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MotionKind {
    /// Floating surface content fade-in (200 ms).
    WindowEnter,
    /// Floating surface content fade-out (140 ms).
    WindowLeave,
    /// Page fade-in with +6 px rise (200 ms).
    PageEnter,
    /// Page fade-out with −4 px rise (140 ms).
    PageExit,
    /// Theme circle reveal/collapse (750 ms).
    ThemeReveal,
    /// Refresh veil circular sweep (600 ms).
    RefreshSweep,
    /// Whole alert display timeline (5850 ms).
    Alert,
    /// Battery orb ripple rings (4000 ms, infinite).
    OrbRipple,
    /// Refresh icon spin (1330 ms).
    RefreshSpin,
    /// Skeleton sheen (1350 ms, infinite).
    SkeletonSheen,
    /// Scrollbar auto-hide delay (900 ms).
    ScrollFade,
    /// Hover color/border/shadow transition (180 ms).
    Hover,
    /// Hover/card lift transition (260 ms).
    HoverLift,
    /// Sidebar nav glider (500 ms).
    NavGlider,
    /// Sidebar collapse width/content shift (260 ms).
    SidebarCollapse,
    /// Drag reorder neighbour shift (180 ms).
    DragShift,
    /// Drag drop settle (200 ms).
    DragSettle,
    /// Photo card delete confirmation dwell (3000 ms).
    DeleteConfirmPhoto,
    /// Tray low-battery blink half-cycle (500 ms).
    TrayBlink,
}

impl MotionKind {
    /// Every kind, in declaration order.
    pub const ALL: [MotionKind; 19] = [
        MotionKind::WindowEnter,
        MotionKind::WindowLeave,
        MotionKind::PageEnter,
        MotionKind::PageExit,
        MotionKind::ThemeReveal,
        MotionKind::RefreshSweep,
        MotionKind::Alert,
        MotionKind::OrbRipple,
        MotionKind::RefreshSpin,
        MotionKind::SkeletonSheen,
        MotionKind::ScrollFade,
        MotionKind::Hover,
        MotionKind::HoverLift,
        MotionKind::NavGlider,
        MotionKind::SidebarCollapse,
        MotionKind::DragShift,
        MotionKind::DragSettle,
        MotionKind::DeleteConfirmPhoto,
        MotionKind::TrayBlink,
    ];

    /// Duration / delay / easing for this kind.
    pub const fn spec(self) -> MotionSpec {
        match self {
            MotionKind::WindowEnter => MotionSpec::new(DUR_ENTER_MS, 0.0, EASE_OUT),
            MotionKind::WindowLeave => MotionSpec::new(DUR_EXIT_MS, 0.0, EASE_IN_OUT),
            MotionKind::PageEnter => MotionSpec::new(DUR_PAGE_ENTER_MS, 0.0, EASE_OUT),
            MotionKind::PageExit => MotionSpec::new(DUR_PAGE_EXIT_MS, 0.0, EASE_IN_OUT),
            MotionKind::ThemeReveal => MotionSpec::new(750.0, 0.0, EASE_IN_OUT),
            MotionKind::RefreshSweep => MotionSpec::new(600.0, 0.0, EASE_OUT),
            // The alert timeline owns per-channel easings; see `alert_channels`.
            MotionKind::Alert => MotionSpec::new(5850.0, 0.0, LINEAR),
            MotionKind::OrbRipple => MotionSpec::new(4000.0, 0.0, EASE_RIPPLE),
            MotionKind::RefreshSpin => MotionSpec::new(1330.0, 0.0, EASE_SPIN),
            MotionKind::SkeletonSheen => MotionSpec::new(1350.0, 0.0, EASE_IN_OUT),
            // A visibility timer, not an eased animation.
            MotionKind::ScrollFade => MotionSpec::new(900.0, 0.0, LINEAR),
            MotionKind::Hover => MotionSpec::new(DUR_FAST_MS, 0.0, EASE_OUT),
            MotionKind::HoverLift => MotionSpec::new(260.0, 0.0, EASE_OUT),
            MotionKind::NavGlider => MotionSpec::new(500.0, 0.0, EASE_NAV),
            MotionKind::SidebarCollapse => MotionSpec::new(260.0, 0.0, EASE),
            MotionKind::DragShift => MotionSpec::new(180.0, 0.0, EASE_DRAG),
            MotionKind::DragSettle => MotionSpec::new(200.0, 0.0, EASE_DRAG),
            MotionKind::DeleteConfirmPhoto => MotionSpec::new(3000.0, 0.0, LINEAR),
            MotionKind::TrayBlink => MotionSpec::new(500.0, 0.0, LINEAR),
        }
    }

    /// Whether the kind is a continuous/infinite animation.
    #[cfg(test)]
    pub const fn repeats_forever(self) -> bool {
        matches!(self, MotionKind::OrbRipple | MotionKind::SkeletonSheen)
    }
}

/// A duration, delay and easing triple.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionSpec {
    /// Animation duration in milliseconds.
    pub duration_ms: f32,
    /// Positive start delay in milliseconds.
    pub delay_ms: f32,
    /// Easing curve.
    pub easing: Cubic,
}

impl MotionSpec {
    /// Build a spec.
    pub const fn new(duration_ms: f32, delay_ms: f32, easing: Cubic) -> Self {
        Self {
            duration_ms,
            delay_ms,
            easing,
        }
    }

    /// Normalized progress at `elapsed_ms` (clamped to `0.0..=1.0`).
    pub fn progress(&self, elapsed_ms: f32) -> f32 {
        if elapsed_ms.is_nan() {
            return 0.0;
        }
        let duration = self.duration_ms.max(0.0);
        let active = elapsed_ms - self.delay_ms.max(0.0);
        if active <= 0.0 {
            return 0.0;
        }
        if duration <= 0.0 {
            return 1.0;
        }
        clamp01(active / duration)
    }

    /// Eased progress at `elapsed_ms`.
    pub fn eased(&self, elapsed_ms: f32) -> f32 {
        self.easing.sample(self.progress(elapsed_ms))
    }

    /// Whether the animation is running at `elapsed_ms` (after the delay and before
    /// the end).
    pub fn is_active(&self, elapsed_ms: f32) -> bool {
        elapsed_ms.is_finite()
            && elapsed_ms >= self.delay_ms.max(0.0)
            && elapsed_ms < self.delay_ms.max(0.0) + self.duration_ms.max(0.0)
    }
}

// -------------------------------------------------------------------------
// Window and page transitions
// -------------------------------------------------------------------------

/// Window enter frame: `(opacity, visual_scale, offset_y_px)` at normalized `t`.
///
/// Matches `window-enter`: 200 ms ease-out, opacity 0→1, scale 0.99→1, y 5→0.
pub fn window_enter(t: f32) -> (f32, f32, f32) {
    let p = EASE_OUT.sample(clamp01(t));
    (p, 0.99 + 0.01 * p, WINDOW_ENTER_OFFSET_Y * (1.0 - p))
}

/// Window leave frame: `(opacity, visual_scale, offset_y_px)`.
///
/// Matches `window-leave`: 140 ms ease-in-out, opacity 1→0, scale 1→0.995, y 0→3.
pub fn window_leave(t: f32) -> (f32, f32, f32) {
    let p = EASE_IN_OUT.sample(clamp01(t));
    (1.0 - p, 1.0 - 0.005 * p, WINDOW_LEAVE_OFFSET_Y * p)
}

/// Page enter frame: `(opacity, offset_y_px)` at normalized `t`.
///
/// Matches `.page-enter`: 200 ms ease-out, opacity 0→1, translateY +6→0.
pub fn page_enter(t: f32) -> (f32, f32) {
    let p = EASE_OUT.sample(clamp01(t));
    (p, PAGE_ENTER_OFFSET_Y * (1.0 - p))
}

/// Page exit frame: `(opacity, offset_y_px)` at normalized `t`.
///
/// Matches `.page-leave`: 140 ms ease-in-out, opacity 1→0, translateY 0→−4.
pub fn page_exit(t: f32) -> (f32, f32) {
    let p = EASE_IN_OUT.sample(clamp01(t));
    (1.0 - p, PAGE_EXIT_OFFSET_Y * p)
}

/// Theme reveal/collapse circle radius at normalized `t`.
///
/// 750 ms ease-in-out, 0 → `max_radius`. Callers pass the corner radius + 2 px
/// (or `150vmax` equivalent) as `max_radius`.
pub fn theme_circle_radius(t: f32, max_radius: f32) -> f32 {
    let max = finite_non_negative(max_radius);
    EASE_IN_OUT.sample(clamp01(t)) * max
}

/// Refresh veil sweep circle radius at normalized `t`.
///
/// 600 ms ease-out, 0 → `max_radius`.
pub fn refresh_sweep_radius(t: f32, max_radius: f32) -> f32 {
    let max = finite_non_negative(max_radius);
    EASE_OUT.sample(clamp01(t)) * max
}

// -------------------------------------------------------------------------
// Alert timeline
// -------------------------------------------------------------------------

/// One sampled frame of the alert window's 5850 ms timeline.
///
/// Geometry:
///
/// - `pill-pop` 320 ms (scale 0.2→1.04 @70%→1), `pill-expand` 380 ms delay 180,
///   `pill-shrink` 330 ms delay 5150;
/// - `badge-pop` 320 ms, `badge-out` 300 ms delay 5450;
/// - `ring` 600 ms, `glow` 700 ms, `follow-*` 380 ms delay 180;
/// - `text-in` 280 ms delay 380, `text-out` 180 ms delay 5000;
/// - `shine` 530 ms delay 620;
/// - `card-in` 1 ms delay 180.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AlertFrame {
    /// Card background opacity (1 ms linear fade starting at 180 ms).
    pub card_opacity: f32,
    /// Pill width interpolation factor: `0.0` = 64 px collapsed, `1.0` = measured
    /// target width. Shrink pulls it back to `0.0` (64 px).
    pub pill_width_factor: f32,
    /// Pill pop scale.
    pub pill_scale: f32,
    /// Combined pop/shrink opacity.
    pub pill_opacity: f32,
    /// Badge pop/out opacity.
    pub badge_opacity: f32,
    /// Badge pop/out scale.
    pub badge_scale: f32,
    /// Expanding ring opacity.
    pub ring_opacity: f32,
    /// Expanding ring scale.
    pub ring_scale: f32,
    /// Glow opacity.
    pub glow_opacity: f32,
    /// Glow scale.
    pub glow_scale: f32,
    /// Collapsed→expanded horizontal follow progress for ring/glow (0→1).
    pub follow: f32,
    /// Text opacity (in multiplied by out).
    pub text_opacity: f32,
    /// Text vertical offset in design px (`10 → 0` on entry).
    pub text_offset_y: f32,
    /// Shine travel progress `0.0..=1.0`; multiply by `pill width + 112 px`.
    pub shine_x: f32,
}

impl AlertFrame {
    /// Actual pill width for a measured `target_px` (minimum 64 px).
    pub fn pill_width(&self, target_px: f32) -> f32 {
        let target = finite_non_negative(target_px).max(64.0);
        64.0 + (target - 64.0) * self.pill_width_factor
    }

    /// Shine travel in design px for a measured `target_px`.
    pub fn shine_offset(&self, target_px: f32) -> f32 {
        self.shine_x * (finite_non_negative(target_px).max(64.0) + 112.0)
    }
}

/// Sample the alert timeline at `elapsed_ms` (0..=5850).
pub fn alert_channels(elapsed_ms: f32) -> AlertFrame {
    let t = if elapsed_ms.is_nan() {
        0.0
    } else {
        elapsed_ms.max(0.0)
    };

    // pill-pop: 0→1.04 at 70% (224 ms) →1 at 320 ms, same easing per segment.
    let pop_scale = keyframes(t, &[(0.0, 0.2), (224.0, 1.04), (320.0, 1.0)], EASE_POP);
    let pop_opacity = keyframes(t, &[(0.0, 0.0), (224.0, 1.0), (320.0, 1.0)], EASE_POP);

    // pill-expand 380 ms delay 180: 0→1.
    let expand = segment(t, 180.0, 380.0, 0.0, 1.0, EASE_FOLLOW);
    // pill-shrink 330 ms delay 5150: 0→1.
    let shrink = segment(t, 5150.0, 330.0, 0.0, 1.0, EASE_EXIT);

    let pill_width_factor = expand * (1.0 - shrink);
    let pill_opacity = pop_opacity * (1.0 + (0.35 - 1.0) * shrink);

    // badge-pop 320 ms then badge-out 300 ms delay 5450.
    let badge_pop_scale = keyframes(t, &[(0.0, 0.0), (224.0, 1.08), (320.0, 1.0)], EASE_POP);
    let badge_pop_opacity = keyframes(t, &[(0.0, 0.0), (224.0, 1.0), (320.0, 1.0)], EASE_POP);
    let badge_out = segment(t, 5450.0, 300.0, 0.0, 1.0, EASE_EXIT);

    // ring 600 ms: opacity .6→0, scale 1→1.94.
    let ring = segment(t, 0.0, 600.0, 0.0, 1.0, EASE_RING);
    // glow 700 ms: scale .6→1.5; opacity 0→.9 at 40% (280 ms)→0.
    let glow_scale = segment(t, 0.0, 700.0, 0.6, 1.5, EASE_OUT);
    let glow_opacity = keyframes(t, &[(0.0, 0.0), (280.0, 0.9), (700.0, 0.0)], EASE_OUT);
    // follow-pill / follow-glow 380 ms delay 180: 0→1.
    let follow = segment(t, 180.0, 380.0, 0.0, 1.0, EASE_FOLLOW);

    // text-in 280 ms delay 380; text-out 180 ms delay 5000.
    let text_in = segment(t, 380.0, 280.0, 0.0, 1.0, EASE_OUT);
    let text_out = segment(t, 5000.0, 180.0, 0.0, 1.0, EASE_IN);

    // shine 530 ms delay 620: translateX 0 → pill width + 112.
    let shine_x = segment(t, 620.0, 530.0, 0.0, 1.0, EASE_IN_OUT);

    // card-in 1 ms linear delay 180.
    let card_opacity = clamp01((t - 180.0) / 1.0);

    AlertFrame {
        card_opacity,
        pill_width_factor,
        pill_scale: pop_scale,
        pill_opacity,
        badge_opacity: badge_pop_opacity * (1.0 - badge_out),
        badge_scale: badge_pop_scale * (1.0 - badge_out),
        ring_opacity: 0.6 * (1.0 - ring),
        ring_scale: 1.0 + 0.94 * ring,
        glow_opacity,
        glow_scale,
        follow,
        text_opacity: text_in * (1.0 - text_out),
        text_offset_y: 10.0 * (1.0 - text_in),
        shine_x,
    }
}

// -------------------------------------------------------------------------
// Battery orb
// -------------------------------------------------------------------------

/// One orb ripple ring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbRing {
    /// Ring opacity.
    pub opacity: f32,
    /// Ring scale.
    pub scale: f32,
}

/// Battery orb frame: three ripple rings plus the low-tone glow and blink.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbFrame {
    /// Rings in DOM order (delays 0 / 1.3 s / 2.6 s).
    pub rings: [OrbRing; 3],
    /// Low-tone drop-shadow blur radius in design px (5→13→5).
    pub glow_blur_px: f32,
    /// Low-tone core opacity (1→0.3→1).
    pub blink_opacity: f32,
}

/// Ring delays (ms).
pub const ORB_RING_DELAY_MS: [f32; 3] = [0.0, 1300.0, 2600.0];
const ORB_RIPPLE_MS: f32 = 4000.0;

fn expanding_ring(elapsed_ms: f32) -> OrbRing {
    let p = EASE_RIPPLE.sample(elapsed_ms / ORB_RIPPLE_MS);
    OrbRing {
        opacity: 0.85 * (1.0 - p),
        scale: 0.8 + 0.8 * p,
    }
}

pub fn photo_card_rings(elapsed_ms: f32) -> [OrbRing; 3] {
    let time = if elapsed_ms.is_finite() {
        elapsed_ms.max(0.0)
    } else {
        0.0
    };
    ORB_RING_DELAY_MS.map(|delay| {
        let elapsed = time - 2.0 * delay;
        if elapsed < 0.0 {
            return expanding_ring(ORB_RIPPLE_MS);
        }
        expanding_ring(elapsed % (2.0 * ORB_RIPPLE_MS))
    })
}

/// Sample the orb loops at `elapsed_ms`.
///
/// Rings repeat every 4000 ms (`scale .8→1.6`, `opacity .85→0`,
/// cubic-bezier(0.2, 0.6, 0.4, 1)); before a ring's positive delay it keeps the
/// CSS base state (scale 1, opacity 1). Glow and blink repeat every 2400 ms with
/// `--ease-in-out` (5→13 px, 1→.3).
///
/// Process-wide clock for the looping orb ripples (ms since first use). Once
/// the start-up ring delays are over, the value is wrapped onto the joint
/// 24 s period so the f32 stays small (an unwrapped f32 loses ms precision
/// after a few hours of tray uptime).
pub fn orb_clock_ms() -> f32 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let elapsed = EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0;
    wrap_orb_clock_ms(elapsed)
}

fn wrap_orb_clock_ms(elapsed_ms: f64) -> f32 {
    const SETTLED_MS: f64 = 5200.0;
    const JOINT_PERIOD_MS: f64 = 24_000.0; // lcm(4000 orb ring, 2400 glow, 8000 photo ring)
    let wrapped = if elapsed_ms < SETTLED_MS {
        elapsed_ms.max(0.0)
    } else {
        SETTLED_MS + (elapsed_ms - SETTLED_MS) % JOINT_PERIOD_MS
    };
    wrapped as f32
}

pub fn orb(elapsed_ms: f32) -> OrbFrame {
    let t = if elapsed_ms.is_finite() {
        elapsed_ms.max(0.0)
    } else {
        0.0
    };

    let mut rings = [OrbRing {
        opacity: 1.0,
        scale: 1.0,
    }; 3];
    for (index, ring) in rings.iter_mut().enumerate() {
        let local = t - ORB_RING_DELAY_MS[index];
        if local < 0.0 {
            continue;
        }
        *ring = expanding_ring(local % ORB_RIPPLE_MS);
    }

    let loop_t = t % 2400.0;
    OrbFrame {
        rings,
        glow_blur_px: keyframes(
            loop_t,
            &[(0.0, 5.0), (1200.0, 13.0), (2400.0, 5.0)],
            EASE_IN_OUT,
        ),
        blink_opacity: keyframes(
            loop_t,
            &[(0.0, 1.0), (1200.0, 0.3), (2400.0, 1.0)],
            EASE_IN_OUT,
        ),
    }
}

// -------------------------------------------------------------------------
// Icon animation playback (menu / trash)
// -------------------------------------------------------------------------

/// Full forward duration of the menu animation (21 frames at 30 fps).
pub const MENU_LOTTIE_MS: f32 = 700.0;
/// Full forward duration of the trash animation (5 frames at 30 fps).
pub const TRASH_LOTTIE_MS: f32 = 166.7;

/// Reversible icon-animation playback state (menu / trash).
///
/// Mirrors `lottie-web` `setDirection(±1) + play()`: toggling mid-flight keeps
/// the current progress and reverses at the same frame speed, so a full 0→1 or
/// 1→0 traversal takes `duration_ms` while a partial reversal takes
/// proportionally less. Progress is sampled linearly; the frame easing lives in
/// the SVG geometry builders ([`crate::icons::menu_svg`] / `trash_svg`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LottiePlay {
    from: f32,
    target: f32,
    start_ms: f64,
    duration_ms: f32,
}

impl LottiePlay {
    /// Settled player showing `on` (progress 0 or 1).
    pub fn new(on: bool, duration_ms: f32) -> Self {
        let value = if on { 1.0 } else { 0.0 };
        Self {
            from: value,
            target: value,
            start_ms: 0.0,
            duration_ms: if duration_ms.is_finite() {
                duration_ms.max(0.0)
            } else {
                0.0
            },
        }
    }

    /// Play forward (`on`) or reverse from the current progress at `now_ms`.
    pub fn set_target(&mut self, on: bool, now_ms: f64) {
        let target = if on { 1.0 } else { 0.0 };
        if (target - self.target).abs() < f32::EPSILON {
            return;
        }
        self.from = self.sample(now_ms);
        self.target = target;
        self.start_ms = if now_ms.is_finite() { now_ms } else { 0.0 };
    }

    /// Linear progress sample in `0..=1`.
    pub fn sample(&self, now_ms: f64) -> f32 {
        let distance = (self.target - self.from).abs();
        if distance <= f32::EPSILON || self.duration_ms <= 0.0 {
            return self.target;
        }
        let span = f64::from(self.duration_ms) * f64::from(distance);
        let elapsed = if now_ms.is_finite() {
            (now_ms - self.start_ms).max(0.0)
        } else {
            0.0
        };
        let t = (elapsed / span).min(1.0) as f32;
        self.from + (self.target - self.from) * t
    }

    /// Whether the player still needs animation frames at `now_ms`.
    pub fn is_animating(&self, now_ms: f64) -> bool {
        (self.target - self.from).abs() > f32::EPSILON && self.sample(now_ms) != self.target
    }
}

/// Nine staggered scales for the photo edit grid.
#[derive(Clone, Copy, Debug)]
pub struct GridHover {
    from: [f32; 9],
    hovered: bool,
    start_ms: f64,
}

impl Default for GridHover {
    fn default() -> Self {
        Self {
            from: [1.0; 9],
            hovered: false,
            start_ms: 0.0,
        }
    }
}

impl GridHover {
    /// Preserve each tile's current scale when the pointer reverses direction.
    pub fn set_hovered(&mut self, hovered: bool, now_ms: f64) {
        if hovered != self.hovered {
            self.from = self.scales(now_ms);
            self.hovered = hovered;
            self.start_ms = now_ms;
        }
    }

    /// Sample the nine scales in SVG order (left to right, top to bottom).
    pub fn scales(&self, now_ms: f64) -> [f32; 9] {
        let (target, stagger) = if self.hovered {
            (1.18, 30.0)
        } else {
            (1.0, 0.0)
        };
        std::array::from_fn(|index| {
            let elapsed = (now_ms - self.start_ms) as f32 - index as f32 * stagger;
            let t = EASE.sample(elapsed / 220.0);
            self.from[index] + (target - self.from[index]) * t
        })
    }

    /// Whether any tile has not settled at the target.
    pub fn active(&self, now_ms: f64) -> bool {
        self.scales(now_ms) != [if self.hovered { 1.18 } else { 1.0 }; 9]
    }
}

/// Delayed crescent/ray theme transition, independent of the window reveal.
#[derive(Clone, Copy, Debug)]
pub struct ThemeToggleMotion {
    from: f32,
    dark: bool,
    start_ms: f64,
}

impl ThemeToggleMotion {
    /// Initialize the toggle at rest, without animating its first paint.
    pub fn new(dark: bool) -> Self {
        Self {
            from: u8::from(dark) as f32,
            dark,
            start_ms: 0.0,
        }
    }

    /// Set a new theme and restart the transition from the currently visible pose.
    pub fn set_dark(&mut self, dark: bool, now_ms: f64) {
        if dark != self.dark {
            self.from = self.sun_amount(now_ms);
            self.dark = dark;
            self.start_ms = now_ms;
        }
    }

    /// Return 0 for the resting crescent and 1 for the resting sun.
    pub fn sun_amount(&self, now_ms: f64) -> f32 {
        let target = f32::from(u8::from(self.dark));
        let fraction = ((now_ms - self.start_ms) as f32 - 200.0) / 400.0;
        let t = Cubic::new(0.25, 0.1, 0.25, 1.0).sample(fraction);
        self.from + (target - self.from) * t
    }

    /// Whether the morph is moving or waiting out its initial delay.
    pub fn active(&self, now_ms: f64) -> bool {
        self.sun_amount(now_ms) != f32::from(u8::from(self.dark))
    }
}

// -------------------------------------------------------------------------
// Refresh icon spin
// -------------------------------------------------------------------------

/// Refresh icon rotation at `elapsed_ms` (degrees).
///
/// `refresh-v2-spin` (1330 ms): 0→−15° at 10% (133 ms) with
/// cubic-bezier(0, 0, 0.58, 1), −15→370° at 65% (864.5 ms) with
/// cubic-bezier(0.42, 0, 0.58, 1), 370→360° at 80% (1064 ms), then held.
pub fn refresh_spin_rotation(elapsed_ms: f32) -> f32 {
    const DURATION: f32 = 1330.0;
    let t = if elapsed_ms.is_nan() {
        0.0
    } else {
        elapsed_ms.clamp(0.0, DURATION)
    };
    let pull_back_end = DURATION * 0.10;
    let full_turn_end = DURATION * 0.65;
    let settle_end = DURATION * 0.80;

    if t <= pull_back_end {
        let p = EASE_SPIN_START.sample(t / pull_back_end);
        -15.0 * p
    } else if t <= full_turn_end {
        let p = EASE_SPIN.sample((t - pull_back_end) / (full_turn_end - pull_back_end));
        -15.0 + 385.0 * p
    } else if t <= settle_end {
        let p = EASE_SPIN.sample((t - full_turn_end) / (settle_end - full_turn_end));
        370.0 - 10.0 * p
    } else {
        360.0
    }
}

// -------------------------------------------------------------------------
// Reduced motion
// -------------------------------------------------------------------------

/// Whether the kind must freeze when the OS asks for reduced motion.
///
/// Window, page, theme, refresh (sweep/spin/skeleton sheen) and orb animations
/// stop; the alert timeline and the interaction transitions keep running, matching
/// the original CSS reduced-motion rules.
pub const fn effective_reduced_motion(kind: MotionKind) -> bool {
    matches!(
        kind,
        MotionKind::WindowEnter
            | MotionKind::WindowLeave
            | MotionKind::PageEnter
            | MotionKind::PageExit
            | MotionKind::ThemeReveal
            | MotionKind::RefreshSweep
            | MotionKind::RefreshSpin
            | MotionKind::SkeletonSheen
            | MotionKind::OrbRipple
    )
}

// -------------------------------------------------------------------------
// Shared numeric helpers
// -------------------------------------------------------------------------

/// Clamp to `0..=1`, treating NaN as 0.
fn clamp01(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// Non-negative finite value (NaN → 0).
fn finite_non_negative(value: f32) -> f32 {
    if value.is_nan() { 0.0 } else { value.max(0.0) }
}

/// Linear interpolation.
fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

/// One eased segment of a timeline.
///
/// Before `start_ms` the value is `from`; at/after `start_ms + duration_ms` it is
/// `to`; between them the easing is applied to the sub-progress.
fn segment(t: f32, start_ms: f32, duration_ms: f32, from: f32, to: f32, easing: Cubic) -> f32 {
    if t <= start_ms {
        return from;
    }
    if duration_ms <= 0.0 || t >= start_ms + duration_ms {
        return to;
    }
    let p = easing.sample((t - start_ms) / duration_ms);
    lerp(from, to, p)
}

/// Piecewise keyframe interpolation; each segment uses the same easing, matching a
/// CSS animation whose timing function is set on the animation (not per keyframe).
fn keyframes(t: f32, keys: &[(f32, f32)], easing: Cubic) -> f32 {
    let Some(first) = keys.first() else {
        return 0.0;
    };
    if t <= first.0 {
        return first.1;
    }
    for pair in keys.windows(2) {
        let (start, from) = pair[0];
        let (end, to) = pair[1];
        if t < end {
            if end <= start {
                return to;
            }
            return lerp(from, to, easing.sample((t - start) / (end - start)));
        }
    }
    keys[keys.len() - 1].1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::Tokens;

    fn approx(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() < 1e-4
    }

    fn finite(values: &[f32]) -> bool {
        values.iter().all(|v| v.is_finite())
    }

    #[test]
    fn tokens_tie_to_css() {
        let tokens = Tokens::dark();
        assert_eq!(tokens.dur_fast(), DUR_FAST_MS);
        assert_eq!(tokens.dur_base(), DUR_BASE_MS);
        assert_eq!(tokens.dur_enter(), DUR_ENTER_MS);
        assert_eq!(tokens.dur_exit(), DUR_EXIT_MS);
        assert_eq!(tokens.dur_page_enter(), DUR_PAGE_ENTER_MS);
        assert_eq!(tokens.dur_page_exit(), DUR_PAGE_EXIT_MS);
        assert_eq!(tokens.ease(), EASE.control_points());
        assert_eq!(tokens.ease_out(), EASE_OUT.control_points());
        assert_eq!(tokens.ease_in_out(), EASE_IN_OUT.control_points());
        assert_eq!(
            MotionKind::WindowEnter.spec().duration_ms,
            tokens.dur_enter()
        );
        assert_eq!(
            MotionKind::WindowLeave.spec().duration_ms,
            tokens.dur_exit()
        );
    }

    #[test]
    fn cubic_beziers_have_css_endpoints_and_monotonic_standard_easings() {
        for easing in [LINEAR, EASE, EASE_OUT, EASE_IN_OUT, EASE_FOLLOW, EASE_RING] {
            assert_eq!(easing.sample(0.0), 0.0);
            assert_eq!(easing.sample(1.0), 1.0);
            assert_eq!(easing.sample(-1.0), 0.0);
            assert_eq!(easing.sample(2.0), 1.0);
            let mut previous = 0.0;
            for step in 1..=200 {
                let value = easing.sample(step as f32 / 200.0);
                assert!(
                    value + 1e-5 >= previous,
                    "not monotonic at {step}: {value} < {previous}"
                );
                previous = value;
            }
        }

        // Ease-out rises faster than linear in the middle; ease-in-out is symmetric.
        assert!(EASE_OUT.sample(0.5) > 0.6);
        assert!(approx(EASE_IN_OUT.sample(0.5), 0.5));
    }

    #[test]
    fn cubic_overshoot_curves_are_finite_and_can_exceed_one() {
        for easing in [EASE_POP, EASE_NAV] {
            assert_eq!(easing.sample(0.0), 0.0);
            assert_eq!(easing.sample(1.0), 1.0);
            let values: Vec<f32> = (0..=200)
                .map(|step| easing.sample(step as f32 / 200.0))
                .collect();
            assert!(finite(&values));
            assert!(values.iter().any(|value| *value > 1.0));
        }
        assert!(EASE_POP.sample(0.7) > 1.0);
        assert!(EASE_NAV.sample(0.45) > 1.0);
        assert!(EASE_POP.sample(f32::NAN).is_finite());
        assert!(EASE_POP.sample(0.5).is_finite());
    }

    #[test]
    fn motion_specs_cover_the_frozen_durations() {
        let expected = [
            (MotionKind::WindowEnter, 200.0, 0.0, EASE_OUT),
            (MotionKind::WindowLeave, 140.0, 0.0, EASE_IN_OUT),
            (MotionKind::PageEnter, 200.0, 0.0, EASE_OUT),
            (MotionKind::PageExit, 140.0, 0.0, EASE_IN_OUT),
            (MotionKind::ThemeReveal, 750.0, 0.0, EASE_IN_OUT),
            (MotionKind::RefreshSweep, 600.0, 0.0, EASE_OUT),
            (MotionKind::Alert, 5850.0, 0.0, LINEAR),
            (MotionKind::OrbRipple, 4000.0, 0.0, EASE_RIPPLE),
            (MotionKind::RefreshSpin, 1330.0, 0.0, EASE_SPIN),
            (MotionKind::SkeletonSheen, 1350.0, 0.0, EASE_IN_OUT),
            (MotionKind::ScrollFade, 900.0, 0.0, LINEAR),
            (MotionKind::Hover, 180.0, 0.0, EASE_OUT),
            (MotionKind::HoverLift, 260.0, 0.0, EASE_OUT),
            (MotionKind::NavGlider, 500.0, 0.0, EASE_NAV),
            (MotionKind::SidebarCollapse, 260.0, 0.0, EASE),
            (MotionKind::DragShift, 180.0, 0.0, EASE_DRAG),
            (MotionKind::DragSettle, 200.0, 0.0, EASE_DRAG),
            (MotionKind::DeleteConfirmPhoto, 3000.0, 0.0, LINEAR),
            (MotionKind::TrayBlink, 500.0, 0.0, LINEAR),
        ];
        assert_eq!(MotionKind::ALL.len(), expected.len());
        for (kind, duration, delay, easing) in expected {
            let spec = kind.spec();
            assert_eq!(spec.duration_ms, duration, "{kind:?}");
            assert_eq!(spec.delay_ms, delay, "{kind:?}");
            assert_eq!(spec.easing, easing, "{kind:?}");
        }
        assert!(MotionKind::OrbRipple.repeats_forever());
        assert!(MotionKind::SkeletonSheen.repeats_forever());
        assert!(!MotionKind::Alert.repeats_forever());

        // Progress honours delays and clamps.
        let alert = MotionKind::Alert.spec();
        assert_eq!(alert.progress(0.0), 0.0);
        assert_eq!(alert.progress(5850.0), 1.0);
        let delayed = MotionSpec::new(100.0, 50.0, LINEAR);
        assert_eq!(delayed.progress(50.0), 0.0);
        assert_eq!(delayed.progress(100.0), 0.5);
        assert_eq!(delayed.progress(200.0), 1.0);
        assert!(delayed.is_active(60.0) && !delayed.is_active(150.0));
    }

    #[test]
    fn window_and_page_keyframes_match_css() {
        assert_eq!(window_enter(0.0), (0.0, 0.99, 5.0));
        assert_eq!(window_enter(1.0), (1.0, 1.0, 0.0));
        let enter = MotionKind::WindowEnter.spec();
        let (o, s, y) = window_enter(enter.progress(200.0));
        assert_eq!((o, s, y), (1.0, 1.0, 0.0));
        assert!(window_enter(0.5).0 > 0.0);

        assert_eq!(window_leave(0.0), (1.0, 1.0, 0.0));
        assert!(approx(window_leave(1.0).0, 0.0));
        assert!(approx(window_leave(1.0).1, 0.995));
        assert!(approx(window_leave(1.0).2, 3.0));

        assert_eq!(page_enter(0.0), (0.0, 6.0));
        assert_eq!(page_enter(1.0), (1.0, 0.0));
        assert_eq!(page_exit(0.0), (1.0, 0.0));
        assert!(approx(page_exit(1.0).0, 0.0));
        assert!(approx(page_exit(1.0).1, -4.0));
        assert_eq!(
            page_enter(MotionKind::PageEnter.spec().progress(200.0)),
            (1.0, 0.0)
        );
        assert!(approx(
            page_exit(MotionKind::PageExit.spec().progress(140.0)).0,
            0.0
        ));
    }

    #[test]
    fn theme_and_refresh_sweeps_reach_max_at_the_end() {
        let max = 512.0;
        assert_eq!(theme_circle_radius(0.0, max), 0.0);
        assert_eq!(theme_circle_radius(1.0, max), max);
        assert_eq!(
            theme_circle_radius(MotionKind::ThemeReveal.spec().progress(750.0), max),
            max
        );
        assert_eq!(theme_circle_radius(0.5, max).round(), 256.0);
        assert_eq!(theme_circle_radius(f32::NAN, max), 0.0);
        assert_eq!(theme_circle_radius(1.0, f32::NAN), 0.0);

        assert_eq!(refresh_sweep_radius(0.0, max), 0.0);
        assert_eq!(refresh_sweep_radius(1.0, max), max);
        assert_eq!(
            refresh_sweep_radius(MotionKind::RefreshSweep.spec().progress(600.0), max),
            max
        );
        assert!(refresh_sweep_radius(0.5, max) > theme_circle_radius(0.5, max));
    }

    #[test]
    fn alert_timeline_hits_its_key_times() {
        let start = alert_channels(0.0);
        assert_eq!(start.card_opacity, 0.0);
        assert_eq!(start.pill_width_factor, 0.0);
        assert_eq!(start.pill_scale, 0.2);
        assert_eq!(start.pill_opacity, 0.0);
        assert_eq!(start.badge_opacity, 0.0);
        assert_eq!(start.badge_scale, 0.0);
        assert_eq!(start.ring_opacity, 0.6);
        assert_eq!(start.glow_opacity, 0.0);
        assert_eq!(start.text_opacity, 0.0);
        assert_eq!(start.text_offset_y, 10.0);
        assert_eq!(start.shine_x, 0.0);

        // 180 ms: card fade begins, pill expansion has not started.
        let at_180 = alert_channels(180.0);
        assert_eq!(at_180.card_opacity, 0.0);
        assert_eq!(at_180.pill_width_factor, 0.0);
        assert!(at_180.pill_scale > 0.2);

        // 380 ms: card is in, expansion is running, text starts to rise.
        let at_380 = alert_channels(380.0);
        assert_eq!(at_380.card_opacity, 1.0);
        assert!(at_380.pill_width_factor > 0.0 && at_380.pill_width_factor < 1.0);
        assert_eq!(at_380.text_offset_y, 10.0);
        assert_eq!(at_380.text_opacity, 0.0);

        // 620 ms: expansion done, shine starts, text is mostly in.
        let at_620 = alert_channels(620.0);
        assert_eq!(at_620.pill_width_factor, 1.0);
        assert_eq!(at_620.badge_opacity, 1.0);
        assert_eq!(at_620.badge_scale, 1.0);
        assert_eq!(at_620.shine_x, 0.0);
        assert!(at_620.text_opacity > 0.5);
        assert!(at_620.text_offset_y < 10.0);

        // 5000 ms: full display state, text-out begins.
        let at_5000 = alert_channels(5000.0);
        assert_eq!(at_5000.pill_width_factor, 1.0);
        assert_eq!(at_5000.pill_opacity, 1.0);
        assert_eq!(at_5000.badge_opacity, 1.0);
        assert_eq!(at_5000.ring_opacity, 0.0);
        assert_eq!(at_5000.text_opacity, 1.0);
        assert_eq!(at_5000.shine_x, 1.0);
        assert_eq!(at_5000.text_offset_y, 0.0);

        // 5150 ms: shrink begins; 5450: badge-out begins.
        let at_5150 = alert_channels(5150.0);
        assert_eq!(at_5150.pill_width_factor, 1.0);
        assert_eq!(at_5150.badge_opacity, 1.0);
        let at_5450 = alert_channels(5450.0);
        assert!(at_5450.pill_width_factor < 1.0);
        assert!(at_5450.pill_opacity < 1.0);
        assert_eq!(at_5450.badge_opacity, 1.0);
        assert_eq!(at_5450.badge_scale, 1.0);

        // 5750 ms: shrink and badge-out are complete; pill holds 0.35 opacity.
        let at_5750 = alert_channels(5750.0);
        assert_eq!(at_5750.pill_width_factor, 0.0);
        assert!(approx(at_5750.pill_opacity, 0.35));
        assert_eq!(at_5750.badge_opacity, 0.0);
        assert_eq!(at_5750.badge_scale, 0.0);
        assert_eq!(at_5750.text_opacity, 0.0);
        assert_eq!(at_5750.glow_opacity, 0.0);

        // Width helpers use the measured pill width.
        assert!(approx(start.pill_width(600.0), 64.0));
        assert!(approx(at_5000.pill_width(600.0), 600.0));
        assert!(approx(at_5750.pill_width(600.0), 64.0));
        assert!(approx(at_5000.shine_offset(600.0), 712.0));
    }

    #[test]
    fn alert_frame_is_finite_across_the_whole_timeline() {
        for step in 0..=585 {
            let frame = alert_channels(step as f32 * 10.0);
            assert!(finite(&[
                frame.card_opacity,
                frame.pill_width_factor,
                frame.pill_scale,
                frame.pill_opacity,
                frame.badge_opacity,
                frame.badge_scale,
                frame.ring_opacity,
                frame.ring_scale,
                frame.glow_opacity,
                frame.glow_scale,
                frame.follow,
                frame.text_opacity,
                frame.text_offset_y,
                frame.shine_x,
            ]));
            assert!((0.0..=1.0).contains(&frame.card_opacity));
            assert!((0.0..=1.0).contains(&frame.pill_width_factor));
            assert!((0.0..=1.0).contains(&frame.text_opacity));
            assert!((0.0..=1.0).contains(&frame.shine_x));
        }
        assert!(alert_channels(-10.0).pill_scale.is_finite());
        assert!(alert_channels(1.0e9).pill_scale.is_finite());
        assert!(alert_channels(f32::NAN).pill_scale.is_finite());
    }

    #[test]
    fn orb_samples_three_rings_and_low_tone_breathe() {
        let frame = orb(0.0);
        assert_eq!(frame.rings.len(), 3);
        assert!(approx(frame.rings[0].opacity, 0.85));
        assert!(approx(frame.rings[0].scale, 0.8));
        // Later rings keep the CSS base state until their positive delay elapses.
        assert_eq!(frame.rings[1].opacity, 1.0);
        assert_eq!(frame.rings[1].scale, 1.0);
        assert_eq!(frame.glow_blur_px, 5.0);
        assert_eq!(frame.blink_opacity, 1.0);

        // At 1.3 s the second ring starts at the from-state.
        let second = orb(1300.0);
        assert!(approx(second.rings[1].opacity, 0.85));
        assert!(approx(second.rings[1].scale, 0.8));
        assert!(second.rings[0].opacity < 0.85);

        // Halfway through the 2.4 s glow/blink loop.
        let mid = orb(1200.0);
        assert!(approx(mid.glow_blur_px, 13.0));
        assert!(approx(mid.blink_opacity, 0.3));

        // Ripple wraps after 4000 ms (first ring restarts).
        let wrapped = orb(4000.0);
        assert!(approx(wrapped.rings[0].opacity, 0.85));
        assert!(approx(wrapped.rings[0].scale, 0.8));

        for step in 0..=400 {
            let frame = orb(step as f32 * 10.0);
            for ring in frame.rings {
                assert!(finite(&[ring.opacity, ring.scale]));
            }
            assert!(finite(&[frame.glow_blur_px, frame.blink_opacity]));
            assert!((5.0..=13.0).contains(&frame.glow_blur_px));
            assert!((0.3..=1.0).contains(&frame.blink_opacity));
        }
    }

    #[test]
    fn photo_card_ripples_emit_half_as_often_at_the_original_speed() {
        assert_eq!(photo_card_rings(900.0)[0], orb(900.0).rings[0]);
        assert_eq!(photo_card_rings(2_599.0)[1].opacity, 0.0);
        assert_eq!(photo_card_rings(2_600.0)[1], orb(0.0).rings[0]);
        assert_eq!(photo_card_rings(4_000.0)[0].opacity, 0.0);
        assert_eq!(photo_card_rings(8_000.0)[0], orb(0.0).rings[0]);
    }

    #[test]
    fn grid_hover_staggers_nine_bits_on_entry_but_not_on_exit() {
        let mut grid = GridHover::default();
        grid.set_hovered(true, 1000.0);
        let early = grid.scales(1029.0);
        assert!(early[0] > 1.0);
        assert_eq!(early[1..], [1.0; 8]);
        assert_eq!(grid.scales(1460.0), [1.18; 9]);
        assert!(!grid.active(1460.0));

        grid.set_hovered(false, 1460.0);
        assert_eq!(grid.scales(1460.0), [1.18; 9]);
        let leaving = grid.scales(1490.0);
        assert!(leaving[0] < 1.18);
        assert_eq!(leaving, [leaving[0]; 9]);
        assert_eq!(grid.scales(1680.0), [1.0; 9]);
    }

    #[test]
    fn theme_toggle_holds_for_200_ms_then_morphs_in_either_direction() {
        let mut toggle = ThemeToggleMotion::new(false);
        toggle.set_dark(true, 1000.0);
        assert_eq!(toggle.sun_amount(1200.0), 0.0);
        assert!(toggle.sun_amount(1300.0) > 0.0);
        assert_eq!(toggle.sun_amount(1600.0), 1.0);
        assert!(!toggle.active(1600.0));
        toggle.set_dark(false, 1600.0);
        assert_eq!(toggle.sun_amount(1800.0), 1.0);
        assert_eq!(toggle.sun_amount(2200.0), 0.0);
    }

    #[test]
    fn refresh_spin_follows_the_four_keyframes() {
        let duration = MotionKind::RefreshSpin.spec().duration_ms;
        assert_eq!(duration, 1330.0);
        assert_eq!(refresh_spin_rotation(0.0), 0.0);
        assert!(approx(refresh_spin_rotation(duration * 0.10), -15.0));
        assert!(approx(refresh_spin_rotation(duration * 0.65), 370.0));
        assert!(approx(refresh_spin_rotation(duration * 0.80), 360.0));
        assert_eq!(refresh_spin_rotation(duration), 360.0);
        assert_eq!(refresh_spin_rotation(duration * 2.0), 360.0);
        assert_eq!(refresh_spin_rotation(-5.0), 0.0);
        assert!(refresh_spin_rotation(f32::NAN).is_finite());
        // The pull-back dips below the resting angle before the forward spin.
        assert!(refresh_spin_rotation(duration * 0.05) < 0.0);
    }

    #[test]
    fn reduced_motion_mapping_matches_the_baseline() {
        let stopped = [
            MotionKind::WindowEnter,
            MotionKind::WindowLeave,
            MotionKind::PageEnter,
            MotionKind::PageExit,
            MotionKind::ThemeReveal,
            MotionKind::RefreshSweep,
            MotionKind::RefreshSpin,
            MotionKind::SkeletonSheen,
            MotionKind::OrbRipple,
        ];
        for kind in MotionKind::ALL {
            assert_eq!(
                effective_reduced_motion(kind),
                stopped.contains(&kind),
                "{kind:?}"
            );
        }
        assert!(!effective_reduced_motion(MotionKind::Alert));
        assert!(!effective_reduced_motion(MotionKind::Hover));
        assert!(!effective_reduced_motion(MotionKind::DeleteConfirmPhoto));
        assert!(!effective_reduced_motion(MotionKind::TrayBlink));
    }

    #[test]
    fn no_timeline_ever_returns_nan() {
        let sizes = [
            -1000.0, -1.0, 0.0, 0.001, 1.0, 140.0, 200.0, 750.0, 5850.0, 1.0e9,
        ];
        for t in sizes {
            let (o, s, y) = window_enter(t);
            assert!(finite(&[o, s, y]));
            let (o, s, y) = window_leave(t);
            assert!(finite(&[o, s, y]));
            let (o, y) = page_enter(t);
            assert!(finite(&[o, y]));
            let (o, y) = page_exit(t);
            assert!(finite(&[o, y]));
            assert!(theme_circle_radius(t, 100.0).is_finite());
            assert!(refresh_sweep_radius(t, 100.0).is_finite());
            assert!(refresh_spin_rotation(t).is_finite());
            let frame = alert_channels(t);
            assert!(finite(&[
                frame.pill_scale,
                frame.shine_x,
                frame.text_opacity
            ]));
            let frame = orb(t);
            assert!(finite(&[frame.glow_blur_px, frame.blink_opacity]));
        }
        for t in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(window_enter(t).0.is_finite());
            assert!(page_exit(t).0.is_finite());
            assert!(theme_circle_radius(t, 10.0).is_finite());
            assert!(refresh_sweep_radius(t, 10.0).is_finite());
            assert!(refresh_spin_rotation(t).is_finite());
            assert!(alert_channels(t).pill_scale.is_finite());
            assert!(orb(t).blink_opacity.is_finite());
        }
    }

    #[test]
    fn lottie_play_forward_and_reverse_at_lottie_speed() {
        let mut play = LottiePlay::new(false, TRASH_LOTTIE_MS);
        assert_eq!(play.sample(0.0), 0.0);
        assert!(!play.is_animating(0.0));

        // Forward: linear over the full 166.7 ms.
        play.set_target(true, 1_000.0);
        assert!(play.is_animating(1_000.0));
        assert!(approx(
            play.sample(1_000.0 + TRASH_LOTTIE_MS as f64 / 2.0),
            0.5
        ));
        assert_eq!(play.sample(1_000.0 + TRASH_LOTTIE_MS as f64 + 5.0), 1.0);
        assert!(!play.is_animating(1_000.0 + TRASH_LOTTIE_MS as f64 + 5.0));

        // Reverse mid-flight keeps the current progress and reverses at the
        // same frame speed: 0.5 → 0 takes half the forward duration.
        let mut play = LottiePlay::new(false, 700.0);
        play.set_target(true, 0.0);
        let mid = play.sample(350.0);
        assert!(approx(mid, 0.5));
        play.set_target(false, 350.0);
        assert!(approx(play.sample(350.0), 0.5));
        assert!(approx(play.sample(350.0 + 350.0 / 2.0), 0.25));
        assert_eq!(play.sample(1_000.0), 0.0);

        // Resting at the target already is a no-op.
        let mut idle = LottiePlay::new(true, MENU_LOTTIE_MS);
        idle.set_target(true, 500.0);
        assert_eq!(idle.sample(500.0), 1.0);
        assert!(!idle.is_animating(500.0));

        // Non-finite clock samples stay finite.
        let mut play = LottiePlay::new(false, MENU_LOTTIE_MS);
        play.set_target(true, 0.0);
        assert!(approx(play.sample(f64::NAN), 0.0));
        assert!(!play.sample(f64::INFINITY).is_nan());
    }

    #[test]
    fn orb_clock_wraps_onto_the_joint_period_after_settling() {
        assert_eq!(wrap_orb_clock_ms(3000.0), 3000.0);
        let short = wrap_orb_clock_ms(5200.0 + 1234.5);
        let long = wrap_orb_clock_ms(5200.0 + 24_000.0 * 5000.0 + 1234.5);
        assert_eq!(short, long, "the wrapped phase repeats every 24 s");
        assert!(wrap_orb_clock_ms(86_400_000.0) < 30_000.0, "9 days stay small");
        // The wrapped sample gives the same frames as the unwrapped one.
        let long_frames = orb(wrap_orb_clock_ms(100_000.0 + 777.25));
        let short_frames = orb(wrap_orb_clock_ms(100_000.0 + 24_000.0 + 777.25));
        assert_eq!(long_frames.glow_blur_px, short_frames.glow_blur_px);
        assert_eq!(long_frames.blink_opacity, short_frames.blink_opacity);
        for (left, right) in long_frames.rings.iter().zip(short_frames.rings.iter()) {
            assert!(approx(left.scale, right.scale));
            assert!(approx(left.opacity, right.opacity));
        }
    }
}
