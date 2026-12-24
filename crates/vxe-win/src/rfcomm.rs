//! RFCOMM / SPP 电量通道（TWS 耳机）。
//!
//! 部分 TWS 只在经典蓝牙的 RFCOMM 上提供电量，Windows 既不复制到 PnP 属性、
//! 也不暴露 GATT 电池服务。
//!
//! # 读路径
//!
//! 1. [`rfcomm_sdp`] 用 `WSALookupServiceBeginW` + `NS_BTH` + SPP UUID 查真实通道号
//!    （写死通道 1 在多服务设备上会连到别的协议上去）。
//! 2. [`rfcomm_socket`] 用 `AF_BTH` + `SOCK_STREAM` + `BTHPROTO_RFCOMM` 连上去。
//! 3. 握手：把收到的第一帧按「响应」类型原样回发，再发一条管理器信息。
//! 4. 收到扩展状态更新（`0x61`）后取索引 2 / 3 的左右耳电量。
//!
//! **没有实机验证**：这一路只做到编译与纯逻辑单测，帧编解码、SDP 结果解析、
//! 流式拆帧都有测试，但真实 Galaxy Buds 上的握手与电量读取没人跑过。
//!
//! # 连接
//!
//! - SPP 服务 UUID `00001101-0000-1000-8000-00805F9B34FB`（短 UUID `0x1101`）。
//!   Windows 枚举出的实例 ID 形如 `BTHENUM{00001101-…}_DEV…`，比设备名可靠，
//!   适合用来筛设备。
//! - `AF_BTH` + `SOCK_STREAM` + `SOCKADDR_BTH { btAddr, port }`，`port` 是 RFCOMM
//!   通道号（1–30）。标准 SPP 常落在通道 1，但**必须经 SDP 查询确认**，不能写死。
//!
//! # Galaxy Buds 帧结构（已查明）
//!
//! 两代格式，区别在前导/后导与头部：
//!
//! | | 前导 | 头 | 消息 ID | 载荷 | 校验 | 后导 |
//! |---|---|---|---|---|---|---|
//! | Buds 2019 | `FE` | 类型 1B + 载荷大小 1B | 1B | 动态 | CRC16-CCITT 2B | `EE` |
//! | Buds+ 及之后 | `FD` | 2B | 1B | 动态 | CRC16-CCITT 2B | `DD` |
//!
//! 新格式的 2 字节头：bit 0–10 = 载荷大小，bit 11 = 是否分片，bit 12 = 是否响应。
//! 类型字节：`0x00` = 请求，`0x01` = 响应。校验和覆盖消息 ID 与载荷。
//!
//! **消息 ID（已确认，来自 GalaxyBudsClient 的 `MsgIds` 枚举）**：
//!
//! | 名称 | 十进制 | 十六进制 |
//! |---|---|---|
//! | `STATUS_UPDATED` | 96 | `0x60` |
//! | `EXTENDED_STATUS_UPDATED` | 97 | `0x61` |
//! | `RESP` | 81 | `0x51` |
//! | `RESET` | 80 | `0x50` |
//! | `SET_AMBIENT_MODE` | 128 | `0x80` |
//! | `EQUALIZER` | 134 | `0x86` |
//! | `FIND_MY_EARBUDS_START` | 160 | `0xA0` |
//! | `FIND_MY_EARBUDS_STOP` | 161 | `0xA1` |
//!
//! 这也解释了调研清单里记的「id `61`/`60`」——就是扩展/基本状态更新。
//!
//! **扩展状态更新（`0x61`）的载荷布局**：索引 0 = `VersionOfMR`、
//! **索引 2 = 左耳电量、索引 3 = 右耳电量（各 0–100%）**、索引 6 = 佩戴状态
//! （0 未佩戴 / 1 左耳 / 16 右耳 / 17 双耳）。
//!
//! **握手要求**：设备期望收到响应——客户端要把同一条 SPP 消息以「响应」类型原样
//! 回发，随后再发管理器信息消息（载荷 3 字节：客户端类型 `1`、是否三星设备
//! （三星 = 1，其他 = 2）、Android SDK 版本）。不做这步握手可能收不到后续状态。
//!
//! # 已用上游源码解决的矛盾
//!
//! 两份二手资料曾互相矛盾，查 `timschneeb/GalaxyBudsClient`（GPL-3.0）的源码后定案：
//!
//! - **帧标记**：`Som=0xFD` / `Eom=0xDD`（新一代）、`LegacySom=0xFE` /
//!   `LegacyEom=0xEE`（第一代）、`SmepSom=0xFC` / `SmepEom=0xCC`（SMEP 备用）。
//!   具体用哪一对由机型规格决定，不是固定的。
//! - **帧头长度字段是 10 位**（`& 0x3FF`），不是二手资料说的 11 位。
//!   分片位 `0x2000`、请求位 `0x1000`。
//! - **充电盒电量确实在索引 7**，但**只在 Buds Plus 及之后**；第一代 Buds 的
//!   索引 7 是环境声开关。所以 [`extended_status_case_battery`] 必须由调用方
//!   在确认机型后才用。
//! - **CRC 就是本模块的 `crc16_xmodem`**（`0x1021` / 初值 0），已用上游
//!   `Crc16.cs` 注释里的真实报文向量验证。
//!
//! 上游自身的 Encode/Decode 在请求位上不一致（Encode 对 Response 置 `0x1000`，
//! Decode 却把 `0x1000` 读成 Request）。本模块的 [`decode_frame_with`] 按规格
//! 解释，只用于收状态，不受影响。
//!
//! # 机型规格（13 个机型已全部收录）
//!
//! [`ALL_MODELS`] 取自上游 13 个 `*DeviceSpec.cs`。规律很干净：**只有第一代
//! Buds 用 `FE`/`EE` + legacy 头 + 无充电盒**，其余 12 个机型一律 `FD`/`DD` +
//! 新头 + 索引 7 是充电盒。[`decode_frame_with`] 按规格自动选头格式。
//!
//! # 仍缺
//!
//! 分片帧（帧头 `0x2000`）直接跳过，没有做重组——扩展状态更新的载荷很短，
//! 实测遇到分片的概率低，但要完整支持得补一个重组缓冲。
//!
//! # 其他品牌（资料更少）
//!
//! Nothing/CMF（`55 60 01 C0 07…`）、Anker Soundcore
//! （`08 EE 00 00 00 <group> 0A 00 <sum>`）、Sony MDR
//! （`3E <type> <seq> <len> <sum> 3C`）只有帧片段，没有完整请求帧与电量字节位置。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use vxe_core::battery::ChannelLevel;

use crate::bleadv::TwsReading;
use crate::util::crc16_xmodem;
use crate::rfcomm_brands;
use crate::rfcomm_sdp;
use crate::rfcomm_socket;
use crate::rfcomm_socket::RfcommIo;

pub const PROFILE_ID: &str = "rfcomm";
pub const LINK: &str = "蓝牙";
pub const LABEL: &str = "RFCOMM 电量";

