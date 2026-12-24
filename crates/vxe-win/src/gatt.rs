//! GATT Battery Service（`0x180F` / `0x2A19`）直读通道。
//!
//! Windows 只在设备主动上报时才会把电量复制到 PnP 属性；很多 BLE 鼠标/手柄有标准
//! 电池服务但从不上报，只有直读 GATT 才拿得到。
//!
//! GATT 连接建立慢（秒级），不适合放进「每次刷新现读」的路径，所以做成后台常驻
//! 组件：自己按 15 秒轮询、缓存结果，刷新只读缓存。
//!
//! 只读：只发 `ReadValue`，**不订阅 Notify**（订阅会让设备持续推包，更耗电）。
//!
//! 阻塞等待用轮询 `IAsyncOperation::Status()` 实现——`windows-future` 0.3.2 没有
//! 公开阻塞 `get()`，提供 `set_completed` 的 `Async` trait 也没 `pub use`，
//! 但 `Status()` / `GetResults()` 是 `IAsyncOperation` 上的公开方法，够用了。

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::BluetoothCacheMode;
use windows::Devices::Bluetooth::GenericAttributeProfile::GattCommunicationStatus;
use windows::Devices::Enumeration::DeviceInformation;
use windows::Storage::Streams::DataReader;
use windows::core::{GUID, HSTRING};
use windows_future::{AsyncStatus, IAsyncOperation};

pub const PROFILE_ID: &str = "gatt";
pub const LINK: &str = "蓝牙";
pub const LABEL: &str = "GATT 电池服务电量";

/// Battery Service `0x180F`。
const BATTERY_SERVICE: GUID = GUID::from_u128(0x0000180F_0000_1000_8000_00805F9B34FB);
/// Battery Level Characteristic `0x2A19`。
const BATTERY_LEVEL: GUID = GUID::from_u128(0x00002A19_0000_1000_8000_00805F9B34FB);
/// 后台轮询间隔；电量变化慢，15 秒足够，比 3 秒省电得多。
const POLL_INTERVAL: Duration = Duration::from_secs(15);
/// 缓存超过这个时间没更新就丢弃（设备走开或断开）。
const STALE_AFTER: Duration = Duration::from_secs(120);
/// 单次 WinRT 操作最多等 5 秒（GATT 读单次超时按惯例 5s）。
const OPERATION_TIMEOUT: Duration = Duration::from_secs(5);
/// 轮询间隔；太短会白烧 CPU，太长会拖慢读取。
const POLL_TICK: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GattDevice {
    /// 蓝牙 MAC（12 位十六进制），作为稳定身份键。
    pub addr: String,
    pub label: String,
    pub level: u8,
}

struct Entry {
    level: u8,
    label: String,
    at: Instant,
}

static CACHE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, Entry>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_cache() -> std::sync::MutexGuard<'static, HashMap<String, Entry>> {
    cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 蓝牙地址 → 12 位十六进制 MAC。短地址必须补零，否则去重键会撞。
fn mac_of(address: u64) -> String {
    format!("{address:012X}")
}

/// 阻塞等一个 WinRT 异步操作完成；超时、取消或出错都返回 `None`。
fn block_on<T: windows::core::RuntimeType + 'static>(op: &IAsyncOperation<T>) -> Option<T> {
    let deadline = Instant::now() + OPERATION_TIMEOUT;
    loop {
        match op.Status().ok()? {
            AsyncStatus::Completed => return op.GetResults().ok(),
            AsyncStatus::Started => {
                if Instant::now() >= deadline {
                    // 超时后主动取消，避免操作挂在后台占着连接。
                    let _ = op.Cancel();
                    return None;
                }
                std::thread::sleep(POLL_TICK);
            }
            // Canceled / Error
            _ => return None,
        }
    }
}

