//! Refresh veil: skeleton layout and timeline.
//!
//! The veil only appears for manual/external refreshes. It reveals a skeleton
//! of the current page through a circle that expands from the header refresh
//! button (600 ms ease-out), holds the loading state for at least 550 ms, then
//! fades out over 220 ms while the real data shows through.
//!
//! Geometry is expressed in design pixels inside the veil overlay. The overlay
//! itself starts at the content host (`left = sidebar`, `top = 88`), so the
//! skeleton container sits at `(20, 8)` and takes the real content size for the
//! current window/zoom/sidebar (`window / zoom - sidebar - 20 - 24` wide,
//! `window / zoom - 88 - 2 - 6 - 8` tall). The original `816 × 624` canvas is
//! the nominal reference used by the snapshot tests.

use crate::motion::{Cubic, EASE_IN_OUT, EASE_OUT};

/// Nominal skeleton container width in design px (`.refresh-skeleton` on the
/// 1040 px design canvas with the sidebar expanded: 1040 − 180 − 20 − 24).
pub const VEIL_CONTENT_W: f32 = 816.0;
/// Nominal skeleton container height in design px (snapshot test reference).
pub const VEIL_CONTENT_H: f32 = 624.0;
/// Skeleton container top inset inside the veil.
pub const VEIL_CONTENT_TOP: f32 = 8.0;
/// Skeleton container left inset inside the veil (content host left padding).
pub const VEIL_CONTENT_LEFT: f32 = 20.0;
/// Skeleton container left inset with the sidebar collapsed: the skeleton stays
/// aligned with the content host instead of the old centered `82` inset.
pub const VEIL_CONTENT_LEFT_MIN: f32 = 20.0;
/// Skeleton container right inset inside the veil (content host right padding).
pub const VEIL_CONTENT_RIGHT: f32 = 24.0;
/// Minimum skeleton container width in design px.
pub const VEIL_CONTENT_MIN_W: f32 = 120.0;
/// Minimum skeleton container height in design px.
pub const VEIL_CONTENT_MIN_H: f32 = 120.0;

/// Circle sweep duration (`refresh-sweep`).
pub const SWEEP_MS: f64 = 600.0;
/// Minimum loading hold from the refresh start (`REFRESH_HOLD_MS`).
pub const HOLD_MS: f64 = 550.0;
/// Fade-out after the hold (`REFRESH_FADE_MS`).
pub const FADE_MS: f64 = 220.0;
/// Sheen loop period (`refresh-sheen`).
pub const SHEEN_PERIOD_MS: f64 = 1_350.0;
/// Peak sheen alpha (`color-mix(in srgb, var(--txt) 6%, transparent)`).
pub const SHEEN_ALPHA: f32 = 0.06;
/// Card gap used by every skeleton grid.
pub const VEIL_GAP: f32 = 14.0;

/// Page whose skeleton is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VeilPage {
    Summary,
    Devices,
    Settings,
}

/// Where the skeleton blocks come from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VeilParams {
    pub page: VeilPage,
    /// Photo grid columns (`2` or `3`).
    pub cols: u8,
    /// Visible device count (already capped the way `refreshCount` does).
    pub count: usize,
    /// Skeleton container width in design px.
    pub width: f32,
    /// Skeleton container height in design px.
    pub height: f32,
}

/// Corner-radius role of one skeleton block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadiusRole {
    /// `--r-card` (surfaces).
    Card,
    /// `--r-tile` (number / image blocks).
    Tile,
    /// `--r-ctrl` (lines, dots, chips fall back to pill via [`RadiusRole::Pill`]).
    Ctrl,
    /// Fully round (ring, dot, chip).
    Pill,
}

/// Visual kind of one skeleton block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkeletonKind {
    /// Glass card: baked card backdrop + gradient + hairline + sheen.
    Surface,
    /// Solid `--track` block.
    Track,
    /// `--track` annulus (the hero ring).
    Ring,
}

/// One absolutely positioned skeleton block, in skeleton-container coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkeletonBlock {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub kind: SkeletonKind,
    pub radius: RadiusRole,
}

fn surface(x: f32, y: f32, w: f32, h: f32) -> SkeletonBlock {
    SkeletonBlock {
        x,
        y,
        w,
        h,
        kind: SkeletonKind::Surface,
        radius: RadiusRole::Card,
    }
}

