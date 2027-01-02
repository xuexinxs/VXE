//! 在线更新纯逻辑：版本比较、发布清单解析、SHA-256 与更新状态文件。
//!
//! 这里不触碰网络和 Win32：WinHTTP 下载在 `vxe-win::update_http`，状态机与文件替换
//! 在 `vxe-app::services::update`。所有函数都可离线单测。

use std::cmp::Ordering;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/xuexinxs/VXE/releases/latest/download/latest.json";
pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/xuexinxs/VXE/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/xuexinxs/VXE/releases";
pub const DOWNLOAD_ASSET_NAME: &str = "VXE.exe";
pub const CHECKSUM_ASSET_NAME: &str = "SHA256SUMS.txt";
pub const MAX_DOWNLOAD_BYTES: u64 = 64 * 1024 * 1024;
pub const ALLOWED_UPDATE_HOSTS: [&str; 4] = [
    "github.com",
    "api.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
pub const UPDATE_STATE_NAME: &str = "update-state.json";
pub const UPDATE_TEMP_NAME: &str = "VXE.update.exe";
pub const UPDATE_BACKUP_SUFFIX: &str = ".old";

const MAX_NOTE_BLOCKS: usize = 16;
const MAX_NOTE_ITEMS: usize = 64;
const MAX_NOTE_CHARS: usize = 240;
const MAX_LIST_DEPTH: u8 = 6;

/// 更新流程错误（网络层、清单解析与本地文件共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    Network(String),
    HttpStatus(u16),
    InvalidUrl(String),
    Parse(String),
    InvalidManifest(String),
    MissingSha256,
    TooLarge(u64),
    Cancelled,
    Io(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(message) => write!(f, "{message}"),
            Self::HttpStatus(status) => write!(f, "服务器返回 HTTP {status}"),
            Self::InvalidUrl(url) => write!(f, "链接不受信任：{url}"),
            Self::Parse(message) => write!(f, "解析响应失败：{message}"),
            Self::InvalidManifest(message) => write!(f, "发布清单不可用：{message}"),
            Self::MissingSha256 => write!(f, "发布清单缺少可验证的 SHA-256"),
            Self::TooLarge(size) => write!(f, "更新包超过大小上限（{} 字节）", size),
            Self::Cancelled => write!(f, "已取消"),
            Self::Io(message) => write!(f, "文件操作失败：{message}"),
        }
    }
}

impl std::error::Error for UpdateError {}

// ---------------------------------------------------------------------------
// URL 白名单
// ---------------------------------------------------------------------------

/// 校验通过的 HTTPS 更新链接（已限制主机白名单）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpsUrl {
    pub host: String,
    pub port: u16,
    /// 以 `/` 开头的路径与查询串（不含片段）。
    pub path: String,
}

impl HttpsUrl {
    pub fn origin(&self) -> String {
        if self.port == 443 {
            format!("https://{}", self.host)
        } else {
            format!("https://{}:{}", self.host, self.port)
        }
    }

    pub fn authority(&self) -> String {
        if self.port == 443 {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// 只允许 HTTPS + 固定主机白名单；拒绝用户信息、非 443 端口与控制字符。
pub fn parse_allowed_https_url(raw: &str) -> Result<HttpsUrl, UpdateError> {
    let raw = raw.trim();
    if raw.is_empty() || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(UpdateError::InvalidUrl(raw.to_owned()));
    }
    let without_fragment = raw.split('#').next().unwrap_or(raw);
    let Some(rest) = without_fragment
        .strip_prefix("https://")
        .or_else(|| without_fragment.strip_prefix("HTTPS://"))
    else {
        return Err(UpdateError::InvalidUrl(raw.to_owned()));
    };
    if rest.contains('@') || rest.contains('\\') {
        return Err(UpdateError::InvalidUrl(raw.to_owned()));
    }
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(UpdateError::InvalidUrl(raw.to_owned()));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => {
            let port: u16 = port
                .parse()
                .map_err(|_| UpdateError::InvalidUrl(raw.to_owned()))?;
            if port != 443 {
                return Err(UpdateError::InvalidUrl(raw.to_owned()));
            }
            (host, port)
        }
        None => (authority, 443),
    };
    let host = host.to_ascii_lowercase();
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.'))
    {
        return Err(UpdateError::InvalidUrl(raw.to_owned()));
    }
    if !ALLOWED_UPDATE_HOSTS.contains(&host.as_str()) {
        return Err(UpdateError::InvalidUrl(raw.to_owned()));
    }
    if !path.starts_with('/') {
        return Err(UpdateError::InvalidUrl(raw.to_owned()));
    }
    Ok(HttpsUrl {
        host,
        port,
        path: path.to_owned(),
    })
}

/// 把 `Location`（绝对地址、协议相对或根路径）解析为白名单内的 HTTPS 链接。
pub fn resolve_redirect(current: &HttpsUrl, location: &str) -> Result<HttpsUrl, UpdateError> {
    let location = location.trim();
    if location.is_empty() {
        return Err(UpdateError::InvalidUrl(location.to_owned()));
    }
    let resolved = if location.starts_with("https://") || location.starts_with("HTTPS://") {
        location.to_owned()
    } else if location.starts_with("http://") || location.starts_with("HTTP://") {
        return Err(UpdateError::InvalidUrl(location.to_owned()));
    } else if let Some(rest) = location.strip_prefix("//") {
        format!("https://{rest}")
    } else if location.starts_with('/') {
        format!("{}{location}", current.origin())
    } else {
        let directory = match current.path.rfind('/') {
            Some(index) => &current.path[..=index],
            None => "/",
        };
        format!("{}{directory}{location}", current.origin())
    };
    parse_allowed_https_url(&resolved)
}

// ---------------------------------------------------------------------------
// 版本号
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreId {
    Num(u64),
    Alpha(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    core: Vec<u64>,
    pre: Option<Vec<PreId>>,
}

impl Version {
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let raw = raw.strip_prefix('v').or_else(|| raw.strip_prefix('V')).unwrap_or(raw);
        if raw.is_empty() {
            return None;
        }
        let without_build = raw.split('+').next().unwrap_or(raw);
        let (core_raw, pre_raw) = match without_build.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (without_build, None),
        };
        if core_raw.is_empty() {
            return None;
        }
        let mut core = Vec::new();
        for part in core_raw.split('.') {
            if part.is_empty() || !part.chars().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            core.push(part.parse::<u64>().ok()?);
        }
        let pre = match pre_raw {
            Some(pre) if !pre.is_empty() => {
                let mut ids = Vec::new();
                for id in pre.split('.') {
                    if id.is_empty() {
                        return None;
                    }
                    if id.chars().all(|ch| ch.is_ascii_digit()) {
                        ids.push(PreId::Num(id.parse::<u64>().ok()?));
                    } else if id
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
                    {
                        ids.push(PreId::Alpha(id.to_owned()));
                    } else {
                        return None;
                    }
                }
                Some(ids)
            }
            _ => None,
        };
        Some(Self { core, pre })
    }