/// `IBuffer` → 字节。
fn buffer_bytes(buffer: &windows::Storage::Streams::IBuffer) -> Option<Vec<u8>> {
    let reader = DataReader::FromBuffer(buffer).ok()?;
    let len = reader.UnconsumedBufferLength().ok()? as usize;
    let mut bytes = vec![0u8; len];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

/// 读一只 BLE 设备的电池电量；没有电池服务或读失败返回 `None`。
fn read_device(device_id: &HSTRING) -> Option<(u64, u8, String)> {
    use windows::Devices::Bluetooth::BluetoothLEDevice;

    let from_id = BluetoothLEDevice::FromIdAsync(device_id).ok()?;
    let device = block_on(&from_id)?;
    let address = device.BluetoothAddress().ok()?;
    let label = device
        .Name()
        .ok()
        .map(|name| name.to_string())
        .unwrap_or_default();

    // Uncached：拿到的是设备当前值，不是 Windows 缓存的陈旧值。
    let services_op = device
        .GetGattServicesForUuidWithCacheModeAsync(BATTERY_SERVICE, BluetoothCacheMode::Uncached)
        .ok()?;
    let services = block_on(&services_op)?;
    if services.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }

    for service in services.Services().ok()?.into_iter() {
        let Ok(characteristics) = service.GetAllCharacteristics() else {
            continue;
        };
        for characteristic in characteristics.into_iter() {
            if characteristic.Uuid().ok()? != BATTERY_LEVEL {
                continue;
            }
            let read_op = characteristic
                .ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)
                .ok()?;
            let result = block_on(&read_op)?;
            if result.Status().ok()? != GattCommunicationStatus::Success {
                continue;
            }
            let bytes = buffer_bytes(&result.Value().ok()?)?;
            let level = *bytes.first()?;
            if level > 100 {
                continue;
            }
            return Some((address, level, label));
        }
    }
    None
}

/// One endpoint may be reachable through several Windows enumeration surfaces.
#[derive(Default)]
struct CandidateIds {
    addresses: Vec<u64>,
    address_keys: HashSet<u64>,
    ids: Vec<HSTRING>,
    id_keys: HashSet<String>,
}

impl CandidateIds {
    fn push_address(&mut self, address: u64) -> bool {
        if self.address_keys.insert(address) {
            self.addresses.push(address);
            true
        } else {
            false
        }
    }

    fn push_id(&mut self, id: impl Into<HSTRING>) -> bool {
        let id = id.into();
        if self.id_keys.insert(id.to_string().to_lowercase()) {
            self.ids.push(id);
            true
        } else {
            false
        }
    }
}

/// Merge device IDs from the PnP/known-device and BLE endpoint/interface surfaces.
fn candidate_ids() -> CandidateIds {
    use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothLEDevice};

    let mut found = CandidateIds::default();
    for (addr, _) in crate::bt::present_addrs() {
        if let Ok(address) = u64::from_str_radix(&addr, 16) {
            found.push_address(address);
            if let Ok(selector) = BluetoothLEDevice::GetDeviceSelectorFromBluetoothAddress(address)
                && let Ok(operation) = DeviceInformation::FindAllAsyncAqsFilter(&selector)
                && let Some(infos) = block_on(&operation)
            {
                for info in infos.into_iter() {
                    if let Ok(id) = info.Id() {
                        found.push_id(id);
                    }
                }
            }
        }
    }
    let selectors = [
        BluetoothLEDevice::GetDeviceSelector().ok(),
        BluetoothLEDevice::GetDeviceSelectorFromPairingState(true).ok(),
        BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(
            BluetoothConnectionStatus::Connected,
        )
        .ok(),
    ];
    for selector in selectors.into_iter().flatten() {
        let Ok(operation) = DeviceInformation::FindAllAsyncAqsFilter(&selector) else {
            continue;
        };
        let Some(infos) = block_on(&operation) else {
            continue;
        };
        for info in infos.into_iter() {
            if let Ok(id) = info.Id() {
                found.push_id(id);
            }
        }
    }
    // Interface GUIDs select the BLE device interface class directly; DeviceClass has no
    // DeviceInterface variant in WinRT.
    let interface_selector = HSTRING::from(
        "System.Devices.InterfaceClassGuid:=\"{781aee18-7733-4ce4-add0-91f41c67b592}\" AND System.Devices.InterfaceEnabled:=System.StructuredQueryType.Boolean#True",
    );
    if let Ok(operation) = DeviceInformation::FindAllAsyncAqsFilter(&interface_selector)
        && let Some(infos) = block_on(&operation)
    {
        for info in infos.into_iter() {
            let Ok(id) = info.Id() else { continue };
            let text = id.to_string();
            if text.contains("BTHLEDevice") || text.contains("{0000180f-") {
                found.push_id(id);
            }
        }
    }
    found
}

