//! 蓝牙音频设备电量：读 Windows 自己算好的设备属性，不走 HID。
//!
//! 经典蓝牙音频设备（A2DP/HFP/AVRCP）在 HID 层根本没有接口，但系统仍然知道电量：
//! 耳机会通过 AVRCP/HFP 把它上报给蓝牙栈，栈把结果写在设备节点的一个属性上，
//! 「设置 → 蓝牙和其他设备」里那个百分比就是取的这里。我们用 cfgmgr32 读同一个属性。
//!
//! 属性键 `{104EA319-6EE2-4701-BD47-8DDBF425BBE5},2` 没有正式文档名，值是一个字节
//! （0..100，读不到就没有这个属性）；只挂在协议节点上，同一只耳机可能有 A2DP/HFP/
//! AVRCP 好几个节点，所以按蓝牙地址去重。设备名走注册表里的 FriendlyName——同一个
//! 属性用属性 API 读不出来，只有注册表有。
//!
//! 逐条对齐原实现的可观察行为；所有 FFI 收口在本模块，只读，
//! 不写注册表、不修改设备状态。

use std::collections::HashMap;
use std::fmt::Write as _;
use std::mem::size_of;

use windows::Win32::Devices::Bluetooth::{
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BluetoothFindDeviceClose,
    BluetoothFindFirstDevice, BluetoothFindNextDevice,
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_ENUMERATOR, CM_Get_DevNode_PropertyW, CM_Get_Device_ID_ListW,
    CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_BUFFER_SMALL, CR_SUCCESS,
};
use windows::Win32::Devices::Properties::DEVPROPTYPE;
use windows::Win32::Foundation::{DEVPROPKEY, ERROR_NO_MORE_ITEMS, TRUE};
use windows::core::{Error, GUID, HRESULT, PCWSTR};
use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE};

/// 蓝牙音频的协议 id；`vxe_core::battery` 里同值常量是唯一的定义处。
pub const PROFILE_ID: &str = vxe_core::battery::AUDIO_PROFILE_ID;
/// 蓝牙连接方式的显示名；与 `vxe_core` 的同值常量保持一致。
pub const LINK: &str = vxe_core::battery::AUDIO_LINK;
pub const LABEL: &str = "Windows 蓝牙电量";

/// `CM_Get_Device_ID_ListW` 的 ulFlags。`CM_PRESENT` 的值就是 1，而在
/// cfgmgr32 里 1 是 `CM_GETIDLIST_FILTER_ENUMERATOR`（pszFilter 按枚举器名解释）。
/// 必须保持这个值。
const CM_PRESENT: u32 = CM_GETIDLIST_FILTER_ENUMERATOR;

/// 蓝牙协议节点上的电量属性：`{104EA319-6EE2-4701-BD47-8DDBF425BBE5}, 2`。
const KEY_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID {
        data1: 0x104E_A319,
        data2: 0x6EE2,
        data3: 0x4701,
        data4: [0xBD, 0x47, 0x8D, 0xDB, 0xF4, 0x25, 0xBB, 0xE5],
    },
    pid: 2,
};

const ENUM_KEY: &str = r"SYSTEM\CurrentControlSet\Enum";
const FRIENDLY_NAME: &str = "FriendlyName";

/// 设备枚举器的过滤前缀，顺序即输出顺序（先 BTHENUM 后 BTHHFENUM）。
/// `BTHLE*` 覆盖 BLE HID（T1 遥控器等）——电量属性与音频同键，只是节点不同。
const ENUM_PREFIXES: [&str; 4] = ["BTHENUM", "BTHHFENUM", "BTHLE", "BTHLEDEVICE"];

/// 协议节点的名字都拖着一串后缀，留用户认得出的那半截。
const STRIP_SUFFIXES: [&str; 5] = [
    " hands-free ag",
    " hands-free",
    " avrcp 传输",
    " stereo",
    " peripheral",
];

