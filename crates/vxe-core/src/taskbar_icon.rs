//! 任务栏电量图标的纯函数超采样栅格化：线框 / 液面填充 / 圆环 + 闪电。
//!
//! 与 `tray_icon.rs` 同模式：4×4 超采样、直通 alpha RGBA（行优先）。
//! 设备几何与 `vxe-ui::icons` 的 16 单位描边集合（IconMCP, MIT）同源，
//! 这里用距离场谓词重写以便任意 DPI 栅格化。品牌图标（空态）由调用方传
//! RGBA（复用 `src/assets/app-icon-*.png`），不在本模块栅格化。

use std::sync::OnceLock;

use crate::tray_icon::quantize;

const SUPERSAMPLE: u32 = 4;

/// 16 单位线框描边宽度（与 `vxe-ui::icons` 的 `DEVICE_STROKE_WIDTH` 一致）。
const WIRE_STROKE: f32 = 1.2;
/// 圆环内嵌设备图标在 16 单位空间的描边宽度。
const RING_INNER_STROKE: f32 = 1.42;
const RING_SCALE: f32 = 1.18;
const RING_RADIUS: f32 = 10.7;
const RING_STROKE: f32 = 2.2;

const FILL_BOLT: [(f32, f32); 6] = [
    (13.0, 9.8),
    (10.4, 13.0),
    (12.1, 13.0),
    (11.8, 14.9),
    (14.4, 11.7),
    (12.7, 11.7),
];
const RING_BOLT: [(f32, f32); 6] = [
    (20.2, 16.2),
    (17.0, 19.9),
    (19.1, 19.9),
    (18.7, 22.7),
    (21.9, 19.0),
    (19.9, 19.0),
];
/// 数值样式的充电闪电（7×11 视图多边形）。
const VALUE_BOLT: [(f32, f32); 6] = [
    (4.06, 0.0),
    (0.0, 6.16),
    (2.94, 6.16),
    (2.1, 11.0),
    (7.0, 4.62),
    (3.78, 4.62),
];

/// 直通 alpha RGBA 位图（长度 = `width * height * 4`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// 设备图标种类（未知 / 空回落鼠标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DeviceIcon {
    #[default]
    Mouse,
    Keyboard,
    Headset,
    Earbuds,
    Gamepad,
}

impl DeviceIcon {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "keyboard" => Self::Keyboard,
            "headset" => Self::Headset,
            "earbuds" => Self::Earbuds,
            "gamepad" => Self::Gamepad,
            _ => Self::Mouse,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mouse => "mouse",
            Self::Keyboard => "keyboard",
            Self::Headset => "headset",
            Self::Earbuds => "earbuds",
            Self::Gamepad => "gamepad",
        }
    }

    /// 数值样式 16.5px 显示时的手柄光学上移（逻辑像素）。
    #[must_use]
    pub fn optical_lift(self) -> f32 {
        if self == Self::Gamepad { 0.5 } else { 0.0 }
    }
}

/// 线框图标（数值样式）：16 单位描边几何，`size_px` 为输出边长（物理像素）。
#[must_use]
pub fn render_wire(kind: DeviceIcon, color: [u8; 3], size_px: u32) -> RgbaImage {
    rasterize(size_px, size_px, 16.0, 16.0, |x, y| {
        if wire_ink(kind, x, y, WIRE_STROKE * 0.5) {
            CLEAR.over(color, 1.0)
        } else {
            CLEAR
        }
    })
}