fn track(x: f32, y: f32, w: f32, h: f32, radius: RadiusRole) -> SkeletonBlock {
    SkeletonBlock {
        x,
        y,
        w,
        h,
        kind: SkeletonKind::Track,
        radius,
    }
}

fn ring(x: f32, y: f32, d: f32) -> SkeletonBlock {
    SkeletonBlock {
        x,
        y,
        w: d,
        h: d,
        kind: SkeletonKind::Ring,
        radius: RadiusRole::Pill,
    }
}

/// `SKELETON_COUNT = clamp(0..5, trunc(count))`.
pub fn skeleton_count(count: usize) -> usize {
    count.min(5)
}

fn canvas_size(value: f32) -> f32 {
    if value.is_finite() { value.max(0.0) } else { 0.0 }
}

fn push_surface_in(
    blocks: &mut Vec<SkeletonBlock>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    bounds: (f32, f32),
) {
    let (bw, bh) = bounds;
    if !(bw > 0.0 && bh > 0.0)
        || !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite())
        || x >= bw
        || y >= bh
        || w <= 0.0
        || h <= 0.0
    {
        return;
    }
    let x0 = x.max(0.0);
    let y0 = y.max(0.0);
    let w = w.min(bw - x0);
    let h = h.min(bh - y0);
    if w > 0.0 && h > 0.0 {
        blocks.push(surface(x0, y0, w, h));
    }
}

fn push_track_in(
    blocks: &mut Vec<SkeletonBlock>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: RadiusRole,
    bounds: (f32, f32),
) {
    let (bw, bh) = bounds;
    if !(bw > 0.0 && bh > 0.0)
        || !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite())
        || x >= bw
        || y >= bh
        || w <= 0.0
        || h <= 0.0
    {
        return;
    }
    let x0 = x.max(0.0);
    let y0 = y.max(0.0);
    let w = w.min(bw - x0);
    let h = h.min(bh - y0);
    if w > 0.0 && h > 0.0 {
        blocks.push(track(x0, y0, w, h, radius));
    }
}

fn push_ring_in(blocks: &mut Vec<SkeletonBlock>, x: f32, y: f32, d: f32, bounds: (f32, f32)) {
    let (bw, bh) = bounds;
    if !(bw > 0.0 && bh > 0.0) || !(x.is_finite() && y.is_finite() && d.is_finite()) {
        return;
    }
    if x >= bw || y >= bh || d <= 0.0 {
        return;
    }
    let x0 = x.max(0.0);
    let y0 = y.max(0.0);
    let d = d.min(bw - x0).min(bh - y0);
    if d > 0.0 {
        blocks.push(ring(x0, y0, d));
    }
}

/// Skeleton blocks for one veil frame.
pub fn skeleton_blocks(params: VeilParams) -> Vec<SkeletonBlock> {
    let width = canvas_size(params.width);
    let height = canvas_size(params.height);
    if width <= 0.0 || height <= 0.0 {
        return Vec::new();
    }
    let sk = skeleton_count(params.count);
    match params.page {
        VeilPage::Summary => summary_photo(sk, width, height),
        VeilPage::Devices => devices_photo(sk, params.cols, width, height),
        VeilPage::Settings => settings_stack(width, height),
    }
}

fn summary_hero(blocks: &mut Vec<SkeletonBlock>, width: f32, height: f32) {
    let bounds = (width, height);
    let hero_h = 116.0_f32.min(height);
    push_surface_in(blocks, 0.0, 0.0, width, hero_h, bounds);
    let ring_d = 93.0_f32.min((width - 48.0).max(0.0)).min(hero_h);
    if ring_d > 0.0 {
        push_ring_in(blocks, 24.0, (hero_h - ring_d) / 2.0, ring_d, bounds);
    }
    push_track_in(blocks, 145.0, 25.0, 96.0, 36.0, RadiusRole::Tile, bounds);
    push_track_in(blocks, 145.0, 77.0, 196.0, 14.0, RadiusRole::Ctrl, bounds);
    // Right-hand stat tracks stay anchored to the hero's right edge (24 px inset).
    // At the nominal 816 width they land at x = 644 and x = 696.
    if width >= 513.0 {
        push_track_in(
            blocks,
            width - 172.0,
            36.5,
            148.0,
            14.0,
            RadiusRole::Ctrl,
            bounds,
        );
    }
    if width >= 461.0 {
        push_track_in(
            blocks,
            width - 120.0,
            68.5,
            96.0,
            11.0,
            RadiusRole::Ctrl,
            bounds,
        );
    }
    push_track_in(blocks, 0.0, 130.0, 132.0, 14.0, RadiusRole::Ctrl, bounds);
}