/// 协议节点首次查询用的缓冲区大小（u16 单位），不够就翻倍，最多 5 次。
const LIST_CAP_START: usize = 4096;
const LIST_ATTEMPTS: usize = 5;

/// 电量属性首次查询的缓冲区大小，`CM_Get_DevNode_PropertyW` 报不够就按实际值再来一次。
const PROP_CAP_START: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtDevice {
    pub addr: String,
    pub label: String,
    pub vid: String,
    pub pid: String,
    pub level: u8,
    pub instance: String,
}

/// `[{addr,label,vid,pid,level,instance}]`，只收真上报了电量的蓝牙音频设备。
///
/// 节点在位的还会再问一次蓝牙栈：已配对但链路断开的（耳机放回仓里）跳过——那个电量
/// 只是上次的缓存，报出来会被当成「已连接」。
pub fn read_all() -> Vec<BtDevice> {
    let conn = connection_map();
    let mut groups: Vec<(String, Group)> = Vec::new();
    for instance in present_ids() {
        let Some(addr) = addr_of(&instance) else {
            continue;
        };
        let index = match groups.iter().position(|(known, _)| *known == addr) {
            Some(index) => index,
            None => {
                groups.push((addr, Group::default()));
                groups.len() - 1
            }
        };
        let group = &mut groups[index].1;
        if group.level.is_none()
            && let Some(level) = battery_of(&instance)
        {
            group.level = Some(level);
            group.node = instance.clone();
        }
        group.instances.push(instance);
    }

    let active_audio = active_audio_names();
    let mut out = Vec::new();
    for (addr, group) in groups {
        let Some(level) = group.level else {
            continue;
        };
        let label = pick_name_with_preferred(&group.instances, Some(&group.node));
        let conn_says_connected = link_connected(conn.as_ref(), &addr);
        // 部分适配器上 Win32 的 fConnected 可能是过期的/误报 false；
        // 只有蓝牙栈（BTH*）的 ACTIVE 音频端点才算佐证，2.4G/USB 接收器同名端点不算。
        if !conn_says_connected && !audio_endpoint_active(&label, &active_audio) {
            continue;
        }
        let low = group.node.to_lowercase();
        out.push(BtDevice {
            addr,
            label,
            vid: vid_of(&low).unwrap_or_default(),
            pid: pid_of(&low).unwrap_or_default(),
            level,
            instance: group.node,
        });
    }
    out
}

/// 当前处于 ACTIVE 状态、且属于蓝牙栈的音频端点友好名（小写）。
fn active_audio_names() -> Vec<String> {
    let mut out = Vec::new();
    for root in [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture",
    ] {
        let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(root, KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS)
        else {
            continue;
        };
        for sub in key.enum_keys().flatten() {
            let Ok(endpoint) = key.open_subkey_with_flags(&sub, KEY_QUERY_VALUE) else {
                continue;
            };
            let state = endpoint.get_value::<u32, _>("DeviceState").unwrap_or(0);
            if state & 1 == 0 {
                continue;
            }
            let Ok(props) = endpoint.open_subkey_with_flags("Properties", KEY_QUERY_VALUE) else {
                continue;
            };
            let path = props
                .get_value::<String, _>("{b3f8fa53-0004-438e-9003-51a46e139bfc},2")
                .unwrap_or_default();
            if !is_bluetooth_endpoint(&path) {
                continue;
            }
            if let Ok(name) =
                props.get_value::<String, _>("{b3f8fa53-0004-438e-9003-51a46e139bfc},6")
            {
                out.push(name.to_lowercase());
            }
        }
    }
    out
}

/// 音频端点设备路径是否来自蓝牙栈（BTHENUM / BTHHFENUM / BTHLE*）。
///
/// 2.4G/USB 接收器会枚举出与蓝牙耳机同名的音频端点；只按名字匹配会把已断开的
/// 蓝牙设备误判为仍连着，继续展示节点上缓存的旧电量。
fn is_bluetooth_endpoint(path: &str) -> bool {
    let low = path.trim().to_ascii_lowercase();
    let tail = low
        .split_once('}')
        .map_or(low.as_str(), |(_, tail)| tail)
        .trim_start_matches('.');
    ["bthenum\\", "bthhfenum\\", "bthle\\", "bthledevice\\"]
        .iter()
        .any(|prefix| tail.starts_with(prefix))
}

