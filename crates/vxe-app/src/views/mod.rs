//! Root views hosted by [`crate::shell::Shell`].

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, Context, RenderImage, Window};
use image::{Rgba, RgbaImage};
use vxe_core::events::ThemeId;
use vxe_ui::metrics::Metrics;
use vxe_ui::{Theme, glass};

use crate::shell::shared_wallpaper;
use crate::state::AppState;

pub mod assets;
pub mod diag;
#[allow(clippy::too_many_arguments)]
pub mod main;
pub mod minimal_style;
pub mod surfaces;
pub mod window_motion;

pub use main::MainView;

/// Debounce for expensive backdrop re-bakes while a window edge is dragged.
///
/// Views keep painting their previous texture stretched until the viewport has
/// been stable for [`ResizeBakeGate::SETTLE`], then re-bake once.
pub(super) struct ResizeBakeGate {
    observed: Option<(f32, f32)>,
    pending_since: Rc<Cell<Option<Instant>>>,
}

impl ResizeBakeGate {
    pub(super) const SETTLE: Duration = Duration::from_millis(180);

    pub(super) fn new() -> Self {
        Self {
            observed: None,
            pending_since: Rc::new(Cell::new(None)),
        }
    }

    /// Call from render with the current viewport size. Returns `true` when the
    /// size may be baked: unchanged and already accepted, or stable for
    /// `SETTLE`. While the size is still changing it arms a wake-up that
    /// re-renders the view once the size has settled.
    pub(super) fn settled<T: 'static>(&mut self, size: (f32, f32), cx: &mut Context<T>) -> bool {
        if self.observed == Some(size) {
            match self.pending_since.get() {
                None => return true,
                Some(since) if since.elapsed() >= Self::SETTLE => {
                    self.pending_since.set(None);
                    return true;
                }
                Some(_) => return false,
            }
        }
        let armed = Instant::now();
        self.observed = Some(size);
        self.pending_since.set(Some(armed));
        let pending = self.pending_since.clone();
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(Self::SETTLE).await;
            // A later resize re-arms with a newer instant: this wake-up is stale.
            if pending.get() != Some(armed) {
                return;
            }
            let remaining = Self::SETTLE.saturating_sub(armed.elapsed());
            if !remaining.is_zero() {
                cx.background_executor().timer(remaining).await;
            }
            if pending.get() == Some(armed) {
                let _ = weak.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        false
    }
}

#[derive(Default)]
pub(crate) struct PanelCache(std::cell::RefCell<Vec<WarmPanel>>);

struct WarmPanel {
    key: AuxiliaryBackdropKey,
    image: Arc<std::sync::OnceLock<Arc<RenderImage>>>,
}

impl PanelCache {
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// `custom` is the already-decoded user wallpaper (if any); the built-in
    /// JPEG and an uncached custom `background.dat` are decoded on the
    /// background thread so the UI never pays for them. Warm keys cover Add /
    /// Inspector / Bg (sharing Inspector size), Popup and Tooltip at current
    /// rows/scale.
    fn warm(&self, app: &AppState, custom: Option<Arc<RgbaImage>>, scale: f32, cx: &App) {
        use vxe_core::battery::BatteryState;
        use vxe_core::surface::{SizeInputs, SurfaceId, window_spec};
        let theme = Theme::from_id(app.theme);
        let has_saved = custom.is_some() || app.has_saved_background();
        let rotation = app.background_rotation();
        let (_, mut params) = app.centered_background_layer(None, theme.is_dark());
        params.custom = has_saved;
        let count = |key: &str| {
            let connected =
                app.store.get(key).and_then(serde_json::Value::as_str) == Some("connected");
            app.statuses
                .iter()
                .filter(|status| !connected || status.state != BatteryState::Absent)
                .count()
        };
        let popup_rows = count("display_popup").clamp(1, 3);
        let tip_rows = app
            .statuses
            .iter()
            .filter(|status| status.state != BatteryState::Absent)
            .count()
            .clamp(1, 6);
        let popup_scale = app.store.popup_scale();
        let tip_scale = app.store.tip_scale();
        let minimal = crate::views::minimal_style::is_minimal(&app.store);
        let tip_zoom = Metrics::surface(SurfaceId::Tooltip, tip_scale as f32).zoom;
        let keys: Vec<AuxiliaryBackdropKey> = [
            (SurfaceId::Add, SizeInputs::new(1, 1.0)),
            (SurfaceId::Library, SizeInputs::new(1, 1.0)),
            (SurfaceId::Inspector, SizeInputs::new(1, 1.0)),
            (SurfaceId::Popup, SizeInputs::new(popup_rows, popup_scale)),
            (
                SurfaceId::Tooltip,
                SizeInputs::new(tip_rows, tip_scale).with_minimal(minimal),
            ),
        ]
        .into_iter()
        .map(|(id, inputs)| {
            let (w, h) = window_spec(id).resolve_size(inputs);
            let viewport = if id == SurfaceId::Tooltip {
                let card_h = (h
                    - f64::from(crate::views::surfaces::panels::TOOLTIP_TOP_INSET)
                        * f64::from(tip_zoom))
                .max(1.0);
                (w as f32, card_h as f32)
            } else {
                (w as f32, h as f32)
            };
            AuxiliaryBackdropKey::new(app.theme, viewport, scale, app.background_revision)
        })
        .collect();
        let mut slots = self.0.borrow_mut();
        if slots.iter().map(|slot| slot.key).eq(keys.iter().copied()) {
            return;
        }
        slots.clear();
        let mut targets = Vec::with_capacity(keys.len());
        for key in keys {
            let image = Arc::new(std::sync::OnceLock::new());
            slots.push(WarmPanel {
                key,
                image: image.clone(),
            });
            targets.push((key, image));
        }
        let custom = custom.clone();
        // 单个后台任务解码一次壁纸后顺序烘全部预热纹理，避免每个 key 各解码一遍。
        cx.background_executor()
            .spawn(async move {
                let source = match custom {
                    Some(source) => source,
                    None => {
                        let saved = has_saved
                            .then(|| AppState::decode_saved_background_file(rotation))
                            .flatten();
                        saved
                            .or_else(shared_wallpaper)
                            .unwrap_or_else(|| Arc::new(fallback_wallpaper(theme)))
                    }
                };
                for (key, image) in targets {
                    let (w, h) = key.physical;
                    let _ = image.set(glass::bake_window(&source, &theme, w, h, scale, params));
                }
            })
            .detach();
    }

