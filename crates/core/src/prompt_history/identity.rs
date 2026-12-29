//! How two prompts count as the same one for the store that the Gentle
//! Shell TUI's prompt-history extension reads and writes: the prompt with
//! its whitespace collapsed, trimmed and lowercased. The rules are the
//! extension's, character for character, so a prompt deleted here stays
//! deleted there.

use std::collections::HashSet;

/// The prefix of a tombstone key in `hidden.json`.
pub const TOMBSTONE_KEY_PREFIX: &str = "sha256:";

/// How much of a prompt the earlier plaintext tombstone keys keep, in
/// UTF-16 code units as the extension's `slice` counts them.
const LEGACY_KEY_UNITS: usize = 120;

/// Whether `c` is whitespace to the extension (JavaScript's `\s` and
/// `trim`: U+FEFF counts, U+0085 does not).
pub(super) fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `text` without its leading and trailing whitespace, as the extension trims.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// The prompt's identity: whitespace runs become one space, the ends are
/// trimmed and everything is lowercased. Never truncated.
pub fn identity(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        if is_space(c) {
            pending_space = !out.is_empty();
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(c);
        }
    }
    out.to_lowercase()
}

/// The identity cut to its first 120 UTF-16 code units: the plaintext key
/// the extension wrote before it hashed its tombstones. Still honored, so
/// a prompt hidden then never reappears.
pub fn legacy_dedup_key(text: &str) -> String {
    let identity = identity(text);
    let units: Vec<u16> = identity.encode_utf16().take(LEGACY_KEY_UNITS).collect();
    String::from_utf16_lossy(&units)
}

/// The tombstone key for the hex digest of a prompt's identity.
pub fn tombstone_key(hex_digest: &str) -> String {
    format!("{TOMBSTONE_KEY_PREFIX}{hex_digest}")
}

/// Whether `text` is hidden by the tombstone keys. `hash` gives the hex
/// SHA-256 of a string, so the hashed key is never a second implementation
/// of the extension's. A plaintext key from the earlier format still hides.
pub fn is_hidden(keys: &HashSet<String>, text: &str, hash: impl Fn(&str) -> String) -> bool {
    if keys.is_empty() {
        return false;
    }
    keys.contains(&tombstone_key(&hash(&identity(text)))) || keys.contains(&legacy_dedup_key(text))
}

/// The most tombstones `hidden.json` keeps; past it the oldest go.
pub const TOMBSTONE_CAP: usize = 1000;

/// `keys` with `key` among the tombstones, oldest first: a key hidden
/// again moves to the end, and the oldest go past [`TOMBSTONE_CAP`].
pub fn hide_key(keys: &mut Vec<String>, key: String) {
    if let Some(at) = keys.iter().position(|known| *known == key) {
        keys.remove(at);
    }
    keys.push(key);
    if keys.len() > TOMBSTONE_CAP {
        keys.drain(..keys.len() - TOMBSTONE_CAP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stands in for the digest: the tests need a function, not a hash.
    fn hash(text: &str) -> String {
        format!("{:?}", text.chars().count())
    }

    #[test]
    fn identity_collapses_trims_and_lowercases() {
        assert_eq!(identity("  Fix\t the\n  TEST  "), "fix the test");
        assert_eq!(identity("   "), "");
        assert_eq!(
            identity("\u{FEFF}a\u{A0}b"),
            "a b",
            "the byte order mark and the no-break space are whitespace to the extension"
        );
        assert_eq!(
            identity("a\u{85}b"),
            "a\u{85}b",
            "U+0085 is a character to it"
        );
    }

    #[test]
    fn the_legacy_key_keeps_120_units_and_the_identity_keeps_all() {
        let long = "A".repeat(300);
        assert_eq!(identity(&long).len(), 300);
        assert_eq!(legacy_dedup_key(&long).len(), 120);
        assert_eq!(legacy_dedup_key("  Two  Words "), "two words");
    }

    #[test]
    fn a_prompt_is_hidden_by_its_hashed_or_plaintext_key() {
        let empty = HashSet::new();
        assert!(!is_hidden(&empty, "Fix it", hash));
        let keys = HashSet::from([tombstone_key(&hash(&identity("fix it")))]);
        assert!(
            is_hidden(&keys, "  FIX\n it ", hash),
            "the same prompt in another shape"
        );
        assert!(!is_hidden(&keys, "fix that", hash));
        let keys = HashSet::from([legacy_dedup_key("old prompt")]);
        assert!(
            is_hidden(&keys, "OLD PROMPT", hash),
            "a plaintext key from the earlier format still hides"
        );
    }

    #[test]
    fn a_key_hidden_again_moves_last_and_the_oldest_go_past_the_cap() {
        let mut keys = Vec::new();
        for n in 0..TOMBSTONE_CAP {
            keys.push(format!("sha256:{n}"));
        }
        keys.push("plain legacy key".to_string());

        hide_key(&mut keys, "sha256:5".to_string());

        assert_eq!(keys.len(), TOMBSTONE_CAP);
        assert_eq!(keys[0], "sha256:1", "the oldest went");
        assert_eq!(keys.last().unwrap(), "sha256:5", "hidden again: last");
        assert!(keys.contains(&"plain legacy key".to_string()));
    }
}
