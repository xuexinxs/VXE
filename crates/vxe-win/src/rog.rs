//! ASUS ROG Omni（0B05:1ACE）/ SPEEDNOVA 8K（0B05:1AD0）配对表与专用读取。
//!
//! 只读：只发查询命令（配对表 01 A0、键盘 12 01、鼠标 12 07），不写任何设置。
//! 结构与偏移来自 HaloBattery AsusProvider、krisgfx9 rog.cpp、ferloom rog_omni.rs。

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use vxe_core::battery::{BatteryState, DeviceSpec, ReadResult};

use crate::hid::{self, HidDevice, HidInterfaceInfo, RogExchange};

pub const VID: &str = "0B05";
pub const OMNI_PID: &str = "1ACE";
pub const SPEEDNOVA_PID: &str = "1AD0";
pub const OMNI_KBD_PROFILE: &str = "asus-rog-omni-kbd";
pub const OMNI_MOUSE_PROFILE: &str = "asus-rog-omni-mouse";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Keyboard,
    Mouse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairModel {
    pub pair_pid: u16,
    pub model_id: &'static str,
    pub kind: Kind,
    /// Omni 键盘回包的电量字节（含 report id 计数）；鼠标恒 0。
    pub level_at: usize,
}

const fn kb(pid: u16, id: &'static str, level_at: usize) -> PairModel {
    PairModel {
        pair_pid: pid,
        model_id: id,
        kind: Kind::Keyboard,
        level_at,
    }
}

const fn ms(pid: u16, id: &'static str) -> PairModel {
    PairModel {
        pair_pid: pid,
        model_id: id,
        kind: Kind::Mouse,
        level_at: 0,
    }
}

pub const PAIR_MODELS: &[PairModel] = &[
    kb(0x1A85, "asus-rog-azoth-cable", 6),
    kb(0x1C12, "asus-rog-azoth-96-he", 6),
    kb(0x1EC3, "asus-rog-azoth-96-he", 6),
    kb(0x1B42, "asus-rog-azoth-extreme", 6),
    kb(0x1CF1, "asus-rog-azoth-extreme-se", 6),
    kb(0x1C25, "asus-rog-azoth-x", 6),
    kb(0x1AB0, "asus-rog-strix-scope-ii-96", 6),
    kb(0x1B7A, "asus-rog-strix-scope-ii-96-rx", 6),
    kb(0x1B06, "asus-rog-falchion-rx-low-profile", 11),
    kb(0x1CEA, "asus-rog-strix-morph-96-wireless", 6),
    kb(0x1E0C, "asus-rog-strix-morph-96-x-wireless", 6),
    kb(0x1E5D, "asus-rog-strix-morph-96-wireless-pbz", 6),
    kb(0x1DA4, "asus-rog-azoth-extreme-edition-20", 6),
    kb(0x1DA0, "asus-rog-azoth-ii", 6),
    kb(0x1C31, "asus-rog-falcata", 6),
    kb(0x1DF1, "asus-rog-falchion-ace-65-he-wireless", 6),
    kb(0x1E3D, "asus-rog-falchion-ace-65-he-wireless", 6),
    kb(0x1E3E, "asus-rog-falchion-ace-65-he-wireless", 6),
    kb(0x1E05, "asus-rog-falchion-ace-tkl-he-wireless", 6),
    kb(0x1E41, "asus-rog-falchion-ace-tkl-he-wireless", 6),
    kb(0x1E42, "asus-rog-falchion-ace-tkl-he-wireless", 6),
    kb(0x1D6A, "asus-rog-tx75-analog", 6),
    ms(0x1B65, "rog-harpe-ace-mini"),
    ms(0x1C0E, "rog-keris-ii-origin"),
    ms(0x1D4E, "rog-keris-ii-origin-kjp"),
    ms(0x1A94, "rog-harpe-ace-aim-lab"),
    ms(0x1AD7, "rog-strix-impact-iii-wireless"),
    ms(0x1A72, "rog-gladius-iii-aimpoint"),
    ms(0x1A68, "rog-keris-wireless-aimpoint"),
    ms(0x1A6A, "rog-keris-wireless-aimpoint"),
    ms(0x1B1A, "rog-keris-ii-ace"),
    ms(0x1B18, "rog-keris-ii-ace"),
    ms(0x1B68, "rog-harpe-ace-extreme"),
    ms(0x1B69, "rog-harpe-ace-extreme"),
];