/// 液面剪影图标（填充样式）：16 单位视图，5% 档量化。`accent` 为档位色（或纯白/纯黑），
/// `flat` 为单色模式（实心填充）；否则液面按 `accent` 生成明暗渐变，充电闪电同用 `accent`。
#[must_use]
pub fn render_fill(
    kind: DeviceIcon,
    level: u8,
    charging: bool,
    accent: [u8; 3],
    flat: bool,
    size_px: u32,
) -> RgbaImage {
    let fraction = f32::from(quantize(level)) / 100.0;
    let (top, bottom) = fill_bounds(kind);
    let y_fill = bottom - fraction * (bottom - top);
    let detail = contrast_color(accent);
    rasterize(size_px, size_px, 16.0, 16.0, |x, y| {
        let mut px = CLEAR;
        if fill_inside(kind, x, y) {
            px = px.over(accent, 0.28);
            if fraction > 0.005 && y >= y_fill {
                let color = if flat {
                    accent
                } else {
                    let t = (y - y_fill) / (bottom - y_fill);
                    fill_gradient_at(accent, t)
                };
                px = px.over(color, 1.0);
            }
        }
        if fill_detail_ink(kind, x, y) {
            px = px.over(detail, 0.85);
        }
        if charging {
            if (x - 12.3).hypot(y - 12.3) <= 3.2 {
                px = px.over(detail, 1.0);
            }
            if point_in_poly(x, y, &FILL_BOLT) {
                px = px.over(accent, 1.0);
            }
        }
        px
    })
}

/// 圆环进度图标（环形样式）：24 单位视图（r=10.7 / 描边 2.2 + 内嵌 16 单位图标），
/// 5% 档量化，顺时针进度；圆弧、内嵌设备图标与充电闪电统一用 `accent`。
#[must_use]
pub fn render_ring(
    kind: DeviceIcon,
    level: u8,
    charging: bool,
    accent: [u8; 3],
    size_px: u32,
) -> RgbaImage {
    let sweep = f32::from(quantize(level)) / 100.0 * 360.0;
    let badge_bg = contrast_color(accent);
    let go = 12.0 - 8.0 * RING_SCALE;
    let half_stroke = RING_STROKE * 0.5;
    let inner_half = RING_INNER_STROKE * 0.5;
    rasterize(size_px, size_px, 24.0, 24.0, |x, y| {
        let mut px = CLEAR;
        let radius = (x - 12.0).hypot(y - 12.0);
        if (radius - RING_RADIUS).abs() <= half_stroke {
            px = px.over(accent, 0.24);
        }
        if sweep > 0.0 && arc_hit(x, y, 12.0, 12.0, RING_RADIUS, half_stroke, sweep) {
            px = px.over(accent, 1.0);
        }
        if wire_ink(kind, (x - go) / RING_SCALE, (y - go) / RING_SCALE, inner_half) {
            px = px.over(accent, 1.0);
        }
        if charging {
            if (x - 19.3).hypot(y - 19.3) <= 4.5 {
                px = px.over(badge_bg, 1.0);
            }
            if point_in_poly(x, y, &RING_BOLT) {
                px = px.over(accent, 1.0);
            }
        }
        px
    })
}

/// 数值样式的充电闪电（7×11 单位多边形，`width_px` × `height_px` 物理像素）。
#[must_use]
pub fn render_bolt(color: [u8; 3], width_px: u32, height_px: u32) -> RgbaImage {
    rasterize(width_px, height_px, 7.0, 11.0, |x, y| {
        if point_in_poly(x, y, &VALUE_BOLT) {
            CLEAR.over(color, 1.0)
        } else {
            CLEAR
        }
    })
}

