//! The kisses the composer blows from the caret while you type: whether they
//! play (`composerParticles`) and which emoji they blow (`composerParticleGlyph`),
//! saved in the app's `settings.json`.

use serde_json::Value;

/// The `composerParticles` key of the app's settings file.
pub const KEY: &str = "composerParticles";

/// The `composerParticleGlyph` key of the app's settings file.
pub const GLYPH_KEY: &str = "composerParticleGlyph";

/// Quick-pick emoji presets offered in Appearance › Visual effects.
pub const PRESET_GLYPHS: &[&str] = &["✨", "🔥", "⚡", "🌸", "🦁"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TypingKisses {
    /// They play, except while the system asks to reduce motion.
    #[default]
    Auto,
    /// Never.
    Off,
}

impl TypingKisses {
    pub const ALL: [TypingKisses; 2] = [TypingKisses::Auto, TypingKisses::Off];

    pub fn label(self) -> &'static str {
        match self {
            TypingKisses::Auto => "Auto",
            TypingKisses::Off => "Off",
        }
    }

    /// One line for Configuration, next to the choice: what it does.
    pub fn summary(self) -> &'static str {
        match self {
            TypingKisses::Auto => "Kisses float up as you type, unless the system reduces motion.",
            TypingKisses::Off => "No kisses while typing.",
        }
    }

    /// The saved value: `"off"` is Off; anything else, or nothing, is Auto.
    pub fn from_json(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some(text) if text.eq_ignore_ascii_case("off") => TypingKisses::Off,
            _ => TypingKisses::Auto,
        }
    }

    pub fn to_json(self) -> Value {
        Value::String(self.label().to_ascii_lowercase())
    }

    /// Whether a kiss is blown, given the system's reduce-motion setting.
    pub fn plays(self, reduce_motion: bool) -> bool {
        self == TypingKisses::Auto && !reduce_motion
    }
}

fn is_regional_indicator(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

fn is_skin_tone(c: char) -> bool {
    ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
}

fn is_variation_selector(c: char) -> bool {
    matches!(c, '\u{FE0E}' | '\u{FE0F}')
}

fn is_tag_char(c: char) -> bool {
    ('\u{E0020}'..='\u{E007F}').contains(&c)
}

fn is_cluster_extension(c: char) -> bool {
    is_variation_selector(c) || c == '\u{20E3}' || is_skin_tone(c) || is_tag_char(c)
}

fn is_ignorable_leading(c: char) -> bool {
    c.is_whitespace() || c.is_control() || c == '\u{200D}' || is_variation_selector(c)
}

/// Whether `c` is a supported visible emoji or decorative symbol base
/// (covers emoji blocks including alphabetic emoji bases such as `ℹ️`, `Ⓜ️`,
/// `🅰️`, `🅱️`, plus visible shapes like `★`, `✦`, `✿`; rejects invisible
/// formatting characters such as U+200B and plain letters/digits).
fn is_emoji_or_symbol_base(c: char) -> bool {
    matches!(
        c as u32,
        0x00A9
            | 0x00AE
            | 0x203C
            | 0x2049
            | 0x2122
            | 0x2139
            | 0x2194..=0x21AA
            | 0x2300..=0x23FF
            | 0x24C2
            | 0x25A0..=0x27BF
            | 0x2934..=0x2935
            | 0x2B00..=0x2BFF
            | 0x3030
            | 0x303D
            | 0x3297
            | 0x3299
            | 0x1F000..=0x1FAFF
    )
}

/// Whether the extracted cluster is a valid emoji or decorative symbol
/// (rejects plain words, letters, digits, invisible formatting characters,
/// and ASCII punctuation while allowing emoji sequences, keycaps like `1️⃣`,
/// and calmer Unicode shapes like `★`).
fn is_allowed_particle_cluster(first: char, cluster: &str) -> bool {
    if cluster.contains('\u{20E3}') {
        return matches!(first, '0'..='9' | '#' | '*');
    }
    is_emoji_or_symbol_base(first)
}

/// Normalize a user-provided particle glyph to its first single emoji or
/// decorative symbol cluster. Whitespace, control/invisible characters, and
/// plain alphanumeric/ASCII text are rejected (`None`).
pub fn normalize_glyph(raw: &str) -> Option<String> {
    let mut chars = raw.chars().peekable();
    let first = loop {
        let c = chars.next()?;
        if !is_ignorable_leading(c) {
            break c;
        }
    };

    let mut out = String::new();
    out.push(first);

    if is_regional_indicator(first) {
        if let Some(&next) = chars.peek()
            && is_regional_indicator(next)
        {
            out.push(chars.next().unwrap());
        }
        return Some(out);
    }

    while let Some(&next) = chars.peek() {
        if is_cluster_extension(next) {
            out.push(chars.next().unwrap());
        } else if next == '\u{200D}' {
            let mut lookahead = chars.clone();
            lookahead.next(); // skip ZWJ
            if let Some(joined) = lookahead.next()
                && is_emoji_or_symbol_base(joined)
            {
                out.push(chars.next().unwrap()); // ZWJ
                out.push(chars.next().unwrap()); // joined emoji base char
            } else {
                break;
            }
        } else {
            break;
        }
    }

    is_allowed_particle_cluster(first, &out).then_some(out)
}

/// Read the saved custom particle glyph: `None` means the default pixel-art
/// kisses and hearts.
pub fn glyph_from_json(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).and_then(normalize_glyph)
}