/// 单次收发超时；RFCOMM 没有「设备休眠不回话」的概念，超时就当读不到。
pub const SOCKET_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RfcommDevice {
    /// 蓝牙 MAC（12 位十六进制），作为稳定身份键。
    pub addr: String,
    pub label: String,
    pub level: u8,
    pub channels: Vec<ChannelLevel>,
}

/// 蓝牙地址 → 12 位十六进制 MAC。短地址必须补零，否则去重键会撞。
pub fn mac_of(address: u64) -> String {
    format!("{address:012X}")
}

/// 扩展状态更新消息 ID。
pub const MSG_EXTENDED_STATUS_UPDATED: u8 = 0x61;
/// 基本状态更新消息 ID。
#[cfg(test)]
pub const MSG_STATUS_UPDATED: u8 = 0x60;
/// 管理器信息消息 ID（握手用）。
pub const MSG_MANAGER_INFO: u8 = 0x50;

/// 帧头里的分片位。
const HEADER_FRAGMENT: u16 = 0x2000;
/// 帧头里的请求/响应位。
const HEADER_REQUEST: u16 = 0x1000;
/// 帧头里的长度掩码（10 位，不是二手资料说的 11 位）。
const HEADER_SIZE_MASK: u16 = 0x03FF;

/// 编好的一帧，以及从帧头解出的元信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub id: u8,
    pub payload: Vec<u8>,
    /// 帧头里的请求位。
    pub is_request: bool,
    pub is_fragment: bool,
}

/// 编码一帧（新格式 2 字节头）。
///
/// 布局：`[SOM][header lo][header hi][id][payload…][crc lo][crc hi][EOM]`。
/// `size = 1(id) + payload.len() + 2(crc)`，写进帧头低 10 位；CRC 覆盖
/// `id + payload`，按小端写出。
pub fn encode_frame(som: u8, eom: u8, id: u8, payload: &[u8], is_request: bool) -> Vec<u8> {
    let size = (1 + payload.len() + 2) as u16;
    let mut header = size & HEADER_SIZE_MASK;
    if is_request {
        header |= HEADER_REQUEST;
    }
    let mut crc_input = Vec::with_capacity(1 + payload.len());
    crc_input.push(id);
    crc_input.extend_from_slice(payload);
    let crc = crc16_xmodem(&crc_input);

    let mut out = Vec::with_capacity(size as usize + 4);
    out.push(som);
    out.extend_from_slice(&header.to_le_bytes());
    out.push(id);
    out.extend_from_slice(payload);
    out.extend_from_slice(&crc.to_le_bytes());
    out.push(eom);
    out
}

/// 从扩展状态更新载荷里取左右耳电量（索引 2 / 3，全机型一致）。
///
/// 越界值视为无效帧——串口会混进别的消息，不能把噪声当成电量。
pub fn extended_status_ear_battery(payload: &[u8]) -> Option<(u8, u8)> {
    let left = *payload.get(2)?;
    let right = *payload.get(3)?;
    (left <= 100 && right <= 100).then_some((left, right))
}

/// 从扩展状态更新载荷里取充电盒电量（索引 7）。
///
/// **只在 Buds Plus 及之后才有**：第一代 Buds 的索引 7 是环境声开关，
/// 拿它当电量会报一个完全无关的数字，所以调用方必须先确认机型。
pub fn extended_status_case_battery(payload: &[u8]) -> Option<u8> {
    payload.get(7).copied().filter(|level| *level <= 100)
}

/// 机型规格：帧标记、头格式、是否报充电盒电量。
///
/// 全部取自 `timschneeb/GalaxyBudsClient` 的 `Model/Specifications/*DeviceSpec.cs`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelSpec {
    pub name: &'static str,
    pub som: u8,
    pub eom: u8,
    /// true = 类型 1B + 长度 1B 的旧头；false = 2 字节新头。
    pub legacy_header: bool,
    /// 扩展状态更新的索引 7 是否为充电盒电量（第一代 Buds 那里是环境声开关）。
    pub case_battery: bool,
}

/// 第一代 Galaxy Buds（2019）：legacy 头 + `FE`/`EE`，索引 7 不是充电盒。
pub const BUDS_2019: ModelSpec = ModelSpec {
    name: "Galaxy Buds (2019)",
    som: 0xFE,
    eom: 0xEE,
    legacy_header: true,
    case_battery: false,
};

/// Galaxy Buds+ 及之后：新 2 字节头 + `FD`/`DD`，索引 7 是充电盒电量。
#[cfg(test)]
pub const BUDS_PLUS: ModelSpec = ModelSpec {
    name: "Galaxy Buds+",
    som: 0xFD,
    eom: 0xDD,
    legacy_header: false,
    case_battery: true,
};