/// 蓝牙栈是否报告该地址已连接。
///
/// 枚举失败（None，例如蓝牙已关闭）或枚举结果为空表时按未连接处理，避免继续展示
/// 设备节点上残留的旧电量；表里已有其它设备但缺该地址时保持宽松（部分 BLE 设备
/// 不在经典枚举里）。
fn link_connected(conn: Option<&HashMap<String, bool>>, addr: &str) -> bool {
    conn.is_some_and(|map| match map.get(addr) {
        Some(connected) => *connected,
        None => !map.is_empty(),
    })
}

fn audio_endpoint_active(label: &str, active: &[String]) -> bool {
    let needle = label.trim().to_lowercase();
    needle.len() >= 3 && active.iter().any(|name| name.contains(&needle))
}

/// 按蓝牙地址取那一只，读不到返回 `None`。
pub fn find(addr: &str) -> Option<BtDevice> {
    let want = normalize_addr(addr);
    if want.is_empty() {
        return None;
    }
    read_all().into_iter().find(|item| item.addr == want)
}

pub fn read_level(addr: &str) -> Option<u8> {
    find(addr).map(|device| device.level)
}

/// 诊断用：只读查询目标蓝牙音频设备的 Windows 系统属性。
pub fn diagnose_target(addr: &str) -> crate::diag::TargetProbe {
    use crate::diag::TargetProbe;
    let want = normalize_addr(addr);
    if want.is_empty() {
        return TargetProbe::offline("配置缺少蓝牙地址（bt_addr）");
    }
    if let Some(device) = read_all()
        .into_iter()
        .find(|item| normalize_addr(&item.addr) == want)
    {
        return TargetProbe::present(
            Ok(Some((device.level, false))),
            format!(
                "Windows 蓝牙系统属性 API 返回电量 {}%（{}）；只读 cfgmgr32 属性，无收发帧",
                device.level, device.label
            ),
        );
    }
    let present = present_addrs()
        .into_iter()
        .any(|(found, _)| normalize_addr(&found) == want);
    if present {
        TargetProbe::present(
            Ok(None),
            "蓝牙设备节点在场，但系统蓝牙电量属性未上报（未连接/耳机回仓/系统未刷新）",
        )
    } else {
        TargetProbe::offline("系统蓝牙设备枚举未找到该地址（离线/未配对/已移除）")
    }
}

/// 当前在位的蓝牙设备 `(地址, 名称)`，不要求上报电量。
///
/// RFCOMM 通道得自己连上去问，Windows 不给电量属性的设备也可能在 SPP 上提供电量，
/// 所以不能只从 [`read_all`] 的结果里挑候选。
pub fn present_addrs() -> Vec<(String, String)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for instance in present_ids() {
        let Some(addr) = addr_of(&instance) else {
            continue;
        };
        match groups.iter_mut().find(|(known, _)| *known == addr) {
            Some((_, instances)) => instances.push(instance),
            None => groups.push((addr, vec![instance])),
        }
    }
    groups
        .into_iter()
        .map(|(addr, instances)| {
            let label = pick_name(&instances);
            (addr, label)
        })
        .collect()
}

