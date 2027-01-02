//! 设备库（VXE-设备库）数据层。
//!
//! 内置型号由 [`crate::battery::profiles::load`] + [`crate::battery::models::load`]
//! 生成（外置 `device_profiles` 自动生效），再合并各通道模块导出的具名通用型号
//! （[`NamedChannelModel`]，由 `vxe-win` 统一聚合）。品牌归一、排序、计数、搜索文本、
//! 命中原因、5 行截断 / 按品牌展开与两列分配都在这里完成，界面层只负责绘制。

mod pinyin;

use std::collections::{HashMap, HashSet};

use crate::battery::models::{self, Model};
use crate::battery::profiles::{KnownId, Profile};
use crate::ui_logic::display_label;

/// 每张品牌卡最多直接露出的型号行数。
pub const CARD_LIMIT: usize = 5;
/// 品牌卡头部高度（设计 px）。
pub const BRAND_HEAD_H: f32 = 34.0;
/// 型号列表上下内边距（设计 px）。
pub const LIST_PAD_Y: f32 = 4.0;
/// 型号名一行的高度（设计 px）。
pub const ROW_LINE_H: f32 = 17.0;
/// 型号行上下内边距（设计 px）。
pub const ROW_PAD_Y: f32 = 5.0;
/// 命中原因行高度（设计 px）。
pub const WHY_H: f32 = 15.0;
/// 品牌卡底部「展开全部 N 项 / 收起」按钮行高度（设计 px）。
///
/// 沿用原滚动提示的高度，折叠时仍可保留卡内滚动。
pub const SCROLL_HINT_H: f32 = 24.0;
/// 品牌卡上下边框总高（设计 px）。
pub const CARD_BORDER_H: f32 = 2.0;
/// 同列两张品牌卡之间的间距（设计 px）。
pub const CARD_GAP: f32 = 12.0;

// ---------------------------------------------------------------------------
// Categories
// ---------------------------------------------------------------------------

/// 设备类别（与型号目录 `icon` 字段对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeviceKind {
    Mouse,
    Keyboard,
    Headset,
    Gamepad,
}

impl DeviceKind {
    /// 全部分类，按标签顺序。
    pub const ALL: [DeviceKind; 4] = [
        DeviceKind::Mouse,
        DeviceKind::Keyboard,
        DeviceKind::Headset,
        DeviceKind::Gamepad,
    ];

    /// 型号目录的 `icon` 字符串 → 类别（未知回退鼠标，与目录默认一致）。
    pub fn from_icon(icon: &str) -> Self {
        match icon.trim().to_ascii_lowercase().as_str() {
            "keyboard" => DeviceKind::Keyboard,
            "headset" | "earbuds" => DeviceKind::Headset,
            "gamepad" => DeviceKind::Gamepad,
            _ => DeviceKind::Mouse,
        }
    }

    /// 类别标签。
    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::Mouse => "鼠标",
            DeviceKind::Keyboard => "键盘",
            DeviceKind::Headset => "耳机",
            DeviceKind::Gamepad => "手柄",
        }
    }

    fn index(self) -> usize {
        match self {
            DeviceKind::Mouse => 0,
            DeviceKind::Keyboard => 1,
            DeviceKind::Headset => 2,
            DeviceKind::Gamepad => 3,
        }
    }
}

/// 顶部分类标签。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibraryTab {
    All,
    Mouse,
    Keyboard,
    Headset,
    Gamepad,
}

impl LibraryTab {
    /// 全部标签，按界面顺序。
    pub const ALL: [LibraryTab; 5] = [
        LibraryTab::All,
        LibraryTab::Mouse,
        LibraryTab::Keyboard,
        LibraryTab::Headset,
        LibraryTab::Gamepad,
    ];

    /// 对应的设备类别（`All` 为 `None`）。
    pub fn kind(self) -> Option<DeviceKind> {
        match self {
            LibraryTab::All => None,
            LibraryTab::Mouse => Some(DeviceKind::Mouse),
            LibraryTab::Keyboard => Some(DeviceKind::Keyboard),
            LibraryTab::Headset => Some(DeviceKind::Headset),
            LibraryTab::Gamepad => Some(DeviceKind::Gamepad),
        }
    }

    /// 标签文案。
    pub fn label(self) -> &'static str {
        self.kind().map_or("全部", DeviceKind::label)
    }

    /// 是否包含该类别。
    pub fn matches(self, kind: DeviceKind) -> bool {
        self.kind().is_none_or(|selected| selected == kind)
    }

    fn slot(self) -> Option<usize> {
        let kind = self.kind()?;
        Some(1 + DeviceKind::ALL.iter().position(|k| *k == kind).unwrap_or(0))
    }
}

// ---------------------------------------------------------------------------
// Named generic channel models
// ---------------------------------------------------------------------------

/// 通道模块导出的具名通用型号（例如 HID++ 电压曲线耳机、RFCOMM Galaxy Buds）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedChannelModel {
    /// 显示名，如 `罗技 Logitech G733 耳机（HID++）`。
    pub label: String,
    /// 品牌（`normalize_brand` 会统一重复写法）。
    pub vendor: String,
    /// 设备类别。
    pub kind: DeviceKind,
    /// 连接方式标签（`2.4G` / `USB` / `蓝牙`）。
    pub link: String,
    /// `VID:PID` 列表（大写，如 `046D:0AFE`）；无 VID/PID 的通道留空。
    pub ids: Vec<String>,
    /// 搜索关键词。
    pub keywords: String,
    /// 通道协议 id（`hidpp` / `rfcomm` / `serial` / `hidbatt` / `bleadv`）。
    pub protocol: String,
}

impl NamedChannelModel {
    /// 构造一条具名通用通道型号。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        label: impl Into<String>,
        vendor: impl Into<String>,
        kind: DeviceKind,
        link: impl Into<String>,
        ids: Vec<String>,
        keywords: impl Into<String>,
        protocol: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            vendor: vendor.into(),
            kind,
            link: link.into(),
            ids,
            keywords: keywords.into(),
            protocol: protocol.into(),
        }
    }
}

// ---------------------------------------------------------------------------
// Catalog
// ---------------------------------------------------------------------------

/// 设备库的一条型号记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryEntry {
    pub label: String,
    /// 归一后的品牌名，也是品牌卡分组键。
    pub brand: String,
    pub kind: DeviceKind,
    /// 连接方式标签。
    pub link: String,
    /// `VID:PID` 列表。
    pub ids: Vec<String>,
    pub keywords: String,
    /// 协议 / 通道 id。
    pub protocol: String,
    /// 是否来自具名通用通道（副标题里的「K 项通用通道」）。
    pub generic: bool,
    /// 小写搜索文本：品牌 + 型号 + 关键词 + VID:PID + 连接方式 + 协议。
    pub haystack: String,
}

impl LibraryEntry {
    /// 多词 AND、不区分大小写匹配。
    pub fn matches(&self, tokens: &[String]) -> bool {
        tokens.iter().all(|token| self.haystack.contains(token.as_str()))
    }

