//! Typography roles for VXE surfaces.
//!
//! # Font families
//!
//! Both families come from `tokens.css` (`--font-body` / `--font-num`), with the
//! second family as the fallback:
//!
//! - [`FONT_BODY`] = `Microsoft YaHei`, fallback [`FONT_FALLBACK`] = `Segoe UI`;
//! - [`FONT_NUM`] = `Segoe UI`, fallback `Microsoft YaHei` (tabular numerals; never
//!   use YaHei digits for percentages).
//!
//! # Design sizes
//!
//! Tokens define the popup/overlay scale: 30 / 20 / 18 / 15 / 13 / 12
//! (`--fs-title`, `--fs-h2`, `--fs-label`, `--fs-body`, `--fs-hint`, `--fs-micro`).
//! The main window overrides them to 22 / 20 / 17 / 15 / 14
//! for h2 / label / body / hint / micro (title stays 30). Use the `main_*` constructors
//! for the 1040×720 canvas; [`TextSpec::scaled`] then applies `0.8 × ui_scale`.
//!
//! # Tracking
//!
//! Only two runs are tracked (`TEXT-SPEC.md`): the `VXE` wordmark (`+0.02em`) and the
//! brand name (`−0.03em`). GPUI `TextStyle` has no letter-spacing, so
//! [`tracked_advance`] adds the per-glyph advance while removing it from the final
//! glyph of the run (visual tracking has no trailing space).

use gpui::FontWeight;

use crate::metrics::Metrics;
#[cfg(test)]
use crate::tokens::Tokens;

/// Body family (first entry of `--font-body`).
pub const FONT_BODY: &str = "Microsoft YaHei";
/// Numeric family (first entry of `--font-num`).
pub const FONT_NUM: &str = "Segoe UI";
/// Monospace family (`Cascadia Code`; the card ident row falls back to Consolas
/// / Segoe UI on machines without it).
pub const FONT_MONO: &str = "Cascadia Code";
/// First fallback family.
#[cfg(test)]
pub const FONT_FALLBACK: &str = "Segoe UI";
/// Generic CSS fallback at the end of both stacks.
#[cfg(test)]
pub const FONT_SANS_SERIF: &str = "sans-serif";

/// Full `--font-body` stack from the embedded tokens (for GPUI font registration).
#[cfg(test)]
pub fn body_font_stack() -> &'static str {
    Tokens::dark().font_body()
}

/// Full `--font-num` stack from the embedded tokens.
#[cfg(test)]
pub fn num_font_stack() -> &'static str {
    Tokens::dark().font_num()
}

/// CSS/token title size.
pub const FS_TITLE: f32 = 30.0;
/// CSS/token h2 size.
pub const FS_H2: f32 = 20.0;
/// CSS/token label size.
pub const FS_LABEL: f32 = 18.0;
/// CSS/token body size.
pub const FS_BODY: f32 = 15.0;
/// CSS/token hint size.
pub const FS_HINT: f32 = 13.0;
/// CSS/token micro size.
pub const FS_MICRO: f32 = 12.0;

/// Main-window title size (unchanged from the token).
#[cfg(test)]
pub const FS_MAIN_TITLE: f32 = 30.0;
/// Main-window h2 override (`--fs-h2: 22px`).
#[cfg(test)]
pub const FS_MAIN_H2: f32 = 22.0;
/// Main-window label override (`--fs-label: 20px`).
#[cfg(test)]
pub const FS_MAIN_LABEL: f32 = 20.0;
/// Main-window body override (`--fs-body: 17px`).
#[cfg(test)]
pub const FS_MAIN_BODY: f32 = 17.0;
/// Main-window hint override (`--fs-hint: 15px`).
#[cfg(test)]
pub const FS_MAIN_HINT: f32 = 15.0;
/// Main-window micro override (`--fs-micro: 14px`).
#[cfg(test)]
pub const FS_MAIN_MICRO: f32 = 14.0;

/// Logo/wordmark tracking (`VXE`, +0.02em).
pub const TRACK_LOGO: f32 = 0.02;
/// Brand-name tracking (`星岚`, −0.03em).
#[cfg(test)]
pub const TRACK_BRAND: f32 = -0.03;

