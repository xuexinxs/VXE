use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Map;

use vxe_core::battery::{self, DeviceSpec, models, profiles};
use vxe_core::config;

use crate::hidpp::{BlockedReason, HidppDiagOutcome};
use crate::util::{clean_device_label, is_garbled};
use crate::{bt, hid, xinput};

/// 一次扫描里选出的协议；`ambiguous` = 同 VID/PID 多品牌且型号码没读出来，
/// 协议仍可用，但名字不能冒用某个品牌。
struct ProfilePick<'a> {
    profile: &'a profiles::Profile,
    ambiguous: bool,
    model_code: Option<u16>,
}

/// 同 VID/PID 被多颗公版接收器共用时（`3554:FA09` 的凌豹 K98 / 狼蛛 F99 /
/// 迈丛 G75 / LEOBOG），先按会话 ACK 型号码分流；读不到型号就退回中性命名。
fn cross_vendor(exact: &[&profiles::Profile]) -> bool {
    exact
        .first()
        .is_some_and(|first| exact.iter().any(|profile| profile.vendor != first.vendor))
}

fn pick_profile<'a>(
    device: &hid::HidDevice,
    table: &'a std::collections::HashMap<String, profiles::Profile>,
) -> Option<ProfilePick<'a>> {
    let exact = profiles::exact_matches(&device.vid, &device.pid, "", table);
    if exact.len() > 1 && exact.iter().any(|profile| profile.model_code.is_some()) {
        let code = model_code_for(&device.vid, &device.pid, &device.instance);
        if let Some(model) = code
            && let Some(profile) = exact
                .iter()
                .copied()
                .find(|profile| profile.model_code == Some(model))
        {
            return Some(ProfilePick {
                profile,
                ambiguous: false,
                model_code: Some(model),
            });
        }
        return profiles::for_ids(&device.vid, &device.pid, "", table).map(|profile| ProfilePick {
            profile,
            ambiguous: true,
            model_code: code,
        });
    }
    // 同 VID/PID 跨品牌但无型号码：协议相同也只用中性名，不冒用某个品牌。
    if exact.len() > 1 && cross_vendor(&exact) {
        let code = model_code_for(&device.vid, &device.pid, &device.instance);
        return profiles::for_ids(&device.vid, &device.pid, "", table).map(|profile| ProfilePick {
            profile,
            ambiguous: true,
            model_code: code,
        });
    }
    // 同品牌共用 PID 但落在不同界面（如 3837:4042 的 Gmouse FF01:0010 与 0x4D FF01:0001）：
    // 按当前接口 usage 选唯一匹配协议，避免字典序让其中一方被顶掉。
    if exact.len() > 1 {
        let matched: Vec<&profiles::Profile> = exact
            .iter()
            .copied()
            .filter(|profile| profile_matches_interface(profile, device))
            .collect();
        if matched.len() == 1 {
            return Some(ProfilePick {
                profile: matched[0],
                ambiguous: false,
                model_code: None,
            });
        }
    }
    profiles::for_ids(&device.vid, &device.pid, "", table).map(|profile| ProfilePick {
        profile,
        ambiguous: false,
        model_code: None,
    })
}

fn profile_matches_interface(profile: &profiles::Profile, device: &hid::HidDevice) -> bool {
    let rule = &profile.match_rule;
    if rule.ignore_usage_page {
        return true;
    }
    rule.usage_page == device.usage_page
        && rule.usage.is_none_or(|usage| usage == device.usage)
}

/// 已知不含电池的底座/灯控/伴生接口，扫描候选阶段直接忽略，
/// 避免它们因 VID 通配协议被列进「添加设备」并误报多设备共用。
const NON_BATTERY_ACCESSORY_IDS: &[(&str, &str)] = &[
    ("3837", "6008"), // 迈从 MCHOSE V9 Turbo+ 2.4G 接收器伴生灯效口
    ("3837", "1012"), // 迈从 MCHOSE MagDock 充电底座
    ("1532", "00A4"), // 雷蛇 Razer Mouse Dock Pro
    ("1532", "003F"), // 雷蛇 Razer Naga Epic Chroma 底座
];

fn is_non_battery_accessory(vid: &str, pid: &str) -> bool {
    let vid = vid.trim();
    let pid = pid.trim();
    NON_BATTERY_ACCESSORY_IDS
        .iter()
        .any(|(ignored_vid, ignored_pid)| {
            vid.eq_ignore_ascii_case(ignored_vid) && pid.eq_ignore_ascii_case(ignored_pid)
        })
}

/// 共用 VID:PID 的候选型号是否落到不同的读写协议上。
///
/// 协议等价（如 0C45:FEFE 的 eweadn-x87 与 sonix-keyboard）不算冲突，
/// 仍可自动选第一个；真正不同的协议必须由用户显式挑型号。
fn protocol_conflict(
    candidates: &[&models::Model],
    table: &HashMap<String, profiles::Profile>,
) -> bool {
    if candidates.len() < 2 {
        return false;
    }
    let mut resolved = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let Some(profile) = table.get(&candidate.profile) else {
            return true;
        };
        resolved.push(profile);
    }
    resolved
        .windows(2)
        .any(|pair| !profiles::same_wire_protocol(pair[0], pair[1]))
}

fn wgi_matches(pads: &[crate::wgi::PadDevice], vid: &str, pid: &str) -> bool {
    let vid = vid.trim().to_uppercase();
    let pid = pid.trim().to_uppercase();
    !vid.is_empty()
        && !pid.is_empty()
        && pads.iter().any(|pad| {
            format!("{:04X}", pad.vendor_id) == vid && format!("{:04X}", pad.product_id) == pid
        })
}

/// 产品串乱码/不可读时回退到通用名；有可读厂商名时用「厂商 设备」。
fn device_fallback_label(manufacturer: &str, link: &str) -> String {
    if link == "蓝牙" {
        "蓝牙设备".to_string()
    } else {
        let manufacturer = clean_device_label(manufacturer, "");
        if manufacturer.is_empty() {
            "未知设备".to_string()
        } else {
            format!("{manufacturer} 设备")
        }
    }
}

fn bt_channel_priority(profile: &str) -> u8 {
    match profile {
        "rfcomm" => 4,
        "gatt" => 3,
        "bleadv" => 2,
        "bt-audio" => 1,
        _ => 5,
    }
}

fn merge_channel_rows(out: &mut Vec<DiscoveredDevice>, rows: Vec<DiscoveredDevice>) {
    for row in rows {
        let addr = row.bt_addr.trim().to_lowercase();
        if !addr.is_empty()
            && let Some(index) = out
                .iter()
                .position(|existing| existing.bt_addr.trim().to_lowercase() == addr)
        {
            if bt_channel_priority(&row.profile) > bt_channel_priority(&out[index].profile) {
                let color = out[index].color.clone();
                out[index] = row;
                out[index].color = color;
            }
            continue;
        }
        out.push(row);
    }
}

/// 跨品牌共用接收器的中性族名：不冒用某个品牌，也不回落到 VID:PID 占位。
const NEUTRAL_FAMILY_LABELS: &[(&str, &str, &str)] = &[
    ("05AC", "024F", "多品牌 2.4G 键盘（狼蛛 / 高斯 / 腹灵 等）"),
    ("093A", "522C", "多品牌 2.4G 鼠标（因科特 / 凌豹）"),
    ("093A", "622C", "多品牌 2.4G 鼠标（因科特 / 凌豹）"),
    ("0C45", "FEFE", "多品牌 2.4G 键盘（前行者 / 狼蛛等）"),
    ("248A", "5B49", "多品牌 2.4G 鼠标（凌豹 / Cosmic Byte）"),
    ("248A", "5B4A", "多品牌 2.4G 鼠标（凌豹 / Cosmic Byte）"),
    ("3151", "4011", "多品牌 2.4G 键盘（黑爵 / 腹灵 / 容源）"),
    ("320F", "5055", "多品牌 2.4G 键盘（WOB / ATK / 黑爵）"),
    ("320F", "5088", "多品牌 2.4G 键盘（WOB / VGN / 黑爵）"),
    ("3554", "F517", "多品牌 2.4G 鼠标（赛洛斯 / 前行者）"),
    ("3554", "F5D5", "多品牌 2.4G 鼠标（Kysona / 狼蛛等）"),
    ("3554", "FA09", "多品牌 2.4G 键盘（迈从 / 狼蛛 / RK）"),
    ("362D", "D028", "多品牌 2.4G 键鼠（贱驴 / SKN）"),
    ("362D", "D107", "京东京造 2.4G 鼠标（M5 / Link-KM）"),
    ("379A", "0CEF", "多品牌 2.4G 鼠标（HATOR / 凌豹）"),
    ("379A", "0CF0", "多品牌 2.4G 鼠标（HATOR / 凌豹）"),
    ("A8A5", "2255", "迈从 MCHOSE G3 / G7 系列鼠标"),
];

fn candidate_category(candidates: &[&models::Model]) -> &'static str {
    let mut icon = "";
    for candidate in candidates {
        let current = candidate.icon.trim();
        if current.is_empty() {
            continue;
        }
        if icon.is_empty() {
            icon = current;
        } else if !icon.eq_ignore_ascii_case(current) {
            return "设备";
        }
    }
    match icon.to_ascii_lowercase().as_str() {
        "mouse" => "鼠标",
        "keyboard" => "键盘",
        "headset" | "earbuds" => "耳机",
        "gamepad" => "手柄",
        _ => "设备",
    }
}

fn neutral_family_label(
    vid: &str,
    pid: &str,
    link: &str,
    candidates: &[&models::Model],
) -> String {
    let vid = vid.trim();
    let pid = pid.trim();
    if let Some((_, _, label)) = NEUTRAL_FAMILY_LABELS.iter().find(|(v, p, _)| {
        v.eq_ignore_ascii_case(vid) && p.eq_ignore_ascii_case(pid)
    }) {
        return (*label).to_owned();
    }
    if link.is_empty() || link == "2.4G" {
        format!("多品牌 2.4G {}", candidate_category(candidates))
    } else {
        format!("多品牌 {} {}", link, candidate_category(candidates))
    }
}

fn picked_label(
    pick: &ProfilePick<'_>,
    model_pick: &models::ModelPick<'_>,
    device: &hid::HidDevice,
) -> String {
    if pick.ambiguous {
        let link = if device.is_bluetooth {
            "蓝牙"
        } else {
            "2.4G"
        };
        return neutral_family_label(&device.vid, &device.pid, link, &model_pick.candidates);
    }
    let model = model_label(&pick.profile.label);
    if !model.is_empty() {
        model
    } else if device.product.is_empty() {
        format!("{}:{}", device.vid, device.pid)
    } else {
        clean_device_label(
            &device.product,
            &device_fallback_label(&device.manufacturer, ""),
        )
    }
}

/// 旧配置可能把「VID:PID 2.4G 键盘」这类中性标识存成名称。
fn neutral_label(label: &str, vid: &str, pid: &str) -> bool {
    let prefix = format!("{vid}:{pid}").to_lowercase();
    let trimmed = label.trim().to_lowercase();
    if prefix.len() <= 3 || !trimmed.starts_with(&prefix) {
        return false;
    }
    let rest = trimmed[prefix.len()..].trim();
    rest.is_empty()
        || [
            "2.4g", "蓝牙", "有线", "usb", "hid", "键盘", "鼠标", "耳机", "手柄", "设备",
        ]
        .iter()
        .any(|word| rest.starts_with(word))
}

/// 有已配置设备时谁的名字优先：手动名总是保留；中性名让位给醒后的真实型号。
fn known_label_wins(
    known: Option<&DeviceSpec>,
    detected: &str,
    vid: &str,
    pid: &str,
) -> bool {
    let Some(spec) = known else {
        return false;
    };
    !(neutral_label(&spec.label, vid, pid) && !neutral_label(detected, vid, pid))
}

/// 扫描结果与已配置设备匹配：唯一硬件（无线 PID 或有线 PID）直接复用配置；
/// 同硬件配置了多台时，只有型号明确且协议一致才复用。
fn configured_match<'a>(
    vid: &str,
    pid: &str,
    profile_id: &str,
    ambiguous: bool,
    instance: &str,
    model: &str,
    known: &'a [DeviceSpec],
) -> Option<&'a DeviceSpec> {
    let matches: Vec<&DeviceSpec> = known
        .iter()
        .filter(|spec| {
            spec.vid.eq_ignore_ascii_case(vid)
                && (spec.pid.eq_ignore_ascii_case(pid) || spec.wired_pid.eq_ignore_ascii_case(pid))
        })
        .collect();
    if let Some(spec) = matches.iter().copied().find(|spec| {
        !instance.is_empty()
            && spec.instance.eq_ignore_ascii_case(instance)
            && (model.is_empty() || spec.model.eq_ignore_ascii_case(model))
    }) {
        return Some(spec);
    }
    if let Some(spec) = matches.iter().copied().find(|spec| {
        !model.is_empty()
            && spec.model.eq_ignore_ascii_case(model)
            && (instance.is_empty() || spec.instance.is_empty())
    }) {
        return Some(spec);
    }
    match matches.as_slice() {
        [single] => {
            if instance.is_empty()
                || single.instance.is_empty()
                || single.instance.eq_ignore_ascii_case(instance)
            {
                Some(*single)
            } else {
                None
            }
        }
        _ if !ambiguous => matches.iter().copied().find(|spec| {
            spec.profile.eq_ignore_ascii_case(profile_id)
                && (instance.is_empty() || spec.instance.is_empty())
        }),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredDevice {
    pub id: String,
    pub label: String,
    pub vid: String,
    pub pid: String,
    pub wired_vid: String,
    pub wired_pid: String,
    #[serde(default)]
    pub wired_match: String,
    #[serde(default)]
    pub wireless_vid: String,
    #[serde(default)]
    pub wireless_pid: String,
    #[serde(default)]
    pub bt_match: String,
    pub link: String,
    pub bt_addr: String,
    pub icon: String,
    pub color: String,
    pub profile: String,
    pub profile_label: String,
    /// 识别出的型号 id；空 = 共用 ID 需要用户在添加窗选择。
    pub model: String,
    pub model_label: String,
    /// 扫描自动识别出的型号 id（旧配置覆盖前的产品串/身份码识别结果；空 = 未自动识别）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detected_model: String,
    /// 该 VID/PID 下的型号候选（添加窗下拉）。
    pub model_candidates: Vec<models::ModelChoice>,
    /// 共用 VID:PID 的候选型号是否对应不同的读写协议；false 时选第一个也安全。
    #[serde(default)]
    pub shared_conflict: bool,
    /// 接收器/设备实例键。
    pub instance: String,
    pub hit: bool,
    pub level: Option<u8>,
    pub charging: bool,
    /// 接口在场但读不到电量的原因（仅 HID++ 通道产生）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<BlockedReason>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DetectResult {
    pub ok: bool,
    pub text: String,
}

/// 公版接收器/身份码缓存：成功 5 分钟、失败 10 秒，避免每次扫描都等应答。
/// 键包含接收器实例，两个同 VID/PID 接收器不会串型号；主动扫描会清空全部条目。
type ModelCodeCache = Mutex<HashMap<(String, String, String), (Option<u16>, Instant)>>;

static MODEL_CODE_CACHE: LazyLock<ModelCodeCache> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn model_code_for(vid: &str, pid: &str, instance: &str) -> Option<u16> {
    let vid_key = vid.trim().to_ascii_uppercase();
    let pid_key = pid.trim().to_ascii_uppercase();
    let key = (vid_key.clone(), pid_key.clone(), instance.to_string());
    if let Ok(mut cache) = MODEL_CODE_CACHE.lock() {
        // Drop expired entries on every lookup so the cache stays bounded.
        cache.retain(|_, (code, at)| {
            let ttl = if code.is_some() {
                Duration::from_secs(300)
            } else {
                Duration::from_secs(10)
            };
            at.elapsed() < ttl
        });
        if let Some((code, _)) = cache.get(&key) {
            return *code;
        }
    }
    let code = read_model_identity_for(&vid_key, &pid_key, instance);
    if let Ok(mut cache) = MODEL_CODE_CACHE.lock() {
        cache.insert(key, (code, Instant::now()));
    }
    code
}

/// 按设备类型选择身份码读取方式（不经过缓存，供扫描与诊断重试复用）。
pub fn read_model_identity_for(vid: &str, pid: &str, instance: &str) -> Option<u16> {
    match (
        vid.trim().to_ascii_uppercase().as_str(),
        pid.trim().to_ascii_uppercase().as_str(),
    ) {
        // VXE R1 / V3 NK 的接收器：CompX 0x10 ReadCIDMID。
        ("373B", "10C9") => hid::read_compx_identity_for(vid, pid, instance),
        // CompX Split 25A7:FA7B/FA7C：0x01 身份回包 [10..12] 区分 AJ199 / Pantera Pro。
        ("25A7", "FA7B" | "FA7C") => hid::read_compx_split_identity_for(vid, pid, instance)
            .map(compx_split_identity_code),
        // 迈从 G98 V3 / K87 V3 键盘：0x4D/0x0900 回包内的配对本体 PID。
        ("3837", "1015") => hid::read_mchose_paired_pid_for(vid, pid, instance),
        _ => hid::read_model_code_for(vid, pid, instance),
    }
}

fn compx_split_identity_code(identity: (u8, u8)) -> u16 {
    u16::from_be_bytes([identity.0, identity.1])
}

/// 候选型号无法唯一确定：不能套用默认第一个候选，必须由用户手选。
fn unresolved_model_pick(pick: &models::ModelPick<'_>) -> bool {
    pick.selected.is_none() && pick.candidates.len() > 1
}

/// 候选型号靠协议身份码/型号码/产品串区分但尚未解析出唯一型号：尝试读型号码。
fn unresolved_identity_pick(pick: &models::ModelPick<'_>) -> bool {
    unresolved_model_pick(pick)
        && pick.candidates.iter().any(|model| {
            model.model_code.is_some()
                || !model.identity_codes.is_empty()
                || model.products.iter().any(|pattern| !pattern.trim().is_empty())
        })
}

/// 扫描阶段日志：写在 exe 同级 `scan.log`，与便携目录保持一致。
/// 超过上限先清空，只保留最近一段扫描记录。
fn scan_log(line: &str) {
    use std::io::Write as _;
    use std::sync::Mutex;
    const SCAN_LOG_MAX_BYTES: u64 = 256 * 1024;
    static LOG: Mutex<Option<(std::path::PathBuf, std::fs::File, u64)>> = Mutex::new(None);
    let dir = config::program_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("scan.log");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let line = format!("{stamp} {line}\n");
    let mut guard = LOG.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let needs_open = match guard.as_ref() {
        Some((cached_path, _, size)) => {
            *cached_path != path || *size + line.len() as u64 > SCAN_LOG_MAX_BYTES
        }
        None => true,
    };
    if needs_open {
        *guard = None;
        let truncate = std::fs::metadata(&path)
            .is_ok_and(|meta| meta.len() + line.len() as u64 > SCAN_LOG_MAX_BYTES);
        let mut options = std::fs::OpenOptions::new();
        options.create(true).write(true);
        if truncate {
            options.truncate(true);
        } else {
            options.append(true);
        }
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(_) => return,
        };
        let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        *guard = Some((path, file, size));
    }
    if let Some((_, file, size)) = guard.as_mut()
        && file.write_all(line.as_bytes()).is_ok()
    {
        *size += line.len() as u64;
    } else {
        *guard = None;
    }
}