/// `{蓝牙地址: 当前是否连着}`；枚举不了（没蓝牙 / API 不可用）返回 `None`。
///
/// 耳机放回仓里时，协议节点仍然「在位」，电量属性还是上一次上报的缓存值，Windows
/// 「设置」里那个百分比也是这么来的。要判断是不是真连着，只能问蓝牙栈：已配对设备的
/// `BLUETOOTH_DEVICE_INFO.fConnected` 才是当前链路状态。
pub fn connection_map() -> Option<HashMap<String, bool>> {
    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: TRUE,
        fReturnRemembered: TRUE,
        fReturnConnected: TRUE,
        ..Default::default()
    };
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        ..Default::default()
    };

    // SAFETY: `params`/`info` are fully initialized (dwSize included, as the API requires)
    // and outlive the call; `info` is a valid out-parameter. `find` is closed once below.
    let find = match unsafe { BluetoothFindFirstDevice(&params, &mut info) } {
        Ok(handle) => handle,
        Err(err) if is_no_more_items(&err) => return Some(HashMap::new()),
        Err(_) => return None,
    };

    let mut out = HashMap::new();
    loop {
        // SAFETY: `info` was filled in by the call above or by the previous iteration,
        // so its bytes are readable; `rgBytes` is the 6-byte view of the address union.
        let raw = unsafe { info.Address.Anonymous.rgBytes };
        out.insert(addr_text(&raw), info.fConnected.as_bool());
        // The API requires dwSize to be refreshed before every call.
        info.dwSize = size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
        // SAFETY: `find` is a live find handle owned by this function and `info` is a
        // valid out-parameter whose dwSize was just refreshed.
        if unsafe { BluetoothFindNextDevice(find, &mut info) }.is_err() {
            break;
        }
    }
    // SAFETY: `find` came from `BluetoothFindFirstDevice` and is closed exactly once here.
    let _ = unsafe { BluetoothFindDeviceClose(find) };
    Some(out)
}

#[derive(Default)]
struct Group {
    instances: Vec<String>,
    level: Option<u8>,
    /// 真正报出电量的那个节点，vid/pid 从它这里取。
    node: String,
}

/// `re.error == ERROR_NO_MORE_ITEMS` 时把「一个都没枚举到」当成空表。
fn is_no_more_items(err: &Error) -> bool {
    err.code() == HRESULT::from_win32(ERROR_NO_MORE_ITEMS.0)
}

/// 当前在位的蓝牙设备节点实例 ID（缓冲区不够就加倍重试）。
///
/// 返回的是「双 \0 结尾」的多字符串，得整块拆开。
fn present_ids() -> Vec<String> {
    let mut out = Vec::new();
    for prefix in ENUM_PREFIXES {
        let filter = wide(prefix);
        let mut cap = LIST_CAP_START;
        for _ in 0..LIST_ATTEMPTS {
            let mut buf = vec![0u16; cap];
            // SAFETY: `filter` is a NUL-terminated UTF-16 string that outlives the call and
            // `buf` is a writable buffer of exactly `buf.len()` code units.
            let rc =
                unsafe { CM_Get_Device_ID_ListW(PCWSTR(filter.as_ptr()), &mut buf, CM_PRESENT) };
            if rc == CR_SUCCESS {
                out.extend(multi_sz(&buf));
                break;
            }
            if rc != CR_BUFFER_SMALL {
                break;
            }
            cap *= 2;
        }
    }
    out
}

