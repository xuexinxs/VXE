//! Soft refresh ripple ("柔光波纹") timing and ring texture.
//!
//! The wave is driven purely by the global refresh clock
//! (`refresh_started` / `refresh_finished` / `refreshing`): two soft rings
//! spread from the refresh button (140 ms apart), cards pulse/highlight while
//! the data is loading, and numbers bump when the data arrives.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{App, Bounds, Corners, Div, RenderImage, Window, canvas, div, px};
use image::RgbaImage;

/// Base diameter (design px) of one ring before scaling.
pub const RIPPLE_BASE_PX: f32 = 64.0;
/// Second ring starts this long after the first.
pub const RIPPLE_RING_DELAY_MS: f64 = 140.0;
/// How long the wave keeps expanding after the data arrives.
pub const RIPPLE_TAIL_MS: f64 = 550.0;
/// Hyperbolic growth constant while the refresh is still running.
const RIPPLE_GROW_K_MS: f64 = 650.0;
/// Card border pulse at refresh start.
pub const CARD_PULSE_MS: f64 = 550.0;
/// Border highlight fade-out after the data arrives.
pub const CARD_GLOW_FADE_MS: f64 = 220.0;
/// Number bump/float after the data arrives.
pub const NUM_BUMP_MS: f64 = 450.0;
/// Ring texture edge in pixels (painted stretched to the live diameter).
pub const RIPPLE_RING_SIZE: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RippleRing {
    pub scale: f32,
    pub opacity: f32,
}

/// Derived refresh effect state for one frame (all surfaces read the same).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RefreshFx {
    pub active: bool,
    /// Card border highlight 0..1 (on while loading, fades after data).
    pub glow: f32,
    /// `(spread_px, alpha)` of the card pulse ring right after refresh start.
    pub pulse: Option<(f32, f32)>,
    /// 0..1 progress of the number bump after the data arrived.
    pub bump: Option<f32>,
    pub rings: [Option<RippleRing>; 2],
}

impl RefreshFx {
    /// Sine-shaped lift/highlight weight (0 at the ends, 1 at the middle).
    pub fn bump_weight(&self) -> f32 {
        self.bump.map(bump_weight).unwrap_or(0.0)
    }
}

fn ring_progress(local_ms: f64, finish_local_ms: Option<f64>) -> f32 {
    if local_ms <= 0.0 {
        return 0.0;
    }
    let Some(finish) = finish_local_ms else {
        return (local_ms / (local_ms + RIPPLE_GROW_K_MS)) as f32;
    };
    let p0 = if finish <= 0.0 {
        0.0
    } else {
        (finish / (finish + RIPPLE_GROW_K_MS)) as f32
    };
    let t = ((local_ms - finish) / RIPPLE_TAIL_MS).clamp(0.0, 1.0) as f32;
    let eased = 1.0 - (1.0 - t) * (1.0 - t);
    p0 + (1.0 - p0) * eased
}

/// Ring samples at `age_ms` (since refresh start); `finish_age_ms` is the
/// refresh duration once the data has arrived.
pub fn ripple_rings(age_ms: f64, finish_age_ms: Option<f64>) -> [Option<RippleRing>; 2] {
    let mut rings = [None; 2];
    for (index, slot) in rings.iter_mut().enumerate() {
        let delay = index as f64 * RIPPLE_RING_DELAY_MS;
        let local = age_ms - delay;
        if local <= 0.0 {
            continue;
        }
        let finish_local = finish_age_ms.map(|finish| finish - delay);
        let progress = ring_progress(local, finish_local);
        if progress >= 1.0 {
            continue;
        }
        let opacity = 0.95 * (1.0 - progress.powf(1.6));
        if opacity <= 0.002 {
            continue;
        }
        *slot = Some(RippleRing {
            scale: 0.15 + 23.85 * progress,
            opacity,
        });
    }
    rings
}

pub fn ripple_active(age_ms: f64, finish_age_ms: Option<f64>, refreshing: bool) -> bool {
    refreshing
        || finish_age_ms.is_some_and(|finish| age_ms < finish + RIPPLE_TAIL_MS)
}

pub fn refresh_glow(refreshing: bool, age_ms: f64, finish_age_ms: Option<f64>) -> f32 {
    if refreshing {
        1.0
    } else if let Some(finish) = finish_age_ms {
        let t = ((age_ms - finish) / CARD_GLOW_FADE_MS).clamp(0.0, 1.0) as f32;
        1.0 - t
    } else {
        0.0
    }
}

/// `(spread_px, alpha)` of the expanding card pulse ring at refresh start.
pub fn card_pulse(age_ms: f64) -> Option<(f32, f32)> {
    if !(0.0..CARD_PULSE_MS).contains(&age_ms) {
        return None;
    }
    let t = (age_ms / CARD_PULSE_MS) as f32;
    let eased = 1.0 - (1.0 - t) * (1.0 - t);
    Some((10.0 * eased, 0.85 * (1.0 - eased)))
}

