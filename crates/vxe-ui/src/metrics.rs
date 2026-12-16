//! Design-pixel → GPUI layout scaling.
//!
//! The main window owns a 1040×720 design canvas rendered at the fixed `0.8×`
//! content scale. `ui_scale` only grows the native window; icons, text, paddings
//! and corner radii keep their original design size while the extra client area
//! is used by the responsive page layout. Popup / tooltip / alert use their own
//! user scales; add, inspector, background and menu are fixed 1×. All rules delegate to
//! `vxe_core::ui_logic::metrics::surface_scale` so a GPUI surface always agrees with
//! the physical window spec in `vxe_core::surface`.
//!
//! Use [`Metrics::s`] for every layout value and [`Metrics::font`] for the matching
//! text size; never pass raw design pixels to GPUI.

use vxe_core::surface::{SizeInputs, SurfaceId, window_spec};
use vxe_core::ui_logic::metrics::{SurfaceScaleKind, surface_scale};

/// Main-window design width (before zoom).
pub const MAIN_LOGICAL_WIDTH: f32 = 1040.0;
/// Main-window design height (before zoom).
pub const MAIN_LOGICAL_HEIGHT: f32 = 720.0;
/// Main-window design → native zoom at 100% (`1040 × 0.8 = 832`).
pub const MAIN_ZOOM: f32 = 0.8;
/// Main window corner radius before scaling.
pub const MAIN_CORNER_RADIUS: f32 = 24.0;

/// Per-surface scaling state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// Design-pixel multiplier for this surface.
    pub zoom: f32,
    /// Freeze decorative motion while keeping the alert timeline running.
    pub reduced_motion: bool,
}

impl Metrics {
    /// Metrics for the main window.
    ///
    /// The main-window content scale grows only up to [`MAIN_ZOOM`]; the user
    /// `ui_scale` above 1× is applied by [`main_outer_size`] to the native
    /// window bounds instead. This keeps icons, type and radii consistent when
    /// the window is made larger for a high-resolution monitor. Scaling below
    /// 1× still shrinks the content with the window, so the slider's small end
    /// remains usable.
    pub fn main(ui_scale: f32) -> Self {
        let scale = surface_scale(SurfaceScaleKind::Ui, Some(ui_scale as f64)) as f32;
        Self {
            zoom: MAIN_ZOOM * scale.min(1.0),
            reduced_motion: false,
        }
    }

    /// Metrics for a surface.
    ///
    /// - `Main` behaves like [`Metrics::main`];
    /// - `Popup` / `Tooltip` / `Alert` clamp to the core `[0.5, 2.0]` window;
    /// - `Add` / `Inspector` / `Bg` / `Menu` are fixed 1× (the menu shares the
    ///   add-window rule).
    pub fn surface(id: SurfaceId, scale: f32) -> Self {
        if id == SurfaceId::Main {
            return Self::main(scale);
        }
        let kind = match id {
            SurfaceId::Popup => SurfaceScaleKind::Popup,
            SurfaceId::Tooltip => SurfaceScaleKind::Tip,
            SurfaceId::Alert => SurfaceScaleKind::Alert,
            // The tray menu is a fixed-size popup like the add window.
            SurfaceId::Add | SurfaceId::Menu => SurfaceScaleKind::Add,
            SurfaceId::Inspector => SurfaceScaleKind::Inspector,
            SurfaceId::Bg => SurfaceScaleKind::Bg,
            SurfaceId::Main => SurfaceScaleKind::Ui,
        };
        let zoom = surface_scale(kind, Some(scale as f64)) as f32;
        Self {
            zoom,
            reduced_motion: false,
        }
    }

    /// Attach the reduced-motion preference.
    pub fn with_reduced_motion(mut self, reduced_motion: bool) -> Self {
        self.reduced_motion = reduced_motion;
        self
    }

    /// Scale a design-pixel value into this surface's layout pixels.
    pub fn s(&self, design_px: f32) -> f32 {
        design_px * self.zoom
    }

    /// Scale a CSS font size, snapping to the 0.5 px grid (Font plan A).
    ///
    /// The main window's `0.8` zoom lands small CJK sizes on fractional logical
    /// sizes (`13.5 → 10.8`); the 0.5 px grid keeps glyph rasterisation on
    /// device pixels at 100 % DPI while layout stays on [`Metrics::s`]. Fixed
    /// 1× surfaces keep their exact designed sizes (`11.05`, …): measurement
    /// showed snapping those drifts from the original baseline instead of sharpening.
    pub fn font(&self, design_px: f32) -> f32 {
        let raw = design_px * self.zoom;
        if (self.zoom - 1.0).abs() < f32::EPSILON {
            return raw;
        }
        ((raw * 2.0).round() / 2.0).max(0.5)
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            reduced_motion: false,
        }
    }
}

