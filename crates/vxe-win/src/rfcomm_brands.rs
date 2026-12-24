//! 非三星 RFCOMM/S 耳机的只读协议：Nothing/CMF、Sony、Anker Soundcore。
//!
//! 只提供帧编码和解析，不打开连接、不猜设备型号。连接层用 SDP 查到的通道，
//! 按应答格式识别品牌；解析失败不会有电量读数。

use windows::core::GUID;

use crate::bleadv::TwsReading;
use crate::util::crc16_modbus;

/// Nothing/CMF 厂商服务 GUID。
pub const NOTHING_SERVICE_GUID: GUID = GUID::from_u128(0xAEAC4A03_DFF5_498F_843A_34487CF133EB);
/// Sony Headphones Connect（V1）GUID。
pub const SONY_SERVICE_GUID: GUID = GUID::from_u128(0x96CC203E_5068_46AD_B32D_E316F5E069BA);
/// Sony Sound Connect（V2）GUID。
pub const SONY_V2_SERVICE_GUID: GUID = GUID::from_u128(0x956C7B26_D49A_4BA8_B03F_B17D393CB6E2);

/// Nothing 电量查询：`55 60 01 07 C0 00 00 seq` + CRC16/MODBUS 小端。
pub fn nothing_request(seq: u8) -> Vec<u8> {
    let mut frame = vec![0x55, 0x60, 0x01, 0x07, 0xC0, 0, 0, seq];
    frame.extend_from_slice(&crc16_modbus(&frame).to_le_bytes());
    frame
}

/// Nothing 应答 → 三路读数。
pub fn parse_nothing(frame: &[u8]) -> Option<TwsReading> {
    let at = frame.windows(3).position(|w| w == [0x55, 0x60, 0x01])?;
    let frame = &frame[at..];
    if frame.len() < 11 || !matches!((frame[3], frame[4]), (0x07, 0x40) | (0x07, 0xC0)) {
        return None;
    }
    let len = usize::from(frame[5]);
    if frame.len() < 8 + len + 2 || len < 3 {
        return None;
    }
    let payload = &frame[8..8 + len];
    let crc_at = 8 + len;
    let expected = u16::from_le_bytes([frame[crc_at], frame[crc_at + 1]]);
    if crc16_modbus(&frame[..crc_at]) != expected {
        return None;
    }
    let mut reading = TwsReading::default();
    for index in 0..usize::from(payload[0]) {
        let Some(pair) = payload.get(1 + index * 2..3 + index * 2) else {
            break;
        };
        let level = pair[1] & 0x7F;
        if level > 100 {
            continue;
        }
        let charging = pair[1] & 0x80 != 0;
        match pair[0] {
            0x02 => {
                reading.left = Some(level);
                reading.left_charging = charging;
            }
            0x03 => {
                reading.right = Some(level);
                reading.right_charging = charging;
            }
            0x04 => {
                reading.case = Some(level);
                reading.case_charging = charging;
            }
            _ => {}
        }
    }
    ((reading.left.is_some() || reading.right.is_some() || reading.case.is_some())
        && len >= payload.len())
    .then_some(reading)
}

/// Sony 帧边界字节与转义。
const SONY_START: u8 = 0x3E;
const SONY_END: u8 = 0x3C;
const SONY_ESCAPE: u8 = 0x3D;
const SONY_ESCAPE_MASK: u8 = 0xEF;

/// Sony 帧：`3E <type> <seq> <len:u32BE> <payload> <sum8> 3C`，正文转义 3C/3D/3E。
pub fn sony_encode(kind: u8, seq: u8, payload: &[u8]) -> Vec<u8> {
    let mut body = vec![kind, seq];
    body.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(0).to_be_bytes());
    body.extend_from_slice(payload);
    let checksum = body.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    body.push(checksum);

    let mut out = vec![SONY_START];
    for byte in body {
        if matches!(byte, SONY_START | SONY_END | SONY_ESCAPE) {
            out.push(SONY_ESCAPE);
            out.push(byte & SONY_ESCAPE_MASK);
        } else {
            out.push(byte);
        }
    }
    out.push(SONY_END);
    out
}

