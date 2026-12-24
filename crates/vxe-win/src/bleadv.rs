//! BLE 广播电量通道（TWS 左右耳 + 充电盒）。
//!
//! Windows 从不把 TWS 的三路电量复制到 PnP 属性，只有解析厂商广播包才能拿到。
//! 这里用 `BluetoothLEAdvertisementWatcher` 被动监听，**不开扫描响应**（主动扫描
//! 会让设备不断回包，最耗电），也不建立连接。
//!
//! 读取 Apple Continuity、小米 MAF 和 Google Fast Pair 广播。

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::BluetoothLEDevice;
use windows::Devices::Enumeration::DeviceInformation;
use windows::Storage::Streams::{DataReader, IBuffer};
use windows_future::{AsyncStatus, IAsyncOperation};

pub const PROFILE_ID: &str = "bleadv";
pub const LINK: &str = "蓝牙";
pub const LABEL: &str = "BLE 广播电量";

/// 设备库用：AirPods Max（BLE 广播电量，单电池）。
pub fn named_models() -> Vec<vxe_core::library::NamedChannelModel> {
    use vxe_core::library::{DeviceKind, NamedChannelModel};
    let codes = AIRPODS_MAX_MODELS
        .iter()
        .map(|model| format!("{model:04X}"))
        .collect::<Vec<_>>()
        .join(" ");
    vec![NamedChannelModel::new(
        "苹果 Apple AirPods Max 耳机（BLE 广播）",
        "苹果 Apple",
        DeviceKind::Headset,
        LINK,
        Vec::new(),
        format!("AirPods Max {codes} Lightning USB-C BLE 广播 电量 耳机"),
        PROFILE_ID,
    )]
}

/// Apple Continuity 厂商 ID。
const APPLE_COMPANY_ID: u16 = 0x004C;
/// AirPods Max 的 Continuity 型号号（Lightning / USB-C / 新款）。
pub const AIRPODS_MAX_MODELS: [u16; 3] = [0x200A, 0x201F, 0x202D];
/// 邻近配对（Proximity Pairing）包类型。
const APPLE_PROXIMITY_TYPE: u8 = 0x07;
/// 广播包超过这个秒数没更新就丢弃（设备走开或关机）。
const STALE_AFTER: Duration = Duration::from_secs(120);
/// 「已知设备」集合的刷新间隔：新配对的设备最迟这个时间后出现在添加页。
const KNOWN_REFRESH: Duration = Duration::from_secs(30);
/// 单次系统枚举最多等 3 秒（蓝牙栈异常时不拖慢添加页扫描）。
const ENUM_TIMEOUT: Duration = Duration::from_secs(3);
/// 轮询 `IAsyncOperation::Status()` 的间隔。
const ENUM_TICK: Duration = Duration::from_millis(20);

/// 一副 TWS 的三路读数；`None` 表示该路读不到（不是 0%）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TwsReading {
    pub left: Option<u8>,
    pub right: Option<u8>,
    pub case: Option<u8>,
    pub left_charging: bool,
    pub right_charging: bool,
    pub case_charging: bool,
    /// AirPods Max 等头戴耳机只有一块电池，不应显示为“左耳”。
    pub single_battery: bool,
}

impl TwsReading {
    /// 聚合值：左右耳取小，任一只读不到就退到另一只，都没有则 `None`。
    ///
    /// 托盘图标与低电量告警用这个值，逻辑与单路设备完全一致。
    pub fn aggregate(&self) -> Option<u8> {
        match (self.left, self.right) {
            (Some(left), Some(right)) => Some(left.min(right)),
            (Some(only), None) | (None, Some(only)) => Some(only),
            (None, None) => None,
        }
    }
}

/// Continuity 的 4 位电量档 → 百分比。
///
/// `15` 是「未知」；`10` 及以上按 100% 报（Apple 用 10 表示满电）。
fn nibble_to_percent(nibble: u8) -> Option<u8> {
    match nibble {
        15 => None,
        value if value >= 10 => Some(100),
        value => Some(value * 10),
    }
}