/// A text run's family, design size, weight and optional tracking.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSpec {
    pub family: &'static str,
    /// Design pixels (before [`TextSpec::scaled`]).
    pub size: f32,
    pub weight: FontWeight,
    /// Letter spacing in em; `0.0` for regular text.
    pub tracking_em: f32,
}

impl TextSpec {
    pub const fn new(family: &'static str, size: f32, weight: FontWeight) -> Self {
        Self {
            family,
            size,
            weight,
            tracking_em: 0.0,
        }
    }

    #[cfg(test)]
    pub fn with_tracking(mut self, tracking_em: f32) -> Self {
        self.tracking_em = tracking_em;
        self
    }

    pub fn with_weight(mut self, weight: FontWeight) -> Self {
        self.weight = weight;
        self
    }

    /// Apply a surface's zoom: `size = design_px × zoom` (18 × 0.8 = 14.4).
    pub fn scaled(self, metrics: Metrics) -> Self {
        Self {
            size: metrics.font(self.size),
            ..self
        }
    }

    /// Page/panel title (30, 700).
    pub fn title() -> Self {
        Self::new(FONT_BODY, FS_TITLE, FontWeight::BOLD)
    }

    /// Section heading (20, 700).
    pub fn h2() -> Self {
        Self::new(FONT_BODY, FS_H2, FontWeight::BOLD)
    }

    /// Row/card label (18, 400).
    pub fn label() -> Self {
        Self::new(FONT_BODY, FS_LABEL, FontWeight::NORMAL)
    }

    /// Body copy (15, 400).
    pub fn body() -> Self {
        Self::new(FONT_BODY, FS_BODY, FontWeight::NORMAL)
    }

    /// Secondary hint (13, 400).
    pub fn hint() -> Self {
        Self::new(FONT_BODY, FS_HINT, FontWeight::NORMAL)
    }

    /// Caption/micro text (12, 400).
    pub fn micro() -> Self {
        Self::new(FONT_BODY, FS_MICRO, FontWeight::NORMAL)
    }

    /// Numeric run (15, 400, Segoe UI tabular numerals).
    pub fn num() -> Self {
        Self::new(FONT_NUM, FS_BODY, FontWeight::NORMAL)
    }

    /// Main-window title (30, 700).
    #[cfg(test)]
    pub fn main_title() -> Self {
        Self::new(FONT_BODY, FS_MAIN_TITLE, FontWeight::BOLD)
    }

    /// Main-window body (17, 400).
    #[cfg(test)]
    pub fn main_body() -> Self {
        Self::new(FONT_BODY, FS_MAIN_BODY, FontWeight::NORMAL)
    }

    /// Main-window micro (14, 400).
    #[cfg(test)]
    pub fn main_micro() -> Self {
        Self::new(FONT_BODY, FS_MAIN_MICRO, FontWeight::NORMAL)
    }
}

/// Snap an already-scaled logical font size to the nearest whole device pixel.
///
/// The result is still in logical pixels, with a one-device-pixel minimum.
/// Keep the original size if DPI is nonfinite, below 50%, or the conversion overflows.
#[must_use]
#[cfg(test)]
pub fn snap_font_size_to_device_pixels(logical_px: f32, dpi_scale: f32) -> f32 {
    if !dpi_scale.is_finite() || dpi_scale < 0.5 {
        return logical_px;
    }
    let physical_px = logical_px * dpi_scale;
    if !physical_px.is_finite() {
        return logical_px;
    }
    physical_px.round().max(1.0) / dpi_scale
}

/// CSS weight → GPUI weight. Follows `TEXT-SPEC.md`: 700 → Bold, 800/900 → ExtraBold
/// (Microsoft YaHei collapses 600/800 to its Bold face).
#[cfg(test)]
pub fn css_weight(css: f32) -> FontWeight {
    let rounded = ((css / 100.0).round() * 100.0) as u16;
    match rounded {
        0..=100 => FontWeight::THIN,
        200 => FontWeight::EXTRA_LIGHT,
        300 => FontWeight::LIGHT,
        400 => FontWeight::NORMAL,
        500 => FontWeight::MEDIUM,
        600 => FontWeight::SEMIBOLD,
        700 => FontWeight::BOLD,
        800..=900 => FontWeight::EXTRA_BOLD,
        _ => FontWeight::NORMAL,
    }
}

