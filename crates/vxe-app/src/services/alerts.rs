//! Low-battery notification state machine + alert queue (Step 7C).
//!
//! Alert evaluation built on the pure core policy:
//!
//! - [`evaluate`] runs the per-device [`LowNotifyState`] machine
//!   ([`vxe_core::refresh_policy::low_notify_action`]) over a refresh result:
//!   only `Ok` devices with a live level participate, charging devices stay
//!   quiet, the `threshold + 3` hysteresis re-arms, and the optional repeat
//!   interval re-sends the payload.
//! - [`payload_for`] builds the capsule payload from the device level with the
//!   core [`alert_color`] precedence (device colors → global `band_colors` →
//!   factory tier color).
//! - [`enqueue`] / [`next_alert`] / [`finish_alert`] wrap the core
//!   [`AlertQueue`] (3-item cap, same-device merge, serial display) and convert
//!   the JSON queue values back into [`AlertPayload`].
//! - [`AlertMode`] maps `alert_mode` to window / sound / tray blink behavior.
//!
//! The queue timeline itself lives in [`crate::state::AppState::poll_alert_tick`]
//! so the 50 ms event loop and unit tests share one code path.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use vxe_core::alert_queue::AlertQueue;
use vxe_core::battery::{BatteryState, DeviceStatus};
use vxe_core::config::Store;
use vxe_core::refresh_policy::{
    AlertPayload, LowNotifyAction, LowNotifyState, alert_color, sample_alert,
};
use vxe_core::tray_icon::IconStyle;

use crate::state::AppState;

/// Per-device low-battery state, keyed by device id (memory only, like the old
/// `AppState.low_notify` map).
pub type LowNotifyStates = HashMap<String, LowNotifyState>;

/// Alert-relevant settings snapshot for the pure state machine.
#[derive(Clone, Debug, PartialEq)]
pub struct AlertSettings {
    /// `notify_low`: the whole state machine is bypassed when off.
    pub notify_low: bool,
    /// `notify_level` (already clamped to 5..=50 by the store getter).
    pub threshold: i32,
    /// `notify_interval_minutes` as a duration; `0` never repeats.
    pub interval: Duration,
    /// `good_level` tier for [`alert_color`].
    pub good: i32,
    /// `warn_level` tier for [`alert_color`].
    pub warn: i32,
    /// Global `band_colors` map (device colors come from the status).
    pub band_colors: Map<String, Value>,
}

impl AlertSettings {
    /// Read the alert settings out of the loaded store.
    pub fn from_store(store: &Store) -> Self {
        let band_colors = store
            .get("band_colors")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        Self {
            notify_low: truthy(store.get("notify_low")),
            threshold: store.notify_level(),
            interval: Duration::from_secs(store.notify_interval_minutes().max(0) as u64 * 60),
            good: store.good_level(),
            warn: store.warn_level(),
            band_colors,
        }
    }
}

/// Reminder display policy (`alert_mode`): window, tray blink, or both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlertMode {
    /// `popup` (also the dirty-value fallback): capsule window only.
    #[default]
    Popup,
    /// `tray`: tray icon blink only, no window.
    Tray,
    /// `both`: capsule window plus tray blink.
    Both,
}

impl AlertMode {
    /// Parse the config value; unknown values fall back to `popup`.
    pub fn parse(raw: &str) -> Self {
        match raw {
            "tray" => AlertMode::Tray,
            "both" => AlertMode::Both,
            _ => AlertMode::Popup,
        }
    }

    /// Effective mode for a store: while the tray icon is hidden
    /// (`tray_taskbar_mode = taskbar`) tray blinking is unavailable, so every
    /// mode degrades to the popup capsule without rewriting `alert_mode`.
    pub fn from_store(store: &Store) -> Self {
        Self::parse(vxe_core::taskbar::effective_alert_mode(
            store.alert_mode(),
            store.tray_taskbar_mode(),
        ))
    }