/// 拆「双 \0 结尾」的多字符串块，丢掉空串（等价于 `split("\0")` 后过滤空串）。
fn multi_sz(buf: &[u16]) -> Vec<String> {
    buf.split(|&unit| unit == 0)
        .filter(|part| !part.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// 读一个设备属性，返回 (类型, bytes)；读不到返回 `None`。
///
/// 类型本身用不上（不同蓝牙栈给同一个值标的类型不一样，实测是 INT16），按原始
/// 字节解释。
fn devnode_property(devinst: u32, key: &DEVPROPKEY, cap: usize) -> Option<(DEVPROPTYPE, Vec<u8>)> {
    let mut cap = cap.max(1);
    for _ in 0..2 {
        let mut ptype = DEVPROPTYPE(0);
        let mut size = u32::try_from(cap).ok()?;
        let mut buf = vec![0u8; cap];
        // SAFETY: `key` is a valid DEVPROPKEY, `ptype`/`size` are valid out-parameters and
        // `buf` is writable for `size` bytes, which is what `size` reports as its capacity.
        let rc = unsafe {
            CM_Get_DevNode_PropertyW(
                devinst,
                key,
                &mut ptype,
                Some(buf.as_mut_ptr()),
                &mut size,
                0,
            )
        };
        if rc == CR_SUCCESS {
            // Python 切片 `buf[:size]`：size 超过容量时也只给整块。
            buf.truncate((size as usize).min(buf.len()));
            return Some((ptype, buf));
        }
        if rc == CR_BUFFER_SMALL && size > 0 {
            cap = size as usize;
        } else {
            return None;
        }
    }
    None
}

fn battery_of(instance: &str) -> Option<u8> {
    let device_id = wide(instance);
    let mut devinst: u32 = 0;
    // SAFETY: `device_id` is a NUL-terminated UTF-16 string that outlives the call and
    // `devinst` is a valid out-parameter for one devnode id.
    let rc = unsafe {
        CM_Locate_DevNodeW(
            &mut devinst,
            PCWSTR(device_id.as_ptr()),
            CM_LOCATE_DEVNODE_NORMAL,
        )
    };
    if rc != CR_SUCCESS {
        return None;
    }
    // 值本身是一个字节，但不同栈标的类型不一样（实测标的是 INT16），按原始字节取。
    let (_ptype, raw) = devnode_property(devinst, &KEY_BATTERY, PROP_CAP_START)?;
    battery_level(&raw)
}

/// 原始字节 → 电量：1..=2 字节小端，且 `<= 100` 才算有效。
fn battery_level(raw: &[u8]) -> Option<u8> {
    let level = match raw {
        [byte] => u16::from(*byte),
        [low, high] => u16::from_le_bytes([*low, *high]),
        _ => return None,
    };
    (level <= 100).then_some(level as u8)
}

/// 注册表里的 FriendlyName；读不到返回空串。
fn reg_name(instance: &str) -> String {
    let path = format!(r"{ENUM_KEY}\{instance}");
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(&path, KEY_QUERY_VALUE)
        .and_then(|key| key.get_value::<String, _>(FRIENDLY_NAME))
        .map(|name| name.trim().to_string())
        .unwrap_or_default()
}

/// 通用串口节点的 FriendlyName 特征（大小写不敏感包含匹配）。
///
/// Windows 给蓝牙 SPP 节点起的名字不是设备型号，只在所有候选都只有这种名字时兜底。
const GENERIC_SERIAL_MARKERS: [&str; 5] = [
    "蓝牙链接上的标准串行",
    "标准串行",
    "standard serial over bluetooth",
    "bluetooth serial port",
    "蓝牙串行端口",
];

fn is_generic_serial_name(text: &str) -> bool {
    let low = text.to_lowercase();
    GENERIC_SERIAL_MARKERS
        .iter()
        .any(|marker| low.contains(marker))
}

/// 同一地址的几个节点里挑设备名。
///
/// FriendlyName 常常是 `@dll,#1;%1 Hands-Free AG%0;(Bluetooth Headset)` 这种间接串，
/// 我们解不了资源；但尾巴上括号里那份就是 Windows 显示的型号，直接取它。
///
/// 通用串口节点名放最后兜底：只要还有非串口的可读名或括号提示，就不选它。
fn pick_name(instances: &[String]) -> String {
    pick_name_with_preferred(instances, None)
}

/// 与 [`pick_name`] 相同，但优先把 `preferred`（真正上报电量的节点）排在最前面。
fn pick_name_with_preferred(instances: &[String], preferred: Option<&str>) -> String {
    let mut ordered: Vec<&String> = Vec::with_capacity(instances.len());
    if let Some(node) = preferred
        && let Some(found) = instances.iter().find(|instance| instance.as_str() == node)
    {
        ordered.push(found);
    }
    ordered.extend(
        instances
            .iter()
            .filter(|instance| Some(instance.as_str()) != preferred),
    );
    let candidates: Vec<String> = ordered.into_iter().map(|instance| reg_name(instance)).collect();
    pick_name_from_candidates(&candidates)
}

/// 从已读取的 FriendlyName 候选里挑名字（纯函数，便于单测）。
fn pick_name_from_candidates(candidates: &[String]) -> String {
    // 第一轮：非 '@' 的可读名，跳过通用串口名。
    for text in candidates {
        if text.is_empty() || text.starts_with('@') || is_generic_serial_name(text) {
            continue;
        }
        return clean_name(text);
    }
    // 第二轮：'@' 资源串尾巴括号里的提示（跳过通用串口提示）。
    for text in candidates {
        if !text.starts_with('@') {
            continue;
        }
        if let Some(hint) = trailing_hint(text) {
            let hint = hint.trim();
            if !hint.is_empty() && !is_generic_serial_name(hint) {
                return clean_name(hint);
            }
        }
    }
    // 兜底：全部候选都只是通用串口名时，原样返回第一个非空串口名。
    for text in candidates {
        if !text.is_empty() && is_generic_serial_name(text) {
            return text.clone();
        }
    }
    String::new()
}

/// 剥掉协议节点名字上的后缀；剥空了就原样返回（等价于 `.strip() or text`）。
fn clean_name(text: &str) -> String {
    let low = text.to_lowercase();
    for suffix in STRIP_SUFFIXES {
        if low.ends_with(suffix) {
            // 后缀是 ASCII，正常输入下按字节截断就是对的；万一非 ASCII 小写改变了长度，
            // `get` 会返回 None，那样也回到「原样返回」。
            let cut = text.len().saturating_sub(suffix.len());
            let trimmed = text.get(..cut).map_or("", str::trim);
            if trimmed.is_empty() {
                return text.to_string();
            }
            return trimmed.to_string();
        }
    }
    text.to_string()
}

/// `_RE_HINT`：`\(([^()]*)\)\s*\Z`，`re.search` 取最左命中，返回括号里的内容。
fn trailing_hint(text: &str) -> Option<&str> {
    for (open, _) in text.match_indices('(') {
        let inner = &text[open + 1..];
        let Some(close) = inner.find(')') else {
            continue;
        };
        if inner[..close].contains('(') {
            continue;
        }
        if !inner[close + 1..].trim_end().is_empty() {
            continue;
        }
        return Some(&inner[..close]);
    }
    None
}

/// `_RE_ADDR`：实例名末尾 12 位十六进制 MAC，可带 `_hex` 后缀，取最左命中。
fn addr_of(instance: &str) -> Option<String> {
    let low = instance.to_lowercase();
    let bytes = low.as_bytes();
    for (start, run) in bytes.windows(12).enumerate() {
        if !run.iter().all(|byte| is_hex(*byte)) {
            continue;
        }
        let rest = &bytes[start + 12..];
        let tail_ok = rest.is_empty()
            || (rest[0] == b'_' && rest.len() > 1 && rest[1..].iter().all(|byte| is_hex(*byte)));
        if tail_ok {
            return Some(String::from_utf8_lossy(run).to_uppercase());
        }
    }
    None
}

/// `_RE_VID`：`vid&[0-9a-f]{4}([0-9a-f]{4})`，取后 4 位，大写。
fn vid_of(instance_lower: &str) -> Option<String> {
    let run = hex_run_after(instance_lower, b"vid&", 8)?;
    Some(run[4..8].to_uppercase())
}

/// `_RE_PID`：`pid&([0-9a-f]{4,8})`，取最后 4 位，大写。
fn pid_of(instance_lower: &str) -> Option<String> {
    let run = hex_run_after(instance_lower, b"pid&", 4)?;
    // `{4,8}` 是贪婪的：超过 8 位只吃前 8 位。
    let run = &run[..run.len().min(8)];
    Some(run[run.len() - 4..].to_uppercase())
}

/// 在 `text` 里找最左的 `tag`，返回其后连续的小写十六进制串（长度至少 `min`）。
fn hex_run_after<'a>(text: &'a str, tag: &[u8], min: usize) -> Option<&'a str> {
    let bytes = text.as_bytes();
    for start in 0..bytes.len().saturating_sub(tag.len() - 1) {
        if &bytes[start..start + tag.len()] != tag {
            continue;
        }
        let from = start + tag.len();
        let mut to = from;
        while to < bytes.len() && is_hex(bytes[to]) {
            to += 1;
        }
        if to - from >= min {
            // 全是 ASCII 十六进制，字节下标必然落在字符边界上。
            return Some(&text[from..to]);
        }
    }
    None
}