fn photo_card(blocks: &mut Vec<SkeletonBlock>, x: f32, y: f32, w: f32, h: f32) {
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) || w <= 0.0 || h <= 0.0
    {
        return;
    }
    blocks.push(surface(x, y, w, h));
    // Scale the 24 px horizontal padding down on narrow cards; at 262 px cards
    // it stays 24 px. Vertical rhythm is 26 / 14 / 12 / 14 / 12 / tile / 12 /
    // 11 / 26 (matching the old 78 / h-127 / h-37 formula at h >= 180).
    let pad_x = 24.0_f32.min(w * 0.12);
    let inner_w = (w - 2.0 * pad_x).max(0.0);
    let k = (h / 180.0).clamp(0.0, 1.0);
    if inner_w <= 0.0 || k <= 0.0 {
        return;
    }
    let top = 26.0 * k;
    let line_h = 14.0 * k;
    let small_h = 11.0 * k;
    let gap = 12.0 * k;
    let line1_w = 196.0_f32.min(inner_w);
    let line2_w = 148.0_f32.min(inner_w);
    blocks.push(track(
        x + pad_x,
        y + top,
        line1_w,
        line_h,
        RadiusRole::Ctrl,
    ));
    blocks.push(track(
        x + pad_x,
        y + top + line_h + gap,
        line2_w,
        line_h,
        RadiusRole::Ctrl,
    ));
    let tile_y = top + 2.0 * line_h + 2.0 * gap;
    let bottom_line_y = h - 26.0 * k - small_h;
    let tile_h = (bottom_line_y - gap - tile_y).max(0.0);
    blocks.push(track(
        x + pad_x,
        y + tile_y,
        inner_w,
        tile_h,
        RadiusRole::Tile,
    ));
    blocks.push(track(
        x + pad_x,
        y + bottom_line_y,
        96.0_f32.min(inner_w),
        small_h,
        RadiusRole::Ctrl,
    ));
}

fn summary_photo(sk: usize, width: f32, height: f32) -> Vec<SkeletonBlock> {
    let mut blocks = Vec::new();
    summary_hero(&mut blocks, width, height);
    let top = 156.0_f32;
    let max_fit = (height - top).max(0.0);
    if max_fit <= 0.0 {
        return blocks;
    }
    // Nominal fit region: 624 - 156 - 44 = 424. Tiny containers clamp it to the
    // space that is actually left below the hero so no card can spill out.
    let fit_height = (height - top - 44.0).max(120.0).min(max_fit);
    let cards = sk.max(2);
    let fit = vxe_core::ui_logic::photo_layout::overview_fit_layout(
        cards as f64,
        f64::from(width),
        f64::from(fit_height),
        VEIL_GAP as f64,
        2.0 / 3.0,
    );
    let cols = fit.cols.max(1);
    let card_w = fit.card_width as f32;
    let card_h = fit.card_height as f32;
    // `.sk-grid--fit`: fixed cards of the one-screen fit, centered in the content box.
    let grid_x = ((width - fit.grid_width as f32) / 2.0).max(0.0);
    for index in 0..cards {
        let col = index % cols;
        let row = index / cols;
        let x = grid_x + col as f32 * (card_w + VEIL_GAP);
        let y = top + row as f32 * (card_h + VEIL_GAP);
        if x >= width || y >= height {
            continue;
        }
        let w = card_w.min(width - x);
        let h = card_h.min(height - y);
        if w > 0.0 && h > 0.0 {
            photo_card(&mut blocks, x, y, w, h);
        }
    }
    blocks
}