    /// 搜索命中原因行（VID:PID / 关键词 / 协议 / 通信方式）。
    ///
    /// 型号名或品牌名本身命中时不显示原因行。
    pub fn why_reason(&self, tokens: &[String]) -> Option<WhyReason> {
        if tokens.is_empty() {
            return None;
        }
        let label_lower = self.label.to_lowercase();
        let brand_lower = self.brand.to_lowercase();
        if tokens
            .iter()
            .any(|token| label_lower.contains(token.as_str()) || brand_lower.contains(token.as_str()))
        {
            return None;
        }
        let id_hits: Vec<&str> = self
            .ids
            .iter()
            .filter(|id| {
                let lower = id.to_lowercase();
                tokens.iter().any(|token| lower.contains(token.as_str()))
            })
            .map(String::as_str)
            .collect();
        if !id_hits.is_empty() {
            return Some(WhyReason::Vids(id_hits.join(" / ")));
        }
        let keywords_lower = self.keywords.to_lowercase();
        if !self.keywords.is_empty()
            && tokens.iter().any(|token| keywords_lower.contains(token.as_str()))
        {
            return Some(WhyReason::Keywords(snippet(&self.keywords, tokens, 46)));
        }
        let protocol_lower = self.protocol.to_lowercase();
        if !self.protocol.is_empty()
            && tokens
                .iter()
                .any(|token| protocol_lower.contains(token.as_str()))
        {
            return Some(WhyReason::Protocol(self.protocol.clone()));
        }
        let link_lower = self.link.to_lowercase();
        if !self.link.is_empty()
            && tokens.iter().any(|token| link_lower.contains(token.as_str()))
        {
            return Some(WhyReason::Link(self.link.clone()));
        }
        None
    }
}

/// 设备库目录：内置协议型号 + 具名通用通道。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryCatalog {
    /// 全部条目，已按「品牌 → 类别 → 型号名」排好序。
    pub entries: Vec<LibraryEntry>,
    /// 品牌显示顺序（去重）。
    pub brands: Vec<String>,
    /// 内置型号数（M）。
    pub builtin_models: usize,
    /// 具名通用通道数（K）。
    pub generic_models: usize,
    /// 内置协议数（P）。
    pub protocols: usize,
}

impl LibraryCatalog {
    /// 条目总数（N = M + K）。
    pub fn total(&self) -> usize {
        self.entries.len()
    }
}

/// 品牌重复写法归一（`None` 之外的原样返回，空名归入「其他」）。
pub fn normalize_brand(vendor: &str) -> String {
    let trimmed = vendor.trim();
    let mapped = match trimmed {
        "AJAZZ" => "黑爵 AJAZZ",
        "Audeze" => "奥帝兹 Audeze",
        "EWEADN" => "前行者 EWEADN",
        "Jabra" => "捷波朗 Jabra",
        "Turtle Beach" => "乌龟海岸 Turtle Beach",
        "Valkyrie" => "瓦尔基里 Valkyrie",
        "Lofree" => "洛斐 Lofree",
        "MpandaMouse" => "玄熊猫 MpandaMouse",
        "奥丁（俗称）Glorious" => "奥丁 Glorious",
        "联想" => "联想 Lenovo",
        "凌豹 Lingbao" => "凌豹 LEOBOG",
        "MonsGeek" => "魔极客 MonsGeek",
        "EPOS" => "音珀 EPOS",
        "京东京造" => "京东京造 J.ZAO",
        "多彩 / 英菲克" => "多彩 DELUX / 英菲克 Inphic",
        "联想 拯救者" => "联想拯救者 Lenovo Legion",
        "RIDLAG" => "赴极 RIDLAG",
        "IROK" => "艾石头 IROK",
        "WOB" => "WOB / PMO",
        "PMO" => "WOB / PMO",
        "VGN / Fantech" => "VGN",
        "Royal Kludge" => "Royal Kludge / Bytech",
        "MelGeek" => "蜜氪 MelGeek",
        "VXE" => "威界 VXE",
        _ => trimmed,
    };
    if mapped.is_empty() {
        "其他".to_owned()
    } else {
        mapped.to_owned()
    }
}

/// 汇总目录：`profiles` 由 `profiles::load(&dirs)` 得到（内置 + 外置），
/// `named` 为通道模块导出的具名通用型号。
pub fn collect(profiles: &HashMap<String, Profile>, named: &[NamedChannelModel]) -> LibraryCatalog {
    let models = models::load(profiles);
    let builtin_models = models.len();
    let mut keyed: Vec<(String, usize, String, String, LibraryEntry)> =
        Vec::with_capacity(builtin_models + named.len());
    for (id, model) in &models {
        let entry = entry_from_model(model);
        let brand_key = brand_sort_key(&entry.brand);
        let label_key = sort_key(&entry.label);
        keyed.push((
            brand_key,
            entry.kind.index(),
            label_key,
            id.clone(),
            entry,
        ));
    }
    for extra in named {
        let entry = entry_from_named(extra);
        let brand_key = brand_sort_key(&entry.brand);
        let label_key = sort_key(&entry.label);
        let id = entry.protocol.clone();
        keyed.push((brand_key, entry.kind.index(), label_key, id, entry));
    }
    keyed.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    let mut brands: Vec<String> = Vec::new();
    let mut entries = Vec::with_capacity(keyed.len());
    for (_, _, _, _, entry) in keyed {
        if brands.last().map(String::as_str) != Some(entry.brand.as_str()) {
            brands.push(entry.brand.clone());
        }
        entries.push(entry);
    }
    LibraryCatalog {
        entries,
        brands,
        builtin_models,
        generic_models: named.len(),
        protocols: profiles.len(),
    }
}

fn display_keywords(keywords: &str, raw_label: &str, displayed: &str) -> String {
    if displayed == raw_label || raw_label.is_empty() {
        keywords.trim().to_owned()
    } else if keywords.trim().is_empty() {
        raw_label.to_owned()
    } else {
        format!("{} {raw_label}", keywords.trim())
    }
}

fn entry_from_model(model: &Model) -> LibraryEntry {
    let brand = normalize_brand(&model.vendor);
    let kind = DeviceKind::from_icon(&model.icon);
    let link = if model.link.trim().is_empty() {
        "2.4G".to_owned()
    } else {
        model.link.trim().to_owned()
    };
    let ids = entry_ids(&model.known_ids);
    let raw_label = model.label.trim();
    let label = display_label(raw_label);
    let keywords = display_keywords(model.keywords.trim(), raw_label, &label);
    let protocol = model.profile.trim().to_owned();
    let haystack = build_haystack(&brand, &label, &keywords, &ids, &link, &protocol);
    LibraryEntry {
        label,
        brand,
        kind,
        link,
        ids,
        keywords,
        protocol,
        generic: false,
        haystack,
    }
}

fn entry_from_named(extra: &NamedChannelModel) -> LibraryEntry {
    let brand = normalize_brand(&extra.vendor);
    let link = extra.link.trim().to_owned();
    let raw_label = extra.label.trim();
    let label = display_label(raw_label);
    let keywords = display_keywords(extra.keywords.trim(), raw_label, &label);
    let protocol = extra.protocol.trim().to_owned();
    let ids: Vec<String> = extra
        .ids
        .iter()
        .map(|id| id.trim().to_uppercase())
        .filter(|id| !id.is_empty())
        .collect();
    let haystack = build_haystack(&brand, &label, &keywords, &ids, &link, &protocol);
    LibraryEntry {
        label,
        brand,
        kind: extra.kind,
        link,
        ids,
        keywords,
        protocol,
        generic: true,
        haystack,
    }
}