/// 解析 Apple Continuity 邻近配对包。
///
/// 布局（27 字节）：`[5]` bit5 = 正在广播的是左耳；`[6]` 低 nibble = 广播耳、
/// 高 nibble = 另一只耳（单位 10%）；`[7]` 低 nibble = 充电盒电量、高 nibble 为
/// 充电位（bit0 左 / bit1 右 / bit2 盒）。
///
/// AirPods Max 是单电池，档位加 5 后写入聚合用的主槽。
fn parse_apple_continuity(payload: &[u8]) -> Option<TwsReading> {
    if payload.len() < 8 || payload[0] != APPLE_PROXIMITY_TYPE {
        return None;
    }
    if payload.len() >= 27
        && payload[1..3] == [0x19, 0x01]
        && AIRPODS_MAX_MODELS.contains(&u16::from_le_bytes([payload[3], payload[4]]))
    {
        let low = payload[6] & 0x0f;
        let high = payload[6] >> 4;
        let (band, charging_mask) = if low == 0 && (1..=10).contains(&high) {
            (high, 0x20)
        } else {
            (low, 0x10)
        };
        return (band <= 10).then(|| TwsReading {
            left: Some((band * 10 + 5).min(100)),
            left_charging: payload[7] & charging_mask != 0,
            single_battery: true,
            ..Default::default()
        });
    }
    let left_is_primary = payload[5] & 0x20 != 0;
    let primary = nibble_to_percent(payload[6] & 0x0F);
    let other = nibble_to_percent((payload[6] >> 4) & 0x0F);
    let (left, right) = if left_is_primary {
        (primary, other)
    } else {
        (other, primary)
    };
    let case = nibble_to_percent(payload[7] & 0x0F);
    let flags = payload[7] >> 4;
    Some(TwsReading {
        left,
        right,
        case,
        left_charging: flags & 0x1 != 0,
        right_charging: flags & 0x2 != 0,
        case_charging: flags & 0x4 != 0,
        ..Default::default()
    })
}

fn decode_battery_bytes([left, right, case]: [u8; 3]) -> Option<TwsReading> {
    let decode = |byte| {
        let percent = byte & 0x7f;
        let level = (percent <= 100).then_some(percent);
        (level, level.is_some() && byte & 0x80 != 0)
    };
    let (left, left_charging) = decode(left);
    let (right, right_charging) = decode(right);
    let (case, case_charging) = decode(case);
    (left.is_some() || right.is_some() || case.is_some()).then_some(TwsReading {
        left,
        right,
        case,
        left_charging,
        right_charging,
        case_charging,
        ..Default::default()
    })
}

// JKWTCN/BatteryMonitor (MIT), XiaomiBudsProvider: manufacturer data excludes CompanyId.
fn parse_xiaomi_manufacturer(payload: &[u8]) -> Option<TwsReading> {
    if payload.len() < 24 || usize::from(payload[0]) != payload.len() - 2 || payload[1] != 1 {
        return None;
    }
    decode_battery_bytes([payload[5], payload[6], payload[7]])
}

fn parse_service_data(data: &[u8]) -> Option<TwsReading> {
    match data {
        [0x2d, 0xfd, payload @ ..] if payload.len() >= 15 && payload[0] == 1 => {
            decode_battery_bytes([payload[13], payload[12], payload[14]])
        }
        [0x2c, 0xfe, 0, fields @ ..] if data.len() > 5 => parse_fast_pair_fields(fields),
        _ => None,
    }
}

// Google Fast Pair account advertisements: the field header is length:4 / type:4.
fn parse_fast_pair_fields(mut fields: &[u8]) -> Option<TwsReading> {
    let (mut filter, mut salt, mut battery) = (false, false, None);
    while let Some((&header, rest)) = fields.split_first() {
        let (value, tail) = rest.split_at_checked(usize::from(header >> 4))?;
        match (header & 0x0f, value) {
            (0 | 2, [_, ..]) if !filter => filter = true,
            (1, [_, _]) if !salt => salt = true,
            (3 | 4, &[left, right, case]) if battery.is_none() => {
                battery = Some([left, right, case])
            }
            (0..=4, _) => return None,
            _ => {}
        }
        fields = tail;
    }
    if !filter || !salt {
        return None;
    }
    decode_battery_bytes(battery?)
}

/// 按 MAC 记一份读数、广播名与收到的时间。
struct Entry {
    reading: TwsReading,
    /// 厂商广播里的 LocalName；空 = 没带名字（添加页用「TWS 耳机」兜底）。
    name: Option<String>,
    at: Instant,
}