#[derive(Clone, Copy)]
struct Premul {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

const CLEAR: Premul = Premul {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.0,
};

impl Premul {
    fn over(self, color: [u8; 3], alpha: f32) -> Self {
        let sa = alpha.clamp(0.0, 1.0);
        let inv = 1.0 - sa;
        Self {
            r: f32::from(color[0]) / 255.0 * sa + self.r * inv,
            g: f32::from(color[1]) / 255.0 * sa + self.g * inv,
            b: f32::from(color[2]) / 255.0 * sa + self.b * inv,
            a: sa + self.a * inv,
        }
    }
}

fn rasterize<F>(width: u32, height: u32, view_w: f32, view_h: f32, sample: F) -> RgbaImage
where
    F: Fn(f32, f32) -> Premul,
{
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    if width == 0 || height == 0 {
        return RgbaImage {
            width,
            height,
            rgba,
        };
    }
    let side = SUPERSAMPLE as f32;
    let inv = 1.0 / (side * side);
    let unit_x = view_w / width as f32;
    let unit_y = view_h / height as f32;
    for py in 0..height {
        for px in 0..width {
            let mut acc = [0.0f32; 4];
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let x = (px as f32 + (sx as f32 + 0.5) / side) * unit_x;
                    let y = (py as f32 + (sy as f32 + 0.5) / side) * unit_y;
                    let s = sample(x, y);
                    acc[0] += s.r;
                    acc[1] += s.g;
                    acc[2] += s.b;
                    acc[3] += s.a;
                }
            }
            let alpha = acc[3] * inv;
            if alpha <= 0.0 {
                continue;
            }
            let index = ((py * width + px) * 4) as usize;
            rgba[index] = (acc[0] * inv / alpha * 255.0).round().clamp(0.0, 255.0) as u8;
            rgba[index + 1] = (acc[1] * inv / alpha * 255.0).round().clamp(0.0, 255.0) as u8;
            rgba[index + 2] = (acc[2] * inv / alpha * 255.0).round().clamp(0.0, 255.0) as u8;
            rgba[index + 3] = (alpha.min(1.0) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    RgbaImage {
        width,
        height,
        rgba,
    }
}

/// 与主色形成明暗对比的内饰 / 角标底：亮主色配深底，暗主色配白底。
fn contrast_color(color: [u8; 3]) -> [u8; 3] {
    let luma = 0.299 * f32::from(color[0])
        + 0.587 * f32::from(color[1])
        + 0.114 * f32::from(color[2]);
    if luma >= 120.0 {
        [0x18, 0x18, 0x1A]
    } else {
        [0xFF, 0xFF, 0xFF]
    }
}

/// 由主色生成液面渐变：上亮 → 主色 → 下暗。
fn fill_gradient_at(color: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let top = lerp_color(color, [255, 255, 255], 0.35);
    let bot = lerp_color(color, [0, 0, 0], 0.18);
    if t <= 0.45 {
        lerp_color(top, color, t / 0.45)
    } else {
        lerp_color(color, bot, (t - 0.45) / 0.55)
    }
}

fn lerp_color(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let mix = |from: u8, to: u8| {
        (f32::from(from) + (f32::from(to) - f32::from(from)) * t).round() as u8
    };
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])]
}

/// 设备线框（16 单位）是否落在以 `(x, y)` 为中心、半宽 `half` 的描边内。
fn wire_ink(kind: DeviceIcon, x: f32, y: f32, half: f32) -> bool {
    match kind {
        DeviceIcon::Mouse => {
            rounded_rect_sdf(x, y, 4.0, 1.75, 8.0, 12.5, 4.0).abs() <= half
                || seg_dist(x, y, (8.0, 4.25), (8.0, 6.5)) <= half
        }
        DeviceIcon::Keyboard => {
            rounded_rect_sdf(x, y, 1.75, 3.5, 12.5, 9.0, 2.0).abs() <= half
                || [(4.5, 6.5), (6.85, 6.5), (9.15, 6.5), (11.5, 6.5)]
                    .iter()
                    .any(|&(cx, cy)| (x - cx).powi(2) + (y - cy).powi(2) <= 0.55 * 0.55)
                || seg_dist(x, y, (5.25, 9.5), (10.75, 9.5)) <= half
        }
        DeviceIcon::Headset => {
            headset_arch_dist(x, y, 5.75) <= half
                || seg_dist(x, y, (2.25, 8.0), (2.25, 10.0)) <= half
                || seg_dist(x, y, (13.75, 8.0), (13.75, 10.0)) <= half
                || rounded_rect_sdf(x, y, 2.25, 9.0, 3.25, 4.75, 1.0).abs() <= half
                || rounded_rect_sdf(x, y, 10.5, 9.0, 3.25, 4.75, 1.0).abs() <= half
        }
        DeviceIcon::Earbuds => {
            circle_dist(x, y, 4.75, 5.25, 2.5) <= half
                || circle_dist(x, y, 11.25, 5.25, 2.5) <= half
                || seg_dist(x, y, (6.25, 7.25), (6.25, 13.0)) <= half
                || seg_dist(x, y, (9.75, 7.25), (9.75, 13.0)) <= half
        }
        DeviceIcon::Gamepad => {
            polyline_dist(x, y, gamepad_outline()) <= half
                || seg_dist(x, y, (5.25, 6.0), (5.25, 8.5)) <= half
                || seg_dist(x, y, (4.0, 7.25), (6.5, 7.25)) <= half
                || circle_dist(x, y, 10.75, 7.25, 1.25) <= half
        }
    }
}