    /// Whether the capsule window is part of this mode.
    pub fn shows_popup(self) -> bool {
        !matches!(self, AlertMode::Tray)
    }

    /// Whether the tray icon blinks in this mode.
    pub fn blinks_tray(self) -> bool {
        !matches!(self, AlertMode::Popup)
    }
}

/// One display-queue command produced by [`crate::state::AppState::poll_alert_tick`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlertTick {
    /// Show this payload: open/reuse the capsule and play the sound.
    Show(AlertPayload),
    ShowTest {
        payload: AlertPayload,
        sound: Option<String>,
    },
    /// The 5850 ms display window elapsed; hide the capsule.
    Hide,
    /// Start a tray blink (`alert_mode` tray / both).
    Blink { seconds: u32, style: IconStyle },
}

/// Set up the state map for a device the first time it reports an `Ok` level.
///
/// Old `refresh.rs:294-309`: only `Ok` devices with a live level are observed;
/// charging devices still run the machine so they can re-arm/quiet.
pub fn evaluate(
    settings: &AlertSettings,
    states: &mut LowNotifyStates,
    statuses: &[DeviceStatus],
    now: Instant,
) -> Vec<AlertPayload> {
    if !settings.notify_low {
        return Vec::new();
    }
    // Forget devices that are no longer configured so a re-added device
    // starts freshly armed.
    states.retain(|id, _| statuses.iter().any(|status| &status.id == id));
    let mut pending = Vec::new();
    for status in statuses {
        if status.state != BatteryState::Ok {
            continue;
        }
        let Some(level) = status.level else {
            continue;
        };
        let entry = states
            .entry(status.id.clone())
            .or_insert_with(LowNotifyState::fresh);
        match entry.observe(
            i32::from(level),
            status.charging,
            settings.threshold,
            settings.interval,
            now,
        ) {
            LowNotifyAction::Notify | LowNotifyAction::Repeat => {
                pending.push(payload_for(settings, status, level));
            }
            LowNotifyAction::Rearm | LowNotifyAction::Quiet => {}
        }
    }
    pending
}

/// Build the capsule payload for one low reading (old `alert_color` call site).
pub fn payload_for(settings: &AlertSettings, status: &DeviceStatus, level: u8) -> AlertPayload {
    AlertPayload::new(
        vxe_core::ui_logic::display_label(&status.label),
        level,
        Some(alert_color(
            level,
            settings.good,
            settings.warn,
            &status.colors,
            &settings.band_colors,
        )),
    )
    .with_device_id(status.id.clone())
}

/// Run the state machine against the current statuses.
///
/// The caller (usually [`AppState::process_alerts_after_refresh`]) owns the
/// queueing so tray-only mode can skip it entirely.
pub fn process_refresh(app: &mut AppState, statuses: &[DeviceStatus]) -> Vec<AlertPayload> {
    let settings = AlertSettings::from_store(&app.store);
    evaluate(&settings, &mut app.low_notify, statuses, Instant::now())
}

/// Queue one payload; same device replaces and moves to the back, cap stays 3.
///
/// Returns `true` when the queue had been idle (the caller may show it now).
pub fn enqueue(queue: &mut AlertQueue, payload: AlertPayload) -> bool {
    let key = if payload.device_id.is_empty() {
        format!("device:{}", payload.device)
    } else {
        format!("device:{}", payload.device_id)
    };
    queue.push(payload.to_value(), key)
}

pub fn enqueue_test(queue: &mut AlertQueue, sound: Option<String>) {
    let payload = AlertPayload::new("设备", 20, None);
    queue.push(
        serde_json::json!({"test_payload": payload.to_value(), "sound": sound}),
        "test",
    );
}

