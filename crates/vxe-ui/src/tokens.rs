//! Design tokens parsed from `src/styles/tokens.css` (the single CSS source of truth).
//!
//! The sheet is embedded at compile time and parsed lazily on first access:
//!
//! - `:root { … }` is the dark theme (163 custom properties);
//! - `.theme-light { … }` is an override layer (101 custom properties) applied on top
//!   of the dark raw declarations, so aliases such as `--track` still resolve against
//!   the *light* `--bar-track`;
//! - every `var(--x)` is resolved recursively inside the effective theme before the
//!   value is typed;
//! - `color-mix(in srgb, …)` operands are resolved through `var()` first, then mixed.
//!
//! Values that Step 4a does not model (gradients, shadows, background keywords) are
//! kept verbatim as [`TokenValue::Raw`]; they never fail construction. Colors, lengths,
//! percentages, durations, easings and font lists are fully typed. Unknown tokens do
//! not panic: typed accessors return neutral fallbacks and [`Tokens::raw`] returns
//! `None`.
//!
//! Token names may be passed with or without the `--` prefix (`"--accent"` or `"accent"`).

use std::collections::HashMap;
use std::sync::OnceLock;

use gpui::Rgba;
use vxe_core::events::ThemeId;

/// The embedded design-token sheet.
const TOKENS_CSS: &str = include_str!("../../../src/styles/tokens.css");

/// One typed design token.
#[derive(Clone, Debug, PartialEq)]
pub enum TokenValue {
    /// `#rgb` / `#rrggbb` / `#rrggbbaa`, `rgb()` / `rgba()`, named colors, `color-mix()`.
    Color(Rgba),
    /// A single `px` length (design pixels).
    Length(f32),
    /// A percentage as written in CSS (`160%` → `160.0`).
    Percent(f32),
    /// A duration in milliseconds (`180ms` → `180.0`, `1.5s` → `1500.0`).
    DurationMs(f32),
    /// `cubic-bezier(x1, y1, x2, y2)`.
    Easing([f32; 4]),
    /// A full CSS font-family list, verbatim (`"Microsoft YaHei", "Segoe UI", sans-serif`).
    FontFamily(String),
    /// A bare number.
    Number(f32),
    /// Anything Step 4a does not model yet: gradients, shadows, background keywords.
    /// The resolved CSS text is preserved.
    Raw(String),
}

impl TokenValue {
    pub fn as_color(&self) -> Option<Rgba> {
        match self {
            TokenValue::Color(color) => Some(*color),
            _ => None,
        }
    }