fn entry_ids(known: &[KnownId]) -> Vec<String> {
    let mut ids = Vec::new();
    for item in known {
        let vid = item.vid.trim().to_uppercase();
        if vid.is_empty() {
            continue;
        }
        for pid in [item.pid.as_str(), item.wired_pid.as_str()] {
            let pid = pid.trim().to_uppercase();
            if pid.is_empty() {
                continue;
            }
            let pair = format!("{vid}:{pid}");
            if !ids.contains(&pair) {
                ids.push(pair);
            }
        }
    }
    ids
}

fn build_haystack(
    brand: &str,
    label: &str,
    keywords: &str,
    ids: &[String],
    link: &str,
    protocol: &str,
) -> String {
    format!(
        "{} {} {} {} {} {}",
        brand,
        label,
        keywords,
        ids.join(" "),
        link,
        protocol
    )
    .to_lowercase()
}

// ---------------------------------------------------------------------------
// Search helpers
// ---------------------------------------------------------------------------

/// 搜索词切分：小写、全角冒号归一、空白分隔（多词 AND）。
pub fn parse_tokens(query: &str) -> Vec<String> {
    query
        .replace('：', ":")
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// 把文本按命中词切成 `(片段, 是否命中)` 段，供界面高亮。
pub fn highlight_segments(text: &str, tokens: &[String]) -> Vec<(String, bool)> {
    let lower = text.to_lowercase();
    if tokens.is_empty() || lower.len() != text.len() {
        return vec![(text.to_owned(), false)];
    }
    let mut ordered: Vec<&String> = tokens.iter().filter(|t| !t.is_empty()).collect();
    ordered.sort_by_key(|t| std::cmp::Reverse(t.len()));
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut last = 0usize;
    let mut pos = 0usize;
    while pos <= lower.len() && pos < lower.len() {
        let mut best: Option<(usize, usize)> = None;
        for token in &ordered {
            let Some(rel) = lower[pos..].find(token.as_str()) else {
                continue;
            };
            let idx = pos + rel;
            let hit_len = token.len();
            if !text.is_char_boundary(idx) || !text.is_char_boundary(idx + hit_len) {
                continue;
            }
            let better = match best {
                None => true,
                Some((best_idx, best_len)) => {
                    idx < best_idx || (idx == best_idx && hit_len > best_len)
                }
            };
            if better {
                best = Some((idx, hit_len));
            }
        }
        let Some((idx, hit_len)) = best else { break };
        if idx > last {
            out.push((text[last..idx].to_owned(), false));
        }
        out.push((text[idx..idx + hit_len].to_owned(), true));
        last = idx + hit_len;
        pos = last;
    }
    if last < text.len() {
        out.push((text[last..].to_owned(), false));
    }
    if out.is_empty() {
        out.push((text.to_owned(), false));
    }
    out
}

fn snippet(text: &str, tokens: &[String], max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_owned();
    }
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        return chars.into_iter().take(max_chars).collect();
    }
    let mut byte_idx: Option<usize> = None;
    for token in tokens {
        if let Some(found) = lower.find(token.as_str()) {
            if byte_idx.is_none_or(|current| found < current) {
                byte_idx = Some(found);
            }
        }
    }
    let Some(byte_idx) = byte_idx else {
        return chars.into_iter().take(max_chars).collect();
    };
    let char_idx = text[..byte_idx].chars().count();
    let start = char_idx.saturating_sub(12).min(chars.len() - max_chars);
    let end = (start + max_chars).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&chars[start..end]);
    if end < chars.len() {
        out.push('…');
    }
    out
}

/// 搜索命中原因（显示在型号名下方的一行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WhyReason {
    /// `VID:PID xxx`
    Vids(String),
    /// `关键词：…`
    Keywords(String),
    /// `协议：xxx`
    Protocol(String),
    /// `通信方式：xxx`
    Link(String),
}

impl WhyReason {
    /// 前缀文案。
    pub fn prefix(&self) -> &'static str {
        match self {
            WhyReason::Vids(_) => "VID:PID ",
            WhyReason::Keywords(_) => "关键词：",
            WhyReason::Protocol(_) => "协议：",
            WhyReason::Link(_) => "通信方式：",
        }
    }

    /// 内容文本。
    pub fn text(&self) -> &str {
        match self {
            WhyReason::Vids(text)
            | WhyReason::Keywords(text)
            | WhyReason::Protocol(text)
            | WhyReason::Link(text) => text,
        }
    }
}

// ---------------------------------------------------------------------------
// Sorting (pure, deterministic pinyin order)
// ---------------------------------------------------------------------------

fn is_han(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x9FFF)
}

fn is_wide(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..
    )
}

/// 排序键：汉字按拼音（含声调数字，逐字成词，避免 `ke zhi` / `ke chuang`
/// 这类跨字比较）；空白最低；拉丁字母与数字在后，均在汉字之后。
fn sort_key(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for c in text.chars() {
        if is_han(c) {
            match pinyin::pinyin(c) {
                Some(syllable) => {
                    out.push('1');
                    out.push_str(syllable);
                }
                None => out.push_str("1zzzzzz"),
            }
            out.push(' ');
        } else if c.is_whitespace() {
            out.push('0');
            out.push(' ');
        } else {
            out.push('2');
            for lower in c.to_lowercase() {
                out.push(lower);
            }
            out.push(' ');
        }
    }
    out
}

fn brand_sort_key(brand: &str) -> String {
    if brand == "其他" {
        return "9".to_owned();
    }
    let first = brand.chars().next().unwrap_or(' ');
    let class = if first.is_ascii_digit() {
        '0'
    } else if is_han(first) {
        '1'
    } else {
        '2'
    };
    let mut key = String::with_capacity(brand.len() * 3 + 1);
    key.push(class);
    key.push_str(&sort_key(brand));
    key
}

// ---------------------------------------------------------------------------
// Layout (5-row clamp + balanced two columns)
// ---------------------------------------------------------------------------

/// 估算型号名在给定宽度内折成几行（1–2 行）。
///
/// `capacity_em` = 型号名可用宽度 ÷ 字号（单位 em）。中文 1em、空格 0.3em、
/// 大写/数字 0.62em、其余 ASCII 0.55em；估算偏保守，界面按估算行数固定行高。
pub fn label_lines(label: &str, capacity_em: f32) -> usize {
    if capacity_em.is_nan() || capacity_em <= 0.0 {
        return 1;
    }
    let units: f32 = label
        .chars()
        .map(|c| {
            if c.is_whitespace() {
                0.3
            } else if is_wide(c) {
                1.0
            } else if c.is_ascii_uppercase() || c.is_ascii_digit() {
                0.62
            } else {
                0.55
            }
        })
        .sum();
    ((units / capacity_em).ceil() as usize).clamp(1, 2)
}