/// Sony 帧；去掉转义后的 `payload` 不含校验和。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SonyFrame {
    pub kind: u8,
    pub seq: u8,
    pub payload: Vec<u8>,
}

/// 从字节流里取一帧完整 Sony 帧；校验和不符的帧直接丢弃。
pub fn sony_take_frame(buffer: &mut Vec<u8>) -> Option<SonyFrame> {
    loop {
        let start = buffer.iter().position(|&byte| byte == SONY_START)?;
        let relative_end = buffer[start + 1..]
            .iter()
            .position(|&byte| byte == SONY_END)?;
        let end = start + 1 + relative_end;
        let raw = buffer[start + 1..end].to_vec();
        buffer.drain(..=end);

        let mut body = Vec::with_capacity(raw.len());
        let mut iter = raw.into_iter();
        while let Some(byte) = iter.next() {
            if byte == SONY_ESCAPE {
                body.push(iter.next().unwrap_or(0) | !SONY_ESCAPE_MASK);
            } else {
                body.push(byte);
            }
        }
        if body.len() < 7 {
            continue;
        }
        let (content, checksum) = body.split_at(body.len() - 1);
        if content
            .iter()
            .fold(0u8, |sum, byte| sum.wrapping_add(*byte))
            != checksum[0]
        {
            continue;
        }
        let len = usize::try_from(u32::from_be_bytes([
            content[2], content[3], content[4], content[5],
        ]))
        .ok()?;
        if content.len() != 6 + len {
            continue;
        }
        return Some(SonyFrame {
            kind: content[0],
            seq: content[1],
            payload: content[6..].to_vec(),
        });
    }
}

/// Sony 要查询的电池种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SonyBatteryKind {
    Single,
    Dual,
    Case,
}

/// 构造 Sony 电量查询命令。
pub fn sony_battery_request(v2: bool, kind: SonyBatteryKind, seq: u8) -> Vec<u8> {
    let code = if v2 { 0x22 } else { 0x10 };
    let type_byte = match (v2, kind) {
        (_, SonyBatteryKind::Single) => 0x00,
        (false, SonyBatteryKind::Dual) => 0x01,
        (false, SonyBatteryKind::Case) => 0x02,
        (true, SonyBatteryKind::Dual) => 0x09,
        (true, SonyBatteryKind::Case) => 0x0A,
    };
    sony_encode(0x0C, seq, &[code, type_byte])
}

/// Sony 电量应答 → (单块/双耳/充电盒, 读数)。
pub fn parse_sony_battery(v2: bool, payload: &[u8]) -> Option<TwsReading> {
    if payload.len() < 4 || !matches!((v2, payload[0]), (false, 0x11 | 0x13) | (true, 0x23 | 0x25))
    {
        return None;
    }
    let cell =
        |level: u8, charging: u8| (level <= 100 && charging <= 1).then_some((level, charging == 1));
    let kind = payload[1];
    match (v2, kind) {
        (false, 0x00) | (true, 0x00) => {
            let (level, charging) = cell(payload[2], payload[3])?;
            Some(TwsReading {
                left: Some(level),
                left_charging: charging,
                single_battery: true,
                ..Default::default()
            })
        }
        (false, 0x01) | (true, 0x09 | 0x01) => {
            let (left, left_charging) = cell(payload[2], payload[3])?;
            let (right, right_charging) = cell(payload.get(4).copied()?, payload.get(5).copied()?)?;
            Some(TwsReading {
                left: Some(left),
                right: Some(right),
                left_charging,
                right_charging,
                ..Default::default()
            })
        }
        (false, 0x02) | (true, 0x0A) => {
            let (level, charging) = cell(payload[2], payload[3])?;
            Some(TwsReading {
                case: Some(level),
                case_charging: charging,
                ..Default::default()
            })
        }
        _ => None,
    }
}