fn devices_photo(sk: usize, cols: u8, width: f32, height: f32) -> Vec<SkeletonBlock> {
    let mut blocks = Vec::new();
    let cols = if cols == 3 { 3usize } else { 2usize };
    let top = 20.0_f32;
    let available_h = (height - top).max(0.0);
    let rows_per_page = if cols == 3 { 2.0_f32 } else { 1.0_f32 };
    let row_h = ((available_h - VEIL_GAP * (rows_per_page - 1.0)) / rows_per_page).max(0.0);
    let card_w = ((width - VEIL_GAP * (cols as f32 - 1.0)) / cols as f32).max(0.0);
    if row_h <= 0.0 || card_w <= 0.0 {
        return blocks;
    }
    // Only the first viewport of cards is drawn; extra rows scroll on the real page.
    let cards = sk.max(1).min(cols * rows_per_page as usize);
    for index in 0..cards {
        let col = index % cols;
        let row = index / cols;
        let x = col as f32 * (card_w + VEIL_GAP);
        let y = top + row as f32 * (row_h + VEIL_GAP);
        if x >= width || y >= height {
            continue;
        }
        let w = card_w.min(width - x);
        let h = row_h.min(height - y);
        if w > 0.0 && h > 0.0 {
            photo_card(&mut blocks, x, y, w, h);
        }
    }
    blocks
}

fn settings_stack(width: f32, height: f32) -> Vec<SkeletonBlock> {
    let mut blocks = Vec::new();
    let mut y = 0.0f32;
    let pad_x = 24.0_f32.min(width);
    let inner_w = (width - 2.0 * pad_x).max(0.0);
    let wide = 0.78 * inner_w;
    for nominal_h in [176.0f32, 218.0, 176.0] {
        if y >= height {
            break;
        }
        let card_h = nominal_h.min(height - y);
        if card_h <= 0.0 {
            break;
        }
        blocks.push(surface(0.0, y, width, card_h));
        let head_h = 20.0_f32.min(card_h - 22.0);
        if head_h > 0.0 && inner_w > 0.0 {
            blocks.push(track(
                pad_x,
                y + 22.0,
                132.0_f32.min(inner_w),
                head_h,
                RadiusRole::Ctrl,
            ));
        }
        if wide > 0.0 {
            for offset in [56.0f32, 84.0, 112.0] {
                if offset + 14.0 <= card_h {
                    blocks.push(track(pad_x, y + offset, wide, 14.0, RadiusRole::Ctrl));
                }
            }
        }
        y += nominal_h + 12.0;
    }
    blocks
}

/// Skeleton container left inset (aligned with the content host on both sidebar
/// states; kept for callers that still pass the collapsed flag).
pub fn content_left(_collapsed: bool) -> f32 {
    VEIL_CONTENT_LEFT
}

/// Skeleton item count, mirroring `refreshCount`.
pub fn refresh_count(page: VeilPage, present: usize) -> usize {
    match page {
        VeilPage::Summary => present.min(3),
        VeilPage::Devices => present.clamp(2, 4),
        VeilPage::Settings => 3,
    }
}

/// Refresh-button center in veil-local design px when the real button bounds
/// are not painted yet: right padding 24, two 44 px buttons and two 4 px gaps
/// to the close button (`veil_width − 142`, header center `−44`).
pub fn fallback_origin(veil_width: f32) -> (f32, f32) {
    (veil_width - 142.0, -44.0)
}

/// Veil-local design origin from the refresh-button center in logical window px.
///
/// The veil root starts at `sidebar_w * zoom` horizontally and `header_h * zoom`
/// vertically, so the circle stays centred on the physical button even while
/// the sidebar width is still animating.
pub fn origin_from_center(
    center: (f32, f32),
    sidebar_w: f32,
    header_h: f32,
    zoom: f32,
) -> (f32, f32) {
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    (
        (center.0 - sidebar_w * zoom) / zoom,
        (center.1 - header_h * zoom) / zoom,
    )
}

/// Farthest corner distance from `origin` (mirrors `circleRadius` + the veil `+8`).
pub fn veil_max_radius(origin: (f32, f32), width: f32, height: f32) -> f32 {
    let dx = origin.0.abs().max((width - origin.0).abs());
    let dy = origin.1.abs().max((height - origin.1).abs());
    (dx.hypot(dy)).ceil() + 10.0
}

/// Refresh phase derived from the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VeilPhase {
    Idle,
    Loading,
    Leaving,
}

/// Refresh veil clock. Times are milliseconds on the same clock the view uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VeilTimeline {
    pub started_ms: f64,
    pub finished_ms: Option<f64>,
}

