//! Glass background baking: window wallpaper + card backdrop textures.
//!
//! The pipeline is the optimized one from `rust/spikes/s3-glass`:
//!
//! 1. wallpaper cover fit (`ratio`, `dx`/`dy`, theme fill) — rayon bilinear;
//! 2. custom wallpapers only: backdrop blur (`bg_blur × scale`, CSS px = 2σ)
//!    plus `saturate(115%)`;
//! 3. dim overlay (`dim` %) and the `--win-bg` gradient (two `rgba()` stops,
//!    parsed from the theme token table);
//! 4. card backdrop: blur the finished window layer by `--card-blur × scale`
//!    and `saturate(--card-sat)`.
//!
//! Both blur passes use a rayon row-parallel separable 3-pass box blur whose
//! radius is derived from the Gaussian sigma (`r = round((√(1+4σ²)−1)/2)`),
//! which keeps the hot path allocation-free per row and pixel-exact at 1×.
//!
//! [`GlassTextures`] wraps the bakes as GPUI [`RenderImage`]s. `gpui-pre`'s
//! `RenderImage` stores BGRA frames (`assets.rs`: "A cached and processed
//! image, in BGRA format"), so each RGBA bake is channel-swapped before
//! `RenderImage::new(vec![image::Frame::new(bgra)])`.
//!
//! Baked textures are window-scoped: never share them across windows/devices.

use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use rayon::prelude::*;

use crate::theme::Theme;
use crate::wallpaper::{WallpaperParams, render_wallpaper};

/// Bytes per RGBA pixel.
const CH: usize = 4;
/// Saturation applied to a custom wallpaper backdrop (`saturate(115%)`).
pub const CUSTOM_BACKDROP_SATURATE: f32 = 1.15;
/// Blur fallback when `--card-blur` is missing from the token table.
const CARD_BLUR_FALLBACK: f32 = 10.0;
/// Saturation fallback when `--card-sat` is missing from the token table.
const CARD_SAT_FALLBACK: f32 = 1.6;

/// Fallback `--win-bg` stops (dark theme), used only if token parsing fails.
const DARK_WIN_BG: [[f32; 4]; 2] = [[28.0, 32.0, 42.0, 0.78], [16.0, 19.0, 26.0, 0.64]];
/// Fallback `--win-bg` stops (light theme), used only if token parsing fails.
const LIGHT_WIN_BG: [[f32; 4]; 2] = [[255.0, 255.0, 255.0, 0.40], [255.0, 255.0, 255.0, 0.26]];

// ---------------------------------------------------------------------------
// Parameters and results
// ---------------------------------------------------------------------------

/// Everything the background layer needs to bake.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackgroundParams {
    /// Wallpaper placement (ratio/pan/fill) plus the custom blur and dim state.
    pub wallpaper: WallpaperParams,
    /// `true` when the user supplied a wallpaper: enables the backdrop
    /// blur + saturation layer (`--bg-blur` / `saturate(115%)`).
    pub custom: bool,
}

impl Default for BackgroundParams {
    /// Built-in wallpaper: cover fit without the custom backdrop filter.
    fn default() -> Self {
        Self {
            wallpaper: WallpaperParams::builtin(),
            custom: false,
        }
    }
}

impl BackgroundParams {
    /// Built-in wallpaper: no custom backdrop filter.
    pub fn builtin() -> Self {
        Self::default()
    }

    /// Custom wallpaper with the editor's defaults (12 px blur, no dim).
    pub fn custom() -> Self {
        Self {
            wallpaper: WallpaperParams::default(),
            custom: true,
        }
    }
}

/// Raw RGBA bakes. Exposed for tests and QA comparisons; the render path uses
/// [`GlassRaw::into_textures`].
#[derive(Clone)]
pub struct GlassRaw {
    pub window_bg: RgbaImage,
    pub card_bg: RgbaImage,
    pub width: u32,
    pub height: u32,
}

