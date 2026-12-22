//! 窗口尺寸公式的纯函数化（只搬数学，不搬 Win32）。
//!
//! 覆盖预览小窗行区、悬停卡高度、提醒窗宽高，以及原版界面缩放的倍率夹取规则。
//!
//! 设计尺寸即 1×，物理像素由调用方再乘 `scale_factor`。

use crate::ui_logic::geometry::{clamp, finite_or};

/// 预览小窗设计宽（1×）。
pub const POPUP_WIDTH: f64 = 345.0;
/// 悬停卡设计宽（1×）。
pub const TOOLTIP_WIDTH: f64 = 243.1;
/// 提醒窗设计宽（1×）。
pub const ALERT_WIDTH: f64 = 696.0;
/// 提醒窗设计高（1×）。
pub const ALERT_HEIGHT: f64 = 160.0;

/// 预览小窗固定部分：头部 44 + Hero 68 + 分区 20 + 行区 6 底边距
/// + 「还有 N 台」15（条件） + 底栏间距 7.5 + 底栏 33 + 底部留白 12。
const POPUP_CHROME: f64 = 44.0 + 68.0 + 20.0 + 6.0 + 7.5 + 33.0 + 12.0; // 190.5

/// 预览小窗设计高（1×）。`rows` 是设备行数（最多显示 4 行），`more` 是否加「还有 N 台」行。
pub fn popup_design_height(rows: usize, more: bool) -> f64 {
    let rows = rows.min(4);
    let body = if rows == 0 {
        72.0
    } else {
        rows as f64 * 54.0 + rows.saturating_sub(1) as f64 * 6.0
    };
    POPUP_CHROME + body + if more { 15.0 } else { 0.0 }
}

/// 预览小窗实际高（设计高 × 用户缩放）。
#[cfg(test)]
pub fn popup_height(rows: usize, more: bool, scale: f64) -> f64 {
    popup_design_height(rows, more) * scale
}

/// 按「设备总数」直接算设计高（内部按 `min(count, 4)` 行 + `count > 4` 的更多行）。
pub fn popup_design_height_for_count(count: usize) -> f64 {
    popup_design_height(count, count > 4)
}

/// 按「设备总数」直接算实际高。
#[cfg(test)]
pub fn popup_height_for_count(count: usize, scale: f64) -> f64 {
    popup_design_height_for_count(count) * scale
}

/// 悬停卡实际宽（设计宽 × 用户缩放）。
pub fn tooltip_width(scale: f64) -> f64 {
    TOOLTIP_WIDTH * scale
}

/// 悬停卡设计高：`(35.7 + rows × 42.5 + 6.8)`，行数夹在 1–6。
pub fn tooltip_design_height(rows: usize) -> f64 {
    let rows = rows.clamp(1, 6);
    35.7 + rows as f64 * 42.5 + 6.8
}

/// 悬停卡实际高（设计高 × 用户缩放）。
pub fn tooltip_height(rows: usize, scale: f64) -> f64 {
    tooltip_design_height(rows) * scale
}

/// 极简悬停卡设计高（不含外框）：上内边距 10 + 头部 18 + 每行 33 + 下内边距 14。
pub fn minimal_tooltip_design_height(rows: usize) -> f64 {
    let rows = rows.clamp(1, 6);
    42.0 + rows as f64 * 33.0
}

/// 极简悬停卡实际高：设计高 × 用户缩放，另加上下各 1px 外框。
pub fn minimal_tooltip_height(rows: usize, scale: f64) -> f64 {
    minimal_tooltip_design_height(rows) * scale + 2.0
}

/// 尺寸对（宽高）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

/// 提醒窗尺寸（设计尺寸 × 用户缩放）。
pub fn alert_size(scale: f64) -> Size {
    Size {
        width: ALERT_WIDTH * scale,
        height: ALERT_HEIGHT * scale,
    }
}

/// 各窗口的缩放来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceScaleKind {
    /// 主窗，只吃 `ui_scale`。
    Ui,
    /// 预览小窗。
    Popup,
    /// 悬停卡。
    Tip,
    /// 提醒窗。
    Alert,
    /// 添加窗、卡片设置、背景编辑器固定 1×。
    Add,
    Inspector,
    Bg,
}