pub fn next_tick(queue: &mut AlertQueue) -> Option<(AlertPayload, AlertTick)> {
    queue.mark_showing();
    let value = queue.pop_next()?;
    if let Some(test) = value.get("test_payload") {
        let payload: AlertPayload = serde_json::from_value(test.clone()).ok()?;
        let sound = value
            .get("sound")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Some((payload.clone(), AlertTick::ShowTest { payload, sound }))
    } else {
        let payload: AlertPayload = serde_json::from_value(value).ok()?;
        Some((payload.clone(), AlertTick::Show(payload)))
    }
}

/// Take the next queued payload (forces the queue into the showing state).
#[cfg(test)]
fn next_alert(queue: &mut AlertQueue) -> Option<AlertPayload> {
    queue.mark_showing();
    let value = queue.pop_next()?;
    // The queue only ever stores our own serialized payloads; a parse failure
    // still clears the display slot through `pop_next`.
    serde_json::from_value(value).ok()
}

/// Finish the current display: clear `current`, then advance the queue.
#[cfg(test)]
fn finish_alert(
    queue: &mut AlertQueue,
    current: &mut Option<AlertPayload>,
) -> Option<AlertPayload> {
    *current = None;
    next_alert(queue)
}

/// Sample payload for the settings “preview” (`notify_level − 5`, first label).
pub fn preview_alert(statuses: &[DeviceStatus], notify_level: i32) -> AlertPayload {
    let first = statuses.iter().find_map(|status| {
        let label = status.label.trim();
        (!label.is_empty()).then_some(label)
    });
    sample_alert(first, notify_level)
}

