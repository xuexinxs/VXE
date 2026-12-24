//! 前端纯逻辑的 Rust 移植（GPUI 迁移 Step 2c）。
//!
//! 只做**展示层计算**：不改判定真值（低电量阈值、
//! 迟滞、提醒队列仍在 Rust 后端），不碰 Win32、gpui、serde。
//!
//! 语义约定（与 TS/JS 对齐）：
//! - 数值一律 `f64`（JS `Number`），`NaN` / `Infinity` 参与比较时按 JS 规则处理；
//! - `Math.round` 是「.5 向 +∞」（`js_round`），`round_half_even` 是 Python `round`
//!   的「.5 取偶」（统计平均值专用）；
//! - `clamp` 保留 JS `Math.max(min, Math.min(max, value))` 的 NaN 传染与
//!   `min > max` 时「最小值优先」的语义；
//! - 排序保持 TS 稳定排序结果（`reorder_subset` 按原槽位回填，隐藏项原地不动）。
//!
//! 本模块只依赖 `std`。Lead 集成时在 `vxe-core/src/lib.rs` 加 `pub mod ui_logic;`
//! 即可，无新增依赖。

pub mod bands;
pub mod card;
pub mod colors;
pub mod format;
pub mod geometry;
pub mod identity;
pub mod metrics;
pub mod order;
pub mod photo_layout;
pub mod stats;
pub mod subsets;
pub mod wallpaper_layout;

pub use bands::{
    BandColors, BatteryBand, DEFAULT_GOOD_LEVEL, DEFAULT_WARN_LEVEL, band_color, band_of,
    effective_band_colors, is_charging, is_charging_state, level_color, online, online_state,
};
pub use card::{
    CardChip, CardConfig, CardFields, CardTone, CardView, DeviceIcon, brand_of, card_chip,
    card_link, card_low, card_power, card_view, display_label, friendly_name, is_device_present,
    logitech_names, name_of, resolve_card_icon,
};
pub use colors::{COLOR_KEYS, ColorKey, color_hex};
pub use format::{date_line, date_line_ymd, js_round, percent, weekday_from_ymd};
pub use geometry::{clamp, finite_or, js_max, js_min};
pub use identity::{HardwareRefs, device_ident, is_same_device};
pub use metrics::{
    ALERT_HEIGHT, ALERT_WIDTH, POPUP_WIDTH, Size, SurfaceScaleKind, TOOLTIP_WIDTH, alert_size,
    minimal_tooltip_design_height, minimal_tooltip_height, popup_design_height,
    popup_design_height_for_count, surface_scale, tooltip_design_height, tooltip_height,
    tooltip_width,
};
pub use order::{Identified, reorder_subset};
pub use photo_layout::{
    CardImageBox, DEVICES_AVAILABLE_H, OVERVIEW_CARD_ASPECT, OVERVIEW_HEIGHT, OVERVIEW_WIDTH,
    OverviewFit, PHOTO_GAP, card_image_box, fixed_grid_fit, overview_fit, overview_fit_layout,
};
pub use stats::{
    BatteryState, DeviceStats, DeviceStatus, DisplayLevel, level_of, level_text, round_half_even,
    state_text, stats,
};
pub use subsets::{DeviceDisplay, filter_devices_by_display};
pub use wallpaper_layout::{WallpaperGeometry, wallpaper_geometry};