thread_local! {
    /// Cancellation flag of the enclosing `timed()` task (scoped to its thread).
    static SCAN_CANCEL: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// True once the enclosing `timed()` budget ran out (thread-local; false outside).
pub(crate) fn scan_should_abort() -> bool {
    SCAN_CANCEL.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    })
}

/// 在独立线程里跑一个可能阻塞的系统枚举；超时返回默认值并通知任务取消，
/// 绝不让扫描无限等。
fn timed<T: Default + Send + 'static>(
    label: &str,
    timeout: Duration,
    task: impl FnOnce() -> T + Send + 'static,
) -> T {
    static INFLIGHT: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);
    const MAX_INFLIGHT: usize = 8;
    struct Permit;
    impl Drop for Permit {
        fn drop(&mut self) {
            INFLIGHT.fetch_sub(1, Ordering::Relaxed);
        }
    }
    let reserved = INFLIGHT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
            (count < MAX_INFLIGHT).then_some(count + 1)
        })
        .is_ok();
    if !reserved {
        scan_log(&format!("{label}: busy (skipped)"));
        return T::default();
    }
    let start = Instant::now();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name(format!("vxe-scan-{label}"))
        .spawn(move || {
            let _permit = Permit;
            SCAN_CANCEL.with(|slot| *slot.borrow_mut() = Some(worker_cancel));
            let _ = tx.send(task());
        });
    if spawned.is_err() {
        INFLIGHT.fetch_sub(1, Ordering::Relaxed);
        scan_log(&format!("{label}: spawn failed"));
        return T::default();
    }
    match rx.recv_timeout(timeout) {
        Ok(value) => {
            scan_log(&format!("{label}: {} ms", start.elapsed().as_millis()));
            value
        }
        Err(_) => {
            cancel.store(true, Ordering::Relaxed);
            scan_log(&format!(
                "{label}: timeout after {} ms",
                timeout.as_millis()
            ));
            T::default()
        }
    }
}

/// 用户主动扫描时清空身份码/型号码缓存：重新配对或设备刚唤醒时，
/// 上一次的结果（含成功）不应继续挡住这次重新读取。
fn clear_model_codes() {
    if let Ok(mut cache) = MODEL_CODE_CACHE.lock() {
        cache.clear();
    }
}

/// 添加窗同轮扫描的结果（设备列表 + 型号目录）。
pub struct ScanBatch {
    pub devices: Vec<DiscoveredDevice>,
    pub models: Vec<models::ModelChoice>,
}

/// 每轮重新读取外置协议；不把目录或覆盖结果放进跨轮缓存。
pub fn scan_batch(dirs: &[PathBuf], known: &[DeviceSpec]) -> ScanBatch {
    clear_model_codes();
    let scan_start = Instant::now();
    let (table, model_table) = load_scan_tables(dirs);
    let devices = scan_with_tables(&table, &model_table, known, scan_start);
    let models = model_catalog_choices(&model_table);
    ScanBatch { devices, models }
}

fn load_scan_tables(
    dirs: &[PathBuf],
) -> (
    HashMap<String, profiles::Profile>,
    HashMap<String, models::Model>,
) {
    let (table, errors) = profiles::load(dirs);
    if !errors.is_empty() {
        profiles::log_errors(config::app_dir(), &errors);
    }
    let model_table = models::load(&table);
    (table, model_table)
}

/// 添加窗写入配置的连接元数据：有线 VID/PID、名称匹配、无线接收器、蓝牙关键词。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ConnectionFields {
    wired_vid: String,
    wired_pid: String,
    wired_match: String,
    wireless_vid: String,
    wireless_pid: String,
    bt_match: String,
}

fn known_id_matches(known: &profiles::KnownId, vid: &str, pid: &str) -> bool {
    known.vid.eq_ignore_ascii_case(vid)
        && (known.pid.eq_ignore_ascii_case(pid) || known.wired_pid.eq_ignore_ascii_case(pid))
}

/// 命中该 VID:PID 的 known_ids 条目给出 wired_pid；其余连接字段取所选型号元数据。
fn connection_fields(
    model: Option<&models::Model>,
    profile: &profiles::Profile,
    vid: &str,
    pid: &str,
) -> ConnectionFields {
    let wired_pid = model
        .and_then(|model| {
            model
                .known_ids
                .iter()
                .find(|known| known_id_matches(known, vid, pid))
        })
        .or_else(|| {
            profile
                .known_ids
                .iter()
                .find(|known| known_id_matches(known, vid, pid))
        })
        .map(|known| known.wired_pid.clone())
        .unwrap_or_default();
    let from_model = |pick: fn(&models::Model) -> &String| {
        model.map(pick).cloned().unwrap_or_default()
    };
    ConnectionFields {
        wired_vid: from_model(|model| &model.wired_vid),
        wired_pid,
        wired_match: from_model(|model| &model.wired_match),
        wireless_vid: from_model(|model| &model.wireless_vid),
        wireless_pid: from_model(|model| &model.wireless_pid),
        bt_match: from_model(|model| &model.bt_match),
    }
}

/// ROG Harpe USB（1A92）与 Omni（1A94/1ACE）同时在位时只保留一张卡，优先 USB 实时读数。
fn dedup_harpe_single_card(rows: &mut Vec<DiscoveredDevice>) {
    let has_model = |rows: &[DiscoveredDevice], pid: &str| {
        rows.iter().any(|row| {
            row.model.eq_ignore_ascii_case("rog-harpe-ace-aim-lab")
                && row.pid.eq_ignore_ascii_case(pid)
        })
    };
    if has_model(rows, "1A92") && has_model(rows, "1ACE") {
        rows.retain(|row| {
            !(row.model.eq_ignore_ascii_case("rog-harpe-ace-aim-lab")
                && row.pid.eq_ignore_ascii_case("1ACE"))
        });
    }
}

fn dedup_areson_split_rows(rows: &mut Vec<DiscoveredDevice>) {
    let cable: Vec<(String, String)> = rows
        .iter()
        .filter(|row| row.vid.eq_ignore_ascii_case("25A7") && row.pid.eq_ignore_ascii_case("FA7B"))
        .map(|row| (row.model.clone(), row.label.clone()))
        .collect();
    if cable.is_empty() {
        return;
    }
    let named = |model: &str| {
        model.eq_ignore_ascii_case("ajazz-aj199") || model.eq_ignore_ascii_case("fallen-pantera-pro")
    };
    rows.retain(|row| {
        if !(row.vid.eq_ignore_ascii_case("25A7") && row.pid.eq_ignore_ascii_case("FA7C")) {
            return true;
        }
        !cable.iter().any(|(model, label)| {
            (named(model) && model.eq_ignore_ascii_case(&row.model))
                || (!named(model) && !named(&row.model) && (label == &row.label || model == &row.model))
        })
    });
}