impl VeilTimeline {
    pub fn new(started_ms: f64) -> Self {
        Self {
            started_ms,
            finished_ms: None,
        }
    }

    /// Record that the data arrived; keeps the first finish time.
    pub fn finish(&mut self, now_ms: f64) -> bool {
        if self.finished_ms.is_some() {
            return false;
        }
        self.finished_ms = Some(now_ms);
        true
    }

    /// When the fade starts: `max(start + 550, finish)`.
    pub fn leave_start_ms(&self) -> Option<f64> {
        self.finished_ms
            .map(|finished| finished.max(self.started_ms + HOLD_MS))
    }

    /// Circle sweep progress 0→1 over 600 ms ease-out.
    pub fn sweep(&self, now_ms: f64) -> f32 {
        let t = ((now_ms - self.started_ms) / SWEEP_MS).clamp(0.0, 1.0) as f32;
        EASE_OUT.sample(t)
    }

    /// Anything left to draw / animate?
    pub fn active(&self, now_ms: f64) -> bool {
        match self.leave_start_ms() {
            None => true,
            Some(leave) => now_ms < leave + FADE_MS,
        }
    }

    /// Current phase at `now_ms`.
    pub fn phase(&self, now_ms: f64) -> VeilPhase {
        let Some(leave) = self.leave_start_ms() else {
            return VeilPhase::Loading;
        };
        if now_ms < leave {
            VeilPhase::Loading
        } else if now_ms < leave + FADE_MS {
            VeilPhase::Leaving
        } else {
            VeilPhase::Idle
        }
    }

    /// Veil opacity while leaving (`opacity 1→0`, 220 ms `ease`); `None` before.
    pub fn fade_opacity(&self, now_ms: f64) -> Option<f32> {
        let leave = self.leave_start_ms()?;
        if now_ms < leave {
            return None;
        }
        let t = ((now_ms - leave) / FADE_MS).clamp(0.0, 1.0) as f32;
        // CSS `transition: opacity 220ms ease` ≈ ease-in-out at this scale.
        Some(1.0 - EASE_IN_OUT.sample(t))
    }
}

/// Sheen peak x (surface-local) at `elapsed_ms`.
///
/// CSS moves `background-position` 110% → −110% of a 220 %-wide pattern over
/// 1.35 s `ease-in-out`, looping. The triangular band (32/48/64 % stops) has a
/// peak at 48 % of that pattern; in surface widths the peak travels
/// `−0.264 w → 2.376 w` and is `0.352 w` wide on each side.
pub fn sheen_peak_x(surface_w: f32, elapsed_ms: f64) -> f32 {
    let phase = (elapsed_ms / SHEEN_PERIOD_MS).rem_euclid(1.0) as f32;
    let p = EASE_IN_OUT.sample(phase);
    -0.264 * surface_w + p * 2.64 * surface_w
}

/// Half-width of the triangular sheen band for a surface.
pub fn sheen_half_width(surface_w: f32) -> f32 {
    0.352 * surface_w
}

/// Drawable frame description for the renderer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VeilFrame {
    pub phase: VeilPhase,
    pub sweep: f32,
    pub opacity: f32,
}

impl VeilTimeline {
    pub fn frame(&self, now_ms: f64) -> VeilFrame {
        VeilFrame {
            phase: self.phase(now_ms),
            sweep: self.sweep(now_ms),
            opacity: self.fade_opacity(now_ms).unwrap_or(1.0),
        }
    }
}

/// Easing sampler exposed for tests (CSS ease-out for the sweep).
pub fn sweep_ease(t: f32) -> f32 {
    EASE_OUT.sample(t.clamp(0.0, 1.0))
}

const _: () = {
    // The easing curve accepts only normalized input; keep the invariant close
    // to the code that samples it.
    fn _assert_cubic(_: Cubic) {}
};

#[cfg(test)]
mod tests {
    use super::*;

