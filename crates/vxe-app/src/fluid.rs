use gpui::{App, Bounds, Global, Pixels, div, prelude::*};
use std::collections::HashMap;
use vxe_core::surface::SurfaceId;

pub const MS: u64 = 720;

pub fn panel(id: SurfaceId) -> bool {
    matches!(
        id,
        SurfaceId::Add | SurfaceId::Library | SurfaceId::Inspector | SurfaceId::Bg
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spring {
    pub p: f32,
    v: f32,
}
impl Spring {
    pub fn open() -> Self {
        Self { p: 1., v: 0. }
    }
    fn at(mut self, mut seconds: f32, target: f32) -> Self {
        if seconds >= MS as f32 / 1000. {
            return Self { p: target, v: 0. };
        }
        while seconds > 0. {
            let dt = seconds.min(1. / 240.);
            self.v += (100. * (target - self.p) - 18. * self.v) * dt;
            self.p += self.v * dt;
            seconds -= dt;
        }
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capsule {
    Header,
    Hero,
    Scan,
    Devices,
    Library,
    Background,
    Inspector,
}
impl Capsule {
    pub fn from_key(key: &str) -> Self {
        match key {
            "header-add" => Self::Header,
            "hero-add" => Self::Hero,
            "summary-empty-add" => Self::Scan,
            "devices-empty-add" => Self::Devices,
            "header-library" => Self::Library,
            "add-library" => Self::Library,
            "settings-open-bg" => Self::Background,
            _ => Self::Inspector,
        }
    }
}

/// 触发点 bounds 所属的窗口：添加窗的「设备列表」按钮，其余胶囊触发点都在主窗。
pub fn trigger_surface(key: &str) -> SurfaceId {
    match key {
        "add-library" => SurfaceId::Add,
        _ => SurfaceId::Main,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Flight {
    pub capsule: Capsule,
    pub hwnd: isize,
    pub retained_canvas: Option<[i32; 4]>,
    pub source: [f32; 4],
    pub panel: [f32; 4],
    pub spring: Spring,
    pub radius: f32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub rect: [f32; 4],
    pub offset: [f32; 2],
    pub canvas: [i32; 4],
    pub panel_origin: [i32; 2],
    pub source: [f32; 4],
    pub capsule: Capsule,
    pub panel_size: [f32; 2],
    pub spring: Spring,
    pub radius: f32,
}
impl Flight {
    pub fn canvas(self) -> [i32; 4] {
        if let Some(canvas) = self.retained_canvas {
            return canvas;
        }
        let [x, y, w, h] = self.source;
        let [tx, ty, tw, th] = self.panel;
        let left = x.min(tx).floor();
        let top = y.min(ty).floor();
        [
            left as i32,
            top as i32,
            ((x + w).max(tx + tw).ceil() - left) as i32,
            ((y + h).max(ty + th).ceil() - top) as i32,
        ]
    }

    pub fn return_from(mut self, origin: [i32; 2], source: [f32; 4]) -> Self {
        let [dx, dy, _, _] = self.panel_clip();
        let [_, _, w, h] = self.canvas();
        let [left, top] = origin;
        self.panel[0] = (left + dx) as f32;
        self.panel[1] = (top + dy) as f32;
        self.source = source;
        let [x, y, sw, sh] = source;
        self.retained_canvas = (x >= left as f32
            && y >= top as f32
            && x + sw <= (left + w) as f32
            && y + sh <= (top + h) as f32)
            .then_some([left, top, w, h]);
        self
    }

    pub fn panel_clip(self) -> [i32; 4] {
        let [left, top, _, _] = self.canvas();
        let [x, y, w, h] = self.panel.map(|n| n as i32);
        [x - left, y - top, w, h]
    }

    pub fn set_bounds(self, bounds: [i32; 4], window: &mut gpui::Window, cx: &mut App) {
        let surface = vxe_win::hwnd::Surface::from_raw(self.hwnd);
        let [x, y, w, h] = bounds;
        if let Some((iw, ih)) = surface.frame_inset() {
            if surface.outer_rect().is_some_and(|rect| {
                [rect.left, rect.top, rect.width(), rect.height()] == [x, y, w + iw, h + ih]
            }) {
                return;
            }
            surface.move_resize(x, y, w + iw, h + ih);
            window.bounds_changed(cx);
        }
    }
    pub fn sample(self, seconds: f32, target: f32) -> Sample {
        let spring = self.spring.at(seconds, target);
        let mut p = spring.p.clamp(0., 1.);
        // Settle all edges together before subpixel flex layout can reverse a rounded position.
        let mut stretch_weight = 1.;
        if self.capsule == Capsule::Background {
            let t = ((p - 0.90) / 0.085).clamp(0., 1.);
            stretch_weight = 1. - t * t * (3. - 2. * t);
            p = 1. - (1. - p) * stretch_weight;
        }
        let mut rect =
            std::array::from_fn(|i| self.source[i] + (self.panel[i] - self.source[i]) * p);
        let e = (spring.v.abs() * 0.010).min(0.028) * stretch_weight;
        for (i, stretch) in [(0, e), (1, -0.55 * e)] {
            let d = (rect[i + 2] * (1. + stretch)).clamp(1., self.panel[i + 2]) - rect[i + 2];
            rect[i] -= d / 2.;
            rect[i + 2] += d;
        }
        let [left, top, width, _] = self.canvas();
        // Keep the small velocity-driven stretch within the endpoint envelope.
        rect[0] = rect[0].clamp(
            left as f32,
            ((left + width) as f32 - rect[2]).max(left as f32),
        );
        Sample {
            rect,
            canvas: self.canvas(),
            panel_origin: [self.panel[0] as i32, self.panel[1] as i32],
            source: self.source,
            capsule: self.capsule,
            offset: [rect[0] - left as f32, rect[1] - top as f32],
            panel_size: [self.panel[2], self.panel[3]],
            spring,
            radius: self.radius,
        }
    }
}

pub struct PanelHost(pub std::rc::Weak<std::cell::RefCell<Option<crate::shell::Shell>>>);
impl Global for PanelHost {}

#[derive(Default)]
pub struct Triggers {
    bounds: HashMap<String, Bounds<Pixels>>,
    pub active: HashMap<SurfaceId, String>,
    pub pending: Option<String>,
}
impl Global for Triggers {}
impl Triggers {
    pub fn reset_layout(cx: &mut App) {
        cx.default_global::<Self>().forget_main_triggers();
    }
    /// 主窗重排只清主窗自己的触发点，添加窗的 bounds 由添加窗刷新。
    fn forget_main_triggers(&mut self) {
        self.bounds
            .retain(|key, _| trigger_surface(key) != SurfaceId::Main);
    }
    pub fn open(cx: &mut App, key: impl Into<String>) {
        let key = key.into();
        if !cx.default_global::<Self>().available(&key) {
            return;
        }
        cx.defer(move |cx| {
            let Some(shell) = cx.global::<PanelHost>().0.upgrade() else {
                return;
            };
            let mut host = shell.borrow_mut();
            if let Some(shell) = host.as_mut()
                && cx.default_global::<Self>().available(&key)
            {
                shell.open_trigger(cx, key);
            }
        });
    }
    pub fn release(&mut self, id: SurfaceId) {
        self.active.remove(&id);
    }
    fn available(&self, key: &str) -> bool {
        !self.active.values().any(|current| current == key)
    }
    pub fn source(&self, id: SurfaceId) -> Option<Bounds<Pixels>> {
        self.bounds.get(self.active.get(&id)?).copied()
    }
    pub fn remember(cx: &mut App, key: String, b: Bounds<Pixels>) {
        cx.default_global::<Self>().bounds.insert(key, b);
    }
    pub fn wrap(key: &'static str, child: impl IntoElement) -> impl IntoElement {
        Trigger {
            key,
            child: child.into_any_element(),
        }
    }
}
#[derive(gpui::IntoElement)]
struct Trigger {
    key: &'static str,
    child: gpui::AnyElement,
}
impl gpui::RenderOnce for Trigger {
    fn render(self, _: &mut gpui::Window, cx: &mut App) -> impl IntoElement {
        let Self { key, child } = self;
        let hidden = !cx.default_global::<Triggers>().available(key);
        div()
            .when(hidden, |el| el.invisible())
            .flex_none()
            .on_children_prepainted(move |bounds, _, cx| {
                if let Some(b) = bounds.first() {
                    Triggers::remember(cx, key.into(), *b);
                }
            })
            .child(child)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hidden_source_keeps_its_return_bounds_but_does_not_reopen() {
        let mut triggers = Triggers::default();
        for (id, key) in [
            (SurfaceId::Add, "hero-add"),
            (SurfaceId::Library, "header-library"),
            (SurfaceId::Inspector, "cfg-a"),
            (SurfaceId::Bg, "settings-open-bg"),
        ] {
            let bounds = Bounds::new(
                gpui::point(gpui::px(10.), gpui::px(40.)),
                gpui::size(gpui::px(120.), gpui::px(44.)),
            );
            triggers.bounds.insert(key.into(), bounds);
            triggers.active.insert(id, key.into());
            assert!(!triggers.available(key));
            assert!(triggers.available("cfg-b"));
            assert_eq!(triggers.source(id), Some(bounds));
            triggers.release(id);
            assert!(triggers.available(key));
        }
    }

    #[test]
    fn trigger_keys_map_to_their_capsules_and_panels() {
        assert_eq!(Capsule::from_key("header-add"), Capsule::Header);
        assert_eq!(Capsule::from_key("header-library"), Capsule::Library);
        assert_eq!(Capsule::from_key("add-library"), Capsule::Library);
        assert_eq!(Capsule::from_key("settings-open-bg"), Capsule::Background);
        assert_eq!(Capsule::from_key("cfg-a"), Capsule::Inspector);
        for id in [
            SurfaceId::Add,
            SurfaceId::Library,
            SurfaceId::Inspector,
            SurfaceId::Bg,
        ] {
            assert!(panel(id), "{id:?}");
        }
        for id in [SurfaceId::Main, SurfaceId::Popup, SurfaceId::Tooltip, SurfaceId::Menu] {
            assert!(!panel(id), "{id:?}");
        }
    }

    #[test]
    fn add_window_trigger_survives_main_layout_reset() {
        assert_eq!(trigger_surface("add-library"), SurfaceId::Add);
        assert_eq!(trigger_surface("header-library"), SurfaceId::Main);
        let mut triggers = Triggers::default();
        let bounds = Bounds::new(
            gpui::point(gpui::px(10.), gpui::px(20.)),
            gpui::size(gpui::px(93.), gpui::px(29.)),
        );
        triggers.bounds.insert("add-library".into(), bounds);
        triggers.bounds.insert("header-add".into(), bounds);
        triggers.forget_main_triggers();
        assert!(triggers.bounds.contains_key("add-library"));
        assert!(!triggers.bounds.contains_key("header-add"));
    }

    #[test]
    fn matches_reference_and_reverses_without_jumping() {
        let s = Spring::default().at(0.2, 1.0);
        assert!((s.p - 0.642_323_4).abs() < 0.00001);
        assert_eq!(s.at(0.0, 0.0), s);
        assert!(s.at(0.3, 0.0).p < s.p);
        assert_eq!(s.at(1.2, 0.0).p, 0.0);
    }
    #[test]
    fn side_panel_accounts_for_canvas_margin_after_drag() {
        let f = Flight {
            capsule: Capsule::Inspector,
            hwnd: 0,
            retained_canvas: None,
            source: [945., 310., 24., 24.],
            panel: [1388., 245., 400., 630.],
            radius: 7.,
            spring: Spring::open(),
        };
        assert_eq!(f.panel_clip(), [443, 0, 400, 630]);
        let unchanged = f.return_from([945, 245], f.source);
        assert_eq!(unchanged.canvas(), f.canvas());
        let moved = f.return_from([905, 267], [945., 380., 24., 24.]);
        assert_eq!(moved.canvas(), [905, 267, 843, 630]);
        assert_eq!(moved.sample(0., 0.).rect, [1348., 267., 400., 630.]);
        assert_eq!(moved.sample(1., 0.).rect, [945., 380., 24., 24.]);
    }

    #[test]
    fn closing_starts_at_dragged_position_and_returns_to_trigger() {
        let f = Flight {
            capsule: Capsule::Header,
            hwnd: 0,
            retained_canvas: None,
            source: [110., 60., 142., 44.],
            panel: [-400., 250., 459., 587.],
            spring: Spring { p: 1., v: 0. },
            radius: 22.,
        };
        assert_eq!(f.sample(0., 0.).rect, f.panel);
        assert_eq!(f.sample(1.2, 0.).rect, f.source);
        let mid = f.sample(0.2, 0.);
        assert!(mid.rect[0] > -400. && mid.rect[0] < 110.);
        assert!(mid.rect[2] > 142. && mid.rect[2] < 459.);
    }
}