/// Soundcore 只读查询；校验和为前一字节的 8 位累加和。
pub fn soundcore_request(cmd: [u8; 2]) -> [u8; 10] {
    let mut frame = [0x08, 0xEE, 0, 0, 0, cmd[0], cmd[1], 0x0A, 0, 0];
    frame[9] = frame[..9]
        .iter()
        .fold(0u8, |sum, byte| sum.wrapping_add(*byte));
    frame
}

/// Soundcore 电量档 → 百分比；缺省 5 档，部分型号需序列号修正。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundcoreScale {
    pub max: u8,
    pub offset: u8,
}

pub const SOUNDCORE_FIFTHS: SoundcoreScale = SoundcoreScale { max: 5, offset: 0 };
pub const SOUNDCORE_TENTHS: SoundcoreScale = SoundcoreScale { max: 10, offset: 1 };
pub const SOUNDCORE_TENTHS_NO_OFFSET: SoundcoreScale = SoundcoreScale { max: 10, offset: 0 };
pub const SOUNDCORE_HUNDREDTHS: SoundcoreScale = SoundcoreScale {
    max: 100,
    offset: 0,
};

/// 从序列号应答正文里取四位数型号码。
///
/// 上游用「固件版本后一段 16 字符的序列号」识别型号；这里先按同样的字符规则找。
pub fn soundcore_model_code(body: &[u8]) -> Option<String> {
    let is_serial = |at: usize| {
        let code = body.get(at..at + 16)?;
        let valid = code[0] == b'3'
            && code[1..4].iter().all(u8::is_ascii_digit)
            && code[4..]
                .iter()
                .all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase());
        valid.then(|| String::from_utf8_lossy(&code[..4]).into_owned())
    };
    let is_firmware = |at: usize| {
        body.get(at..at + 5).is_some_and(|value| {
            value[2] == b'.'
                && [0, 1, 3, 4]
                    .iter()
                    .all(|&index| value[index].is_ascii_digit())
        })
    };
    (0..body.len())
        .find_map(|at| {
            if is_firmware(at) {
                is_serial(at + if is_firmware(at + 5) { 10 } else { 5 })
            } else {
                None
            }
        })
        .or_else(|| {
            (0..body.len())
                .filter(|&at| at == 0 || !(body[at - 1].is_ascii_digit() || body[at - 1] == b'.'))
                .find_map(is_serial)
        })
}

/// 型号码决定原始电量字节的量程。
pub fn soundcore_scale_for(code: &str) -> SoundcoreScale {
    match code {
        "3005" | "3062" | "3388" | "3876" | "3957" => SOUNDCORE_TENTHS,
        "3959" => SOUNDCORE_TENTHS_NO_OFFSET,
        "3954" => SOUNDCORE_HUNDREDTHS,
        _ => SOUNDCORE_FIFTHS,
    }
}

/// 型号码第二位为 9，或上游列出的几个型号，表示左右耳而非单块电池。
#[cfg(test)]
pub fn soundcore_is_earbuds(code: &str) -> bool {
    code.as_bytes().get(1) == Some(&b'9') || matches!(code, "3031" | "3330" | "3388" | "3876")
}

fn soundcore_percent(raw: u8, scale: SoundcoreScale) -> Option<u8> {
    if raw == 0xFF {
        return None;
    }
    Some(
        (u16::from(raw) + u16::from(scale.offset))
            .saturating_mul(100)
            .checked_div(u16::from(scale.max))?
            .min(100) as u8,
    )
}

/// 从字节流里找指定命令的 Soundcore 应答正文，并校验 8 位累加和。
pub fn soundcore_packet(stream: &[u8], cmd: [u8; 2]) -> Option<Vec<u8>> {
    for at in 0..stream.len() {
        let frame = &stream[at..];
        if frame.get(..5)? != [0x09, 0xFF, 0, 0, 0x01] || frame.get(5..7)? != cmd {
            continue;
        }
        let len = usize::from(u16::from_le_bytes([*frame.get(7)?, *frame.get(8)?]));
        let frame = frame.get(..len)?;
        if len < 10
            || frame[..len - 1]
                .iter()
                .fold(0u8, |sum, byte| sum.wrapping_add(*byte))
                != frame[len - 1]
        {
            continue;
        }
        return Some(frame[9..len - 1].to_vec());
    }
    None
}