    pub fn as_length(&self) -> Option<f32> {
        match self {
            TokenValue::Length(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_percent(&self) -> Option<f32> {
        match self {
            TokenValue::Percent(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_duration_ms(&self) -> Option<f32> {
        match self {
            TokenValue::DurationMs(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_easing(&self) -> Option<[f32; 4]> {
        match self {
            TokenValue::Easing(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_font_family(&self) -> Option<&str> {
        match self {
            TokenValue::FontFamily(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f32> {
        match self {
            TokenValue::Number(value) => Some(*value),
            TokenValue::Length(value) | TokenValue::Percent(value) => Some(*value),
            TokenValue::DurationMs(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_raw(&self) -> Option<&str> {
        match self {
            TokenValue::Raw(value) => Some(value),
            _ => None,
        }
    }

    pub fn is_raw(&self) -> bool {
        matches!(self, TokenValue::Raw(_))
    }
}

/// A resolved theme: typed values plus the effective (post-`var()`) CSS text.
#[derive(Clone, Debug)]
pub struct Tokens {
    theme: ThemeId,
    values: HashMap<&'static str, TokenValue>,
    raw: HashMap<&'static str, String>,
    #[cfg(test)]
    declarations: usize,
}

impl Tokens {
    /// Dark theme (the CSS root). Parsed once and cached.
    pub fn dark() -> &'static Tokens {
        static DARK: OnceLock<Tokens> = OnceLock::new();
        DARK.get_or_init(|| build(ThemeId::Dark))
    }

    /// Light theme (dark base + `.theme-light` overrides). Parsed once and cached.
    pub fn light() -> &'static Tokens {
        static LIGHT: OnceLock<Tokens> = OnceLock::new();
        LIGHT.get_or_init(|| build(ThemeId::Light))
    }

    /// Tokens for a theme id.
    #[cfg(test)]
    pub fn for_theme(theme: ThemeId) -> &'static Tokens {
        if theme.is_light() {
            Self::light()
        } else {
            Self::dark()
        }
    }

    /// Minimal-style dark tokens (solid surfaces, hairline borders, no shadows).
    pub fn minimal_dark() -> &'static Tokens {
        static DARK: OnceLock<Tokens> = OnceLock::new();
        DARK.get_or_init(|| build_minimal(ThemeId::Dark))
    }

    /// Minimal-style light tokens.
    pub fn minimal_light() -> &'static Tokens {
        static LIGHT: OnceLock<Tokens> = OnceLock::new();
        LIGHT.get_or_init(|| build_minimal(ThemeId::Light))
    }

    /// Minimal-style tokens for a theme id.
    pub fn minimal(theme: ThemeId) -> &'static Tokens {
        if theme.is_light() {
            Self::minimal_light()
        } else {
            Self::minimal_dark()
        }
    }

    pub fn theme(&self) -> ThemeId {
        self.theme
    }

    /// Number of distinct tokens in the effective map (163 for both themes).
    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Number of custom properties declared in this theme's own block
    /// (`.theme-light` = 101 overrides, `:root` = 163 declarations).
    #[cfg(test)]
    pub fn declaration_count(&self) -> usize {
        self.declarations
    }

    /// Number of tokens still stored as [`TokenValue::Raw`] (gradients/shadows in 4a).
    #[cfg(test)]
    pub fn raw_count(&self) -> usize {
        self.values.values().filter(|value| value.is_raw()).count()
    }

    /// Typed token lookup. Accepts `--name` or `name`.
    pub fn get(&self, name: &str) -> Option<&TokenValue> {
        self.values.get(token_key(name))
    }

    /// Effective CSS text after recursive `var()` resolution. Accepts `--name` or `name`.
    pub fn raw(&self, name: &str) -> Option<&str> {
        self.raw.get(token_key(name)).map(String::as_str)
    }

    /// Color value, or transparent when the token is unknown / not a color.
    pub fn color(&self, name: &str) -> Rgba {
        self.get(name)
            .and_then(TokenValue::as_color)
            .unwrap_or_default()
    }

    /// Length in design pixels, or `0.0` when the token is unknown / not a length.
    pub fn length(&self, name: &str) -> f32 {
        self.get(name)
            .and_then(TokenValue::as_length)
            .unwrap_or(0.0)
    }

    /// Duration in milliseconds, or `0.0` when the token is unknown / not a duration.
    pub fn duration(&self, name: &str) -> f32 {
        self.get(name)
            .and_then(TokenValue::as_duration_ms)
            .unwrap_or(0.0)
    }

    /// Cubic-bezier control points, or linear `[0, 0, 1, 1]` for unknown tokens.
    pub fn easing(&self, name: &str) -> [f32; 4] {
        self.get(name)
            .and_then(TokenValue::as_easing)
            .unwrap_or([0.0, 0.0, 1.0, 1.0])
    }

    /// Full font-family list, or `""` for unknown tokens.
    pub fn font(&self, name: &str) -> &str {
        self.get(name)
            .and_then(TokenValue::as_font_family)
            .unwrap_or("")
    }

    /// Percentage as written, or `0.0` for unknown tokens.
    pub fn percent(&self, name: &str) -> f32 {
        self.get(name)
            .and_then(TokenValue::as_percent)
            .unwrap_or(0.0)
    }

    /// Bare number, or `0.0` for unknown tokens.
    pub fn number(&self, name: &str) -> f32 {
        self.get(name)
            .and_then(TokenValue::as_number)
            .unwrap_or(0.0)
    }

    /// First family in a font list (`"Microsoft YaHei"` for `--font-body`).
    #[cfg(test)]
    pub fn font_primary(&self, name: &str) -> &str {
        first_font_family(self.font(name)).unwrap_or("")
    }

    /// Second family in a font list (`"Segoe UI"` for `--font-body`).
    #[cfg(test)]
    pub fn font_fallback(&self, name: &str) -> Option<&str> {
        font_families(self.font(name)).nth(1)
    }

    // ---------------------------------------------------------------------
    // Convenience accessors used by Step 4b primitives / surfaces.
    // ---------------------------------------------------------------------

    pub fn accent(&self) -> Rgba {
        self.color("accent")
    }

    pub fn accent_fg(&self) -> Rgba {
        self.color("accent-fg")
    }

    pub fn ink(&self) -> Rgba {
        self.color("ink")
    }

    pub fn ink2(&self) -> Rgba {
        self.color("ink-2")
    }

    pub fn ink3(&self) -> Rgba {
        self.color("ink-3")
    }

    pub fn ink4(&self) -> Rgba {
        self.color("ink-4")
    }

    pub fn good(&self) -> Rgba {
        self.color("good")
    }

    pub fn mid(&self) -> Rgba {
        self.color("mid")
    }

    pub fn low(&self) -> Rgba {
        self.color("low")
    }

    /// Card surface gradient (Raw CSS, applied by glass primitives in 4b).
    pub fn card_bg(&self) -> &str {
        self.raw("card-bg").unwrap_or("")
    }

    pub fn card_blur(&self) -> f32 {
        self.length("card-blur")
    }

    pub fn card_sat(&self) -> f32 {
        self.percent("card-sat")
    }

    pub fn card_line(&self) -> Rgba {
        self.color("card-line")
    }

    pub fn card_line_hover(&self) -> Rgba {
        self.color("card-line-hover")
    }

    /// Window overlay gradient (Raw CSS).
    #[cfg(test)]
    pub fn win_bg(&self) -> &str {
        self.raw("win-bg").unwrap_or("")
    }

    pub fn window_stroke(&self) -> Rgba {
        self.color("window-stroke")
    }

    #[cfg(test)]
    pub fn r_window(&self) -> f32 {
        self.length("r-window")
    }

    pub fn r_panel(&self) -> f32 {
        self.length("r-panel")
    }

    #[cfg(test)]
    pub fn r_card(&self) -> f32 {
        self.length("r-card")
    }

    pub fn r_row(&self) -> f32 {
        self.length("r-row")
    }

    pub fn r_tile(&self) -> f32 {
        self.length("r-tile")
    }

    pub fn r_ctrl(&self) -> f32 {
        self.length("r-ctrl")
    }

    pub fn font_body(&self) -> &str {
        self.font("font-body")
    }

    pub fn font_num(&self) -> &str {
        self.font("font-num")
    }

    pub fn speed(&self) -> f32 {
        self.duration("speed")
    }

    #[cfg(test)]
    pub fn dur_fast(&self) -> f32 {
        self.duration("dur-fast")
    }

    #[cfg(test)]
    pub fn dur_base(&self) -> f32 {
        self.duration("dur-base")
    }

    #[cfg(test)]
    pub fn dur_enter(&self) -> f32 {
        self.duration("dur-enter")
    }

    #[cfg(test)]
    pub fn dur_exit(&self) -> f32 {
        self.duration("dur-exit")
    }

    #[cfg(test)]
    pub fn dur_page_enter(&self) -> f32 {
        self.duration("dur-page-enter")
    }

    #[cfg(test)]
    pub fn dur_page_exit(&self) -> f32 {
        self.duration("dur-page-exit")
    }

    pub fn ease(&self) -> [f32; 4] {
        self.easing("ease")
    }

    #[cfg(test)]
    pub fn ease_out(&self) -> [f32; 4] {
        self.easing("ease-out")
    }

    pub fn ease_in_out(&self) -> [f32; 4] {
        self.easing("ease-in-out")
    }
}

// -------------------------------------------------------------------------
// Theme construction
// -------------------------------------------------------------------------

fn build(theme: ThemeId) -> Tokens {
    let dark_body = find_block(TOKENS_CSS, ":root").unwrap_or("");
    let light_body = find_block(TOKENS_CSS, ".theme-light").unwrap_or("");
    let dark_declarations = parse_declarations(dark_body);
    let own_declarations = if theme.is_light() {
        parse_declarations(light_body)
    } else {
        Vec::new()
    };

    // Raw cascade: dark declarations first, light overrides second.
    let mut cascade: HashMap<&'static str, String> =
        HashMap::with_capacity(dark_declarations.len() + own_declarations.len());
    for &(name, value) in &dark_declarations {
        cascade.insert(token_key(name), compact(value));
    }
    for &(name, value) in &own_declarations {
        cascade.insert(token_key(name), compact(value));
    }

    let resolved = resolve_all(&cascade);
    let mut values = HashMap::with_capacity(resolved.len());
    for (&name, text) in &resolved {
        values.insert(name, parse_value(text));
    }

    Tokens {
        theme,
        values,
        raw: resolved,
        #[cfg(test)]
        declarations: if theme.is_light() {
            own_declarations.len()
        } else {
            dark_declarations.len()
        },
    }
}

fn build_minimal(theme: ThemeId) -> Tokens {
    let sources: &[&str] = if theme.is_light() {
        &[":root", ".theme-light", ".theme-minimal", ".theme-minimal-light"]
    } else {
        &[":root", ".theme-minimal"]
    };
    let mut cascade: HashMap<&'static str, String> = HashMap::new();
    for selector in sources {
        let Some(body) = find_block(TOKENS_CSS, selector) else {
            continue;
        };
        for (name, value) in parse_declarations(body) {
            cascade.insert(token_key(name), compact(value));
        }
    }
    let resolved = resolve_all(&cascade);
    let mut values = HashMap::with_capacity(resolved.len());
    for (&name, text) in &resolved {
        values.insert(name, parse_value(text));
    }
    Tokens {
        theme,
        values,
        raw: resolved,
        #[cfg(test)]
        declarations: cascade.len(),
    }
}

/// Strip an optional `--` prefix so both spellings address the same token.
fn token_key(name: &str) -> &str {
    name.strip_prefix("--").unwrap_or(name)
}

fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// -------------------------------------------------------------------------
// CSS scanning (comments are skipped everywhere; slices stay `'static`)
// -------------------------------------------------------------------------

fn starts_with_comment(bytes: &[u8], index: usize) -> bool {
    bytes.len() >= index + 2 && &bytes[index..index + 2] == b"/*"
}

fn skip_comment(css: &str, index: usize) -> usize {
    match css[index + 2..].find("*/") {
        Some(offset) => index + 2 + offset + 2,
        None => css.len(),
    }
}

fn skip_whitespace_and_comments(css: &str, mut index: usize) -> usize {
    let bytes = css.as_bytes();
    while index < bytes.len() {
        if starts_with_comment(bytes, index) {
            index = skip_comment(css, index);
        } else if bytes[index].is_ascii_whitespace() || bytes[index] == b';' {
            index += 1;
        } else {
            break;
        }
    }
    index
}

/// Index of the `}` matching the `{` at `open_index`.
fn matching_brace(css: &str, open_index: usize) -> Option<usize> {
    let bytes = css.as_bytes();
    let mut depth = 0usize;
    let mut index = open_index;
    while index < bytes.len() {
        if starts_with_comment(bytes, index) {
            index = skip_comment(css, index);
            continue;
        }
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// Body of the top-level rule whose selector is exactly `selector`.
fn find_block(css: &'static str, selector: &str) -> Option<&'static str> {
    let bytes = css.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if starts_with_comment(bytes, index) {
            index = skip_comment(css, index);
            continue;
        }
        if bytes[index] == b'{' {
            let close = matching_brace(css, index)?;
            index = close + 1;
            continue;
        }
        if bytes[index].is_ascii_whitespace() || bytes[index] == b'}' || bytes[index] == b';' {
            index += 1;
            continue;
        }

        let start = index;
        while index < bytes.len()
            && bytes[index] != b'{'
            && bytes[index] != b'}'
            && bytes[index] != b';'
            && !starts_with_comment(bytes, index)
        {
            index += 1;
        }
        let found_selector = css[start..index].trim();

        if starts_with_comment(bytes, index) {
            index = skip_comment(css, index);
            continue;
        }
        if index < bytes.len() && bytes[index] == b'{' {
            let close = matching_brace(css, index)?;
            if found_selector == selector {
                return Some(&css[index + 1..close]);
            }
            index = close + 1;
        } else {
            index += 1;
        }
    }
    None
}

/// Custom-property declarations in a rule body. Handles multi-line values and
/// semicolons nested in `rgb()`, `linear-gradient()`, `cubic-bezier()`, etc.
fn parse_declarations(body: &'static str) -> Vec<(&'static str, &'static str)> {
    let bytes = body.as_bytes();
    let mut declarations = Vec::new();
    let mut index = 0usize;

    while index < bytes.len() {
        index = skip_whitespace_and_comments(body, index);
        if index >= bytes.len() {
            break;
        }
        let is_custom = bytes[index] == b'-' && index + 1 < bytes.len() && bytes[index + 1] == b'-';
        if !is_custom {
            // Skip `color-scheme: dark;` and other normal declarations.
            while index < bytes.len() && bytes[index] != b';' && bytes[index] != b'}' {
                index += 1;
            }
            index += 1;
            continue;
        }

        let name_start = index;
        while index < bytes.len() && bytes[index] != b':' {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let name = body[name_start..index].trim();
        index += 1; // ':'

        let value_start = index;
        let mut depth = 0i32;
        loop {
            if index >= bytes.len() {
                break;
            }
            if starts_with_comment(bytes, index) {
                index = skip_comment(body, index);
                continue;
            }
            match bytes[index] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                b';' if depth <= 0 => break,
                b'}' if depth <= 0 => break,
                _ => {}
            }
            index += 1;
        }
        let value = body[value_start..index].trim();
        if !value.is_empty() {
            declarations.push((name, value));
        }
        if index < bytes.len() && bytes[index] == b';' {
            index += 1;
        }
    }

    declarations
}

// -------------------------------------------------------------------------
// Recursive `var()` resolution
// -------------------------------------------------------------------------

struct VarCall {
    start: usize,
    end: usize,
    name: String,
    fallback: Option<String>,
}

fn find_var_call(text: &str) -> Option<VarCall> {
    let bytes = text.as_bytes();
    let mut search = 0usize;
    while search < text.len() {
        let relative = text[search..].find("var(")?;
        let start = search + relative;
        let inside_start = start + 4;
        let mut depth = 1i32;
        let mut top_comma = None;
        let mut index = inside_start;
        while index < bytes.len() {
            match bytes[index] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                b',' if depth == 1 && top_comma.is_none() => top_comma = Some(index),
                _ => {}
            }
            index += 1;
        }
        if index >= bytes.len() {
            return None;
        }
        let end = index + 1;
        let (name_end, fallback) = match top_comma {
            Some(comma) => (
                comma,
                Some(text[comma + 1..index].trim().to_owned()).filter(|text| !text.is_empty()),
            ),
            None => (index, None),
        };
        let name = text[inside_start..name_end].trim();
        if name.starts_with("--") {
            return Some(VarCall {
                start,
                end,
                name: name.to_owned(),
                fallback,
            });
        }
        search = end;
    }
    None
}

fn resolve_all(source: &HashMap<&'static str, String>) -> HashMap<&'static str, String> {
    let mut resolved = HashMap::with_capacity(source.len());
    for &name in source.keys() {
        let text = resolve_name(name, source, &mut Vec::new())
            .unwrap_or_else(|| source.get(name).cloned().unwrap_or_default());
        resolved.insert(name, text);
    }
    resolved
}

fn resolve_name(
    name: &str,
    source: &HashMap<&'static str, String>,
    stack: &mut Vec<String>,
) -> Option<String> {
    let (_, value) = source.get_key_value(name)?;
    if stack.iter().any(|entry| entry == name) {
        return None; // cycle: leave the literal var() in place
    }
    stack.push(name.to_owned());
    let resolved = resolve_text(value, source, stack, 0);
    stack.pop();
    Some(resolved)
}

fn resolve_text(
    text: &str,
    source: &HashMap<&'static str, String>,
    stack: &mut Vec<String>,
    depth: usize,
) -> String {
    if depth > 16 {
        return text.to_owned();
    }
    let mut current = text.to_owned();
    for _ in 0..64 {
        let Some(call) = find_var_call(&current) else {
            break;
        };
        let original = current[call.start..call.end].to_owned();
        let replacement = match resolve_name(token_key(&call.name), source, stack) {
            Some(value) => value,
            None => match call.fallback {
                Some(fallback) => resolve_text(&fallback, source, stack, depth + 1),
                None => original.clone(),
            },
        };
        if replacement == original {
            break;
        }
        current.replace_range(call.start..call.end, &replacement);
    }
    current
}

// -------------------------------------------------------------------------
// Value parsing
// -------------------------------------------------------------------------

fn parse_value(text: &str) -> TokenValue {
    if let Some(easing) = parse_easing(text) {
        return TokenValue::Easing(easing);
    }
    if let Some(color) = parse_color(text) {
        return TokenValue::Color(color);
    }
    if let Some(duration) = parse_duration(text) {
        return TokenValue::DurationMs(duration);
    }
    if let Some(percent) = parse_percent(text) {
        return TokenValue::Percent(percent);
    }
    if let Some(length) = parse_length(text) {
        return TokenValue::Length(length);
    }
    if let Some(number) = parse_number(text) {
        return TokenValue::Number(number);
    }
    if is_font_list(text) {
        return TokenValue::FontFamily(text.to_owned());
    }
    TokenValue::Raw(text.to_owned())
}

fn parse_easing(text: &str) -> Option<[f32; 4]> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("linear") {
        return Some([0.0, 0.0, 1.0, 1.0]);
    }
    let lower = text.to_ascii_lowercase();
    let inner = lower.strip_prefix("cubic-bezier(")?;
    let inner = inner.strip_suffix(')')?;
    let mut values = [0.0f32; 4];
    let mut count = 0usize;
    for part in inner.split(',') {
        if count >= 4 {
            return None;
        }
        values[count] = part.trim().parse().ok()?;
        count += 1;
    }
    (count == 4).then_some(values)
}

fn parse_duration(text: &str) -> Option<f32> {
    let text = text.trim();
    if let Some(value) = text.strip_suffix("ms") {
        return value.trim().parse::<f32>().ok();
    }
    if let Some(value) = text.strip_suffix('s') {
        return value.trim().parse::<f32>().ok().map(|s| s * 1000.0);
    }
    None
}

fn parse_percent(text: &str) -> Option<f32> {
    text.trim()
        .strip_suffix('%')
        .and_then(|value| value.trim().parse::<f32>().ok())
}

fn parse_length(text: &str) -> Option<f32> {
    text.trim()
        .strip_suffix("px")
        .and_then(|value| value.trim().parse::<f32>().ok())
}

fn parse_number(text: &str) -> Option<f32> {
    text.trim().parse::<f32>().ok()
}

fn is_font_list(text: &str) -> bool {
    if text.contains('(') || text.contains(')') {
        return false;
    }
    if text.contains('"') || text.contains('\'') {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    [
        "sans-serif",
        "serif",
        "monospace",
        "system-ui",
        "cursive",
        "fantasy",
    ]
    .iter()
    .any(|generic| lower.ends_with(generic))
}

// -------------------------------------------------------------------------
// Colors
// -------------------------------------------------------------------------

pub(crate) fn parse_color(text: &str) -> Option<Rgba> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    match lower.as_str() {
        "white" => {
            return Some(Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            });
        }
        "black" => {
            return Some(Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            });
        }
        "transparent" => return Some(Rgba::default()),
        _ => {}
    }
    if text.starts_with('#') {
        return parse_hex_color(text);
    }
    if lower.starts_with("rgb(") || lower.starts_with("rgba(") {
        return parse_rgb_function(text);
    }
    if lower.starts_with("color-mix(") {
        return parse_color_mix(text);
    }
    None
}

fn parse_hex_color(text: &str) -> Option<Rgba> {
    let hex = text.strip_prefix('#')?;
    if !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let digits: Vec<u8> = hex
        .chars()
        .map(|ch| ch.to_digit(16).unwrap_or(0) as u8)
        .collect();
    let (red, green, blue, alpha) = match digits.len() {
        3 => (digits[0] * 17, digits[1] * 17, digits[2] * 17, 0xff),
        4 => (
            digits[0] * 17,
            digits[1] * 17,
            digits[2] * 17,
            digits[3] * 17,
        ),
        6 => (
            digits[0] * 16 + digits[1],
            digits[2] * 16 + digits[3],
            digits[4] * 16 + digits[5],
            0xff,
        ),
        8 => (
            digits[0] * 16 + digits[1],
            digits[2] * 16 + digits[3],
            digits[4] * 16 + digits[5],
            digits[6] * 16 + digits[7],
        ),
        _ => return None,
    };
    Some(Rgba {
        r: red as f32 / 255.0,
        g: green as f32 / 255.0,
        b: blue as f32 / 255.0,
        a: alpha as f32 / 255.0,
    })
}

fn parse_rgb_function(text: &str) -> Option<Rgba> {
    if !text.ends_with(')') {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let inner = if lower.starts_with("rgba(") {
        &text[5..text.len() - 1]
    } else if lower.starts_with("rgb(") {
        &text[4..text.len() - 1]
    } else {
        return None;
    };

    let (channels, slash_alpha) = match inner.split_once('/') {
        Some((channels, alpha)) => (channels, Some(alpha.trim())),
        None => (inner, None),
    };
    let parts: Vec<&str> = if channels.contains(',') {
        channels.split(',').map(str::trim).collect()
    } else {
        channels.split_whitespace().collect()
    };
    if parts.len() < 3 {
        return None;
    }
    let r = parse_rgb_channel(parts[0])?;
    let g = parse_rgb_channel(parts[1])?;
    let b = parse_rgb_channel(parts[2])?;
    let alpha = match slash_alpha.or_else(|| parts.get(3).copied()) {
        Some(alpha) => parse_alpha(alpha)?,
        None => 1.0,
    };
    Some(Rgba { r, g, b, a: alpha })
}

fn parse_rgb_channel(text: &str) -> Option<f32> {
    let text = text.trim();
    if let Some(percent) = text.strip_suffix('%') {
        let value = percent.trim().parse::<f32>().ok()?;
        return Some((value / 100.0).clamp(0.0, 1.0));
    }
    let value = text.parse::<f32>().ok()?;
    Some((value / 255.0).clamp(0.0, 1.0))
}

fn parse_alpha(text: &str) -> Option<f32> {
    let text = text.trim();
    if let Some(percent) = text.strip_suffix('%') {
        let value = percent.trim().parse::<f32>().ok()?;
        return Some((value / 100.0).clamp(0.0, 1.0));
    }
    Some(text.parse::<f32>().ok()?.clamp(0.0, 1.0))
}

fn parse_color_mix(text: &str) -> Option<Rgba> {
    if !text.ends_with(')') {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let inner = lower.strip_prefix("color-mix(")?;
    let inner = inner.strip_suffix(')')?;
    let arguments = split_top_level(inner, ',');
    if arguments.len() != 3 || !arguments[0].trim().eq_ignore_ascii_case("in srgb") {
        return None;
    }

    let (first_text, first_percent) = split_color_percent(arguments[1]);
    let (second_text, second_percent) = split_color_percent(arguments[2]);
    let first = parse_color(first_text)?;
    let second = parse_color(second_text)?;

    let (mut first_weight, mut second_weight) = match (first_percent, second_percent) {
        (Some(first), Some(second)) => (first / 100.0, second / 100.0),
        (Some(first), None) => (first / 100.0, 1.0 - first / 100.0),
        (None, Some(second)) => (1.0 - second / 100.0, second / 100.0),
        (None, None) => (0.5, 0.5),
    };
    first_weight = first_weight.max(0.0);
    second_weight = second_weight.max(0.0);
    let total = first_weight + second_weight;
    if total <= f32::EPSILON {
        return None;
    }
    first_weight /= total;
    second_weight /= total;

    Some(mix(first, first_weight, second, second_weight))
}

/// CSS `color-mix(in srgb, first first_weight, second second_weight)`: gamma
/// channels blended with premultiplied alpha, weights normalised here.
pub(crate) fn mix(first: Rgba, first_weight: f32, second: Rgba, second_weight: f32) -> Rgba {
    let (mut first_weight, mut second_weight) = (first_weight.max(0.0), second_weight.max(0.0));
    let total = first_weight + second_weight;
    if total <= f32::EPSILON {
        return Rgba::default();
    }
    first_weight /= total;
    second_weight /= total;
    let alpha = first.a * first_weight + second.a * second_weight;
    if alpha <= f32::EPSILON {
        return Rgba::default();
    }
    Rgba {
        r: (first.r * first.a * first_weight + second.r * second.a * second_weight) / alpha,
        g: (first.g * first.a * first_weight + second.g * second.a * second_weight) / alpha,
        b: (first.b * first.a * first_weight + second.b * second.a * second_weight) / alpha,
        a: alpha,
    }
}

fn split_color_percent(spec: &str) -> (&str, Option<f32>) {
    let spec = spec.trim();
    let mut parts = spec.rsplitn(2, ' ');
    let last = parts.next().unwrap_or("").trim();
    if let Some(percent) = parse_percent(last)
        && let Some(rest) = parts.next()
    {
        let rest = rest.trim();
        if !rest.is_empty() {
            return (rest, Some(percent));
        }
    }
    (spec, None)
}

pub(crate) fn split_top_level(text: &str, delimiter: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ if ch == delimiter && depth == 0 => {
                parts.push(text[start..index].trim());
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts
}

#[cfg(test)]
fn font_families(text: &str) -> impl Iterator<Item = &str> {
    text.split(',')
        .map(|family| family.trim().trim_matches('"').trim_matches('\'').trim())
}

#[cfg(test)]
fn first_font_family(text: &str) -> Option<&str> {
    font_families(text).find(|family| !family.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "got {actual}, want {expected}"
        );
    }

    fn assert_color(actual: Rgba, expected: (f32, f32, f32, f32)) {
        assert_close(actual.r, expected.0);
        assert_close(actual.g, expected.1);
        assert_close(actual.b, expected.2);
        assert_close(actual.a, expected.3);
    }

    fn hex(red: u8, green: u8, blue: u8, alpha: u8) -> (f32, f32, f32, f32) {
        (
            red as f32 / 255.0,
            green as f32 / 255.0,
            blue as f32 / 255.0,
            alpha as f32 / 255.0,
        )
    }

    #[test]
    fn token_counts_match_css() {
        let dark = Tokens::dark();
        let light = Tokens::light();
        assert_eq!(dark.len(), 163, "dark token count");
        assert_eq!(dark.declaration_count(), 163);
        assert_eq!(light.len(), 163, "light inherits every dark token");
        assert_eq!(light.declaration_count(), 101, "light override count");
        assert_eq!(dark.theme(), ThemeId::Dark);
        assert_eq!(light.theme(), ThemeId::Light);
        assert!(std::ptr::eq(dark, Tokens::dark()), "dark is cached");
        assert!(std::ptr::eq(light, Tokens::light()), "light is cached");
        assert!(std::ptr::eq(Tokens::for_theme(ThemeId::Dark), dark));
    }

    #[test]
    fn key_values_parse_as_typed() {
        let dark = Tokens::dark();
        assert_color(dark.accent(), hex(0x4f, 0x97, 0xee, 0xff));
        assert_ne!(dark.accent(), Tokens::light().accent());
        assert_color(dark.accent_fg(), hex(0xff, 0xff, 0xff, 0xff));
        assert_color(dark.ink(), hex(0xf4, 0xf6, 0xf9, 0xff));
        assert_close(dark.card_blur(), 10.0);
        assert_close(dark.card_sat(), 160.0);
        assert_close(dark.r_window(), 24.0);
        assert_close(dark.r_panel(), 20.0);
        assert_close(dark.r_card(), 16.0);
        assert_close(dark.r_row(), 16.0);
        assert_close(dark.r_tile(), 14.0);
        assert_close(dark.r_ctrl(), 12.0);
        assert_close(dark.speed(), 180.0);
        assert_eq!(dark.ease(), [0.22, 1.0, 0.36, 1.0]);
        assert_eq!(dark.ease_in_out(), [0.65, 0.0, 0.35, 1.0]);
        assert_eq!(dark.dur_exit(), 140.0);
        assert_eq!(dark.dur_base(), 200.0);
        assert_color(dark.good(), hex(0x4a, 0xde, 0x80, 0xff));
        assert_eq!(dark.good(), dark.color("batt-good"));
    }

    #[test]
    fn var_aliases_resolve() {
        let dark = Tokens::dark();
        assert_eq!(dark.color("track"), dark.color("bar-track"));
        assert_eq!(dark.color("good"), dark.color("batt-good"));
        assert_eq!(dark.color("mid"), dark.color("batt-mid"));
        assert_eq!(dark.color("low"), dark.color("batt-low"));
        assert_eq!(dark.color("txt"), dark.color("ink"));
        assert_eq!(dark.color("faint"), dark.color("batt-faint"));
        assert_eq!(dark.r_ctrl(), dark.length("seg-radius"));
        assert_eq!(
            dark.raw("window-stroke"),
            dark.raw("win-line"),
            "alias returns resolved CSS text"
        );
        assert!(dark.raw("track").unwrap().starts_with("rgba("));

        let light = Tokens::light();
        assert_eq!(light.color("track"), light.color("bar-track"));
        assert_ne!(
            light.color("track"),
            dark.color("track"),
            "alias follows the light override"
        );
        assert_eq!(light.color("bg"), light.color("desk-solid"));
    }

    #[test]
    fn color_mix_in_srgb() {
        let dark = Tokens::dark();
        // --rail-core: color-mix(in srgb, #4f97ee 45%, #fff)
        let accent = dark.accent();
        let expected = (
            accent.r * 0.45 + 0.55,
            accent.g * 0.45 + 0.55,
            accent.b * 0.45 + 0.55,
            1.0,
        );
        let rail = dark.color("rail-core");
        assert_close(rail.r, expected.0);
        assert_close(rail.g, expected.1);
        assert_close(rail.b, expected.2);
        assert_close(rail.a, 1.0);
        assert!(matches!(dark.get("rail-core"), Some(TokenValue::Color(_))));

        let light = Tokens::light();
        assert!(matches!(light.get("rail-hot"), Some(TokenValue::Color(_))));
        assert_ne!(light.color("rail-core"), dark.color("rail-core"));
    }

    #[test]
    fn light_overrides_apply_over_dark_base() {
        let dark = Tokens::dark();
        let light = Tokens::light();
        assert_color(light.accent(), hex(0x2f, 0x80, 0xe4, 0xff));
        assert_ne!(light.ink(), dark.ink());
        assert_color(light.ink(), hex(0x16, 0x18, 0x1d, 0xff));
        // Not overridden in .theme-light: inherited from the dark block.
        assert_close(light.card_blur(), 10.0);
        assert_close(light.r_window(), 24.0);
        // --focus-ring aliases --focus-shadow, which the light block overrides.
        let ring = light.raw("focus-ring").unwrap();
        assert!(ring.contains("rgb(47, 128, 228") || ring.contains("rgba(47, 128, 228"));
        assert!(dark.raw("focus-ring").unwrap().contains("106, 166, 245"));
        // --win-shadow embeds var(--win-line), resolved against light.
        assert!(
            light
                .raw("win-shadow")
                .unwrap()
                .contains("rgba(255, 255, 255, 64%)")
        );
    }

    #[test]
    fn font_families_parse() {
        let dark = Tokens::dark();
        let body = dark.font("font-body");
        assert!(body.contains("Microsoft YaHei"));
        assert!(body.contains("Segoe UI"));
        assert!(body.contains("sans-serif"));
        assert_eq!(dark.font_primary("font-body"), "Microsoft YaHei");
        assert_eq!(dark.font_fallback("font-body"), Some("Segoe UI"));
        assert_eq!(dark.font_primary("font-num"), "Segoe UI");
        assert_eq!(dark.font_fallback("font-num"), Some("Microsoft YaHei"));
        assert!(matches!(
            dark.get("font-num"),
            Some(TokenValue::FontFamily(_))
        ));
    }

    #[test]
    fn gradients_and_shadows_stay_raw_with_expected_count() {
        let dark = Tokens::dark();
        for name in [
            "win-bg",
            "card-bg",
            "pcard-bg",
            "cta-bg",
            "win-shadow",
            "card-shadow",
            "focus-shadow",
            "dot-ring",
        ] {
            assert!(
                matches!(dark.get(name), Some(TokenValue::Raw(_))),
                "{name} should stay Raw in 4a"
            );
        }
        assert!(dark.card_bg().contains("linear-gradient("));
        assert!(dark.win_bg().contains("linear-gradient("));
        let raw = dark.raw_count();
        assert_eq!(raw, 36, "only gradients/shadows/keywords may stay Raw");
        assert_eq!(
            raw,
            Tokens::light().raw_count(),
            "same Raw set in both themes"
        );

        // Category census: 94 colors, 18 lengths, 2 percentages, 8 durations,
        // 3 easings, 2 font lists, 0 bare numbers, 36 Raw = 163 tokens.
        let mut counts = [0usize; 8];
        for value in dark.values.values() {
            let index = match value {
                TokenValue::Color(_) => 0,
                TokenValue::Length(_) => 1,
                TokenValue::Percent(_) => 2,
                TokenValue::DurationMs(_) => 3,
                TokenValue::Easing(_) => 4,
                TokenValue::FontFamily(_) => 5,
                TokenValue::Number(_) => 6,
                TokenValue::Raw(_) => 7,
            };
            counts[index] += 1;
        }
        assert_eq!(counts, [94, 18, 2, 8, 3, 2, 0, 36], "token type census");

        let mut raw_names: Vec<_> = dark
            .values
            .iter()
            .filter(|(_, value)| value.is_raw())
            .map(|(name, _)| *name)
            .collect();
        raw_names.sort_unstable();
        assert_eq!(
            raw_names,
            [
                "brand-shadow",
                "card-bg",
                "card-btn",
                "card-img-shadow",
                "card-shadow",
                "card-shadow-hover",
                "cta-bg",
                "cta-shadow",
                "cta-shadow-hover",
                "ctrl-bg",
                "ctrl-bg-hover",
                "ctrl-shadow",
                "ctrl-shadow-hover",
                "dot-ring",
                "focus-ring",
                "focus-shadow",
                "nav-on-bg",
                "nav-on-shadow",
                "pcard-bg",
                "seg-on-bg",
                "seg-on-shadow",
                "seg-shadow",
                "shadow-card",
                "shadow-float",
                "shadow-raised",
                "sidebar-bg",
                "sidebar-line",
                "surface-highlight",
                "veil-bg",
                "veil-shadow",
                "win-bg",
                "win-bg-position",
                "win-bg-repeat",
                "win-bg-size",
                "win-shadow",
                "window-rim",
            ],
            "Raw tokens are gradients, shadows, background keywords and aliases to them"
        );
    }

    #[test]
    fn no_panics_on_unknown_or_mistyped_tokens() {
        let dark = Tokens::dark();
        assert_eq!(dark.raw("nope"), None);
        assert_eq!(dark.get("--nope"), None);
        assert_eq!(dark.color("nope"), Rgba::default());
        assert_eq!(dark.length("nope"), 0.0);
        assert_eq!(dark.duration("nope"), 0.0);
        assert_eq!(dark.easing("nope"), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(dark.font("nope"), "");
        assert_eq!(dark.percent("nope"), 0.0);
        assert_eq!(dark.number("nope"), 0.0);
        // Mistyped accessors fall back instead of panicking.
        assert_eq!(dark.color("r-window"), Rgba::default());
        assert_eq!(dark.length("accent"), 0.0);
        assert_eq!(dark.font_primary("nope"), "");
        assert_eq!(dark.font_fallback("nope"), None);
    }

    #[test]
    fn token_names_accept_both_spellings() {
        let dark = Tokens::dark();
        assert_eq!(dark.raw("accent"), dark.raw("--accent"));
        assert_eq!(dark.color("accent"), dark.color("--accent"));
        assert_eq!(dark.r_window(), dark.length("--r-window"));
    }
}