/// 无响应性的倍率计算（原版 `windowScale` 的规则）。
///
/// - `Ui`：只接受 `0.5..=2.0`，越界回落 1.0（不夹到边界，TS 同语义）；
/// - `Popup` / `Tip` / `Alert`：夹到 `[0.5, 2.0]`；
/// - 其余窗口恒为 1.0；`None` / `NaN` / `±Infinity` 都按 1.0 处理。
pub fn surface_scale(kind: SurfaceScaleKind, raw: Option<f64>) -> f64 {
    let fallback = 1.0;
    match kind {
        SurfaceScaleKind::Ui => {
            let user = finite_or(raw.unwrap_or(fallback), fallback);
            if (0.5..=2.0).contains(&user) {
                user
            } else {
                fallback
            }
        }
        SurfaceScaleKind::Popup | SurfaceScaleKind::Tip | SurfaceScaleKind::Alert => {
            clamp(finite_or(raw.unwrap_or(fallback), fallback), 0.5, 2.0)
        }
        SurfaceScaleKind::Add | SurfaceScaleKind::Inspector | SurfaceScaleKind::Bg => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_height_table() {
        // (rows, more, want)：0 行留空态 72，1–4 行 +6 间距；>4 行只显示 4 行 + 15 的「还有 N 台」
        let cases = [
            (0usize, false, 262.5),
            (1, false, 244.5),
            (2, false, 304.5),
            (3, false, 364.5),
            (4, true, 439.5),
            (9, true, 439.5),
            (2, true, 319.5),
        ];
        for (rows, more, want) in cases {
            assert_eq!(
                popup_design_height(rows, more),
                want,
                "rows={rows} more={more}"
            );
        }
        // 缩放只乘一次
        assert_eq!(popup_height(2, false, 1.0), 304.5);
        assert_eq!(popup_height(2, false, 1.25), 380.625);
        assert_eq!(popup_height(2, false, 0.5), 152.25);
        assert_eq!(POPUP_WIDTH * 1.25, 431.25);
        // 按设备总数的便捷入口：4 台正好四行，5 台起加「还有 N 台」
        assert_eq!(popup_design_height_for_count(0), 262.5);
        assert_eq!(popup_design_height_for_count(3), 364.5);
        assert_eq!(popup_design_height_for_count(4), 424.5);
        assert_eq!(popup_design_height_for_count(12), 439.5);
        assert_eq!(popup_height_for_count(4, 2.0), 849.0);
    }

    #[test]
    fn tooltip_height_table() {
        let cases = [
            (1usize, 85.0),
            (2, 127.5),
            (3, 170.0),
            (4, 212.5),
            (5, 255.0),
            (6, 297.5),
        ];
        for (rows, want) in cases {
            assert_eq!(tooltip_design_height(rows), want, "rows={rows}");
            assert_eq!(tooltip_height(rows, 1.0), want);
        }
        // 行数夹取：0 → 1，7 → 6
        assert_eq!(tooltip_design_height(0), 85.0);
        assert_eq!(tooltip_design_height(7), 297.5);
        assert_eq!(tooltip_design_height(100), 297.5);
        assert_eq!(tooltip_height(3, 1.5), 255.0);
        assert_eq!(tooltip_width(1.0), 243.1);
        assert!((tooltip_width(1.25) - 303.875).abs() < 1e-9);
    }

    #[test]
    fn minimal_tooltip_height_table() {
        // 极简卡：内容 42 + 33×行数，外加 1px 上下边框
        let cases = [
            (1usize, 75.0),
            (2, 108.0),
            (3, 141.0),
            (4, 174.0),
            (5, 207.0),
            (6, 240.0),
        ];
        for (rows, want) in cases {
            assert_eq!(minimal_tooltip_design_height(rows), want, "rows={rows}");
            assert_eq!(minimal_tooltip_height(rows, 1.0), want + 2.0);
        }
        assert_eq!(minimal_tooltip_design_height(0), 75.0);
        assert_eq!(minimal_tooltip_design_height(7), 240.0);
        assert_eq!(minimal_tooltip_height(2, 1.5), 108.0 * 1.5 + 2.0);
    }

    #[test]
    fn alert_size_table() {
        let cases = [
            (1.0, 696.0, 160.0),
            (1.25, 870.0, 200.0),
            (0.5, 348.0, 80.0),
        ];
        for (scale, width, height) in cases {
            assert_eq!(alert_size(scale), Size { width, height }, "scale={scale}");
        }
    }

    #[test]
    fn surface_scale_table() {
        use SurfaceScaleKind::*;
        let cases = [
            // ui：越界回落 1.0，而不是夹到边界
            (Ui, Some(0.75), 0.75),
            (Ui, Some(0.5), 0.5),
            (Ui, Some(2.0), 2.0),
            (Ui, Some(0.4), 1.0),
            (Ui, Some(2.5), 1.0),
            (Ui, Some(f64::NAN), 1.0),
            (Ui, None, 1.0),
            // popup / tip / alert：夹到 [0.5, 2.0]
            (Popup, Some(1.25), 1.25),
            (Popup, Some(0.4), 0.5),
            (Popup, Some(3.0), 2.0),
            (Popup, Some(f64::INFINITY), 1.0),
            (Popup, None, 1.0),
            (Tip, Some(0.6), 0.6),
            (Tip, Some(0.1), 0.5),
            (Tip, Some(f64::NEG_INFINITY), 1.0),
            (Alert, Some(1.5), 1.5),
            (Alert, Some(9.0), 2.0),
            (Alert, None, 1.0),
            // 固定 1×
            (Add, Some(1.75), 1.0),
            (Inspector, Some(0.25), 1.0),
            (Bg, Some(3.0), 1.0),
        ];
        for (kind, raw, want) in cases {
            assert_eq!(surface_scale(kind, raw), want, "{kind:?}/{raw:?}");
        }
    }
}