    /// 规范显示串：前导 `v`，保留预发布后缀。
    pub fn normalized(&self) -> String {
        let mut out = String::from("v");
        for (index, part) in self.core.iter().enumerate() {
            if index > 0 {
                out.push('.');
            }
            out.push_str(&part.to_string());
        }
        if let Some(pre) = &self.pre {
            out.push('-');
            for (index, id) in pre.iter().enumerate() {
                if index > 0 {
                    out.push('.');
                }
                match id {
                    PreId::Num(value) => out.push_str(&value.to_string()),
                    PreId::Alpha(text) => out.push_str(text),
                }
            }
        }
        out
    }
}

fn natural_alpha_cmp(left: &str, right: &str) -> Ordering {
    let left = left.to_ascii_lowercase();
    let right = right.to_ascii_lowercase();
    let left_bytes = left.as_bytes();
    let right_bytes = right.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);
    while i < left_bytes.len() && j < right_bytes.len() {
        let lc = left_bytes[i];
        let rc = right_bytes[j];
        if lc.is_ascii_digit() && rc.is_ascii_digit() {
            let i_start = i;
            while i < left_bytes.len() && left_bytes[i].is_ascii_digit() {
                i += 1;
            }
            let j_start = j;
            while j < right_bytes.len() && right_bytes[j].is_ascii_digit() {
                j += 1;
            }
            let l_num = left[i_start..i].trim_start_matches('0');
            let r_num = right[j_start..j].trim_start_matches('0');
            let order = l_num
                .len()
                .cmp(&r_num.len())
                .then_with(|| l_num.cmp(r_num));
            if order != Ordering::Equal {
                return order;
            }
        } else {
            let order = lc.cmp(&rc);
            if order != Ordering::Equal {
                return order;
            }
            i += 1;
            j += 1;
        }
    }
    (left_bytes.len() - i).cmp(&(right_bytes.len() - j))
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let max_len = self.core.len().max(other.core.len());
        for index in 0..max_len {
            let left = self.core.get(index).copied().unwrap_or(0);
            let right = other.core.get(index).copied().unwrap_or(0);
            let order = left.cmp(&right);
            if order != Ordering::Equal {
                return order;
            }
        }
        match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(left), Some(right)) => {
                for (l_id, r_id) in left.iter().zip(right.iter()) {
                    let order = match (l_id, r_id) {
                        (PreId::Num(a), PreId::Num(b)) => a.cmp(b),
                        (PreId::Num(_), PreId::Alpha(_)) => Ordering::Less,
                        (PreId::Alpha(_), PreId::Num(_)) => Ordering::Greater,
                        (PreId::Alpha(a), PreId::Alpha(b)) => natural_alpha_cmp(a, b),
                    };
                    if order != Ordering::Equal {
                        return order;
                    }
                }
                left.len().cmp(&right.len())
            }
        }
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// 规范化版本号（前导 `v`、去构建元数据）；无法解析返回 `None`。
pub fn normalize_version(raw: &str) -> Option<String> {
    Version::parse(raw).map(|version| version.normalized())
}

/// 两个版本号字符串比较；任一无法解析时返回 `None`。
pub fn compare_versions(left: &str, right: &str) -> Option<Ordering> {
    Some(Version::parse(left)?.cmp(&Version::parse(right)?))
}

pub fn versions_equal(left: &str, right: &str) -> bool {
    match (Version::parse(left), Version::parse(right)) {
        (Some(a), Some(b)) => a == b,
        _ => left.trim().eq_ignore_ascii_case(right.trim()),
    }
}

/// `candidate` 是否严格新于 `current`；解析失败按不更新处理。
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    match (Version::parse(candidate), Version::parse(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// SHA-256（纯 Rust，流式）
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
    0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
    0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
    0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
    0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
    0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

const SHA256_H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
    0x5be0cd19,
];

#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            state: SHA256_H0,
            buffer: [0; 64],
            buffer_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buffer_len > 0 {
            let take = (64 - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        let mut padding = [0u8; 128];
        padding[0] = 0x80;
        let pad_len = if self.buffer_len < 56 {
            56 - self.buffer_len
        } else {
            120 - self.buffer_len
        };
        self.update_raw(&padding[..pad_len]);
        self.update_raw(&bit_len.to_be_bytes());
        let mut out = [0u8; 32];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn update_raw(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let take = (64 - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (index, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            w[index] = u32::from_be_bytes(*chunk);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finish()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&sha256_bytes(data))
}

pub fn sha256_file_hex(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_encode(&hasher.finish()))
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|ch| ch.is_ascii_hexdigit())
}

/// 接受 `sha256:<hex>` 或裸 hex，统一为小写 64 位十六进制。
pub fn normalize_sha256(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stripped = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("sha256:") {
        trimmed[7..].trim()
    } else {
        trimmed
    };
    if !is_sha256_hex(stripped) {
        return None;
    }
    Some(stripped.to_ascii_lowercase())
}

// ---------------------------------------------------------------------------
// 发布清单
// ---------------------------------------------------------------------------

/// 更新说明中的一段行内文本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteSpan {
    pub text: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub code: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 一组同级列表项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteList {
    pub ordered: bool,
    pub items: Vec<NoteListItem>,
}

/// 列表项及其嵌套子列表。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteListItem {
    pub spans: Vec<NoteSpan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<NoteList>,
}

/// 更新说明的块级结构（对应 GitHub Release 的 Markdown 正文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoteBlock {
    Heading { level: u8, spans: Vec<NoteSpan> },
    Paragraph { spans: Vec<NoteSpan> },
    List { ordered: bool, items: Vec<NoteListItem> },
}