static CACHE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, Entry>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn mac_of(address: u64) -> String {
    format!("{address:012X}")
}

/// 从厂商数据缓冲里取出字节。
fn buffer_bytes(buffer: &IBuffer) -> Option<Vec<u8>> {
    let reader = DataReader::FromBuffer(buffer).ok()?;
    let len = reader.UnconsumedBufferLength().ok()? as usize;
    let mut bytes = vec![0u8; len];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

/// 处理一条广播；解析成功就写进缓存。
fn on_advertisement(args: &BluetoothLEAdvertisementReceivedEventArgs) {
    let Ok(advertisement) = args.Advertisement() else {
        return;
    };
    let Ok(address) = args.BluetoothAddress() else {
        return;
    };
    let name = advertisement
        .LocalName()
        .map(|name| name.to_string())
        .unwrap_or_default();
    let name = (!name.is_empty()).then_some(name);
    let manufacturer = advertisement.ManufacturerData().ok().and_then(|items| {
        items.into_iter().find_map(|item| {
            let company = item.CompanyId().ok()?;
            match company {
                APPLE_COMPANY_ID => parse_apple_continuity(&buffer_bytes(&item.Data().ok()?)?),
                0x038f => parse_xiaomi_manufacturer(&buffer_bytes(&item.Data().ok()?)?),
                _ => None,
            }
        })
    });
    let reading = manufacturer.or_else(|| {
        advertisement
            .GetSectionsByType(0x16)
            .ok()?
            .into_iter()
            .find_map(|section| parse_service_data(&buffer_bytes(&section.Data().ok()?)?))
    });
    if let Some(reading) = reading {
        let mut cache = lock_cache();
        cache.retain(|_, entry| entry.at.elapsed() < STALE_AFTER);
        cache.insert(
            mac_of(address),
            Entry {
                reading,
                name,
                at: Instant::now(),
            },
        );
    }
}

fn lock_cache() -> std::sync::MutexGuard<'static, HashMap<String, Entry>> {
    cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct WatcherControl {
    desired: bool,
    running: bool,
}

static CONTROL: OnceLock<(Mutex<WatcherControl>, std::sync::Condvar)> = OnceLock::new();

fn control() -> &'static (Mutex<WatcherControl>, std::sync::Condvar) {
    CONTROL.get_or_init(|| {
        (
            Mutex::new(WatcherControl {
                desired: false,
                running: false,
            }),
            std::sync::Condvar::new(),
        )
    })
}

/// 起一个后台监听线程；重复调用是幂等的。
///
/// 广播是事件驱动的，不适合放进「每次刷新现读」的模型里——所以像 `passive::Hub`
/// 一样常驻，刷新只读缓存。
pub fn start() {
    let (lock, _) = control();
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    state.desired = true;
    if state.running {
        return;
    }
    state.running = true;
    let spawned = std::thread::Builder::new()
        .name("ble-adv".to_string())
        .spawn(|| {
            let (lock, cv) = control();
            loop {
                {
                    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if !state.desired {
                        state.running = false;
                        break;
                    }
                }
                let Ok(watcher) = BluetoothLEAdvertisementWatcher::new() else {
                    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    state.running = false;
                    return;
                };
                // 被动扫描：不发扫描请求，设备不会额外回包。
                let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Passive);
                let handler = windows::Foundation::TypedEventHandler::new(
                    |_sender: windows::core::Ref<BluetoothLEAdvertisementWatcher>,
                     args: windows::core::Ref<BluetoothLEAdvertisementReceivedEventArgs>| {
                        if let Some(args) = args.as_ref() {
                            on_advertisement(args);
                        }
                        Ok(())
                    },
                );
                if watcher.Received(&handler).is_err() || watcher.Start().is_err() {
                    drop(handler);
                    drop(watcher);
                    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    state.running = false;
                    return;
                }
                let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                while state.desired {
                    state = cv.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
                }
                drop(state);
                let _ = watcher.Stop();
                drop(handler);
                drop(watcher);
            }
        })
        .ok();
    if spawned.is_none() {
        state.running = false;
    }
}

/// 停止后台监听；阻塞中的监听线程会被唤醒并退出，之后可被 [`start`] 重新拉起。
pub fn stop() {
    let (lock, cv) = control();
    let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    state.desired = false;
    cv.notify_all();
}