fn scan_with_tables(
    table: &HashMap<String, profiles::Profile>,
    model_table: &HashMap<String, models::Model>,
    known: &[DeviceSpec],
    scan_start: Instant,
) -> Vec<DiscoveredDevice> {
    // 添加页要能发现 GATT / BLE 广播 / RFCOMM 设备：先拉起三路后台轮询并保留一段时间，
    // 期间设备刷新里的 stop 不会中断扫描缓存；保留期过后自动停止。
    let retain = Duration::from_secs(120);
    crate::gatt::start();
    crate::gatt::retain(retain);
    crate::bleadv::start();
    crate::bleadv::retain(retain);
    crate::rfcomm::start();
    crate::rfcomm::retain(retain);
    let mut out = Vec::new();
    let mut used = HashSet::new();
    // 扫描只列设备：HID/蓝牙/手柄并行枚举，各自套硬超时；驱动卡住时宁可少列几台，
    // 也不能让添加窗一直停在「正在扫描」。耗时写 exe 同级 scan.log。
    let (hid_devices, bt_devices, xinput_devices, wgi_devices) = std::thread::scope(|scope| {
        let hid = scope.spawn(|| {
            timed("hid", Duration::from_secs(5), || {
                hid::list_hid_detailed(true)
            })
        });
        let bt = scope.spawn(|| timed("bt", Duration::from_secs(2), bt::read_all));
        let xinput = scope.spawn(|| timed("xinput", Duration::from_secs(1), xinput::read_all));
        let wgi = scope.spawn(|| timed("wgi", Duration::from_secs(1), crate::wgi::read_all));
        (
            hid.join().unwrap_or_default(),
            bt.join().unwrap_or_default(),
            xinput.join().unwrap_or_default(),
            wgi.join().unwrap_or_default(),
        )
    });
    for device in &hid_devices {
        if device.usage_page >= 0xFF00 {
            scan_log(&format!(
                "hid-present {}:{} usage {:04X}:{:04X}",
                device.vid, device.pid, device.usage_page, device.usage
            ));
        }
    }
    // ROG Omni/SpeedNova 接收器：配对表读出下游设备后按型号逐台列出。
    let rog = crate::rog::discover(&hid_devices);
    for (offset, row) in rog.rows.iter().enumerate() {
        let Some(model) = model_table.get(row.model.model_id) else {
            continue;
        };
        let profile_label = table
            .get(row.profile)
            .map(|profile| profile.label.clone())
            .unwrap_or_default();
        let known_spec = known.iter().find(|spec| {
            spec.vid.eq_ignore_ascii_case("0B05")
                && spec.pid.eq_ignore_ascii_case(row.receiver_pid)
                && (spec.instance.is_empty()
                    || spec.instance.eq_ignore_ascii_case(&row.instance))
                && (spec.model.is_empty() || spec.model.eq_ignore_ascii_case(&model.id))
        });
        let candidate_ids: Vec<&str> = if row.receiver_pid == crate::rog::OMNI_PID {
            crate::rog::candidates_for(row.model.kind)
        } else {
            vec![row.model.model_id]
        };
        let mut model_candidates: Vec<models::ModelChoice> = candidate_ids
            .into_iter()
            .filter_map(|id| model_table.get(id))
            .map(|candidate| {
                let mut choice = models::choice_for(candidate, "0B05", &row.receiver_pid);
                choice.profile = row.profile.to_string();
                choice
            })
            .collect();
        model_candidates.sort_by(|a, b| a.label.cmp(&b.label));
        let base_id = format!(
            "0b05{}-{}",
            row.receiver_pid.to_ascii_lowercase(),
            model.id.to_lowercase()
        );
        let base_id = known_spec
            .map(|spec| spec.id.as_str())
            .filter(|id| !id.is_empty())
            .unwrap_or(&base_id);
        let id = unique_id(base_id, &mut used);
        let label = known_spec
            .map(|spec| spec.label.clone())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| model.label.clone());
        let icon = known_spec
            .map(|spec| spec.icon.clone())
            .filter(|icon| !icon.is_empty())
            .unwrap_or_else(|| model.icon.clone());
        let link = known_spec
            .map(|spec| spec.link.clone())
            .filter(|link| !link.is_empty())
            .unwrap_or_else(|| model.link.clone());
        out.push(DiscoveredDevice {
            id,
            label,
            vid: "0B05".to_string(),
            pid: row.receiver_pid.to_string(),
            wired_vid: String::new(),
            wired_pid: String::new(),
            wired_match: String::new(),
            wireless_vid: String::new(),
            wireless_pid: String::new(),
            bt_match: String::new(),
            link,
            bt_addr: String::new(),
            icon,
            color: config::PALETTE[offset % config::PALETTE.len()].to_string(),
            profile: row.profile.to_string(),
            profile_label,
            model: model.id.clone(),
            model_label: model.label.clone(),
            detected_model: String::new(),
            model_candidates,
            shared_conflict: false,
            instance: row.instance.clone(),
            hit: true,
            level: None,
            charging: false,
            blocked: None,
        });
    }
    let rog_handled = rog.handled;

    // Discovery: vendor pages plus the standard pages Bluetooth HID devices
    // expose (mouse/keyboard/battery); read-only fallback so BT collections appear.
    for (index, device) in hid_devices.into_iter().enumerate() {
        if device.vid.eq_ignore_ascii_case(crate::rog::VID)
            && (device.pid.eq_ignore_ascii_case(crate::rog::OMNI_PID)
                || device
                    .pid
                    .eq_ignore_ascii_case(crate::rog::SPEEDNOVA_PID))
            && rog_handled.contains(&device.instance.to_ascii_lowercase())
        {
            continue;
        }
        if device.vid.is_empty() || device.pid.is_empty() {
            continue;
        }
        if device.is_bluetooth && wgi_matches(&wgi_devices, &device.vid, &device.pid) {
            continue;
        }
        if is_non_battery_accessory(&device.vid, &device.pid) {
            continue;
        }
        if !is_hid_candidate(&device, table) {
            continue;
        }
        let key = format!(
            "{}:{}:{}:{}",
            device.vid, device.pid, device.is_bluetooth, device.instance
        );
        if !used.insert(key) {
            continue;
        }
        let link = if device.is_bluetooth {
            "蓝牙"
        } else {
            "2.4G"
        };
        // 只列命中协议的候选：厂商页也被相机/集线器占用，不按协议过滤会刷出一堆无关行。
        // 注意不在这里读电量——睡眠设备每条要等数秒，会把添加窗的扫描拖到几十秒。
        let pick_start = Instant::now();
        let Some(pick) = pick_profile(&device, table) else {
            continue;
        };
        if wgi_matches(&wgi_devices, &device.vid, &device.pid)
            && ((device.usage_page == 0x0001 && device.usage == 0x0005) || {
                let label = pick.profile.label.to_lowercase();
                label.contains("手柄") || label.contains("gamepad") || label.contains("controller")
            })
        {
            continue;
        }
        let pick_ms = pick_start.elapsed().as_millis();
        if pick_ms > 250 {
            scan_log(&format!(
                "pick {}:{} took {pick_ms} ms",
                device.vid, device.pid
            ));
        }
        let profile = pick.profile;
        let mut model_pick = models::pick(
            &device.vid,
            &device.pid,
            "",
            pick.model_code,
            &device.product,
            model_table,
        );
        if pick.model_code.is_none()
            && unresolved_identity_pick(&model_pick)
            && let Some(code) = model_code_for(&device.vid, &device.pid, &device.instance)
        {
            model_pick = models::pick(
                &device.vid,
                &device.pid,
                "",
                Some(code),
                &device.product,
                model_table,
            );
        }
        let auto_model = model_pick.selected;
        let shared_conflict = protocol_conflict(&model_pick.candidates, table)
            || unresolved_model_pick(&model_pick);
        let auto_model_id = auto_model.map(|model| model.id.clone()).unwrap_or_default();
        // 已配置设备：按实例优先复用；实例路径变化时回退 VID:PID + 型号/协议。
        let known_spec = if device.is_bluetooth {
            None
        } else {
            configured_match(
                &device.vid,
                &device.pid,
                &profile.id,
                pick.ambiguous,
                &device.instance,
                &auto_model_id,
                known,
            )
        };
        let model_id = known_spec
            .and_then(|spec| (!spec.model.is_empty()).then(|| spec.model.clone()))
            .unwrap_or_else(|| auto_model_id.clone());
        let chosen_model = if model_id.is_empty() {
            auto_model
        } else {
            model_table.get(&model_id).or(auto_model)
        };
        let conn = connection_fields(chosen_model, profile, &device.vid, &device.pid);
        let detected_label = if let Some(model) = chosen_model {
            model.label.clone()
        } else if model_pick.ambiguous() && !pick.ambiguous {
            let profile_name = model_label(&pick.profile.label);
            if !profile_name.is_empty() {
                profile_name
            } else {
                neutral_family_label(
                    &device.vid,
                    &device.pid,
                    link,
                    &model_pick.candidates,
                )
            }
        } else {
            picked_label(&pick, &model_pick, &device)
        };
        let detected_label = clean_device_label(
            &detected_label,
            &device_fallback_label(&device.manufacturer, link),
        );
        let prefer_known = known_label_wins(
            known_spec,
            &detected_label,
            &device.vid,
            &device.pid,
        );
        let label = if prefer_known {
            known_spec
                .map(|spec| spec.label.clone())
                .unwrap_or(detected_label)
        } else {
            detected_label
        };
        let profile_id = known_spec
            .and_then(|spec| (!spec.profile.is_empty()).then(|| spec.profile.clone()))
            .or_else(|| chosen_model.map(|model| model.profile.clone()))
            .unwrap_or_else(|| profile.id.clone());
        let profile_label = table
            .get(&profile_id)
            .map(|entry| entry.label.clone())
            .unwrap_or_else(|| profile.label.clone());
        let default_icon = chosen_model
            .map(|model| model.icon.clone())
            .filter(|icon| !icon.is_empty())
            .unwrap_or_else(|| {
                guess_icon(
                    device.usage_page,
                    device.usage,
                    device.is_bluetooth,
                    &profile.label,
                )
            });
        let icon = known_spec
            .and_then(|spec| (!spec.icon.is_empty()).then(|| spec.icon.clone()))
            .unwrap_or(default_icon);
        let link_value = known_spec
            .and_then(|spec| (!spec.link.is_empty()).then(|| spec.link.clone()))
            .or_else(|| {
                chosen_model
                    .map(|model| model.link.clone())
                    .filter(|link| !link.is_empty())
            })
            .unwrap_or_else(|| link.to_string());
        let base_id = match known_spec {
            Some(spec) if prefer_known || !spec.model.is_empty() => spec.id.clone(),
            _ => {
                let mut base =
                    format!("{}{}", device.vid.to_lowercase(), device.pid.to_lowercase());
                if !model_id.is_empty() {
                    base.push('-');
                    base.push_str(&model_id);
                }
                base
            }
        };
        let spec = DeviceSpec {
            id: base_id,
            key: String::new(),
            label,
            vid: device.vid.clone(),
            pid: device.pid.clone(),
            wired_vid: conn.wired_vid.clone(),
            wired_pid: conn.wired_pid.clone(),
            wired_match: conn.wired_match.clone(),
            wireless_vid: conn.wireless_vid.clone(),
            wireless_pid: conn.wireless_pid.clone(),
            bt_match: conn.bt_match.clone(),
            profile: profile_id.clone(),
            link: link_value,
            bt_addr: String::new(),
            color: config::PALETTE[index % config::PALETTE.len()].to_string(),
            colors: Map::new(),
            icon: icon.clone(),
            model: model_id.clone(),
            instance: device.instance.clone(),
        };
        // 扫描只负责列设备：逐台读电量会把列表拖成几十秒。
        // 用户点「试读」再验证协议能否读到，加入后由后台刷新采集。
        out.push(DiscoveredDevice {
            id: unique_id(&spec.id, &mut used),
            label: spec.label.clone(),
            vid: spec.vid.clone(),
            pid: spec.pid.clone(),
            wired_vid: conn.wired_vid,
            wired_pid: conn.wired_pid,
            wired_match: conn.wired_match,
            wireless_vid: conn.wireless_vid,
            wireless_pid: conn.wireless_pid,
            bt_match: conn.bt_match,
            link: spec.link.clone(),
            bt_addr: String::new(),
            icon: spec.icon.clone(),
            color: spec.color.clone(),
            profile: profile_id,
            profile_label,
            model: model_id.clone(),
            model_label: chosen_model
                .map(|model| model.label.clone())
                .unwrap_or_default(),
            detected_model: auto_model_id.clone(),
            model_candidates: model_pick
                .candidates
                .iter()
                .map(|model| models::choice_for(model, &device.vid, &device.pid))
                .collect(),
            shared_conflict,
            instance: device.instance.clone(),
            hit: true,
            level: None,
            charging: false,
            blocked: None,
        });
    }

    for (index, device) in bt_devices.into_iter().enumerate() {
        let key = format!("bt-audio:{}", device.addr);
        if !used.insert(key) {
            continue;
        }
        if wgi_matches(&wgi_devices, &device.vid, &device.pid)
            || out.iter().any(|row| {
                row.link == "蓝牙"
                    && !row.vid.is_empty()
                    && row.vid.eq_ignore_ascii_case(&device.vid)
                    && row.pid.eq_ignore_ascii_case(&device.pid)
            })
        {
            continue;
        }
        let id = unique_id(&format!("bt{}", device.addr.to_lowercase()), &mut used);
        let label = clean_device_label(&device.label, "蓝牙设备");
        let icon = bt_icon(&label);
        out.push(DiscoveredDevice {
            id,
            label,
            vid: device.vid,
            pid: device.pid,
            wired_vid: String::new(),
            wired_pid: String::new(),
            wired_match: String::new(),
            wireless_vid: String::new(),
            wireless_pid: String::new(),
            bt_match: String::new(),
            link: bt::LINK.to_string(),
            bt_addr: device.addr,
            icon,
            color: config::PALETTE[index % config::PALETTE.len()].to_string(),
            profile: bt::PROFILE_ID.to_string(),
            profile_label: bt::LABEL.to_string(),
            model: String::new(),
            model_label: String::new(),
            detected_model: String::new(),
            model_candidates: Vec::new(),
            shared_conflict: false,
            instance: String::new(),
            hit: true,
            level: Some(device.level),
            charging: false,
            blocked: None,
        });
    }

    for (index, device) in xinput_devices.into_iter().enumerate() {
        let key = format!("xinput:{}", device.index);
        if !used.insert(key) {
            continue;
        }
        if wgi_devices.iter().any(|pad| pad.index == device.index) {
            continue;
        }
        out.push(DiscoveredDevice {
            id: format!("xinput{}", device.index),
            label: device.label,
            vid: "XINPUT".to_string(),
            pid: device.index.to_string(),
            wired_vid: String::new(),
            wired_pid: String::new(),
            wired_match: String::new(),
            wireless_vid: String::new(),
            wireless_pid: String::new(),
            bt_match: String::new(),
            link: xinput::LINK.to_string(),
            bt_addr: String::new(),
            icon: "gamepad".to_string(),
            color: config::PALETTE[index % config::PALETTE.len()].to_string(),
            profile: xinput::PROFILE_ID.to_string(),
            profile_label: xinput::LABEL.to_string(),
            model: String::new(),
            model_label: String::new(),
            detected_model: String::new(),
            model_candidates: Vec::new(),
            shared_conflict: false,
            instance: String::new(),
            hit: true,
            level: Some(device.level),
            charging: false,
            blocked: None,
        });
    }

    // 非 HID 通道（手柄 / 串口 / HID 电池 / 标准 HID / GATT / BLE 广播 / HID++）
    // 不走 profile 表，单独枚举后并进同一份结果，添加窗不用区分来源。
    // 厂商协议已认领的 HID 实例优先，标准 HID 通道不再重复列出。
    let claimed: HashSet<String> = out
        .iter()
        .filter(|row| !row.vid.is_empty() && !row.pid.is_empty() && !row.instance.is_empty())
        .map(|row| {
            format!(
                "{}:{}:{}",
                row.vid.to_ascii_lowercase(),
                row.pid.to_ascii_lowercase(),
                row.instance.to_ascii_lowercase()
            )
        })
        .collect();
    {
        let wgi_for_channels = wgi_devices.clone();
        let claimed_for_channels = claimed.clone();
        let model_table_for_channels = model_table.clone();
        let (channels, hidpp_rows) = std::thread::scope(|scope| {
            let hidpp = scope.spawn(|| hidpp_rows(model_table));
            let channels = timed("channels", Duration::from_secs(5), move || {
                scan_channels(&wgi_for_channels, &claimed_for_channels, &model_table_for_channels)
            });
            (channels, hidpp.join().unwrap_or_default())
        });
        merge_channel_rows(&mut out, channels);
        merge_channel_rows(&mut out, hidpp_rows);
    }

    dedup_harpe_single_card(&mut out);
    dedup_areson_split_rows(&mut out);
    out.sort_by(|a, b| {
        b.hit
            .cmp(&a.hit)
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });
    scan_log(&format!(
        "scan total: {} ms, {} rows",
        scan_start.elapsed().as_millis(),
        out.len()
    ));
    out
}

fn model_choices_from_table(table: &HashMap<String, models::Model>) -> Vec<models::ModelChoice> {
    let mut items: Vec<models::ModelChoice> = table
        .values()
        .map(models::choice)
        .map(display_choice)
        .collect();
    items.sort_by(|a, b| {
        a.vendor
            .cmp(&b.vendor)
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.id.cmp(&b.id))
    });
    items
}

/// 下拉型号名与设备库显示名一致；映射后的原名留在关键词里保证可搜。
fn display_choice(mut choice: models::ModelChoice) -> models::ModelChoice {
    choice.vendor = vxe_core::library::normalize_brand(&choice.vendor);
    let raw = choice.label.trim().to_owned();
    let label = vxe_core::ui_logic::display_label(&raw);
    let keywords = choice.keywords.trim().to_owned();
    choice.keywords = if label != raw {
        if keywords.is_empty() {
            raw
        } else {
            format!("{keywords} {raw}")
        }
    } else {
        keywords
    };
    choice.label = label;
    choice
}

/// 添加窗型号目录：VID/PID 型号表 + 设备库里的具名通用通道型号，两边对齐。
fn model_catalog_choices(table: &HashMap<String, models::Model>) -> Vec<models::ModelChoice> {
    let mut items = model_choices_from_table(table);
    let reserved: HashSet<String> = items.iter().map(|choice| choice.id.clone()).collect();
    items.extend(named_model_choices(&reserved));
    items.sort_by(|a, b| {
        a.vendor
            .cmp(&b.vendor)
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.id.cmp(&b.id))
    });
    items
}

fn named_model_choices(reserved: &HashSet<String>) -> Vec<models::ModelChoice> {
    let mut used = reserved.clone();
    crate::named_library_models()
        .into_iter()
        .map(|named| {
            let raw_label = named.label.trim();
            let label = vxe_core::ui_logic::display_label(raw_label);
            let keywords = named.keywords.trim().to_owned();
            let icon = match named.kind {
                vxe_core::library::DeviceKind::Mouse => "mouse",
                vxe_core::library::DeviceKind::Keyboard => "keyboard",
                vxe_core::library::DeviceKind::Headset => "headset",
                vxe_core::library::DeviceKind::Gamepad => "gamepad",
            };
            let base = format!("{}-{}", named.protocol.trim(), label_slug(&label));
            let mut id = base.clone();
            let mut suffix = 2;
            while !used.insert(id.clone()) {
                id = format!("{base}-{suffix}");
                suffix += 1;
            }
            let mut search: Vec<String> = named
                .ids
                .iter()
                .map(|item| item.trim().to_owned())
                .filter(|item| !item.is_empty())
                .collect();
            for value in [named.link.trim(), named.protocol.trim()] {
                if !value.is_empty() && !search.iter().any(|item| item == value) {
                    search.push(value.to_owned());
                }
            }
            display_choice(models::ModelChoice {
                id,
                label: raw_label.to_owned(),
                vendor: named.vendor.trim().to_owned(),
                keywords,
                profile: named.protocol.trim().to_owned(),
                icon: icon.to_owned(),
                link: named.link.trim().to_owned(),
                wired_vid: String::new(),
                wired_pid: String::new(),
                wired_match: String::new(),
                wireless_vid: String::new(),
                wireless_pid: String::new(),
                bt_match: String::new(),
                search: search.join(" "),
            })
        })
        .collect()
}

fn label_slug(label: &str) -> String {
    let mut slug = String::new();
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "model".to_owned()
    } else {
        slug.to_owned()
    }
}

// ---------- 内置模板筛选（全量测试反馈的只读试读） ----------

/// 完整请求签名：transport + payload + report_id + out/in_len + transform + checksum + steps。
fn request_signature(profile: &profiles::Profile) -> String {
    let request = &profile.request;
    serde_json::to_string(&(
        &request.transport,
        &request.payload,
        request.out_len,
        request.in_len,
        request.report_id,
        &request.transform,
        &request.checksum,
        &request.steps,
    ))
    .unwrap_or_default()
}

/// 模板能否装进该接口声明的报告长度；null 长度表示沿用接口长度，不能误杀。
pub fn template_fits_caps(profile: &profiles::Profile, caps: hid::ReportCaps) -> bool {
    if caps.in_len == 0 && caps.out_len == 0 && caps.feat_len == 0 {
        return true;
    }
    let request = &profile.request;
    if let Some(steps) = &request.steps {
        for step in steps {
            match step.action {
                profiles::StepAction::Write => {
                    let len = step.payload.len();
                    if caps.out_len == 0 || len > usize::from(caps.out_len) {
                        return false;
                    }
                }
                profiles::StepAction::Read => {
                    let need = step
                        .in_len
                        .map(usize::from)
                        .unwrap_or(usize::from(caps.in_len));
                    if caps.in_len == 0 || need > usize::from(caps.in_len) {
                        return false;
                    }
                }
                profiles::StepAction::SetFeature => {
                    let len = step.payload.len().max(1);
                    if caps.feat_len == 0 || len > usize::from(caps.feat_len) {
                        return false;
                    }
                }
                profiles::StepAction::GetFeature => {
                    let need = step
                        .in_len
                        .map(usize::from)
                        .unwrap_or(usize::from(caps.feat_len));
                    if caps.feat_len == 0 || need > usize::from(caps.feat_len) {
                        return false;
                    }
                }
            }
        }
        return true;
    }
    match request.transport {
        profiles::Transport::WriteRead => {
            if caps.out_len == 0 || caps.in_len == 0 {
                return false;
            }
            let out = request.out_len.unwrap_or(caps.out_len);
            let inn = request.in_len.unwrap_or(caps.in_len);
            out > 0
                && inn > 0
                && out <= caps.out_len
                && inn <= caps.in_len
                && request.payload.len() <= usize::from(out)
        }
        profiles::Transport::FeatureRead => {
            caps.feat_len > 0
                && request
                    .in_len
                    .is_none_or(|len| len > 0 && len <= caps.feat_len)
        }
        profiles::Transport::FeatureWriteRead => {
            if caps.feat_len == 0 {
                return false;
            }
            let out = request.out_len.unwrap_or(caps.feat_len);
            let inn = request.in_len.unwrap_or(caps.feat_len);
            out > 0
                && inn > 0
                && out <= caps.feat_len
                && inn <= caps.feat_len
                && request.payload.len() <= usize::from(out)
        }
        profiles::Transport::Passive => {
            caps.in_len > 0
                && request
                    .in_len
                    .is_none_or(|len| len > 0 && len <= caps.in_len)
        }
    }
}