impl GlassRaw {
    /// Convert both layers to GPUI textures (RGBA → BGRA byte order).
    pub fn into_textures(self) -> GlassTextures {
        GlassTextures {
            window_bg: render_image(self.window_bg),
            card_bg: render_image(self.card_bg),
            width: self.width,
            height: self.height,
        }
    }
}

/// The two baked glass layers a window paints, at device-pixel size.
#[derive(Clone)]
pub struct GlassTextures {
    /// Window background: wallpaper + backdrop + dim + `--win-bg` gradient.
    pub window_bg: Arc<RenderImage>,
    /// Card background: the window layer blurred by `--card-blur` and saturated.
    pub card_bg: Arc<RenderImage>,
    /// Device-pixel width of both textures.
    pub width: u32,
    /// Device-pixel height of both textures.
    pub height: u32,
}

// ---------------------------------------------------------------------------
// Bake
// ---------------------------------------------------------------------------

/// Bake both glass layers for a `width × height` device-pixel window.
pub fn bake(
    source: &RgbaImage,
    theme: &Theme,
    width: u32,
    height: u32,
    scale: f32,
    params: BackgroundParams,
) -> GlassTextures {
    bake_raw(source, theme, width, height, scale, params).into_textures()
}

/// Bake the window backdrop as a GPUI texture without computing a card layer.
pub fn bake_window(
    source: &RgbaImage,
    theme: &Theme,
    width: u32,
    height: u32,
    scale: f32,
    params: BackgroundParams,
) -> Arc<RenderImage> {
    render_image(bake_window_raw(source, theme, width, height, scale, params))
}

/// Bake only the window backdrop as RGBA, at the requested device-pixel size.
pub fn bake_window_raw(
    source: &RgbaImage,
    theme: &Theme,
    width: u32,
    height: u32,
    scale: f32,
    params: BackgroundParams,
) -> RgbaImage {
    let window_bg = render_wallpaper(source, width.max(1), height.max(1), params.wallpaper);
    finish_window_backdrop(window_bg, theme, scale, params)
}

/// Bake a centered cover crop from the main scene, at the destination resolution.
fn finish_window_backdrop(
    mut window_bg: RgbaImage,
    theme: &Theme,
    scale: f32,
    params: BackgroundParams,
) -> RgbaImage {
    if params.custom && params.wallpaper.bg_blur > 0.0 {
        // CSS `blur(Npx)` is a Gaussian with σ = N / 2.
        let sigma = params.wallpaper.bg_blur * normalized_scale(scale) / 2.0;
        window_bg = box_blur_fractional(window_bg, sigma);
        saturate(&mut window_bg, CUSTOM_BACKDROP_SATURATE);
    }
    overlay_dim(&mut window_bg, params.wallpaper.dim);
    overlay_window_gradient(&mut window_bg, win_bg_stops(theme));
    window_bg
}

/// Bake both layers as RGBA images (no GPUI types), for tests and QA diffs.
pub fn bake_raw(
    source: &RgbaImage,
    theme: &Theme,
    width: u32,
    height: u32,
    scale: f32,
    params: BackgroundParams,
) -> GlassRaw {
    let window_bg = bake_window_raw(source, theme, width, height, scale, params);
    let (width, height) = window_bg.dimensions();
    let scale = normalized_scale(scale);

    // Card layer: the window backdrop blurred and saturated, like
    // `backdrop-filter: blur(var(--card-blur)) saturate(var(--card-sat))`.
    let card_blur_token = theme.tokens.card_blur();
    let card_blur = if card_blur_token > 0.0 {
        card_blur_token
    } else {
        CARD_BLUR_FALLBACK
    };
    let mut card_bg = box_blur(&window_bg, card_blur * scale / 2.0);
    saturate(&mut card_bg, card_saturation(theme));
    GlassRaw {
        window_bg,
        card_bg,
        width,
        height,
    }
}

/// `--card-sat` (percent as written) as a saturation multiplier.
fn card_saturation(theme: &Theme) -> f32 {
    let percent = theme.tokens.card_sat();
    if percent > 0.0 {
        percent / 100.0
    } else {
        CARD_SAT_FALLBACK
    }
}