/// 解析后的更新说明文档。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NoteDocument {
    pub blocks: Vec<NoteBlock>,
}

impl NoteDocument {
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// 兼容旧版 `update-state.json` / `latest.json` 中的扁平 `[]string`。
    pub fn from_legacy_notes(notes: &[String]) -> Self {
        let mut items = Vec::new();
        for note in notes {
            let text = note.trim();
            if text.is_empty() || items.len() >= MAX_NOTE_ITEMS {
                continue;
            }
            let spans = truncate_spans(parse_inline(text));
            if spans.is_empty() {
                continue;
            }
            items.push(NoteListItem {
                spans,
                children: Vec::new(),
            });
        }
        if items.is_empty() {
            Self::default()
        } else {
            Self {
                blocks: vec![NoteBlock::List {
                    ordered: false,
                    items,
                }],
            }
        }
    }
}

impl Serialize for NoteDocument {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.blocks.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for NoteDocument {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        note_document_from_value(&value).map_err(serde::de::Error::custom)
    }
}

fn note_document_from_value(value: &Value) -> Result<NoteDocument, String> {
    match value {
        Value::Null => Ok(NoteDocument::default()),
        Value::String(text) => Ok(parse_notes_text(text)),
        Value::Array(items) => {
            if items.is_empty() {
                return Ok(NoteDocument::default());
            }
            if items.iter().all(|item| item.is_string() || item.is_null()) {
                let notes = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                Ok(NoteDocument::from_legacy_notes(&notes))
            } else {
                let blocks: Vec<NoteBlock> = serde_json::from_value(Value::Array(items.clone()))
                    .map_err(|error| format!("notes 格式无效：{error}"))?;
                Ok(NoteDocument {
                    blocks: blocks.into_iter().take(MAX_NOTE_BLOCKS).collect(),
                })
            }
        }
        _ => Err("notes 必须是 Markdown 字符串或块数组".to_owned()),
    }
}

/// 一次可用更新的完整信息（已校验链接、大小与 SHA-256）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub notes: NoteDocument,
    pub published_at: Option<String>,
}

/// GitHub API `/releases/latest` 的解析结果；SHA-256 可能来自资产 `digest`，
/// 也可能需要再下载 `SHA256SUMS.txt` 才能得到。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiRelease {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub digest_sha256: Option<String>,
    pub sums_url: Option<String>,
    pub notes: NoteDocument,
    pub published_at: Option<String>,
}

fn push_span(spans: &mut Vec<NoteSpan>, text: &str, bold: bool, code: bool) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.bold == bold
        && last.code == code
    {
        last.text.push_str(text);
        return;
    }
    spans.push(NoteSpan {
        text: text.to_owned(),
        bold,
        code,
    });
}

fn flush_plain(plain: &mut String, bold: bool, spans: &mut Vec<NoteSpan>) {
    if !plain.is_empty() {
        push_span(spans, plain, bold, false);
        plain.clear();
    }
}

fn find_backtick_close(text: &str, run: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'`' {
            let start = index;
            while index < bytes.len() && bytes[index] == b'`' {
                index += 1;
            }
            if index - start == run {
                return Some(start);
            }
        } else {
            index += 1;
        }
    }
    None
}

fn find_bold_star_close(text: &str) -> Option<usize> {
    let mut offset = 0usize;
    while let Some(relative) = text[offset..].find("**") {
        let position = offset + relative;
        if position > 0 {
            return Some(position);
        }
        offset = position + 2;
    }
    None
}

fn bold_underscore_open_allowed(text: &str, index: usize) -> bool {
    text[..index]
        .chars()
        .next_back()
        .is_none_or(|ch| !ch.is_alphanumeric())
}

fn find_bold_underscore_close(text: &str) -> Option<usize> {
    let mut offset = 0usize;
    while let Some(relative) = text[offset..].find("__") {
        let position = offset + relative;
        let after = text[position + 2..].chars().next();
        if position > 0 && after.is_none_or(|ch| !ch.is_alphanumeric()) {
            return Some(position);
        }
        offset = position + 2;
    }
    None
}

fn parse_inline_into(text: &str, bold: bool, spans: &mut Vec<NoteSpan>) {
    let mut plain = String::new();
    let mut index = 0usize;
    while index < text.len() {
        let rest = &text[index..];
        let ch = rest.chars().next().unwrap_or_default();
        if ch == '\\' {
            let mut chars = rest.chars();
            chars.next();
            if let Some(next) = chars.next()
                && next.is_ascii_punctuation()
            {
                plain.push(next);
                index += 1 + next.len_utf8();
                continue;
            }
            plain.push('\\');
            index += 1;
            continue;
        }
        if ch == '`' {
            let run = rest.bytes().take_while(|byte| *byte == b'`').count();
            let after_open = &rest[run..];
            if let Some(close) = find_backtick_close(after_open, run)
                && close > 0
            {
                flush_plain(&mut plain, bold, spans);
                push_span(spans, &after_open[..close], bold, true);
                index += run + close + run;
                continue;
            }
            plain.push_str(&rest[..run]);
            index += run;
            continue;
        }
        if rest.starts_with("**") {
            if let Some(close) = find_bold_star_close(&rest[2..]) {
                let inner = &rest[2..2 + close];
                flush_plain(&mut plain, bold, spans);
                parse_inline_into(inner, true, spans);
                index += 2 + close + 2;
                continue;
            }
            plain.push_str("**");
            index += 2;
            continue;
        }
        if rest.starts_with("__") && bold_underscore_open_allowed(text, index) {
            if let Some(close) = find_bold_underscore_close(&rest[2..]) {
                let inner = &rest[2..2 + close];
                flush_plain(&mut plain, bold, spans);
                parse_inline_into(inner, true, spans);
                index += 2 + close + 2;
                continue;
            }
            plain.push_str("__");
            index += 2;
            continue;
        }
        plain.push(ch);
        index += ch.len_utf8();
    }
    flush_plain(&mut plain, bold, spans);
}

fn parse_inline(text: &str) -> Vec<NoteSpan> {
    let mut spans = Vec::new();
    parse_inline_into(text, false, &mut spans);
    spans
}