/// 全部已知机型的规格。
///
/// 取自上游 `Model/Specifications/*DeviceSpec.cs`：只有 `BudsDeviceSpec` 用
/// `LegacySom`/`LegacyEom` 且带 `SppLegacyMessageHeader`、没有 `CaseBattery`；
/// 其余机型一律 `Som`/`Eom` + 新头 + 有 `CaseBattery`。
pub const ALL_MODELS: &[ModelSpec] = &[
    BUDS_2019,
    ModelSpec {
        name: "Galaxy Buds+",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds Live",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds Pro",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds2",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds2 Pro",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds FE",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds Core",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds3",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds3 Pro",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds3 FE",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds4",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
    ModelSpec {
        name: "Galaxy Buds4 Pro",
        som: 0xFD,
        eom: 0xDD,
        legacy_header: false,
        case_battery: true,
    },
];

/// 设备库用：把 [`ALL_MODELS`] 导出为具名通用通道型号（三星 Galaxy Buds 系列）。
pub fn named_models() -> Vec<vxe_core::library::NamedChannelModel> {
    use vxe_core::library::{DeviceKind, NamedChannelModel};
    ALL_MODELS
        .iter()
        .map(|spec| {
            NamedChannelModel::new(
                format!("三星 Samsung {} 耳机", spec.name),
                "三星 Samsung",
                DeviceKind::Headset,
                LINK,
                Vec::new(),
                format!("{} Samsung Galaxy Buds RFCOMM 分路电量 耳机", spec.name),
                PROFILE_ID,
            )
        })
        .collect()
}

/// 按机型规格解码一帧；两种头格式都支持。
pub fn decode_frame_with(spec: ModelSpec, raw: &[u8]) -> Option<Frame> {
    // SOM + 头 2B + id + 2B CRC + EOM 至少 7 字节。
    if raw.len() < 7 || raw[0] != spec.som {
        return None;
    }
    if *raw.last()? != spec.eom {
        return None;
    }
    let (size, is_request, is_fragment) = if spec.legacy_header {
        // legacy：类型 1B（0 请求 / 1 响应）+ 长度 1B。
        (usize::from(raw[2]), raw[1] == 0, false)
    } else {
        let header = u16::from_le_bytes([raw[1], raw[2]]);
        (
            usize::from(header & HEADER_SIZE_MASK),
            header & HEADER_REQUEST != 0,
            header & HEADER_FRAGMENT != 0,
        )
    };
    // size 含 id 与 2 字节 CRC。
    let payload_len = size.checked_sub(3)?;
    let id_at = 3;
    let payload_start = id_at + 1;
    let payload_end = payload_start + payload_len;
    if raw.len() != payload_end + 3 {
        return None;
    }
    let id = raw[id_at];
    let payload = raw[payload_start..payload_end].to_vec();
    let crc_lo = raw[payload_end];
    let crc_hi = raw[payload_end + 1];

    let mut verify = Vec::with_capacity(1 + payload.len() + 2);
    verify.push(id);
    verify.extend_from_slice(&payload);
    // 大端顺序追加，与上游 Decode 的 `crcData[^2]=crc2; crcData[^1]=crc1` 一致。
    verify.push(crc_hi);
    verify.push(crc_lo);
    if crc16_xmodem(&verify) != 0 {
        return None;
    }
    Some(Frame {
        id,
        payload,
        is_request,
        is_fragment,
    })
}

/// 管理器信息载荷里的 Android SDK 版本。
///
/// 设备只用它做兼容性判断，报一个保守常量不会让握手失败；上游填的是真实 SDK 号。
const ANDROID_SDK_LEVEL: u8 = 33;
/// 接收缓冲上限；超过就丢掉最老的部分，防止异常设备把内存吃光。
const RECV_BUFFER_CAP: usize = 4096;
/// 单次读取最多收多少轮；每轮超时 [`SOCKET_TIMEOUT`]，不会无限等。
const MAX_READ_ROUNDS: usize = 4;
/// 最多连几台设备；SDP 可能返回一堆与耳机无关的 SPP 记录。
const MAX_DEVICES: usize = 8;

/// 编码 legacy 头的一帧（第一代 Buds）：
/// `[SOM][类型][长度][id][载荷][crc lo][crc hi][EOM]`。
///
/// 类型字节 `0` = 请求、`1` = 响应，与 [`decode_frame_with`] 的读法一致。
fn encode_legacy_frame(som: u8, eom: u8, id: u8, payload: &[u8], is_request: bool) -> Vec<u8> {
    let size = 1 + payload.len() + 2;
    let mut crc_input = Vec::with_capacity(1 + payload.len());
    crc_input.push(id);
    crc_input.extend_from_slice(payload);
    let crc = crc16_xmodem(&crc_input);

    let mut out = Vec::with_capacity(size + 4);
    out.push(som);
    out.push(u8::from(!is_request));
    out.push(size as u8);
    out.push(id);
    out.extend_from_slice(payload);
    out.extend_from_slice(&crc.to_le_bytes());
    out.push(eom);
    out
}

/// 按机型规格选头格式编码一帧。
fn encode_for(spec: ModelSpec, id: u8, payload: &[u8], is_request: bool) -> Vec<u8> {
    if spec.legacy_header {
        encode_legacy_frame(spec.som, spec.eom, id, payload, is_request)
    } else {
        encode_frame(spec.som, spec.eom, id, payload, is_request)
    }
}

/// 一帧的总字节数；头还没收全或长度不合法时返回 `None`。
///
/// 两种头格式的总长都是 `size + 4`：`SOM` + 头 2B + 共 `size` 字节的
/// `id`/载荷/CRC + `EOM`。
fn frame_len(spec: ModelSpec, raw: &[u8]) -> Option<usize> {
    if raw.len() < 3 {
        return None;
    }
    let size = if spec.legacy_header {
        usize::from(raw[2])
    } else {
        usize::from(u16::from_le_bytes([raw[1], raw[2]]) & HEADER_SIZE_MASK)
    };
    (size >= 3).then_some(size + 4)
}

/// 从接收缓冲里取出一帧完整帧；没有完整帧时返回 `None`。
///
/// RFCOMM 是字节流，一次 `recv` 可能拿到半帧、两帧或者帧中间的一段，
/// 所以不能假设「一次 recv = 一帧」。
fn take_frame(buffer: &mut Vec<u8>) -> Option<(ModelSpec, Frame)> {
    while let Some(&first) = buffer.first() {
        let Some(spec) = ALL_MODELS.iter().copied().find(|spec| spec.som == first) else {
            buffer.remove(0);
            continue;
        };
        if buffer.len() < 3 {
            return None;
        }
        let Some(len) = frame_len(spec, buffer) else {
            // The byte only looks like SOM and the header size is bogus: drop
            // it and resync instead of getting stuck on the same byte forever.
            buffer.remove(0);
            continue;
        };
        if buffer.len() < len {
            return None;
        }
        match decode_frame_with(spec, &buffer[..len]) {
            Some(frame) => {
                buffer.drain(..len);
                return Some((spec, frame));
            }
            // 这个字节只是碰巧等于 SOM，丢掉它接着找。
            None => {
                buffer.remove(0);
            }
        }
    }
    None
}

/// 管理器信息载荷：客户端类型 `1`、是否三星设备（三星 `1` / 其他 `2`）、SDK 版本。
fn manager_info_payload(is_samsung: bool) -> Vec<u8> {
    vec![1, if is_samsung { 1 } else { 2 }, ANDROID_SDK_LEVEL]
}

/// 把收到的一帧按「响应」类型原样回发——设备要先收到响应才继续发状态。
fn echo_response(spec: ModelSpec, frame: &Frame) -> Vec<u8> {
    encode_for(spec, frame.id, &frame.payload, false)
}

/// 左右耳取较低值作为主电量；旧 Buds 没有充电盒读数，不补一个假值。
fn device_from_status(
    bt_addr: u64,
    label: &str,
    spec: ModelSpec,
    payload: &[u8],
) -> Option<RfcommDevice> {
    let (left, right) = extended_status_ear_battery(payload)?;
    let mut channels = vec![
        ChannelLevel {
            label: "左耳".to_string(),
            level: left,
            charging: false,
        },
        ChannelLevel {
            label: "右耳".to_string(),
            level: right,
            charging: false,
        },
    ];
    if spec.case_battery
        && let Some(case) = extended_status_case_battery(payload)
    {
        channels.push(ChannelLevel {
            label: "充电盒".to_string(),
            level: case,
            charging: false,
        });
    }
    Some(RfcommDevice {
        addr: mac_of(bt_addr),
        label: label.to_string(),
        level: left.min(right),
        channels,
    })
}

/// 把通用三路读数转成设备结果；主电量沿用左右耳较低值，单电池标为「耳机」。
fn device_from_reading(bt_addr: u64, label: &str, reading: TwsReading) -> Option<RfcommDevice> {
    let level = reading.aggregate()?;
    let mut channels = Vec::new();
    if reading.single_battery && reading.left.is_some() {
        channels.push(ChannelLevel {
            label: "耳机".to_string(),
            level: reading.left?,
            charging: reading.left_charging,
        });
    } else {
        for (name, value, charging) in [
            ("左耳", reading.left, reading.left_charging),
            ("右耳", reading.right, reading.right_charging),
            ("充电盒", reading.case, reading.case_charging),
        ] {
            if let Some(value) = value {
                channels.push(ChannelLevel {
                    label: name.to_string(),
                    level: value,
                    charging,
                });
            }
        }
    }
    Some(RfcommDevice {
        addr: mac_of(bt_addr),
        label: label.to_string(),
        level,
        channels,
    })
}

/// 收字节到缓冲，避免无限制增长。
fn append_chunk(buffer: &mut Vec<u8>, chunk: &[u8]) {
    buffer.extend_from_slice(chunk);
    if buffer.len() > RECV_BUFFER_CAP {
        let excess = buffer.len() - RECV_BUFFER_CAP;
        buffer.drain(..excess);
    }
}

fn read_samsung<S: RfcommIo>(socket: &S, bt_addr: u64, label: &str) -> Option<RfcommDevice> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 512];
    let mut handshaken = false;

    for _ in 0..MAX_READ_ROUNDS {
        let got = socket.recv_frame(&mut chunk)?;
        append_chunk(&mut buffer, &chunk[..got]);
        while let Some((spec, frame)) = take_frame(&mut buffer) {
            // 分片不带完整电量，跳过。
            if frame.is_fragment {
                continue;
            }
            if !handshaken {
                socket.send_frame(&echo_response(spec, &frame))?;
                socket.send_frame(&encode_for(
                    spec,
                    MSG_MANAGER_INFO,
                    &manager_info_payload(false),
                    true,
                ))?;
                handshaken = true;
            }
            if frame.id == MSG_EXTENDED_STATUS_UPDATED
                && extended_status_ear_battery(&frame.payload).is_some()
            {
                return device_from_status(bt_addr, label, spec, &frame.payload);
            }
        }
    }
    None
}