/// Device scale is clamped to a sane DPI range so a bad value cannot allocate
/// an absurd texture.
fn normalized_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale.clamp(0.05, 8.0)
    } else {
        1.0
    }
}

/// `RenderImage` stores BGRA frames, so swap R and B exactly like
/// `gpui::decode_static_image` does. The bakes are fully opaque, so alpha
/// interpretation does not matter.
pub(crate) fn render_image(rgba: RgbaImage) -> Arc<RenderImage> {
    let (width, height) = rgba.dimensions();
    let mut raw = rgba.into_raw();
    for pixel in raw.as_chunks_mut::<CH>().0 {
        pixel.swap(0, 2);
    }
    let bgra = RgbaImage::from_raw(width, height, raw)
        .expect("the BGRA swap keeps the buffer length unchanged");
    Arc::new(RenderImage::new(vec![Frame::new(bgra)]))
}

// ---------------------------------------------------------------------------
// `--win-bg` gradient
// ---------------------------------------------------------------------------

/// The two `--win-bg` gradient stops as `[r, g, b, a]`, top then bottom.
///
/// Parsed from `Tokens::raw("win-bg")` (dark: `rgba(28,32,42,78%)` →
/// `rgba(16,19,26,64%)`; light: white at `40%` → `26%`). Falls back to the
/// hard-coded token values if the sheet ever stops parsing.
pub fn win_bg_stops(theme: &Theme) -> [[f32; 4]; 2] {
    theme
        .tokens
        .raw("win-bg")
        .and_then(parse_gradient_stops)
        .unwrap_or_else(|| {
            if theme.is_dark() {
                DARK_WIN_BG
            } else {
                LIGHT_WIN_BG
            }
        })
}

fn parse_gradient_stops(css: &str) -> Option<[[f32; 4]; 2]> {
    let mut stops: Vec<[f32; 4]> = Vec::with_capacity(2);
    let mut rest = css;
    while stops.len() < 2 {
        let Some(position) = rest.find("rgb") else {
            break;
        };
        let after = &rest[position + 3..];
        let body = if let Some(body) = after.strip_prefix("a(") {
            body
        } else if let Some(body) = after.strip_prefix('(') {
            body
        } else {
            rest = after;
            continue;
        };
        let Some(end) = body.find(')') else { break };
        if let Some(stop) = parse_color_body(&body[..end]) {
            stops.push(stop);
        }
        rest = &body[end + 1..];
    }
    match stops.as_slice() {
        [] => None,
        [only] => Some([*only, *only]),
        [first, second, ..] => Some([*first, *second]),
    }
}

fn parse_color_body(body: &str) -> Option<[f32; 4]> {
    let parts: Vec<&str> = body
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    let channel = |part: &str| -> Option<f32> {
        let value = if let Some(percent) = part.strip_suffix('%') {
            percent.trim().parse::<f32>().ok()? * 255.0 / 100.0
        } else {
            part.parse::<f32>().ok()?
        };
        Some(value.clamp(0.0, 255.0))
    };
    let alpha = match parts.get(3) {
        Some(part) => {
            let value = if let Some(percent) = part.strip_suffix('%') {
                percent.trim().parse::<f32>().ok()? / 100.0
            } else {
                part.parse::<f32>().ok()?
            };
            value.clamp(0.0, 1.0)
        }
        None => 1.0,
    };
    Some([
        channel(parts[0])?,
        channel(parts[1])?,
        channel(parts[2])?,
        alpha,
    ])
}

// ---------------------------------------------------------------------------
// Overlays and filters (ported from the S3 spike, rayon over rows)
// ---------------------------------------------------------------------------

fn overlay_dim(image: &mut RgbaImage, dim_percent: u8) {
    if dim_percent == 0 {
        return;
    }
    let alpha = (dim_percent as f32 / 100.0).clamp(0.0, 1.0);
    let keep = 1.0 - alpha;
    let row = image.width() as usize * CH;
    let raw: &mut [u8] = image.as_mut();
    raw.par_chunks_mut(row).for_each(|row| {
        for pixel in row.as_chunks_mut::<CH>().0 {
            pixel[0] = (pixel[0] as f32 * keep) as u8;
            pixel[1] = (pixel[1] as f32 * keep) as u8;
            pixel[2] = (pixel[2] as f32 * keep) as u8;
        }
    });
}

