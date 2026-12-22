//! 窗口规格表：逻辑窗口 → 物理窗口、尺寸规则、锚点与焦点策略。
//!
//! 本模块只给出**纯数据**：尺寸/锚点仍是设计像素，缩放由 [`SizeRule::resolve`]
//! 按 `ui_logic::metrics` 的倍率规则计算；真正 `CreateWindowExW`/`SetWindowPos`
//! 由 `vxe-win` 执行。

use crate::ui_logic::metrics::{
    POPUP_WIDTH, SurfaceScaleKind, alert_size, minimal_tooltip_height,
    popup_design_height_for_count, surface_scale, tooltip_height, tooltip_width,
};

/// 逻辑窗口（前端/事件里使用的名字）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SurfaceId {
    Main,
    Popup,
    Tooltip,
    Add,
    Library,
    Inspector,
    Alert,
    Menu,
    Bg,
}

impl SurfaceId {
    /// 规格表的完整顺序。
    pub const ALL: [SurfaceId; 9] = [
        SurfaceId::Main,
        SurfaceId::Popup,
        SurfaceId::Tooltip,
        SurfaceId::Add,
        SurfaceId::Library,
        SurfaceId::Inspector,
        SurfaceId::Alert,
        SurfaceId::Menu,
        SurfaceId::Bg,
    ];

    /// 旧事件名里的标签（`popup-open` / `tooltip-open` …）。
    pub fn api_label(self) -> &'static str {
        match self {
            SurfaceId::Main => "main",
            SurfaceId::Popup => "popup",
            SurfaceId::Tooltip => "tooltip",
            SurfaceId::Add => "add",
            SurfaceId::Library => "library",
            SurfaceId::Inspector => "inspector",
            SurfaceId::Alert => "alert",
            SurfaceId::Menu => "menu",
            SurfaceId::Bg => "bg",
        }
    }

    /// 旧 `physical_label`：悬停卡与预览小窗共用同一个 `popup` HWND。
    pub fn physical(self) -> PhysicalSurface {
        match self {
            SurfaceId::Main => PhysicalSurface::Main,
            SurfaceId::Popup | SurfaceId::Tooltip => PhysicalSurface::Overlay,
            SurfaceId::Add => PhysicalSurface::Add,
            SurfaceId::Library => PhysicalSurface::Library,
            SurfaceId::Inspector => PhysicalSurface::Inspector,
            SurfaceId::Alert => PhysicalSurface::Alert,
            SurfaceId::Menu => PhysicalSurface::Menu,
            SurfaceId::Bg => PhysicalSurface::Bg,
        }
    }

    /// 宽松解析事件标签（未知值回到 `None`）。
    #[allow(clippy::should_implement_trait)] // 返回 Option 的宽松解析，不是 FromStr
    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|surface| surface.api_label() == label)
    }
}

/// 实际创建的窗口（HWND 维度）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PhysicalSurface {
    Main,
    /// 物理标签 `popup`，承载预览与悬停两种模式。
    Overlay,
    Add,
    Library,
    Inspector,
    Alert,
    Menu,
    Bg,
}

impl PhysicalSurface {
    pub const ALL: [PhysicalSurface; 8] = [
        PhysicalSurface::Main,
        PhysicalSurface::Overlay,
        PhysicalSurface::Add,
        PhysicalSurface::Library,
        PhysicalSurface::Inspector,
        PhysicalSurface::Alert,
        PhysicalSurface::Menu,
        PhysicalSurface::Bg,
    ];

    /// 旧 `physical_label()`：`Overlay` 的物理名仍是 `popup`。
    pub fn api_label(self) -> &'static str {
        match self {
            PhysicalSurface::Main => "main",
            PhysicalSurface::Overlay => "popup",
            PhysicalSurface::Add => "add",
            PhysicalSurface::Library => "library",
            PhysicalSurface::Inspector => "inspector",
            PhysicalSurface::Alert => "alert",
            PhysicalSurface::Menu => "menu",
            PhysicalSurface::Bg => "bg",
        }
    }
}

/// 创建后是否允许被激活/抢焦点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusPolicy {
    Always,
    /// 托盘「按住预览」期间不抢焦点，普通左键点击则聚焦。
    UnlessHold,
    Never,
}

/// 进入动画（首帧就绪后）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnterMotion {
    None,
    /// 旧 `window 200/140`：200 ms 淡入 + 140 ms 位移。
    Window,
    /// 提醒胶囊的时间线由提醒队列驱动（5850 ms）。
    AlertTimeline,
}