fn truncate_spans(mut spans: Vec<NoteSpan>) -> Vec<NoteSpan> {
    let total = spans
        .iter()
        .map(|span| span.text.chars().count())
        .sum::<usize>();
    if total <= MAX_NOTE_CHARS {
        return spans;
    }
    let mut out = Vec::new();
    let mut remaining = MAX_NOTE_CHARS;
    let mut last_bold = false;
    let mut last_code = false;
    for span in spans.drain(..) {
        if remaining == 0 {
            break;
        }
        let count = span.text.chars().count();
        last_bold = span.bold;
        last_code = span.code;
        if count <= remaining {
            push_span(&mut out, &span.text, span.bold, span.code);
            remaining -= count;
        } else {
            let clipped = span.text.chars().take(remaining).collect::<String>();
            push_span(&mut out, &clipped, span.bold, span.code);
            break;
        }
    }
    if !out.last().is_some_and(|span| span.text.ends_with('…')) {
        push_span(&mut out, "…", last_bold, last_code);
    }
    out
}

fn parse_heading(trimmed: &str) -> Option<(u8, String)> {
    let hashes = trimmed.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    let title = rest.trim();
    if title.is_empty() {
        None
    } else {
        Some((hashes as u8, title.to_owned()))
    }
}

fn parse_list_marker(line: &str) -> Option<(usize, bool, String)> {
    let indent = line
        .chars()
        .take_while(|ch| matches!(ch, ' ' | '\t'))
        .map(|ch| if ch == '\t' { 4 } else { 1 })
        .sum::<usize>();
    let rest = line.trim_start_matches([' ', '\t']);
    let (ordered, content) = if let Some(content) = ["- ", "* ", "+ ", "• "]
        .iter()
        .find_map(|marker| rest.strip_prefix(marker))
    {
        (false, content)
    } else {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let after = &rest[digits..];
        let content = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))?;
        (true, content)
    };
    Some((indent, ordered, content.trim_end().to_owned()))
}

fn is_ignored_note_line(trimmed: &str) -> bool {
    matches!(trimmed, "---" | "***" | "___") || trimmed.starts_with("<!--")
}

fn strip_code_fences_and_comments(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut in_comment = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if let Some((marker, length)) = fence {
            let closing = trimmed.chars().all(|ch| ch == marker)
                && trimmed.chars().count() >= length;
            if closing {
                fence = None;
            }
            lines.push(String::new());
            continue;
        }
        if in_comment {
            if trimmed.contains("-->") {
                in_comment = false;
            }
            lines.push(String::new());
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let marker = trimmed.chars().next().unwrap_or('`');
            let length = trimmed.chars().take_while(|ch| *ch == marker).count();
            if length >= 3 {
                fence = Some((marker, length));
                lines.push(String::new());
                continue;
            }
        }
        if trimmed.starts_with("<!--") {
            if !trimmed.contains("-->") {
                in_comment = true;
            }
            lines.push(String::new());
            continue;
        }
        lines.push(raw.to_owned());
    }
    lines
}

struct FlatListItem {
    indent: usize,
    ordered: bool,
    content: String,
}

fn build_note_list(
    flat: &[FlatListItem],
    position: &mut usize,
    base_indent: usize,
    ordered: bool,
    depth: u8,
) -> NoteList {
    let mut items: Vec<NoteListItem> = Vec::new();
    while *position < flat.len() {
        let current = &flat[*position];
        if current.indent < base_indent {
            break;
        }
        if current.indent > base_indent {
            if depth < MAX_LIST_DEPTH && !items.is_empty() {
                let child_ordered = current.ordered;
                let child_indent = current.indent;
                let child = build_note_list(
                    flat,
                    position,
                    child_indent,
                    child_ordered,
                    depth.saturating_add(1),
                );
                if !child.items.is_empty()
                    && let Some(last) = items.last_mut()
                {
                    last.children.push(child);
                }
                continue;
            }
            let spans = truncate_spans(parse_inline(&current.content));
            items.push(NoteListItem {
                spans,
                children: Vec::new(),
            });
            *position += 1;
            continue;
        }
        if current.ordered != ordered {
            break;
        }
        let spans = truncate_spans(parse_inline(&current.content));
        items.push(NoteListItem {
            spans,
            children: Vec::new(),
        });
        *position += 1;
    }
    NoteList { ordered, items }
}

fn looks_like_markdown_block(text: &str) -> bool {
    text.lines().any(|line| {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return false;
        }
        parse_heading(trimmed).is_some()
            || parse_list_marker(line).is_some()
            || trimmed.starts_with("```")
            || trimmed.starts_with("~~~")
            || trimmed.starts_with("<!--")
            || matches!(trimmed, "---" | "***" | "___")
    })
}