/// Read each discovered device once per polling round, keyed by its Bluetooth MAC.
fn scan_once() {
    let candidates = candidate_ids();
    let mut seen = HashSet::new();
    for (addr, _) in crate::bt::present_addrs() {
        if let Ok(address) = u64::from_str_radix(&addr, 16) {
            seen.insert(address);
        }
    }
    let ids = candidates.ids;
    for id in ids {
        if let Some((address, level, label)) = read_device(&id)
            && seen.insert(address)
        {
            lock_cache().insert(
                mac_of(address),
                Entry {
                    level,
                    label,
                    at: Instant::now(),
                },
            );
        }
    }
}

static POLLER: crate::poller::Poller = crate::poller::Poller::new();

/// 起后台轮询线程；重复调用是幂等的。
pub fn start() {
    POLLER.start("gatt-poll", POLL_INTERVAL, scan_once);
}

/// 停止后台轮询线程（配置不再需要 GATT 时调用）；之后可被 [`start`] 重新拉起。
pub fn stop() {
    POLLER.stop();
}

/// 缓存里未过期的 GATT 电量读数。
pub fn read_all() -> Vec<GattDevice> {
    let mut guard = lock_cache();
    let now = Instant::now();
    guard.retain(|_, entry| now.duration_since(entry.at) < STALE_AFTER);
    guard
        .iter()
        .map(|(addr, entry)| GattDevice {
            addr: addr.clone(),
            label: entry.label.clone(),
            level: entry.level,
        })
        .collect()
}

/// 诊断用：只读取后台 GATT 轮询缓存中的目标 MAC 结果（系统通道不伪造帧）。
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
    if let Some(device) = read_all()
        .into_iter()
        .find(|device| device.addr.eq_ignore_ascii_case(&want))
    {
        return TargetProbe::present(
            Ok(Some((device.level, false))),
            format!(
                "GATT 后台轮询缓存（15 s）命中：电量 {}%（{}）；直读 ReadValue，无原始收发帧记录",
                device.level, device.label
            ),
        );
    }
    TargetProbe::offline(
        "GATT 后台轮询缓存未命中该 MAC（缓存 120 s 过期；可能设备离线/未连接/蓝牙栈尚未刷新）",
    )
}

#[cfg(test)]
mod tests {
    use super::{
        BATTERY_LEVEL, BATTERY_SERVICE, CandidateIds, POLL_INTERVAL, PROFILE_ID, STALE_AFTER,
        mac_of,
    };
    use std::time::Duration;

    #[test]
    fn discovery_deduplicates_addresses_and_endpoint_ids_independently() {
        let mut found = CandidateIds::default();
        assert!(found.push_address(0xAABBCCDDEEFF));
        assert!(!found.push_address(0xAABBCCDDEEFF));
        assert!(found.push_id("BLE\\DEV_AABBCCDDEEFF"));
        assert!(!found.push_id("ble\\dev_aabbccddeeff"));
        assert!(found.push_id("BLE\\DEV_112233445566"));
        assert_eq!(found.addresses, vec![0xAABBCCDDEEFF]);
        assert_eq!(found.ids.len(), 2);
    }

    #[test]
    fn profile_id_matches_the_core_constant_contract() {
        assert_eq!(PROFILE_ID, "gatt");
    }

    #[test]
    fn battery_uuids_match_the_bluetooth_sig_base() {
        // 16 位 UUID 嵌在 Bluetooth Base UUID（0000xxxx-0000-1000-8000-00805F9B34FB）里。
        assert_eq!(
            BATTERY_SERVICE.to_u128(),
            0x0000180F_0000_1000_8000_00805F9B34FB
        );
        assert_eq!(
            BATTERY_LEVEL.to_u128(),
            0x00002A19_0000_1000_8000_00805F9B34FB
        );
    }

    #[test]
    fn mac_is_twelve_hex_digits() {
        assert_eq!(mac_of(0xAABBCCDDEEFF), "AABBCCDDEEFF");
        // 小地址也要补满 12 位，否则去重键会撞。
        assert_eq!(mac_of(0x1), "000000000001");
    }

    #[test]
    fn poll_interval_stays_well_above_the_three_second_floor() {
        // 3 秒是协议允许的下限，但每次读都会唤醒设备；15 秒是省电与时效的折中。
        assert!(POLL_INTERVAL >= Duration::from_secs(15));
        assert!(STALE_AFTER > POLL_INTERVAL);
    }
}