/// 窗口类型：普通窗口/工具弹层。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// 常规窗口：任务栏可见、不置顶。
    Normal,
    /// 工具弹层：无任务栏、置顶（旧 `always_on_top(true)` + `skip_taskbar(true)`）。
    PopUp,
}

/// 提醒窗的指针模式（旧 `set_alert_position_mode`）。
///
/// 平时胶囊穿透鼠标；拖拽定位时取消穿透/no-activate 并允许聚焦。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlertPositionMode {
    /// 正常显示：click-through + no-activate。
    #[default]
    Passive,
    /// 拖拽定位：接收鼠标与焦点。
    Position,
}

/// 尺寸规则（设计像素，未乘倍率）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SizeRule {
    /// 固定 1× 尺寸（添加窗、卡片设置、背景编辑器、托盘菜单）。
    Fixed { w: f64, h: f64 },
    /// 固定设计尺寸 × 该窗口的倍率。
    Scaled {
        w: f64,
        h: f64,
        kind: SurfaceScaleKind,
    },
    /// 主窗：内容逻辑尺寸 × `zoom` × `ui_scale`（1040×720 × 0.8 = 832×576）。
    Main {
        logical_w: f64,
        logical_h: f64,
        zoom: f64,
    },
    /// 预览小窗：345 宽 + 按设备数算高（最多 3 行 + 「还有 N 台」）。
    PopupRows,
    /// 悬停卡：243.1 宽 + 按行数算高（1–6 行）。
    TooltipRows,
    /// 提醒胶囊：696×160 × alert 倍率。
    AlertPill,
}

/// 尺寸求解输入：行数（设备数/悬停行数）与用户倍率。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SizeInputs {
    pub rows: usize,
    /// 该窗口的原始倍率（`ui_scale` / `popup_scale` …），由 `surface_scale` 夹取。
    pub scale: f64,
    /// 极简风格：悬停卡用自身的紧凑高度而不是照片/画廊的高度公式。
    pub minimal: bool,
}

impl Default for SizeInputs {
    fn default() -> Self {
        Self {
            rows: 0,
            scale: 1.0,
            minimal: false,
        }
    }
}

impl SizeInputs {
    pub fn new(rows: usize, scale: f64) -> Self {
        Self {
            rows,
            scale,
            minimal: false,
        }
    }

    pub fn with_minimal(mut self, minimal: bool) -> Self {
        self.minimal = minimal;
        self
    }
}

impl SizeRule {
    /// 求实际窗口尺寸（宽, 高），倍率规则与 `ui_logic::metrics` 一致。
    pub fn resolve(&self, inputs: SizeInputs) -> (f64, f64) {
        match *self {
            SizeRule::Fixed { w, h } => (w, h),
            SizeRule::Scaled { w, h, kind } => {
                let scale = surface_scale(kind, Some(inputs.scale));
                (w * scale, h * scale)
            }
            SizeRule::Main {
                logical_w,
                logical_h,
                zoom,
            } => {
                let scale = surface_scale(SurfaceScaleKind::Ui, Some(inputs.scale));
                (logical_w * zoom * scale, logical_h * zoom * scale)
            }
            SizeRule::PopupRows => {
                let scale = surface_scale(SurfaceScaleKind::Popup, Some(inputs.scale));
                (
                    POPUP_WIDTH * scale,
                    popup_design_height_for_count(inputs.rows) * scale,
                )
            }
            SizeRule::TooltipRows => {
                let scale = surface_scale(SurfaceScaleKind::Tip, Some(inputs.scale));
                let height = if inputs.minimal {
                    minimal_tooltip_height(inputs.rows, scale)
                } else {
                    tooltip_height(inputs.rows, scale)
                };
                (tooltip_width(scale), height)
            }
            SizeRule::AlertPill => {
                let scale = surface_scale(SurfaceScaleKind::Alert, Some(inputs.scale));
                let size = alert_size(scale);
                (size.width, size.height)
            }
        }
    }
}

/// 定位规则。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnchorRule {
    /// 屏幕/工作区居中（主窗、添加窗）。
    Center,
    /// 贴托盘图标，`gap` 为设计像素的间隙。
    Tray { gap: f64 },
    /// 贴主窗右侧，空间不足翻到左侧，`gap` 为物理像素。
    BesideMain { gap: f64 },
    /// 提醒胶囊：默认贴工作区底部居中，或用保存的中心点。
    Alert,
}