fn is_hex(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

/// `_addr_text`：`Address.rgBytes` 反序，每字节两字符大写十六进制。
fn addr_text(raw: &[u8; 6]) -> String {
    let mut out = String::with_capacity(12);
    for byte in raw.iter().rev() {
        // 写 String 不会失败。
        let _ = write!(out, "{byte:02X}");
    }
    out
}

/// `find` 的输入规范化：去掉 `:`/`-`、去首尾空白、转大写。
pub fn normalize_addr(addr: &str) -> String {
    addr.replace([':', '-'], "").trim().to_uppercase()
}

/// UTF-16 + 结尾 NUL，供 `PCWSTR` 参数使用。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_addr_strips_separators_and_upcases() {
        assert_eq!(normalize_addr(" aa:bb:cc:dd:ee:ff "), "AABBCCDDEEFF");
        assert_eq!(normalize_addr("aa-bb-cd-de-ef-01"), "AABBCDDEEF01");
        assert_eq!(normalize_addr(""), "");
    }

    #[test]
    fn battery_level_accepts_one_or_two_bytes_up_to_100() {
        assert_eq!(battery_level(&[60]), Some(60));
        assert_eq!(battery_level(&[0x2c, 0x00]), Some(44));
        assert_eq!(battery_level(&[100]), Some(100));
        assert_eq!(battery_level(&[101]), None);
        assert_eq!(battery_level(&[0x2c, 0x01]), None);
        assert_eq!(battery_level(&[]), None);
        assert_eq!(battery_level(&[1, 2, 3]), None);
    }

    #[test]
    fn instance_addr_supports_hex_suffix() {
        assert_eq!(
            addr_of(r"bthledevice\dev_abc_aabbccddeeff"),
            Some("AABBCCDDEEFF".to_string())
        );
        assert_eq!(
            addr_of(r"BTHENUM\dev_AABBCCDDEEFF_0002"),
            Some("AABBCCDDEEFF".to_string())
        );
        assert_eq!(addr_of(r"bthledevice\dev_abc"), None);
    }

    #[test]
    fn vid_and_pid_come_from_the_bth_address_tags() {
        let node = r"bthledevice\{00001812-0000-1000-8000-00805f9b34fb}_vid&0002045e_pid&02fd";
        assert_eq!(vid_of(node), Some("045E".to_string()));
        assert_eq!(pid_of(node), Some("02FD".to_string()));
        assert_eq!(vid_of("hid\\vid_045e"), None);
        assert_eq!(pid_of(""), None);
    }

    #[test]
    fn clean_name_strips_protocol_suffixes() {
        assert_eq!(clean_name("VXE V3 NK hands-free ag"), "VXE V3 NK");
        assert_eq!(clean_name("VXE V3 NK stereo"), "VXE V3 NK");
        assert_eq!(clean_name("Headset"), "Headset");
    }

    #[test]
    fn trailing_hint_reads_the_last_parenthesis() {
        assert_eq!(
            trailing_hint("@dll,#1;%1 Hands-Free AG%0;(Bluetooth Headset)"),
            Some("Bluetooth Headset")
        );
        assert_eq!(trailing_hint("Smart Watch"), None);
        assert_eq!(trailing_hint("Foo (Bar) tail"), None);
    }

    #[test]
    fn pick_name_prefers_audio_node_over_generic_serial() {
        let candidates = vec![
            "蓝牙链接上的标准串行 (COM18)".to_string(),
            "VXE V3 NK Stereo".to_string(),
        ];
        assert_eq!(pick_name_from_candidates(&candidates), "VXE V3 NK");
    }

    #[test]
    fn pick_name_prefers_trailing_hint_over_generic_serial() {
        let candidates = vec![
            "Standard Serial over Bluetooth link (COM18)".to_string(),
            "@dll,#1;%1 Hands-Free AG%0;(Bluetooth Headset)".to_string(),
        ];
        assert_eq!(pick_name_from_candidates(&candidates), "Bluetooth Headset");
    }

    #[test]
    fn pick_name_falls_back_to_first_non_empty_serial_name() {
        let candidates = vec![
            "".to_string(),
            "蓝牙链接上的标准串行 (COM18)".to_string(),
            "Bluetooth Serial Port (COM19)".to_string(),
        ];
        assert_eq!(
            pick_name_from_candidates(&candidates),
            "蓝牙链接上的标准串行 (COM18)"
        );
        let only_english = vec!["Standard Serial over Bluetooth link (COM18)".to_string()];
        assert_eq!(
            pick_name_from_candidates(&only_english),
            "Standard Serial over Bluetooth link (COM18)"
        );
    }

    #[test]
    fn pick_name_prefers_plain_readable_name_before_serial_name() {
        let candidates = vec![
            "蓝牙链接上的标准串行 (COM18)".to_string(),
            "Smart Watch".to_string(),
        ];
        assert_eq!(pick_name_from_candidates(&candidates), "Smart Watch");
    }

    #[test]
    fn audio_endpoint_active_matches_by_folded_name() {
        let active = vec!["耳机 (edifier w820nb stereo)".to_string()];
        assert!(audio_endpoint_active("EDIFIER W820NB", &active));
        assert!(!audio_endpoint_active("AB", &active));
        assert!(!audio_endpoint_active("Other Headset", &active));
        assert!(!audio_endpoint_active("EDIFIER", &[]));
    }

    #[test]
    fn bluetooth_endpoint_paths_exclude_usb_receivers() {
        assert!(is_bluetooth_endpoint(
            "{1}.BTHENUM\\{0000110B-0000-1000-8000-00805F9B34FB}_VID&00010642_PID&0220\\7&152DC2BD&0&12118C6F3782_C00000000"
        ));
        assert!(is_bluetooth_endpoint(
            "{1}.BTHHFENUM\\BTHHFPAUDIO\\8&2E16E86F&0&97"
        ));
        assert!(is_bluetooth_endpoint(
            "{1}.BTHLEDevice\\{00001101-0000-1000-8000-00805f9b34fb}_Dev_12118c6f3782"
        ));
        assert!(!is_bluetooth_endpoint(
            "{1}.USB\\VID_3654&PID_5055&MI_00\\6&1234&0&0000"
        ));
        assert!(!is_bluetooth_endpoint(
            "{1}.HDAUDIO\\FUNC_01&VEN_10EC&DEV_0257\\4&1F7B79AA&0&0001"
        ));
        assert!(!is_bluetooth_endpoint(""));
    }

    #[test]
    fn connection_map_none_or_empty_is_not_connected() {
        let mut map = HashMap::new();
        map.insert("AABBCCDDEEFF".to_string(), false);
        map.insert("112233445566".to_string(), true);
        assert!(!link_connected(None, "AABBCCDDEEFF"));
        assert!(!link_connected(Some(&map), "AABBCCDDEEFF"));
        assert!(link_connected(Some(&map), "112233445566"));
        assert!(link_connected(Some(&map), "MISSINGADDR00"));
        let empty = HashMap::new();
        assert!(!link_connected(Some(&empty), "AABBCCDDEEFF"));
    }
}