/// 把模板按完整请求签名分组；组内保留各自不同的回包解析器。
fn dedupe_request_groups<'a>(
    templates: &[&'a profiles::Profile],
) -> Vec<Vec<&'a profiles::Profile>> {
    let mut groups: Vec<(String, Vec<&'a profiles::Profile>)> = Vec::new();
    for template in templates {
        let key = request_signature(template);
        match groups.iter_mut().find(|(existing, _)| existing == &key) {
            Some((_, items)) => items.push(*template),
            None => groups.push((key, vec![*template])),
        }
    }
    groups.into_iter().map(|(_, items)| items).collect()
}

/// 探测命中时 0 只在「协议自带回包校验且显式允许 0」时算有效电量。
fn probe_accepts_level(profile: &profiles::Profile, level: u8) -> bool {
    if level != 0 {
        return true;
    }
    let response = &profile.response;
    let has_validation = !response.markers.is_empty()
        || !response.any_markers.is_empty()
        || response.status.offset.is_some()
        || response.checksum.is_some();
    response.level.min == 0 && has_validation
}

/// 把内置模板套到目标接口（全量测试的只读模板试读用；不落盘、不改配置）。
fn probe_profile_for(
    template: &profiles::Profile,
    vid: &str,
    pid: &str,
    usage_page: u16,
    usage: u16,
) -> profiles::Profile {
    let mut probe = template.clone();
    probe.enabled = true;
    probe.known_ids = vec![profiles::KnownId {
        vid: vid.to_string(),
        pid: pid.to_string(),
        wired_pid: String::new(),
    }];
    probe.match_rule = profiles::MatchRule {
        usage_page,
        usage: Some(usage),
        interface: None,
        collection: None,
        feature_len: None,
        ignore_usage_page: false,
        require_pid_hit: true,
    };
    probe.sampling.attempts = 1;
    probe.sampling.stable_count = 1;
    probe.sampling.request_timeout_ms = 400;
    probe.sampling.min_interval_s = None;
    if probe.request.transport == profiles::Transport::Passive {
        probe.sampling.total_timeout_s = probe.sampling.total_timeout_s.max(4.0);
    }
    probe
}

pub fn detect(spec: &DeviceSpec, profile_id: &str, dirs: &[PathBuf]) -> DetectResult {
    if battery::is_audio(spec) {
        return match bt::read_level(&spec.bt_addr) {
            Some(level) => DetectResult {
                ok: true,
                text: format!("读取成功 · 电量 {level}%"),
            },
            None => DetectResult {
                ok: false,
                text: "没读到该设备的电量（蓝牙耳机要先配对并连上）".to_string(),
            },
        };
    }
    if profile_id.eq_ignore_ascii_case(crate::hidpp::PROFILE_ID)
        || (profile_id.trim().is_empty()
            && spec
                .profile
                .eq_ignore_ascii_case(crate::hidpp::PROFILE_ID))
    {
        let probe = crate::hidpp::diagnose_probe(&spec.instance);
        if matches!(probe.outcome, HidppDiagOutcome::Blocked(_))
            && let Some(reading) = crate::ghub::reading_for(spec, None)
        {
            return DetectResult {
                ok: true,
                text: format!(
                    "读取成功 · 电量 {}{}（G HUB 桥接）",
                    reading.level,
                    if reading.charging { "%（充电中）" } else { "%" }
                ),
            };
        }
        return match probe.outcome {
            HidppDiagOutcome::Reading { level, charging } => DetectResult {
                ok: true,
                text: if charging {
                    format!("读取成功 · 电量 {level}%（充电中）")
                } else {
                    format!("读取成功 · 电量 {level}%")
                },
            },
            HidppDiagOutcome::Blocked(reason) => DetectResult {
                ok: false,
                text: reason.probe_text(),
            },
            HidppDiagOutcome::Unavailable { detail } | HidppDiagOutcome::Offline { detail } => {
                DetectResult {
                    ok: false,
                    text: detail,
                }
            }
        };
    }
    let (table, _errors) = profiles::load(dirs);
    let Some(profile) = (if profile_id.is_empty() {
        profiles::for_device(spec, &table)
    } else {
        table.get(profile_id)
    }) else {
        return DetectResult {
            ok: false,
            text: "没有匹配的协议".to_string(),
        };
    };
    let (ok, text) = battery::describe(&hid::read_by_profile(spec, profile));
    DetectResult { ok, text }
}

