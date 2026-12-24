//! 六色强调色板与色名映射。

/// 六色强调色，顺序固定。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorKey {
    Blue,
    Red,
    Green,
    Purple,
    Amber,
    Cyan,
}

/// 与 TS `COLOR_KEYS` 同序的常量表（新设备按序轮转取色用）。
pub const COLOR_KEYS: [ColorKey; 6] = [
    ColorKey::Blue,
    ColorKey::Red,
    ColorKey::Green,
    ColorKey::Purple,
    ColorKey::Amber,
    ColorKey::Cyan,
];

impl ColorKey {
    /// 配置/JSON 里的字符串名。
    pub fn as_str(self) -> &'static str {
        match self {
            ColorKey::Blue => "blue",
            ColorKey::Red => "red",
            ColorKey::Green => "green",
            ColorKey::Purple => "purple",
            ColorKey::Amber => "amber",
            ColorKey::Cyan => "cyan",
        }
    }

    /// CSS 变量名（TS `COLOR_HEX`）。
    pub fn hex(self) -> &'static str {
        match self {
            ColorKey::Blue => "var(--pal-blue)",
            ColorKey::Red => "var(--pal-red)",
            ColorKey::Green => "var(--pal-green)",
            ColorKey::Purple => "var(--pal-purple)",
            ColorKey::Amber => "var(--pal-amber)",
            ColorKey::Cyan => "var(--pal-cyan)",
        }
    }

    /// 调色板 RGB（与 tokens.css `--pal-*` 一致），供托盘 / 任务栏等无主题层使用。
    #[must_use]
    pub const fn rgb(self) -> [u8; 3] {
        match self {
            ColorKey::Blue => [0x4c, 0x8d, 0xff],
            ColorKey::Red => [0xff, 0x6b, 0x6b],
            ColorKey::Green => [0x4a, 0xde, 0x80],
            ColorKey::Purple => [0x9d, 0x7c, 0xff],
            ColorKey::Amber => [0xff, 0xb0, 0x20],
            ColorKey::Cyan => [0x2d, 0xd4, 0xbf],
        }
    }

    /// 解析色名；未知值返回 `None`（TS `isColorKey` 的守卫作用）。
    #[allow(clippy::should_implement_trait)] // 返回 Option 的宽松解析，不是 FromStr
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "blue" => Some(ColorKey::Blue),
            "red" => Some(ColorKey::Red),
            "green" => Some(ColorKey::Green),
            "purple" => Some(ColorKey::Purple),
            "amber" => Some(ColorKey::Amber),
            "cyan" => Some(ColorKey::Cyan),
            _ => None,
        }
    }
}

/// `colorHex(key, fallback)`：未知 / 空色名回落 `fallback`（默认 `var(--accent)`）。
pub fn color_hex(key: Option<&str>, fallback: &str) -> String {
    match key.and_then(ColorKey::from_str) {
        Some(color) => color.hex().to_owned(),
        None => fallback.to_owned(),
    }
}

/// 与 TS 默认参数一致的便捷入口。
#[cfg(test)]
pub fn color_hex_or_accent(key: Option<&str>) -> String {
    color_hex(key, "var(--accent)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_key_round_trip() {
        for key in COLOR_KEYS {
            assert_eq!(ColorKey::from_str(key.as_str()), Some(key));
        }
        assert_eq!(ColorKey::from_str(""), None);
        assert_eq!(ColorKey::from_str("pink"), None);
        assert_eq!(ColorKey::from_str("Blue"), None, "色名区分大小写");
    }

    #[test]
    fn hex_table() {
        let cases = [
            ("blue", "var(--pal-blue)"),
            ("red", "var(--pal-red)"),
            ("green", "var(--pal-green)"),
            ("purple", "var(--pal-purple)"),
            ("amber", "var(--pal-amber)"),
            ("cyan", "var(--pal-cyan)"),
        ];
        for (name, want) in cases {
            assert_eq!(color_hex(Some(name), "var(--accent)"), want);
        }
        assert_eq!(color_hex(None, "var(--accent)"), "var(--accent)");
        assert_eq!(color_hex(Some("pink"), "var(--accent)"), "var(--accent)");
        assert_eq!(color_hex(Some("pink"), "#fff"), "#fff");
        assert_eq!(color_hex_or_accent(Some("amber")), "var(--pal-amber)");
    }
}