/// Native main-window size: `1040 × 720 × 0.8 × ui_scale`, resolved by the same
/// core rule as `window_spec(SurfaceId::Main)`.
pub fn main_outer_size(ui_scale: f32) -> (f32, f32) {
    let (width, height) =
        window_spec(SurfaceId::Main).resolve_size(SizeInputs::new(0, ui_scale as f64));
    (width as f32, height as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() < 1e-4
    }

    #[test]
    fn main_sizes_at_common_scales() {
        assert_eq!(main_outer_size(1.0), (832.0, 576.0));
        assert_eq!(main_outer_size(1.25), (1040.0, 720.0));
        assert_eq!(main_outer_size(0.5), (416.0, 288.0));
        assert_eq!(main_outer_size(2.0), (1664.0, 1152.0));
        assert_eq!(Metrics::main(1.0).zoom, 0.8);
        assert_eq!(Metrics::main(1.25).zoom, 0.8);
        assert_eq!(Metrics::main(0.5).zoom, 0.4);
        assert_eq!(Metrics::main(2.0).zoom, 0.8);
    }

    #[test]
    fn main_size_ties_to_core_window_spec() {
        for ui_scale in [0.5f32, 0.75, 1.0, 1.25, 1.5, 2.0] {
            let core =
                window_spec(SurfaceId::Main).resolve_size(SizeInputs::new(0, ui_scale as f64));
            let own = main_outer_size(ui_scale);
            assert!(
                approx(own.0, core.0 as f32) && approx(own.1, core.1 as f32),
                "ui_scale={ui_scale}: got {own:?}, want {core:?}"
            );
        }
    }

    #[test]
    fn design_pixels_scale_with_zoom() {
        let metrics = Metrics::main(1.0); // zoom 0.8
        assert!(approx(metrics.s(1040.0), 832.0));
        assert!(approx(metrics.s(720.0), 576.0));
        // Font plan A: sizes snap to the 0.5 px grid (14.4 → 14.5).
        assert!(approx(metrics.font(18.0), 14.5));
        assert!(approx(metrics.font(30.0), 24.0));
        assert!(approx(metrics.font(13.5), 11.0), "10.8 snaps to the grid");
        // Fixed 1× surfaces keep their exact designed sizes.
        let fixed = Metrics::default();
        assert!(approx(fixed.font(11.05), 11.05));
        assert!(approx(metrics.s(24.0), 19.2), "r-window under main zoom");

        let popup = Metrics::surface(SurfaceId::Popup, 1.25);
        assert_eq!(popup.zoom, 1.25);
        assert!(approx(popup.s(345.0), 431.25));
    }

    #[test]
    fn scale_clamps_and_fallbacks() {
        // Main content scale is fixed; the window scale is resolved separately.
        assert_eq!(Metrics::main(0.4).zoom, 0.8);
        assert_eq!(Metrics::main(2.5).zoom, 0.8);
        assert_eq!(Metrics::main(f32::NAN).zoom, 0.8);

        // Overlay surfaces clamp to [0.5, 2.0].
        assert_eq!(Metrics::surface(SurfaceId::Popup, 3.0).zoom, 2.0);
        assert_eq!(Metrics::surface(SurfaceId::Popup, 0.25).zoom, 0.5);
        assert_eq!(Metrics::surface(SurfaceId::Tooltip, 3.0).zoom, 2.0);
        assert_eq!(Metrics::surface(SurfaceId::Alert, 0.1).zoom, 0.5);

        // Fixed surfaces ignore the user scale.
        for id in [
            SurfaceId::Add,
            SurfaceId::Inspector,
            SurfaceId::Menu,
            SurfaceId::Bg,
        ] {
            assert_eq!(Metrics::surface(id, 1.75).zoom, 1.0, "{id:?}");
        }

        // Main delegates to the fixed content rule.
        assert_eq!(Metrics::surface(SurfaceId::Main, 1.25).zoom, 0.8);
    }

    #[test]
    fn surface_sizes_tie_to_core_window_spec() {
        use vxe_core::ui_logic::metrics::{
            POPUP_WIDTH, alert_size, popup_design_height_for_count, tooltip_design_height,
        };

        let popup = Metrics::surface(SurfaceId::Popup, 1.25);
        let core = window_spec(SurfaceId::Popup).resolve_size(SizeInputs::new(2, 1.25));
        assert!(approx(popup.s(POPUP_WIDTH as f32), core.0 as f32));
        assert!(approx(
            popup.s(popup_design_height_for_count(2) as f32),
            core.1 as f32
        ));

        let tooltip = Metrics::surface(SurfaceId::Tooltip, 2.0);
        let core = window_spec(SurfaceId::Tooltip).resolve_size(SizeInputs::new(3, 2.0));
        assert!(approx(tooltip.s(243.1), core.0 as f32));
        assert!(approx(
            tooltip.s(tooltip_design_height(3) as f32),
            core.1 as f32
        ));

        let alert = Metrics::surface(SurfaceId::Alert, 0.5);
        let core = window_spec(SurfaceId::Alert).resolve_size(SizeInputs::new(0, 0.5));
        let design = alert_size(1.0);
        assert!(approx(alert.s(design.width as f32), core.0 as f32));
        assert!(approx(alert.s(design.height as f32), core.1 as f32));

        let cases = [
            (SurfaceId::Add, 459.0f32, 586.5f32),
            (SurfaceId::Inspector, 400.0, 630.0),
            (SurfaceId::Menu, 212.0, 170.0),
            (SurfaceId::Bg, 400.0, 630.0),
        ];
        for (id, width, height) in cases {
            let metrics = Metrics::surface(id, 1.5);
            let core = window_spec(id).resolve_size(SizeInputs::new(0, 1.5));
            assert!(approx(metrics.s(width), core.0 as f32), "{id:?}");
            assert!(approx(metrics.s(height), core.1 as f32), "{id:?}");
        }
    }

    #[test]
    fn reduced_motion_flag_is_independent_of_zoom() {
        let metrics = Metrics::main(1.0);
        assert!(!metrics.reduced_motion);
        let reduced = metrics.with_reduced_motion(true);
        assert!(reduced.reduced_motion);
        assert_eq!(reduced.zoom, metrics.zoom);
        assert_eq!(Metrics::default().zoom, 1.0);
    }
}
