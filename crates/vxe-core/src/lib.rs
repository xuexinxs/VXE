//! Pure VXE domain logic. This crate must not depend on gpui, windows or Tauri.
//!
//! 纯 Rust 业务层：电池协议/型号目录/回包解码、配置读写与设备归一化、
//! 托盘图标与任务栏电量图标栅格化、任务栏显示逻辑。Win32 读取在 `vxe-win`，
//! 界面层在 `vxe-ui` / `vxe-app`。

// config 的 `json!` 默认值需要更大的宏递归上限。
#![recursion_limit = "256"]

pub mod alert_queue;
pub mod battery;
pub mod config;
pub mod events;
pub mod library;
pub mod refresh_policy;
pub mod surface;
pub mod taskbar;
pub mod taskbar_icon;
pub mod theme_schedule;
pub mod tray_icon;
pub mod ui_logic;
pub mod update;

#[cfg(test)]
pub fn crate_name() -> &'static str {
    "vxe-core"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_is_stable() {
        assert_eq!(crate_name(), "vxe-core");
    }
}
