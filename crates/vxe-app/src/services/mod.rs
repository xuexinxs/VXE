//! Background services.
//!
//! Step 5 shipped the refresh stub; Step 7A adds the real device readers
//! ([`refresh::read_devices`] over `vxe_win` HID,
//! Bluetooth, XInput and passive listeners) and the tray snapshot helper.
//! Step 7C adds the low-battery alert state machine and queue
//! ([`alerts::evaluate`] / [`alerts::enqueue`]); the worker thread + channel and
//! the 5850 ms display timeline live in [`crate::state::AppState`].

pub mod alerts;
pub mod diagnose;
pub mod images;
pub mod refresh;
pub mod theme_reveal;
pub mod update;
pub mod vertical_text;
pub mod window_motion;