/// 液面剪影（填充样式）的实体区域：16 单位视图内为真。
fn fill_inside(kind: DeviceIcon, x: f32, y: f32) -> bool {
    match kind {
        DeviceIcon::Mouse => rounded_rect_sdf(x, y, 4.0, 1.75, 8.0, 12.5, 4.0) <= 0.0,
        DeviceIcon::Keyboard => rounded_rect_sdf(x, y, 1.75, 3.5, 12.5, 9.0, 2.0) <= 0.0,
        DeviceIcon::Headset => {
            let radius = (x - 8.0).hypot(y - 8.0);
            let arch = y <= 8.0 && (5.15..=6.35).contains(&radius);
            let legs = (8.0..=10.0).contains(&y)
                && ((1.65..=2.85).contains(&x) || (13.15..=14.35).contains(&x));
            arch || legs
                || rounded_rect_sdf(x, y, 2.25, 9.0, 3.25, 4.75, 1.0) <= 0.0
                || rounded_rect_sdf(x, y, 10.5, 9.0, 3.25, 4.75, 1.0) <= 0.0
        }
        DeviceIcon::Earbuds => {
            (x - 4.75).powi(2) + (y - 5.25).powi(2) <= 2.5 * 2.5
                || (x - 11.25).powi(2) + (y - 5.25).powi(2) <= 2.5 * 2.5
                || rounded_rect_sdf(x, y, 5.4, 7.1, 1.7, 6.35, 0.85) <= 0.0
                || rounded_rect_sdf(x, y, 8.9, 7.1, 1.7, 6.35, 0.85) <= 0.0
        }
        DeviceIcon::Gamepad => point_in_poly(x, y, gamepad_outline()),
    }
}

/// 液面上下界（16 单位，与预览几何一致）。
fn fill_bounds(kind: DeviceIcon) -> (f32, f32) {
    match kind {
        DeviceIcon::Mouse => (1.75, 14.25),
        DeviceIcon::Keyboard => (3.5, 12.5),
        DeviceIcon::Headset => (1.65, 13.75),
        DeviceIcon::Earbuds => (2.75, 13.45),
        DeviceIcon::Gamepad => (4.25, 12.75),
    }
}

/// 液面剪影的细节墨线（键帽 / 滚轮 / 十字键等）。
fn fill_detail_ink(kind: DeviceIcon, x: f32, y: f32) -> bool {
    match kind {
        DeviceIcon::Mouse => seg_dist(x, y, (8.0, 4.25), (8.0, 6.5)) <= 0.55,
        DeviceIcon::Keyboard => {
            [(4.5, 6.5), (6.85, 6.5), (9.15, 6.5), (11.5, 6.5)]
                .iter()
                .any(|&(cx, cy)| (x - cx).powi(2) + (y - cy).powi(2) <= 0.55 * 0.55)
                || seg_dist(x, y, (5.25, 9.5), (10.75, 9.5)) <= 0.525
        }
        DeviceIcon::Headset => false,
        DeviceIcon::Earbuds => [(4.75, 5.25), (11.25, 5.25)]
            .iter()
            .any(|&(cx, cy)| (x - cx).powi(2) + (y - cy).powi(2) <= 0.62 * 0.62),
        DeviceIcon::Gamepad => {
            seg_dist(x, y, (5.25, 6.0), (5.25, 8.5)) <= 0.5
                || seg_dist(x, y, (4.0, 7.25), (6.5, 7.25)) <= 0.5
                || (x - 10.75).powi(2) + (y - 7.25).powi(2) <= 1.25 * 1.25
        }
    }
}