/// 把 Release 正文（Markdown 文本）解析成保留层级与行内样式的更新说明。
pub fn parse_notes_text(text: &str) -> NoteDocument {
    let lines = strip_code_fences_and_comments(text);
    let mut blocks = Vec::new();
    let mut item_budget = MAX_NOTE_ITEMS;
    let mut index = 0usize;
    while index < lines.len() && blocks.len() < MAX_NOTE_BLOCKS {
        let raw = lines[index].as_str();
        let trimmed = raw.trim();
        if trimmed.is_empty() || is_ignored_note_line(trimmed) {
            index += 1;
            continue;
        }
        if let Some((level, title)) = parse_heading(trimmed) {
            let spans = truncate_spans(parse_inline(&title));
            if !spans.is_empty() {
                blocks.push(NoteBlock::Heading { level, spans });
            }
            index += 1;
            continue;
        }
        if parse_list_marker(raw).is_some() {
            let mut flat = Vec::new();
            let mut cursor = index;
            while cursor < lines.len() {
                let line = lines[cursor].as_str();
                let line_trimmed = line.trim();
                if line_trimmed.is_empty() {
                    let mut lookahead = cursor + 1;
                    while lookahead < lines.len() && lines[lookahead].trim().is_empty() {
                        lookahead += 1;
                    }
                    if lookahead < lines.len()
                        && parse_list_marker(&lines[lookahead]).is_some()
                    {
                        cursor = lookahead;
                        continue;
                    }
                    break;
                }
                if is_ignored_note_line(line_trimmed) || parse_heading(line_trimmed).is_some() {
                    break;
                }
                if let Some((indent, ordered, content)) = parse_list_marker(line) {
                    if item_budget > 0 {
                        flat.push(FlatListItem {
                            indent,
                            ordered,
                            content,
                        });
                        item_budget -= 1;
                    }
                    cursor += 1;
                    continue;
                }
                if let Some(last) = flat.last_mut() {
                    if !line_trimmed.is_empty() {
                        if !last.content.is_empty() {
                            last.content.push(' ');
                        }
                        last.content.push_str(line_trimmed);
                    }
                    cursor += 1;
                    continue;
                }
                break;
            }
            let mut position = 0usize;
            while position < flat.len() && blocks.len() < MAX_NOTE_BLOCKS {
                let before = position;
                let base_indent = flat[position].indent;
                let ordered = flat[position].ordered;
                let list = build_note_list(&flat, &mut position, base_indent, ordered, 0);
                if !list.items.is_empty() {
                    blocks.push(NoteBlock::List {
                        ordered,
                        items: list.items,
                    });
                }
                if position == before {
                    position += 1;
                }
            }
            index = cursor.max(index + 1);
            continue;
        }
        let mut paragraph = String::new();
        while index < lines.len() {
            let line = lines[index].as_str();
            let line_trimmed = line.trim();
            if line_trimmed.is_empty()
                || is_ignored_note_line(line_trimmed)
                || parse_heading(line_trimmed).is_some()
                || parse_list_marker(line).is_some()
            {
                break;
            }
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(line_trimmed);
            index += 1;
        }
        let spans = truncate_spans(parse_inline(&paragraph));
        if !spans.is_empty() {
            blocks.push(NoteBlock::Paragraph { spans });
        }
    }
    NoteDocument { blocks }
}

fn parse_notes_value(value: Option<&Value>) -> NoteDocument {
    match value {
        Some(Value::Array(items)) => {
            let texts = items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if texts.iter().any(|line| looks_like_markdown_block(line)) {
                parse_notes_text(&texts.join("\n"))
            } else {
                NoteDocument::from_legacy_notes(&texts)
            }
        }
        Some(Value::String(text)) => parse_notes_text(text),
        _ => NoteDocument::default(),
    }
}

fn parse_size_value(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn validate_release_url(raw: &str) -> Result<String, UpdateError> {
    let url = raw.trim();
    parse_allowed_https_url(url)?;
    Ok(url.to_owned())
}

/// 解析静态清单 `latest.json`。
pub fn parse_latest_manifest(text: &str) -> Result<ReleaseInfo, UpdateError> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| UpdateError::Parse(error.to_string()))?;
    let Some(object) = value.as_object() else {
        return Err(UpdateError::InvalidManifest("顶层不是对象".to_owned()));
    };
    let version_raw = object
        .get("version")
        .and_then(Value::as_str)
        .ok_or_else(|| UpdateError::InvalidManifest("缺少 version".to_owned()))?;
    let version = normalize_version(version_raw)
        .ok_or_else(|| UpdateError::InvalidManifest(format!("无法解析 version：{version_raw}")))?;
    let url_raw = object
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| UpdateError::InvalidManifest("缺少 url".to_owned()))?;
    let url = validate_release_url(url_raw)?;
    let size = parse_size_value(object.get("size"))
        .filter(|size| *size > 0)
        .ok_or_else(|| UpdateError::InvalidManifest("缺少有效的 size".to_owned()))?;
    if size > MAX_DOWNLOAD_BYTES {
        return Err(UpdateError::TooLarge(size));
    }
    let sha_raw = object
        .get("sha256")
        .and_then(Value::as_str)
        .ok_or(UpdateError::MissingSha256)?;
    let sha256 = normalize_sha256(sha_raw).ok_or(UpdateError::MissingSha256)?;
    let notes = parse_notes_value(object.get("notes"));
    let published_at = object
        .get("published_at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    Ok(ReleaseInfo {
        version,
        url,
        size,
        sha256,
        notes,
        published_at,
    })
}

/// 解析 GitHub API `/releases/latest` 响应。
pub fn parse_release_api(text: &str) -> Result<ApiRelease, UpdateError> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| UpdateError::Parse(error.to_string()))?;
    let Some(object) = value.as_object() else {
        return Err(UpdateError::InvalidManifest("API 响应顶层不是对象".to_owned()));
    };
    let tag = object
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or_else(|| UpdateError::InvalidManifest("缺少 tag_name".to_owned()))?;
    let version = normalize_version(tag)
        .ok_or_else(|| UpdateError::InvalidManifest(format!("无法解析 tag_name：{tag}")))?;
    let notes = object
        .get("body")
        .and_then(Value::as_str)
        .map(parse_notes_text)
        .unwrap_or_default();
    let published_at = object
        .get("published_at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    let assets = object
        .get("assets")
        .and_then(Value::as_array)
        .ok_or_else(|| UpdateError::InvalidManifest("缺少 assets".to_owned()))?;
    let mut exe: Option<(String, u64, Option<String>)> = None;
    let mut sums_url: Option<String> = None;
    for asset in assets {
        let Some(asset) = asset.as_object() else {
            continue;
        };
        let name = asset.get("name").and_then(Value::as_str).unwrap_or("");
        let url = asset
            .get("browser_download_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty());
        if name.eq_ignore_ascii_case(DOWNLOAD_ASSET_NAME) {
            let Some(url) = url else {
                return Err(UpdateError::InvalidManifest(
                    "VXE.exe 资产缺少 browser_download_url".to_owned(),
                ));
            };
            let size = parse_size_value(asset.get("size")).unwrap_or(0);
            if size == 0 {
                return Err(UpdateError::InvalidManifest(
                    "VXE.exe 资产缺少有效大小".to_owned(),
                ));
            }
            if size > MAX_DOWNLOAD_BYTES {
                return Err(UpdateError::TooLarge(size));
            }
            let digest = asset
                .get("digest")
                .and_then(Value::as_str)
                .and_then(normalize_sha256);
            exe = Some((url.to_owned(), size, digest));
        } else if name.eq_ignore_ascii_case(CHECKSUM_ASSET_NAME)
            && sums_url.is_none()
            && let Some(url) = url
            && parse_allowed_https_url(url).is_ok()
        {
            sums_url = Some(url.to_owned());
        }
    }
    let Some((url, size, digest_sha256)) = exe else {
        return Err(UpdateError::InvalidManifest(
            "Release 中未找到 VXE.exe 资产".to_owned(),
        ));
    };
    let url = validate_release_url(&url)?;
    Ok(ApiRelease {
        version,
        url,
        size,
        digest_sha256,
        sums_url,
        notes,
        published_at,
    })
}

/// 从 `SHA256SUMS.txt` 中找出目标资产的哈希。
pub fn parse_sha256sums(text: &str, asset_name: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(hash) = normalize_sha256(hash) else {
            continue;
        };
        let rest = parts.collect::<Vec<_>>().join(" ");
        let file = rest.trim().trim_start_matches('*');
        let basename = file
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(file)
            .trim();
        if basename.is_empty() || basename.eq_ignore_ascii_case(asset_name) {
            return Some(hash);
        }
    }
    None
}