pub fn model_for_pair(pid: u16) -> Option<&'static PairModel> {
    PAIR_MODELS.iter().find(|model| model.pair_pid == pid)
}

pub fn model_for_model_id(id: &str) -> Option<&'static PairModel> {
    PAIR_MODELS
        .iter()
        .find(|model| model.model_id.eq_ignore_ascii_case(id))
}

pub fn candidates_for(kind: Kind) -> Vec<&'static str> {
    let mut ids = Vec::new();
    for model in PAIR_MODELS.iter().filter(|model| model.kind == kind) {
        if !ids.contains(&model.model_id) {
            ids.push(model.model_id);
        }
    }
    ids
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PairTargets {
    pub keyboard: Option<&'static PairModel>,
    pub mouse: Option<&'static PairModel>,
}

pub fn pair_targets(pids: &[u16]) -> PairTargets {
    let mut out = PairTargets::default();
    for &pid in pids {
        let Some(model) = model_for_pair(pid) else {
            continue;
        };
        match model.kind {
            Kind::Keyboard if out.keyboard.is_none() => out.keyboard = Some(model),
            Kind::Mouse if out.mouse.is_none() => out.mouse = Some(model),
            _ => {}
        }
    }
    out
}

/// 配对表回包：字节 5 起每 4 字节一槽，小端 PID，0 结束。
pub fn decode_pairs(frame: &[u8]) -> Vec<u16> {
    let start = if frame.len() >= 2 && frame[0] == 0x01 && frame[1] == 0xA0 {
        5
    } else if frame.first() == Some(&0xA0) {
        4
    } else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut at = start;
    while at + 1 < frame.len() {
        let pid = u16::from_le_bytes([frame[at], frame[at + 1]]);
        if pid == 0 {
            break;
        }
        out.push(pid);
        at += 4;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameReading {
    Reading { level: u8, charging: bool },
    Asleep,
    Ignore,
}

fn is_nak(frame: &[u8]) -> bool {
    (frame.len() >= 3 && frame[1] == 0xFF && frame[2] == 0xAA)
        || (frame.len() >= 2 && frame[0] == 0xFF && frame[1] == 0xAA)
}

fn is_pair_reply(frame: &[u8]) -> bool {
    !is_nak(frame)
        && ((frame.len() >= 2 && frame[0] == 0x01 && frame[1] == 0xA0)
            || frame.first() == Some(&0xA0))
}

fn normalize_omni_keyboard(frame: &[u8]) -> Option<Vec<u8>> {
    if frame.len() >= 3 && frame[0] == 0x02 && frame[1] == 0x12 && frame[2] == 0x01 {
        Some(frame.to_vec())
    } else if frame.len() >= 2 && frame[0] == 0x12 && frame[1] == 0x01 {
        let mut out = vec![0x02];
        out.extend_from_slice(frame);
        Some(out)
    } else {
        None
    }
}

fn is_omni_keyboard_reply(frame: &[u8]) -> bool {
    !is_nak(frame) && normalize_omni_keyboard(frame).is_some()
}

fn normalize_omni_mouse(frame: &[u8]) -> Option<Vec<u8>> {
    if frame.len() >= 3 && frame[0] == 0x03 && frame[1] == 0x12 && frame[2] == 0x07 {
        Some(frame.to_vec())
    } else if frame.len() >= 2 && frame[0] == 0x12 && frame[1] == 0x07 {
        let mut out = vec![0x03];
        out.extend_from_slice(frame);
        Some(out)
    } else {
        None
    }
}

fn is_omni_mouse_reply(frame: &[u8]) -> bool {
    !is_nak(frame) && normalize_omni_mouse(frame).is_some()
}

fn normalize_report_zero(frame: &[u8]) -> Vec<u8> {
    if frame.first() == Some(&0x00) {
        frame.to_vec()
    } else {
        let mut out = vec![0x00];
        out.extend_from_slice(frame);
        out
    }
}

fn is_direct_keyboard_reply(frame: &[u8]) -> bool {
    !is_nak(frame)
        && ((frame.len() >= 3 && frame[0] == 0x00 && frame[1] == 0x12 && frame[2] == 0x01)
            || (frame.len() >= 2 && frame[0] == 0x12 && frame[1] == 0x01))
}

fn is_direct_mouse_reply(frame: &[u8]) -> bool {
    !is_nak(frame)
        && ((frame.len() >= 3 && frame[0] == 0x00 && frame[1] == 0x12 && frame[2] == 0x07)
            || (frame.len() >= 2 && frame[0] == 0x12 && frame[1] == 0x07))
}

pub(crate) fn parse_omni_keyboard_frame(frame: &[u8], level_at: usize) -> FrameReading {
    if is_nak(frame) {
        return FrameReading::Asleep;
    }
    let Some(norm) = normalize_omni_keyboard(frame) else {
        return FrameReading::Ignore;
    };
    if norm.len() <= level_at.max(9) {
        return FrameReading::Ignore;
    }
    let level = norm[level_at];
    if level > 100 {
        return FrameReading::Ignore;
    }
    let charging = norm[9] == 1;
    if level == 0 && !charging {
        return FrameReading::Asleep;
    }
    FrameReading::Reading { level, charging }
}

pub(crate) fn parse_omni_mouse_frame(frame: &[u8]) -> FrameReading {
    if is_nak(frame) {
        return FrameReading::Asleep;
    }
    let Some(norm) = normalize_omni_mouse(frame) else {
        return FrameReading::Ignore;
    };
    if norm.len() <= 10 {
        return FrameReading::Ignore;
    }
    let level = norm[5];
    if level > 100 {
        return FrameReading::Ignore;
    }
    let charging = norm[10] != 0;
    if level == 0 && !charging {
        return FrameReading::Asleep;
    }
    FrameReading::Reading { level, charging }
}

pub(crate) fn parse_direct_keyboard_frame(frame: &[u8], level_at: usize) -> FrameReading {
    if is_nak(frame) {
        return FrameReading::Asleep;
    }
    if !is_direct_keyboard_reply(frame) {
        return FrameReading::Ignore;
    }
    let norm = normalize_report_zero(frame);
    if norm.len() <= level_at.max(9) {
        return FrameReading::Ignore;
    }
    let level = norm[level_at];
    if level > 100 {
        return FrameReading::Ignore;
    }
    FrameReading::Reading {
        level,
        charging: norm[9] == 1,
    }
}

pub(crate) fn parse_direct_mouse_frame(frame: &[u8]) -> FrameReading {
    if is_nak(frame) {
        return FrameReading::Asleep;
    }
    if !is_direct_mouse_reply(frame) {
        return FrameReading::Ignore;
    }
    let norm = normalize_report_zero(frame);
    if norm.len() <= 10 {
        return FrameReading::Ignore;
    }
    let level = norm[5];
    if level > 100 {
        return FrameReading::Ignore;
    }
    let charging = norm[10] != 0;
    if level == 0 && !charging {
        return FrameReading::Asleep;
    }
    FrameReading::Reading { level, charging }
}

fn reading_result(reading: FrameReading) -> Option<ReadResult> {
    match reading {
        FrameReading::Reading { level, charging } => Some(ReadResult {
            state: BatteryState::Ok,
            level: Some(level),
            charging,
        }),
        FrameReading::Asleep => Some(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        }),
        FrameReading::Ignore => None,
    }
}

#[derive(Debug, Clone)]
pub struct RogRow {
    pub model: &'static PairModel,
    pub profile: &'static str,
    pub receiver_pid: &'static str,
    pub instance: String,
}

#[derive(Debug, Default)]
pub struct RogDiscovery {
    pub rows: Vec<RogRow>,
    /// 1ACE instances whose pair list answered; 普通扫描不得再为它们补行。
    pub handled: HashSet<String>,
}

fn query_pairs(path: &str) -> Option<Vec<u16>> {
    let request = [0x01u8, 0xA0, 0x00, 0x00];
    match hid::raw_exchange(path, &request, 64, 64, 800, is_pair_reply) {
        RogExchange::Frame(frame) => Some(decode_pairs(&frame)),
        _ => None,
    }
}

fn pair_rows(
    receiver_pid: &'static str,
    instance: &str,
    pids: &[u16],
    has_keyboard: bool,
    has_mouse: bool,
) -> Vec<RogRow> {
    let targets = pair_targets(pids);
    let mut rows = Vec::new();
    if let Some(model) = targets.keyboard
        && has_keyboard
    {
        rows.push(RogRow {
            model,
            profile: OMNI_KBD_PROFILE,
            receiver_pid,
            instance: instance.to_string(),
        });
    }
    if receiver_pid == OMNI_PID
        && let Some(model) = targets.mouse
        && has_mouse
    {
        rows.push(RogRow {
            model,
            profile: OMNI_MOUSE_PROFILE,
            receiver_pid,
            instance: instance.to_string(),
        });
    }
    rows
}

pub fn discover(devices: &[HidDevice]) -> RogDiscovery {
    let mut groups: BTreeMap<(String, String), Vec<&HidDevice>> = BTreeMap::new();
    for device in devices {
        let vid = device.vid.to_ascii_uppercase();
        let pid = device.pid.to_ascii_uppercase();
        if vid != VID || (pid != OMNI_PID && pid != SPEEDNOVA_PID) {
            continue;
        }
        groups
            .entry((pid, device.instance.to_ascii_lowercase()))
            .or_default()
            .push(device);
    }
    let mut out = RogDiscovery::default();
    for ((pid, _), group) in groups {
        let Some(control) = group
            .iter()
            .find(|device| device.collection_no == Some(1) || device.usage_page == 0xFF02)
        else {
            continue;
        };
        let Some(pids) = query_pairs(&control.path) else {
            continue;
        };
        if pid == OMNI_PID {
            if let Some(first) = group.first() {
                out.handled.insert(first.instance.to_ascii_lowercase());
            }
        }
        let has_keyboard = group.iter().any(|device| {
            device.collection_no == Some(2)
                || (device.usage_page == 0xFF00 && device.interface_no == Some(2))
        });
        let has_mouse = group.iter().any(|device| {
            device.collection_no == Some(3)
                || (device.usage_page == 0xFF01 && device.interface_no == Some(2))
        });
        let instance = group
            .first()
            .map(|device| device.instance.as_str())
            .unwrap_or_default();
        out.rows.extend(pair_rows(
            if pid == OMNI_PID {
                OMNI_PID
            } else {
                SPEEDNOVA_PID
            },
            instance,
            &pids,
            has_keyboard,
            has_mouse,
        ));
    }
    out
}

fn instance_matches(dev_instance: &str, iface_instance: &str) -> bool {
    dev_instance.trim().is_empty() || iface_instance.eq_ignore_ascii_case(dev_instance.trim())
}

fn receiver_interface(
    dev: &DeviceSpec,
    pid: &str,
    usage_page: u16,
    collection: u8,
) -> Option<HidInterfaceInfo> {
    let pid = pid.to_ascii_uppercase();
    let mut best: Option<(u8, HidInterfaceInfo)> = None;
    for iface in hid::list_all_interfaces(false) {
        if !iface.dev.vid.eq_ignore_ascii_case(VID)
            || !iface.dev.pid.eq_ignore_ascii_case(&pid)
            || !instance_matches(&dev.instance, &iface.dev.instance)
            || iface.dev.usage_page != usage_page
        {
            continue;
        }
        let rank = if iface.dev.collection_no == Some(collection) {
            0
        } else if iface.dev.interface_no == Some(2) {
            1
        } else {
            2
        };
        if best.as_ref().is_none_or(|(current, _)| rank < *current) {
            best = Some((rank, iface));
        }
    }
    best.map(|(_, iface)| iface)
}

fn direct_interface(
    dev: &DeviceSpec,
    usage_page: u16,
    preferred_iface: u8,
) -> Option<HidInterfaceInfo> {
    let vid = dev.vid.to_ascii_uppercase();
    let pid = dev.pid.to_ascii_uppercase();
    let mut best: Option<(u8, HidInterfaceInfo)> = None;
    for iface in hid::list_all_interfaces(false) {
        if iface.dev.vid != vid
            || iface.dev.pid != pid
            || !instance_matches(&dev.instance, &iface.dev.instance)
            || iface.dev.usage_page != usage_page
        {
            continue;
        }
        let rank = u8::from(iface.dev.interface_no.unwrap_or(0) != preferred_iface);
        if best.as_ref().is_none_or(|(current, _)| rank < *current) {
            best = Some((rank, iface));
        }
    }
    best.map(|(_, iface)| iface)
}

fn exchange(
    iface: &HidInterfaceInfo,
    request: &[u8],
    timeout_ms: u32,
    accept: impl Fn(&[u8]) -> bool,
) -> RogExchange {
    let out_len = if iface.out_len > 0 {
        usize::from(iface.out_len)
    } else {
        64
    };
    let in_len = if iface.in_len > 0 {
        usize::from(iface.in_len)
    } else {
        64
    };
    hid::raw_exchange(
        &iface.dev.path,
        request,
        out_len,
        in_len,
        timeout_ms,
        accept,
    )
}

fn read_receiver_keyboard(dev: &DeviceSpec, receiver_pid: &str) -> Option<ReadResult> {
    let iface = receiver_interface(dev, receiver_pid, 0xFF00, 2)?;
    let level_at = model_for_model_id(&dev.model)
        .filter(|model| model.kind == Kind::Keyboard)
        .map(|model| model.level_at)
        .or_else(|| {
            let control = receiver_interface(dev, receiver_pid, 0xFF02, 1)?;
            let pids = query_pairs(&control.dev.path)?;
            pair_targets(&pids).keyboard.map(|model| model.level_at)
        })
        .unwrap_or(6);
    let request = [0x02u8, 0x12, 0x01];
    match exchange(&iface, &request, 1000, is_omni_keyboard_reply) {
        RogExchange::Frame(frame) => reading_result(parse_omni_keyboard_frame(&frame, level_at)),
        RogExchange::Asleep => Some(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        }),
        RogExchange::None => None,
    }
}