/// 一个窗口的完整创建/布局规格。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowSpec {
    pub id: SurfaceId,
    pub physical: PhysicalSurface,
    pub kind: WindowKind,
    /// 任务栏可见（旧 `skip_taskbar(!normal)`）。
    pub taskbar: bool,
    pub no_activate: bool,
    pub click_through: bool,
    pub focus: FocusPolicy,
    /// 隐藏后多少秒销毁；`None` = 展示期间受保护（提醒窗）。
    pub reaped_after_secs: Option<u32>,
    pub enter: EnterMotion,
    pub size: SizeRule,
    pub anchor: AnchorRule,
}

impl WindowSpec {
    /// 逻辑标签（与 [`SurfaceId::api_label`] 相同）。
    pub fn api_label(&self) -> &'static str {
        self.id.api_label()
    }

    /// 置顶 = 工具弹层（普通窗口不置顶）。
    pub fn topmost(&self) -> bool {
        self.kind == WindowKind::PopUp
    }

    pub fn is_normal(&self) -> bool {
        self.kind == WindowKind::Normal
    }

    pub fn is_popup(&self) -> bool {
        self.kind == WindowKind::PopUp
    }

    /// 实际尺寸（宽, 高）。`rows` 对固定尺寸窗口无影响。
    pub fn resolve_size(&self, inputs: SizeInputs) -> (f64, f64) {
        self.size.resolve(inputs)
    }

    /// 托盘/主窗锚点间隙（设计像素或物理像素，见 [`AnchorRule`]）。
    pub fn anchor_gap(&self) -> Option<f64> {
        match self.anchor {
            AnchorRule::Tray { gap } | AnchorRule::BesideMain { gap } => Some(gap),
            AnchorRule::Center | AnchorRule::Alert => None,
        }
    }

    /// 当前指针模式下是否穿透鼠标：只有提醒窗在定位模式例外。
    pub fn click_through_in(&self, mode: AlertPositionMode) -> bool {
        if self.id == SurfaceId::Alert && mode == AlertPositionMode::Position {
            false
        } else {
            self.click_through
        }
    }

    /// 当前指针模式下是否禁止激活：只有提醒窗在定位模式例外。
    pub fn no_activate_in(&self, mode: AlertPositionMode) -> bool {
        if self.id == SurfaceId::Alert && mode == AlertPositionMode::Position {
            false
        } else {
            self.no_activate
        }
    }
}

