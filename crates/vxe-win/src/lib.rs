//! Win32 platform layer: battery reads, device discovery, autostart and sounds.
//!
//! No gpui dependency. Everything here is plain Win32 (via the `windows` crate and
//! `winreg`); the old Tauri app re-exports these modules through thin shells so
//! `crate::battery::hid::*`, `crate::discover::*` … keep working.
//!
//! Layout:
//! * [`hid`] / [`bt`] / [`xinput`] / [`passive`] — the hardware readers. Protocols,
//!   models and pure battery types live in `vxe_core::battery`.
//! * [`discover`] — scan / probe / detect over the readers.
//! * [`winutil`] — monitor + work-area maths for popup anchoring.
//! * [`autostart`] — HKCU `Run` value (with the legacy value cleanup).
//! * [`sound`] — embedded / external notification sounds.

pub mod autostart;
pub mod bleadv;
pub mod bt;
pub mod diag;
pub mod discover;
pub mod gatt;
pub mod ghub;
pub mod hid;
pub mod hidbatt;
mod hidden_window;
pub mod hidpp;
pub mod hotkey;
pub mod hwnd;
pub mod passive;
mod poller;
pub mod rfcomm;
pub mod rfcomm_brands;
pub mod rfcomm_sdp;
pub mod rfcomm_socket;
pub mod rog;
pub mod serial;
pub mod single_instance;
pub mod sound;
pub mod stdhid;
pub mod taskbar;
pub mod tray;
pub mod update_http;
mod util;
pub mod wgi;
pub mod window_icon;
pub mod winutil;
pub mod xinput;

/// 设备库的具名通用通道型号总表：各通道模块各自导出，这里统一聚合。
///
/// 新增具名通用型号只在对应通道模块改数据；界面层不复制清单。
pub fn named_library_models() -> Vec<vxe_core::library::NamedChannelModel> {
    let mut models = Vec::new();
    models.extend(hidpp::named_models());
    models.extend(rfcomm::named_models());
    models.extend(bleadv::named_models());
    models.extend(serial::named_models());
    models.extend(hidbatt::named_models());
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_library_models_aggregate_every_channel() {
        let models = named_library_models();
        // 33 HID++（5 曲线耳机 + 28 常见键鼠型号）+ 13 Galaxy Buds + 1 AirPods Max + 11 USB 串口 + 1 HID 电池 = 59.
        assert_eq!(models.len(), 59);
        let count = |protocol: &str| {
            models
                .iter()
                .filter(|model| model.protocol == protocol)
                .count()
        };
        assert_eq!(count(hidpp::PROFILE_ID), 33);
        assert_eq!(count(rfcomm::PROFILE_ID), rfcomm::ALL_MODELS.len());
        assert_eq!(count(rfcomm::PROFILE_ID), 13);
        assert_eq!(count(bleadv::PROFILE_ID), 1);
        assert_eq!(count(serial::PROFILE_ID), serial::KNOWN.len());
        assert_eq!(count(serial::PROFILE_ID), 11);
        assert_eq!(count(hidbatt::PROFILE_ID), hidbatt::KNOWN.len());
        assert_eq!(count(hidbatt::PROFILE_ID), 1);
        // Every label is unique and every entry carries a vendor + category.
        let mut labels = std::collections::HashSet::new();
        for model in &models {
            assert!(labels.insert(model.label.clone()), "{}", model.label);
            assert!(!model.vendor.is_empty());
            assert!(matches!(
                model.kind,
                vxe_core::library::DeviceKind::Headset
                    | vxe_core::library::DeviceKind::Mouse
                    | vxe_core::library::DeviceKind::Keyboard
            ));
        }
        let g502x = models
            .iter()
            .find(|model| model.label == "罗技 Logitech G502 X PLUS 无线鼠标")
            .expect("G502 X PLUS row");
        assert_eq!(g502x.protocol, hidpp::PROFILE_ID);
        assert!(g502x.ids.is_empty());
        assert!(g502x.keywords.contains("G502X Plus"));
        let g913 = models
            .iter()
            .find(|model| model.label == "罗技 Logitech G913 TKL 无线机械键盘")
            .expect("G913 TKL row");
        assert_eq!(g913.kind, vxe_core::library::DeviceKind::Keyboard);
        let g305 = models
            .iter()
            .find(|model| model.label == "罗技 Logitech G304 / G305 无线鼠标")
            .expect("G305 row");
        assert!(g305.keywords.contains("G305"));
        assert_eq!(
            models
                .iter()
                .filter(|model| model.protocol == hidpp::PROFILE_ID
                    && model.kind != vxe_core::library::DeviceKind::Headset)
                .count(),
            28
        );
        // HID++ groups share one curve name; PIDs are merged per group.
        let g733 = models
            .iter()
            .find(|model| model.label.contains("G733"))
            .expect("G733");
        assert_eq!(g733.ids.len(), 3);
        assert_eq!(g733.ids[0], "046D:0AFE");
        let g433 = models
            .iter()
            .find(|model| model.label.contains("G633"))
            .expect("G633 / G933");
        assert_eq!(g433.ids.len(), 4);
        // AirPods Max keywords are derived from the exported model constants.
        let airpods = models
            .iter()
            .find(|model| model.protocol == bleadv::PROFILE_ID)
            .expect("AirPods Max");
        for code in bleadv::AIRPODS_MAX_MODELS {
            assert!(airpods.keywords.contains(&format!("{code:04X}")));
        }
        // 串口 / HID 电池 ids use uppercase VID:PID.
        let qcy = models
            .iter()
            .find(|model| model.protocol == hidbatt::PROFILE_ID)
            .expect("QCY");
        assert_eq!(qcy.ids, vec!["3654:4A55".to_owned()]);
        assert_eq!(qcy.label, "QCY H3 Pro 耳机（HID 电池）");
    }
}