fn direct_keyboard_level_at(dev: &DeviceSpec) -> usize {
    if let Some(model) = model_for_model_id(&dev.model) {
        return model.level_at;
    }
    match dev.pid.to_ascii_uppercase().as_str() {
        "193E" | "193C" | "1B04" | "1B06" => 11,
        _ => 6,
    }
}

fn read_direct_keyboard(dev: &DeviceSpec, level_at: Option<usize>) -> Option<ReadResult> {
    let iface = direct_interface(dev, 0xFF00, 1)?;
    let level_at = level_at.unwrap_or_else(|| direct_keyboard_level_at(dev));
    let request = [0x00u8, 0x12, 0x01];
    match exchange(&iface, &request, 1000, is_direct_keyboard_reply) {
        RogExchange::Frame(frame) => reading_result(parse_direct_keyboard_frame(&frame, level_at)),
        RogExchange::Asleep => Some(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        }),
        RogExchange::None => None,
    }
}

pub fn read_keyboard(dev: &DeviceSpec) -> Option<ReadResult> {
    let pid = dev.pid.to_ascii_uppercase();
    if pid == OMNI_PID {
        read_receiver_keyboard(dev, OMNI_PID)
    } else if pid == SPEEDNOVA_PID {
        read_receiver_keyboard(dev, SPEEDNOVA_PID)
    } else {
        read_direct_keyboard(dev, None)
    }
}