/// Serialize a custom particle glyph for `settings.json` (`null` for default).
pub fn glyph_to_json(glyph: Option<&str>) -> Value {
    match glyph.and_then(normalize_glyph) {
        Some(text) => Value::String(text),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalize_glyph_rejects_plain_text_and_keeps_symbols() {
        assert_eq!(normalize_glyph("lion"), None);
        assert_eq!(normalize_glyph("123"), None);
        assert_eq!(normalize_glyph("!"), None);
        assert_eq!(normalize_glyph("\u{200B}"), None);
        assert_eq!(normalize_glyph("★"), Some("★".to_string()));
        assert_eq!(normalize_glyph("✦"), Some("✦".to_string()));
        assert_eq!(normalize_glyph("1️⃣"), Some("1️⃣".to_string()));
        assert_eq!(normalize_glyph("ℹ️"), Some("ℹ️".to_string()));
        assert_eq!(normalize_glyph("Ⓜ️"), Some("Ⓜ️".to_string()));
        assert_eq!(normalize_glyph("🅰️"), Some("🅰️".to_string()));
        assert_eq!(normalize_glyph("🅱️"), Some("🅱️".to_string()));
        assert_eq!(normalize_glyph("‼️"), Some("‼️".to_string()));
        assert_eq!(normalize_glyph("⁉️"), Some("⁉️".to_string()));
        assert_eq!(
            normalize_glyph("🦁\u{200D}A\u{200D}B"),
            Some("🦁".to_string())
        );
    }

    #[test]
    fn only_off_turns_them_off_and_it_round_trips() {
        assert_eq!(TypingKisses::from_json(None), TypingKisses::Auto);
        assert_eq!(
            TypingKisses::from_json(Some(&json!("OFF"))),
            TypingKisses::Off
        );
        // Unknown or mistyped values keep the default rather than silencing.
        assert_eq!(
            TypingKisses::from_json(Some(&json!(false))),
            TypingKisses::Auto
        );
        assert_eq!(
            TypingKisses::from_json(Some(&json!("none"))),
            TypingKisses::Auto
        );
        for choice in TypingKisses::ALL {
            assert_eq!(TypingKisses::from_json(Some(&choice.to_json())), choice);
        }
    }

    #[test]
    fn auto_follows_reduce_motion_and_off_never_plays() {
        assert!(TypingKisses::Auto.plays(false));
        assert!(!TypingKisses::Auto.plays(true));
        assert!(!TypingKisses::Off.plays(false));
    }

    #[test]
    fn normalize_glyph_rejects_empty_whitespace_and_controls() {
        assert_eq!(normalize_glyph(""), None);
        assert_eq!(normalize_glyph("   \t\n  "), None);
        assert_eq!(normalize_glyph("\u{0000}\u{0007}\u{001B}\u{007F}"), None);
        assert_eq!(normalize_glyph("\u{200D}\u{FE0F}"), None);
    }

    #[test]
    fn normalize_glyph_preserves_single_emoji_clusters() {
        assert_eq!(normalize_glyph("  🦁  ").as_deref(), Some("🦁"));
        assert_eq!(normalize_glyph("\u{0007}✨").as_deref(), Some("✨"));
        assert_eq!(normalize_glyph("❤️").as_deref(), Some("❤️"));
        assert_eq!(normalize_glyph("👍🏽").as_deref(), Some("👍🏽"));
        assert_eq!(normalize_glyph("👨‍🚀").as_deref(), Some("👨‍🚀"));
        assert_eq!(normalize_glyph("🇦🇷").as_deref(), Some("🇦🇷"));
        assert_eq!(normalize_glyph("1️⃣").as_deref(), Some("1️⃣"));
        assert_eq!(normalize_glyph("🏴󠁧󠁢󠁥󠁮󠁧󠁿").as_deref(), Some("🏴󠁧󠁢󠁥󠁮󠁧󠁿"));
    }

    #[test]
    fn normalize_glyph_keeps_only_first_cluster() {
        assert_eq!(normalize_glyph("🔥🦁✨").as_deref(), Some("🔥"));
        assert_eq!(normalize_glyph("👨‍🚀🔥").as_deref(), Some("👨‍🚀"));
        assert_eq!(normalize_glyph("🇦🇷🇧🇷").as_deref(), Some("🇦🇷"));
        assert_eq!(normalize_glyph("👍🏽🎉").as_deref(), Some("👍🏽"));
        assert_eq!(normalize_glyph("❤️💙").as_deref(), Some("❤️"));
    }

    #[test]
    fn glyph_json_round_trips_and_handles_invalid_values() {
        assert_eq!(glyph_from_json(None), None);
        assert_eq!(glyph_from_json(Some(&json!(null))), None);
        assert_eq!(glyph_from_json(Some(&json!(42))), None);
        assert_eq!(glyph_from_json(Some(&json!("   "))), None);
        assert_eq!(glyph_to_json(None), Value::Null);
        assert_eq!(glyph_to_json(Some("   ")), Value::Null);

        for preset in PRESET_GLYPHS {
            let encoded = glyph_to_json(Some(preset));
            assert_eq!(glyph_from_json(Some(&encoded)).as_deref(), Some(*preset));
        }

        let encoded = glyph_to_json(Some(" 👨‍🚀🔥 "));
        assert_eq!(encoded, json!("👨‍🚀"));
        assert_eq!(glyph_from_json(Some(&encoded)).as_deref(), Some("👨‍🚀"));
    }
}