    fn lookup(&self, key: AuxiliaryBackdropKey) -> Option<Arc<RenderImage>> {
        self.0
            .borrow()
            .iter()
            .find(|slot| slot.key == key)?
            .image
            .get()
            .cloned()
    }

    /// Look up a warmed window texture for an arbitrary surface viewport.
    pub(crate) fn lookup_view(
        &self,
        theme: ThemeId,
        viewport: (f32, f32),
        scale: f32,
        revision: u64,
    ) -> Option<Arc<RenderImage>> {
        self.lookup(AuxiliaryBackdropKey::new(theme, viewport, scale, revision))
    }
}

/// Caches the effective wallpaper baked into an auxiliary window's chrome.
#[derive(Default)]
pub(super) struct AuxiliaryBackdrop {
    baked: Option<(AuxiliaryBackdropKey, Arc<RenderImage>)>,
    extended: Option<([i32; 4], Arc<RenderImage>)>,
}

impl AuxiliaryBackdrop {
    pub(super) fn texture(
        &mut self,
        theme: Theme,
        window: &Window,
        app: &AppState,
    ) -> Arc<RenderImage> {
        self.prepare(theme, window, app, window_motion::Frame::DONE, true)
    }

    pub(super) fn panel_texture(
        &mut self,
        theme: Theme,
        window: &Window,
        app: &AppState,
        motion: window_motion::Frame,
        radius: f32,
        settled: bool,
    ) -> (gpui::Div, Option<gpui::Div>) {
        use gpui::prelude::*;
        use gpui::{Bounds, Corners, canvas, div, point, px};
        let dpi = window.scale_factor();
        let viewport = motion.panel_size(window);
        let (_, radius) = motion.geometry(viewport, dpi, radius);
        let base = self.prepare(theme, window, app, motion, settled);
        let ext = motion.sample().map(|s| {
            [
                s.canvas[2],
                s.canvas[3],
                s.panel_origin[0] - s.canvas[0],
                s.panel_origin[1] - s.canvas[1],
            ]
        });
        if self
            .extended
            .as_ref()
            .is_some_and(|(key, _)| Some(*key) != ext)
            && let Some((_, old)) = self.extended.take()
        {
            retire_glass_images(window, [old]);
        }
        let (w, h) = self.baked.as_ref().expect("prepared backdrop").0.physical;
        // While the user drags the window edge the previous texture is painted
        // stretched over the new panel; the settled size re-bakes instead.
        let current = AuxiliaryBackdropKey::new(
            theme.id,
            viewport,
            dpi,
            app.background_revision,
        )
        .physical;
        let stretch = (w, h) != current;
        let (image, width, height) = if stretch {
            (base, w as i32, h as i32)
        } else if let Some(key @ [cw, ch, _, _]) = ext
            && (cw, ch) != (w as i32, h as i32)
        {
            let (_, img) = self
                .extended
                .get_or_insert_with(|| (key, extend_texture(&base, (w, h), key)));
            (img.clone(), cw, ch)
        } else {
            (base, w as i32, h as i32)
        };
        let inset = if theme.id.is_light() { 1. } else { 0. };
        let image_bounds = Bounds::new(
            point(px(inset), px(inset)),
            gpui::size(px(width as f32 / dpi), px(height as f32 / dpi)),
        );
        let texture = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let source = if stretch { bounds } else { image_bounds };
                let _ = window.paint_image(
                    bounds,
                    source,
                    Corners::all(px(radius)),
                    image,
                    0,
                    false,
                );
            },
        )
        .absolute()
        .inset_0();
        let mut layer = div().absolute().inset_0().child(
            div()
                .absolute()
                .inset_0()
                .opacity(motion.texture_opacity())
                .child(texture),
        );
        if let Some(s) = motion.sample()
            && motion.capsule_opacity() > 0.
        {
            let fill = main::capsule_fill(theme.tokens, s.capsule);
            layer = layer.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(radius))
                    .bg(fill)
                    .opacity(motion.capsule_opacity()),
            );
        }
        let label = motion
            .sample()
            .filter(|_| motion.label_opacity() > 0.)
            .map(|s| {
                let [x, y, w, h] = s.source;
                div()
                    .absolute()
                    .left(px((x - s.canvas[0] as f32) / dpi))
                    .top(px((y - s.canvas[1] as f32) / dpi))
                    .w(px(w / dpi))
                    .h(px(h / dpi))
                    .opacity(motion.label_opacity())
                    .child(main::capsule_label(theme.tokens, s.capsule, h / dpi))
            });
        (layer, label)
    }

    fn prepare(
        &mut self,
        theme: Theme,
        window: &Window,
        app: &AppState,
        motion: window_motion::Frame,
        settled: bool,
    ) -> Arc<RenderImage> {
        let key = AuxiliaryBackdropKey::new(
            theme.id,
            motion.panel_size(window),
            window.scale_factor(),
            app.background_revision,
        );
        if let Some((cached, texture)) = &self.baked
            && *cached == key
        {
            return texture.clone();
        }
        if !settled
            && let Some((_, texture)) = &self.baked
        {
            // Mid-drag: keep the previous bake stretched (see panel_texture).
            return texture.clone();
        }
        if let Some((_, old)) = self.extended.take() {
            retire_glass_images(window, [old]);
        }

        if let Some(texture) = app.panel_cache.lookup(key) {
            if let Some((_, old)) = self.baked.replace((key, texture.clone())) {
                retire_glass_images(window, [old]);
            }
            return texture;
        }
        let saved = app.load_saved_background();
        let (source, params) = app.centered_background_layer(saved.as_deref(), theme.is_dark());
        let builtin = source.is_none().then(shared_wallpaper).flatten();
        let fallback;
        let source = if let Some(source) = source.or(builtin.as_deref()) {
            source
        } else {
            fallback = fallback_wallpaper(theme);
            &fallback
        };
        let (width, height) = key.physical;
        let texture = glass::bake_window(source, &theme, width, height, key.scale, params);
        if let Some((_, old)) = self.baked.replace((key, texture.clone())) {
            retire_glass_images(window, [old]);
        }
        texture
    }
}