fn read_receiver_mouse(dev: &DeviceSpec) -> Option<ReadResult> {
    let iface = receiver_interface(dev, OMNI_PID, 0xFF01, 3)?;
    let request = [0x03u8, 0x12, 0x07];
    let mut reply = exchange(&iface, &request, 1000, is_omni_mouse_reply);
    if matches!(reply, RogExchange::Asleep) {
        // 鼠标刚唤醒时第一次查询可能被 FF AA 拒绝，40 ms 后重发一次（HaloBattery 同款）。
        std::thread::sleep(Duration::from_millis(40));
        reply = exchange(&iface, &request, 1000, is_omni_mouse_reply);
    }
    match reply {
        RogExchange::Frame(frame) => reading_result(parse_omni_mouse_frame(&frame)),
        RogExchange::Asleep => Some(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        }),
        RogExchange::None => None,
    }
}

pub fn read_direct_mouse(dev: &DeviceSpec) -> Option<ReadResult> {
    let iface = direct_interface(dev, 0xFF01, 0)?;
    let request = [0x00u8, 0x12, 0x07];
    match exchange(&iface, &request, 1200, is_direct_mouse_reply) {
        RogExchange::Frame(frame) => reading_result(parse_direct_mouse_frame(&frame)),
        RogExchange::Asleep => Some(ReadResult {
            state: BatteryState::Sleep,
            level: None,
            charging: false,
        }),
        RogExchange::None => None,
    }
}