/// Soundcore 应答 → 电量与充电状态；双耳返回值会同时填写左右耳。
pub fn parse_soundcore_level(
    body: &[u8],
    scale: SoundcoreScale,
    charging_body: Option<&[u8]>,
) -> Option<TwsReading> {
    let mut reading = match body {
        [level] => TwsReading {
            left: Some(soundcore_percent(*level, scale)?),
            single_battery: true,
            ..Default::default()
        },
        [left, right, ..] => {
            let left = soundcore_percent(*left, scale);
            let right = soundcore_percent(*right, scale);
            if left.is_none() && right.is_none() {
                return None;
            }
            TwsReading {
                left,
                right,
                ..Default::default()
            }
        }
        _ => return None,
    };
    if let Some(flags) = charging_body
        && let Some(first) = flags.first()
    {
        if reading.right.is_some() {
            reading.left_charging = *first == 1;
            reading.right_charging = flags.get(1).is_some_and(|value| *value == 1);
        } else {
            reading.left_charging = *first == 1;
        }
    }
    Some(reading)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::crc16_modbus;

    #[test]
    fn sony_battery_requests_use_generation_and_cell_type() {
        let v1_single = sony_battery_request(false, SonyBatteryKind::Single, 0);
        let mut decoded = v1_single;
        let frame = sony_take_frame(&mut decoded).expect("valid Sony request");
        assert_eq!(frame.kind, 0x0C);
        assert_eq!(frame.seq, 0);
        assert_eq!(frame.payload, vec![0x10, 0x00]);

        let v2_dual = sony_battery_request(true, SonyBatteryKind::Dual, 1);
        let mut decoded = v2_dual;
        let frame = sony_take_frame(&mut decoded).expect("valid Sony request");
        assert_eq!(frame.payload, vec![0x22, 0x09]);
    }

    #[test]
    fn soundcore_packet_extracts_body_and_checks_sum() {
        let request = soundcore_request([0x01, 0x03]);
        let mut reply = vec![0x09, 0xFF, 0, 0, 0x01, 0x01, 0x03, 11, 0];
        reply.extend_from_slice(&[4]);
        reply.push(reply.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
        let mut stream = vec![0x00, 0x7F];
        stream.extend_from_slice(&reply);
        assert_eq!(soundcore_packet(&stream, [0x01, 0x03]), Some(vec![4]));
        assert_eq!(soundcore_packet(&request, [0x01, 0x03]), None);
        assert_eq!(
            soundcore_packet(&stream[..stream.len() - 1], [0x01, 0x03]),
            None
        );
    }

    #[test]
    fn vendor_service_guids_match_upstream_identifiers() {
        assert_eq!(
            NOTHING_SERVICE_GUID.to_u128(),
            0xAEAC4A03_DFF5_498F_843A_34487CF133EB
        );
        assert_eq!(
            SONY_SERVICE_GUID.to_u128(),
            0x96CC203E_5068_46AD_B32D_E316F5E069BA
        );
        assert_eq!(
            SONY_V2_SERVICE_GUID.to_u128(),
            0x956C7B26_D49A_4BA8_B03F_B17D393CB6E2
        );
    }

    #[test]
    fn nothing_request_and_response_match_upstream_vector() {
        let request = nothing_request(1);
        assert_eq!(
            request,
            vec![0x55, 0x60, 0x01, 0x07, 0xC0, 0, 0, 1, 0xAC, 0xDF]
        );
        let mut response = vec![
            0x55,
            0x60,
            0x01,
            0x07,
            0x40,
            0x07,
            0,
            1,
            3,
            0x02,
            90,
            0x03,
            85,
            0x04,
            0x80 | 60,
        ];
        let crc = crc16_modbus(&response);
        response.extend_from_slice(&crc.to_le_bytes());
        let reading = parse_nothing(&response).expect("upstream Nothing battery reply");
        let mut corrupt = response.clone();
        corrupt[9] ^= 0xFF;
        assert_eq!(parse_nothing(&corrupt), None);
        assert_eq!(reading.left, Some(90));
        assert_eq!(reading.right, Some(85));
        assert_eq!(reading.case, Some(60));
        assert!(reading.case_charging);
    }

    #[test]
    fn sony_frames_round_trip_escaped_bytes_and_checksum() {
        let payload = [0x11, 0x01, 80, 0, 0x3E, 0x3C, 0x3D];
        let frame = sony_encode(0x0C, 1, &payload);
        let mut stream = vec![0xFF, 0x01];
        stream.extend_from_slice(&frame);
        let decoded = sony_take_frame(&mut stream).expect("valid Sony frame");
        assert_eq!(decoded.kind, 0x0C);
        assert_eq!(decoded.seq, 1);
        assert_eq!(decoded.payload, payload);
        assert!(stream.is_empty());
    }

    #[test]
    fn sony_battery_replies_decode_single_dual_and_case() {
        let single = parse_sony_battery(false, &[0x11, 0x00, 80, 1]).expect("single battery");
        assert_eq!(single.aggregate(), Some(80));
        assert!(single.single_battery);
        assert!(single.left_charging);

        let dual = parse_sony_battery(true, &[0x23, 0x09, 70, 0, 65, 1]).expect("dual battery");
        assert_eq!(dual.left, Some(70));
        assert_eq!(dual.right, Some(65));
        assert!(dual.right_charging);

        let case = parse_sony_battery(false, &[0x13, 0x02, 100, 0]).expect("case battery");
        assert_eq!(case.case, Some(100));
        assert!(parse_sony_battery(false, &[0x11, 0x00, 101, 0]).is_none());
    }

    #[test]
    fn soundcore_model_code_selects_scale_and_earbud_mode() {
        let body = b"12.343957000000000000";
        assert_eq!(soundcore_model_code(body), Some("3957".to_string()));
        assert_eq!(soundcore_scale_for("3957"), SOUNDCORE_TENTHS);
        assert_eq!(soundcore_scale_for("3959"), SOUNDCORE_TENTHS_NO_OFFSET);
        assert_eq!(soundcore_scale_for("3954"), SOUNDCORE_HUNDREDTHS);
        assert_eq!(soundcore_scale_for("0000"), SOUNDCORE_FIFTHS);
        assert!(soundcore_is_earbuds("3957"));
        assert!(!soundcore_is_earbuds("3005"));
        assert_eq!(soundcore_model_code(b"no serial here"), None);
    }

    #[test]
    fn soundcore_request_and_scales_match_upstream_vector() {
        assert_eq!(
            soundcore_request([0x01, 0x03]),
            [0x08, 0xEE, 0, 0, 0, 0x01, 0x03, 0x0A, 0, 0x04]
        );
        assert_eq!(
            parse_soundcore_level(&[4], SOUNDCORE_FIFTHS, None)
                .and_then(|reading| reading.aggregate()),
            Some(80)
        );
        assert_eq!(
            parse_soundcore_level(&[9], SOUNDCORE_TENTHS, None)
                .and_then(|reading| reading.aggregate()),
            Some(100)
        );
        assert!(parse_soundcore_level(&[0xFF], SOUNDCORE_FIFTHS, None).is_none());
        let buds = parse_soundcore_level(&[3, 0xFF], SOUNDCORE_FIFTHS, Some(&[1, 0]))
            .expect("buds with one absent ear");
        assert_eq!(buds.left, Some(60));
        assert_eq!(buds.right, None);
        assert!(buds.left_charging);
    }
}
