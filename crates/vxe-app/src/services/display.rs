//! 显示器相关的启动默认值。
//!
//! 主窗口的尺寸公式以 1× 为 832×576；这个尺寸在 2K/4K 或 150% 缩放的
//! 屏幕上会显得很小。首次启动（或恢复默认设置后）按主屏可用工作区自动
//! 选一个合适的 `ui_scale`，用户一旦在设置里手动改过缩放，`ui_scale_auto`
//! 就关闭，后续不再覆盖用户选择。

use serde_json::{Value, json};
use vxe_core::config::Store;

/// 自动缩放目标：主窗口占工作区宽度的 72%、高度的 78%。
const TARGET_WORK_WIDTH: f64 = 0.72;
const TARGET_WORK_HEIGHT: f64 = 0.78;

/// 纯计算：给定物理工作区尺寸，返回建议的主窗口 `ui_scale`。
///
/// 主窗口 1× 的物理基准是 `main_outer_size(1.0)`（当前为 832×576）。
pub fn auto_ui_scale_for(work_width: f64, work_height: f64) -> f64 {
    let (base_width, base_height) = vxe_ui::metrics::main_outer_size(1.0);
    let base_width = f64::from(base_width);
    let base_height = f64::from(base_height);
    if base_width <= 0.0 || base_height <= 0.0 {
        return 1.0;
    }
    let by_width = work_width * TARGET_WORK_WIDTH / base_width;
    let by_height = work_height * TARGET_WORK_HEIGHT / base_height;
    let raw = by_width.min(by_height);
    // 以 0.05 为步长，范围与设置页滑块一致；内容比例固定，1.5× 已足以
    // 让窗口在高分屏上舒展，同时避免图标和留白被放得过大。
    let snapped = (raw.clamp(1.0, 1.5) * 20.0).round() / 20.0;
    snapped.clamp(1.0, 1.5)
}

/// 读取主屏工作区并写入自动 `ui_scale`；`ui_scale_auto` 为 false 时不动。
pub fn apply_auto_ui_scale(store: &mut Store) {
    if !store
        .get("ui_scale_auto")
        .and_then(Value::as_bool)
        .unwrap_or(true)
    {
        return;
    }
    let (screen_width, screen_height) = vxe_win::winutil::primary_screen_size();
    let work = vxe_win::winutil::work_area_for_point(screen_width / 2, screen_height / 2)
        .map(|rect| (f64::from(rect.width()), f64::from(rect.bottom - rect.top)))
        .unwrap_or((f64::from(screen_width), f64::from(screen_height)));
    let scale = auto_ui_scale_for(work.0, work.1);
    if (store.ui_scale() - scale).abs() > 0.0001
        && let Err(error) = store.set("ui_scale", json!(scale))
    {
        eprintln!("[display] persist auto ui_scale failed: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::auto_ui_scale_for;

    #[test]
    fn common_screens_get_a_readable_scale() {
        // 2560×1600 @150%（工作区约 2560×1520）：封顶 1.5×，窗口约 1248×864。
        assert_eq!(auto_ui_scale_for(2560.0, 1520.0), 1.5);
        // 1920×1080：约 1.4×，窗口约 1165×806。
        assert_eq!(auto_ui_scale_for(1920.0, 1040.0), 1.4);
        // 1366×768：保持 1×，避免超出工作区。
        assert_eq!(auto_ui_scale_for(1366.0, 728.0), 1.0);
        // 超宽屏按高度收，不会把窗口拉出屏幕。
        assert_eq!(auto_ui_scale_for(3440.0, 1440.0), 1.5);
        // 4K 仍受 1.5× 上限约束。
        assert_eq!(auto_ui_scale_for(3840.0, 2080.0), 1.5);
    }
}