/// 单行型号高度：上下内边距 + 行数 × 行高 + 可选原因行。
pub fn row_height(lines: usize, has_why: bool) -> f32 {
    ROW_PAD_Y * 2.0 + lines as f32 * ROW_LINE_H + if has_why { WHY_H } else { 0.0 }
}

/// 一张品牌卡里的一个型号行。
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryRow {
    /// 指向 [`LibraryCatalog::entries`] 的下标。
    pub entry: usize,
    /// 型号名折行数（1–2）。
    pub lines: usize,
    /// 行高（设计 px）。
    pub height: f32,
    /// 搜索命中原因行。
    pub why: Option<WhyReason>,
}

/// 一张品牌卡。
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryCard {
    pub brand: String,
    /// 右上角计数：`N 款` 或搜索时的 `命中 / 总数 款`。
    pub count_text: String,
    pub rows: Vec<LibraryRow>,
    /// 是否超过 [`CARD_LIMIT`] 行（需要底部「展开全部 / 收起」按钮）。
    pub clamped: bool,
    /// 是否已展开显示全部行（仅 `clamped` 且该品牌在展开集合中时为 true）。
    pub expanded: bool,
    /// 折叠时隐藏的行数（展开或未截断时为 0）。
    pub remaining: usize,
    /// 列表视口高度（折叠截断时只含前 [`CARD_LIMIT`] 行）。
    pub list_height: f32,
    /// 列表内容总高度（折叠截断时包含全部行 + 顶部内边距，供卡内滚动夹取；
    /// 展开或未截断时等于 `list_height`）。
    pub content_height: f32,
    /// 整张卡高度（含头部、底部按钮行与边框）。
    pub height: f32,
    /// 底部按钮行高度（未截断为 0）。
    pub hint_height: f32,
}

/// 空状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryEmpty {
    pub text: String,
    /// 当前分类无结果但其它分类有：可跳到「全部」的匹配数。
    pub jump_all_count: Option<usize>,
    /// 是否显示「清空搜索」。
    pub clear_search: bool,
}

/// 一次查询的完整布局结果。
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryLayout {
    pub tokens: Vec<String>,
    pub tab: LibraryTab,
    /// `[全部, 鼠标, 键盘, 耳机, 手柄]` 的命中数（随搜索实时变化）。
    pub tab_counts: [usize; 5],
    /// 搜索框右侧计数文案：`共 N 款` / `找到 N 款` / `本类 N 款`。
    pub count_text: String,
    /// 计数为 0（计数胶囊用弱化样式）。
    pub count_zero: bool,
    /// 当前分类下的品牌卡（按目录顺序）。
    pub cards: Vec<LibraryCard>,
    /// 左列卡片数：`cards[..column_split]` 为左列，其余为右列。
    pub column_split: usize,
    /// 两列实际高度。
    pub column_heights: [f32; 2],
    /// 内容高度（两列较高者），供外层滚动夹取。
    pub content_height: f32,
    /// 无可见条目时的空状态。
    pub empty: Option<LibraryEmpty>,
}

impl LibraryCatalog {
    /// 计算一次查询布局：搜索 → 分类过滤 → 品牌分组 → 5 行截断 / 按品牌展开 → 两列分配。
    ///
    /// `expanded` 中的品牌若在当前结果里超过 [`CARD_LIMIT`] 行，则展开显示全部行；
    /// 搜索结果不足 [`CARD_LIMIT`] 行时不会出现多余的展开按钮。
    pub fn layout_with_expanded(
        &self,
        query: &str,
        tab: LibraryTab,
        label_capacity_em: f32,
        expanded: &HashSet<String>,
    ) -> LibraryLayout {
        let tokens = parse_tokens(query);
        let mut tab_counts = [0usize; 5];
        let mut matched: Vec<usize> = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if !entry.matches(&tokens) {
                continue;
            }
            matched.push(index);
            tab_counts[0] += 1;
            tab_counts[1 + entry.kind.index()] += 1;
        }
        let current_count = tab
            .slot()
            .map_or(tab_counts[0], |slot| tab_counts[slot]);
        let (count_text, count_zero) = if tokens.is_empty() {
            (format!("共 {} 款", self.total()), false)
        } else if tab == LibraryTab::All {
            (format!("找到 {} 款", tab_counts[0]), tab_counts[0] == 0)
        } else {
            (format!("本类 {} 款", current_count), current_count == 0)
        };

        let visible: Vec<usize> = matched
            .into_iter()
            .filter(|&index| tab.matches(self.entries[index].kind))
            .collect();
        if visible.is_empty() {
            let trimmed = query.trim();
            let empty = LibraryEmpty {
                text: if tokens.is_empty() {
                    "这个分类里暂时没有设备。".to_owned()
                } else if tab != LibraryTab::All && tab_counts[0] > 0 {
                    format!(
                        "当前分类「{}」中没有匹配“{}”的设备；全部设备中有 {} 款匹配。",
                        tab.label(),
                        trimmed,
                        tab_counts[0]
                    )
                } else {
                    format!(
                        "没有找到匹配“{}”的设备。可以试试品牌名、型号名的部分文字，或 VID:PID（如 373B:10C9）。",
                        trimmed
                    )
                },
                jump_all_count: (tab != LibraryTab::All && tab_counts[0] > 0)
                    .then_some(tab_counts[0]),
                clear_search: !tokens.is_empty(),
            };
            return LibraryLayout {
                tokens,
                tab,
                tab_counts,
                count_text,
                count_zero,
                cards: Vec::new(),
                column_split: 0,
                column_heights: [0.0; 2],
                content_height: 0.0,
                empty: Some(empty),
            };
        }

        let mut base_counts: HashMap<&str, usize> = HashMap::new();
        for entry in &self.entries {
            if tab.matches(entry.kind) {
                *base_counts.entry(entry.brand.as_str()).or_insert(0) += 1;
            }
        }

        let mut cards: Vec<LibraryCard> = Vec::new();
        let mut cursor = 0usize;
        while cursor < visible.len() {
            let brand = self.entries[visible[cursor]].brand.clone();
            let mut rows: Vec<LibraryRow> = Vec::new();
            while cursor < visible.len() && self.entries[visible[cursor]].brand == brand {
                let index = visible[cursor];
                let entry = &self.entries[index];
                let why = entry.why_reason(&tokens);
                let lines = label_lines(&entry.label, label_capacity_em);
                rows.push(LibraryRow {
                    entry: index,
                    lines,
                    height: row_height(lines, why.is_some()),
                    why,
                });
                cursor += 1;
            }
            let count = rows.len();
            let clamped = count > CARD_LIMIT;
            let expanded = clamped && expanded.contains(&brand);
            let remaining = if clamped && !expanded {
                count - CARD_LIMIT
            } else {
                0
            };
            let rows_total: f32 = rows.iter().map(|row| row.height).sum();
            let hint_height = if clamped { SCROLL_HINT_H } else { 0.0 };
            let (list_height, content_height) = if clamped && !expanded {
                (
                    LIST_PAD_Y + rows.iter().take(CARD_LIMIT).map(|row| row.height).sum::<f32>(),
                    LIST_PAD_Y + rows_total,
                )
            } else {
                let full = LIST_PAD_Y * 2.0 + rows_total;
                (full, full)
            };
            let height = BRAND_HEAD_H + list_height + hint_height + CARD_BORDER_H;
            let base = base_counts.get(brand.as_str()).copied().unwrap_or(count);
            let count_text = if !tokens.is_empty() && count < base {
                format!("{count} / {base} 款")
            } else {
                format!("{count} 款")
            };
            cards.push(LibraryCard {
                brand,
                count_text,
                rows,
                clamped,
                expanded,
                remaining,
                list_height,
                content_height,
                height,
                hint_height,
            });
        }