// Mirror outside the final panel, so every screen pixel samples a fixed texel, even on side flights.
fn extend_texture(
    base: &RenderImage,
    (w, h): (u32, u32),
    [cw, ch, x, y]: [i32; 4],
) -> Arc<RenderImage> {
    fn reflect(i: i32, extent: i32) -> usize {
        let p = i.rem_euclid(2 * extent);
        p.min(2 * extent - 1 - p) as usize
    }
    let pixels = base
        .as_bytes(0)
        .expect("baked panel is a single frame")
        .as_chunks::<4>()
        .0;
    let columns: Vec<_> = (0..cw).map(|i| reflect(i - x, w as i32)).collect();
    let mut image = RgbaImage::new(cw as u32, ch as u32);
    for (j, row) in image.as_mut().chunks_exact_mut(cw as usize * 4).enumerate() {
        let offset = reflect(j as i32 - y, h as i32) * w as usize;
        for (pixel, col) in row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            *pixel = pixels[offset + col];
        }
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}

#[test]
fn prepared_glass_is_used_only_when_complete_and_current() {
    let cache = PanelCache::default();
    let key = AuxiliaryBackdropKey::new(ThemeId::Light, (459., 586.5), 1., 5);
    let image = Arc::new(std::sync::OnceLock::new());
    cache.0.borrow_mut().push(WarmPanel {
        key,
        image: image.clone(),
    });
    assert!(cache.lookup(key).is_none());
    let pixels = Arc::new(RenderImage::new(vec![image::Frame::new(RgbaImage::new(
        459, 587,
    ))]));
    assert!(image.set(pixels.clone()).is_ok());
    assert!(Arc::ptr_eq(&cache.lookup(key).unwrap(), &pixels));
    for changed in [
        AuxiliaryBackdropKey {
            theme: ThemeId::Dark,
            ..key
        },
        AuxiliaryBackdropKey {
            physical: (400, 630),
            ..key
        },
        AuxiliaryBackdropKey { scale: 1.25, ..key },
        AuxiliaryBackdropKey { revision: 6, ..key },
    ] {
        assert!(cache.lookup(changed).is_none());
    }
    cache.clear();
    assert!(cache.lookup(key).is_none());
}