fn unique_id(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    for index in 2.. {
        let candidate = format!("{base}-{index}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

/// 协议名里的括号后缀是链路说明（"VXE V3 NK (2.4G)"），HID 产品串
/// （"NK mouse NANO dongle"）也不适合当设备名；优先用协议型号命名。
fn model_label(label: &str) -> String {
    let mut out = String::new();
    let mut depth = 0u8;
    for ch in label.chars() {
        match ch {
            '(' | '（' => depth = depth.saturating_add(1),
            ')' | '）' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

/// 扫描候选层的 Feature 长度过滤：与读取层 `interface_ok` 的 `feature_len`
/// 判据一致，只是这里用枚举时 `HidP_GetCaps` 填进 `HidDevice.feat_len` 的值。
fn feature_len_matches(rule: &profiles::MatchRule, feat_len: u16) -> bool {
    rule.feature_len.is_none_or(|want| feat_len == want)
}

/// 扫描候选：只要有协议的 `known_ids` + `match` 认领这个接口就算候选。
///
/// 以前是「厂商页 `>= 0xFF00`，或蓝牙标准页，或 03F0:02CC 特例」的硬编码阈值，
/// 会把攻击鲨（`0x000A`）、多彩 Beken（`0x000A`）、达摩鲨 Telink（`0x008C`）、
/// 北通 `00FF` 变体和 USB 模式的 DualSense / Switch Pro（`0x0001`）挡在添加页之外。
/// 判据与读取层共用 [`hid::device_matches_rule`]，避免两边不一致。
fn is_hid_candidate(device: &hid::HidDevice, table: &HashMap<String, profiles::Profile>) -> bool {
    if device.vid.is_empty() || device.pid.is_empty() {
        return false;
    }
    if is_non_battery_accessory(&device.vid, &device.pid) {
        return false;
    }
    table.values().any(|profile| {
        hid::device_matches_rule(device, &profile.match_rule)
            && feature_len_matches(&profile.match_rule, device.feat_len)
            && profile.known_ids.iter().any(|known| {
                known.vid.eq_ignore_ascii_case(&device.vid)
                    && (known.pid.is_empty()
                        || known.pid.eq_ignore_ascii_case(&device.pid)
                        || known.wired_pid.eq_ignore_ascii_case(&device.pid))
            })
    })
}

/// 非 HID 通道的发现：手柄 / 串口 / HID 电池 / GATT / BLE 广播 / HID++。
///
/// 这些通道不走 profile 表，身份键分别是槽位、接口路径或 MAC，
/// 所以单独枚举后拼成和 HID 一样的 ，添加窗不用区分来源。
fn empty_channel_row(id: String, label: String, profile: &str, link: &str) -> DiscoveredDevice {
    DiscoveredDevice {
        id: id.clone(),
        label,
        vid: String::new(),
        pid: String::new(),
        wired_vid: String::new(),
        wired_pid: String::new(),
        wired_match: String::new(),
        wireless_vid: String::new(),
        wireless_pid: String::new(),
        bt_match: String::new(),
        link: link.to_string(),
        bt_addr: String::new(),
        icon: String::new(),
        color: String::new(),
        profile: profile.to_string(),
        profile_label: String::new(),
        model: String::new(),
        model_label: String::new(),
        detected_model: String::new(),
        model_candidates: Vec::new(),
        shared_conflict: false,
        instance: id,
        hit: false,
        level: None,
        charging: false,
        blocked: None,
    }
}

/// HID++ 独立预算：即使超时也返回已找到的部分结果，不拖垮其余通道。
fn hidpp_rows(model_table: &HashMap<String, models::Model>) -> Vec<DiscoveredDevice> {
    let collected = Arc::new(Mutex::new(Vec::<crate::hidpp::HidppDevice>::new()));
    let sink = Arc::clone(&collected);
    let _ = timed("hidpp", Duration::from_secs(6), move || {
        crate::hidpp::scan_with(|found| {
            if let Ok(mut guard) = sink.lock() {
                guard.push(found);
            }
        });
    });
    let devices = collected
        .lock()
        .map(|mut guard| std::mem::take(&mut *guard))
        .unwrap_or_default();
    let ghub_devices = crate::ghub::snapshot_wait(Duration::from_millis(300));
    crate::hidpp::dedupe_units(devices)
        .into_iter()
        .map(|found| {
            let ghub_reading = if found.blocked.is_some() {
                let spec = DeviceSpec {
                    label: found.label.clone(),
                    vid: found.vid.clone(),
                    pid: found.pid.clone(),
                    instance: found.addr.clone(),
                    profile: crate::hidpp::PROFILE_ID.to_string(),
                    ..Default::default()
                };
                crate::ghub::reading_for_devices(&spec, Some(&found), &ghub_devices)
            } else {
                None
            };
            let mut device = empty_channel_row(
                found.addr.clone(),
                found.label.clone(),
                crate::hidpp::PROFILE_ID,
                crate::hidpp::LINK,
            );
            device.icon = match found.kind {
                Some(vxe_core::library::DeviceKind::Keyboard) => "keyboard",
                Some(vxe_core::library::DeviceKind::Headset) => "headset",
                Some(vxe_core::library::DeviceKind::Gamepad) => "gamepad",
                _ => "mouse",
            }
            .to_string();
            device.level = found.level;
            device.charging = found.charging;
            device.blocked = found.blocked;
            if let Some(reading) = ghub_reading {
                device.level = Some(reading.level);
                device.charging = reading.charging;
                device.blocked = None;
                if !reading.name.is_empty() {
                    device.label = reading.name;
                }
            }
            if found.blocked.is_some() {
                device.vid = found.vid.clone();
                device.pid = found.pid.clone();
                let pick = models::pick(
                    &found.vid,
                    &found.pid,
                    "",
                    None,
                    &found.label,
                    model_table,
                );
                device.model = pick
                    .selected
                    .map(|model| model.id.clone())
                    .unwrap_or_default();
                device.model_label = pick
                    .selected
                    .map(|model| model.label.clone())
                    .unwrap_or_default();
                device.model_candidates = pick
                    .candidates
                    .into_iter()
                    .map(|model| models::choice_for(model, &found.vid, &found.pid))
                    .collect();
            }
            device
        })
        .collect()
}

fn wgi_channel_model<'a>(
    pad: &crate::wgi::PadDevice,
    model_table: &'a HashMap<String, models::Model>,
) -> Option<&'a models::Model> {
    let vid = format!("{:04X}", pad.vendor_id);
    let pid = format!("{:04X}", pad.product_id);
    let mut candidates = models::for_ids(&vid, &pid, "", model_table)
        .into_iter()
        .filter(|model| model.profile.eq_ignore_ascii_case(crate::wgi::PROFILE_ID));
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

fn wgi_channel_rows(
    wgi_pads: &[crate::wgi::PadDevice],
    model_table: &HashMap<String, models::Model>,
) -> Vec<DiscoveredDevice> {
    wgi_pads
        .iter()
        .map(|pad| {
            let mut device = empty_channel_row(
                format!("wgi:{}", pad.index),
                clean_device_label(&pad.label, &format!("手柄 {}", pad.index + 1)),
                crate::wgi::PROFILE_ID,
                crate::wgi::LINK,
            );
            device.pid = pad.index.to_string();
            device.icon = "gamepad".to_string();
            if let Some(model) = wgi_channel_model(pad, model_table) {
                device.label = model.label.clone();
                if !model.icon.is_empty() {
                    device.icon = model.icon.clone();
                }
                device.model = model.id.clone();
                device.model_label = model.label.clone();
                let pad_vid = format!("{:04X}", pad.vendor_id);
                let pad_pid = format!("{:04X}", pad.product_id);
                device.model_candidates =
                    vec![models::choice_for(model, &pad_vid, &pad_pid)];
            }
            device.level = Some(pad.level);
            device.charging = pad.charging;
            device
        })
        .collect()
}

fn scan_channels(
    wgi_pads: &[crate::wgi::PadDevice],
    claimed: &HashSet<String>,
    model_table: &HashMap<String, models::Model>,
) -> Vec<DiscoveredDevice> {
    let mut out = wgi_channel_rows(wgi_pads, model_table);
    let empty = |id: String, label: String, profile: &str, link: &str| {
        empty_channel_row(id, label, profile, link)
    };

    // 路径键通道：read_one 按 dev.instance 查表。
    // 四条通道的设备类型不同，不能塞进同一个数组，逐条处理。
    for found in crate::serial::read_all() {
        let mut device = empty(
            found.addr.clone(),
            found.label.clone(),
            crate::serial::PROFILE_ID,
            crate::serial::LINK,
        );
        device.icon = "headset".to_string();
        device.level = Some(found.level);
        device.charging = found.charging;
        out.push(device);
    }
    for found in crate::hidbatt::read_all() {
        let mut device = empty(
            found.addr.clone(),
            found.label.clone(),
            crate::hidbatt::PROFILE_ID,
            crate::hidbatt::LINK,
        );
        device.icon = "headset".to_string();
        device.level = Some(found.level);
        device.charging = found.charging;
        out.push(device);
    }
    for found in crate::stdhid::read_all() {
        let key = format!(
            "{}:{}:{}",
            found.vid.to_ascii_lowercase(),
            found.pid.to_ascii_lowercase(),
            crate::hid::instance_of(&found.addr).to_ascii_lowercase()
        );
        if claimed.contains(&key) {
            continue;
        }
        let label = clean_device_label(&found.label, "标准 HID 设备");
        let mut device = empty(
            found.addr.clone(),
            label.clone(),
            crate::stdhid::PROFILE_ID,
            crate::stdhid::LINK,
        );
        device.vid = found.vid;
        device.pid = found.pid;
        device.icon = if found.icon.is_empty() {
            guess_icon(0, 0, false, &label)
        } else {
            found.icon
        };
        device.instance = found.addr;
        device.level = Some(found.level);
        out.push(device);
    }
    // MAC 键通道：read_one 按归一化后的 dev.bt_addr 查表。
    for found in crate::gatt::read_all() {
        let mut device = empty(
            format!("gatt:{}", found.addr),
            clean_device_label(&found.label, "蓝牙设备"),
            crate::gatt::PROFILE_ID,
            crate::gatt::LINK,
        );
        device.bt_addr = found.addr;
        device.icon = "headset".to_string();
        device.level = Some(found.level);
        out.push(device);
    }
    for (addr, name, reading) in crate::bleadv::read_all() {
        let mut device = empty(
            format!("bleadv:{addr}"),
            clean_device_label(name.as_deref().unwrap_or(""), "蓝牙设备"),
            crate::bleadv::PROFILE_ID,
            crate::bleadv::LINK,
        );
        device.bt_addr = addr;
        device.icon = "earbuds".to_string();
        device.level = reading.aggregate();
        out.push(device);
    }
    // RFCOMM 与 GATT / BLE 广播一样读缓存：没起后台轮询时是空的。
    for found in crate::rfcomm::read_all() {
        let mut device = empty(
            format!("rfcomm:{}", found.addr),
            clean_device_label(&found.label, "蓝牙设备"),
            crate::rfcomm::PROFILE_ID,
            crate::rfcomm::LINK,
        );
        device.bt_addr = found.addr;
        device.icon = "earbuds".to_string();
        device.level = Some(found.level);
        out.push(device);
    }
    out
}

fn guess_icon(usage_page: u16, usage: u16, bluetooth: bool, label: &str) -> String {
    // 厂商接口（0xFFxx）没有标准 usage 可判，先看协议名：凌豹 K98 / 狼蛛 F99 这类
    // 键盘共用 0xFF02 集合，只按 usage 会全部猜成鼠标。
    let low = label.to_lowercase();
    if low.contains("键盘") || low.contains("keyboard") {
        return "keyboard".to_string();
    }
    if low.contains("耳塞") || low.contains("earbuds") {
        return "earbuds".to_string();
    }
    if low.contains("耳机") || low.contains("headset") {
        return "headset".to_string();
    }
    if low.contains("手柄") || low.contains("gamepad") || low.contains("controller") {
        return "gamepad".to_string();
    }
    if low.contains("鼠标") || low.contains("mouse") {
        return "mouse".to_string();
    }
    if usage_page == 0x01 {
        match usage {
            0x02 => return "mouse".to_string(),
            0x06 => return "keyboard".to_string(),
            0x05 => return "gamepad".to_string(),
            _ => {}
        }
    }
    if bluetooth {
        "headset".to_string()
    } else {
        "mouse".to_string()
    }
}

/// 蓝牙设备按名称猜图标（耳机/手柄/键鼠/遥控）。
fn bt_icon(label: &str) -> String {
    let low = label.to_lowercase();
    if low.contains("bud") || low.contains("ear") {
        "earbuds".to_string()
    } else if low.contains("head") || low.contains("耳机") {
        "headset".to_string()
    } else if low.contains("controller")
        || low.contains("手柄")
        || low.contains("game")
        || low.contains("remote")
        || low.contains("遥控")
    {
        "gamepad".to_string()
    } else if low.contains("keyboard") || low.contains("键盘") {
        "keyboard".to_string()
    } else if low.contains("mouse") || low.contains("鼠标") {
        "mouse".to_string()
    } else {
        "headset".to_string()
    }
}

// ---------------------------------------------------------------------------
// Device diagnostics (default-off; called only from an explicit test)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct DiagInterfaceRow {
    /// 完整接口路径（仅用于采集器白名单过滤，不写入日志）。
    pub path: String,
    pub masked: String,
    pub usage_page: u16,
    pub usage: u16,
    pub in_len: u16,
    pub out_len: u16,
    pub feat_len: u16,
    pub matched: bool,
    pub reason: String,
    pub product: String,
    pub manufacturer: String,
}

#[derive(Clone, Debug, Default)]
pub struct TargetSnapshot {
    pub online: bool,
    pub detail: String,
    pub resolved_instance: String,
    pub profile_id: String,
    pub profile_label: String,
    pub profile_found: bool,
    pub matched_profile_id: Option<String>,
    pub matched_profile_label: Option<String>,
    pub note: Option<String>,
    pub model_code: Option<u16>,
    pub model_code_attempted: bool,
    pub candidates: Vec<models::ModelChoice>,
    pub selected_model_id: String,
    pub selected_model_label: String,
    pub configured_model: String,
    pub shared_conflict: bool,
    pub mismatch_note: Option<String>,
    /// 型号校验命中时实际对应的型号名（用于最终建议；无对应新模型时为空）。
    pub mismatch_model_label: String,
    /// 型号校验命中的依据（如 `产品串「EWEADN 8K」`）。
    pub mismatch_basis: String,
    pub product: String,
    pub manufacturer: String,
    pub name_ok: bool,
    pub name_note: String,
    pub interfaces: Vec<DiagInterfaceRow>,
    pub target_paths: Vec<String>,
    pub total_hid_interfaces: usize,
    pub probe_interface: Option<hid::HidInterfaceInfo>,
}

pub fn target_snapshot_with(
    dev: &DeviceSpec,
    table: &HashMap<String, profiles::Profile>,
    model_table: &HashMap<String, models::Model>,
) -> TargetSnapshot {
    let all = hid::list_all_interfaces(true);
    target_snapshot_from(dev, table, model_table, all)
}

fn target_snapshot_from(
    dev: &DeviceSpec,
    table: &HashMap<String, profiles::Profile>,
    model_table: &HashMap<String, models::Model>,
    all: Vec<hid::HidInterfaceInfo>,
) -> TargetSnapshot {
    let total_hid_interfaces = all.len();
    let vid = dev.vid.trim().to_ascii_uppercase();
    let pid = dev.pid.trim().to_ascii_uppercase();
    let wired_pid = dev.wired_pid.trim().to_ascii_uppercase();
    let configured_instance = dev.instance.trim();
    let mut snapshot = TargetSnapshot {
        total_hid_interfaces,
        configured_model: dev.model.trim().to_string(),
        ..Default::default()
    };
    let explicit_profile = dev.profile.trim().to_lowercase();
    let effective_profile = profiles::for_device(dev, table);
    snapshot.profile_found = effective_profile.is_some();
    snapshot.profile_id = effective_profile
        .map(|profile| profile.id.clone())
        .unwrap_or_else(|| {
            if explicit_profile.is_empty() {
                String::new()
            } else {
                explicit_profile.clone()
            }
        });
    snapshot.profile_label = effective_profile
        .map(|profile| profile.label.clone())
        .unwrap_or_default();

    if vid.is_empty() || pid.is_empty() {
        snapshot.online = false;
        snapshot.detail = "配置缺少 VID:PID，无法匹配当前枚举接口（仅配置记录）".to_string();
        snapshot.name_note = "未枚举，名称未读取".to_string();
        return snapshot;
    }
    let pid_matches = |device: &hid::HidDevice| {
        device.vid.eq_ignore_ascii_case(&vid)
            && (device.pid.eq_ignore_ascii_case(&pid)
                || (!wired_pid.is_empty() && device.pid.eq_ignore_ascii_case(&wired_pid)))
    };
    let vid_pid_count = all
        .iter()
        .filter(|info| pid_matches(&info.dev))
        .count();
    if vid_pid_count == 0 {
        snapshot.online = false;
        snapshot.detail = format!(
            "当前枚举未找到 {vid}:{pid} 的 HID 接口（设备未连接/接收器未插入/名称未识别）"
        );
        snapshot.name_note = "未枚举，名称未读取".to_string();
        return snapshot;
    }
    let resolved_instance = if !configured_instance.is_empty() {
        let found = all.iter().any(|info| {
            pid_matches(&info.dev) && info.dev.instance.eq_ignore_ascii_case(configured_instance)
        });
        if !found {
            snapshot.online = false;
            snapshot.detail = format!(
                "未找到配置实例（配置 {}；当前同 VID:PID 有 {} 个接口，实例可能已变化；保守判离线）",
                crate::diag::mask_instance(configured_instance),
                vid_pid_count
            );
            snapshot.name_note = "未枚举到目标实例，名称未读取".to_string();
            return snapshot;
        }
        configured_instance.to_string()
    } else {
        let mut instances: Vec<String> = Vec::new();
        for info in &all {
            if pid_matches(&info.dev)
                && !info.dev.instance.is_empty()
                && !instances
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(&info.dev.instance))
            {
                instances.push(info.dev.instance.clone());
            }
        }
        if instances.len() > 1 {
            snapshot.online = false;
            snapshot.detail = format!(
                "配置缺少实例标识，且同 VID:PID 存在 {} 个不同实例，无法安全确定目标（保守判离线）",
                instances.len()
            );
            snapshot.name_note = "目标实例不明确，名称未读取".to_string();
            return snapshot;
        }
        if let Some(instance) = instances.into_iter().next() {
            instance
        } else {
            snapshot.online = false;
            snapshot.detail = format!("同 VID:PID 的 {vid_pid_count} 个接口缺少实例标识");
            snapshot.name_note = "目标实例不明确，名称未读取".to_string();
            return snapshot;
        }
    };
    snapshot.resolved_instance = resolved_instance.clone();
    let targets: Vec<&hid::HidInterfaceInfo> = all
        .iter()
        .filter(|info| {
            pid_matches(&info.dev)
                && info
                    .dev
                    .instance
                    .eq_ignore_ascii_case(&resolved_instance)
        })
        .collect();
    snapshot.target_paths = targets
        .iter()
        .map(|info| info.dev.path.clone())
        .collect();

    // 复用 discover 现有匹配：协议挑选（含会话型号码分流）与型号目录。
    let pick = targets
        .first()
        .and_then(|info| pick_profile(&info.dev, table));
    let exact = profiles::exact_matches(&vid, &pid, &wired_pid, table);
    let mut model_code_attempted = exact.len() > 1
        && (exact.iter().any(|profile| profile.model_code.is_some()) || cross_vendor(&exact));
    let mut model_code = pick.as_ref().and_then(|pick| pick.model_code);
    let pick_profile_ref = pick.as_ref().map(|pick| pick.profile);
    if let Some(profile) = pick_profile_ref {
        snapshot.matched_profile_id = Some(profile.id.clone());
        snapshot.matched_profile_label = Some(profile.label.clone());
        if !snapshot.profile_found {
            snapshot.note = Some(format!(
                "配置协议「{}」未找到；VID:PID 匹配到内置协议「{}」，但实际读取仍按配置协议判定",
                snapshot.profile_id, profile.id
            ));
        }
    }

    let product_for_pick = targets
        .iter()
        .map(|info| info.dev.product.as_str())
        .find(|text| !text.trim().is_empty() && !is_garbled(text.trim()))
        .unwrap_or("");
    let mut model_pick = models::pick(
        &vid,
        &pid,
        &wired_pid,
        model_code,
        product_for_pick,
        model_table,
    );
    if model_code.is_none() && unresolved_identity_pick(&model_pick) {
        model_code_attempted = true;
        if let Some(code) = model_code_for(&vid, &pid, &resolved_instance) {
            model_code = Some(code);
            model_pick = models::pick(
                &vid,
                &pid,
                &wired_pid,
                Some(code),
                product_for_pick,
                model_table,
            );
        }
    }
    snapshot.model_code = model_code;
    snapshot.model_code_attempted = model_code_attempted;
    snapshot.candidates = model_pick
        .candidates
        .iter()
        .map(|model| models::choice_for(model, &vid, &pid))
        .collect();
    snapshot.shared_conflict = protocol_conflict(&model_pick.candidates, table)
        || unresolved_model_pick(&model_pick);
    let configured_model = if snapshot.configured_model.is_empty() {
        None
    } else {
        model_table.get(&snapshot.configured_model)
    };
    let chosen = configured_model.or(model_pick.selected);
    snapshot.selected_model_id = chosen.map(|model| model.id.clone()).unwrap_or_default();
    snapshot.selected_model_label = chosen.map(|model| model.label.clone()).unwrap_or_default();

    if let Some(code) = model_code {
        if let Some(expected) = model_pick
            .candidates
            .iter()
            .copied()
            .find(|model| model.matches_identity(code))
        {
            if let Some(configured) = configured_model
                && !configured.id.eq_ignore_ascii_case(&expected.id)
            {
                snapshot.mismatch_note = Some(format!(
                    "显示型号与实际不符：型号码/身份码 0x{code:04X} 对应「{}」，当前配置型号为「{}」",
                    expected.label, configured.label
                ));
                snapshot.mismatch_model_label = expected.label.clone();
                snapshot.mismatch_basis = format!("型号码/身份码 0x{code:04X}");
            }
        } else if let Some(configured) = configured_model
            && (configured.model_code.is_some() || !configured.identity_codes.is_empty())
            && !configured.matches_identity(code)
        {
            snapshot.mismatch_note = Some(format!(
                "显示型号与实际不符：型号码/身份码 0x{code:04X}，当前配置型号「{}」未登记该码",
                configured.label
            ));
            snapshot.mismatch_basis = format!("型号码/身份码 0x{code:04X}");
        }
    }

    if snapshot.mismatch_note.is_none()
        && let Some(configured) = configured_model
        && !configured.matches_product(product_for_pick)
        && let Some(picked) = model_pick.selected
        && !picked.id.eq_ignore_ascii_case(&configured.id)
        && picked.matches_product(product_for_pick)
    {
        snapshot.mismatch_note = Some(format!(
            "显示型号与实际不符：产品串「{}」对应「{}」，当前配置型号为「{}」",
            product_for_pick.trim(),
            picked.label,
            configured.label
        ));
        snapshot.mismatch_model_label = picked.label.clone();
        snapshot.mismatch_basis = format!("产品串「{}」", product_for_pick.trim());
    }

    // 每个目标实例接口的匹配/跳过原因。
    for info in &targets {
        let (matched, reason) = if let Some(profile) = effective_profile {
            match hid::classify_interface(info, dev, profile) {
                Ok(()) => (true, "命中：可按当前协议尝试读取".to_string()),
                Err(reason) => (false, format!("跳过：{reason}")),
            }
        } else {
            (false, "跳过：当前配置协议不存在或未命中".to_string())
        };
        snapshot.interfaces.push(DiagInterfaceRow {
            path: info.dev.path.clone(),
            masked: crate::diag::mask_path(&info.dev.path),
            usage_page: info.dev.usage_page,
            usage: info.dev.usage,
            in_len: info.in_len,
            out_len: info.out_len,
            feat_len: info.feat_len,
            matched,
            reason,
            product: info.dev.product.clone(),
            manufacturer: info.dev.manufacturer.clone(),
        });
    }
    snapshot.probe_interface = targets
        .iter()
        .find(|info| {
            snapshot
                .interfaces
                .iter()
                .any(|row| row.path == info.dev.path && row.matched)
        })
        .or_else(|| targets.iter().find(|info| info.dev.usage_page >= 0xFF00))
        .or_else(|| targets.first())
        .map(|info| (*info).clone());

    // 名称读取结果：优先取命中/厂商接口的产品串，空串或乱码明确记录失败。
    let name_source = snapshot
        .interfaces
        .iter()
        .find(|row| row.matched && !row.product.trim().is_empty())
        .or_else(|| snapshot.interfaces.iter().find(|row| !row.product.trim().is_empty()))
        .or_else(|| snapshot.interfaces.first());
    if let Some(row) = name_source {
        snapshot.product = row.product.trim().to_string();
        snapshot.manufacturer = row.manufacturer.trim().to_string();
        snapshot.name_ok =
            !snapshot.product.is_empty() && !is_garbled(&snapshot.product);
        snapshot.name_note = if snapshot.name_ok {
            "成功".to_string()
        } else if snapshot.product.is_empty() {
            "失败（产品串为空，HidD_GetProductString 未读到）".to_string()
        } else {
            "失败（产品串乱码，已按回退名处理）".to_string()
        };
    } else {
        snapshot.name_ok = false;
        snapshot.name_note = "失败（目标实例无接口数据）".to_string();
    }
    snapshot.online = true;
    snapshot.detail = format!(
        "本次枚举在线（目标实例 {}，共 {} 个接口）",
        crate::diag::mask_instance(&resolved_instance),
        snapshot.interfaces.len()
    );
    snapshot
}

/// 模板试读的单条结果（只记录，不保存协议）。
#[derive(Clone, Debug)]
pub struct TemplateProbeReport {
    pub template_id: String,
    pub template_label: String,
    pub transport: String,
    pub request: String,
    pub outcome: String,
    pub hit_level: Option<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct TemplateSweepResult {
    pub reports: Vec<TemplateProbeReport>,
    pub groups_total: usize,
    pub skipped_budget: usize,
    pub skipped_passive: usize,
    pub hits: usize,
}

fn template_request_preview(profile: &profiles::Profile) -> String {
    if let Some(steps) = &profile.request.steps {
        return format!("多步请求（{} 步）", steps.len());
    }
    let hex = profile
        .request
        .payload
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    if profile.request.transport == profiles::Transport::Passive {
        let in_len = profile.request.in_len.unwrap_or(0);
        return format!("被动监听（等待 Input Report，in_len={in_len}）");
    }
    hex
}

/// 轮试现有内置模板：只对目标实例接口发已有模板请求，只记录结果，绝不保存协议。
pub fn sweep_builtin_templates(
    target: &DeviceSpec,
    resolved_instance: &str,
    interface: &hid::HidInterfaceInfo,
    table: &HashMap<String, profiles::Profile>,
    cancel: &AtomicBool,
    deadline: Instant,
    on_probe_begin: &mut dyn FnMut(),
    on_report: &mut dyn FnMut(&TemplateProbeReport),
) -> TemplateSweepResult {
    sweep_builtin_templates_with(
        target,
        resolved_instance,
        interface,
        table,
        cancel,
        deadline,
        on_probe_begin,
        on_report,
        &mut hid::probe_via_protocol,
        &mut hid::probe_exchange,
    )
}

#[allow(clippy::too_many_arguments)]
fn sweep_builtin_templates_with(
    target: &DeviceSpec,
    resolved_instance: &str,
    interface: &hid::HidInterfaceInfo,
    table: &HashMap<String, profiles::Profile>,
    cancel: &AtomicBool,
    deadline: Instant,
    on_probe_begin: &mut dyn FnMut(),
    on_report: &mut dyn FnMut(&TemplateProbeReport),
    via_probe: &mut dyn FnMut(&hid::HidInterfaceInfo) -> Option<u8>,
    exchange: &mut dyn FnMut(&DeviceSpec, &profiles::Profile) -> Option<hid::ProbeReply>,
) -> TemplateSweepResult {
    let mut result = TemplateSweepResult::default();
    let vid = target.vid.trim().to_ascii_uppercase();
    let pid = target.pid.trim().to_ascii_uppercase();
    let caps = hid::ReportCaps {
        in_len: interface.in_len,
        out_len: interface.out_len,
        feat_len: interface.feat_len,
    };
    let mut ids: Vec<&String> = table.keys().collect();
    ids.sort();
    let mut templates: Vec<&profiles::Profile> = ids
        .into_iter()
        .map(|id| &table[id])
        .filter(|template| template_fits_caps(template, caps))
        .collect();
    on_probe_begin();
    if let Some(version) = via_probe(interface) {
        let outcome = format!(
            "检测到 QMK/VIA（协议 0.{version} / 0x{version:02X}），原厂固件无 raw HID 电量命令，已跳过模板试读以免触发 VIA 写入命令"
        );
        let report = TemplateProbeReport {
            template_id: "qmk-via-guard".to_string(),
            template_label: "QMK/VIA 协议检测".to_string(),
            transport: "HID 写读".to_string(),
            request: "00 01 00 …".to_string(),
            outcome,
            hit_level: None,
        };
        on_report(&report);
        result.reports.push(report);
        // 只保留 0xA4 电量查询模板，跳过会向 via.c 写 0x06/0x10/0x15 的模板。
        templates.retain(|template| template.id == "skn-qmk-via");
    }
    let groups = dedupe_request_groups(&templates);
    let (passive, active): (Vec<_>, Vec<_>) = groups
        .into_iter()
        .partition(|group| group[0].request.transport == profiles::Transport::Passive);
    result.skipped_passive = passive.len();
    result.groups_total = active.len();
    let mut spec = DeviceSpec {
        id: format!("diag-{}", target.vid.to_lowercase()),
        vid: target.vid.clone(),
        pid: target.pid.clone(),
        link: if interface.dev.is_bluetooth {
            "蓝牙".to_string()
        } else {
            "2.4G".to_string()
        },
        instance: resolved_instance.to_string(),
        ..Default::default()
    };
    spec.wired_pid = target.wired_pid.clone();
    for (index, group) in active.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
            result.skipped_budget = active.len() - index;
            break;
        }
        let representative = group[0];
        on_probe_begin();
        let mut run = probe_profile_for(
            representative,
            &vid,
            &pid,
            interface.dev.usage_page,
            interface.dev.usage,
        );
        run.sampling.request_timeout_ms = run.sampling.request_timeout_ms.min(350);
        let reply = exchange(&spec, &run);
        let label = if group.len() > 1 {
            format!("{} 等 {} 个同请求模板", representative.label, group.len())
        } else {
            representative.label.clone()
        };
        let request = template_request_preview(representative);
        let transport = match representative.request.transport {
            profiles::Transport::WriteRead => "HID 写读",
            profiles::Transport::FeatureRead => "HID Feature 读",
            profiles::Transport::FeatureWriteRead => "HID Feature 写读",
            profiles::Transport::Passive => "被动监听",
        }
        .to_string();
        let report = match reply {
            None => TemplateProbeReport {
                template_id: representative.id.clone(),
                template_label: label,
                transport,
                request,
                outcome: "无回包/超时或写入失败（原始 I/O 见上方记录）".to_string(),
                hit_level: None,
            },
            Some(reply) => {
                let hit = group.iter().find_map(|template| {
                    let (level, _charging) = hid::evaluate_probe_reply(template, &reply)?;
                    probe_accepts_level(template, level).then_some((*template, level))
                });
                match hit {
                    Some((template, level)) => {
                        result.hits += 1;
                        TemplateProbeReport {
                            template_id: template.id.clone(),
                            template_label: template.label.clone(),
                            transport,
                            request,
                            outcome: format!(
                                "命中模板解析：电量 {level}%（仅记录，未保存协议文件）"
                            ),
                            hit_level: Some(level),
                        }
                    }
                    None => TemplateProbeReport {
                        template_id: representative.id.clone(),
                        template_label: label,
                        transport,
                        request,
                        outcome: "收到回包但模板解析被拒（长度/标记/状态/电量范围不符）".to_string(),
                        hit_level: None,
                    },
                }
            }
        };
        on_report(&report);
        result.reports.push(report);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_choice_transforms_are_sorted_and_unique() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty());
        let model_table = models::load(&table);
        let choices = model_choices_from_table(&model_table);
        assert!(choices.windows(2).all(|pair| {
            (&pair[0].vendor, &pair[0].label) <= (&pair[1].vendor, &pair[1].label)
        }));
        let ids: std::collections::HashSet<&str> =
            choices.iter().map(|choice| choice.id.as_str()).collect();
        assert_eq!(ids.len(), choices.len(), "model choice ids stay unique");
    }

    #[test]
    fn via_guard_skips_template_writes_and_only_probes_a4() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let interface = hid::HidInterfaceInfo {
            dev: hid::HidDevice {
                path: "test-via".to_string(),
                vid: "362D".to_string(),
                pid: "1313".to_string(),
                usage_page: 0xFF60,
                usage: 0x0061,
                feat_len: 33,
                product: "QingLong 4.0".to_string(),
                manufacturer: "SKN".to_string(),
                is_bluetooth: false,
                interface_no: Some(1),
                collection_no: None,
                instance: "test".to_string(),
            },
            in_len: 33,
            out_len: 33,
            feat_len: 33,
        };
        let target = DeviceSpec {
            id: "diag-362d".to_string(),
            vid: "362D".to_string(),
            pid: "1313".to_string(),
            link: "2.4G".to_string(),
            instance: "test".to_string(),
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut via_calls = 0;
        let mut probed: Vec<(String, Vec<u8>)> = Vec::new();
        let mut reports = Vec::new();
        let result = sweep_builtin_templates_with(
            &target,
            "test",
            &interface,
            &table,
            &cancel,
            deadline,
            &mut || {},
            &mut |report| reports.push(report.clone()),
            &mut |iface| {
                via_calls += 1;
                assert_eq!(iface.dev.usage_page, 0xFF60);
                assert_eq!(iface.dev.usage, 0x0061);
                Some(0x0C)
            },
            &mut |_spec, profile| {
                probed.push((profile.id.clone(), profile.request.payload.clone()));
                None
            },
        );
        assert_eq!(via_calls, 1);
        assert_eq!(result.groups_total, 1);
        assert_eq!(probed.len(), 1, "VIA 设备只能试 0xA4 这一组模板");
        assert_eq!(probed[0].0, "skn-qmk-via");
        assert_eq!(probed[0].1, vec![0x00, 0xA4]);
        assert!(
            reports
                .iter()
                .any(|report| report.template_id == "qmk-via-guard"
                    && report.outcome.contains("QMK/VIA"))
        );
        assert!(
            reports
                .iter()
                .any(|report| report.template_id == "skn-qmk-via")
        );
    }

    #[test]
    fn add_catalog_matches_named_channel_models_in_device_library() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);
        let base = model_choices_from_table(&model_table);
        let named = crate::named_library_models();
        let choices = model_catalog_choices(&model_table);
        assert_eq!(choices.len(), base.len() + named.len());
        let gpw5 = choices
            .iter()
            .find(|choice| choice.label == "罗技 Logitech GPW5 雪豹 鼠标")
            .expect("GPW5 雪豹 鼠标");
        assert_eq!(gpw5.vendor, "罗技 Logitech");
        assert_eq!(gpw5.profile, "hidpp");
        assert_eq!(gpw5.icon, "mouse");
        assert_eq!(gpw5.link, "2.4G");
        assert!(gpw5.keywords.to_lowercase().contains("gpw5"));
        assert_eq!(gpw5.id, "hidpp-logitech-gpw5");
        let gpw5u = choices
            .iter()
            .find(|choice| choice.label == "罗技 Logitech GPW5 Ultra 鼠标")
            .expect("GPW5 Ultra 鼠标");
        assert_eq!(gpw5u.vendor, "罗技 Logitech");
        assert_eq!(gpw5u.profile, "hidpp");
        let gpw5u_search =
            format!("{} {} {}", gpw5u.label, gpw5u.vendor, gpw5u.keywords).to_lowercase();
        assert!(gpw5u_search.contains("gpw5u"));
        assert!(gpw5u_search.contains("pro x3"));
        let g735 = choices
            .iter()
            .find(|choice| choice.id == "logitech-g735")
            .expect("G735");
        assert_eq!(g735.label, "罗技 Logitech G735 无线耳机");
        assert!(g735.keywords.contains("罗技 Logitech G735 耳机"));
        let ids: HashSet<&str> = choices.iter().map(|choice| choice.id.as_str()).collect();
        assert_eq!(ids.len(), choices.len(), "catalog ids stay unique");
        assert!(choices.windows(2).all(|pair| {
            (&pair[0].vendor, &pair[0].label, &pair[0].id)
                <= (&pair[1].vendor, &pair[1].label, &pair[1].id)
        }));
    }

    #[test]
    fn add_catalog_entries_match_device_library_entries() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);
        let named = crate::named_library_models();
        let catalog = vxe_core::library::collect(&table, &named);
        let choices = model_catalog_choices(&model_table);
        let mut library_rows: Vec<_> = catalog
            .entries
            .iter()
            .map(|entry| {
                let mut extra: Vec<String> = entry
                    .ids
                    .iter()
                    .chain([&entry.link, &entry.protocol])
                    .map(|item| item.to_lowercase())
                    .collect();
                extra.sort();
                (
                    entry.label.clone(),
                    entry.brand.clone(),
                    entry.keywords.clone(),
                    entry.link.clone(),
                    entry.protocol.clone(),
                    format!("{:?}", entry.kind),
                    extra.join(" "),
                )
            })
            .collect();
        let mut add_rows: Vec<_> = choices
            .iter()
            .map(|choice| {
                let mut extra: Vec<String> = choice
                    .search
                    .split_whitespace()
                    .map(str::to_lowercase)
                    .collect();
                extra.sort();
                (
                    choice.label.clone(),
                    vxe_core::library::normalize_brand(&choice.vendor),
                    choice.keywords.clone(),
                    choice.link.clone(),
                    choice.profile.clone(),
                    format!(
                        "{:?}",
                        vxe_core::library::DeviceKind::from_icon(&choice.icon)
                    ),
                    extra.join(" "),
                )
            })
            .collect();
        library_rows.sort();
        add_rows.sort();
        assert_eq!(add_rows, library_rows);
    }

    #[test]
    fn low_usage_page_device_is_candidate_when_a_profile_claims_it() {
        // 攻击鲨 / 多彩 Beken 接收器 1D57:FA60 走 usage page 0x000A，
        // 旧的 `>= 0xFF00` 阈值会把它挡在添加页之外，尽管 delux-inphic-passive 早就认领了它。
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(is_hid_candidate(
            &basic_device("1D57", "FA60", 0x000A, 0x0000),
            &table
        ));
        assert!(is_hid_candidate(
            &basic_device("1D57", "FA65", 0x000A, 0x0000),
            &table
        ));
    }

    #[test]
    fn switch_pro_and_betop_t9_require_their_battery_interfaces() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(is_hid_candidate(
            &basic_device("057E", "2009", 0x0001, 0x0005),
            &table
        ));
        assert!(!is_hid_candidate(
            &basic_device("057E", "2009", 0x0001, 0x0002),
            &table
        ));
        let mut t9 = basic_device("20BC", "5073", 0xFF00, 0x0002);
        t9.collection_no = Some(4);
        assert!(is_hid_candidate(&t9, &table));
        t9.collection_no = Some(5);
        assert!(!is_hid_candidate(&t9, &table));
    }

    #[test]
    fn non_battery_accessories_are_ignored_case_insensitively() {
        for (vid, pid) in [
            ("3837", "6008"),
            ("3837", "1012"),
            ("1532", "00A4"),
            ("1532", "003F"),
        ] {
            assert!(is_non_battery_accessory(vid, pid), "{vid}:{pid}");
            assert!(
                is_non_battery_accessory(&vid.to_lowercase(), &pid.to_lowercase()),
                "lowercase {vid}:{pid}"
            );
        }
        for (vid, pid) in [
            ("3837", "600A"),
            ("3837", "600D"),
            ("3837", "6009"),
            ("3837", "6045"),
            ("291D", "385D"),
            ("1532", "00B6"),
            ("1532", "00B7"),
            ("1532", "00C2"),
            ("1532", "00C3"),
            ("1532", "00A5"),
        ] {
            assert!(!is_non_battery_accessory(vid, pid), "{vid}:{pid}");
        }
    }

    #[test]
    fn ignored_accessories_never_become_hid_candidates() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // 这些接口在忽略前会被 VID 通配协议（mchose-hub-*、razer-90b-feature）认领。
        assert!(!is_hid_candidate(
            &basic_device("3837", "6008", 0xFF02, 0x0002),
            &table
        ));
        assert!(!is_hid_candidate(
            &basic_device("3837", "1012", 0xFF00, 0x0001),
            &table
        ));
        assert!(!is_hid_candidate(
            &basic_device("1532", "00a4", 0xFF00, 0x0001),
            &table
        ));
        assert!(!is_hid_candidate(
            &basic_device("1532", "003f", 0xFF00, 0x0001),
            &table
        ));
        // 相邻正常型号不受影响。雷蛇 90B 按 Feature 报告长度 91 匹配，
        // 真实 Viper 集合（MI00 0001:0002 / MI03 000C:0001）带 91 字节 Feature。
        assert!(is_hid_candidate(
            &basic_device("3837", "600A", 0xFF90, 0x0001),
            &table
        ));
        let mut razer = basic_device("1532", "00B6", 0xFF00, 0x0001);
        razer.feat_len = 91;
        assert!(is_hid_candidate(&razer, &table));
        // 没有 91 字节 Feature 的同 VID:PID 集合（如 FF00 的 0 字节 collection）不是候选。
        assert!(!is_hid_candidate(
            &basic_device("1532", "00B6", 0xFF00, 0x0001),
            &table
        ));
    }

    #[test]
    fn unclaimed_low_usage_page_device_is_not_candidate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // 0x0001 标准页、没有任何协议认领的 VID/PID：不是候选。
        assert!(!is_hid_candidate(
            &basic_device("CAFE", "5678", 0x0001, 0x0002),
            &table
        ));
    }

    #[test]
    fn device_without_matching_profile_is_not_candidate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // 相机/集线器占用的接口：厂商页但没有任何协议认领。
        assert!(!is_hid_candidate(
            &basic_device("CAFE", "5678", 0xFF00, 0x0001),
            &table
        ));
        // 空 VID/PID 一律不是候选。
        assert!(!is_hid_candidate(
            &basic_device("", "5678", 0xFF02, 0x0002),
            &table
        ));
    }

    #[test]
    fn vendor_page_device_still_candidate_for_known_profile() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        // 回归：现有厂商页协议不能因为改成查表而消失。
        assert!(is_hid_candidate(
            &basic_device("373B", "10C9", 0xFF02, 0x0002),
            &table
        ));
        // 03F0:02CC 走 0x01C0 非厂商页，靠协议表覆盖而不是硬编码特例。
        assert!(is_hid_candidate(
            &basic_device("03F0", "02CC", 0x01C0, 0x0001),
            &table
        ));
    }

    #[test]
    fn feature_len_matches_only_when_rule_sets_a_length() {
        let mut rule = profiles::MatchRule {
            usage_page: 0x000C,
            usage: Some(0x0001),
            interface: None,
            collection: None,
            feature_len: Some(91),
            ignore_usage_page: false,
            require_pid_hit: false,
        };
        assert!(feature_len_matches(&rule, 91));
        assert!(!feature_len_matches(&rule, 0));
        assert!(!feature_len_matches(&rule, 90));
        rule.feature_len = None;
        assert!(feature_len_matches(&rule, 0));
        assert!(feature_len_matches(&rule, 91));
    }

    #[test]
    fn hid_candidate_filters_by_caps_feature_length() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let mut probe = table.values().next().expect("builtin profile").clone();
        probe.id = "caps-feature-len-probe".to_owned();
        probe.match_rule = profiles::MatchRule {
            usage_page: 0x000C,
            usage: Some(0x0001),
            interface: None,
            collection: None,
            feature_len: Some(91),
            ignore_usage_page: false,
            require_pid_hit: false,
        };
        probe.known_ids = vec![profiles::KnownId {
            vid: "1532".to_owned(),
            pid: "00E6".to_owned(),
            wired_pid: String::new(),
        }];
        let table = HashMap::from([(probe.id.clone(), probe)]);
        let mut device = basic_device("1532", "00E6", 0x000C, 0x0001);
        device.feat_len = 91;
        assert!(is_hid_candidate(&device, &table));
        // 同 VID:PID 但 caps 的 FeatureReportByteLength 不是 91 的集合不能成为候选。
        device.feat_len = 0;
        assert!(!is_hid_candidate(&device, &table));
        device.feat_len = 64;
        assert!(!is_hid_candidate(&device, &table));
    }

    fn basic_device(vid: &str, pid: &str, usage_page: u16, usage: u16) -> hid::HidDevice {
        hid::HidDevice {
            path: String::new(),
            vid: vid.to_string(),
            pid: pid.to_string(),
            usage_page,
            usage,
            feat_len: 0,
            product: String::new(),
            manufacturer: String::new(),
            is_bluetooth: false,
            interface_no: None,
            collection_no: None,
            instance: String::new(),
        }
    }

    #[test]
    fn batch_pure_transforms_share_overrides_and_model_choices() {
        let profile = profiles::normalize(
            &serde_json::json!({
                "id": "batch-fixture",
                "label": "Updated fixture keyboard",
                "vendor": "Fixture vendor",
                "keywords": ["live", "alias"],
                "known_ids": [{"vid": "CAFE", "pid": "1234"}],
                "request": {"transport": "feature_read"}
            }),
            "fixture.json",
            "batch-fixture",
        )
        .unwrap();
        let table = HashMap::from([(profile.id.clone(), profile)]);
        let model_table = models::load(&table);
        let model = model_choices_from_table(&model_table)
            .into_iter()
            .find(|model| model.id == "batch-fixture")
            .unwrap();
        assert_eq!(model.label, "Updated fixture keyboard");
        assert_eq!(model.vendor, "Fixture vendor");
        assert_eq!(model.keywords, "live alias");
        let picked = models::pick("CAFE", "1234", "", None, "", &model_table);
        assert_eq!(models::choice(picked.selected.unwrap()), model);
    }

    #[test]
    fn shared_pid_4042_pick_profile_uses_interface_usage() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let g3 = basic_device("3837", "4042", 0xFF01, 0x0010);
        assert_eq!(
            pick_profile(&g3, &table).map(|pick| pick.profile.id.as_str()),
            Some("mchose-gmouse"),
            "G3 V2 Pro 的 FF01:0010 应选 Gmouse"
        );
        let a5 = basic_device("3837", "4042", 0xFF01, 0x0001);
        assert_eq!(
            pick_profile(&a5, &table).map(|pick| pick.profile.id.as_str()),
            Some("mchose-a7-v3"),
            "A5 V3 Ultra 的 FF01:0001 应选 0x4D 协议"
        );
        let models = models::load(&table);
        assert_eq!(
            models::pick("3837", "4042", "", None, "MCHOSE A5 V3", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("mchose-a5-v3")
        );
        assert_eq!(
            models::pick("3837", "4042", "", None, "MCHOSE G3 V2 Pro", &models)
                .selected
                .map(|model| model.id.as_str()),
            Some("mchose-g3-v2-pro")
        );
    }

    #[test]
    fn shared_id_conflict_only_when_candidate_wire_protocols_differ() {
        let (mut table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);
        let pick = models::pick("0C45", "FEFE", "", None, "", &model_table);
        assert_eq!(pick.candidates.len(), 6);
        // Langtu T87-2.4G 的 AA 10 18 协议与 eweadn-x87/sonix 的 00 20 01 不同，必须手选型号。
        assert!(protocol_conflict(&pick.candidates, &table));
        assert_eq!(
            models::pick("0C45", "FEFE", "", None, "Langtu T87-2.4G", &model_table)
                .selected
                .map(|model| model.id.as_str()),
            Some("langtu-t87-2g4")
        );
        assert_eq!(
            models::pick("0C45", "FEFE", "", None, "EWEADN X87 Pro", &model_table)
                .selected
                .map(|model| model.id.as_str()),
            Some("eweadn-x87-pro")
        );

        let mut variant = table["sonix-keyboard"].clone();
        variant.id = "sonix-variant".to_owned();
        variant.response.level.offset = 5;
        table.insert(variant.id.clone(), variant);
        let model_table = models::load(&table);
        let pick = models::pick("0C45", "FEFE", "", None, "", &model_table);
        assert_eq!(pick.candidates.len(), 7);
        assert!(protocol_conflict(&pick.candidates, &table));
    }

    #[test]
    fn atk_373b_11d9_requires_manual_model_until_product_matches() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);
        let generic = models::pick(
            "373B",
            "11D9",
            "",
            None,
            "Wireless mouse 8k dongle-L",
            &model_table,
        );
        assert_eq!(generic.selected.map(|model| model.id.as_str()), None);
        assert!(unresolved_identity_pick(&generic));
        assert!(!protocol_conflict(&generic.candidates, &table));
        let x1 = models::pick("373B", "11D9", "", None, "ATK X1 V2", &model_table);
        assert_eq!(
            x1.selected.map(|model| model.id.as_str()),
            Some("atk-x1-v2")
        );
        assert!(!unresolved_identity_pick(&x1));
    }

    #[test]
    fn multi_candidate_picks_require_manual_and_cross_vendor_gets_neutral_label() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);

        let vgn = models::pick("3554", "F503", "", None, "", &model_table);
        assert_eq!(vgn.candidates.len(), 3);
        assert!(unresolved_model_pick(&vgn));
        assert!(!unresolved_identity_pick(&vgn));
        assert!(!protocol_conflict(&vgn.candidates, &table));
        assert_eq!(table["vgn-f1-moba-f503"].label, "VGN 蜻蜓 F1 系列鼠标");

        let v9 = models::pick("291D", "385D", "", None, "", &model_table);
        assert_eq!(v9.candidates.len(), 5);
        assert!(unresolved_model_pick(&v9));
        assert_eq!(table["mchose-v9-headset"].label, "迈从 MCHOSE G9/S9/V9 耳机");

        let kb = models::pick("3554", "FA09", "", None, "", &model_table);
        // 12 个既有型号 + aula-f99-nonpro + vxe-v87。
        assert_eq!(kb.candidates.len(), 14);
        assert!(unresolved_model_pick(&kb));
        assert_eq!(
            neutral_family_label("3554", "FA09", "2.4G", &kb.candidates),
            "多品牌 2.4G 键盘（迈从 / 狼蛛 / RK）"
        );
        let dev = basic_device("3554", "FA09", 0xFF02, 0x0002);
        let profile_pick = ProfilePick {
            profile: profiles::for_ids("3554", "FA09", "", &table).expect("3554:FA09 profile"),
            ambiguous: true,
            model_code: None,
        };
        assert_eq!(
            picked_label(&profile_pick, &kb, &dev),
            "多品牌 2.4G 键盘（迈从 / 狼蛛 / RK）"
        );

        for (_, _, label) in NEUTRAL_FAMILY_LABELS {
            assert!(!label.contains(':'), "中性族名不应回落到 VID:PID：{label}");
        }
        assert_eq!(
            neutral_family_label("FFFF", "0001", "2.4G", &[]),
            "多品牌 2.4G 设备"
        );
    }

    #[test]
    fn identity_pick_stays_manual_until_the_reported_code_matches() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);

        // 373B:10C9：实测 2/72 归 VXE V3 NK，只选中 vxe-v3-nk-mouse，不冒选 R1；未知/ATK U2 身份保持手选。
        let v3 = models::pick("373B", "10C9", "", Some(0x0248), "NK mouse NANO dongle", &model_table);
        assert_eq!(v3.selected.map(|model| model.id.as_str()), Some("vxe-v3-nk-mouse"));
        assert!(!unresolved_identity_pick(&v3));
        for code in [None, Some(0x024E), Some(0x024F)] {
            let pick = models::pick("373B", "10C9", "", code, "NK mouse NANO dongle", &model_table);
            assert_eq!(pick.selected.map(|model| model.id.as_str()), None, "{code:?}");
            assert!(unresolved_identity_pick(&pick), "{code:?}");
        }
        // R1 已知身份 2/57、2/67、2/11、2/12、2/127 → 直接选中 vxe-r1。
        for code in [0x0239u16, 0x0243, 0x020B, 0x020C, 0x027F] {
            let pick = models::pick("373B", "10C9", "", Some(code), "NK mouse NANO dongle", &model_table);
            assert_eq!(pick.selected.map(|model| model.id.as_str()), Some("vxe-r1"), "{code:?}");
            assert!(!unresolved_identity_pick(&pick), "{code:?}");
        }

        // 3837:1015：读到配对 PID 才自动选 G98 V3 / K87 V3；读不到必须手选。
        let unknown = models::pick("3837", "1015", "", None, "", &model_table);
        assert_eq!(unknown.selected.map(|model| model.id.as_str()), None);
        assert!(unresolved_identity_pick(&unknown));
        for (code, expected) in [
            (0x2023u16, "mchose-k87-v3"),
            (0x2024, "mchose-k87-v3"),
            (0x2025, "mchose-g98-v3"),
            (0x2026, "mchose-g98-v3"),
        ] {
            let pick = models::pick("3837", "1015", "", Some(code), "", &model_table);
            assert_eq!(pick.selected.map(|model| model.id.as_str()), Some(expected), "{code:?}");
            assert!(!unresolved_identity_pick(&pick), "{code:?}");
        }
    }

    #[test]
    fn model_label_drops_the_parenthesised_link_hint() {
        assert_eq!(model_label("VXE V3 NK (2.4G)"), "VXE V3 NK");
        assert_eq!(model_label("ATK A9 Air（蓝牙）"), "ATK A9 Air");
        assert_eq!(model_label("  VXE V3 NK  "), "VXE V3 NK");
    }

    #[test]
    fn neutral_label_only_matches_placeholder_names() {
        assert!(neutral_label("373b:111f 2.4G 键盘", "373B", "111F"));
        assert!(neutral_label("373B:111F", "373b", "111f"));
        assert!(neutral_label("373b:111f 蓝牙", "373B", "111F"));
        // 真实型号名与其它 VID/PID 都不算中性名。
        assert!(!neutral_label("VXE V3 NK", "373B", "111F"));
        assert!(!neutral_label("2516:01b7 2.4G 键盘", "373B", "111F"));
    }

    #[test]
    fn icon_guess_prefers_protocol_name_over_usage_page() {
        assert_eq!(
            guess_icon(0xFF02, 0x0002, false, "凌豹 K98 键盘"),
            "keyboard"
        );
        assert_eq!(guess_icon(0xFF02, 0x0002, false, "VXE V3 NK 鼠标"), "mouse");
        assert_eq!(guess_icon(0xFF00, 0x0001, false, "耳机"), "headset");
        assert_eq!(guess_icon(0xFF00, 0x0001, false, "手柄"), "gamepad");
        // 标准桌面页按 usage 判；厂商页兜底看链路（蓝牙 → 耳机，其余 → 鼠标）。
        assert_eq!(guess_icon(0x01, 0x02, false, ""), "mouse");
        assert_eq!(guess_icon(0x01, 0x06, false, ""), "keyboard");
        assert_eq!(guess_icon(0xFF00, 0x0001, true, ""), "headset");
        assert_eq!(guess_icon(0xFF00, 0x0001, false, ""), "mouse");
    }

    #[test]
    fn bt_icon_guesses_from_the_device_name() {
        assert_eq!(bt_icon("Galaxy Buds2"), "earbuds");
        assert_eq!(bt_icon("WH-1000XM5 Headphones"), "headset");
        assert_eq!(bt_icon("Xbox Wireless Controller"), "gamepad");
        assert_eq!(bt_icon("MX Keys Keyboard"), "keyboard");
        assert_eq!(bt_icon("MX Master 3S Mouse"), "mouse");
        // 认不出来时按耳机显示，和旧实现一致。
        assert_eq!(bt_icon("Mystery"), "headset");
    }

    #[test]
    fn unique_id_appends_the_first_free_suffix() {
        let mut used = HashSet::new();
        assert_eq!(unique_id("vidpid", &mut used), "vidpid");
        assert_eq!(unique_id("vidpid", &mut used), "vidpid-2");
        assert_eq!(unique_id("vidpid", &mut used), "vidpid-3");
        assert_eq!(unique_id("other", &mut used), "other");
    }

    #[test]
    fn probe_caps_filter_only_drops_templates_that_cannot_fit() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let small = hid::ReportCaps {
            in_len: 16,
            out_len: 16,
            feat_len: 0,
        };
        assert!(!template_fits_caps(&table["sonix-keyboard"], small));
        assert!(template_fits_caps(&table["sonix-keyboard"], hid::ReportCaps::default()));
        // out_len/in_len 为 null 表示沿用接口长度，小接口也能装下。
        let null_len = profiles::normalize(
            &serde_json::json!({
                "id": "null-lens",
                "label": "null lens",
                "request": {"transport": "write_read", "payload_hex": "01"},
                "response": {"min_length": 2}
            }),
            "test",
            "null-lens",
        )
        .unwrap();
        assert!(template_fits_caps(&null_len, small));
        let feature = &table["jbl-quantum-350"];
        assert!(!template_fits_caps(feature, small));
        assert!(template_fits_caps(
            feature,
            hid::ReportCaps {
                in_len: 0,
                out_len: 0,
                feat_len: 68
            }
        ));
    }

    #[test]
    fn request_signature_groups_keep_every_response_parser() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let mut ids: Vec<&String> = table.keys().collect();
        ids.sort();
        let templates: Vec<&profiles::Profile> = ids.iter().map(|id| &table[*id]).collect();
        let groups = dedupe_request_groups(&templates);
        let total: usize = groups.iter().map(Vec::len).sum();
        assert_eq!(total, templates.len());
        assert!(groups.len() < templates.len(), "191 条应合并掉重复请求");
        let shared = groups.iter().any(|group| {
            let ids: Vec<&str> = group.iter().map(|profile| profile.id.as_str()).collect();
            ids.contains(&"eweadn-x87") && ids.contains(&"sonix-keyboard")
        });
        assert!(shared, "同一请求签名的不同回包解析器都要保留");
    }

    #[test]
    fn garbled_labels_fall_back_and_channel_rows_merge_by_bt_addr() {
        assert_eq!(clean_device_label("  ", "未知设备"), "未知设备");
        assert_eq!(clean_device_label("键盘\u{FFFD}", "未知设备"), "未知设备");
        assert_eq!(clean_device_label("锟斤拷", "蓝牙设备"), "蓝牙设备");
        assert_eq!(clean_device_label(" Normal Keyboard ", "未知设备"), "Normal Keyboard");
        assert_eq!(device_fallback_label("HP", "2.4G"), "HP 设备");
        assert_eq!(device_fallback_label("", "2.4G"), "未知设备");
        assert_eq!(device_fallback_label("HP", "蓝牙"), "蓝牙设备");
        let make = |profile: &str, bt_addr: &str| DiscoveredDevice {
            id: profile.to_string(),
            label: profile.to_string(),
            vid: String::new(),
            pid: String::new(),
            wired_vid: String::new(),
            wired_pid: String::new(),
            wired_match: String::new(),
            wireless_vid: String::new(),
            wireless_pid: String::new(),
            bt_match: String::new(),
            link: crate::bt::LINK.to_string(),
            bt_addr: bt_addr.to_string(),
            icon: String::new(),
            color: "blue".to_string(),
            profile: profile.to_string(),
            profile_label: String::new(),
            model: String::new(),
            model_label: String::new(),
            detected_model: String::new(),
            model_candidates: Vec::new(),
            shared_conflict: false,
            instance: String::new(),
            hit: true,
            level: None,
            charging: false,
            blocked: None,
        };
        let mut out = vec![make("bt-audio", "AABBCCDDEEFF")];
        merge_channel_rows(&mut out, vec![make("gatt", "aabbccddeeff"), make("bleadv", "112233445566")]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].profile, "gatt");
        assert_eq!(out[1].profile, "bleadv");
        merge_channel_rows(&mut out, vec![make("rfcomm", "aabbccddeeff")]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].profile, "rfcomm");
    }

    #[test]
    fn wgi_xbox_elite_pads_take_channel_models() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);
        let pad = |index, vendor_id, product_id| crate::wgi::PadDevice {
            index,
            label: "Xbox Wireless Controller".to_string(),
            level: 80,
            charging: false,
            vendor_id,
            product_id,
        };
        let rows = wgi_channel_rows(
            &[
                pad(0, 0x045E, 0x0B00),
                pad(1, 0x045E, 0x02E3),
                pad(2, 0x045E, 0x0B05),
                pad(3, 0x045E, 0x02EA),
                pad(4, 0x054C, 0x0CE6),
            ],
            &model_table,
        );
        assert_eq!(rows[0].id, "wgi:0");
        assert_eq!(rows[0].profile, "wgi");
        assert_eq!(rows[0].link, "手柄");
        assert_eq!(rows[0].model, "xbox-elite-series-2");
        assert_eq!(rows[0].label, "微软 Xbox 精英手柄 2 代");
        assert_eq!(rows[0].icon, "gamepad");
        assert_eq!(rows[0].model_candidates.len(), 1);
        assert_eq!(rows[1].model, "xbox-elite-series-1");
        assert_eq!(rows[1].label, "微软 Xbox 精英手柄 1 代");
        assert_eq!(rows[2].model, "xbox-elite-series-2");
        // 普通 Xbox 手柄与其他厂商手柄保持系统名，不套精英型号。
        assert!(rows[3].model.is_empty());
        assert_eq!(rows[3].label, "Xbox Wireless Controller");
        assert!(rows[3].model_candidates.is_empty());
        assert!(rows[4].model.is_empty());
    }

    #[test]
    fn virtual_xbox_pad_wgi_match_pua_garble_and_merge_color() {
        let pad = crate::wgi::PadDevice {
            index: 0,
            label: "Xbox Controller".to_string(),
            level: 87,
            charging: false,
            vendor_id: 0x045E,
            product_id: 0x02FD,
        };
        assert!(wgi_matches(&[pad.clone()], "045e", "02fd"));
        assert!(!wgi_matches(&[pad.clone()], "045E", "028E"));
        assert!(!wgi_matches(&[pad], "", "02FD"));
        // 私用区字符 / 控制字符同样算乱码，回退通用名。
        assert_eq!(clean_device_label("键盘\u{E001}", "未知设备"), "未知设备");
        assert_eq!(clean_device_label("A\u{0001}B", "未知设备"), "未知设备");

        let make = |profile: &str, color: &str| DiscoveredDevice {
            id: profile.to_string(),
            label: profile.to_string(),
            vid: String::new(),
            pid: String::new(),
            wired_vid: String::new(),
            wired_pid: String::new(),
            wired_match: String::new(),
            wireless_vid: String::new(),
            wireless_pid: String::new(),
            bt_match: String::new(),
            link: crate::bt::LINK.to_string(),
            bt_addr: "AABBCCDDEEFF".to_string(),
            icon: String::new(),
            color: color.to_string(),
            profile: profile.to_string(),
            profile_label: String::new(),
            model: String::new(),
            model_label: String::new(),
            detected_model: String::new(),
            model_candidates: Vec::new(),
            shared_conflict: false,
            instance: String::new(),
            hit: true,
            level: None,
            charging: false,
            blocked: None,
        };
        // 高优先级通道替换卡片内容，但保留用户已选颜色；低优先级不覆盖。
        let mut out = vec![make("gatt", "red")];
        merge_channel_rows(&mut out, vec![make("rfcomm", "blue")]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].profile, "rfcomm");
        assert_eq!(out[0].color, "red");
        merge_channel_rows(&mut out, vec![make("bleadv", "green")]);
        assert_eq!(out[0].profile, "rfcomm");
        assert_eq!(out[0].color, "red");
    }

    #[test]
    fn target_snapshot_matches_instance_and_marks_offline_or_ambiguous() {
        let (table, _) = profiles::load(&[]);
        let model_table = models::load(&table);
        let mk = |path: &str,
                  vid: &str,
                  pid: &str,
                  instance: &str,
                  usage_page: u16,
                  usage: u16,
                  in_len: u16,
                  out_len: u16,
                  product: &str| hid::HidInterfaceInfo {
            dev: hid::HidDevice {
                path: path.to_string(),
                vid: vid.to_string(),
                pid: pid.to_string(),
                usage_page,
                usage,
                feat_len: 0,
                product: product.to_string(),
                manufacturer: "Compx".to_string(),
                is_bluetooth: false,
                interface_no: Some(1),
                collection_no: None,
                instance: instance.to_string(),
            },
            in_len,
            out_len,
            feat_len: 0,
        };
        let instance_a = "7&2f1a9b3c&0&0000";
        let instance_b = "7&9999abcd&0&0000";
        let all = vec![
            mk("p1", "373B", "10C9", instance_a, 0xFF02, 0x0002, 17, 17, "NK mouse NANO dongle"),
            mk("p2", "373B", "10C9", instance_a, 0x0001, 0x0006, 8, 0, "NK mouse NANO dongle"),
            mk("p3", "373B", "10C9", instance_b, 0xFF02, 0x0002, 17, 17, "Other dongle"),
        ];
        let dev = DeviceSpec {
            id: "r1".to_string(),
            label: "R1".to_string(),
            vid: "373B".to_string(),
            pid: "10C9".to_string(),
            profile: "vxe-v3-nk".to_string(),
            link: "2.4G".to_string(),
            instance: instance_a.to_string(),
            ..Default::default()
        };
        let snap = target_snapshot_from(&dev, &table, &model_table, all.clone());
        assert!(snap.online);
        assert_eq!(snap.resolved_instance, instance_a);
        assert_eq!(snap.target_paths, vec!["p1".to_string(), "p2".to_string()]);
        assert_eq!(snap.interfaces.len(), 2, "other receiver instance must be excluded");
        assert!(snap.interfaces[0].matched);
        assert!(!snap.interfaces[1].matched);
        assert!(snap.interfaces[1].reason.contains("跳过"));
        assert!(snap.profile_found);
        assert_eq!(snap.profile_id, "vxe-v3-nk");
        assert!(snap.candidates.iter().any(|c| c.id == "vxe-r1"));
        assert!(snap.probe_interface.is_some());

        let mut missing = dev.clone();
        missing.instance = "8&00000000".to_string();
        let off = target_snapshot_from(&missing, &table, &model_table, all.clone());
        assert!(!off.online);
        assert!(off.detail.contains("未找到配置实例"));
        assert!(off.target_paths.is_empty());

        let mut no_instance = dev.clone();
        no_instance.instance.clear();
        let ambiguous = target_snapshot_from(&no_instance, &table, &model_table, all.clone());
        assert!(!ambiguous.online);
        assert!(ambiguous.detail.contains("不同实例"));

        let single = vec![all[0].clone()];
        let unique = target_snapshot_from(&no_instance, &table, &model_table, single);
        assert!(unique.online);
        assert_eq!(unique.resolved_instance, instance_a);
    }

    #[test]
    fn product_mismatch_note_keeps_configured_model_unchanged() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);
        let instance_a = "7&2f1a9b3c&0&0000";
        let mk = |product: &str| hid::HidInterfaceInfo {
            dev: hid::HidDevice {
                path: "p1".to_string(),
                vid: "4C4A".to_string(),
                pid: "4155".to_string(),
                usage_page: 0xFF22,
                usage: 0x0001,
                feat_len: 64,
                product: product.to_string(),
                manufacturer: "C-Media Electronics Inc".to_string(),
                is_bluetooth: false,
                interface_no: Some(0),
                collection_no: None,
                instance: instance_a.to_string(),
            },
            in_len: 0,
            out_len: 0,
            feat_len: 64,
        };
        let dev = DeviceSpec {
            id: "graphite".to_string(),
            label: "Graphite".to_string(),
            vid: "4C4A".to_string(),
            pid: "4155".to_string(),
            profile: "io-graphite-2-pro".to_string(),
            link: "2.4G".to_string(),
            model: "io-graphite-2-pro".to_string(),
            instance: instance_a.to_string(),
            ..Default::default()
        };
        let snap =
            target_snapshot_from(&dev, &table, &model_table, vec![mk("AULA-G7Pro")]);
        assert!(snap.online);
        assert_eq!(
            snap.selected_model_label,
            "IO by Red Square Graphite 2 Pro Wireless 耳机"
        );
        let note = snap
            .mismatch_note
            .expect("产品串与配置型号不符应产生提示");
        assert!(note.contains("AULA-G7Pro"), "{note}");
        assert!(note.contains("狼蛛 AULA G7 Pro 耳机"), "{note}");
        assert!(
            note.contains("IO by Red Square Graphite 2 Pro Wireless 耳机"),
            "{note}"
        );
        assert!(!snap.interfaces[0].matched);

        let graphite = target_snapshot_from(
            &dev,
            &table,
            &model_table,
            vec![mk("Graphite 2 Pro Wireless")],
        );
        assert!(graphite.online);
        assert_eq!(graphite.mismatch_note, None);
        assert!(graphite.interfaces[0].matched);
    }

    #[test]
    fn product_mismatch_note_when_configured_model_has_no_product_gate() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);
        let instance_a = "7&2f1a9b3c&0&0000";
        let mk = |product: &str| hid::HidInterfaceInfo {
            dev: hid::HidDevice {
                path: "p1".to_string(),
                vid: "3554".to_string(),
                pid: "F517".to_string(),
                usage_page: 0xFF02,
                usage: 0x0002,
                feat_len: 0,
                product: product.to_string(),
                manufacturer: "EWEADN".to_string(),
                is_bluetooth: false,
                interface_no: Some(0),
                collection_no: None,
                instance: instance_a.to_string(),
            },
            in_len: 17,
            out_len: 17,
            feat_len: 0,
        };
        let scyrox = DeviceSpec {
            id: "3554f517".to_string(),
            key: "3554f517".to_string(),
            label: "赛洛斯 Scyrox V8 8K 鼠标".to_string(),
            vid: "3554".to_string(),
            pid: "F517".to_string(),
            profile: "scyrox-8k".to_string(),
            link: "2.4G".to_string(),
            model: "scyrox-8k".to_string(),
            instance: instance_a.to_string(),
            ..Default::default()
        };
        let snap = target_snapshot_from(&scyrox, &table, &model_table, vec![mk("EWEADN 8K")]);
        assert!(snap.online);
        let note = snap.mismatch_note.expect("产品串指向新型号时应提示");
        assert!(note.contains("产品串「EWEADN 8K」"), "{note}");
        assert!(note.contains("前行者 EWEADN S9 V2 Master 鼠标"), "{note}");
        assert!(note.contains("赛洛斯 Scyrox V8 8K 鼠标"), "{note}");
        assert_eq!(snap.mismatch_model_label, "前行者 EWEADN S9 V2 Master 鼠标");
        assert!(snap.mismatch_basis.contains("EWEADN 8K"), "{}", snap.mismatch_basis);
        // 只提示，不自动更改配置型号。
        assert_eq!(snap.selected_model_label, "赛洛斯 Scyrox V8 8K 鼠标");

        // 已配置新型号时一致，不应误报。
        let eweadn = DeviceSpec {
            id: "3554f517".to_string(),
            label: "前行者 EWEADN S9 V2 Master 鼠标".to_string(),
            model: "eweadn-8k-3554".to_string(),
            profile: "scyrox-8k-eweadn-8k".to_string(),
            ..scyrox.clone()
        };
        let matched = target_snapshot_from(&eweadn, &table, &model_table, vec![mk("EWEADN 8K")]);
        assert_eq!(matched.mismatch_note, None);

        // 共享 PID 多型号但产品串未命中任何候选时保持不自动选型号、不误报。
        let ambiguous = target_snapshot_from(&scyrox, &table, &model_table, vec![mk("Scyrox V8 8K")]);
        assert_eq!(ambiguous.mismatch_note, None);
        assert!(ambiguous.selected_model_label.contains("Scyrox"));
    }

    #[test]
    fn connection_fields_fill_wired_pid_and_model_metadata() {
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);
        // 型号 known_ids 里带 wired_pid：无线 PID 命中时填出有线 PID。
        let r1 = connection_fields(Some(&model_table["vxe-r1"]), &table["vxe-v3-nk"], "373b", "10c9");
        assert_eq!(r1.wired_pid, "10C7");
        let l8 = connection_fields(
            Some(&model_table["machenike-l8-air"]),
            &table["iton-l8-air"],
            "369B",
            "0054",
        );
        assert_eq!(l8.wired_pid, "0053");
        let l8_wired = connection_fields(
            Some(&model_table["machenike-l8-air"]),
            &table["iton-l8-air"],
            "369B",
            "0053",
        );
        assert_eq!(l8_wired.wired_pid, "0053");

        // 型号连接元数据传递；协议表 known_ids 兜底。
        let profile = &table["vxe-v3-nk"];
        let wired = models::Model {
            id: "demo".into(),
            label: "Demo".into(),
            vendor: "V".into(),
            icon: "gamepad".into(),
            link: "手柄".into(),
            profile: "xinput".into(),
            known_ids: vec![profiles::KnownId {
                vid: "20BC".into(),
                pid: "5127".into(),
                wired_pid: String::new(),
            }],
            model_code: None,
            identity_codes: Vec::new(),
            products: Vec::new(),
            keywords: String::new(),
            wired_vid: "20DD".into(),
            wired_match: "Demo".into(),
            wireless_vid: "20BC".into(),
            wireless_pid: "5127".into(),
            bt_match: "Xbox Wireless Controller".into(),
        };
        let meta = connection_fields(Some(&wired), profile, "20BC", "5127");
        assert_eq!(meta.wired_vid, "20DD");
        assert_eq!(meta.wired_match, "Demo");
        assert_eq!(meta.wireless_vid, "20BC");
        assert_eq!(meta.wireless_pid, "5127");
        assert_eq!(meta.bt_match, "Xbox Wireless Controller");

        let empty = connection_fields(None, profile, "373B", "10C9");
        assert!(empty.wired_vid.is_empty() && empty.wireless_vid.is_empty());
        assert!(empty.bt_match.is_empty());
    }
    #[test]
    fn harpe_usb_and_omni_single_card_dedup_keeps_other_models() {
        let row = |pid: &str, model: &str, label: &str| {
            let mut row = empty_channel_row(
                format!("{pid}:{model}:{label}"),
                label.to_string(),
                "asus-rog-omni-mouse",
                "2.4G",
            );
            row.vid = "0B05".to_string();
            row.pid = pid.to_string();
            row.model = model.to_string();
            row
        };
        let mut rows = vec![
            row("1A92", "rog-harpe-ace-aim-lab", "Harpe USB"),
            row("1ACE", "rog-harpe-ace-aim-lab", "Harpe Omni"),
            row("1ACE", "rog-keris-ii-ace", "Keris II Ace"),
        ];
        dedup_harpe_single_card(&mut rows);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|row| row.pid == "1A92" && row.model == "rog-harpe-ace-aim-lab"));
        assert!(rows.iter().any(|row| row.pid == "1ACE" && row.model == "rog-keris-ii-ace"));
        // 只有 Omni 行时保留；其它型号的 Omni 行不受影响。
        let mut omni_only = vec![row("1ACE", "rog-harpe-ace-aim-lab", "Harpe Omni")];
        dedup_harpe_single_card(&mut omni_only);
        assert_eq!(omni_only.len(), 1);
    }

    #[test]
    fn areson_split_cable_hides_receiver_duplicate_and_identity_codes_match() {
        let row = |pid: &str, model: &str, label: &str| {
            let mut row = empty_channel_row(
                format!("{pid}:{model}:{label}"),
                label.to_string(),
                "compx-feature-17b",
                "2.4G",
            );
            row.vid = "25A7".to_string();
            row.pid = pid.to_string();
            row.model = model.to_string();
            row
        };
        let mut rows = vec![
            row("FA7B", "ajazz-aj199", "AJAZZ AJ199"),
            row("FA7C", "ajazz-aj199", "AJAZZ AJ199"),
            row("FA7C", "vgn-f1", "VGN F1"),
            row("FA7C", "fallen-pantera-pro", "Fallen Pantera Pro"),
        ];
        dedup_areson_split_rows(&mut rows);
        assert_eq!(rows.len(), 3);
        assert!(!rows.iter().any(|row| row.pid == "FA7C" && row.model == "ajazz-aj199"));
        assert!(rows.iter().any(|row| row.pid == "FA7C" && row.model == "vgn-f1"));
        assert!(rows.iter().any(|row| row.model == "fallen-pantera-pro"));

        assert_eq!(compx_split_identity_code((0x40, 0x01)), 0x4001);
        assert_eq!(compx_split_identity_code((0x2A, 0x02)), 0x2A02);
        let (table, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let model_table = models::load(&table);
        assert!(model_table["ajazz-aj199"].matches_identity(0x4001));
        assert!(!model_table["ajazz-aj199"].matches_identity(0x2A02));
        assert!(model_table["fallen-pantera-pro"].matches_identity(0x2A02));
        let picked = models::pick("25A7", "FA7C", "", Some(0x4001), "", &model_table);
        assert_eq!(picked.selected.map(|model| model.id.as_str()), Some("ajazz-aj199"));
        let picked = models::pick("25A7", "FA7C", "", Some(0x2A02), "", &model_table);
        assert_eq!(picked.selected.map(|model| model.id.as_str()), Some("fallen-pantera-pro"));
        assert!(model_table.contains_key("ninjutso-ten-air-pro"));
        assert_eq!(model_table["ninjutso-ten-air"].known_ids.len(), 1);
        assert!(model_table["ninjutso-ten"].known_ids.iter().all(|id| id.pid != "EA01"));
    }

}
