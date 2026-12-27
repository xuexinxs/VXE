//! Real device refresh (Step 7A).
//!
//! Device refresh over the hardware readers in [`vxe_win`]:
//!
//! - [`read_devices`] is the app entry point: raw `config.json` device values in,
//!   [`DeviceStatus`] vector + human-readable profile errors out. It loads the
//!   protocol table once, syncs the passive listener hub, enumerates Bluetooth
//!   audio once and then reads every device on its own scoped thread.
//! - [`pseudo_statuses`] stays as the initial Step 5 snapshot (config devices +
//!   cached `last_levels`) until the first real refresh completes.
//!
//! Refresh runs on a worker thread owned by
//! [`crate::state::AppState::begin_refresh`]; this module never touches GPUI.
//! A panic anywhere in the Win32 readers is caught and reported per device as
//! [`BatteryState::Error`], so a runaway profile cannot abort the app.
//!
//! `passive::Hub` is `Sync` (its listeners live behind `Mutex`/`Arc`), so the
//! scoped worker threads share one `&Hub`; no reader is skipped. If a future
//! platform reader stops being `Sync`, the caller passes `None` and HID /
//! Bluetooth / XInput still refresh.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use vxe_core::battery::profiles::{self, Profile};
use vxe_core::battery::{
    BatteryState, ChannelLevel, DeviceSpec, DeviceStatus, ReadResult, is_audio,
};
use vxe_core::config::{self, Store, band_colors_from_value};
use vxe_core::refresh_policy::{TrayLevelSource, average_level, display_level};
use vxe_core::tray_icon::{
    DeviceGlyph, IconStyle, MAX_DEVICE_ICONS, Tier, quantize, render_device_icon, render_neutral,
    render_style,
};
use vxe_core::ui_logic::{BandColors, band_color, band_of};
use vxe_win::tray::TrayIconPayload;
use vxe_win::{
    bleadv, bt, gatt, hid, hidbatt, hidpp, passive, rfcomm, serial, stdhid, wgi, xinput,
};

/// 非 profile 通道的一次性枚举结果。
///
/// 蓝牙 / 手柄 / 串口 / HID 电池都是「一次枚举覆盖全部设备」，
/// 逐台重连既慢又费电，所以在 `collect` 里各扫一次、按身份建表，`read_one` 只查表。
#[derive(Default)]
struct ChannelLevels {
    /// 蓝牙音频：归一化 MAC → 电量。
    audio: HashMap<String, u8>,
    /// Windows.Gaming.Input：槽位 → (电量, 充电)。
    wgi: HashMap<u32, (u8, bool)>,
    /// USB 串口 / HID 电池：设备接口路径 → (电量, 充电)。
    serial: HashMap<String, (u8, bool)>,
    hidbatt: HashMap<String, (u8, bool)>,
    /// 标准 HID 电池字段：设备接口路径 → (电量, 充电)。
    stdhid: HashMap<String, (u8, bool)>,
    /// 罗技 HID++：路径#槽位 → 运行时读数与身份。
    hidpp: HashMap<String, hidpp::HidppDevice>,
    /// GATT 电池服务：MAC → 电量。
    gatt: HashMap<String, u8>,
    /// BLE 广播 TWS：MAC → 三路读数。
    tws: HashMap<String, bleadv::TwsReading>,
    /// RFCOMM / SPP：MAC → 主电量及左右耳/盒读数。
    rfcomm: HashMap<String, (u8, Vec<ChannelLevel>)>,
}

impl ChannelLevels {
    /// 没有任何设备用到某条通道时跳过它的枚举——串口/HID 电池的枚举都要开句柄，
    /// 白跑一遍纯属浪费。
    fn scan(devices: &[DeviceSpec]) -> Self {
        let wants = |id: &str| {
            devices
                .iter()
                .any(|dev| dev.profile.eq_ignore_ascii_case(id))
        };
        let audio = if devices.iter().any(is_audio) {
            bt::read_all()
                .into_iter()
                .map(|device| (bt::normalize_addr(&device.addr), device.level))
                .collect()
        } else {
            HashMap::new()
        };
        let wgi = if wants(wgi::PROFILE_ID) {
            wgi::read_all()
                .into_iter()
                .map(|device| (device.index, (device.level, device.charging)))
                .collect()
        } else {
            HashMap::new()
        };
        let by_addr = |read: Vec<(String, u8, bool)>| -> HashMap<String, (u8, bool)> {
            read.into_iter()
                .map(|(addr, level, charging)| (addr, (level, charging)))
                .collect()
        };
        let serial = if wants(serial::PROFILE_ID) {
            by_addr(
                serial::read_all()
                    .into_iter()
                    .map(|d| (d.addr, d.level, d.charging))
                    .collect(),
            )
        } else {
            HashMap::new()
        };
        let hidbatt = if wants(hidbatt::PROFILE_ID) {
            by_addr(
                hidbatt::read_all()
                    .into_iter()
                    .map(|d| (d.addr, d.level, d.charging))
                    .collect(),
            )
        } else {
            HashMap::new()
        };
        let stdhid = if wants(stdhid::PROFILE_ID) {
            by_addr(
                stdhid::read_all()
                    .into_iter()
                    .map(|d| (d.addr, d.level, false))
                    .collect(),
            )
        } else {
            HashMap::new()
        };
        let hidpp = if wants(hidpp::PROFILE_ID) {
            hidpp::read_all()
                .into_iter()
                .map(|device| (device.addr.clone(), device))
                .collect()
        } else {
            HashMap::new()
        };
        // 后台常驻组件：GATT 15 秒轮询、BLE 广播事件驱动、RFCOMM 60 秒轮询，
        // 都不该放进刷新路径里现读；没有对应设备时停止轮询线程，添加页扫描时再拉起。
        let gatt = if wants(gatt::PROFILE_ID) {
            gatt::start();
            gatt::read_all()
                .into_iter()
                .map(|device| (device.addr, device.level))
                .collect()
        } else {
            gatt::stop();
            HashMap::new()
        };
        let tws = if wants(bleadv::PROFILE_ID) {
            bleadv::start();
            bleadv::read_all()
                .into_iter()
                .map(|(addr, _name, reading)| (addr, reading))
                .collect()
        } else {
            bleadv::stop();
            HashMap::new()
        };
        let rfcomm = if wants(rfcomm::PROFILE_ID) {
            rfcomm::start();
            rfcomm::read_all()
                .into_iter()
                .map(|device| (device.addr, (device.level, device.channels)))
                .collect()
        } else {
            rfcomm::stop();
            HashMap::new()
        };
        Self {
            audio,
            wgi,
            serial,
            hidbatt,
            stdhid,
            hidpp,
            gatt,
            tws,
            rfcomm,
        }
    }
}