/// 阻塞等一个 WinRT 异步枚举完成（和 `gatt::block_on` 同款轮询）。
fn block_on<T: windows::core::RuntimeType + 'static>(op: &IAsyncOperation<T>) -> Option<T> {
    let deadline = Instant::now() + ENUM_TIMEOUT;
    loop {
        match op.Status().ok()? {
            AsyncStatus::Completed => return op.GetResults().ok(),
            AsyncStatus::Started => {
                if Instant::now() >= deadline {
                    let _ = op.Cancel();
                    return None;
                }
                std::thread::sleep(ENUM_TICK);
            }
            _ => return None,
        }
    }
}

fn is_hex(byte: u8) -> bool {
    byte.is_ascii_hexdigit()
}

/// 从 BLE AEP 设备 ID（`"BluetoothLE#BluetoothLE<适配器 MAC>-<设备 MAC>"`）里
/// 抽出 `-` 之后的设备 MAC（12 位大写），和广播缓存的键一致。
fn mac_of_aep_id(id: &str) -> Option<String> {
    let (_, device_part) = id.split_once('-')?;
    let bytes = device_part.as_bytes();
    if bytes.len() < 17 {
        return None;
    }
    let run = &bytes[..17];
    let ok = (0..6).all(|slot| {
        let base = slot * 3;
        is_hex(run[base])
            && is_hex(run[base + 1])
            && (slot == 5 || run[base + 2] == b':')
    });
    if !ok {
        return None;
    }
    let mut mac = String::with_capacity(12);
    for slot in 0..6 {
        let base = slot * 3;
        mac.push(bytes[base].to_ascii_uppercase() as char);
        mac.push(bytes[base + 1].to_ascii_uppercase() as char);
    }
    Some(mac)
}

/// 系统已知的蓝牙设备 MAC（在位的经典/LE 节点 + 已配对的 LE 设备）。
///
/// BLE 广播本来就是公开的，附近随便一副耳机都会广播电量；不加这个过滤，
/// 添加页会把没配对的路人设备也列出来。结果带 30 秒缓存。
fn known_addrs() -> HashSet<String> {
    static KNOWN: OnceLock<Mutex<(HashSet<String>, Instant)>> = OnceLock::new();
    let guard = KNOWN.get_or_init(|| Mutex::new((HashSet::new(), Instant::now() - KNOWN_REFRESH)));
    let mut guard = guard.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.1.elapsed() < KNOWN_REFRESH {
        return guard.0.clone();
    }
    let mut set: HashSet<String> = crate::bt::present_addrs()
        .into_iter()
        .map(|(addr, _)| addr.to_uppercase())
        .collect();
    if let Ok(selector) = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)
        && let Ok(operation) = DeviceInformation::FindAllAsyncAqsFilter(&selector)
        && let Some(infos) = block_on(&operation)
    {
        for info in infos.into_iter() {
            if let Ok(id) = info.Id()
                && let Some(mac) = mac_of_aep_id(&id.to_string())
            {
                set.insert(mac);
            }
        }
    }
    guard.0 = set;
    guard.1 = Instant::now();
    guard.0.clone()
}

/// 缓存里未过期的 TWS 读数（MAC、广播名、读数）；只列系统已知设备的广播。
pub fn read_all() -> Vec<(String, Option<String>, TwsReading)> {
    // WinRT enumeration can block for seconds; never hold the advertisement
    // cache lock while it runs.
    let known = known_addrs();
    let mut guard = lock_cache();
    let now = Instant::now();
    guard.retain(|_, entry| now.duration_since(entry.at) < STALE_AFTER);
    guard
        .iter()
        .filter(|(mac, _)| known.contains(&mac.to_uppercase()))
        .map(|(mac, entry)| (mac.clone(), entry.name.clone(), entry.reading))
        .collect()
}

/// 单个 MAC 的读数；没有或已过期返回 `None`。
pub fn read_one(mac: &str) -> Option<TwsReading> {
    let guard = lock_cache();
    let entry = guard.get(mac)?;
    (Instant::now().duration_since(entry.at) < STALE_AFTER).then_some(entry.reading)
}