/// Advance of one glyph inside a tracked run.
///
/// The letter-spacing is added between glyphs only: every glyph except the last one
/// in the run gets `base_advance + tracking_em × size`. For three `VXE` glyphs at
/// `+0.02em`, that is two extra advances.
pub fn tracked_advance(
    base_advance: f32,
    size: f32,
    tracking_em: f32,
    glyph_index: usize,
    glyph_count: usize,
) -> f32 {
    if glyph_count > 0 && glyph_index + 1 < glyph_count {
        base_advance + tracking_em * size
    } else {
        base_advance
    }
}

/// Placeholder for a tracked run (logo `VXE` / brand `星岚`).
///
/// GPUI cannot encode letter-spacing in `TextStyle`, so Step 4b primitives draw the
/// glyphs run-by-run using [`tracked_advance`]. This struct only stores the source
/// text and the spec; it performs no shaping or rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackedText {
    pub text: String,
    pub spec: TextSpec,
}

impl TrackedText {
    pub fn new(text: impl Into<String>, spec: TextSpec) -> Self {
        Self {
            text: text.into(),
            spec,
        }
    }

    pub fn glyph_count(&self) -> usize {
        self.text.chars().count()
    }

    /// Extra advance beyond the glyphs' natural widths: `(n − 1) × tracking × size`.
    #[cfg(test)]
    pub fn extra_tracking_advance(&self) -> f32 {
        let count = self.glyph_count();
        if count <= 1 {
            0.0
        } else {
            (count - 1) as f32 * self.spec.tracking_em * self.spec.size
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vxe_core::surface::SurfaceId;

    fn approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-5,
            "got {actual}, want {expected}"
        );
    }

    #[test]
    fn sizes_scale_with_zoom() {
        let metrics = Metrics::main(1.0); // zoom 0.8
        approx(TextSpec::label().scaled(metrics).size, 14.5); // 18 × 0.8 → snapped
        approx(TextSpec::body().scaled(metrics).size, 12.0); // 15 × 0.8
        approx(TextSpec::title().scaled(metrics).size, 24.0);
        approx(TextSpec::main_body().scaled(metrics).size, 13.5); // 17 × 0.8 → snapped
        approx(TextSpec::main_micro().scaled(metrics).size, 11.0); // 14 × 0.8 → snapped
        approx(
            TextSpec::body()
                .scaled(Metrics::surface(SurfaceId::Popup, 1.25))
                .size,
            19.0, // 15 × 1.25 → snapped
        );
    }

    #[test]
    fn font_size_snaps_to_physical_pixels_at_common_dpis() {
        // The sidebar labels start at 11 logical px at the default UI zoom.
        for (dpi_scale, expected_px, expected_logical) in [
            (1.0, 11.0, 11.0),
            (1.25, 14.0, 11.2),
            (1.5, 17.0, 11.333_333),
        ] {
            let snapped = snap_font_size_to_device_pixels(11.0, dpi_scale);
            approx(snapped, expected_logical);
            approx(snapped * dpi_scale, expected_px);
        }
        approx(snap_font_size_to_device_pixels(5.5, 1.0), 6.0);
        approx(snap_font_size_to_device_pixels(10.5, 1.25), 10.4);
    }

    #[test]
    fn font_size_snapping_keeps_at_least_one_physical_pixel() {
        approx(snap_font_size_to_device_pixels(0.1, 1.25), 0.8);
    }