/// 罗技 HID++ 的最终读数：同一台设备的有线直连与接收器槽位按 0x0003 unit ID
/// 合并；充电优先，其次有线，连接方式随选中的读数来源切换。
#[derive(Debug, Clone, PartialEq, Eq)]
struct HidppReading {
    level: Option<u8>,
    charging: bool,
    link: &'static str,
    /// 运行时真名（固件自报/具名曲线）；默认「罗技设备 N」视为无。
    name: Option<String>,
    blocked: Option<hidpp::BlockedReason>,
}

/// 添加设备与旧配置生成的默认 HID++ 名称形态「罗技设备 N」。
fn is_default_hidpp_label(label: &str) -> bool {
    let Some(rest) = label.trim().strip_prefix("罗技设备 ") else {
        return false;
    };
    !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit())
}

impl ChannelLevels {
    fn hidpp_reading(&self, dev: &DeviceSpec) -> Option<HidppReading> {
        let runtime_name = |label: &str| {
            let trimmed = label.trim();
            (!trimmed.is_empty() && !is_default_hidpp_label(trimmed)).then(|| trimmed.to_owned())
        };
        let own = self.hidpp.get(&dev.instance)?;
        let mut chosen = own;
        let mut name = runtime_name(&own.label);
        if let Some(unit) = own.unit {
            for candidate in self.hidpp.values() {
                if candidate.unit != Some(unit) {
                    continue;
                }
                let candidate_rank = (
                    candidate.blocked.is_none(),
                    candidate.charging,
                    candidate.wired,
                );
                let chosen_rank = (chosen.blocked.is_none(), chosen.charging, chosen.wired);
                if candidate_rank > chosen_rank {
                    chosen = candidate;
                }
                if name.is_none() {
                    name = runtime_name(&candidate.label);
                }
            }
        }
        if let Some(blocked) = chosen.blocked {
            return Some(HidppReading {
                level: None,
                charging: false,
                link: if chosen.wired { "有线" } else { "2.4G" },
                name,
                blocked: Some(blocked),
            });
        }
        Some(HidppReading {
            level: chosen.level,
            charging: chosen.charging,
            link: if chosen.wired { "有线" } else { "2.4G" },
            name,
            blocked: None,
        })
    }
}

/// Protocol dirs: `{program_dir}/device_profiles`.
pub fn profile_dirs() -> Vec<PathBuf> {
    vec![config::program_dir().join("device_profiles")]
}

/// Read the configured devices (raw `config.json` values).
///
/// Returns the status vector plus one string per rejected profile file. The
/// profile error log is written next to `config.json`; devices with a missing or
/// broken profile report [`BatteryState::Error`] instead of failing the batch.
pub fn read_devices(
    devices: &[Value],
    passive: Option<&passive::Hub>,
) -> (Vec<DeviceStatus>, Vec<String>) {
    let specs: Vec<DeviceSpec> = devices.iter().map(DeviceSpec::from_json).collect();
    read_all_with_errors(&specs, &profile_dirs(), Some(config::app_dir()), passive)
}

/// Read every device and never unwind: a panic in the readers or the scoped
/// thread pool degrades to per-device [`BatteryState::Error`].
fn read_all_with_errors(
    devices: &[DeviceSpec],
    profile_dirs: &[PathBuf],
    error_log_dir: Option<&Path>,
    passive: Option<&passive::Hub>,
) -> (Vec<DeviceStatus>, Vec<String>) {
    match catch_unwind(AssertUnwindSafe(|| {
        collect(devices, profile_dirs, error_log_dir, passive)
    })) {
        Ok(result) => result,
        Err(_) => (
            devices
                .iter()
                .map(|dev| status_of(dev, ReadResult::default(), dev.profile.clone(), None))
                .collect(),
            vec!["device refresh panicked".to_string()],
        ),
    }
}