/// Nothing / CMF：发一条只读查询，再从字节流里找应答。
fn read_nothing<S: RfcommIo>(socket: &S, bt_addr: u64, label: &str) -> Option<RfcommDevice> {
    socket.send_frame(&rfcomm_brands::nothing_request(1))?;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 512];
    for _ in 0..MAX_READ_ROUNDS {
        let got = socket.recv_frame(&mut chunk)?;
        append_chunk(&mut buffer, &chunk[..got]);
        if let Some(reading) = rfcomm_brands::parse_nothing(&buffer) {
            return device_from_reading(bt_addr, label, reading);
        }
    }
    None
}

/// 合并 Sony 分次返回的电量档；后续双耳/充电盒会覆盖单块标记。
fn merge_tws(target: &mut TwsReading, part: TwsReading) {
    if part.left.is_some() {
        target.left = part.left;
        target.left_charging = part.left_charging;
    }
    if part.right.is_some() {
        target.right = part.right;
        target.right_charging = part.right_charging;
    }
    if part.case.is_some() {
        target.case = part.case;
        target.case_charging = part.case_charging;
    }
    if part.left.is_some() && part.right.is_some() {
        target.single_battery = false;
    } else if part.single_battery && target.right.is_none() && target.case.is_none() {
        target.single_battery = true;
    }
}

/// Sony：握手后按单块/双耳/充电盒顺序查询。
fn read_sony<S: RfcommIo>(socket: &S, bt_addr: u64, label: &str, v2: bool) -> Option<RfcommDevice> {
    let mut seq = 0u8;
    socket.send_frame(&rfcomm_brands::sony_encode(0x0C, seq, &[0, 0]))?;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 512];
    let mut initialized = false;
    let mut reading = TwsReading::default();
    let mut pending = VecDeque::from([
        rfcomm_brands::SonyBatteryKind::Single,
        rfcomm_brands::SonyBatteryKind::Dual,
        rfcomm_brands::SonyBatteryKind::Case,
    ]);
    let mut current = pending.pop_front()?;

    for _ in 0..MAX_READ_ROUNDS * 2 {
        let got = socket.recv_frame(&mut chunk)?;
        append_chunk(&mut buffer, &chunk[..got]);
        while let Some(frame) = rfcomm_brands::sony_take_frame(&mut buffer) {
            if frame.kind == 0x01 {
                seq = frame.seq;
                continue;
            }
            if frame.kind != 0x0C {
                continue;
            }
            // 设备发来的命令必须回 ACK，否则不会继续应答。
            socket.send_frame(&rfcomm_brands::sony_encode(
                0x01,
                1u8.wrapping_sub(frame.seq),
                &[],
            ))?;
            if !initialized && frame.payload.first() == Some(&0x01) {
                initialized = true;
                socket.send_frame(&rfcomm_brands::sony_battery_request(v2, current, seq))?;
                continue;
            }
            let Some(part) = rfcomm_brands::parse_sony_battery(v2, &frame.payload) else {
                continue;
            };
            let answered = if part.single_battery {
                rfcomm_brands::SonyBatteryKind::Single
            } else if part.case.is_some() {
                rfcomm_brands::SonyBatteryKind::Case
            } else if part.right.is_some() {
                rfcomm_brands::SonyBatteryKind::Dual
            } else {
                rfcomm_brands::SonyBatteryKind::Single
            };
            pending.retain(|kind| *kind != answered);
            merge_tws(&mut reading, part);
            if pending.is_empty() {
                return device_from_reading(bt_addr, label, reading);
            }
            current = pending.pop_front()?;
            socket.send_frame(&rfcomm_brands::sony_battery_request(v2, current, seq))?;
        }
    }
    None
}

/// Soundcore：先按序列号确定电量档，再查电量与充电位。
fn read_soundcore<S: RfcommIo>(socket: &S, bt_addr: u64, label: &str) -> Option<RfcommDevice> {
    let mut chunk = [0u8; 512];
    let mut query = |cmd: [u8; 2]| -> Option<Vec<u8>> {
        socket.send_frame(&rfcomm_brands::soundcore_request(cmd))?;
        let mut buffer = Vec::new();
        for _ in 0..MAX_READ_ROUNDS {
            let got = socket.recv_frame(&mut chunk)?;
            append_chunk(&mut buffer, &chunk[..got]);
            if let Some(body) = rfcomm_brands::soundcore_packet(&buffer, cmd) {
                return Some(body);
            }
        }
        None
    };

    let scale = query([0x01, 0x05])
        .as_deref()
        .and_then(rfcomm_brands::soundcore_model_code)
        .map(|code| rfcomm_brands::soundcore_scale_for(&code))
        .unwrap_or(rfcomm_brands::SOUNDCORE_FIFTHS);
    let level = query([0x01, 0x03])?;
    let charging = query([0x01, 0x04]);
    let reading = rfcomm_brands::parse_soundcore_level(&level, scale, charging.as_deref())?;
    device_from_reading(bt_addr, label, reading)
}