    #[test]
    fn font_size_snapping_keeps_the_baseline_at_bad_dpi() {
        for dpi_scale in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -1.0,
            0.0,
            0.01,
            f32::MAX,
        ] {
            approx(snap_font_size_to_device_pixels(10.5, dpi_scale), 10.5);
        }
    }

    #[test]
    fn tracking_math_for_vxe_and_brand() {
        let size = 30.0;
        let bases = [10.0f32, 12.0, 14.0];
        let mut total = 0.0;
        for (index, base) in bases.iter().enumerate() {
            total += tracked_advance(*base, size, TRACK_LOGO, index, bases.len());
        }
        // Two gaps of +0.02em × 30 = 0.6 each.
        approx(total, 36.0 + 2.0 * 0.02 * size);
        // No trailing tracking on the last glyph.
        approx(tracked_advance(10.0, size, TRACK_LOGO, 2, 3), 10.0);
        approx(tracked_advance(10.0, size, TRACK_BRAND, 0, 2), 10.0 - 0.9);
        approx(tracked_advance(10.0, size, TRACK_BRAND, 1, 2), 10.0);
        approx(tracked_advance(10.0, size, TRACK_LOGO, 0, 1), 10.0);
        approx(tracked_advance(10.0, size, TRACK_LOGO, 0, 0), 10.0);

        let logo = TrackedText::new("VXE", TextSpec::title().with_tracking(TRACK_LOGO));
        assert_eq!(logo.glyph_count(), 3);
        approx(logo.extra_tracking_advance(), 2.0 * TRACK_LOGO * FS_TITLE);
        let brand = TrackedText::new("星岚", TextSpec::title().with_tracking(TRACK_BRAND));
        assert_eq!(brand.glyph_count(), 2);
        approx(brand.extra_tracking_advance(), TRACK_BRAND * FS_TITLE);
    }

    #[test]
    fn weight_mapping_matches_text_spec() {
        assert_eq!(css_weight(400.0), FontWeight::NORMAL);
        assert_eq!(css_weight(600.0), FontWeight::SEMIBOLD);
        assert_eq!(css_weight(700.0), FontWeight::BOLD);
        assert_eq!(css_weight(800.0), FontWeight::EXTRA_BOLD);
        assert_eq!(css_weight(900.0), FontWeight::EXTRA_BOLD);
        assert_eq!(css_weight(640.0), FontWeight::SEMIBOLD, "rounds to 600");
        assert_eq!(TextSpec::title().weight, FontWeight::BOLD);
        assert_eq!(TextSpec::h2().weight, FontWeight::BOLD);
        assert_eq!(TextSpec::body().weight, FontWeight::NORMAL);
    }

    #[test]
    fn font_families_come_from_tokens() {
        let dark = Tokens::dark();
        assert_eq!(dark.font_primary("font-body"), FONT_BODY);
        assert_eq!(dark.font_primary("font-num"), FONT_NUM);
        assert_eq!(dark.font_fallback("font-body"), Some(FONT_FALLBACK));
        assert_eq!(dark.font_fallback("font-num"), Some(FONT_BODY));
        assert!(dark.font_body().ends_with(FONT_SANS_SERIF));
        assert!(dark.font_num().contains(FONT_FALLBACK));
        assert_eq!(body_font_stack(), dark.font_body());
        assert_eq!(num_font_stack(), dark.font_num());
        assert_eq!(TextSpec::body().family, FONT_BODY);
        assert_eq!(TextSpec::num().family, FONT_NUM);
    }

    #[test]
    fn design_sizes_tie_to_tokens_and_main_overrides() {
        let dark = Tokens::dark();
        let cases = [
            ("fs-title", FS_TITLE),
            ("fs-h2", FS_H2),
            ("fs-label", FS_LABEL),
            ("fs-body", FS_BODY),
            ("fs-hint", FS_HINT),
            ("fs-micro", FS_MICRO),
        ];
        for (token, constant) in cases {
            approx(dark.length(token), constant);
        }
        assert_eq!(
            [
                FS_MAIN_H2,
                FS_MAIN_LABEL,
                FS_MAIN_BODY,
                FS_MAIN_HINT,
                FS_MAIN_MICRO
            ],
            [22.0, 20.0, 17.0, 15.0, 14.0]
        );
        assert_eq!(FS_MAIN_TITLE, dark.length("fs-title"));
        assert_eq!(TextSpec::main_title().size, TextSpec::title().size);
    }
}