pub fn read_mouse(dev: &DeviceSpec) -> Option<ReadResult> {
    if dev.pid.eq_ignore_ascii_case(OMNI_PID) {
        read_receiver_mouse(dev)
    } else {
        read_direct_mouse(dev)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair_frame(pids: &[u16]) -> Vec<u8> {
        let mut frame = vec![0u8; 64];
        frame[0] = 0x01;
        frame[1] = 0xA0;
        for (index, pid) in pids.iter().enumerate() {
            let at = 5 + index * 4;
            let bytes = pid.to_le_bytes();
            frame[at] = bytes[0];
            frame[at + 1] = bytes[1];
            frame[at + 2] = 0x02;
            frame[at + 3] = 0x04;
        }
        frame
    }

    #[test]
    fn decode_pairs_reads_multiple_slots_until_zero() {
        let frame = pair_frame(&[0x1A94, 0x1A85]);
        assert_eq!(decode_pairs(&frame), vec![0x1A94, 0x1A85]);
        assert_eq!(decode_pairs(&pair_frame(&[])), Vec::<u16>::new());
        assert!(decode_pairs(&[0x01, 0xA0, 0x00]).is_empty());
        assert!(decode_pairs(&[0x02, 0xA0, 0, 0, 0, 0x85, 0x1A]).is_empty());
        // report id 被剥离时同样解析。
        let stripped = &frame[1..];
        assert_eq!(decode_pairs(stripped), vec![0x1A94, 0x1A85]);
        // 未以 0 终止但槽位完整时仍读出 PID。
        let mut open = vec![0u8; 9];
        open[0] = 0x01;
        open[1] = 0xA0;
        open[5] = 0x85;
        open[6] = 0x1A;
        assert_eq!(decode_pairs(&open), vec![0x1A85]);
    }

    #[test]
    fn pair_targets_pick_first_keyboard_and_mouse_and_skip_unknown() {
        let targets = pair_targets(&[0xBEEF, 0x1A94, 0x1A85, 0x1B06]);
        assert_eq!(
            targets.mouse.map(|model| model.model_id),
            Some("rog-harpe-ace-aim-lab")
        );
        assert_eq!(
            targets.keyboard.map(|model| model.model_id),
            Some("asus-rog-azoth-cable")
        );
        let targets = pair_targets(&[0x1CF1, 0x1B65, 0x1B06]);
        assert_eq!(
            targets.keyboard.map(|model| model.model_id),
            Some("asus-rog-azoth-extreme-se")
        );
        assert_eq!(
            targets.mouse.map(|model| model.model_id),
            Some("rog-harpe-ace-mini")
        );
        assert_eq!(pair_targets(&[]), PairTargets::default());
        assert_eq!(
            pair_targets(&[0xBEef, 0xD00D]),
            PairTargets::default()
        );
    }

    #[test]
    fn upstream_pair_pids_map_to_models_and_layout() {
        assert_eq!(model_for_pair(0x1A85).unwrap().model_id, "asus-rog-azoth-cable");
        assert_eq!(model_for_pair(0x1CF1).unwrap().model_id, "asus-rog-azoth-extreme-se");
        let falchion = model_for_pair(0x1B06).unwrap();
        assert_eq!(falchion.model_id, "asus-rog-falchion-rx-low-profile");
        assert_eq!(falchion.level_at, 11);
        let out = model_for_pair(0x1B65).unwrap();
        assert_eq!(out.kind, Kind::Mouse);
        assert_eq!(out.model_id, "rog-harpe-ace-mini");
        assert!(model_for_pair(0x9A9A).is_none());
        let keyboards = candidates_for(Kind::Keyboard);
        assert!(keyboards.contains(&"asus-rog-azoth-cable"));
        assert!(keyboards.contains(&"asus-rog-strix-morph-96-wireless"));
        let mice = candidates_for(Kind::Mouse);
        assert!(mice.contains(&"rog-harpe-ace-extreme"));
        assert!(mice.contains(&"rog-keris-ii-ace"));
    }

    #[test]
    fn pair_rows_emit_keyboard_and_mouse_for_omni_but_only_keyboard_for_speednova() {
        let rows = pair_rows(OMNI_PID, "inst-1", &[0x1A94, 0x1A85], true, true);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|row| row.profile == OMNI_KBD_PROFILE && row.model.pair_pid == 0x1A85));
        assert!(rows.iter().any(|row| row.profile == OMNI_MOUSE_PROFILE && row.model.pair_pid == 0x1A94));
        let rows = pair_rows(OMNI_PID, "inst-1", &[0x1A94], true, false);
        assert!(rows.is_empty(), "鼠标通道缺失时不强行出行");
        let rows = pair_rows(SPEEDNOVA_PID, "inst-2", &[0x1C12, 0x1B65], true, true);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].profile, OMNI_KBD_PROFILE);
        assert_eq!(rows[0].model.model_id, "asus-rog-azoth-96-he");
        let rows = pair_rows(OMNI_PID, "inst-3", &[], true, true);
        assert!(rows.is_empty(), "无配对不出行");
    }

    #[test]
    fn omni_keyboard_reply_offsets_charging_and_sleep() {
        let mut frame = vec![0u8; 64];
        frame[0] = 0x02;
        frame[1] = 0x12;
        frame[2] = 0x01;
        frame[6] = 71;
        frame[9] = 1;
        assert_eq!(
            parse_omni_keyboard_frame(&frame, 6),
            FrameReading::Reading { level: 71, charging: true }
        );
        // Falchion RX LP：byte 6 是 0..10 档位，电量在 11。
        let mut falchion = vec![0u8; 64];
        falchion[0] = 0x02;
        falchion[1] = 0x12;
        falchion[2] = 0x01;
        falchion[6] = 5;
        falchion[9] = 0;
        falchion[11] = 64;
        assert_eq!(
            parse_omni_keyboard_frame(&falchion, 11),
            FrameReading::Reading { level: 64, charging: false }
        );
        assert_eq!(
            parse_omni_keyboard_frame(&falchion, 6),
            FrameReading::Reading { level: 5, charging: false }
        );
        // FF AA 休眠。
        let mut asleep = vec![0u8; 64];
        asleep[0] = 0x02;
        asleep[1] = 0xFF;
        asleep[2] = 0xAA;
        assert_eq!(parse_omni_keyboard_frame(&asleep, 6), FrameReading::Asleep);
        // 0 且未充电 = 休眠/未就绪；0 且充电有效。
        let mut zero = vec![0u8; 64];
        zero[0] = 0x02;
        zero[1] = 0x12;
        zero[2] = 0x01;
        assert_eq!(parse_omni_keyboard_frame(&zero, 6), FrameReading::Asleep);
        zero[9] = 1;
        assert_eq!(
            parse_omni_keyboard_frame(&zero, 6),
            FrameReading::Reading { level: 0, charging: true }
        );
        // 错误长度 / 越界电量 / 非键盘回显。
        assert_eq!(parse_omni_keyboard_frame(&frame[..6], 6), FrameReading::Ignore);
        let mut over = frame.clone();
        over[6] = 101;
        assert_eq!(parse_omni_keyboard_frame(&over, 6), FrameReading::Ignore);
        let mut wrong = frame.clone();
        wrong[2] = 0x07;
        assert_eq!(parse_omni_keyboard_frame(&wrong, 6), FrameReading::Ignore);
        // report id 被剥离的回包。
        assert_eq!(
            parse_omni_keyboard_frame(&frame[1..], 6),
            FrameReading::Reading { level: 71, charging: true }
        );
    }

    #[test]
    fn omni_mouse_reply_offsets_charging_and_sleep() {
        let mut frame = vec![0u8; 64];
        frame[0] = 0x03;
        frame[1] = 0x12;
        frame[2] = 0x07;
        frame[5] = 53;
        frame[10] = 1;
        assert_eq!(
            parse_omni_mouse_frame(&frame),
            FrameReading::Reading { level: 53, charging: true }
        );
        let mut asleep = vec![0u8; 64];
        asleep[0] = 0x03;
        asleep[1] = 0xFF;
        asleep[2] = 0xAA;
        assert_eq!(parse_omni_mouse_frame(&asleep), FrameReading::Asleep);
        let mut zero = frame.clone();
        zero[5] = 0;
        zero[10] = 0;
        assert_eq!(parse_omni_mouse_frame(&zero), FrameReading::Asleep);
        zero[10] = 1;
        assert_eq!(
            parse_omni_mouse_frame(&zero),
            FrameReading::Reading { level: 0, charging: true }
        );
        let mut over = frame.clone();
        over[5] = 101;
        assert_eq!(parse_omni_mouse_frame(&over), FrameReading::Ignore);
        assert_eq!(parse_omni_mouse_frame(&frame[..10]), FrameReading::Ignore);
        let mut wrong = frame.clone();
        wrong[0] = 0x02;
        assert_eq!(parse_omni_mouse_frame(&wrong), FrameReading::Ignore);
        assert_eq!(
            parse_omni_mouse_frame(&frame[1..]),
            FrameReading::Reading { level: 53, charging: true }
        );
    }

    #[test]
    fn pair_table_models_exist_in_catalog() {
        let (profiles, errors) = vxe_core::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = vxe_core::battery::models::load(&profiles);
        for entry in PAIR_MODELS {
            let model = models
                .get(entry.model_id)
                .unwrap_or_else(|| panic!("配对表型号 {} 不在型号目录", entry.model_id));
            assert!(
                model
                    .known_ids
                    .iter()
                    .any(|known| known.vid == VID && known.pid == OMNI_PID),
                "{} 应认领 Omni 接收器 0B05:1ACE",
                entry.model_id
            );
            let choice = vxe_core::battery::models::choice(model);
            assert_eq!(choice.id, entry.model_id);
        }
        // ROG 键盘/鼠标协议不得再退化成「系列」合成型号。
        for profile_id in [
            OMNI_KBD_PROFILE,
            OMNI_MOUSE_PROFILE,
            "asus-rog-keyboard",
            "asus-rog-keyboard-falchion",
            "asus-rog-mouse",
            "asus-rog-mouse-quarter",
            "asus-rog-strix-carry",
            "asus-rog-speednova",
            "asus-rog-pelta",
            "rog-strix-go",
        ] {
            let profile = &profiles[profile_id];
            let synthetic_left = models.get(profile_id).is_some_and(|model| {
                model.label == profile.label && model.known_ids == profile.known_ids
            });
            assert!(
                !synthetic_left,
                "ROG 协议 {profile_id} 仍存在合成系列型号"
            );
            assert!(
                models.values().any(|model| model.profile == profile_id),
                "ROG 协议 {profile_id} 缺少显式型号"
            );
        }
    }

    #[test]
    fn direct_keyboard_and_mouse_paths_accept_zero_report_id_or_stripped() {
        let mut kb = vec![0u8; 65];
        kb[0] = 0x00;
        kb[1] = 0x12;
        kb[2] = 0x01;
        kb[6] = 82;
        kb[9] = 1;
        assert_eq!(
            parse_direct_keyboard_frame(&kb, 6),
            FrameReading::Reading { level: 82, charging: true }
        );
        assert_eq!(
            parse_direct_keyboard_frame(&kb[1..], 6),
            FrameReading::Reading { level: 82, charging: true }
        );
        // Falchion 自带的直连路径电量在 11。
        let mut falchion = vec![0u8; 65];
        falchion[1] = 0x12;
        falchion[2] = 0x01;
        falchion[6] = 4;
        falchion[9] = 0;
        falchion[11] = 64;
        assert_eq!(
            parse_direct_keyboard_frame(&falchion, 11),
            FrameReading::Reading { level: 64, charging: false }
        );
        let mut nak = vec![0u8; 65];
        nak[0] = 0x00;
        nak[1] = 0xFF;
        nak[2] = 0xAA;
        assert_eq!(parse_direct_keyboard_frame(&nak, 6), FrameReading::Asleep);

        let mut mouse = vec![0u8; 65];
        mouse[1] = 0x12;
        mouse[2] = 0x07;
        mouse[5] = 45;
        mouse[10] = 1;
        assert_eq!(
            parse_direct_mouse_frame(&mouse),
            FrameReading::Reading { level: 45, charging: true }
        );
        assert_eq!(
            parse_direct_mouse_frame(&mouse[1..]),
            FrameReading::Reading { level: 45, charging: true }
        );
        let mut zero = mouse.clone();
        zero[5] = 0;
        zero[10] = 0;
        assert_eq!(parse_direct_mouse_frame(&zero), FrameReading::Asleep);
        assert_eq!(parse_direct_mouse_frame(&mouse[..10]), FrameReading::Ignore);
    }
}