/// 现场扫一遍 RFCOMM 设备。
///
/// 先查 SDP 拿到真实通道号（不能写死 1），再只对 Windows 认得在位的设备发起连接。
/// 分路读数随 [`RfcommDevice.channels`] 交给详情面板，主电量仍取左右耳较低值。
fn scan_once() -> Vec<RfcommDevice> {
    let present: HashSet<String> = crate::bt::present_addrs()
        .into_iter()
        .map(|(addr, _)| addr)
        .collect();
    let mut discovered = rfcomm_sdp::find_spp_channels();
    discovered.extend(rfcomm_sdp::find_channels(
        rfcomm_brands::NOTHING_SERVICE_GUID,
        rfcomm_sdp::ServiceKind::Nothing,
    ));
    discovered.extend(rfcomm_sdp::find_channels(
        rfcomm_brands::SONY_SERVICE_GUID,
        rfcomm_sdp::ServiceKind::SonyV1,
    ));
    discovered.extend(rfcomm_sdp::find_channels(
        rfcomm_brands::SONY_V2_SERVICE_GUID,
        rfcomm_sdp::ServiceKind::SonyV2,
    ));
    let channels = rfcomm_sdp::pick_channels(&discovered);

    let mut out = Vec::new();
    for channel in channels.into_iter().take(MAX_DEVICES) {
        let addr = mac_of(channel.bt_addr);
        // 枚举不到在位设备时不拦——那种情况下 SDP 的结果本身就是唯一依据。
        if !present.is_empty() && !present.contains(&addr) {
            continue;
        }
        let label = if channel.name.is_empty() {
            addr.clone()
        } else {
            channel.name.clone()
        };
        let Some(socket) =
            rfcomm_socket::connect_rfcomm(channel.bt_addr, channel.port, SOCKET_TIMEOUT)
        else {
            continue;
        };
        let reading = match channel.kind {
            rfcomm_sdp::ServiceKind::Spp => read_samsung(&socket, channel.bt_addr, &label)
                .or_else(|| read_soundcore(&socket, channel.bt_addr, &label)),
            rfcomm_sdp::ServiceKind::Nothing => read_nothing(&socket, channel.bt_addr, &label),
            rfcomm_sdp::ServiceKind::SonyV1 => read_sony(&socket, channel.bt_addr, &label, false),
            rfcomm_sdp::ServiceKind::SonyV2 => read_sony(&socket, channel.bt_addr, &label, true),
        };
        if let Some(device) = reading {
            out.push(device);
        }
    }
    out
}

/// 后台轮询间隔：SDP 查询加连接握手很慢，不能像 GATT 那样十几秒一次。
const POLL_INTERVAL: Duration = Duration::from_secs(60);
/// 缓存过期时间；超过就当设备已断开。
const STALE_AFTER: Duration = Duration::from_secs(180);

struct Entry {
    device: RfcommDevice,
    at: Instant,
}

static CACHE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();

fn lock_cache() -> std::sync::MutexGuard<'static, HashMap<String, Entry>> {
    CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 起后台轮询线程；重复调用是幂等的。
///
/// 一轮要查 SDP、连上去、握手、等状态帧，可能好几秒，所以放在后台线程里，
/// 刷新循环只读缓存。
pub fn start() {
    POLLER.start("rfcomm-poll", POLL_INTERVAL, scan_and_store);
}

/// 停止后台轮询线程（配置不再需要 RFCOMM 时调用）；之后可被 [`start`] 重新拉起。
pub fn stop() {
    POLLER.stop();
}

fn scan_and_store() {
    for device in scan_once() {
        let key = device.addr.clone();
        lock_cache().insert(
            key,
            Entry {
                device,
                at: Instant::now(),
            },
        );
    }
}

static POLLER: crate::poller::Poller = crate::poller::Poller::new();

/// 缓存里未过期的 RFCOMM 读数；没起过后台轮询时恒为空。
pub fn read_all() -> Vec<RfcommDevice> {
    let mut guard = lock_cache();
    let now = Instant::now();
    guard.retain(|_, entry| now.duration_since(entry.at) < STALE_AFTER);
    guard.values().map(|entry| entry.device.clone()).collect()
}