/// 合并 API 解析结果与可选的 `SHA256SUMS.txt` 文本，生成可安装的发布信息。
pub fn resolve_api_release(
    api: ApiRelease,
    sums_text: Option<&str>,
) -> Result<ReleaseInfo, UpdateError> {
    let sha256 = api
        .digest_sha256
        .clone()
        .or_else(|| sums_text.and_then(|text| parse_sha256sums(text, DOWNLOAD_ASSET_NAME)))
        .ok_or(UpdateError::MissingSha256)?;
    if api.size > MAX_DOWNLOAD_BYTES {
        return Err(UpdateError::TooLarge(api.size));
    }
    Ok(ReleaseInfo {
        version: api.version,
        url: api.url,
        size: api.size,
        sha256,
        notes: api.notes,
        published_at: api.published_at,
    })
}

// ---------------------------------------------------------------------------
// 更新状态文件（exe 同目录 update-state.json）
// ---------------------------------------------------------------------------

fn default_schema() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LastCheck {
    pub current_version: String,
    pub latest_version: String,
    pub available: bool,
    pub checked_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingSuccess {
    pub from_version: String,
    pub to_version: String,
    #[serde(default)]
    pub notes: NoteDocument,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateStateFile {
    #[serde(default = "default_schema")]
    pub schema: u32,
    #[serde(default)]
    pub skipped_version: Option<String>,
    #[serde(default)]
    pub last_check: Option<LastCheck>,
    #[serde(default)]
    pub pending_success: Option<PendingSuccess>,
}

impl Default for UpdateStateFile {
    fn default() -> Self {
        Self {
            schema: default_schema(),
            skipped_version: None,
            last_check: None,
            pending_success: None,
        }
    }
}

impl UpdateStateFile {
    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join(UPDATE_STATE_NAME)
    }

    /// 读取状态文件；不存在或损坏时回到默认值（不覆盖磁盘上的原文件）。
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Self>(&text) {
                Ok(mut state) => {
                    if state.schema == 0 {
                        state.schema = default_schema();
                    }
                    state
                }
                Err(error) => {
                    eprintln!("[update] update-state.json 无法解析：{error}");
                    Self::default()
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                eprintln!("[update] 读取 update-state.json 失败：{error}");
                Self::default()
            }
        }
    }

    /// 原子写入（同目录临时文件 + rename）。
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = serde_json::to_string_pretty(self)
            .map_err(|error| io::Error::other(error.to_string()))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = temp_sibling(path);
        if let Err(error) = fs::write(&tmp, text.as_bytes()) {
            let _ = fs::remove_file(&tmp);
            return Err(error);
        }
        if let Err(error) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(error);
        }
        Ok(())
    }

    pub fn skip_version(&mut self, version: &str) {
        self.skipped_version = Some(
            normalize_version(version).unwrap_or_else(|| version.trim().to_owned()),
        );
    }

    pub fn is_skipped(&self, version: &str) -> bool {
        self.skipped_version
            .as_deref()
            .is_some_and(|skipped| versions_equal(skipped, version))
    }

    pub fn record_check(
        &mut self,
        current_version: &str,
        latest_version: &str,
        available: bool,
        checked_at: u64,
    ) {
        self.last_check = Some(LastCheck {
            current_version: current_version.to_owned(),
            latest_version: latest_version.to_owned(),
            available,
            checked_at,
        });
    }

    /// 取出待确认的更新成功记录；仅当目标版本等于当前运行版本时返回并清除。
    pub fn consume_pending_success(&mut self, current_version: &str) -> Option<PendingSuccess> {
        let pending = self.pending_success.take()?;
        if versions_equal(&pending.to_version, current_version) {
            Some(pending)
        } else {
            None
        }
    }
}