    fn find(blocks: &[SkeletonBlock], kind: SkeletonKind) -> Vec<SkeletonBlock> {
        blocks.iter().copied().filter(|b| b.kind == kind).collect()
    }

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 0.01, "expected {b}, got {a}");
    }

    #[test]
    fn photo_summary_uses_the_one_screen_fit() {
        let blocks = skeleton_blocks(VeilParams {
            page: VeilPage::Summary,
            cols: 3,
            count: 3,
            width: 816.0,
            height: 624.0,
        });
        let cards: Vec<_> = find(&blocks, SkeletonKind::Surface)
            .into_iter()
            .filter(|s| s.h > 200.0)
            .collect();
        assert_eq!(cards.len(), 3);
        // 3 cards fit one row: 262.67 wide (394 tall for the 2:3 poster), the
        // grid spans the full 816 so the first card sits at x = 0.
        near(cards[0].x, 0.0);
        near(cards[0].y, 156.0);
        near(cards[0].w, 262.666_67);
        near(cards[0].h, 394.0);
        near(cards[1].x, 276.666_67);
        near(cards[2].x, 553.333_3);
    }

    #[test]
    fn summary_hero_anchors_its_right_tracks_to_the_width() {
        let blocks = skeleton_blocks(VeilParams {
            page: VeilPage::Summary,
            cols: 3,
            count: 3,
            width: 816.0,
            height: 624.0,
        });
        let hero = find(&blocks, SkeletonKind::Surface)[0];
        assert_eq!((hero.x, hero.y, hero.w, hero.h), (0.0, 0.0, 816.0, 116.0));
        let right: Vec<_> = blocks
            .iter()
            .filter(|b| b.kind == SkeletonKind::Track && b.y > 30.0 && b.y < 80.0 && b.x > 500.0)
            .collect();
        assert_eq!(right.len(), 2);
        near(right[0].x, 644.0);
        near(right[0].y, 36.5);
        near(right[0].w, 148.0);
        near(right[1].x, 696.0);
        near(right[1].y, 68.5);
        near(right[1].w, 96.0);

        // At a narrower width the same right edge (24 px inset) moves with it.
        let narrow = skeleton_blocks(VeilParams {
            page: VeilPage::Summary,
            cols: 3,
            count: 3,
            width: 728.0,
            height: 624.0,
        });
        let right: Vec<_> = narrow
            .iter()
            .filter(|b| b.kind == SkeletonKind::Track && b.y > 30.0 && b.y < 80.0 && b.x > 500.0)
            .collect();
        assert_eq!(right.len(), 2);
        near(right[0].x, 556.0);
        near(right[1].x, 608.0);
    }

    #[test]
    fn devices_photo_three_cols_fills_two_rows() {
        let blocks = skeleton_blocks(VeilParams {
            page: VeilPage::Devices,
            cols: 3,
            count: 4,
            width: 816.0,
            height: 624.0,
        });
        let cards: Vec<_> = find(&blocks, SkeletonKind::Surface);
        assert_eq!(cards.len(), 4);
        near(cards[0].w, (816.0 - 28.0) / 3.0);
        near(cards[0].h, 295.0);
        near(cards[3].x, cards[0].x);
        near(cards[3].y, 20.0 + 295.0 + 14.0);
    }

    #[test]
    fn devices_cards_follow_the_available_height() {
        let blocks = skeleton_blocks(VeilParams {
            page: VeilPage::Devices,
            cols: 3,
            count: 4,
            width: 728.0,
            height: 472.0,
        });
        let cards: Vec<_> = find(&blocks, SkeletonKind::Surface);
        assert_eq!(cards.len(), 4);
        near(cards[0].w, (728.0 - 28.0) / 3.0);
        near(cards[0].h, (472.0 - 20.0 - 14.0) / 2.0);
        near(cards[3].y, 20.0 + 219.0 + 14.0);
        for card in &cards {
            assert!(card.x >= 0.0 && card.x + card.w <= 728.0 + 0.05);
            assert!(card.y >= 0.0 && card.y + card.h <= 472.0 + 0.05);
        }
        // Two columns show one viewport row; extra cards scroll on the real page.
        let two = skeleton_blocks(VeilParams {
            page: VeilPage::Devices,
            cols: 2,
            count: 4,
            width: 728.0,
            height: 472.0,
        });
        assert_eq!(find(&two, SkeletonKind::Surface).len(), 2);
    }

    #[test]
    fn settings_three_wide_cards_and_their_lines() {
        let blocks = skeleton_blocks(VeilParams {
            page: VeilPage::Settings,
            cols: 3,
            count: 0,
            width: 816.0,
            height: 624.0,
        });
        let surfaces = find(&blocks, SkeletonKind::Surface);
        assert_eq!(surfaces.len(), 3);
        near(surfaces[0].h, 176.0);
        near(surfaces[1].y, 188.0);
        near(surfaces[1].h, 218.0);
        near(surfaces[2].y, 418.0);
        let head = blocks
            .iter()
            .find(|b| (b.w - 132.0).abs() < 0.01 && (b.h - 20.0).abs() < 0.01)
            .expect("head line");
        near(head.y, 22.0);
        let wide = blocks
            .iter()
            .find(|b| b.kind == SkeletonKind::Track && b.h == 14.0 && b.w > 500.0)
            .expect("wide line");
        near(wide.w, 0.78 * 768.0);
    }

    #[test]
    fn skeleton_blocks_stay_inside_the_content_box() {
        let sizes = [
            (728.0f32, 472.0f32),
            (728.0, 624.0),
            (816.0, 624.0),
            (936.0, 616.0),
            (1600.0, 624.0),
            (120.0, 120.0),
        ];
        let pages = [
            VeilPage::Summary,
            VeilPage::Devices,
            VeilPage::Settings,
        ];
        for (width, height) in sizes {
            for page in pages {
                for cols in [2u8, 3] {
                    for count in [0usize, 1, 3, 4] {
                        let blocks = skeleton_blocks(VeilParams {
                            page,
                            cols,
                            count,
                            width,
                            height,
                        });
                        assert!(!blocks.is_empty(), "{page:?} {width}x{height}");
                        for block in &blocks {
                            assert!(
                                block.w >= 0.0 && block.h >= 0.0,
                                "{page:?} {width}x{height}: negative block {block:?}"
                            );
                            assert!(
                                block.x >= -0.01 && block.x + block.w <= width + 0.05,
                                "{page:?} {width}x{height}: horizontal overflow {block:?}"
                            );
                            assert!(
                                block.y >= -0.01 && block.y + block.h <= height + 0.05,
                                "{page:?} {width}x{height}: vertical overflow {block:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn summary_overview_cards_fit_each_width() {
        for width in [728.0f32, 816.0, 1600.0] {
            let blocks = skeleton_blocks(VeilParams {
                page: VeilPage::Summary,
                cols: 3,
                count: 3,
                width,
                height: 624.0,
            });
            let cards: Vec<_> = find(&blocks, SkeletonKind::Surface)
                .into_iter()
                .filter(|s| s.h > 200.0)
                .collect();
            assert_eq!(cards.len(), 3, "width={width}");
            for (index, card) in cards.iter().enumerate() {
                near(card.y, 156.0);
                assert!(card.x >= -0.01, "width={width}: {card:?}");
                assert!(
                    card.x + card.w <= width + 0.05,
                    "width={width}: {card:?}"
                );
                if index > 0 {
                    near(
                        card.x - cards[index - 1].x,
                        cards[index - 1].w + VEIL_GAP,
                    );
                }
            }
        }
    }

    #[test]
    fn skeleton_count_clamps_to_five() {
        assert_eq!(skeleton_count(0), 0);
        assert_eq!(skeleton_count(4), 4);
        assert_eq!(skeleton_count(9), 5);
    }

    #[test]
    fn refresh_count_mirrors_the_vue_caps() {
        assert_eq!(refresh_count(VeilPage::Summary, 9), 3);
        assert_eq!(refresh_count(VeilPage::Devices, 0), 2);
        assert_eq!(refresh_count(VeilPage::Devices, 9), 4);
        assert_eq!(refresh_count(VeilPage::Settings, 0), 3);
        assert_eq!(fallback_origin(860.0), (718.0, -44.0));
        assert_eq!(fallback_origin(980.0), (838.0, -44.0));
    }

    #[test]
    fn origin_tracks_the_button_in_window_space() {
        // 832×576 window at zoom 0.8, collapsed sidebar (60 design px):
        // the veil root starts at (48, 70.4); the refresh button centre is
        // (832 − 142×0.8, 44×0.8) = (718.4, 35.2) → (838, −44) veil-local.
        let origin = origin_from_center((718.4, 35.2), 60.0, 88.0, 0.8);
        near(origin.0, 838.0);
        near(origin.1, -44.0);
        // Mid-animation sidebar (120 design px): the window-space centre stays
        // on the button, while the veil-local origin shifts with the veil root.
        let mid = origin_from_center((718.4, 35.2), 120.0, 88.0, 0.8);
        near(mid.0, 778.0);
        near(120.0 * 0.8 + mid.0 * 0.8, 718.4);
        near(mid.1, -44.0);
    }

    #[test]
    fn max_radius_matches_the_vue_circle() {
        // origin inside the veil: farthest corner is the bottom-right.
        let r = veil_max_radius((718.0, -44.0), 860.0, 632.0);
        let dx = 718.0f32.max(860.0 - 718.0);
        let dy = 44.0f32.max(632.0 + 44.0);
        near(r, dx.hypot(dy).ceil() + 10.0);
        assert_eq!(r, 997.0);
        // The radius covers every veil corner from the header origin.
        let farthest = [(0.0, 0.0), (860.0, 0.0), (0.0, 632.0), (860.0, 632.0)]
            .into_iter()
            .map(|(x, y): (f32, f32)| (x - 718.0).hypot(y + 44.0))
            .fold(0.0f32, f32::max);
        assert!(r >= farthest + 2.0);
    }

    #[test]
    fn hold_is_measured_from_the_refresh_start() {
        let mut timeline = VeilTimeline::new(1_000.0);
        // data arrives fast: fade still waits for the 550 ms hold.
        assert!(timeline.finish(1_120.0));
        assert_eq!(timeline.leave_start_ms(), Some(1_550.0));
        assert_eq!(timeline.phase(1_549.0), VeilPhase::Loading);
        assert_eq!(timeline.phase(1_560.0), VeilPhase::Leaving);
        assert_eq!(timeline.phase(1_769.0), VeilPhase::Leaving);
        assert_eq!(timeline.phase(1_770.0), VeilPhase::Idle);
        assert!(!timeline.active(1_780.0));
        // fade is monotonic 1 → 0.
        let start = timeline.fade_opacity(1_550.0).unwrap();
        let mid = timeline.fade_opacity(1_660.0).unwrap();
        let end = timeline.fade_opacity(1_770.0).unwrap();
        assert!(start > mid && mid > end);
        assert!(end < 0.01);
    }

    #[test]
    fn slow_data_pushes_the_fade_past_the_hold() {
        let mut timeline = VeilTimeline::new(2_000.0);
        assert!(timeline.finish(3_400.0));
        assert_eq!(timeline.leave_start_ms(), Some(3_400.0));
        assert_eq!(timeline.phase(3_200.0), VeilPhase::Loading);
        assert_eq!(timeline.phase(3_450.0), VeilPhase::Leaving);
        assert!(!timeline.finish(3_500.0), "finish is sticky");
        assert_eq!(timeline.leave_start_ms(), Some(3_400.0));
    }

    #[test]
    fn sweep_is_ease_out_and_finishes_at_600ms() {
        let timeline = VeilTimeline::new(0.0);
        near(timeline.sweep(0.0), 0.0);
        near(timeline.sweep(600.0), 1.0);
        near(timeline.sweep(900.0), 1.0);
        assert!(
            timeline.sweep(300.0) > 0.5,
            "ease-out front-loads the motion"
        );
        near(sweep_ease(0.5), timeline.sweep(300.0));
    }

    #[test]
    fn sheen_band_travels_left_to_right_and_loops() {
        let w = 424.0f32;
        let start = sheen_peak_x(w, 0.0);
        near(start, -0.264 * w);
        let mid = sheen_peak_x(w, SHEEN_PERIOD_MS / 2.0);
        assert!(mid > start);
        let end = sheen_peak_x(w, SHEEN_PERIOD_MS - 1.0);
        assert!(end > 2.3 * w);
        near(sheen_peak_x(w, SHEEN_PERIOD_MS), start);
        near(sheen_half_width(w), 0.352 * w);
    }

    #[test]
    fn frame_reports_loading_then_leaving() {
        let mut timeline = VeilTimeline::new(0.0);
        timeline.finish(200.0);
        let frame = timeline.frame(300.0);
        assert_eq!(frame.phase, VeilPhase::Loading);
        near(frame.opacity, 1.0);
        let frame = timeline.frame(600.0);
        assert_eq!(frame.phase, VeilPhase::Leaving);
        assert!(frame.opacity < 1.0);
    }
}