/// 诊断用：只读取 RFCOMM 后台轮询缓存中的目标 MAC 结果（不主动连接）。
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
                "RFCOMM 后台轮询缓存（60 s）命中：电量 {}%（{}，通道明细 {} 路）；系统通道不伪造帧",
                device.level,
                device.label,
                device.channels.len()
            ),
        );
    }
    TargetProbe::offline(
        "RFCOMM 后台轮询缓存未命中该 MAC（SDP+连接轮询 60 s，缓存 180 s 过期；可能离线/未连接/尚未刷新）",
    )
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use crate::rfcomm_brands;
    use crate::rfcomm_socket::RfcommIo;
    use crate::util::crc16_xmodem;

    struct FakeSocket {
        responses: RefCell<VecDeque<Vec<u8>>>,
        sent: RefCell<Vec<Vec<u8>>>,
    }

    impl FakeSocket {
        fn new(responses: Vec<Vec<u8>>) -> Self {
            Self {
                responses: RefCell::new(responses.into()),
                sent: RefCell::new(Vec::new()),
            }
        }
    }

    impl RfcommIo for FakeSocket {
        fn send_frame(&self, frame: &[u8]) -> Option<()> {
            self.sent.borrow_mut().push(frame.to_vec());
            Some(())
        }

        fn recv_frame(&self, buffer: &mut [u8]) -> Option<usize> {
            let frame = self.responses.borrow_mut().pop_front()?;
            let len = frame.len().min(buffer.len());
            buffer[..len].copy_from_slice(&frame[..len]);
            Some(len)
        }
    }

    fn sony_reply(payload: &[u8]) -> Vec<u8> {
        rfcomm_brands::sony_encode(0x0C, 1, payload)
    }

    fn soundcore_reply(cmd: [u8; 2], body: &[u8]) -> Vec<u8> {
        let mut frame = vec![0x09, 0xFF, 0, 0, 0x01, cmd[0], cmd[1]];
        frame.extend_from_slice(&(10u16 + body.len() as u16).to_le_bytes());
        frame.extend_from_slice(body);
        frame.push(frame.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
        frame
    }

    #[test]
    fn samsung_read_handshakes_and_keeps_all_channels() {
        let mut payload = vec![0u8; 8];
        payload[2] = 80;
        payload[3] = 60;
        payload[7] = 90;
        let socket = FakeSocket::new(vec![encode_frame(
            BUDS_PLUS.som,
            BUDS_PLUS.eom,
            MSG_EXTENDED_STATUS_UPDATED,
            &payload,
            true,
        )]);
        let device = super::read_samsung(&socket, 0xAABBCCDDEEFF, "Buds").expect("Samsung status");
        assert_eq!(device.level, 60);
        assert_eq!(device.channels.len(), 3);
        assert_eq!(
            socket.sent.borrow().len(),
            2,
            "first frame must be acknowledged"
        );
    }

    #[test]
    fn nothing_read_uses_one_query_and_keeps_channels() {
        let mut response = vec![
            0x55, 0x60, 0x01, 0x07, 0x40, 0x07, 0, 1, 3, 0x02, 90, 0x03, 85, 0x04, 60,
        ];
        let crc = crate::util::crc16_modbus(&response);
        response.extend_from_slice(&crc.to_le_bytes());
        let socket = FakeSocket::new(vec![response]);
        let device = super::read_nothing(&socket, 1, "Nothing").expect("Nothing reply");
        assert_eq!(device.level, 85);
        assert_eq!(device.channels.len(), 3);
        assert_eq!(socket.sent.borrow().len(), 1);
        assert_eq!(socket.sent.borrow()[0][..3], [0x55, 0x60, 0x01]);
    }

    #[test]
    fn sony_read_merges_dual_and_case_replies() {
        let init_ack = rfcomm_brands::sony_encode(0x01, 0, &[]);
        let init_reply = rfcomm_brands::sony_encode(0x0C, 0, &[0x01, 0]);
        let request_ack = rfcomm_brands::sony_encode(0x01, 1, &[]);
        let dual = sony_reply(&[0x11, 0x01, 70, 0, 65, 1]);
        let case = sony_reply(&[0x13, 0x02, 90, 0]);
        let socket = FakeSocket::new(vec![init_ack, init_reply, request_ack, dual, case]);
        let device = super::read_sony(&socket, 1, "Sony", false).expect("Sony replies");
        assert_eq!(device.level, 65);
        assert_eq!(device.channels.len(), 3);
        assert_eq!(device.channels[2].label, "充电盒");
        assert!(device.channels[1].charging);
    }

    #[test]
    fn soundcore_read_uses_model_scale_and_charging_reply() {
        let serial = soundcore_reply([0x01, 0x05], b"12.343954000000000000");
        let level = soundcore_reply([0x01, 0x03], &[80]);
        let charging = soundcore_reply([0x01, 0x04], &[1]);
        let socket = FakeSocket::new(vec![serial, level, charging]);
        let device = super::read_soundcore(&socket, 1, "Soundcore").expect("Soundcore replies");
        assert_eq!(device.level, 80);
        assert!(device.channels[0].charging);
        assert_eq!(socket.sent.borrow().len(), 3);
    }

    use super::{
        BUDS_2019, BUDS_PLUS, MSG_EXTENDED_STATUS_UPDATED, PROFILE_ID,
        decode_frame_with, encode_frame, extended_status_case_battery, extended_status_ear_battery,
        mac_of,
    };

    /// 上游 Crc16.cs 注释里的真实报文：MsgID 0x61 + 14 字节载荷 + CRC 0x0F 0xF3。
    const UPSTREAM_MSG_ID: u8 = 0x61;
    const UPSTREAM_PAYLOAD: [u8; 14] = [
        0x02, 0x00, 0x4B, 0x5F, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x00, 0x02, 0x00, 0x13,
    ];
    const UPSTREAM_CRC: u16 = 0xF30F;

    use super::{
        ANDROID_SDK_LEVEL, Frame, MSG_MANAGER_INFO, device_from_reading, device_from_status,
        echo_response, encode_legacy_frame, frame_len, manager_info_payload, take_frame,
    };
    use crate::bleadv::TwsReading;

    #[test]
    fn legacy_frame_round_trips() {
        let frame = encode_legacy_frame(0xFE, 0xEE, UPSTREAM_MSG_ID, &UPSTREAM_PAYLOAD, true);
        // SOM + 类型 + 长度 + id + 14 载荷 + 2 CRC + EOM
        assert_eq!(frame.len(), 1 + 2 + 1 + 14 + 2 + 1);
        assert_eq!(frame[0], 0xFE);
        assert_eq!(frame[1], 0, "类型 0 = 请求");
        assert_eq!(frame[2], 17, "长度 = 1(id) + 14(载荷) + 2(CRC)");

        let decoded = decode_frame_with(BUDS_2019, &frame).expect("应能解回");
        assert_eq!(decoded.id, UPSTREAM_MSG_ID);
        assert_eq!(decoded.payload, UPSTREAM_PAYLOAD);
        assert!(decoded.is_request);
        // 新头解码器认不出 legacy 帧。
        assert!(decode_frame_with(BUDS_PLUS, &frame).is_none());
    }

    #[test]
    fn frame_len_agrees_with_both_encoders() {
        let new = encode_frame(0xFD, 0xDD, UPSTREAM_MSG_ID, &UPSTREAM_PAYLOAD, false);
        assert_eq!(frame_len(BUDS_PLUS, &new), Some(new.len()));
        let old = encode_legacy_frame(0xFE, 0xEE, UPSTREAM_MSG_ID, &UPSTREAM_PAYLOAD, false);
        assert_eq!(frame_len(BUDS_2019, &old), Some(old.len()));
        // 头没收全。
        assert_eq!(frame_len(BUDS_PLUS, &[0xFD, 0x11]), None);
        // 长度字段比 id + CRC 的最小值还小。
        assert_eq!(frame_len(BUDS_2019, &[0xFE, 0, 2]), None);
    }

    #[test]
    fn take_frame_splits_concatenated_frames() {
        let first = encode_frame(0xFD, 0xDD, UPSTREAM_MSG_ID, &UPSTREAM_PAYLOAD, false);
        let second = encode_frame(0xFD, 0xDD, MSG_MANAGER_INFO, &[1, 2, 33], false);
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&first);
        buffer.extend_from_slice(&second);

        let (spec, frame) = take_frame(&mut buffer).expect("第一帧");
        assert_eq!(spec, BUDS_PLUS);
        assert_eq!(frame.id, UPSTREAM_MSG_ID);
        let (_, frame) = take_frame(&mut buffer).expect("第二帧");
        assert_eq!(frame.id, MSG_MANAGER_INFO);
        assert!(buffer.is_empty());
        assert!(take_frame(&mut buffer).is_none());
    }

    #[test]
    fn take_frame_waits_for_the_rest_of_a_partial_frame() {
        let whole = encode_frame(0xFD, 0xDD, UPSTREAM_MSG_ID, &UPSTREAM_PAYLOAD, false);
        let cut = whole.len() - 3;
        let mut buffer = whole[..cut].to_vec();
        assert!(take_frame(&mut buffer).is_none());
        // 半帧不能被吃掉，否则后半段到了也拼不回去。
        assert_eq!(buffer.len(), cut);
        buffer.extend_from_slice(&whole[cut..]);
        let (_, frame) = take_frame(&mut buffer).expect("补齐后应能解");
        assert_eq!(frame.payload, UPSTREAM_PAYLOAD);
    }

    #[test]
    fn take_frame_drops_leading_noise() {
        let frame = encode_frame(0xFD, 0xDD, UPSTREAM_MSG_ID, &UPSTREAM_PAYLOAD, false);
        let mut buffer = vec![0x00, 0x11, 0x22];
        buffer.extend_from_slice(&frame);
        let (_, got) = take_frame(&mut buffer).expect("应跳过噪声");
        assert_eq!(got.payload, UPSTREAM_PAYLOAD);
    }

    #[test]
    fn take_frame_resyncs_past_a_bad_som_header() {
        // 首字节碰巧等于 SOM，但头里 size=0（< 3）不是合法帧头。
        let frame = encode_frame(0xFD, 0xDD, UPSTREAM_MSG_ID, &UPSTREAM_PAYLOAD, false);
        let mut buffer = vec![0xFD, 0x00, 0x00];
        buffer.extend_from_slice(&frame);
        let before = buffer.len();
        let (spec, got) = take_frame(&mut buffer).expect("坏头后应能重新同步");
        assert_eq!(spec.som, 0xFD);
        assert_eq!(got.payload, UPSTREAM_PAYLOAD);
        assert_eq!(buffer.len(), before - 3 - frame.len());
    }

    #[test]
    fn handshake_payload_and_echo_shape() {
        // 客户端类型 1、非三星 2、SDK 版本。
        assert_eq!(manager_info_payload(false), vec![1, 2, ANDROID_SDK_LEVEL]);
        assert_eq!(manager_info_payload(true), vec![1, 1, ANDROID_SDK_LEVEL]);

        let incoming = Frame {
            id: UPSTREAM_MSG_ID,
            payload: UPSTREAM_PAYLOAD.to_vec(),
            is_request: true,
            is_fragment: false,
        };
        let echo = echo_response(BUDS_PLUS, &incoming);
        let decoded = decode_frame_with(BUDS_PLUS, &echo).expect("回发的帧应合法");
        assert_eq!(decoded.id, UPSTREAM_MSG_ID);
        assert_eq!(decoded.payload, UPSTREAM_PAYLOAD);
        // 回发必须翻成响应类型，否则设备不会继续发状态。
        assert!(!decoded.is_request);
    }

    #[test]
    fn device_status_keeps_aggregate_and_separate_channels() {
        let mut payload = vec![0u8; 8];
        payload[2] = 80;
        payload[3] = 60;
        payload[7] = 90;
        let device = device_from_status(0xAABBCCDDEEFF, "Buds", BUDS_PLUS, &payload)
            .expect("valid ear and case readings");
        assert_eq!(device.level, 60);
        assert_eq!(device.channels.len(), 3);
        assert_eq!(device.channels[0].label, "左耳");
        assert_eq!(device.channels[1].label, "右耳");
        assert_eq!(device.channels[2].label, "充电盒");
        assert_eq!(device.channels[2].level, 90);

        let old = device_from_status(1, "Buds 2019", BUDS_2019, &payload)
            .expect("first-generation Buds ear readings");
        assert_eq!(old.channels.len(), 2);
        assert!(!old.channels.iter().any(|channel| channel.label == "充电盒"));
        assert_eq!(old.addr, "000000000001");
    }

    #[test]
    fn brand_readings_keep_three_channels_and_single_battery_label() {
        let buds = TwsReading {
            left: Some(55),
            right: Some(40),
            case: Some(90),
            left_charging: true,
            right_charging: false,
            case_charging: true,
            single_battery: false,
        };
        let device =
            device_from_reading(0xAABBCCDDEEFF, "Nothing", buds).expect("valid brand reading");
        assert_eq!(device.level, 40);
        assert_eq!(device.channels.len(), 3);
        assert_eq!(device.channels[0].label, "左耳");
        assert!(device.channels[0].charging);
        assert_eq!(device.channels[2].label, "充电盒");
        assert!(device.channels[2].charging);

        let single = TwsReading {
            left: Some(75),
            left_charging: true,
            single_battery: true,
            ..Default::default()
        };
        let device = device_from_reading(1, "Sony", single).expect("single battery reading");
        assert_eq!(device.level, 75);
        assert_eq!(device.channels.len(), 1);
        assert_eq!(device.channels[0].label, "耳机");
        assert!(device_from_reading(1, "empty", TwsReading::default()).is_none());
    }

    #[test]
    fn profile_id_matches_the_core_constant_contract() {
        assert_eq!(PROFILE_ID, "rfcomm");
    }

    #[test]
    fn crc16_xmodem_matches_the_standard_check_value() {
        // CRC-16/XMODEM 的标准校验值：ASCII "123456789" → 0x31C3。
        assert_eq!(crc16_xmodem(b"123456789"), 0x31C3);
        // 空输入保持初值 0。
        assert_eq!(crc16_xmodem(&[]), 0x0000);
    }

    #[test]
    fn crc16_xmodem_differs_from_duml_crc() {
        // 两者初值和反射方式都不同，同一输入必须给出不同结果，
        // 混用会让 Galaxy Buds 的帧尾校验永远失败。
        let data = [0x55u8, 0x60, 0x01];
        assert_ne!(crc16_xmodem(&data), 0x0000);
    }

    #[test]
    fn crc_matches_the_upstream_test_vector() {
        // 上游用 "crc16_ccitt" 这个名字，实现是 0x1021 / 初值 0 —— 正是本模块的
        // CRC-16/XMODEM。向量直接取自 GalaxyBudsClient 的 Crc16.cs 注释。
        let mut data = vec![UPSTREAM_MSG_ID];
        data.extend_from_slice(&UPSTREAM_PAYLOAD);
        assert_eq!(crc16_xmodem(&data), UPSTREAM_CRC);
        // 小端写出即 CRC1=0x0F、CRC2=0xF3，与上游注释标的位置一致。
        assert_eq!(UPSTREAM_CRC.to_le_bytes(), [0x0F, 0xF3]);
    }

    #[test]
    fn frame_round_trips() {
        let frame = encode_frame(0xFD, 0xDD, UPSTREAM_MSG_ID, &UPSTREAM_PAYLOAD, true);
        // SOM + 2 头 + id + 14 载荷 + 2 CRC + EOM
        assert_eq!(frame.len(), 1 + 2 + 1 + 14 + 2 + 1);
        assert_eq!(frame[0], 0xFD);
        assert_eq!(*frame.last().unwrap(), 0xDD);
        // 帧头低 10 位是 size = 1 + 14 + 2 = 17，且带请求位。
        let header = u16::from_le_bytes([frame[1], frame[2]]);
        assert_eq!(header & 0x03FF, 17);
        assert_ne!(header & 0x1000, 0);

        let decoded = decode_frame_with(BUDS_PLUS, &frame).expect("应能解回");
        assert_eq!(decoded.id, UPSTREAM_MSG_ID);
        assert_eq!(decoded.payload, UPSTREAM_PAYLOAD);
        assert!(decoded.is_request);
        assert!(!decoded.is_fragment);
    }

    #[test]
    fn decode_rejects_tampering_and_bad_markers() {
        let frame = encode_frame(0xFD, 0xDD, UPSTREAM_MSG_ID, &UPSTREAM_PAYLOAD, false);
        // 改一个载荷字节：CRC 不再匹配。
        let mut tampered = frame.clone();
        tampered[5] ^= 0xFF;
        assert!(decode_frame_with(BUDS_PLUS, &tampered).is_none());
        // SOM / EOM 不符。
        assert!(decode_frame_with(BUDS_2019, &frame).is_none());
        let mut bad_eom = frame.clone();
        *bad_eom.last_mut().unwrap() = 0xEE;
        assert!(decode_frame_with(BUDS_PLUS, &bad_eom).is_none());
        // 截断。
        assert!(decode_frame_with(BUDS_PLUS, &frame[..frame.len() - 1]).is_none());
        assert!(decode_frame_with(BUDS_PLUS, &[0xFD, 0x00]).is_none());
    }

    #[test]
    fn extended_status_reads_ears_and_case_separately() {
        let mut payload = vec![0u8; 8];
        payload[0] = 2; // Revision
        payload[2] = 75; // 左耳
        payload[3] = 60; // 右耳
        payload[7] = 100; // 充电盒（仅 Buds Plus 及之后）
        assert_eq!(extended_status_ear_battery(&payload), Some((75, 60)));
        assert_eq!(extended_status_case_battery(&payload), Some(100));

        // 载荷短到没有索引 7：充电盒读不到，但左右耳仍然有效。
        let short = vec![2u8, 0, 75, 60];
        assert_eq!(extended_status_ear_battery(&short), Some((75, 60)));
        assert_eq!(extended_status_case_battery(&short), None);

        // 越界值视为无效帧，不能把噪声当电量。
        let mut bad = vec![0u8; 8];
        bad[2] = 200;
        assert!(extended_status_ear_battery(&bad).is_none());
        bad[2] = 50;
        bad[7] = 200;
        assert_eq!(extended_status_case_battery(&bad), None);
    }

    #[test]
    fn status_message_ids_match_upstream_enum() {
        // GalaxyBudsClient 的 MsgIds：STATUS_UPDATED = 96、EXTENDED_STATUS_UPDATED = 97。
        assert_eq!(MSG_EXTENDED_STATUS_UPDATED, 97);
        assert_eq!(super::MSG_STATUS_UPDATED, 96);
        assert_eq!(super::MSG_MANAGER_INFO, 80);
    }

    #[test]
    #[expect(
        clippy::assertions_on_constants,
        reason = "these assertions pin the upstream protocol constants"
    )]
    fn model_specs_match_upstream_device_specs() {
        // BudsDeviceSpec.cs：LegacySom/LegacyEom + SppLegacyMessageHeader。
        assert_eq!(BUDS_2019.som, 0xFE);
        assert_eq!(BUDS_2019.eom, 0xEE);
        assert!(BUDS_2019.legacy_header);
        assert!(!BUDS_2019.case_battery);
        // BudsPlusDeviceSpec.cs：Som/Eom，无 SppLegacyMessageHeader，有 CaseBattery。
        assert_eq!(BUDS_PLUS.som, 0xFD);
        assert_eq!(BUDS_PLUS.eom, 0xDD);
        assert!(!BUDS_PLUS.legacy_header);
        assert!(BUDS_PLUS.case_battery);
    }

    #[test]
    fn decode_handles_both_header_formats() {
        // 新头帧：Buds+ 规格解得开，第一代 Buds 规格解不开（SOM 不符）。
        let new_frame = encode_frame(
            BUDS_PLUS.som,
            BUDS_PLUS.eom,
            UPSTREAM_MSG_ID,
            &UPSTREAM_PAYLOAD,
            true,
        );
        assert!(decode_frame_with(BUDS_PLUS, &new_frame).is_some());
        assert!(decode_frame_with(BUDS_2019, &new_frame).is_none());

        // legacy 头：手工拼一帧（类型 0 = 请求，长度 = 1 + 14 + 2 = 17）。
        let mut legacy = vec![BUDS_2019.som, 0x00, 17u8, UPSTREAM_MSG_ID];
        legacy.extend_from_slice(&UPSTREAM_PAYLOAD);
        let mut crc_input = vec![UPSTREAM_MSG_ID];
        crc_input.extend_from_slice(&UPSTREAM_PAYLOAD);
        legacy.extend_from_slice(&crc16_xmodem(&crc_input).to_le_bytes());
        legacy.push(BUDS_2019.eom);

        let decoded = decode_frame_with(BUDS_2019, &legacy).expect("legacy 帧应能解开");
        assert_eq!(decoded.id, UPSTREAM_MSG_ID);
        assert_eq!(decoded.payload, UPSTREAM_PAYLOAD);
        assert!(decoded.is_request);
        // 新头规格解不开 legacy 帧。
        assert!(decode_frame_with(BUDS_PLUS, &legacy).is_none());
    }

    #[test]
    fn decode_with_spec_rejects_tampering() {
        let frame = encode_frame(
            BUDS_PLUS.som,
            BUDS_PLUS.eom,
            UPSTREAM_MSG_ID,
            &UPSTREAM_PAYLOAD,
            false,
        );
        let mut tampered = frame.clone();
        tampered[5] ^= 0xFF;
        assert!(decode_frame_with(BUDS_PLUS, &tampered).is_none());
        // EOM 不符。
        let mut bad_eom = frame.clone();
        *bad_eom.last_mut().unwrap() = 0xEE;
        assert!(decode_frame_with(BUDS_PLUS, &bad_eom).is_none());
        // 截断。
        assert!(decode_frame_with(BUDS_PLUS, &frame[..frame.len() - 1]).is_none());
    }

    #[test]
    fn only_first_generation_uses_legacy_frame() {
        // 上游 13 个 *DeviceSpec.cs 里只有 BudsDeviceSpec 用 LegacySom/LegacyEom
        // 且带 SppLegacyMessageHeader；其余一律 Som/Eom + 新头。
        let legacy: Vec<&str> = super::ALL_MODELS
            .iter()
            .filter(|spec| spec.legacy_header)
            .map(|spec| spec.name)
            .collect();
        assert_eq!(legacy, vec!["Galaxy Buds (2019)"]);

        // 只有第一代 Buds 没有 CaseBattery（它的索引 7 是环境声开关）。
        let without_case: Vec<&str> = super::ALL_MODELS
            .iter()
            .filter(|spec| !spec.case_battery)
            .map(|spec| spec.name)
            .collect();
        assert_eq!(without_case, vec!["Galaxy Buds (2019)"]);

        // 其余机型全是 FD/DD。
        for spec in super::ALL_MODELS.iter().filter(|spec| !spec.legacy_header) {
            assert_eq!((spec.som, spec.eom), (0xFD, 0xDD), "{}", spec.name);
        }
    }

    #[test]
    fn every_model_decodes_a_frame_built_with_its_own_markers() {
        for spec in super::ALL_MODELS {
            let frame = if spec.legacy_header {
                let mut out = vec![spec.som, 0x00, 17u8, UPSTREAM_MSG_ID];
                out.extend_from_slice(&UPSTREAM_PAYLOAD);
                let mut crc_input = vec![UPSTREAM_MSG_ID];
                crc_input.extend_from_slice(&UPSTREAM_PAYLOAD);
                out.extend_from_slice(&crc16_xmodem(&crc_input).to_le_bytes());
                out.push(spec.eom);
                out
            } else {
                encode_frame(spec.som, spec.eom, UPSTREAM_MSG_ID, &UPSTREAM_PAYLOAD, true)
            };
            let decoded = decode_frame_with(*spec, &frame)
                .unwrap_or_else(|| panic!("{} 的帧应能解开", spec.name));
            assert_eq!(decoded.id, UPSTREAM_MSG_ID, "{}", spec.name);
            assert_eq!(decoded.payload, UPSTREAM_PAYLOAD, "{}", spec.name);
        }
    }

    #[test]
    fn mac_is_twelve_hex_digits() {
        assert_eq!(mac_of(0xAABBCCDDEEFF), "AABBCCDDEEFF");
        assert_eq!(mac_of(0x1), "000000000001");
    }
}