fn temp_sibling(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut name = path.as_os_str().to_owned();
    let seq = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    name.push(format!(".{}.{seq}.tmp", std::process::id()));
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vxe-update-{name}-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn plain(text: &str) -> NoteSpan {
        NoteSpan {
            text: text.to_owned(),
            bold: false,
            code: false,
        }
    }

    fn bold(text: &str) -> NoteSpan {
        NoteSpan {
            text: text.to_owned(),
            bold: true,
            code: false,
        }
    }

    fn code(text: &str) -> NoteSpan {
        NoteSpan {
            text: text.to_owned(),
            bold: false,
            code: true,
        }
    }

    fn item(spans: Vec<NoteSpan>) -> NoteListItem {
        NoteListItem {
            spans,
            children: Vec::new(),
        }
    }

    #[test]
    fn version_comparison_handles_v_prefix_numbers_and_prereleases() {
        assert_eq!(compare_versions("v3.7.4", "3.7.4"), Some(Ordering::Equal));
        assert_eq!(compare_versions("v3.7.4", "v3.7.5"), Some(Ordering::Less));
        assert_eq!(compare_versions("v3.10.0", "v3.9.9"), Some(Ordering::Greater));
        assert_eq!(compare_versions("3.7", "3.7.0"), Some(Ordering::Equal));
        assert_eq!(
            compare_versions("v3.7.5-beta1", "v3.7.5"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_versions("v3.7.5-beta1", "v3.7.5-beta2"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_versions("v3.7.5-beta10", "v3.7.5-beta2"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_versions("v3.7.5-rc1", "v3.7.5-beta1"),
            Some(Ordering::Greater)
        );
        assert_eq!(compare_versions("v3.7.5+build7", "v3.7.5"), Some(Ordering::Equal));
        assert_eq!(compare_versions("bogus", "v3.7.4"), None);
        assert_eq!(normalize_version(" 3.7.5 "), Some("v3.7.5".to_owned()));
        assert!(is_newer_version("v3.7.5", "v3.7.4"));
        assert!(!is_newer_version("v3.7.4", "v3.7.4"));
        assert!(!is_newer_version("v3.7.4-beta1", "v3.7.4"));
    }

    #[test]
    fn sha256_matches_known_vectors_and_streams_files() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let mut hasher = Sha256::new();
        for _ in 0..1000 {
            hasher.update(b"a");
        }
        assert_eq!(
            hex_encode(&hasher.finish()),
            sha256_hex(&vec![b'a'; 1000])
        );
        let dir = temp_dir("sha-file");
        let path = dir.join("payload.bin");
        let data: Vec<u8> = (0..200_000u32).map(|value| (value % 251) as u8).collect();
        fs::write(&path, &data).unwrap();
        assert_eq!(sha256_file_hex(&path).unwrap(), sha256_hex(&data));
        assert!(normalize_sha256("SHA256:ABCDEF").is_none());
        assert_eq!(
            normalize_sha256("SHA256:BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_owned())
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn url_whitelist_requires_https_known_host_and_port_443() {
        let url = parse_allowed_https_url(
            "https://github.com/xuexinxs/VXE/releases/download/v3.7.5/VXE.exe",
        )
        .unwrap();
        assert_eq!(url.host, "github.com");
        assert_eq!(url.port, 443);
        assert_eq!(url.path, "/xuexinxs/VXE/releases/download/v3.7.5/VXE.exe");
        assert!(parse_allowed_https_url("http://github.com/xuexinxs/VXE").is_err());
        assert!(parse_allowed_https_url("https://evil.example/VXE.exe").is_err());
        assert!(parse_allowed_https_url("https://github.com:8443/x").is_err());
        assert!(parse_allowed_https_url("https://user@github.com/x").is_err());
        assert!(parse_allowed_https_url("https://github.com.evil.example/x").is_err());
        assert!(parse_allowed_https_url("https://release-assets.githubusercontent.com/a?x=1").is_ok());
    }

    #[test]
    fn redirects_stay_inside_the_whitelist() {
        let current =
            parse_allowed_https_url("https://github.com/xuexinxs/VXE/releases/download/v3.7.5/VXE.exe")
                .unwrap();
        let redirect = resolve_redirect(
            &current,
            "https://release-assets.githubusercontent.com/github-production-release-asset/abc?sig=1",
        )
        .unwrap();
        assert_eq!(redirect.host, "release-assets.githubusercontent.com");
        assert_eq!(redirect.path, "/github-production-release-asset/abc?sig=1");
        let relative = resolve_redirect(&current, "/xuexinxs/VXE/releases/latest").unwrap();
        assert_eq!(relative.host, "github.com");
        assert_eq!(relative.path, "/xuexinxs/VXE/releases/latest");
        assert!(resolve_redirect(&current, "http://github.com/x").is_err());
        assert!(resolve_redirect(&current, "https://evil.example/x").is_err());
    }

    #[test]
    fn notes_markdown_preserves_headings_nested_lists_and_inline_styles() {
        let body = "## 修复设备\n\n### 设备\n\n- 海盗船：修复 `0x1F20` 回退，**不写入**配置。\n  - 子项 A\n  - 子项 B\n- 罗技：修复休眠\n\n## 使用\n\n下载 `VXE.exe` 运行即可。\n\n1. 退出旧版\n2. 重新打开\n";
        let doc = parse_notes_text(body);
        assert_eq!(
            doc.blocks,
            vec![
                NoteBlock::Heading {
                    level: 2,
                    spans: vec![plain("修复设备")],
                },
                NoteBlock::Heading {
                    level: 3,
                    spans: vec![plain("设备")],
                },
                NoteBlock::List {
                    ordered: false,
                    items: vec![
                        NoteListItem {
                            spans: vec![
                                plain("海盗船：修复 "),
                                code("0x1F20"),
                                plain(" 回退，"),
                                bold("不写入"),
                                plain("配置。"),
                            ],
                            children: vec![NoteList {
                                ordered: false,
                                items: vec![item(vec![plain("子项 A")]), item(vec![plain("子项 B")])],
                            }],
                        },
                        item(vec![plain("罗技：修复休眠")]),
                    ],
                },
                NoteBlock::Heading {
                    level: 2,
                    spans: vec![plain("使用")],
                },
                NoteBlock::Paragraph {
                    spans: vec![plain("下载 "), code("VXE.exe"), plain(" 运行即可。")],
                },
                NoteBlock::List {
                    ordered: true,
                    items: vec![item(vec![plain("退出旧版")]), item(vec![plain("重新打开")])],
                },
            ]
        );
    }

    #[test]
    fn latest_manifest_parses_notes_string_or_array_and_requires_sha256() {
        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let manifest = serde_json::json!({
            "version": "3.7.5",
            "url": "https://github.com/xuexinxs/VXE/releases/download/v3.7.5/VXE.exe",
            "size": 20_610_048u64,
            "sha256": sha,
            "notes": ["新增 A", "修复 B", "  "],
            "published_at": "2027-01-01T00:00:00Z"
        });
        let release = parse_latest_manifest(&manifest.to_string()).unwrap();
        assert_eq!(release.version, "v3.7.5");
        assert_eq!(release.size, 20_610_048);
        assert_eq!(release.sha256, sha);
        assert_eq!(
            release.notes,
            NoteDocument::from_legacy_notes(&["新增 A".to_owned(), "修复 B".to_owned()])
        );
        assert_eq!(release.published_at.as_deref(), Some("2027-01-01T00:00:00Z"));

        let markdown_array = serde_json::json!({
            "version": "v3.7.5",
            "url": "https://github.com/xuexinxs/VXE/releases/download/v3.7.5/VXE.exe",
            "size": 123,
            "sha256": sha,
            "notes": ["## 修复", "### 设备", "- 修复 `A`"]
        });
        let release = parse_latest_manifest(&markdown_array.to_string()).unwrap();
        assert_eq!(
            release.notes.blocks,
            vec![
                NoteBlock::Heading {
                    level: 2,
                    spans: vec![plain("修复")],
                },
                NoteBlock::Heading {
                    level: 3,
                    spans: vec![plain("设备")],
                },
                NoteBlock::List {
                    ordered: false,
                    items: vec![item(vec![plain("修复 "), code("A")])],
                },
            ]
        );

        let text_notes = serde_json::json!({
            "version": "v3.7.5",
            "url": "https://github.com/xuexinxs/VXE/releases/download/v3.7.5/VXE.exe",
            "size": 123,
            "sha256": format!("sha256:{sha}"),
            "notes": "1. 新增 A\n\n- 修复 B\n```\nignored\n```\n- 优化 C"
        });
        let release = parse_latest_manifest(&text_notes.to_string()).unwrap();
        assert_eq!(
            release.notes.blocks,
            vec![
                NoteBlock::List {
                    ordered: true,
                    items: vec![item(vec![plain("新增 A")])],
                },
                NoteBlock::List {
                    ordered: false,
                    items: vec![item(vec![plain("修复 B")]), item(vec![plain("优化 C")])],
                },
            ]
        );
        assert!(release.published_at.is_none());

        let mut missing_sha = manifest.clone();
        missing_sha.as_object_mut().unwrap().remove("sha256");
        assert_eq!(
            parse_latest_manifest(&missing_sha.to_string()),
            Err(UpdateError::MissingSha256)
        );
        let mut bad_url = manifest.clone();
        bad_url["url"] = serde_json::json!("http://github.com/xuexinxs/VXE");
        assert!(matches!(
            parse_latest_manifest(&bad_url.to_string()),
            Err(UpdateError::InvalidUrl(_))
        ));
        let broken = "{ not json";
        assert!(matches!(
            parse_latest_manifest(broken),
            Err(UpdateError::Parse(_))
        ));
    }

    #[test]
    fn api_release_uses_asset_digest_or_checksum_file() {
        let sha = "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1";
        let api = serde_json::json!({
            "tag_name": "v3.7.5",
            "body": "- 新增 A\n- 修复 B",
            "published_at": "2027-01-01T00:00:00Z",
            "assets": [
                {
                    "name": "VXE.exe",
                    "browser_download_url": "https://github.com/xuexinxs/VXE/releases/download/v3.7.5/VXE.exe",
                    "size": 4096,
                    "digest": format!("sha256:{sha}")
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/xuexinxs/VXE/releases/download/v3.7.5/SHA256SUMS.txt",
                    "size": 80
                }
            ]
        });
        let parsed = parse_release_api(&api.to_string()).unwrap();
        assert_eq!(parsed.version, "v3.7.5");
        assert_eq!(parsed.digest_sha256.as_deref(), Some(sha));
        assert_eq!(
            parsed.notes.blocks,
            vec![NoteBlock::List {
                ordered: false,
                items: vec![item(vec![plain("新增 A")]), item(vec![plain("修复 B")])],
            }]
        );
        let release = resolve_api_release(parsed, None).unwrap();
        assert_eq!(release.sha256, sha);

        let mut without_digest = api.clone();
        without_digest["assets"][0].as_object_mut().unwrap().remove("digest");
        let parsed = parse_release_api(&without_digest.to_string()).unwrap();
        assert!(parsed.digest_sha256.is_none());
        let sums = format!("{sha} *VXE.exe\n");
        let release = resolve_api_release(parsed, Some(&sums)).unwrap();
        assert_eq!(release.sha256, sha);

        let parsed = parse_release_api(&without_digest.to_string()).unwrap();
        assert_eq!(resolve_api_release(parsed, None), Err(UpdateError::MissingSha256));

        assert_eq!(
            parse_sha256sums(&format!("{sha}  dist/VXE.exe\n"), "VXE.exe").as_deref(),
            Some(sha)
        );
        assert!(parse_sha256sums("not a hash line", "VXE.exe").is_none());
    }

    #[test]
    fn state_file_persists_skip_last_check_and_pending_success() {
        let dir = temp_dir("state");
        let path = UpdateStateFile::path_in(&dir);
        let mut state = UpdateStateFile::default();
        assert!(!state.is_skipped("v3.7.5"));
        state.skip_version("3.7.5");
        assert!(state.is_skipped("v3.7.5"));
        state.record_check("v3.7.4", "v3.7.5", true, 12345);
        let rich_notes = parse_notes_text("## 修复设备\n\n### 设备\n\n- 新增 A\n  - 子项 B");
        state.pending_success = Some(PendingSuccess {
            from_version: "v3.7.4".to_owned(),
            to_version: "v3.7.5".to_owned(),
            notes: rich_notes.clone(),
        });
        state.save(&path).unwrap();

        let mut loaded = UpdateStateFile::load(&path);
        assert_eq!(loaded.skipped_version.as_deref(), Some("v3.7.5"));
        let last = loaded.last_check.clone().unwrap();
        assert_eq!(last.current_version, "v3.7.4");
        assert_eq!(last.latest_version, "v3.7.5");
        assert!(last.available);
        assert_eq!(last.checked_at, 12345);

        // 旧版本读取不会消费待确认记录。
        assert!(loaded.consume_pending_success("v3.7.4").is_none());
        loaded.pending_success = state.pending_success.clone();
        let pending = loaded.consume_pending_success("v3.7.5").unwrap();
        assert_eq!(pending.from_version, "v3.7.4");
        assert_eq!(pending.notes, rich_notes);
        assert!(loaded.pending_success.is_none());

        fs::write(&path, "{ corrupted").unwrap();
        let fallback = UpdateStateFile::load(&path);
        assert_eq!(fallback.schema, 1);
        assert!(fallback.skipped_version.is_none());
        let leftovers = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_state_flat_notes_still_load_as_bullet_list() {
        let legacy = serde_json::json!({
            "schema": 1,
            "pending_success": {
                "from_version": "v3.7.4",
                "to_version": "v3.7.5",
                "notes": ["新增 A", "修复 B"]
            }
        });
        let mut state: UpdateStateFile = serde_json::from_value(legacy).unwrap();
        let pending = state.consume_pending_success("v3.7.5").unwrap();
        assert_eq!(
            pending.notes,
            NoteDocument::from_legacy_notes(&["新增 A".to_owned(), "修复 B".to_owned()])
        );
        assert!(state.pending_success.is_none());
    }
}
