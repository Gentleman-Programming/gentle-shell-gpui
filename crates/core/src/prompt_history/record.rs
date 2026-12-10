//! One line of a prompt-history store file, as the Gentle Shell TUI's
//! prompt-history extension writes and reads it: `{"v":1,"text":…,"ts":…}`.

use serde_json::Value;

use super::identity;

/// A parsed store line.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// The schema version; 1 unless the line carries another finite number.
    pub v: f64,
    pub text: String,
    /// When the prompt was captured, in epoch milliseconds.
    pub ts: Option<f64>,
}

/// Parse one line. `None` for a malformed one (invalid JSON, anything but
/// an object, a missing or blank `text`), which callers skip; a torn last
/// line from a crash reads the same way.
pub fn parse_line(raw: &str) -> Option<Record> {
    if raw.is_empty() {
        return None;
    }
    let Value::Object(fields) = serde_json::from_str(raw).ok()? else {
        return None;
    };
    let text = fields.get("text")?.as_str()?;
    if identity::trim(text).is_empty() {
        return None;
    }
    let number = |name: &str| {
        fields
            .get(name)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
    };
    Some(Record {
        v: number("v").unwrap_or(1.0),
        text: text.to_string(),
        ts: number("ts"),
    })
}

/// Whether `text` is a UI command (`/name …`) rather than a prompt. The
/// extension's capture skips these, and so does the app's.
pub fn is_likely_command(text: &str) -> bool {
    let text = identity::trim(text);
    text.starts_with('/') && text[1..].starts_with(|c: char| c.is_ascii_alphabetic())
}

/// The line capture appends for `text` captured at `ts`, newline included.
pub fn capture_line(text: &str, ts: u64) -> String {
    let mut line = String::from(r#"{"v":1,"text":"#);
    line.push_str(&serde_json::to_string(text).expect("a string always serializes"));
    line.push_str(r#","ts":"#);
    line.push_str(&ts.to_string());
    line.push_str("}\n");
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_parses_with_its_version_and_time() {
        let record =
            parse_line(r#"{"v":1,"text":"Fix the flaky test","ts":1700000000000}"#).unwrap();
        assert_eq!(
            record,
            Record {
                v: 1.0,
                text: "Fix the flaky test".to_string(),
                ts: Some(1700000000000.0),
            }
        );
    }

    #[test]
    fn the_version_defaults_to_one_and_the_time_is_optional() {
        assert_eq!(
            parse_line(r#"{"text":"no version"}"#).unwrap(),
            Record {
                v: 1.0,
                text: "no version".into(),
                ts: None,
            }
        );
        assert_eq!(
            parse_line(r#"{"v":2,"text":"another version"}"#).unwrap().v,
            2.0
        );
        assert_eq!(
            parse_line(r#"{"v":1,"text":"time as text","ts":"1"}"#)
                .unwrap()
                .ts,
            None,
            "a time that is not a number is absent"
        );
    }

    #[test]
    fn malformed_lines_are_skipped() {
        for raw in [
            "",
            "   ",
            "{bad",
            "null",
            r#"[{"text":"x"}]"#,
            r#"{"text":5}"#,
            r#"{"v":1}"#,
            r#"{"text":"  "}"#,
            r#"{"text":""}"#,
        ] {
            assert!(parse_line(raw).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn a_prompt_is_blank_by_the_extensions_whitespace() {
        for c in ['\u{A0}', '\u{FEFF}', '\t'] {
            assert!(
                parse_line(&format!(r#"{{"text":"{}"}}"#, c)).is_none(),
                "U+{:04X}",
                c as u32
            );
        }
        let nel = format!(r#"{{"text":"{}"}}"#, '\u{85}');
        assert!(
            parse_line(&nel).is_some(),
            "U+0085 is a character to the extension, not whitespace"
        );
    }

    #[test]
    fn commands_start_with_a_slash_and_a_letter() {
        for text in ["/fix the test", "  /fix", "/history"] {
            assert!(is_likely_command(text), "{text:?}");
        }
        for text in ["plain prompt", "/ 1", "/1", "run /fix it", "/"] {
            assert!(!is_likely_command(text), "{text:?}");
        }
    }

    #[test]
    fn capture_writes_the_extensions_line() {
        assert_eq!(
            capture_line("Fix the test", 1700000000000),
            r#"{"v":1,"text":"Fix the test","ts":1700000000000}"#.to_owned() + "\n"
        );
        assert_eq!(
            capture_line("two\nlines \"quoted\"", 5),
            r#"{"v":1,"text":"two\nlines \"quoted\"","ts":5}"#.to_owned() + "\n",
            "a newline and a quote are escaped as the extension escapes them"
        );
        assert_eq!(
            parse_line(&capture_line("Round trip", 7)),
            Some(Record {
                v: 1.0,
                text: "Round trip".into(),
                ts: Some(7.0),
            })
        );
    }
}