        let (column_split, column_heights) = split_two_columns(&cards);
        let content_height = column_heights[0].max(column_heights[1]);
        LibraryLayout {
            tokens,
            tab,
            tab_counts,
            count_text,
            count_zero,
            cards,
            column_split,
            column_heights,
            content_height,
            empty: None,
        }
    }
}

/// 按顺序把品牌卡切成两列，使两列总高尽量接近（列内卡片间有 [`CARD_GAP`]）。
pub fn split_two_columns(cards: &[LibraryCard]) -> (usize, [f32; 2]) {
    let n = cards.len();
    if n == 0 {
        return (0, [0.0, 0.0]);
    }
    let column_height = |slice: &[LibraryCard]| -> f32 {
        if slice.is_empty() {
            0.0
        } else {
            slice.iter().map(|card| card.height).sum::<f32>()
                + CARD_GAP * (slice.len() as f32 - 1.0)
        }
    };
    let mut best = (1usize, [column_height(&cards[..1]), column_height(&cards[1..])]);
    let mut best_diff = (best.1[0] - best.1[1]).abs();
    for split in 2..=n {
        let left = column_height(&cards[..split]);
        let right = column_height(&cards[split..]);
        let diff = (left - right).abs();
        if diff < best_diff - 0.01 {
            best_diff = diff;
            best = (split, [left, right]);
        }
    }
    best
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battery::profiles;

    fn builtin_profiles() -> HashMap<String, Profile> {
        let (profiles, errors) = profiles::load(&[]);
        assert!(errors.is_empty(), "builtin profiles should load cleanly");
        profiles
    }

    fn generic_fixture() -> Vec<NamedChannelModel> {
        vec![
            NamedChannelModel::new(
                "罗技 Logitech G733 耳机（HID++）",
                "罗技 Logitech",
                DeviceKind::Headset,
                "2.4G",
                vec!["046D:0AFE".to_owned(), "046D:0AB5".to_owned(), "046D:0B1F".to_owned()],
                "Logitech G733 HID++ 电压曲线 耳机",
                "hidpp",
            ),
            NamedChannelModel::new(
                "三星 Samsung Galaxy Buds2 耳机",
                "三星 Samsung",
                DeviceKind::Headset,
                "蓝牙",
                vec![],
                "Galaxy Buds2 Samsung RFCOMM 分路电量 耳机",
                "rfcomm",
            ),
        ]
    }

    fn collapsed_layout(
        catalog: &LibraryCatalog,
        query: &str,
        tab: LibraryTab,
    ) -> LibraryLayout {
        catalog.layout_with_expanded(query, tab, 24.8, &HashSet::new())
    }

    #[test]
    fn brand_aliases_fold_duplicates() {
        assert_eq!(normalize_brand("AJAZZ"), "黑爵 AJAZZ");
        assert_eq!(normalize_brand("WOB"), "WOB / PMO");
        assert_eq!(normalize_brand("PMO"), "WOB / PMO");
        assert_eq!(normalize_brand("VGN / Fantech"), "VGN");
        assert_eq!(normalize_brand("Royal Kludge"), "Royal Kludge / Bytech");
        assert_eq!(normalize_brand("凌豹 Lingbao"), "凌豹 LEOBOG");
        assert_eq!(normalize_brand("MonsGeek"), "魔极客 MonsGeek");
        assert_eq!(normalize_brand("RIDLAG"), "赴极 RIDLAG");
        assert_eq!(normalize_brand("IROK"), "艾石头 IROK");
        assert_eq!(normalize_brand("Lofree"), "洛斐 Lofree");
        assert_eq!(normalize_brand("MpandaMouse"), "玄熊猫 MpandaMouse");
        assert_eq!(normalize_brand("奥丁（俗称）Glorious"), "奥丁 Glorious");
        assert_eq!(normalize_brand("联想"), "联想 Lenovo");
        assert_eq!(normalize_brand("联想 拯救者"), "联想拯救者 Lenovo Legion");
        assert_eq!(normalize_brand("京东京造"), "京东京造 J.ZAO");
        assert_eq!(normalize_brand("多彩 / 英菲克"), "多彩 DELUX / 英菲克 Inphic");
        assert_eq!(normalize_brand("EPOS"), "音珀 EPOS");
        assert_eq!(normalize_brand("MelGeek"), "蜜氪 MelGeek");
        assert_eq!(normalize_brand("VXE"), "威界 VXE");
        assert_eq!(normalize_brand("  艾酷 Akko "), "艾酷 Akko");
        assert_eq!(normalize_brand(""), "其他");
    }

    #[test]
    fn plan19_new_models_have_bilingual_names_and_search() {
        let profiles = builtin_profiles();
        let catalog = collect(&profiles, &[]);
        let find = |label: &str| {
            catalog
                .entries
                .iter()
                .find(|entry| entry.label == label)
                .unwrap_or_else(|| panic!("缺少型号 {label}"))
        };
        let melgeek = find("蜜氪 MelGeek MADE90 PW 键盘");
        assert_eq!(melgeek.brand, "蜜氪 MelGeek");
        for query in ["蜜氪", "MelGeek", "MADE90", "3854:0303"] {
            assert!(
                melgeek.matches(&parse_tokens(query)),
                "蜜氪键盘应能按 {query} 搜索"
            );
        }
        let vxe = find("威界 VXE V87 2.4G 键盘");
        assert_eq!(vxe.brand, "威界 VXE");
        for query in ["威界", "VXE", "V87", "3554:FA09"] {
            assert!(
                vxe.matches(&parse_tokens(query)),
                "VXE V87 应能按 {query} 搜索"
            );
        }
        assert!(
            !catalog
                .brands
                .iter()
                .any(|brand| brand == "VXE" || brand == "MelGeek"),
            "中英文统一后不应出现拆分的 VXE / MelGeek 品牌分组"
        );
        // 没有通用中文名的品牌保留英文品牌 + 中文品类。
        for label in ["GamePower ULTIMA 耳机", "Lunafury TYPE33EVO 鼠标"] {
            let entry = find(label);
            assert!(entry.brand.is_ascii());
        }
    }

    #[test]
    fn catalog_merges_builtin_models_and_named_channels() {
        let profiles = builtin_profiles();
        let named = generic_fixture();
        let catalog = collect(&profiles, &named);
        let builtin = models::load(&profiles);
        assert_eq!(catalog.builtin_models, builtin.len());
        assert_eq!(catalog.generic_models, named.len());
        assert_eq!(catalog.total(), builtin.len() + named.len());
        assert_eq!(catalog.protocols, profiles.len());
        assert!(
            catalog.builtin_models > 400 && catalog.protocols > 200,
            "builtin catalog should be populated: {} / {}",
            catalog.builtin_models,
            catalog.protocols
        );
        assert_eq!(
            catalog
                .entries
                .iter()
                .filter(|entry| entry.generic)
                .count(),
            named.len()
        );
        // Normalized brand: raw duplicates collapse into the merged display name.
        assert!(catalog.entries.iter().all(|e| e.brand != "AJAZZ" && e.brand != "WOB"));
        assert!(catalog.entries.iter().any(|e| e.brand == "黑爵 AJAZZ"));
        assert!(catalog.brands.iter().any(|brand| brand == "罗技 Logitech"));
        assert!(catalog.entries.iter().any(|e| e.label == "罗技 Logitech G733 无线耳机" && e.generic));
        // Brands are unique and ordered with 其他 last.
        let mut seen = std::collections::HashSet::new();
        for brand in &catalog.brands {
            assert!(seen.insert(brand.clone()), "duplicate brand {brand}");
        }
        assert_eq!(catalog.brands.last().map(String::as_str), Some("其他"));
        assert_eq!(catalog.brands.first().map(String::as_str), Some("0x83 通用"));
        // Pinyin order: 珂芝 (ke1) sorts before 渴创 (ke3), 骷髅头 (ku1) before 酷冷至尊 (ku4).
        let pos = |name: &str| catalog.brands.iter().position(|b| b == name).unwrap();
        assert!(pos("珂芝 KZZI") < pos("渴创 Keychron"));
        assert!(pos("骷髅头 Skullcandy") < pos("酷冷至尊 Cooler Master"));
        assert!(pos("艾酷 Akko") < pos("艾泰克 ATK"));
        // Every entry has the search fields indexed.
        let r1 = catalog
            .entries
            .iter()
            .find(|e| e.label.contains("VXE R1") && e.haystack.contains("373b:10c9"))
            .expect("VXE R1 in catalog");
        assert!(r1.haystack.contains("373b:10c9"));
        assert!(r1.haystack.contains("vxe"));
        assert!(r1.haystack.contains(&r1.protocol.to_lowercase()));
    }

    #[test]
    fn search_tokens_are_and_case_insensitive_with_fullwidth_colon() {
        let tokens = parse_tokens("  迈从  G75  ");
        assert_eq!(tokens, vec!["迈从", "g75"]);
        assert_eq!(parse_tokens("373B：10C9"), vec!["373b:10c9"]);
        assert!(parse_tokens("   ").is_empty());

        let profiles = builtin_profiles();
        let catalog = collect(&profiles, &generic_fixture());
        let all = collapsed_layout(&catalog, "", LibraryTab::All);
        assert_eq!(all.tab_counts[0], catalog.total());
        assert!(all.empty.is_none());
        assert_eq!(all.count_text, format!("共 {} 款", catalog.total()));
        let categories_total: usize = all.tab_counts[1..].iter().sum();
        assert_eq!(categories_total, catalog.total());
        // Total rows across cards == total entries.
        let rows: usize = all.cards.iter().map(|card| card.rows.len()).sum();
        assert_eq!(rows, catalog.total());

        let g75 = collapsed_layout(&catalog, "g75", LibraryTab::All);
        assert_eq!(g75.tab_counts[0], 2);
        assert_eq!(g75.count_text, "找到 2 款");
        let names: Vec<&str> = g75
            .cards
            .iter()
            .flat_map(|card| card.rows.iter())
            .map(|row| catalog.entries[row.entry].label.as_str())
            .collect();
        assert!(names.iter().any(|name| name.contains("G75 Pro")));
        assert!(names.iter().all(|name| name.to_lowercase().contains("g75")));

        let two_words = collapsed_layout(&catalog, "迈从 G75", LibraryTab::All);
        assert_eq!(two_words.tab_counts[0], 2);

        let logi = collapsed_layout(&catalog, "hidpp", LibraryTab::All);
        assert_eq!(logi.tab_counts[0], 1);
        let row = &logi.cards[0].rows[0];
        assert_eq!(row.why, Some(WhyReason::Protocol("hidpp".to_owned())));

        let vid = collapsed_layout(&catalog, "373B:10C9", LibraryTab::All);
        assert_eq!(vid.tab_counts[0], 6);
        let row = &vid.cards[0].rows[0];
        assert_eq!(row.why, Some(WhyReason::Vids("373B:10C9".to_owned())));
        assert_eq!(row.why.as_ref().unwrap().prefix(), "VID:PID ");

        let kw = collapsed_layout(&catalog, "nearlink", LibraryTab::All);
        assert!(kw.tab_counts[0] >= 2);
        assert!(kw
            .cards
            .iter()
            .flat_map(|card| card.rows.iter())
            .any(|row| matches!(row.why, Some(WhyReason::Keywords(_)))));
    }

    #[test]
    fn category_tabs_counts_and_empty_states() {
        let profiles = builtin_profiles();
        let catalog = collect(&profiles, &generic_fixture());
        let all = collapsed_layout(&catalog, "", LibraryTab::All);
        let mouse = collapsed_layout(&catalog, "", LibraryTab::Mouse);
        assert_eq!(mouse.tab_counts, all.tab_counts);
        assert_eq!(mouse.tab_counts[0], catalog.total());
        // Every visible card in Mouse only contains mouse entries.
        for card in &mouse.cards {
            for row in &card.rows {
                assert_eq!(catalog.entries[row.entry].kind, DeviceKind::Mouse);
            }
        }

        // G75 exists only as keyboard: mouse tab shows empty with jump to all.
        let empty = collapsed_layout(&catalog, "G75", LibraryTab::Mouse);
        assert_eq!(empty.tab_counts[0], 2);
        assert_eq!(empty.tab_counts[2], 2);
        assert_eq!(empty.count_text, "本类 0 款");
        assert!(empty.count_zero);
        assert!(empty.cards.is_empty());
        let state = empty.empty.expect("mouse tab has no G75 matches");
        assert_eq!(state.jump_all_count, Some(2));
        assert!(state.clear_search);
        assert!(state.text.contains("当前分类「鼠标」中没有匹配“G75”的设备"));
        assert!(state.text.contains("全部设备中有 2 款匹配"));

        // A query with no hits anywhere only offers clearing the search.
        let none = collapsed_layout(&catalog, "zzzz不存在", LibraryTab::All);
        assert_eq!(none.tab_counts, [0; 5]);
        assert_eq!(none.count_text, "找到 0 款");
        assert!(none.count_zero);
        let state = none.empty.expect("no matches");
        assert_eq!(state.jump_all_count, None);
        assert!(state.clear_search);
        assert!(state.text.contains("没有找到匹配“zzzz不存在”的设备"));

        // Keyboard tab with the same query shows only keyboard cards and labels.
        let kb = collapsed_layout(&catalog, "G75", LibraryTab::Keyboard);
        assert_eq!(kb.count_text, "本类 2 款");
        assert!(!kb.count_zero);
        assert!(kb.empty.is_none());
        let row = &kb.cards[0].rows[0];
        assert_eq!(kb.cards[0].count_text, "2 / 17 款");
        assert!(catalog.entries[row.entry].label.contains("G75"));
        assert_eq!(catalog.entries[row.entry].kind, DeviceKind::Keyboard);
    }

    #[test]
    fn card_rows_clamp_at_five_and_two_columns_stay_balanced() {
        let profiles = builtin_profiles();
        let catalog = collect(&profiles, &generic_fixture());
        let layout = collapsed_layout(&catalog, "", LibraryTab::All);

        // 迈从 has >5 models: clamped to 5 visible rows with a scroll hint.
        let mchose = layout
            .cards
            .iter()
            .find(|card| card.brand == "迈从 MCHOSE")
            .expect("MCHOSE card");
        assert!(mchose.rows.len() > CARD_LIMIT);
        assert!(mchose.clamped);
        assert_eq!(mchose.remaining, mchose.rows.len() - CARD_LIMIT);
        assert_eq!(mchose.hint_height, SCROLL_HINT_H);
        let five: f32 = mchose.rows.iter().take(CARD_LIMIT).map(|r| r.height).sum();
        assert_eq!(mchose.list_height, LIST_PAD_Y + five);
        assert!(mchose.content_height > mchose.list_height + mchose.rows[CARD_LIMIT].height * 0.5);
        assert_eq!(
            mchose.height,
            BRAND_HEAD_H + mchose.list_height + SCROLL_HINT_H + CARD_BORDER_H
        );

        // Small cards are not clamped and keep both paddings.
        let small = layout
            .cards
            .iter()
            .find(|card| card.rows.len() <= CARD_LIMIT)
            .expect("small card");
        assert!(!small.clamped);
        assert_eq!(small.remaining, 0);
        assert_eq!(small.hint_height, 0.0);
        assert_eq!(small.list_height, small.content_height);
        assert_eq!(
            small.height,
            BRAND_HEAD_H + small.list_height + CARD_BORDER_H
        );
        // A card with exactly CARD_LIMIT rows is not clamped.
        let exact = layout.cards.iter().find(|card| card.rows.len() == CARD_LIMIT);
        if let Some(exact) = exact {
            assert!(!exact.clamped);
            assert_eq!(exact.hint_height, 0.0);
        }

        // Column split covers every card once, in order, balanced by height.
        assert!(layout.column_split >= 1 && layout.column_split <= layout.cards.len());
        let left: usize = layout.cards[..layout.column_split].len();
        let right = layout.cards.len() - layout.column_split;
        assert_eq!(left + right, layout.cards.len());
        assert_eq!(
            layout.column_heights[0],
            column_height(&layout.cards[..layout.column_split])
        );
        assert_eq!(
            layout.column_heights[1],
            column_height(&layout.cards[layout.column_split..])
        );
        assert_eq!(
            layout.content_height,
            layout.column_heights[0].max(layout.column_heights[1])
        );
        // Splitting is sequential: the chosen split is the closest-balanced one.
        let best = (1..=layout.cards.len())
            .map(|split| {
                let a = column_height(&layout.cards[..split]);
                let b = column_height(&layout.cards[split..]);
                (a - b).abs()
            })
            .fold(f32::INFINITY, f32::min);
        assert!((layout.column_heights[0] - layout.column_heights[1]).abs() <= best + 0.01);

        // Synthetic cards: heights 200, 50, 50, 50, 50 → 200 vs 236 wins.
        let card = |height: f32| LibraryCard {
            brand: String::new(),
            count_text: String::new(),
            rows: Vec::new(),
            clamped: false,
            expanded: false,
            remaining: 0,
            list_height: 0.0,
            content_height: 0.0,
            height,
            hint_height: 0.0,
        };
        let cards = vec![card(200.0), card(50.0), card(50.0), card(50.0), card(50.0)];
        let (split, heights) = split_two_columns(&cards);
        assert_eq!(split, 1);
        assert_eq!(heights, [200.0, 50.0 * 3.0 + CARD_GAP * 3.0 + 50.0]);
        assert_eq!(split_two_columns(&[]), (0, [0.0, 0.0]));
        assert_eq!(split_two_columns(&[card(100.0)]), (1, [100.0, 0.0]));
        let pair = split_two_columns(&[card(100.0), card(100.0)]);
        assert_eq!(pair.0, 1);
        assert_eq!(pair.1, [100.0, 100.0]);
    }

    #[test]
    fn expanded_brand_card_reveals_all_rows_and_recomputes_layout() {
        let profiles = builtin_profiles();
        let catalog = collect(&profiles, &generic_fixture());
        let collapsed = collapsed_layout(&catalog, "", LibraryTab::All);
        let brand = collapsed
            .cards
            .iter()
            .find(|card| card.rows.len() > CARD_LIMIT)
            .expect("a clamped brand card")
            .brand
            .clone();
        let collapsed_card = collapsed
            .cards
            .iter()
            .find(|card| card.brand == brand)
            .expect("collapsed card");
        assert!(collapsed_card.clamped);
        assert!(!collapsed_card.expanded);
        assert_eq!(collapsed_card.remaining, collapsed_card.rows.len() - CARD_LIMIT);
        assert_eq!(collapsed_card.hint_height, SCROLL_HINT_H);
        let first_five: f32 = collapsed_card
            .rows
            .iter()
            .take(CARD_LIMIT)
            .map(|row| row.height)
            .sum();
        let all_rows: f32 = collapsed_card.rows.iter().map(|row| row.height).sum();
        assert_eq!(collapsed_card.list_height, LIST_PAD_Y + first_five);
        assert_eq!(collapsed_card.content_height, LIST_PAD_Y + all_rows);
        assert_eq!(
            collapsed_card.height,
            BRAND_HEAD_H + collapsed_card.list_height + SCROLL_HINT_H + CARD_BORDER_H
        );

        let mut expanded_set = HashSet::new();
        expanded_set.insert(brand.clone());
        let expanded = catalog.layout_with_expanded("", LibraryTab::All, 24.8, &expanded_set);
        let expanded_card = expanded
            .cards
            .iter()
            .find(|card| card.brand == brand)
            .expect("expanded card");
        assert!(expanded_card.clamped);
        assert!(expanded_card.expanded);
        assert_eq!(expanded_card.remaining, 0);
        assert_eq!(expanded_card.hint_height, SCROLL_HINT_H);
        assert_eq!(expanded_card.list_height, LIST_PAD_Y * 2.0 + all_rows);
        // 展开后不再需要卡内滚动。
        assert_eq!(expanded_card.content_height, expanded_card.list_height);
        assert_eq!(
            expanded_card.height,
            BRAND_HEAD_H + expanded_card.list_height + SCROLL_HINT_H + CARD_BORDER_H
        );
        let hidden_rows: f32 = collapsed_card
            .rows
            .iter()
            .skip(CARD_LIMIT)
            .map(|row| row.height)
            .sum();
        assert!((expanded_card.height - collapsed_card.height - (LIST_PAD_Y + hidden_rows)).abs() < 0.01);

        // 其它卡片高度不变；列高与内容高度随展开后的卡片高度重算并保持平衡。
        let unaffected_brand = expanded
            .cards
            .iter()
            .find(|card| !card.clamped)
            .expect("small card")
            .brand
            .clone();
        let before = collapsed
            .cards
            .iter()
            .find(|card| card.brand == unaffected_brand)
            .unwrap();
        let after = expanded
            .cards
            .iter()
            .find(|card| card.brand == unaffected_brand)
            .unwrap();
        assert_eq!(before.height, after.height);
        assert!(!after.expanded);
        assert_eq!(
            expanded.column_heights[0],
            column_height(&expanded.cards[..expanded.column_split])
        );
        assert_eq!(
            expanded.column_heights[1],
            column_height(&expanded.cards[expanded.column_split..])
        );
        assert_eq!(
            expanded.content_height,
            expanded.column_heights[0].max(expanded.column_heights[1])
        );
        assert!(expanded.content_height > collapsed.content_height);

        // 展开集合里的非截断品牌 / 搜索后不足 5 行的品牌不显示按钮、不展开。
        let small_brand = collapsed
            .cards
            .iter()
            .find(|card| card.rows.len() <= CARD_LIMIT)
            .expect("small card")
            .brand
            .clone();
        let mut small_expanded = HashSet::new();
        small_expanded.insert(small_brand.clone());
        let small_layout = catalog.layout_with_expanded("", LibraryTab::All, 24.8, &small_expanded);
        let small_card = small_layout
            .cards
            .iter()
            .find(|card| card.brand == small_brand)
            .unwrap();
        assert!(!small_card.clamped);
        assert!(!small_card.expanded);
        assert_eq!(small_card.hint_height, 0.0);
        assert_eq!(small_card.remaining, 0);

        let g75 = catalog.layout_with_expanded("g75", LibraryTab::All, 24.8, &expanded_set);
        assert_eq!(g75.tab_counts[0], 2);
        let g75_card = &g75.cards[0];
        assert_eq!(g75_card.rows.len(), 2);
        assert!(!g75_card.clamped);
        assert!(!g75_card.expanded);
        assert_eq!(g75_card.hint_height, 0.0);
        assert!(g75
            .cards
            .iter()
            .all(|card| card.hint_height == 0.0 && !card.expanded));

        let none = catalog.layout_with_expanded("zzzz不存在", LibraryTab::All, 24.8, &expanded_set);
        assert!(none.cards.is_empty());
        assert!(none.empty.is_some());

        // 空展开集合与 layout() 等价；恰好 5 行的卡片不会出现按钮。
        let empty_set = HashSet::new();
        assert_eq!(
            catalog.layout_with_expanded("", LibraryTab::All, 24.8, &empty_set),
            collapsed
        );
        let exact = collapsed
            .cards
            .iter()
            .find(|card| card.rows.len() == CARD_LIMIT);
        if let Some(exact) = exact {
            let mut exact_set = HashSet::new();
            exact_set.insert(exact.brand.clone());
            let exact_layout =
                catalog.layout_with_expanded("", LibraryTab::All, 24.8, &exact_set);
            let card = exact_layout
                .cards
                .iter()
                .find(|card| card.brand == exact.brand)
                .unwrap();
            assert!(!card.clamped);
            assert!(!card.expanded);
            assert_eq!(card.hint_height, 0.0);
        }
    }

    fn column_height(cards: &[LibraryCard]) -> f32 {
        if cards.is_empty() {
            0.0
        } else {
            cards.iter().map(|card| card.height).sum::<f32>()
                + CARD_GAP * (cards.len() as f32 - 1.0)
        }
    }

    #[test]
    fn label_lines_estimate_and_row_heights() {
        // 24.8 em capacity: short ASCII fits one line, long Chinese wraps to two.
        assert_eq!(label_lines("VXE R1 鼠标", 24.8), 1);
        assert_eq!(
            label_lines("0x83 特征报告通用帧（中颖 / 万灵 / 兰族 / 游狼 / 迈从贴牌）", 24.8),
            2
        );
        assert_eq!(label_lines("", 24.8), 1);
        assert_eq!(label_lines("x", 0.0), 1);
        assert_eq!(label_lines("耳".repeat(80).as_str(), 24.8), 2);
        assert_eq!(row_height(1, false), 27.0);
        assert_eq!(row_height(2, false), 44.0);
        assert_eq!(row_height(1, true), 42.0);
        assert_eq!(row_height(2, true), 59.0);
    }

    #[test]
    fn highlight_segments_and_snippet_cover_multi_token_hits() {
        let tokens = parse_tokens("g75 迈从");
        let segments = highlight_segments("迈从 G75 Pro 键盘", &tokens);
        let hits: Vec<&str> = segments
            .iter()
            .filter(|(_, hit)| *hit)
            .map(|(text, _)| text.as_str())
            .collect();
        assert_eq!(hits, vec!["迈从", "G75"]);
        assert_eq!(
            segments.iter().map(|(text, _)| text.as_str()).collect::<String>(),
            "迈从 G75 Pro 键盘"
        );
        let plain = highlight_segments("123B:10C9", &parse_tokens("373B"));
        assert_eq!(plain, vec![("123B:10C9".to_owned(), false)]);
        assert_eq!(
            highlight_segments("AbC", &[]),
            vec![("AbC".to_owned(), false)]
        );

        let long = "这是一段很长的关键词文本用来测试截断窗口是否在命中词附近展开并补充省略号 HID++ 电压曲线";
        let cut = snippet(long, &parse_tokens("hid++"), 20);
        assert!(cut.starts_with('…') || cut.ends_with('…'));
        assert!(cut.contains("HID++"));
        assert!(cut.chars().count() <= 22);
    }

    #[test]
    fn pinyin_covers_model_labels_and_common_brand_order() {
        // 常用品牌排序：补字后按拼音（含声调）稳定排序。
        assert!(sort_key("杜伽") < sort_key("魔咖"));
        assert!(sort_key("华为") < sort_key("惠普"));
        assert!(sort_key("玄熊猫") < sort_key("竹林鸟"));

        let (profiles, errors) = crate::battery::profiles::load(&[]);
        assert!(errors.is_empty(), "{errors:?}");
        let models = crate::battery::models::load(&profiles);
        let mut missing = Vec::new();
        for model in models.values() {
            for text in [&model.label, &model.vendor] {
                for c in text.chars() {
                    if is_han(c) && pinyin::pinyin(c).is_none() {
                        missing.push(c);
                    }
                }
            }
        }
        missing.sort_unstable();
        missing.dedup();
        assert!(missing.is_empty(), "缺少拼音映射: {missing:?}");
    }

    #[test]
    fn library_order_stays_stable_across_collects() {
        let profiles = builtin_profiles();
        let first = collect(&profiles, &[]);
        let second = collect(&profiles, &[]);
        let key = |catalog: &LibraryCatalog| -> Vec<(String, Vec<String>)> {
            catalog
                .entries
                .iter()
                .map(|entry| (entry.label.clone(), entry.ids.clone()))
                .collect()
        };
        assert_eq!(key(&first), key(&second));
    }
}