/// 0..1 progress of the post-refresh number bump (`age_ms` since start and
/// the refresh duration once finished).
pub fn number_bump(age_ms: f64, finish_age_ms: Option<f64>) -> Option<f32> {
    let finish = finish_age_ms?;
    let since = age_ms - finish;
    if !(0.0..NUM_BUMP_MS).contains(&since) {
        return None;
    }
    Some((since / NUM_BUMP_MS) as f32)
}

pub fn bump_weight(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    (std::f32::consts::PI * t).sin().max(0.0).powf(1.4)
}

/// Derive the whole effect state from the global refresh clock.
pub fn refresh_fx(
    refreshing: bool,
    age_ms: Option<f64>,
    finish_age_ms: Option<f64>,
    reduce_motion: bool,
) -> RefreshFx {
    let Some(age_ms) = age_ms else {
        return RefreshFx::default();
    };
    if reduce_motion {
        return RefreshFx::default();
    }
    let finish_age_ms = if refreshing { None } else { finish_age_ms };
    if !ripple_active(age_ms, finish_age_ms, refreshing) {
        return RefreshFx::default();
    }
    RefreshFx {
        active: true,
        glow: refresh_glow(refreshing, age_ms, finish_age_ms),
        pulse: card_pulse(age_ms),
        bump: number_bump(age_ms, finish_age_ms),
        rings: ripple_rings(age_ms, finish_age_ms),
    }
}

const RIPPLE_STOPS: [(f32, [f32; 4]); 5] = [
    (0.44, [1.0, 1.0, 1.0, 0.0]),
    (0.60, [1.0, 1.0, 1.0, 0.52]),
    (0.67, [130.0 / 255.0, 165.0 / 255.0, 1.0, 0.30]),
    (0.73, [1.0, 1.0, 1.0, 0.16]),
    (0.80, [1.0, 1.0, 1.0, 0.0]),
];

/// CPU-side ring texture matching the preview's radial gradient.
pub fn ripple_ring_rgba() -> RgbaImage {
    let n = RIPPLE_RING_SIZE as f32;
    let center = n * 0.5;
    // CSS radial-gradient(circle) defaults to farthest-corner.
    let radius = center * std::f32::consts::SQRT_2;
    RgbaImage::from_fn(RIPPLE_RING_SIZE, RIPPLE_RING_SIZE, |x, y| {
        let dx = x as f32 + 0.5 - center;
        let dy = y as f32 + 0.5 - center;
        let dist = (dx * dx + dy * dy).sqrt();
        let d = (dist / radius).clamp(0.0, 1.0);
        let mut color = [0.0f32; 4];
        for pair in RIPPLE_STOPS.windows(2) {
            let (o0, c0) = pair[0];
            let (o1, c1) = pair[1];
            if (o0..=o1).contains(&d) {
                let t = if o1 > o0 { (d - o0) / (o1 - o0) } else { 0.0 };
                for (slot, (a, b)) in color.iter_mut().zip(c0.iter().zip(c1.iter())) {
                    *slot = a + (b - a) * t;
                }
                break;
            }
        }
        // The preview's element clips its gradient to a circle (`border-radius:
        // 50%`); the square texture must do the same or the ring's tail gets
        // cut along the texture edges. Keep two empty texels at the border so
        // the quad's outer pixel row never filters ring texels.
        let circle = (center - 2.0 + 0.5 - dist).clamp(0.0, 1.0);
        image::Rgba([
            (color[0] * 255.0).round().clamp(0.0, 255.0) as u8,
            (color[1] * 255.0).round().clamp(0.0, 255.0) as u8,
            (color[2] * 255.0).round().clamp(0.0, 255.0) as u8,
            (color[3] * circle * 255.0).round().clamp(0.0, 255.0) as u8,
        ])
    })
}

pub fn ripple_ring_texture() -> Arc<RenderImage> {
    crate::glass::render_image(ripple_ring_rgba())
}