#[test]
fn morph_keeps_the_final_texture_pixel_exact_and_covers_both_sides() {
    let src = RgbaImage::from_fn(3, 2, |x, y| Rgba([(x + y * 3) as u8, 10, 20, 255]));
    let base = RenderImage::new(vec![image::Frame::new(src)]);
    let ext = extend_texture(&base, (3, 2), [7, 4, 2, 1]);
    let pixels = ext.as_bytes(0).unwrap().as_chunks::<4>().0;
    assert_eq!(
        &pixels[9..12],
        &base.as_bytes(0).unwrap().as_chunks::<4>().0[..3]
    );
    assert_eq!(
        pixels[14..21].iter().map(|p| p[0]).collect::<Vec<_>>(),
        [4, 3, 3, 4, 5, 5, 4]
    );
    assert!(pixels.iter().all(|p| p[3] == 255));
}

fn main_geometry(cx: &App) -> Option<((i32, i32), f32)> {
    cx.windows().into_iter().find_map(|handle| {
        let ((width, height), dpi) = handle
            .downcast::<MainView>()?
            .read(cx)
            .ok()?
            .backdrop_geometry();
        (width > 0 && height > 0 && dpi > 0.0).then_some(((width, height), dpi))
    })
}

fn panel_extent(geometry: Option<((i32, i32), f32)>, ui_scale: f32) -> (f32, f32) {
    geometry.map_or_else(
        || vxe_ui::metrics::main_outer_size(ui_scale),
        |((w, h), dpi)| (w as f32 / dpi, h as f32 / dpi),
    )
}

/// Token-derived stand-in background so every surface still renders without assets.
pub(crate) fn fallback_wallpaper(theme: Theme) -> RgbaImage {
    let width = 1600u32;
    let height = 1000u32;
    let mut image = RgbaImage::new(width, height);
    let bg = theme.tokens.color("bg");
    let card = theme.tokens.color("card-top");
    let accent = theme.tokens.accent();
    let mix = |from: gpui::Rgba, to: gpui::Rgba, amount: f32| {
        let amount = amount.clamp(0.0, 1.0);
        gpui::Rgba {
            r: from.r * (1.0 - amount) + to.r * amount,
            g: from.g * (1.0 - amount) + to.g * amount,
            b: from.b * (1.0 - amount) + to.b * amount,
            a: 1.0,
        }
    };
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let fx = x as f32 / width as f32;
        let fy = y as f32 / height as f32;
        let base = mix(bg, card, 0.15 + 0.35 * fy);
        let dx = fx - 0.3;
        let dy = fy - 0.3;
        let glow = (1.0 - (dx * dx + dy * dy).sqrt() / 0.55).clamp(0.0, 1.0);
        let color = mix(base, accent, glow * glow * 0.30);
        *pixel = Rgba([channel(color.r), channel(color.g), channel(color.b), 255]);
    }
    image
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct AuxiliaryBackdropKey {
    theme: ThemeId,
    physical: (u32, u32),
    scale: f32,
    revision: u64,
}

impl AuxiliaryBackdropKey {
    fn new(theme: ThemeId, viewport: (f32, f32), scale: f32, revision: u64) -> Self {
        let viewport = (viewport.0.max(1.0), viewport.1.max(1.0));
        let physical = (
            (viewport.0 * scale).round().max(1.0) as u32,
            (viewport.1 * scale).round().max(1.0) as u32,
        );
        Self {
            theme,
            physical,
            scale,
            revision,
        }
    }
}

// Call from render so the replacement frame is presented before eviction.
// Dropping the old Arcs alone leaves their entries in the sprite atlas.
fn retire_glass_images<const N: usize>(window: &Window, images: [Arc<RenderImage>; N]) {
    window.on_next_frame(move |window, _| {
        for image in images {
            let _ = window.drop_image(image);
        }
    });
}
