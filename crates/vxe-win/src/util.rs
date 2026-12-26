//! Shared low-level helpers: CRC-16 variants and HID interface path VID/PID parsing.

/// CRC-16/XMODEM（多项式 `0x1021`，初值 `0x0000`，无反射）。
///
/// Galaxy Buds 的帧尾校验与部分 HID 厂商协议共用；初值与反射方式跟 DUML 的
/// CRC-16/CCITT 反向（`0x8408` / 初值 `0x3692`）不同，别混用。
pub(crate) fn crc16_xmodem(data: &[u8]) -> u16 {
    let mut crc: u16 = 0x0000;
    for byte in data {
        crc ^= u16::from(*byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// CRC-16/MODBUS：反射多项式 `0xA001`，初值 `0xFFFF`。
pub(crate) fn crc16_modbus(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &byte in data {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// 产品串乱码/不可读时回退到通用名；有可读厂商名时用「厂商 设备」。
pub(crate) fn clean_device_label(text: &str, fallback: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || is_garbled(trimmed) {
        return fallback.to_string();
    }
    trimmed.to_string()
}

pub(crate) fn is_garbled(text: &str) -> bool {
    text.contains('\u{FFFD}')
        || text.contains("锟斤拷")
        || text.chars().any(|ch| {
            (ch.is_control() && !ch.is_whitespace())
                || ('\u{E000}'..='\u{F8FF}').contains(&ch)
        })
}

/// 通用 HID/PnP 占位名（本地化与英文），不能作为设备显示名。
pub(crate) fn is_generic_device_name(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    [
        "hid-compliant",
        "hid compliant",
        "符合 hid",
        "usb input device",
        "usb 输入设备",
        "usb composite",
        "usb 复合",
        "composite device",
        "复合设备",
        "vendor-defined device",
        "供应商定义设备",
        "system controller",
        "系统控制器",
        "usb root hub",
        "usb 根集线器",
        "generic usb hub",
        "通用 usb 集线器",
        "unknown usb device",
        "未知 usb 设备",
        "hid 键盘",
        "hid 鼠标",
        "hid keyboard",
        "hid mouse",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 从设备接口路径里的 `vid_xxxx` / `pid_xxxx` 取大写 `(VID, PID)`。
pub(crate) fn ids_of(path: &str) -> Option<(String, String)> {
    let lower = path.to_ascii_lowercase();
    let vid_at = lower.find("vid_")? + 4;
    let vid = lower.get(vid_at..vid_at + 4)?.to_ascii_uppercase();
    let pid_at = lower.find("pid_")? + 4;
    let pid = lower.get(pid_at..pid_at + 4)?.to_ascii_uppercase();
    Some((vid, pid))
}