/// 诊断用：只读取 BLE 广播监听缓存中的目标 MAC 读数（不主动扫描/连接）。
pub fn diagnose_target(addr: &str) -> crate::diag::TargetProbe {
    use crate::diag::TargetProbe;
    let want: String = addr
        .chars()
        .filter(|ch| ch.is_ascii_hexdigit())
        .collect::<String>()
        .to_ascii_uppercase();
    if want.is_empty() {
        return TargetProbe::offline("配置缺少蓝牙地址（bt_addr）");
    }
    match read_one(&want) {
        Some(reading) => {
            let detail = format!(
                "BLE 广播监听缓存命中：左耳={:?} 右耳={:?} 充电盒={:?}（Apple/小米/Google 广播，被动监听无收发帧）",
                reading.left, reading.right, reading.case
            );
            match reading.aggregate() {
                Some(level) => TargetProbe::present(
                    Ok(Some((level, false))),
                    detail,
                ),
                None => TargetProbe::present(Ok(None), detail),
            }
        }
        None => TargetProbe::offline(
            "BLE 广播监听缓存未命中该 MAC（监听线程未采集到：设备离线/未广播/后台监听未启动）",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        TwsReading, mac_of_aep_id, nibble_to_percent, parse_apple_continuity,
        parse_service_data, parse_xiaomi_manufacturer,
    };

    #[test]
    fn fast_pair_service_data_decodes_battery_tlv_without_using_advertising_flags() {
        let data = [
            0x2c, 0xfe, 0, 0x40, 0, 0x33, 0x34, 0x05, 0x21, 0x01, 0xc7, 0x33, 64, 0xc0, 0xff,
        ];
        assert_eq!(
            parse_service_data(&data),
            Some(TwsReading {
                left: Some(64),
                right: Some(64),
                right_charging: true,
                ..Default::default()
            })
        );
        let mut hidden = data;
        hidden[11] = 0x34;
        assert_eq!(parse_service_data(&hidden), parse_service_data(&data));
        assert_eq!(parse_service_data(&data[..14]), None);
        assert_eq!(parse_service_data(&[0x2c, 0xfe, 0, 0x33, 70, 80, 90]), None);
        assert_eq!(parse_service_data(&[0x2c, 0xfe, 0, 0x12, 0x34]), None);
    }

    #[test]
    fn xiaomi_service_and_manufacturer_use_different_ear_order() {
        let mut service = [0; 17];
        service[..5].copy_from_slice(&[0x2d, 0xfd, 1, 1, 5]);
        service[14..].copy_from_slice(&[80, 0xbe, 101]);
        let want = Some(TwsReading {
            left: Some(62),
            right: Some(80),
            left_charging: true,
            ..Default::default()
        });
        assert_eq!(parse_service_data(&service), want);
        service[2] = 2;
        assert_eq!(parse_service_data(&service), None);

        let mut manufacturer = [0; 24];
        manufacturer[..4].copy_from_slice(&[22, 1, 7, 6]);
        manufacturer[5..8].copy_from_slice(&[0xbe, 80, 0xff]);
        assert_eq!(parse_xiaomi_manufacturer(&manufacturer), want);
        manufacturer[0] = 23;
        assert_eq!(parse_xiaomi_manufacturer(&manufacturer), None);
    }

    /// 构造一帧 27 字节的 Continuity 包。
    fn packet(primary_left: bool, primary: u8, other: u8, case: u8, flags: u8) -> Vec<u8> {
        let mut payload = vec![0u8; 27];
        payload[0] = 0x07;
        payload[5] = if primary_left { 0x20 } else { 0x00 };
        payload[6] = (other << 4) | (primary & 0x0F);
        payload[7] = (flags << 4) | (case & 0x0F);
        payload
    }

    #[test]
    fn airpods_max_offsets_only_the_headphones_battery() {
        for model in super::AIRPODS_MAX_MODELS {
            let mut payload = packet(false, 6, 0, 0, 0b001);
            payload[1..3].copy_from_slice(&[0x19, 0x01]);
            payload[3..5].copy_from_slice(&model.to_le_bytes());
            let reading = parse_apple_continuity(&payload).expect("AirPods Max battery report");
            assert_eq!(reading.aggregate(), Some(65));
            assert!(reading.left_charging);
            assert!(reading.single_battery);
            assert_eq!((reading.right, reading.case), (None, None));
            payload[6] = 0x90;
            payload[7] = 0x20;
            let reading =
                parse_apple_continuity(&payload).expect("AirPods Max alternate battery slot");
            assert_eq!(reading.aggregate(), Some(95));
            assert!(reading.left_charging);
            payload[6] = 0x0A;
            assert_eq!(
                parse_apple_continuity(&payload).and_then(|r| r.aggregate()),
                Some(100)
            );
            payload[6] = 0xFF;
            assert_eq!(parse_apple_continuity(&payload), None);
        }
    }

    #[test]
    fn nibble_maps_to_percent() {
        assert_eq!(nibble_to_percent(0), Some(0));
        assert_eq!(nibble_to_percent(5), Some(50));
        assert_eq!(nibble_to_percent(9), Some(90));
        // Apple 用 10 表示满电，10 以上按 100% 报。
        assert_eq!(nibble_to_percent(10), Some(100));
        assert_eq!(nibble_to_percent(14), Some(100));
        // 15 是未知，不是 150%。
        assert_eq!(nibble_to_percent(15), None);
    }

    #[test]
    fn left_primary_ear_maps_to_left_slot() {
        let reading = parse_apple_continuity(&packet(true, 8, 6, 10, 0)).unwrap();
        assert_eq!(reading.left, Some(80));
        assert_eq!(reading.right, Some(60));
        assert_eq!(reading.case, Some(100));
    }

    #[test]
    fn right_primary_ear_swaps_slots() {
        let reading = parse_apple_continuity(&packet(false, 8, 6, 10, 0)).unwrap();
        assert_eq!(reading.left, Some(60));
        assert_eq!(reading.right, Some(80));
    }

    #[test]
    fn charging_flags_are_read_from_high_nibble() {
        let reading = parse_apple_continuity(&packet(true, 8, 8, 10, 0b101)).unwrap();
        assert!(reading.left_charging);
        assert!(!reading.right_charging);
        assert!(reading.case_charging);

        let reading = parse_apple_continuity(&packet(true, 8, 8, 10, 0b010)).unwrap();
        assert!(!reading.left_charging);
        assert!(reading.right_charging);
        assert!(!reading.case_charging);
    }

    #[test]
    fn unknown_nibble_becomes_none_not_zero() {
        let reading = parse_apple_continuity(&packet(true, 15, 6, 15, 0)).unwrap();
        assert_eq!(reading.left, None);
        assert_eq!(reading.right, Some(60));
        assert_eq!(reading.case, None);
        // 聚合时退到能读到的那只。
        assert_eq!(reading.aggregate(), Some(60));
    }

    #[test]
    fn aggregate_takes_the_lower_ear() {
        assert_eq!(
            TwsReading {
                left: Some(80),
                right: Some(60),
                ..Default::default()
            }
            .aggregate(),
            Some(60)
        );
        assert_eq!(TwsReading::default().aggregate(), None);
    }

    #[test]
    fn wrong_type_or_short_payload_is_rejected() {
        let mut payload = packet(true, 8, 6, 10, 0);
        payload[0] = 0x06;
        assert!(parse_apple_continuity(&payload).is_none());
        assert!(parse_apple_continuity(&[0x07, 0, 0]).is_none());
    }

    #[test]
    fn aep_id_mac_parser_extracts_the_device_mac_after_the_dash() {
        assert_eq!(
            mac_of_aep_id("BluetoothLE#BluetoothLE0A:1B:2C:3D:4E:5F-66:77:88:99:AA:BB"),
            Some("66778899AABB".to_string())
        );
        assert_eq!(
            mac_of_aep_id("BluetoothLE#BluetoothLE00:11:22:33:44:55-abcdef"),
            None,
            "a trailing non-MAC segment is not the device MAC"
        );
        assert_eq!(
            mac_of_aep_id("BluetoothLE#BluetoothLE00:11:22:33:44:55-1a:2b:3c:4d:5e:6f-extra"),
            Some("1A2B3C4D5E6F".to_string()),
            "the address right after the adapter dash is read as 17 chars"
        );
        assert_eq!(mac_of_aep_id("not-a-device-id"), None);
        assert_eq!(mac_of_aep_id("BluetoothLEDevice#"), None);
    }
}