fn collect(
    devices: &[DeviceSpec],
    profile_dirs: &[PathBuf],
    error_log_dir: Option<&Path>,
    passive: Option<&passive::Hub>,
) -> (Vec<DeviceStatus>, Vec<String>) {
    let (table, errors) = profiles::load(profile_dirs);
    if let Some(dir) = error_log_dir {
        profiles::log_errors(dir, &errors);
    }
    let error_texts: Vec<String> = errors
        .iter()
        .map(|error| format!("{}: {}", error.file, error.error))
        .collect();
    if let Some(hub) = passive {
        hub.sync(devices, &table);
    }
    // 蓝牙/手柄/串口/HID 电池各枚举一次即可覆盖全部设备；旧实现每台都重新枚举一遍。
    let channels = ChannelLevels::scan(devices);
    // HID/蓝牙/手柄逐台读取互不依赖，并行后刷新耗时从「累加」降到「最慢一台」。
    let infos: Vec<ReadResult> = std::thread::scope(|scope| {
        let handles: Vec<_> = devices
            .iter()
            .map(|dev| {
                let table = &table;
                let channels = &channels;
                scope.spawn(move || read_one(dev, table, channels, passive))
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    let mut statuses: Vec<DeviceStatus> = devices
        .iter()
        .zip(infos)
        .map(|(dev, info)| {
            let profile = if dev.profile.is_empty() {
                profiles::for_device(dev, &table)
                    .map(|profile| profile.id.clone())
                    .unwrap_or_default()
            } else {
                dev.profile.clone()
            };
            let hidpp = profile
                .eq_ignore_ascii_case(hidpp::PROFILE_ID)
                .then(|| channels.hidpp_reading(dev))
                .flatten();
            status_of(dev, info, profile, hidpp)
        })
        .collect();
    // TWS 三路明细：主 level 已按聚合值给出，这里只补明细给详情面板。
    for (dev, status) in devices.iter().zip(statuses.iter_mut()) {
        if dev.profile.eq_ignore_ascii_case(bleadv::PROFILE_ID) {
            let Some(reading) = channels.tws.get(&bt::normalize_addr(&dev.bt_addr)) else {
                continue;
            };
            status.channels = tws_channels(reading);
        } else if dev.profile.eq_ignore_ascii_case(rfcomm::PROFILE_ID)
            && let Some((_, readings)) = channels.rfcomm.get(&bt::normalize_addr(&dev.bt_addr))
        {
            status.channels = readings.clone();
        }
    }
    (statuses, error_texts)
}

fn status_of(
    dev: &DeviceSpec,
    info: ReadResult,
    profile: String,
    hidpp: Option<HidppReading>,
) -> DeviceStatus {
    // XInput 没有接收器 HID 身份，由配置的有线/接收器/蓝牙字段判断当前连接方式；
    // 在线检测同时避免接收器空插时误判为有线。
    let xinput_link = profile
        .eq_ignore_ascii_case(xinput::PROFILE_ID)
        .then(|| xinput::connection_link(dev));
    let wired = xinput_link.map_or_else(|| hid::wired_connected(dev), |link| link == "有线");
    let detected_link = if wired {
        "有线".to_owned()
    } else if let Some(link) = xinput_link {
        link.to_owned()
    } else {
        dev.link.clone()
    };
    let link = hidpp
        .as_ref()
        .map(|reading| reading.link.to_owned())
        .unwrap_or(detected_link);
    let mut label = dev.label.clone();
    if let Some(reading) = &hidpp
        && is_default_hidpp_label(&label)
        && let Some(name) = &reading.name
    {
        label = name.clone();
    }
    // 有线接入时即使原本的无线通道休眠/离线，也说明设备正在被使用。
    let state = if wired && info.state == BatteryState::Absent {
        BatteryState::Ok
    } else {
        info.state
    };
    DeviceStatus {
        id: dev.id.clone(),
        label,
        vid: dev.vid.clone(),
        pid: dev.pid.clone(),
        state,
        level: info.level,
        // 有线已插上时即使无线接收器休眠/静默，也视为正在充电。
        charging: info.charging || wired,
        link,
        color: dev.color.clone(),
        colors: dev.colors.clone(),
        profile,
        icon: dev.icon.clone(),
        last: None,
        channels: Vec::new(),
    }
}

/// TWS 三路读数 → 详情面板用的明细列表；读不到的那一路不出现。
fn tws_channels(reading: &bleadv::TwsReading) -> Vec<ChannelLevel> {
    let mut out = Vec::with_capacity(3);
    for (label, level, charging) in [
        (
            if reading.single_battery {
                "耳机"
            } else {
                "左耳"
            },
            reading.left,
            reading.left_charging,
        ),
        ("右耳", reading.right, reading.right_charging),
        ("充电盒", reading.case, reading.case_charging),
    ] {
        if let Some(level) = level {
            out.push(ChannelLevel {
                label: label.to_string(),
                level,
                charging,
            });
        }
    }
    out
}

/// 查表命中 → `Ok`，没命中 → `Absent`（设备不在场，不是读取失败）。
fn from_lookup(found: Option<(u8, bool)>) -> ReadResult {
    match found {
        Some((level, charging)) => ReadResult {
            state: BatteryState::Ok,
            level: Some(level),
            charging,
        },
        None => ReadResult {
            state: BatteryState::Absent,
            level: None,
            charging: false,
        },
    }
}

// Same shape as the old reader: audio map first, then XInput by slot, then the
// protocol table; passive transports read the listener cache.
fn read_one(
    dev: &DeviceSpec,
    table: &HashMap<String, Profile>,
    channels: &ChannelLevels,
    passive: Option<&passive::Hub>,
) -> ReadResult {
    if is_audio(dev) {
        return from_lookup(
            channels
                .audio
                .get(&bt::normalize_addr(&dev.bt_addr))
                .copied()
                .map(|level| (level, false)),
        );
    }
    if dev.profile.eq_ignore_ascii_case(xinput::PROFILE_ID) {
        let index = dev.pid.parse::<u32>().unwrap_or(u32::MAX);
        return from_lookup(xinput::read_level(index).map(|level| (level, false)));
    }
    if dev.profile.eq_ignore_ascii_case(wgi::PROFILE_ID) {
        let index = dev.pid.parse::<u32>().unwrap_or(u32::MAX);
        return from_lookup(channels.wgi.get(&index).copied());
    }
    // 串口 / HID 电池按设备接口路径认领，路径存在 `instance` 里。
    for (id, map) in [
        (serial::PROFILE_ID, &channels.serial),
        (hidbatt::PROFILE_ID, &channels.hidbatt),
        (stdhid::PROFILE_ID, &channels.stdhid),
    ] {
        if dev.profile.eq_ignore_ascii_case(id) {
            return from_lookup(map.get(&dev.instance).copied());
        }
    }
    if dev.profile.eq_ignore_ascii_case(hidpp::PROFILE_ID) {
        return match channels.hidpp_reading(dev) {
            Some(reading) if reading.blocked.is_some() && reading.level.is_none() => ReadResult {
                state: BatteryState::Error,
                level: None,
                charging: false,
            },
            Some(reading) => from_lookup(reading.level.map(|level| (level, reading.charging))),
            None => from_lookup(None),
        };
    }
    // GATT / BLE 广播 / RFCOMM 都按归一化后的 MAC 认领后台轮询缓存。
    if dev.profile.eq_ignore_ascii_case(gatt::PROFILE_ID) {
        return from_lookup(
            channels
                .gatt
                .get(&bt::normalize_addr(&dev.bt_addr))
                .copied()
                .map(|level| (level, false)),
        );
    }
    if dev.profile.eq_ignore_ascii_case(bleadv::PROFILE_ID) {
        // 主 level 取左右耳较小值，托盘与告警逻辑与单路设备一致；
        // 三路明细在 collect 的后置填充里补进 DeviceStatus.channels。
        return from_lookup(
            channels
                .tws
                .get(&bt::normalize_addr(&dev.bt_addr))
                .and_then(bleadv::TwsReading::aggregate)
                .map(|level| (level, false)),
        );
    }
    if dev.profile.eq_ignore_ascii_case(rfcomm::PROFILE_ID) {
        return from_lookup(
            channels
                .rfcomm
                .get(&bt::normalize_addr(&dev.bt_addr))
                .map(|(level, _)| (*level, false)),
        );
    }
    let Some(profile) = profiles::for_device(dev, table) else {
        return ReadResult {
            state: BatteryState::Error,
            level: None,
            charging: false,
        };
    };
    if profile.request.transport == profiles::Transport::Passive
        && let Some(hub) = passive
    {
        return hub.read(dev, profile);
    }
    hid::read_by_profile(dev, profile)
}

/// Merge live readings into `last_levels` and fill each status' `last` cache.
///
/// Mirrors the old `collect_and_store` merge: only `Ok` levels are written back;
/// audio devices keep no stale cache (a disconnected headset reads `Absent`
/// without a fake percentage), every other device falls back to the persisted
/// map. Returns `true` when at least one stored level changed.
pub fn merge_last_levels(
    devices: &[Value],
    statuses: &mut [DeviceStatus],
    levels: &mut Map<String, Value>,
) -> bool {
    let specs: Vec<DeviceSpec> = devices.iter().map(DeviceSpec::from_json).collect();
    let mut changed = false;
    for status in statuses.iter_mut() {
        if status.state == BatteryState::Ok
            && let Some(level) = status.level
        {
            if levels.get(&status.id).and_then(level_from_value) != Some(level) {
                levels.insert(status.id.clone(), Value::from(level));
                changed = true;
            }
            status.last = Some(level);
            continue;
        }
        let audio = specs
            .iter()
            .find(|spec| spec.id == status.id)
            .is_some_and(is_audio);
        status.last = if audio {
            None
        } else {
            levels.get(&status.id).and_then(level_from_value)
        };
    }
    changed
}

/// Tray icon key: everything that changes the rendered frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrayKey {
    pub style: IconStyle,
    pub level: u8,
    pub tier: Tier,
    /// 绘制色：平均值用默认绿/蓝/红；自选设备 / 最低电量跟随该设备的颜色。
    pub color: [u8; 3],
    pub neutral: bool,
}

impl TrayKey {
    /// Rasterize the frame. Neutral (no readable device) is always full blue.
    pub fn icon(self) -> Vec<u8> {
        if self.neutral {
            render_neutral(self.style)
        } else {
            render_style(self.style, self.level, self.color)
        }
    }
}

/// Compute the tray icon key from the current settings and statuses.
///
/// `tray_icon_style` falls back to the bolt, `tray_level_mode` to the average,
/// and the level is quantized to 5% so equal buckets share one frame (old
/// `IconKey` skip). Average uses the factory tier colors (green/blue/red);
/// selected-device and min modes use that device's band colors. Empty statuses
/// → neutral icon. The returned tooltip is always empty: the tray icon shows no
/// native status text (the styled hover card is the status surface).
pub fn tray_key(store: &Store, statuses: &[DeviceStatus]) -> (TrayKey, String) {
    let style = IconStyle::parse(store.tray_icon_style());
    let device = store.tray_level_device();
    let source = TrayLevelSource::from_config(store.tray_level_mode(), &device);
    let good = store.good_level().clamp(0, 100) as u8;
    let warn = store.warn_level().clamp(0, 100) as u8;
    let global_colors = store.band_colors();
    let band_of_level = |level: u8| {
        band_of(
            Some(f64::from(level)),
            f64::from(good),
            f64::from(warn),
        )
    };
    let device_color = |status: &DeviceStatus, level: u8| {
        let device_colors = band_colors_from_value(Some(&status.colors));
        band_color(band_of_level(level), &global_colors, &device_colors).rgb()
    };
    let default_color =
        |level: u8| band_color(band_of_level(level), &BandColors::default(), &BandColors::default()).rgb();
    let picked: Option<(u8, [u8; 3])> = match source {
        TrayLevelSource::Average => {
            average_level(statuses).map(|level| (level, default_color(level)))
        }
        TrayLevelSource::Min => statuses
            .iter()
            .filter_map(|status| {
                display_level(status).map(|level| (level, device_color(status, level)))
            })
            .min_by_key(|(level, _)| *level),
        TrayLevelSource::Device(id) => statuses
            .iter()
            .find(|status| status.id == id)
            .and_then(|status| {
                display_level(status).map(|level| (level, device_color(status, level)))
            })
            .or_else(|| average_level(statuses).map(|level| (level, default_color(level)))),
    };
    let key = match picked {
        Some((level, color)) => TrayKey {
            style,
            level: quantize(level),
            tier: Tier::of(level, good, warn),
            color,
            neutral: false,
        },
        None => TrayKey {
            style,
            level: 0,
            tier: Tier::Low,
            color: [0, 0, 0],
            neutral: true,
        },
    };
    (key, String::new())
}

/// 分设备托盘图标的一条数据（一台设备一个托盘图标）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceTrayEntry {
    pub id: String,
    pub label: String,
    pub level: Option<u8>,
    pub glyph: DeviceGlyph,
    pub charging: bool,
    /// 在线（正常读取或充电中）才显示托盘图标；休眠/未连接时隐藏但保留槽位。
    pub visible: bool,
}

/// 从当前设备状态生成分设备托盘条目，最多 `limit` 台；无可用设备时回退一个 `--` 图标。
pub fn device_tray_entries(
    devices: &[Value],
    statuses: &[DeviceStatus],
    limit: usize,
) -> Vec<DeviceTrayEntry> {
    let specs: Vec<DeviceSpec> = devices.iter().map(DeviceSpec::from_json).collect();
    let glyph_for = |id: &str| {
        specs
            .iter()
            .find(|spec| spec.id == id)
            .map(|spec| DeviceGlyph::parse(&spec.icon.trim().to_ascii_lowercase()))
            .unwrap_or(DeviceGlyph::Mouse)
    };
    let limit = limit.clamp(1, MAX_DEVICE_ICONS);
    let mut entries = Vec::new();
    for status in statuses {
        if entries.len() >= limit {
            break;
        }
        let level = status.level.or(status.last);
        let label = if status.label.trim().is_empty() {
            status.id.clone()
        } else {
            status.label.clone()
        };
        // 只有真实在线（Ok）或充电中（有线时接收器可能静默为 Sleep）才显示；
        // 普通休眠/未连接条目也留在列表里，托盘层只隐藏图标而不删除槽位。
        let visible = matches!(status.state, BatteryState::Ok)
            || (status.state == BatteryState::Sleep && status.charging);
        entries.push(DeviceTrayEntry {
            id: status.id.clone(),
            label,
            level,
            glyph: glyph_for(&status.id),
            charging: status.charging,
            visible,
        });
    }
    if entries.is_empty() {
        let first = specs.first();
        let label = first
            .map(|spec| {
                if spec.label.trim().is_empty() {
                    spec.id.clone()
                } else {
                    spec.label.clone()
                }
            })
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| "VXE".to_owned());
        entries.push(DeviceTrayEntry {
            id: first.map(|spec| spec.id.clone()).unwrap_or_default(),
            label,
            level: None,
            glyph: first
                .map(|spec| DeviceGlyph::parse(&spec.icon.trim().to_ascii_lowercase()))
                .unwrap_or(DeviceGlyph::Mouse),
            charging: false,
            visible: true,
        });
    }
    entries
}

/// 把分设备条目渲染为 64×64 图标 + 每图标提示文字；颜色随任务栏深浅自适应。
/// `warn_level` 及以下的设备标记为低电量，闪烁时只让这些图标变红。
pub fn render_tray_device_icons(
    entries: &[DeviceTrayEntry],
    light_taskbar: bool,
    warn_level: u8,
) -> Vec<TrayIconPayload> {
    let color = if light_taskbar {
        [0x1f, 0x1f, 0x1f]
    } else {
        [0xff, 0xff, 0xff]
    };
    entries
        .iter()
        .take(MAX_DEVICE_ICONS)
        .map(|entry| {
            let level = entry
                .level
                .map(|level| format!("{level}%"))
                .unwrap_or_else(|| "--".to_owned());
            let mut tooltip = format!("{} · {level}", entry.label);
            if entry.charging {
                tooltip.push_str("（充电中）");
            }
            TrayIconPayload {
                key: entry.id.clone(),
                rgba: render_device_icon(entry.glyph, entry.level, color),
                tooltip,
                visible: entry.visible,
                alert: entry
                    .level
                    .is_some_and(|level| level <= warn_level.min(100)),
            }
        })
        .collect()
}

/// 任务栏是否为浅色主题（缓存 3 秒，避免刷新循环里频繁读注册表）。
pub fn taskbar_is_light() -> bool {
    use std::sync::{LazyLock, Mutex};
    use std::time::{Duration, Instant};

    static CACHE: LazyLock<Mutex<Option<(Instant, bool)>>> = LazyLock::new(|| Mutex::new(None));
    let mut guard = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((at, value)) = *guard
        && at.elapsed() < Duration::from_secs(3)
    {
        return value;
    }
    let value = vxe_win::winutil::system_taskbar_light().unwrap_or(false);
    *guard = Some((Instant::now(), value));
    value
}

/// Build the pseudo status vector from configured devices and cached levels.
///
/// `last_levels` is the raw `config.json` map (`id → level`). Unknown/mistyped
/// levels are ignored rather than failing the whole device.
pub fn pseudo_statuses(devices: &[Value], last_levels: &Map<String, Value>) -> Vec<DeviceStatus> {
    devices
        .iter()
        .map(|value| {
            let spec = DeviceSpec::from_json(value);
            let last = last_levels.get(&spec.id).and_then(level_from_value);
            let state = if last.is_some() {
                BatteryState::Ok
            } else {
                BatteryState::Sleep
            };
            DeviceStatus {
                id: spec.id,
                label: spec.label,
                vid: spec.vid,
                pid: spec.pid,
                state,
                // No live probe yet: the cached reading lives in `last`.
                level: None,
                charging: false,
                link: spec.link,
                color: spec.color,
                colors: spec.colors,
                profile: spec.profile,
                icon: spec.icon,
                last,
                channels: Vec::new(),
            }
        })
        .collect()
}

/// Cached level as a 0–100 byte; non-finite or non-numeric values are ignored.
fn level_from_value(value: &Value) -> Option<u8> {
    value
        .as_f64()
        .filter(|number| number.is_finite())
        .map(|number| number.round().clamp(0.0, 100.0) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn levels(entries: &[(&str, Value)]) -> Map<String, Value> {
        entries
            .iter()
            .map(|(id, value)| ((*id).to_owned(), value.clone()))
            .collect()
    }

    fn temp_config(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vxe-refresh-{name}-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.json")
    }

    fn store_at(path: &Path, entries: Value) -> Store {
        std::fs::write(path, serde_json::to_string_pretty(&entries).unwrap()).unwrap();
        Store::load_at(path)
    }

    fn status(id: &str, state: BatteryState, level: Option<u8>, last: Option<u8>) -> DeviceStatus {
        DeviceStatus {
            id: id.to_string(),
            label: id.to_string(),
            vid: String::new(),
            pid: String::new(),
            state,
            level,
            charging: false,
            link: "2.4G".to_string(),
            color: "blue".to_string(),
            colors: Map::new(),
            profile: String::new(),
            icon: String::new(),
            last,
            channels: Vec::new(),
        }
    }

    #[test]
    fn cached_levels_become_last_readings() {
        let devices = vec![
            json!({"id": "a", "label": "A", "vid": "1", "pid": "2"}),
            json!({"id": "b", "label": "B"}),
            json!({"id": "c", "label": "C"}),
        ];
        let levels = levels(&[("a", json!(77)), ("b", json!("oops"))]);
        let statuses = pseudo_statuses(&devices, &levels);
        assert_eq!(statuses.len(), 3);

        assert_eq!(statuses[0].id, "a");
        assert_eq!(statuses[0].state, BatteryState::Ok);
        assert_eq!(statuses[0].last, Some(77));
        assert_eq!(statuses[0].level, None);

        assert_eq!(statuses[1].state, BatteryState::Sleep, "bad level ignored");
        assert_eq!(statuses[1].last, None);
        assert_eq!(statuses[2].state, BatteryState::Sleep);
    }

    #[test]
    fn levels_are_clamped_and_rounded() {
        assert_eq!(level_from_value(&json!(120)), Some(100));
        assert_eq!(level_from_value(&json!(-3)), Some(0));
        assert_eq!(level_from_value(&json!(42.4)), Some(42));
        assert_eq!(level_from_value(&json!(42.6)), Some(43));
        assert_eq!(level_from_value(&json!(null)), None);
        assert_eq!(level_from_value(&json!("77")), None);
    }

    #[test]
    fn channel_labels_keep_three_way_partial_and_single_battery_semantics() {
        let full = tws_channels(&bleadv::TwsReading {
            left: Some(80),
            right: Some(60),
            case: Some(100),
            right_charging: true,
            ..Default::default()
        });
        assert_eq!(
            full.iter()
                .map(|channel| channel.label.as_str())
                .collect::<Vec<_>>(),
            ["左耳", "右耳", "充电盒"]
        );
        assert_eq!(full[1].level, 60);
        assert!(full[1].charging);

        let partial = tws_channels(&bleadv::TwsReading {
            right: Some(55),
            ..Default::default()
        });
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].label, "右耳");
        assert_eq!(partial[0].level, 55);

        let single = tws_channels(&bleadv::TwsReading {
            left: Some(65),
            single_battery: true,
            ..Default::default()
        });
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].label, "耳机");
        assert_eq!(single[0].level, 65);
    }

    #[test]
    fn empty_input_is_empty_output() {
        assert!(pseudo_statuses(&[], &Map::new()).is_empty());
    }

    #[test]
    fn merge_writes_ok_levels_and_keeps_cached_fallbacks() {
        let devices = vec![
            json!({"id": "a", "label": "A"}),
            json!({"id": "b", "label": "B"}),
            json!({"id": "audio", "label": "耳机", "link": "蓝牙"}),
            json!({"id": "sleepy", "label": "S"}),
        ];
        let mut stored = levels(&[("a", json!(40)), ("audio", json!(33)), ("gone", json!(9))]);
        let mut statuses = vec![
            status("a", BatteryState::Ok, Some(66), None),
            status("b", BatteryState::Ok, Some(77), None),
            status("audio", BatteryState::Absent, None, Some(33)),
            status("sleepy", BatteryState::Sleep, None, None),
        ];
        assert!(merge_last_levels(&devices, &mut statuses, &mut stored));

        assert_eq!(stored["a"], json!(66));
        assert_eq!(stored["b"], json!(77));
        assert_eq!(stored["gone"], json!(9), "unrelated entries are kept");
        assert_eq!(statuses[0].last, Some(66));
        assert_eq!(statuses[1].last, Some(77));
        assert_eq!(statuses[2].last, None, "audio never reports a stale level");
        assert_eq!(statuses[3].last, None);
    }

    #[test]
    fn bluetooth_channel_profiles_do_not_fall_into_audio_branch() {
        let addr = "AA:BB:CC:DD:EE:FF";
        let mut channels = ChannelLevels::default();
        channels.audio.insert(bt::normalize_addr(addr), 42);
        channels.gatt.insert(bt::normalize_addr(addr), 77);
        for profile in [gatt::PROFILE_ID, bleadv::PROFILE_ID, rfcomm::PROFILE_ID] {
            let dev = DeviceSpec {
                id: "d".into(),
                profile: profile.into(),
                link: "蓝牙".into(),
                bt_addr: addr.into(),
                ..Default::default()
            };
            let info = read_one(&dev, &HashMap::new(), &channels, None);
            if profile == gatt::PROFILE_ID {
                assert_eq!(info.level, Some(77), "gatt 读自己的缓存");
            } else {
                assert_eq!(info.state, BatteryState::Absent, "{profile} 不应读音频表的 42");
            }
        }
        // 旧配置兼容：空 profile + link=蓝牙 仍走经典蓝牙音频表。
        let legacy = DeviceSpec {
            id: "a".into(),
            link: "蓝牙".into(),
            bt_addr: addr.into(),
            ..Default::default()
        };
        assert_eq!(
            read_one(&legacy, &HashMap::new(), &channels, None).level,
            Some(42)
        );
    }

    #[test]
    fn merge_keeps_cached_level_for_bluetooth_channel_profiles() {
        let devices = vec![json!({"id": "g", "link": "蓝牙", "profile": "gatt"})];
        let mut stored = levels(&[("g", json!(55))]);
        let mut statuses = vec![status("g", BatteryState::Absent, None, Some(55))];
        assert!(!merge_last_levels(&devices, &mut statuses, &mut stored));
        assert_eq!(statuses[0].last, Some(55), "非音频蓝牙通道保留上次读数");
    }

    #[test]
    fn channel_scan_without_devices_leaves_pollers_stopped() {
        let channels = ChannelLevels::scan(&[]);
        assert!(channels.gatt.is_empty());
        assert!(channels.tws.is_empty());
        assert!(channels.rfcomm.is_empty());
    }

    #[test]
    fn merge_reports_unchanged_levels() {
        let devices = vec![json!({"id": "a", "label": "A"})];
        let mut stored = levels(&[("a", json!(66))]);
        let mut statuses = vec![status("a", BatteryState::Ok, Some(66), None)];
        assert!(!merge_last_levels(&devices, &mut statuses, &mut stored));
        assert_eq!(statuses[0].last, Some(66), "last still filled");
    }

    #[test]
    fn tray_key_is_quantized_with_tier_colors() {
        let path = temp_config("tray-level");
        let store = store_at(&path, json!({"good_level": 80, "warn_level": 20}));
        let statuses = [
            status("a", BatteryState::Ok, Some(83), None),
            status("b", BatteryState::Ok, Some(84), None),
        ];
        let (key, tip) = tray_key(&store, &statuses);
        assert!(!key.neutral);
        assert_eq!(key.style, IconStyle::Bolt);
        assert_eq!(key.level, 80, "(83 + 84) / 2 = 83.5 → half-even 84 → 80");
        assert_eq!(key.tier, Tier::Good);
        assert_eq!(tip, "", "托盘提示文本留空");
        assert_eq!(key.icon().len(), 16_384);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn tray_key_neutral_without_readings_and_style_fallback() {
        let path = temp_config("tray-neutral");
        let store = store_at(
            &path,
            json!({"tray_icon_style": "ring", "tray_level_mode": "min"}),
        );
        let (key, tip) = tray_key(&store, &[status("a", BatteryState::Absent, None, None)]);
        assert!(key.neutral);
        assert_eq!(key.style, IconStyle::Ring);
        assert_eq!(key.level, 0);
        assert_eq!(tip, "");
        assert_eq!(key.icon(), render_neutral(IconStyle::Ring));

        let (empty, empty_tip) = tray_key(&store, &[]);
        assert!(empty.neutral);
        assert_eq!(empty_tip, "");

        let bad_path = temp_config("tray-style");
        let bad = store_at(&bad_path, json!({"tray_icon_style": "sparkle"}));
        assert_eq!(tray_key(&bad, &[]).0.style, IconStyle::Bolt);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(bad_path.parent().unwrap()).unwrap();
    }

    #[test]
    fn tray_key_honours_device_and_min_sources() {
        let path = temp_config("tray-source");
        let store = store_at(
            &path,
            json!({
                "tray_level_mode": "device",
                "tray_level_device": "a",
            }),
        );
        let statuses = [
            status("a", BatteryState::Ok, Some(30), None),
            status("b", BatteryState::Ok, Some(90), None),
        ];
        assert_eq!(tray_key(&store, &statuses).0.level, 30);
        assert_eq!(tray_key(&store, &statuses).0.tier, Tier::Mid);

        let min_path = temp_config("tray-min");
        let min = store_at(&min_path, json!({"tray_level_mode": "min"}));
        assert_eq!(tray_key(&min, &statuses).0.level, 30);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(min_path.parent().unwrap()).unwrap();
    }

    #[test]
    fn device_tray_entries_keep_hidden_slots_and_mark_low_battery() {
        let devices = vec![
            json!({"id": "m", "label": "Mouse", "icon": "mouse"}),
            json!({"id": "k", "label": "Keyboard", "icon": "keyboard"}),
        ];
        let statuses = [
            status("m", BatteryState::Ok, Some(15), None),
            status("k", BatteryState::Sleep, None, Some(80)),
        ];

        let entries = device_tray_entries(&devices, &statuses, 5);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].glyph, DeviceGlyph::Mouse);
        assert!(entries[0].visible);
        assert_eq!(entries[1].glyph, DeviceGlyph::Keyboard);
        assert_eq!(entries[1].level, Some(80));
        assert!(!entries[1].visible, "sleeping device keeps slot but hides");

        let icons = render_tray_device_icons(&entries, false, 20);
        assert_eq!(icons.len(), 2);
        assert_eq!(icons[0].key, "m");
        assert!(icons[0].visible);
        assert!(icons[0].alert, "15% is at or below warn level 20");
        assert!(icons[0].tooltip.contains("15%"));
        assert_eq!(icons[0].rgba.len(), (64 * 64 * 4) as usize);
        assert!(!icons[1].visible);
        assert!(!icons[1].alert);

        let limited = device_tray_entries(&devices, &statuses, 1);
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].id, "m");
    }

    #[test]
    fn tray_key_default_tier_colors_are_green_blue_red() {
        use vxe_core::ui_logic::ColorKey;
        let path = temp_config("tray-default-colors");
        let store = store_at(&path, json!({"good_level": 80, "warn_level": 20}));
        for (level, key) in [(90u8, ColorKey::Green), (50, ColorKey::Blue), (10, ColorKey::Red)] {
            let statuses = [status("a", BatteryState::Ok, Some(level), None)];
            let (key_out, _) = tray_key(&store, &statuses);
            assert_eq!(key_out.color, key.rgb(), "average level {level}");
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn tray_key_device_and_min_follow_device_colors() {
        use vxe_core::ui_logic::ColorKey;
        let path = temp_config("tray-device-colors");
        let store = store_at(
            &path,
            json!({"tray_level_mode": "device", "tray_level_device": "a"}),
        );
        let mut a = status("a", BatteryState::Ok, Some(50), None);
        a.colors = json!({"mid": "amber"}).as_object().cloned().unwrap();
        let mut b = status("b", BatteryState::Ok, Some(10), None);
        b.colors = json!({"low": "cyan"}).as_object().cloned().unwrap();
        let statuses = [a, b];
        assert_eq!(tray_key(&store, &statuses).0.color, ColorKey::Amber.rgb());

        let min_path = temp_config("tray-min-colors");
        let min = store_at(&min_path, json!({"tray_level_mode": "min"}));
        assert_eq!(tray_key(&min, &statuses).0.color, ColorKey::Cyan.rgb());

        // 平均值忽略设备颜色覆盖，使用默认绿/蓝/红。
        let avg_path = temp_config("tray-avg-colors");
        let avg = store_at(&avg_path, json!({"tray_level_mode": "average"}));
        let only_b = [statuses[1].clone()];
        assert_eq!(tray_key(&avg, &only_b).0.color, ColorKey::Red.rgb());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(min_path.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(avg_path.parent().unwrap()).unwrap();
    }

    #[test]
    fn read_devices_handles_empty_input() {
        let (statuses, _errors) = read_devices(&[], None);
        assert!(statuses.is_empty());
    }

    fn hidpp_runtime(
        addr: &str,
        label: &str,
        unit: Option<[u8; 4]>,
        wired: bool,
        level: u8,
        charging: bool,
    ) -> hidpp::HidppDevice {
        hidpp::HidppDevice {
            addr: addr.to_owned(),
            label: label.to_owned(),
            kind: None,
            unit,
            wired,
            level: Some(level),
            charging,
            blocked: None,
            vid: "046D".to_owned(),
            pid: "C54D".to_owned(),
        }
    }

    fn hidpp_channels(devices: Vec<hidpp::HidppDevice>) -> ChannelLevels {
        let mut channels = ChannelLevels::default();
        for device in devices {
            channels.hidpp.insert(device.addr.clone(), device);
        }
        channels
    }

    fn hidpp_spec(instance: &str, label: &str) -> DeviceSpec {
        DeviceSpec {
            id: "d".to_owned(),
            label: label.to_owned(),
            profile: hidpp::PROFILE_ID.to_owned(),
            instance: instance.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn hidpp_runtime_name_overrides_only_default_label() {
        let channels = hidpp_channels(vec![hidpp_runtime(
            "p#1",
            "PRO X2 SUPERSTRIKE",
            None,
            false,
            77,
            false,
        )]);
        let status = |label: &str| {
            let dev = hidpp_spec("p#1", label);
            let info = ReadResult {
                state: BatteryState::Ok,
                level: Some(77),
                charging: false,
            };
            status_of(
                &dev,
                info,
                hidpp::PROFILE_ID.to_owned(),
                channels.hidpp_reading(&dev),
            )
        };
        assert_eq!(status("罗技设备 1").label, "PRO X2 SUPERSTRIKE");
        assert_eq!(status("我的鼠标").label, "我的鼠标");
        assert_eq!(status("").label, "");

        let named = hidpp_channels(vec![hidpp_runtime(
            "h#255",
            "罗技 Logitech G735 耳机（HID++）",
            None,
            true,
            68,
            true,
        )]);
        let dev = hidpp_spec("h#255", "罗技设备 255");
        let info = ReadResult {
            state: BatteryState::Ok,
            level: Some(68),
            charging: true,
        };
        assert_eq!(
            status_of(
                &dev,
                info,
                hidpp::PROFILE_ID.to_owned(),
                named.hidpp_reading(&dev),
            )
            .label,
            "罗技 Logitech G735 耳机（HID++）"
        );
    }

    #[test]
    fn hidpp_wired_and_wireless_merge_by_unit_id() {
        let unit = Some([0x12, 0x34, 0x56, 0x78]);
        let channels = hidpp_channels(vec![
            hidpp_runtime("receiver#1", "PRO X2 SUPERSTRIKE", unit, false, 60, false),
            hidpp_runtime("wired#255", "PRO X2 SUPERSTRIKE", unit, true, 77, false),
            hidpp_runtime("other#2", "G305", Some([1, 1, 1, 1]), false, 40, false),
        ]);
        let wireless = hidpp_spec("receiver#1", "罗技设备 1");
        let resolved = channels.hidpp_reading(&wireless).expect("merged reading");
        assert_eq!(resolved.level, Some(77), "有线优先于无线");
        assert_eq!(resolved.link, "有线");
        let info = read_one(&wireless, &HashMap::new(), &channels, None);
        assert_eq!((info.state, info.level), (BatteryState::Ok, Some(77)));
        let status = status_of(
            &wireless,
            info,
            hidpp::PROFILE_ID.to_owned(),
            channels.hidpp_reading(&wireless),
        );
        assert_eq!(status.label, "PRO X2 SUPERSTRIKE");
        assert_eq!(status.link, "有线");

        let charging = hidpp_channels(vec![
            hidpp_runtime("receiver#1", "PRO X2 SUPERSTRIKE", unit, false, 60, true),
            hidpp_runtime("wired#255", "PRO X2 SUPERSTRIKE", unit, true, 77, false),
        ]);
        let resolved = charging.hidpp_reading(&wireless).expect("merged reading");
        assert_eq!(resolved.level, Some(60));
        assert!(resolved.charging);
        assert_eq!(resolved.link, "2.4G");

        let wired = hidpp_spec("wired#255", "罗技设备 1");
        assert_eq!(channels.hidpp_reading(&wired).unwrap().link, "有线");
        let other = hidpp_spec("other#2", "G305");
        let other = channels.hidpp_reading(&other).unwrap();
        assert_eq!((other.level, other.link), (Some(40), "2.4G"));
    }

    #[test]
    fn blocked_hidpp_entry_keeps_device_present_with_error_state() {
        let mut blocked =
            hidpp_runtime("p#1", "罗技 Logitech GPW5 雪豹 鼠标", None, false, 0, false);
        blocked.level = None;
        blocked.blocked = Some(hidpp::BlockedReason::OpenFailed { win32: 32 });
        let channels = hidpp_channels(vec![blocked]);
        let dev = hidpp_spec("p#1", "罗技 Logitech GPW5 雪豹 鼠标");
        let info = read_one(&dev, &HashMap::new(), &channels, None);
        assert_eq!(info.state, BatteryState::Error);
        assert_eq!(info.level, None);
        let status = status_of(
            &dev,
            info,
            hidpp::PROFILE_ID.to_owned(),
            channels.hidpp_reading(&dev),
        );
        assert_eq!(status.state, BatteryState::Error);
        assert_eq!(status.level, None);
        assert_eq!(status.label, "罗技 Logitech GPW5 雪豹 鼠标");
        let reading = channels.hidpp_reading(&dev).expect("blocked reading");
        assert_eq!(
            reading.blocked,
            Some(hidpp::BlockedReason::OpenFailed { win32: 32 })
        );
        // 驱动退出后下一次扫描恢复读数，不被阻塞条目或冷却掩盖。
        let recovered = hidpp_channels(vec![hidpp_runtime(
            "p#1",
            "PRO X2 SUPERSTRIKE",
            None,
            false,
            62,
            false,
        )]);
        let info = read_one(&dev, &HashMap::new(), &recovered, None);
        assert_eq!((info.state, info.level), (BatteryState::Ok, Some(62)));
        assert_eq!(recovered.hidpp_reading(&dev).unwrap().blocked, None);
    }
}