/// Shared ripple overlay: absolutely positioned rings clipped by the parent
/// view (the caller supplies the rounded overflow-hidden container).
pub fn ripple_layer(
    origin: (f32, f32),
    zoom: f32,
    rings: [Option<RippleRing>; 2],
    image: Arc<RenderImage>,
    corner_radius: f32,
) -> Div {
    let mut layer = div().absolute().inset_0();
    for ring in rings.into_iter().flatten() {
        if ring.opacity <= 0.002 || !ring.scale.is_finite() {
            continue;
        }
        let diameter = RIPPLE_BASE_PX * zoom.max(0.01) * ring.scale;
        if !diameter.is_finite() || diameter <= 0.0 {
            continue;
        }
        let image = image.clone();
        let mask = Corners {
            top_left: px(corner_radius),
            top_right: px(corner_radius),
            bottom_right: px(corner_radius),
            bottom_left: px(corner_radius),
        };
        layer = layer.child(
            div()
                .absolute()
                .left(px(origin.0 - diameter * 0.5))
                .top(px(origin.1 - diameter * 0.5))
                .w(px(diameter))
                .h(px(diameter))
                .opacity(ring.opacity)
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds: Bounds<gpui::Pixels>, _, window: &mut Window, _: &mut App| {
                            if f32::from(bounds.size.width) <= 0.0
                                || f32::from(bounds.size.height) <= 0.0
                            {
                                return;
                            }
                            let _ = window.paint_image_with_mask(
                                bounds,
                                bounds,
                                Corners::default(),
                                mask,
                                image.clone(),
                                0,
                                false,
                            );
                        },
                    )
                    .size_full(),
                ),
        );
    }
    layer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 0.01, "expected {b}, got {a}");
    }

    #[test]
    fn rings_spread_delayed_and_fade_after_data() {
        assert_eq!(ripple_rings(0.0, None), [None, None]);
        // The second ring starts 140 ms after the first.
        let early = ripple_rings(100.0, None);
        assert!(early[0].is_some());
        assert!(early[1].is_none());
        let both = ripple_rings(200.0, None);
        assert!(both[0].is_some() && both[1].is_some());
        let a = both[0].unwrap();
        let b = ripple_rings(900.0, None)[0].unwrap();
        assert!(b.scale > a.scale, "wave keeps expanding while loading");
        assert!(b.opacity < a.opacity, "wave fades as it grows");

        // After the data arrives the wave finishes its tail and disappears.
        let finish = 300.0;
        let tail = ripple_rings(finish + 200.0, Some(finish));
        assert!(tail[0].is_some() && tail[1].is_some());
        let end = ripple_rings(finish + RIPPLE_TAIL_MS + 1.0, Some(finish));
        assert_eq!(end, [None, None]);
        assert!(!ripple_active(
            finish + RIPPLE_TAIL_MS + 1.0,
            Some(finish),
            false
        ));
        // Fast refresh still shows the delayed ring during the fade-out.
        let fast = ripple_rings(200.0, Some(50.0));
        assert!(fast[1].is_some(), "delayed ring starts during the tail");
    }

    #[test]
    fn card_pulse_glow_and_number_bump_follow_the_clock() {
        let fx = refresh_fx(false, Some(100.0), Some(100.0), false);
        assert!(fx.active);
        assert!(fx.pulse.is_some());
        assert!(fx.bump.is_some());
        near(fx.glow, 1.0);
        // Glow fades after the data arrives; the bump peaks mid-way.
        let later = refresh_fx(false, Some(100.0 + 300.0), Some(100.0), false);
        assert!(later.glow < 1.0 && later.glow >= 0.0);
        assert!(later.bump.is_some());
        let weight = refresh_fx(false, Some(100.0 + NUM_BUMP_MS * 0.35), Some(100.0), false)
            .bump_weight();
        assert!(weight > 0.8, "peak lift/highlight: {weight}");
        near(bump_weight(0.0), 0.0);
        near(bump_weight(1.0), 0.0);
        // Screen-reader / reduced motion: nothing animates.
        let reduced = refresh_fx(true, Some(150.0), None, true);
        assert_eq!(reduced, RefreshFx::default());
        // Past the tail nothing stays active.
        let done = refresh_fx(false, Some(2000.0), Some(200.0), false);
        assert_eq!(done, RefreshFx::default());
    }

    #[test]
    fn ring_texture_has_a_soft_transparent_band() {
        let image = ripple_ring_rgba();
        let center = image.get_pixel(RIPPLE_RING_SIZE / 2, RIPPLE_RING_SIZE / 2);
        assert_eq!(center.0[3], 0, "hollow centre");
        let corner = image.get_pixel(0, 0);
        assert_eq!(corner.0[3], 0, "transparent outside the band");
        // Outside the CSS circle clip (`border-radius: 50%`) the texture is
        // empty, even where the farthest-corner gradient would still be opaque.
        let outside = image.get_pixel(228, 218);
        assert_eq!(outside.0[3], 0, "transparent outside the inscribed circle");
        for y in [RIPPLE_RING_SIZE - 1, RIPPLE_RING_SIZE - 2] {
            assert_eq!(
                image.get_pixel(RIPPLE_RING_SIZE / 2, y).0[3],
                0,
                "empty border row {y}"
            );
        }
        // Around 60% of the farthest-corner radius the ring is brightest.
        let r = (RIPPLE_RING_SIZE as f32 * 0.5 * std::f32::consts::SQRT_2 * 0.60) as u32;
        let band = image.get_pixel(RIPPLE_RING_SIZE / 2 + r, RIPPLE_RING_SIZE / 2);
        assert!(band.0[3] > 80, "ring alpha {}", band.0[3]);
        assert!(band.0[0] >= 200 && band.0[2] >= 200, "soft white band");
    }
}