fn headset_arch_dist(x: f32, y: f32, radius: f32) -> f32 {
    if y <= 8.0 && (x - 8.0).abs() <= radius {
        ((x - 8.0).hypot(y - 8.0) - radius).abs()
    } else {
        let left = (x - (8.0 - radius)).hypot(y - 8.0);
        let right = (x - (8.0 + radius)).hypot(y - 8.0);
        left.min(right)
    }
}

/// 游戏手柄外轮廓：与 `vxe-ui::icons::DEVICE_GAMEPAD` 路径同一组
/// 线段 + 三次贝塞尔（16 单位），按 16 段折线近似用于距离 / 内外判定。
fn gamepad_outline() -> &'static [(f32, f32)] {
    static OUTLINE: OnceLock<Vec<(f32, f32)>> = OnceLock::new();
    OUTLINE.get_or_init(|| {
        let mut points = vec![(5.0, 4.25), (11.0, 4.25)];
        push_cubic(&mut points, (12.6, 4.25), (13.5, 5.3), (13.8, 6.75));
        points.push((14.35, 10.4));
        push_cubic(&mut points, (14.55, 11.85), (13.75, 12.75), (12.6, 12.75));
        push_cubic(&mut points, (11.8, 12.75), (11.25, 12.3), (10.9, 11.6));
        points.push((10.25, 10.25));
        points.push((5.75, 10.25));
        points.push((5.1, 11.6));
        push_cubic(&mut points, (4.75, 12.3), (4.2, 12.75), (3.4, 12.75));
        push_cubic(&mut points, (2.25, 12.75), (1.45, 11.85), (1.65, 10.4));
        points.push((2.2, 6.75));
        push_cubic(&mut points, (2.5, 5.3), (3.4, 4.25), (5.0, 4.25));
        points.pop();
        points
    })
}

fn push_cubic(points: &mut Vec<(f32, f32)>, p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)) {
    let p0 = *points.last().unwrap_or(&p3);
    const STEPS: u32 = 16;
    for step in 1..=STEPS {
        let t = step as f32 / STEPS as f32;
        let mt = 1.0 - t;
        let x = mt * mt * mt * p0.0
            + 3.0 * mt * mt * t * p1.0
            + 3.0 * mt * t * t * p2.0
            + t * t * t * p3.0;
        let y = mt * mt * mt * p0.1
            + 3.0 * mt * mt * t * p1.1
            + 3.0 * mt * t * t * p2.1
            + t * t * t * p3.1;
        points.push((x, y));
    }
}

fn point_in_poly(x: f32, y: f32, points: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut previous = points.len() - 1;
    for (current, &(xi, yi)) in points.iter().enumerate() {
        let (xj, yj) = points[previous];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        previous = current;
    }
    inside
}

fn seg_dist(x: f32, y: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let length_sq = dx * dx + dy * dy;
    let t = if length_sq == 0.0 {
        0.0
    } else {
        (((x - a.0) * dx + (y - a.1) * dy) / length_sq).clamp(0.0, 1.0)
    };
    ((x - (a.0 + dx * t)).powi(2) + (y - (a.1 + dy * t)).powi(2)).sqrt()
}

fn polyline_dist(x: f32, y: f32, points: &[(f32, f32)]) -> f32 {
    let mut nearest = f32::MAX;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        nearest = nearest.min(seg_dist(x, y, a, b));
    }
    nearest
}