/// 9 个窗口的规格表。
pub fn window_spec(id: SurfaceId) -> WindowSpec {
    let physical = id.physical();
    let base = WindowSpec {
        id,
        physical,
        kind: WindowKind::Normal,
        taskbar: true,
        no_activate: false,
        click_through: false,
        focus: FocusPolicy::Always,
        reaped_after_secs: Some(5),
        enter: EnterMotion::Window,
        size: SizeRule::Fixed { w: 0.0, h: 0.0 },
        anchor: AnchorRule::Center,
    };
    match id {
        SurfaceId::Main => WindowSpec {
            size: SizeRule::Main {
                logical_w: 1040.0,
                logical_h: 720.0,
                zoom: 0.8,
            },
            ..base
        },
        SurfaceId::Popup => WindowSpec {
            kind: WindowKind::PopUp,
            taskbar: false,
            focus: FocusPolicy::UnlessHold,
            size: SizeRule::PopupRows,
            anchor: AnchorRule::Tray { gap: 7.5 },
            ..base
        },
        SurfaceId::Tooltip => WindowSpec {
            kind: WindowKind::PopUp,
            taskbar: false,
            no_activate: true,
            click_through: true,
            focus: FocusPolicy::Never,
            size: SizeRule::TooltipRows,
            anchor: AnchorRule::Tray { gap: 6.8 },
            ..base
        },
        SurfaceId::Add => WindowSpec {
            size: SizeRule::Fixed { w: 459.0, h: 586.5 },
            ..base
        },
        SurfaceId::Library => WindowSpec {
            size: SizeRule::Fixed { w: 860.0, h: 690.0 },
            ..base
        },
        SurfaceId::Inspector => WindowSpec {
            size: SizeRule::Fixed { w: 400.0, h: 630.0 },
            anchor: AnchorRule::BesideMain { gap: 12.0 },
            ..base
        },
        SurfaceId::Alert => WindowSpec {
            kind: WindowKind::PopUp,
            taskbar: false,
            no_activate: true,
            click_through: true,
            focus: FocusPolicy::Never,
            // 展示期间由提醒队列保护，不参与 5 s 回收。
            reaped_after_secs: None,
            enter: EnterMotion::AlertTimeline,
            size: SizeRule::AlertPill,
            anchor: AnchorRule::Alert,
            ..base
        },
        SurfaceId::Menu => WindowSpec {
            kind: WindowKind::PopUp,
            taskbar: false,
            size: SizeRule::Fixed { w: 100.0, h: 137.0 },
            anchor: AnchorRule::Tray { gap: 2.0 },
            ..base
        },
        SurfaceId::Bg => WindowSpec {
            size: SizeRule::Fixed { w: 400.0, h: 630.0 },
            anchor: AnchorRule::BesideMain { gap: 12.0 },
            ..base
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(left: f64, right: f64) -> bool {
        (left - right).abs() < 1e-9
    }

    fn assert_size(actual: (f64, f64), want: (f64, f64)) {
        assert!(
            approx(actual.0, want.0) && approx(actual.1, want.1),
            "got {actual:?}, want {want:?}"
        );
    }

    #[test]
    fn spec_table_flags() {
        use FocusPolicy::{Always, Never, UnlessHold};
        use WindowKind::{Normal, PopUp};
        // (id, kind, taskbar, no_activate, click_through, focus, reap, enter)
        let cases = [
            (
                SurfaceId::Main,
                Normal,
                true,
                false,
                false,
                Always,
                Some(5),
                EnterMotion::Window,
            ),
            (
                SurfaceId::Popup,
                PopUp,
                false,
                false,
                false,
                UnlessHold,
                Some(5),
                EnterMotion::Window,
            ),
            (
                SurfaceId::Tooltip,
                PopUp,
                false,
                true,
                true,
                Never,
                Some(5),
                EnterMotion::Window,
            ),
            (
                SurfaceId::Add,
                Normal,
                true,
                false,
                false,
                Always,
                Some(5),
                EnterMotion::Window,
            ),
            (
                SurfaceId::Library,
                Normal,
                true,
                false,
                false,
                Always,
                Some(5),
                EnterMotion::Window,
            ),
            (
                SurfaceId::Inspector,
                Normal,
                true,
                false,
                false,
                Always,
                Some(5),
                EnterMotion::Window,
            ),
            (
                SurfaceId::Alert,
                PopUp,
                false,
                true,
                true,
                Never,
                None,
                EnterMotion::AlertTimeline,
            ),
            (
                SurfaceId::Menu,
                PopUp,
                false,
                false,
                false,
                Always,
                Some(5),
                EnterMotion::Window,
            ),
            (
                SurfaceId::Bg,
                Normal,
                true,
                false,
                false,
                Always,
                Some(5),
                EnterMotion::Window,
            ),
        ];
        assert_eq!(cases.len(), SurfaceId::ALL.len(), "9 个窗口都要有规格");
        for (id, kind, taskbar, no_activate, click_through, focus, reap, enter) in cases {
            let spec = window_spec(id);
            assert_eq!(spec.id, id);
            assert_eq!(spec.physical, id.physical());
            assert_eq!(spec.kind, kind, "{id:?}");
            assert_eq!(spec.taskbar, taskbar, "{id:?}");
            assert_eq!(spec.no_activate, no_activate, "{id:?}");
            assert_eq!(spec.click_through, click_through, "{id:?}");
            assert_eq!(spec.focus, focus, "{id:?}");
            assert_eq!(spec.reaped_after_secs, reap, "{id:?}");
            assert_eq!(spec.enter, enter, "{id:?}");
        }
    }

    #[test]
    fn physical_mapping_and_labels() {
        let cases = [
            (SurfaceId::Main, PhysicalSurface::Main, "main", "main"),
            (SurfaceId::Popup, PhysicalSurface::Overlay, "popup", "popup"),
            (
                SurfaceId::Tooltip,
                PhysicalSurface::Overlay,
                "tooltip",
                "popup",
            ),
            (SurfaceId::Add, PhysicalSurface::Add, "add", "add"),
            (
                SurfaceId::Library,
                PhysicalSurface::Library,
                "library",
                "library",
            ),
            (
                SurfaceId::Inspector,
                PhysicalSurface::Inspector,
                "inspector",
                "inspector",
            ),
            (SurfaceId::Alert, PhysicalSurface::Alert, "alert", "alert"),
            (SurfaceId::Menu, PhysicalSurface::Menu, "menu", "menu"),
            (SurfaceId::Bg, PhysicalSurface::Bg, "bg", "bg"),
        ];
        for (id, physical, api, physical_api) in cases {
            assert_eq!(id.physical(), physical, "{id:?}");
            assert_eq!(id.api_label(), api, "{id:?}");
            assert_eq!(physical.api_label(), physical_api, "{id:?}");
        }
        for id in SurfaceId::ALL {
            assert_eq!(SurfaceId::from_label(id.api_label()), Some(id));
        }
        assert_eq!(SurfaceId::from_label("overlay"), None);
        assert_eq!(SurfaceId::from_label(""), None);
    }

    #[test]
    fn popup_and_tooltip_share_overlay() {
        let popup = window_spec(SurfaceId::Popup);
        let tooltip = window_spec(SurfaceId::Tooltip);
        assert_eq!(popup.physical, PhysicalSurface::Overlay);
        assert_eq!(tooltip.physical, PhysicalSurface::Overlay);
        assert_ne!(popup.id.api_label(), tooltip.id.api_label());
        assert_eq!(
            popup.physical.api_label(),
            tooltip.physical.api_label(),
            "同一 HWND 物理名都是 popup"
        );
    }

    #[test]
    fn topmost_and_taskbar() {
        for id in SurfaceId::ALL {
            let spec = window_spec(id);
            let normal = matches!(
                id,
                SurfaceId::Main
                    | SurfaceId::Add
                    | SurfaceId::Library
                    | SurfaceId::Inspector
                    | SurfaceId::Bg
            );
            assert_eq!(spec.is_normal(), normal, "{id:?}");
            assert_eq!(spec.is_popup(), !normal, "{id:?}");
            assert_eq!(spec.topmost(), !normal, "{id:?}");
            assert_eq!(spec.taskbar, normal, "{id:?}");
        }
        assert!(!window_spec(SurfaceId::Main).topmost());
    }

    #[test]
    fn passive_flags_and_alert_position_mode() {
        let tooltip = window_spec(SurfaceId::Tooltip);
        assert!(tooltip.no_activate && tooltip.click_through);
        assert_eq!(tooltip.focus, FocusPolicy::Never);

        let alert = window_spec(SurfaceId::Alert);
        assert!(alert.no_activate && alert.click_through);
        assert_eq!(alert.focus, FocusPolicy::Never);
        assert!(alert.click_through_in(AlertPositionMode::Passive));
        assert!(alert.no_activate_in(AlertPositionMode::Passive));
        assert!(!alert.click_through_in(AlertPositionMode::Position));
        assert!(!alert.no_activate_in(AlertPositionMode::Position));

        // 其他窗口不受定位模式影响
        for id in [SurfaceId::Main, SurfaceId::Popup, SurfaceId::Menu] {
            let spec = window_spec(id);
            assert_eq!(
                spec.click_through_in(AlertPositionMode::Position),
                spec.click_through,
                "{id:?}"
            );
            assert_eq!(
                spec.no_activate_in(AlertPositionMode::Position),
                spec.no_activate,
                "{id:?}"
            );
        }
    }

    #[test]
    fn reaping_is_five_seconds_except_alert() {
        for id in SurfaceId::ALL {
            let spec = window_spec(id);
            if id == SurfaceId::Alert {
                assert_eq!(spec.reaped_after_secs, None, "提醒窗由队列保护");
            } else {
                assert_eq!(spec.reaped_after_secs, Some(5), "{id:?}");
            }
        }
    }

    #[test]
    fn popup_tooltip_alert_sizes_tie_to_metrics() {
        use crate::ui_logic::metrics::{
            alert_size, minimal_tooltip_height, popup_design_height_for_count,
            tooltip_design_height,
        };
        let popup = window_spec(SurfaceId::Popup);
        for rows in 0..=4 {
            let want = popup_design_height_for_count(rows);
            assert_size(
                popup.resolve_size(SizeInputs::new(rows, 1.0)),
                (crate::ui_logic::metrics::POPUP_WIDTH, want),
            );
            assert_eq!(want, popup_design_height_for_count(rows));
        }
        // 行数 0 是留空态 262.5，1/2/3/4 行分别是 244.5/304.5/364.5/424.5
        assert_eq!(popup_design_height_for_count(0), 262.5);
        assert_eq!(popup_design_height_for_count(1), 244.5);
        assert_eq!(popup_design_height_for_count(2), 304.5);
        assert_eq!(popup_design_height_for_count(3), 364.5);
        assert_eq!(popup_design_height_for_count(4), 424.5);
        assert_eq!(popup_design_height_for_count(5), 439.5);

        let tooltip = window_spec(SurfaceId::Tooltip);
        for rows in [1usize, 6] {
            assert_size(
                tooltip.resolve_size(SizeInputs::new(rows, 1.0)),
                (
                    crate::ui_logic::metrics::TOOLTIP_WIDTH,
                    tooltip_design_height(rows),
                ),
            );
        }
        assert_eq!(tooltip_design_height(1), 85.0);
        assert_eq!(tooltip_design_height(6), 297.5);

        let minimal = SizeInputs::new(2, 1.0).with_minimal(true);
        assert_size(
            tooltip.resolve_size(minimal),
            (
                243.1,
                crate::ui_logic::metrics::minimal_tooltip_height(2, 1.0),
            ),
        );
        assert_eq!(minimal_tooltip_height(2, 1.0), 110.0);
        let minimal_scaled = SizeInputs::new(3, 1.5).with_minimal(true);
        assert_size(
            tooltip.resolve_size(minimal_scaled),
            (243.1 * 1.5, minimal_tooltip_height(3, 1.5)),
        );
        // 其它窗口不受极简标志影响
        assert_size(
            popup.resolve_size(SizeInputs::new(2, 1.0).with_minimal(true)),
            popup.resolve_size(SizeInputs::new(2, 1.0)),
        );

        let alert = window_spec(SurfaceId::Alert);
        let size = alert_size(1.0);
        assert_size(
            alert.resolve_size(SizeInputs::new(0, 1.0)),
            (size.width, size.height),
        );
        assert_size(alert.resolve_size(SizeInputs::new(0, 1.25)), (870.0, 200.0));
    }

    #[test]
    fn fixed_and_main_sizes() {
        let cases = [
            (SurfaceId::Add, (459.0, 586.5)),
            (SurfaceId::Library, (860.0, 690.0)),
            (SurfaceId::Inspector, (400.0, 630.0)),
            (SurfaceId::Menu, (100.0, 137.0)),
            (SurfaceId::Bg, (400.0, 630.0)),
        ];
        for (id, want) in cases {
            let spec = window_spec(id);
            assert_size(spec.resolve_size(SizeInputs::new(7, 1.0)), want);
            // 固定尺寸不吃用户倍率
            assert_size(spec.resolve_size(SizeInputs::new(7, 2.0)), want);
        }

        let main = window_spec(SurfaceId::Main);
        assert_size(main.resolve_size(SizeInputs::new(0, 1.0)), (832.0, 576.0));
        assert_size(main.resolve_size(SizeInputs::new(0, 1.25)), (1040.0, 720.0));
        // 越界倍率按 ui 规则回落到 1×
        assert_size(main.resolve_size(SizeInputs::new(0, 3.0)), (832.0, 576.0));
    }

    #[test]
    fn scaled_rule_and_anchor_gaps() {
        let scaled = SizeRule::Scaled {
            w: 100.0,
            h: 50.0,
            kind: SurfaceScaleKind::Tip,
        };
        assert_size(scaled.resolve(SizeInputs::new(0, 0.25)), (50.0, 25.0));

        assert_eq!(window_spec(SurfaceId::Popup).anchor_gap(), Some(7.5));
        assert_eq!(window_spec(SurfaceId::Tooltip).anchor_gap(), Some(6.8));
        assert_eq!(window_spec(SurfaceId::Menu).anchor_gap(), Some(2.0));
        assert_eq!(window_spec(SurfaceId::Inspector).anchor_gap(), Some(12.0));
        assert_eq!(window_spec(SurfaceId::Main).anchor_gap(), None);
        assert_eq!(window_spec(SurfaceId::Alert).anchor_gap(), None);
        assert_eq!(window_spec(SurfaceId::Alert).anchor, AnchorRule::Alert);
        assert_eq!(window_spec(SurfaceId::Main).anchor, AnchorRule::Center);
        assert_eq!(
            window_spec(SurfaceId::Bg).anchor,
            AnchorRule::BesideMain { gap: 12.0 }
        );
    }
}