/// Python-ish truthiness used by the old `notify_low` check.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Null) | None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vxe_core::alert_queue::{ALERT_QUEUE_CAP, AlertQueue};

    fn status(id: &str, label: &str, level: Option<u8>, charging: bool) -> DeviceStatus {
        DeviceStatus {
            id: id.to_owned(),
            label: label.to_owned(),
            vid: String::new(),
            pid: String::new(),
            state: BatteryState::Ok,
            level,
            charging,
            link: "2.4G".to_owned(),
            color: "blue".to_owned(),
            colors: Map::new(),
            profile: String::new(),
            icon: String::new(),
            last: level,
        channels: Vec::new(),
        }
    }

    fn base_settings(threshold: i32) -> AlertSettings {
        AlertSettings {
            notify_low: true,
            threshold,
            interval: Duration::ZERO,
            good: 80,
            warn: 20,
            band_colors: Map::new(),
        }
    }

    fn payload(device: &str, battery: u8) -> AlertPayload {
        AlertPayload::new(device, battery, None)
    }

    #[test]
    fn notify_quiet_and_rearm_cycle() {
        let mut states = LowNotifyStates::new();
        let settings = base_settings(20);
        let t0 = Instant::now();
        let low = [status("a", "鼠标", Some(20), false)];

        let first = evaluate(&settings, &mut states, &low, t0);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].device, "鼠标");
        assert_eq!(first[0].battery, 20);
        assert!(!states["a"].armed, "first notify disarms");

        // Same level, interval 0: quiet and the timer stays put.
        assert!(evaluate(&settings, &mut states, &low, t0 + Duration::from_secs(30)).is_empty());

        // 22 is above the threshold but below the +3 hysteresis: quiet, still armed off.
        let near = [status("a", "鼠标", Some(22), false)];
        assert!(evaluate(&settings, &mut states, &near, t0).is_empty());
        assert!(!states["a"].armed);

        // 23 re-arms and clears the repeat timer.
        let rearmed = [status("a", "鼠标", Some(23), false)];
        assert!(evaluate(&settings, &mut states, &rearmed, t0).is_empty());
        assert!(states["a"].armed);
        assert_eq!(states["a"].last_alert, None);

        // Dropping back to the threshold notifies again.
        assert_eq!(evaluate(&settings, &mut states, &low, t0).len(), 1);
    }

    #[test]
    fn charging_and_above_threshold_stay_quiet() {
        let mut states = LowNotifyStates::new();
        let settings = base_settings(20);
        let now = Instant::now();
        let charging = [status("a", "鼠标", Some(10), true)];
        assert!(evaluate(&settings, &mut states, &charging, now).is_empty());
        assert!(states["a"].armed, "charging never disarms");

        let above = [status("a", "鼠标", Some(21), false)];
        assert!(evaluate(&settings, &mut states, &above, now).is_empty());
        assert!(states["a"].armed);

        let hysteresis = [status("a", "鼠标", Some(22), false)];
        assert!(evaluate(&settings, &mut states, &hysteresis, now).is_empty());
        assert!(states["a"].armed);
    }

    #[test]
    fn notify_payload_uses_alert_color_precedence() {
        let mut settings = base_settings(20);
        settings.band_colors = json!({"low": "cyan"}).as_object().cloned().unwrap();

        // Device colors win over the global band map, and the level classifies.
        let mut device = status("a", "耳机", Some(10), false);
        device.colors = json!({"low": "amber"}).as_object().cloned().unwrap();
        let mut states = LowNotifyStates::new();
        let alerts = evaluate(&settings, &mut states, &[device], Instant::now());
        assert_eq!(alerts[0].color.as_deref(), Some("amber"));
        assert_eq!(alerts[0].battery, 10);

        // Without device colors the global band applies.
        let plain = status("b", "键盘", Some(15), false);
        let mut states = LowNotifyStates::new();
        let alerts = evaluate(&settings, &mut states, &[plain], Instant::now());
        assert_eq!(alerts[0].color.as_deref(), Some("cyan"));

        // Both maps empty → the factory low color.
        let bare = base_settings(20);
        let mut states = LowNotifyStates::new();
        let alerts = evaluate(
            &bare,
            &mut states,
            &[status("c", "手柄", Some(5), false)],
            Instant::now(),
        );
        assert_eq!(alerts[0].color.as_deref(), Some("red"));
    }

    #[test]
    fn repeat_interval_resends_after_elapsed() {
        let mut settings = base_settings(20);
        settings.interval = Duration::from_secs(600);
        let mut states = LowNotifyStates::new();
        let statuses = [status("a", "鼠标", Some(19), false)];
        let t0 = Instant::now();

        assert_eq!(evaluate(&settings, &mut states, &statuses, t0).len(), 1);
        assert!(
            evaluate(
                &settings,
                &mut states,
                &statuses,
                t0 + Duration::from_secs(599)
            )
            .is_empty()
        );
        assert_eq!(
            evaluate(
                &settings,
                &mut states,
                &statuses,
                t0 + Duration::from_secs(600)
            )
            .len(),
            1
        );
        assert_eq!(states["a"].last_alert, Some(t0 + Duration::from_secs(600)));
    }

    #[test]
    fn zero_interval_never_repeats() {
        let mut states = LowNotifyStates::new();
        let settings = base_settings(20);
        let statuses = [status("a", "鼠标", Some(20), false)];
        let t0 = Instant::now();
        assert_eq!(evaluate(&settings, &mut states, &statuses, t0).len(), 1);
        assert!(
            evaluate(
                &settings,
                &mut states,
                &statuses,
                t0 + Duration::from_secs(9999)
            )
            .is_empty()
        );
        assert!(
            evaluate(
                &settings,
                &mut states,
                &statuses,
                t0 + Duration::from_secs(9999)
            )
            .is_empty()
        );
    }

    #[test]
    fn no_duplicate_alerts_across_refreshes() {
        let mut states = LowNotifyStates::new();
        let settings = base_settings(20);
        let statuses = [
            status("a", "鼠标", Some(20), false),
            status("b", "键盘", Some(11), false),
        ];
        let t0 = Instant::now();
        assert_eq!(evaluate(&settings, &mut states, &statuses, t0).len(), 2);
        for step in 0..5 {
            assert!(
                evaluate(
                    &settings,
                    &mut states,
                    &statuses,
                    t0 + Duration::from_secs(step * 50)
                )
                .is_empty(),
                "refresh {step} must not re-notify"
            );
        }
    }

    #[test]
    fn non_ok_and_missing_level_are_ignored() {
        let mut states = LowNotifyStates::new();
        let settings = base_settings(20);
        let mut asleep = status("a", "鼠标", Some(10), false);
        asleep.state = BatteryState::Sleep;
        let mut absent = status("b", "耳机", Some(5), false);
        absent.state = BatteryState::Absent;
        let mut error = status("c", "手柄", Some(3), false);
        error.state = BatteryState::Error;
        let no_level = status("d", "键盘", None, false);

        assert!(
            evaluate(
                &settings,
                &mut states,
                &[asleep, absent, error, no_level],
                Instant::now()
            )
            .is_empty()
        );
        assert!(states.is_empty(), "skipped statuses create no entries");
    }

    #[test]
    fn notify_low_disabled_bypasses_the_machine() {
        let mut settings = base_settings(20);
        settings.notify_low = false;
        let mut states = LowNotifyStates::new();
        let statuses = [status("a", "鼠标", Some(10), false)];
        assert!(evaluate(&settings, &mut states, &statuses, Instant::now()).is_empty());
        assert!(states.is_empty());
    }

    #[test]
    fn queue_cap_and_same_device_merge() {
        let mut queue = AlertQueue::new();
        assert!(enqueue(&mut queue, payload("a", 10)));
        // Display a, then fill the waiting queue.
        assert_eq!(next_alert(&mut queue), Some(payload("a", 10)));
        assert!(!enqueue(&mut queue, payload("b", 11)));
        assert!(!enqueue(&mut queue, payload("c", 12)));
        assert!(!enqueue(&mut queue, payload("d", 13)));
        assert_eq!(queue.len(), ALERT_QUEUE_CAP);
        // A fourth waiting device drops the oldest (b).
        assert!(!enqueue(&mut queue, payload("e", 14)));
        assert_eq!(queue.len(), ALERT_QUEUE_CAP);
        // Same device replaces its old item and moves to the back.
        assert!(!enqueue(&mut queue, payload("d", 130)));
        assert_eq!(queue.len(), ALERT_QUEUE_CAP);

        assert_eq!(next_alert(&mut queue), Some(payload("c", 12)));
        assert_eq!(next_alert(&mut queue), Some(payload("e", 14)));
        assert_eq!(next_alert(&mut queue), Some(payload("d", 130)));
        assert_eq!(next_alert(&mut queue), None);
    }

    #[test]
    fn next_and_finish_alert_roundtrip() {
        let mut queue = AlertQueue::new();

        assert!(enqueue(&mut queue, payload("first", 9)));
        let mut current = next_alert(&mut queue);
        assert_eq!(current, Some(payload("first", 9)));
        assert!(current.is_some());

        assert!(!enqueue(&mut queue, payload("second", 8)));
        let next = finish_alert(&mut queue, &mut current);
        assert_eq!(current, None, "finish clears the displayed payload");
        assert_eq!(next, Some(payload("second", 8)));
        current = next;
        // Showing state: another alert queues behind instead of taking the slot.
        assert!(!enqueue(&mut queue, payload("third", 7)));
        assert_eq!(finish_alert(&mut queue, &mut current), Some(payload("third", 7)));
        current = Some(payload("third", 7));

        assert_eq!(finish_alert(&mut queue, &mut current), None);
        assert_eq!(current, None, "empty queue releases the display slot");
        assert!(enqueue(&mut queue, payload("fourth", 6)));
    }

    #[test]
    fn alert_mode_mapping() {
        assert_eq!(AlertMode::default(), AlertMode::Popup);
        assert_eq!(AlertMode::parse("popup"), AlertMode::Popup);
        assert_eq!(AlertMode::parse("tray"), AlertMode::Tray);
        assert_eq!(AlertMode::parse("both"), AlertMode::Both);
        assert_eq!(AlertMode::parse("weird"), AlertMode::Popup);

        assert!(AlertMode::Popup.shows_popup());
        assert!(!AlertMode::Popup.blinks_tray());
        assert!(!AlertMode::Tray.shows_popup());
        assert!(AlertMode::Tray.blinks_tray());
        assert!(AlertMode::Both.shows_popup());
        assert!(AlertMode::Both.blinks_tray());

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        for (index, (alert, taskbar, want)) in [
            ("popup", "taskbar", AlertMode::Popup),
            ("tray", "taskbar", AlertMode::Popup),
            ("both", "taskbar", AlertMode::Popup),
            ("tray", "tray", AlertMode::Tray),
            ("both", "both", AlertMode::Both),
            ("both", "tray", AlertMode::Both),
            ("weird", "both", AlertMode::Popup),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = std::env::temp_dir().join(format!("vxe-alert-effective-{stamp}-{index}"));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("config.json");
            std::fs::write(
                &path,
                json!({"alert_mode": alert, "tray_taskbar_mode": taskbar}).to_string(),
            )
            .unwrap();
            let store = Store::load_at(&path);
            assert_eq!(
                AlertMode::from_store(&store),
                want,
                "alert={alert} mode={taskbar}"
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn same_label_devices_keep_separate_queue_entries() {
        let settings = base_settings(20);
        let mut states = LowNotifyStates::new();
        let t0 = Instant::now();
        let statuses = [
            status("a", "同款鼠标", Some(10), false),
            status("b", "同款鼠标", Some(12), false),
        ];
        let pending = evaluate(&settings, &mut states, &statuses, t0);
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].device_id, "a");
        assert_eq!(pending[1].device_id, "b");

        let mut queue = AlertQueue::new();
        assert!(enqueue(&mut queue, pending[0].clone()));
        assert!(!enqueue(&mut queue, pending[1].clone()));
        assert_eq!(queue.len(), 2, "same display name must not replace the other");
    }

    #[test]
    fn evaluate_prunes_state_for_removed_devices() {
        let settings = base_settings(20);
        let mut states = LowNotifyStates::new();
        let t0 = Instant::now();
        let _ = evaluate(&settings, &mut states, &[status("a", "鼠标", Some(50), false)], t0);
        let _ = evaluate(&settings, &mut states, &[status("b", "键盘", Some(50), false)], t0);
        assert!(!states.contains_key("a"), "removed device state is dropped");
        assert!(states.contains_key("b"));
    }

    #[test]
    fn preview_alert_uses_threshold_minus_five() {
        assert_eq!(
            preview_alert(&[], 20),
            AlertPayload::new("示例设备", 15, None)
        );
        let statuses = [
            status("a", "  ", Some(80), false),
            status("b", "耳机", Some(80), false),
        ];
        assert_eq!(
            preview_alert(&statuses, 50),
            AlertPayload::new("耳机", 45, None)
        );
        assert_eq!(preview_alert(&[], 5).battery, 5);
    }

    #[test]
    fn settings_snapshot_reads_store_getters() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vxe-alert-settings-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "notify_low": false,
                "notify_level": 95,
                "notify_interval_minutes": 10,
                "good_level": 70,
                "warn_level": 25,
                "band_colors": {"low": "amber"}
            }))
            .unwrap(),
        )
        .unwrap();
        let store = Store::load_at(&path);
        let settings = AlertSettings::from_store(&store);
        assert!(!settings.notify_low);
        assert_eq!(settings.threshold, 50, "notify_level clamps to 50");
        assert_eq!(settings.interval, Duration::from_secs(600));
        assert_eq!(settings.warn, 25);
        assert!(settings.good >= settings.warn + 5);
        assert_eq!(settings.band_colors["low"], "amber");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