/// Linear alpha gradient over the rows, matching the CSS `180deg` direction.
fn overlay_window_gradient(image: &mut RgbaImage, stops: [[f32; 4]; 2]) {
    let height = image.height().max(1);
    let top = stops[0];
    let bottom = stops[1];
    let row = image.width() as usize * CH;
    let raw: &mut [u8] = image.as_mut();
    raw.par_chunks_mut(row).enumerate().for_each(|(y, row)| {
        let t = if height > 1 {
            y as f32 / (height - 1) as f32
        } else {
            0.0
        };
        let layer = [
            top[0] + (bottom[0] - top[0]) * t,
            top[1] + (bottom[1] - top[1]) * t,
            top[2] + (bottom[2] - top[2]) * t,
            top[3] + (bottom[3] - top[3]) * t,
        ];
        for pixel in row.as_chunks_mut::<CH>().0 {
            let out = source_over([pixel[0], pixel[1], pixel[2], pixel[3]], layer);
            pixel.copy_from_slice(&out);
        }
    });
}

fn source_over(dst: [u8; 4], src: [f32; 4]) -> [u8; 4] {
    let sa = src[3];
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= f32::EPSILON {
        return [0, 0, 0, 0];
    }
    let mut out = [0u8; 4];
    for channel in 0..3 {
        let d = dst[channel] as f32 / 255.0;
        let s = src[channel] / 255.0;
        let value = (s * sa + d * da * (1.0 - sa)) / out_a;
        out[channel] = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    out[3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
    out
}

/// CSS `saturate(<amount>)`: luma + (channel - luma) * amount.
fn saturate(image: &mut RgbaImage, amount: f32) {
    if (amount - 1.0).abs() < f32::EPSILON {
        return;
    }
    let row = image.width() as usize * CH;
    let raw: &mut [u8] = image.as_mut();
    raw.par_chunks_mut(row).for_each(|row| {
        for pixel in row.as_chunks_mut::<CH>().0 {
            let r = pixel[0] as f32;
            let g = pixel[1] as f32;
            let b = pixel[2] as f32;
            let luma = 0.213 * r + 0.715 * g + 0.072 * b;
            pixel[0] = (luma + (r - luma) * amount).clamp(0.0, 255.0) as u8;
            pixel[1] = (luma + (g - luma) * amount).clamp(0.0, 255.0) as u8;
            pixel[2] = (luma + (b - luma) * amount).clamp(0.0, 255.0) as u8;
        }
    });
}

// ---------------------------------------------------------------------------
// Parallel 3-pass box blur (approximates a Gaussian)
// ---------------------------------------------------------------------------

/// Box radius whose 3-pass variance `r(r+1)` best matches `sigma²`:
/// `r = round((sqrt(1 + 4σ²) - 1) / 2)`, at least 1.
fn radius_for_sigma(sigma: f32) -> usize {
    if !sigma.is_finite() || sigma <= 0.0 {
        return 0;
    }
    let r = 0.5 * ((1.0 + 4.0 * sigma * sigma).sqrt() - 1.0);
    (r.round() as usize).max(1)
}

/// Separable 3-pass box blur over RGBA. Three box passes closely approximate a
/// Gaussian of matching variance; alpha is filtered too so opaque input stays
/// fully opaque (edges use clamp padding).
fn box_blur(image: &RgbaImage, sigma: f32) -> RgbaImage {
    let radius = radius_for_sigma(sigma);
    if radius == 0 {
        return image.clone();
    }
    blur_with_kernel(image.clone(), radius, 0)
}

fn box_blur_fractional(image: RgbaImage, sigma: f32) -> RgbaImage {
    if !sigma.is_finite() || sigma <= 0.0 {
        return image;
    }
    let r = 0.5 * ((1.0 + 4.0 * sigma * sigma).sqrt() - 1.0);
    let radius = r.floor() as usize;
    let r = radius as f32;
    let mix = ((sigma * sigma - r * (r + 1.0)) / (2.0 * (r + 1.0))).clamp(0.0, 1.0);
    // Interpolate normalized kernels by variance, including their two outer taps.
    let edge = mix * (2.0 * r + 1.0) / (2.0 * r + 3.0 - 2.0 * mix);
    blur_with_kernel(image, radius, (edge * BLUR_WEIGHT as f32).round() as u32)
}

const BLUR_WEIGHT: u32 = 1024;

fn blur_with_kernel(image: RgbaImage, radius: usize, edge: u32) -> RgbaImage {
    if radius == 0 && edge == 0 {
        return image;
    }
    let width = image.width() as usize;
    let height = image.height() as usize;
    let taps = (2 * radius + 1) as u32;

    // Round-to-nearest division table; sums stay bounded by 255 * taps.
    let lut: Vec<u8> = (0..=255 * taps)
        .map(|sum| ((sum + taps / 2) / taps) as u8)
        .collect();

    let divisor = taps * BLUR_WEIGHT + 2 * edge;
    let kernel = BlurKernel {
        radius,
        edge,
        divisor,
        reciprocal: ((1u64 << 32) / u64::from(divisor)) as u32,
        lut,
    };
    let mut front = image.into_raw();
    let mut back = vec![0u8; front.len()];
    for _ in 0..3 {
        box_blur_horizontal(&front, &mut back, width, height, &kernel);
        box_blur_vertical(&back, &mut front, width, height, &kernel);
    }

    RgbaImage::from_raw(width as u32, height as u32, front)
        .expect("box blur preserves the image dimensions")
}

struct BlurKernel {
    radius: usize,
    edge: u32,
    divisor: u32,
    reciprocal: u32,
    lut: Vec<u8>,
}

impl BlurKernel {
    fn sample(&self, sum: u32, edges: u32) -> u8 {
        let value = sum * BLUR_WEIGHT + edges * self.edge + self.divisor / 2;
        let quotient = ((u64::from(value) * u64::from(self.reciprocal)) >> 32) as u32;
        // A rounded-down Q32 reciprocal can undershoot by one.
        (quotient + u32::from(value - quotient * self.divisor >= self.divisor)) as u8
    }
}

fn box_blur_horizontal(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    kernel: &BlurKernel,
) {
    let row = width * CH;
    let half = kernel.radius as isize;
    let last = (width - 1) as isize;
    debug_assert_eq!(src.len(), width * height * CH);
    dst.par_chunks_mut(row)
        .zip(src.par_chunks(row))
        .for_each(|(drow, srow)| {
            let mut sum = [0u32; CH];
            for offset in -half..=half {
                let x = offset.clamp(0, last) as usize;
                let pixel = &srow[x * CH..x * CH + CH];
                for (accumulator, value) in sum.iter_mut().zip(pixel.iter()) {
                    *accumulator += *value as u32;
                }
            }
            for x in 0..width {
                let out = x * CH;
                if kernel.edge == 0 {
                    for channel in 0..CH {
                        drow[out + channel] = kernel.lut[sum[channel] as usize];
                    }
                } else {
                    let left = (x as isize - half - 1).clamp(0, last) as usize * CH;
                    let right = (x as isize + half + 1).clamp(0, last) as usize * CH;
                    for channel in 0..CH {
                        let edges =
                            u32::from(srow[left + channel]) + u32::from(srow[right + channel]);
                        drow[out + channel] = kernel.sample(sum[channel], edges);
                    }
                }
                let add = (x as isize + 1 + half).clamp(0, last) as usize;
                let sub = (x as isize - half).clamp(0, last) as usize;
                let add_pixel = &srow[add * CH..add * CH + CH];
                let sub_pixel = &srow[sub * CH..sub * CH + CH];
                for channel in 0..CH {
                    sum[channel] =
                        sum[channel] + add_pixel[channel] as u32 - sub_pixel[channel] as u32;
                }
            }
        });
}

fn box_blur_vertical(src: &[u8], dst: &mut [u8], width: usize, height: usize, kernel: &BlurKernel) {
    let row = width * CH;
    let half = kernel.radius as isize;
    let last = (height - 1) as isize;
    let threads = rayon::current_num_threads().max(1);
    let band = height.div_ceil(threads).clamp(1, 64);
    debug_assert_eq!(src.len(), width * height * CH);

    dst.par_chunks_mut(band * row)
        .enumerate()
        .for_each(|(band_index, dband)| {
            let y0 = band_index * band;
            let rows = dband.len() / row;
            let mut sum = vec![0u32; row];
            for offset in -half..=half {
                let y = (y0 as isize + offset).clamp(0, last) as usize;
                let srow = &src[y * row..y * row + row];
                for (accumulator, value) in sum.iter_mut().zip(srow.iter()) {
                    *accumulator += *value as u32;
                }
            }
            for (index, drow) in dband.chunks_mut(row).enumerate() {
                if kernel.edge == 0 {
                    for (dst_value, sum_value) in drow.iter_mut().zip(sum.iter()) {
                        *dst_value = kernel.lut[*sum_value as usize];
                    }
                } else {
                    let y = (y0 + index) as isize;
                    let top = (y - half - 1).clamp(0, last) as usize * row;
                    let bottom = (y + half + 1).clamp(0, last) as usize * row;
                    for channel in 0..row {
                        let edges =
                            u32::from(src[top + channel]) + u32::from(src[bottom + channel]);
                        drow[channel] = kernel.sample(sum[channel], edges);
                    }
                }
                if index + 1 < rows {
                    let y = y0 + index;
                    let add = (y as isize + 1 + half).clamp(0, last) as usize;
                    let sub = (y as isize - half).clamp(0, last) as usize;
                    let add_row = &src[add * row..add * row + row];
                    let sub_row = &src[sub * row..sub * row + row];
                    for channel in 0..row {
                        sum[channel] =
                            sum[channel] + add_row[channel] as u32 - sub_row[channel] as u32;
                    }
                }
            }
        });
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn solid(width: u32, height: u32, color: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(width, height, Rgba(color))
    }

    fn pattern(width: u32, height: u32) -> RgbaImage {
        let mut image = RgbaImage::new(width, height);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            *pixel = Rgba([
                (x.wrapping_mul(7) % 251) as u8,
                (y.wrapping_mul(13) % 241) as u8,
                ((x * 3 + y * 5) % 239) as u8,
                255,
            ]);
        }
        image
    }

    #[test]
    fn background_defaults_are_builtin_and_custom_is_12px_blur() {
        let builtin = BackgroundParams::default();
        assert!(!builtin.custom);
        assert_eq!(builtin.wallpaper.bg_blur, 0.0);
        assert_eq!(builtin.wallpaper.ratio, 1.0);

        let custom = BackgroundParams::custom();
        assert!(custom.custom);
        assert_eq!(custom.wallpaper.bg_blur, 12.0);
        assert_eq!(custom.wallpaper.dim, 0);
    }

    #[test]
    fn gradient_stops_come_from_the_win_bg_token() {
        let dark = win_bg_stops(&Theme::dark());
        for (got, want) in dark.iter().zip(DARK_WIN_BG.iter()) {
            for (a, b) in got.iter().zip(want.iter()) {
                assert!((a - b).abs() < 1e-5, "dark stop {got:?} != {want:?}");
            }
        }
        let light = win_bg_stops(&Theme::light());
        for (got, want) in light.iter().zip(LIGHT_WIN_BG.iter()) {
            for (a, b) in got.iter().zip(want.iter()) {
                assert!((a - b).abs() < 1e-5, "light stop {got:?} != {want:?}");
            }
        }
        assert!(
            light[0][3] < dark[0][3],
            "the light overlay is weaker than the dark one"
        );
    }

    #[test]
    fn gradient_overlay_darkens_top_to_bottom() {
        let mut image = solid(2, 2, [255, 255, 255, 255]);
        overlay_window_gradient(&mut image, DARK_WIN_BG);
        let top = image.get_pixel(0, 0).0;
        let bottom = image.get_pixel(0, 1).0;
        assert!(top[0] < bottom[0], "top {top:?} bottom {bottom:?}");
        assert!(
            top[3] == 255 && bottom[3] == 255,
            "opaque input stays opaque"
        );
    }

    #[test]
    fn dim_scales_rgb_and_keeps_alpha() {
        let mut image = solid(2, 1, [200, 100, 50, 255]);
        overlay_dim(&mut image, 50);
        let pixel = image.get_pixel(0, 0).0;
        assert_eq!((pixel[0], pixel[1], pixel[2]), (100, 50, 25));
        assert_eq!(pixel[3], 255);
    }

    #[test]
    fn saturation_expands_the_channel_spread() {
        let mut image = solid(1, 1, [200, 100, 50, 255]);
        saturate(&mut image, 1.6);
        let pixel = image.get_pixel(0, 0).0;
        assert!(pixel[0] >= 200);
        assert!(pixel[1] < 100);
        assert!(pixel[2] < 50);
        assert_eq!(pixel[3], 255);
    }

    #[test]
    fn radius_for_sigma_matches_css_blur_semantics() {
        assert_eq!(radius_for_sigma(0.0), 0);
        assert_eq!(radius_for_sigma(0.5), 1);
        assert_eq!(radius_for_sigma(1.0), 1);
        assert_eq!(radius_for_sigma(2.5), 2);
        assert_eq!(radius_for_sigma(5.0), 5); // `blur(10px)` = σ 5
        assert_eq!(radius_for_sigma(6.0), 6); // `blur(12px)` = σ 6
    }

    #[test]
    fn low_custom_blur_steps_change_detail_without_changing_alpha() {
        let source = RgbaImage::from_fn(32, 16, |x, _| {
            Rgba(if x < 16 {
                [24, 24, 24, 255]
            } else {
                [224, 224, 224, 255]
            })
        });
        let edge = |blur| {
            bake_window_raw(
                &source,
                &Theme::light(),
                32,
                16,
                1.0,
                BackgroundParams {
                    wallpaper: WallpaperParams {
                        bg_blur: blur,
                        ..WallpaperParams::default()
                    },
                    custom: true,
                },
            )
            .get_pixel(15, 8)
            .0
        };
        let a = edge(0.34);
        let b = edge(0.68);
        let c = edge(1.02);
        assert!(a[0] < b[0] && b[0] < c[0], "{a:?} {b:?} {c:?}");
        assert_eq!([a[3], b[3], c[3]], [255; 3]);
    }

    #[test]
    fn box_blur_keeps_dimensions_color_and_opaque_alpha() {
        let uniform = solid(17, 9, [12, 200, 91, 255]);
        let blurred = box_blur(&uniform, 5.0);
        assert_eq!(blurred.dimensions(), (17, 9));
        assert!(blurred.pixels().all(|p| p.0 == [12, 200, 91, 255]));

        let textured = pattern(40, 30);
        let blurred = box_blur(&textured, 6.0);
        assert_eq!(blurred.dimensions(), (40, 30));
        assert!(
            blurred.pixels().all(|p| p.0[3] == 255),
            "opaque alpha must survive the blur"
        );
    }

    #[test]
    fn bake_is_sized_and_opaque() {
        let source = solid(24, 16, [90, 140, 190, 255]);
        let raw = bake_raw(
            &source,
            &Theme::dark(),
            24,
            16,
            1.0,
            BackgroundParams::default(),
        );
        assert_eq!(raw.width, 24);
        assert_eq!(raw.height, 16);
        for image in [&raw.window_bg, &raw.card_bg] {
            assert_eq!(image.dimensions(), (24, 16));
            assert!(image.pixels().all(|p| p.0[3] == 255));
        }
    }

    #[test]
    fn window_only_bake_matches_full_bake_rgba() {
        let source = pattern(31, 19);
        let dark = Theme::dark();
        let light = Theme::light();
        let custom = BackgroundParams {
            wallpaper: WallpaperParams {
                ratio: 0.8,
                dx: 8.0,
                dy: -5.0,
                dim: 23,
                fill_dark: false,
                ..WallpaperParams::default()
            },
            custom: true,
        };
        for (theme, width, height, scale, params) in [
            (&dark, 23, 17, 1.0, BackgroundParams::builtin()),
            (&light, 23, 17, 1.5, custom),
            (&dark, 0, 7, f32::NAN, custom),
        ] {
            let expected = bake_raw(&source, theme, width, height, scale, params).window_bg;
            let actual = bake_window_raw(&source, theme, width, height, scale, params);
            assert_eq!(actual.dimensions(), expected.dimensions());
            assert_eq!(
                actual.as_raw(),
                expected.as_raw(),
                "window RGBA mismatch for {width}x{height} at {scale}x with {params:?}"
            );
        }
    }

    #[test]
    fn custom_bake_applies_the_backdrop_layer() {
        let source = pattern(40, 40);
        let params = BackgroundParams {
            wallpaper: WallpaperParams {
                ratio: 1.0,
                dx: 0.0,
                dy: 0.0,
                bg_blur: 12.0,
                dim: 0,
                fill_dark: true,
            },
            custom: true,
        };
        let builtin = bake_raw(
            &source,
            &Theme::dark(),
            40,
            40,
            1.0,
            BackgroundParams::default(),
        );
        let custom = bake_raw(&source, &Theme::dark(), 40, 40, 1.0, params);
        assert_eq!(custom.window_bg.dimensions(), (40, 40));
        assert_ne!(
            builtin.window_bg.as_raw(),
            custom.window_bg.as_raw(),
            "the custom blur/saturate must change the backdrop"
        );
        assert!(
            custom.window_bg.pixels().all(|p| p.0[3] == 255),
            "the custom backdrop stays opaque"
        );
    }

    #[test]
    fn dim_and_fill_reach_the_window_layer() {
        let source = solid(8, 8, [200, 200, 200, 255]);
        let params = BackgroundParams {
            wallpaper: WallpaperParams {
                ratio: 0.5,
                dx: 0.0,
                dy: 0.0,
                bg_blur: 12.0,
                dim: 100,
                fill_dark: false,
            },
            custom: false,
        };
        let raw = bake_raw(&source, &Theme::dark(), 32, 32, 1.0, params);
        // 100% dim scales the white fill to black, then the gradient lifts it a
        // little; the corners are never the untouched white fill.
        let corner = raw.window_bg.get_pixel(0, 0).0;
        assert!(corner[0] < 100, "corner {corner:?} was not dimmed");
    }

    #[test]
    fn one_pixel_bake_does_not_panic_at_any_scale() {
        let source = solid(1, 1, [10, 20, 30, 255]);
        for scale in [1.0, 2.0, 0.0, f32::NAN] {
            let raw = bake_raw(
                &source,
                &Theme::light(),
                1,
                1,
                scale,
                BackgroundParams::custom(),
            );
            assert_eq!(raw.window_bg.dimensions(), (1, 1));
            assert_eq!(raw.card_bg.dimensions(), (1, 1));
        }
        // Zero-sized requests are clamped to 1×1 so a texture always exists.
        let raw = bake_raw(
            &source,
            &Theme::dark(),
            0,
            0,
            1.0,
            BackgroundParams::default(),
        );
        assert_eq!((raw.width, raw.height), (1, 1));
    }

    #[test]
    fn textures_are_bgra_swapped() {
        let rgba = solid(1, 1, [10, 20, 30, 255]);
        let raw = GlassRaw {
            window_bg: rgba.clone(),
            card_bg: rgba,
            width: 1,
            height: 1,
        };
        let textures = raw.into_textures();
        assert_eq!(
            textures.window_bg.as_bytes(0).expect("frame 0"),
            [30, 20, 10, 255].as_slice()
        );
        assert_ne!(textures.window_bg.id, textures.card_bg.id);
    }

}