fn circle_dist(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> f32 {
    ((x - cx).hypot(y - cy) - r).abs()
}

/// 圆角矩形的有向距离（内部为负）。
fn rounded_rect_sdf(x: f32, y: f32, rx: f32, ry: f32, w: f32, h: f32, radius: f32) -> f32 {
    let r = radius.min(w / 2.0).min(h / 2.0);
    let cx = rx + w / 2.0;
    let cy = ry + h / 2.0;
    let qx = (x - cx).abs() - (w / 2.0 - r);
    let qy = (y - cy).abs() - (h / 2.0 - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// 圆环进度弧（自 -90° 顺时针扫 `sweep_deg`，圆头端点）。
fn arc_hit(x: f32, y: f32, cx: f32, cy: f32, radius: f32, half: f32, sweep_deg: f32) -> bool {
    let dx = x - cx;
    let dy = y - cy;
    let rho = dx.hypot(dy);
    if sweep_deg >= 360.0 {
        return (rho - radius).abs() <= half;
    }
    let delta = (dy.atan2(dx).to_degrees() + 90.0).rem_euclid(360.0);
    if delta <= sweep_deg && (rho - radius).abs() <= half {
        return true;
    }
    let sweep = sweep_deg.to_radians();
    let start = (cx, cy - radius);
    let end = (cx + radius * sweep.sin(), cy - radius * sweep.cos());
    (x - start.0).hypot(y - start.1) <= half || (x - end.0).hypot(y - end.1) <= half
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray_icon::{BLUE, GREEN, RED};

    fn pixel_at(image: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * image.width + x) * 4) as usize;
        [
            image.rgba[i],
            image.rgba[i + 1],
            image.rgba[i + 2],
            image.rgba[i + 3],
        ]
    }

    fn alpha_at(image: &RgbaImage, x: u32, y: u32) -> u8 {
        image.rgba[((y * image.width + x) * 4 + 3) as usize]
    }

    fn colored_pixels(image: &RgbaImage) -> usize {
        image.rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 8).count()
    }

    const KINDS: [DeviceIcon; 5] = [
        DeviceIcon::Mouse,
        DeviceIcon::Keyboard,
        DeviceIcon::Headset,
        DeviceIcon::Earbuds,
        DeviceIcon::Gamepad,
    ];

    #[test]
    fn parses_device_icons_and_optical_lift() {
        assert_eq!(DeviceIcon::parse("mouse"), DeviceIcon::Mouse);
        assert_eq!(DeviceIcon::parse("keyboard"), DeviceIcon::Keyboard);
        assert_eq!(DeviceIcon::parse("headset"), DeviceIcon::Headset);
        assert_eq!(DeviceIcon::parse("earbuds"), DeviceIcon::Earbuds);
        assert_eq!(DeviceIcon::parse("gamepad"), DeviceIcon::Gamepad);
        assert_eq!(DeviceIcon::parse(""), DeviceIcon::Mouse);
        assert_eq!(DeviceIcon::parse("unknown"), DeviceIcon::Mouse);
        for kind in KINDS {
            assert_eq!(DeviceIcon::parse(kind.as_str()), kind);
        }
        assert_eq!(DeviceIcon::Gamepad.optical_lift(), 0.5);
        assert_eq!(DeviceIcon::Mouse.optical_lift(), 0.0);
    }

    #[test]
    fn all_styles_render_with_transparent_corners() {
        for kind in KINDS {
            let wire = render_wire(kind, [0xd2, 0xd2, 0xd2], 24);
            assert_eq!((wire.width, wire.height), (24, 24));
            assert_eq!(wire.rgba.len(), 24 * 24 * 4);
            assert!(colored_pixels(&wire) > 0, "{kind:?} wire empty");
            assert_eq!(alpha_at(&wire, 0, 0), 0, "{kind:?} wire corner");
            assert_eq!(alpha_at(&wire, 23, 23), 0, "{kind:?} wire corner");

            let fill = render_fill(kind, 60, false, GREEN, false, 24);
            assert_eq!(fill.rgba.len(), 24 * 24 * 4);
            assert!(colored_pixels(&fill) > 0, "{kind:?} fill empty");
            assert_eq!(alpha_at(&fill, 0, 0), 0, "{kind:?} fill corner");

            let ring = render_ring(kind, 60, false, GREEN, 24);
            assert_eq!(ring.rgba.len(), 24 * 24 * 4);
            assert!(colored_pixels(&ring) > 0, "{kind:?} ring empty");
            assert_eq!(alpha_at(&ring, 0, 0), 0, "{kind:?} ring corner");
        }
    }

    #[test]
    fn wire_icon_matches_stroke_geometry() {
        let image = render_wire(DeviceIcon::Mouse, [0xd2, 0xd2, 0xd2], 32);
        // 像素 (16,10) 覆盖单位 8..8.5 / 5..5.5，落在鼠标滚轮竖线上。
        let hit = pixel_at(&image, 16, 10);
        assert_eq!(hit, [0xd2, 0xd2, 0xd2, 255]);
        // 鼠标内部空白（单位 8.25, 8.25）。
        assert_eq!(alpha_at(&image, 16, 16), 0);
    }

    #[test]
    fn fill_and_ring_quantize_to_five_percent() {
        let a = render_fill(DeviceIcon::Mouse, 42, false, GREEN, false, 24);
        let b = render_fill(DeviceIcon::Mouse, 44, false, GREEN, false, 24);
        let c = render_fill(DeviceIcon::Mouse, 45, false, GREEN, false, 24);
        assert_eq!(a, b, "42 and 44 share the 40% bucket");
        assert_ne!(a, c, "45 starts the next bucket");

        let ra = render_ring(DeviceIcon::Mouse, 42, false, GREEN, 24);
        let rb = render_ring(DeviceIcon::Mouse, 44, false, GREEN, 24);
        let rc = render_ring(DeviceIcon::Mouse, 45, false, GREEN, 24);
        assert_eq!(ra, rb);
        assert_ne!(ra, rc);
    }

    #[test]
    fn fill_tier_and_charging_colors() {
        // 32px：鼠标 90%，像素 (16,20) 覆盖单位 (8.25,10.25) 纯液面区。
        let good = render_fill(DeviceIcon::Mouse, 90, false, GREEN, false, 32);
        let [r, g, b, a] = pixel_at(&good, 16, 20);
        assert_eq!(a, 255);
        assert!(g > r + 80 && g > b + 40, "good should be green: {r}/{g}/{b}");

        let mid = render_fill(DeviceIcon::Mouse, 50, false, BLUE, false, 32);
        let [r, g, b, a] = pixel_at(&mid, 16, 20);
        assert_eq!(a, 255);
        assert!(b > r + 80 && b > g + 40, "mid should be blue: {r}/{g}/{b}");

        let low = render_fill(DeviceIcon::Mouse, 10, false, RED, false, 32);
        let [r, g, b, a] = pixel_at(&low, 16, 27);
        assert_eq!(a, 255);
        assert!(r > g + 120 && r > b + 120, "low should be red: {r}/{g}/{b}");

        let charging = render_fill(DeviceIcon::Mouse, 50, true, BLUE, false, 32);
        let [r, g, b, a] = pixel_at(&charging, 16, 20);
        assert_eq!(a, 255);
        assert!(b > r && b > g, "charging should be blue: {r}/{g}/{b}");
    }

    #[test]
    fn fill_detail_and_badge_layers() {
        let plain = render_fill(DeviceIcon::Mouse, 50, false, GREEN, false, 32);
        let charging = render_fill(DeviceIcon::Mouse, 50, true, BLUE, false, 32);
        // 角标底（圆心 12.3,12.3，半径 3.2）在像素 (24,20) 内纯为底色。
        assert_eq!(pixel_at(&charging, 24, 20), [0x18, 0x18, 0x1A, 255]);
        assert_ne!(pixel_at(&plain, 24, 20), pixel_at(&charging, 24, 20));
        assert!(
            charging
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| *p == [BLUE[0], BLUE[1], BLUE[2], 255]),
            "fill badge bolt uses accent color"
        );
        // 暗主色角标底用白。
        let black = render_fill(DeviceIcon::Mouse, 50, true, [0, 0, 0], true, 32);
        assert_eq!(pixel_at(&black, 24, 20), [0xFF, 0xFF, 0xFF, 255]);
    }

    #[test]
    fn ring_track_arc_and_badge() {
        // 24×24 视图、size=24：1px = 1 单位；像素 (12,1) 在顶部进度弧线上。
        let green = render_ring(DeviceIcon::Mouse, 90, false, GREEN, 24);
        assert_eq!(pixel_at(&green, 12, 1), [GREEN[0], GREEN[1], GREEN[2], 255]);
        let blue = render_ring(DeviceIcon::Mouse, 50, false, BLUE, 24);
        assert_eq!(pixel_at(&blue, 12, 1), [BLUE[0], BLUE[1], BLUE[2], 255]);
        let red = render_ring(DeviceIcon::Mouse, 10, false, RED, 24);
        assert_eq!(pixel_at(&red, 12, 1), [RED[0], RED[1], RED[2], 255]);
        let charging = render_ring(DeviceIcon::Mouse, 50, true, BLUE, 24);
        assert_eq!(pixel_at(&charging, 12, 1), [BLUE[0], BLUE[1], BLUE[2], 255]);

        let zero = render_ring(DeviceIcon::Mouse, 0, false, GREEN, 24);
        let top = pixel_at(&zero, 12, 1);
        assert!(top[3] > 0 && top[3] < 140, "0% top is track only: {top:?}");

        assert_eq!(alpha_at(&green, 12, 12), 0, "center stays transparent");
        // 角标底在右下角 (17,17) 像素，位于圆外闪电之外。
        assert_eq!(pixel_at(&charging, 17, 17), [0x18, 0x18, 0x1A, 255]);
        assert!(
            charging
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| *p == [BLUE[0], BLUE[1], BLUE[2], 255]),
            "ring badge bolt uses accent color"
        );
    }

    #[test]
    fn mono_tint_colors_fill_ring_and_bolt() {
        let white = render_fill(
            DeviceIcon::Mouse,
            50,
            false,
            [255, 255, 255],
            true,
            32,
        );
        let [r, g, b, a] = pixel_at(&white, 16, 20);
        assert_eq!((r, g, b, a), (255, 255, 255, 255), "纯白填充液面");
        let black = render_fill(
            DeviceIcon::Mouse,
            50,
            false,
            [0, 0, 0],
            true,
            32,
        );
        let [r, g, b, a] = pixel_at(&black, 16, 20);
        assert_eq!((r, g, b, a), (0, 0, 0, 255), "纯黑填充液面");
        let charging = render_fill(
            DeviceIcon::Mouse,
            50,
            true,
            [255, 255, 255],
            true,
            32,
        );
        assert!(
            !charging
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| *p == [BLUE[0], BLUE[1], BLUE[2], 255]),
            "纯白充电填充不含 BLUE 闪电"
        );

        let ring = render_ring(
            DeviceIcon::Mouse,
            90,
            false,
            [255, 255, 255],
            24,
        );
        assert_eq!(pixel_at(&ring, 12, 1), [255, 255, 255, 255], "纯白圆弧");
        let dark_ring = render_ring(
            DeviceIcon::Mouse,
            90,
            false,
            [0, 0, 0],
            24,
        );
        assert_eq!(pixel_at(&dark_ring, 12, 1), [0, 0, 0, 255], "纯黑圆弧");
        let charging_ring = render_ring(
            DeviceIcon::Mouse,
            50,
            true,
            [0, 0, 0],
            24,
        );
        assert_eq!(pixel_at(&charging_ring, 12, 1), [0, 0, 0, 255]);
        assert!(
            !charging_ring
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| *p == [BLUE[0], BLUE[1], BLUE[2], 255]),
            "纯黑充电环形不含 BLUE 闪电"
        );
    }

    #[test]
    fn value_bolt_is_a_filled_lightning() {
        let bolt = render_bolt(BLUE, 8, 13);
        assert_eq!((bolt.width, bolt.height), (8, 13));
        assert!(colored_pixels(&bolt) > 20);
        assert_eq!(alpha_at(&bolt, 0, 0), 0);
        assert_eq!(alpha_at(&bolt, 7, 12), 0);
        assert!(
            bolt.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| *p == [BLUE[0], BLUE[1], BLUE[2], 255])
        );
    }
}
