//! The user prompts of one session transcript, as the extension's seed
//! reads them (`session-scan.ts`): a header admits the file, then every
//! user message yields its text and an ordering time. Read errors degrade
//! to an empty scan; nothing here fails.

use serde_json::{Map, Value};

use super::identity;
use crate::usage::time::parse_iso_ms;

/// The longest prompt the scan takes, in UTF-16 code units.
pub const MAX_PROMPT_CHARS: usize = 16_384;

/// The literal every parsed line holds; a line without it is never parsed.
const USER_ROLE_LITERAL: &str = r#""role":"user""#;

#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedPrompt {
    pub text: String,
    /// For ordering only: the message's time, else the entry's, else the
    /// header's, else the file's age.
    pub ts: Option<f64>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct FileScan {
    pub prompts: Vec<ExtractedPrompt>,
    /// Lines that passed the literal gate but did not parse.
    pub skipped_lines: usize,
}

/// The prompts of one transcript's text, in file order.
pub fn extract_prompts(transcript: &str, file_mtime_ms: Option<f64>) -> FileScan {
    let mut lines = transcript.split('\n');
    let Some(header_ts) = header_timestamp(lines.next().unwrap_or_default()) else {
        return FileScan::default();
    };
    let mut scan = FileScan::default();
    for line in lines {
        if !line.contains(USER_ROLE_LITERAL) {
            continue;
        }
        let entry = match serde_json::from_str::<Value>(line) {
            Ok(Value::Object(fields)) => fields,
            Ok(_) => continue,
            Err(_) => {
                scan.skipped_lines += 1;
                continue;
            }
        };
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(Value::Object(message)) = entry.get("message") else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let Some(text) = message_text(message.get("content")) else {
            continue;
        };
        if identity::trim(&text).is_empty() || text.encode_utf16().count() > MAX_PROMPT_CHARS {
            continue;
        }
        let ts = resolve_timestamp(&entry, message, header_ts, file_mtime_ms);
        scan.prompts.push(ExtractedPrompt { text, ts });
    }
    scan
}

/// The header's own time, when it carries a readable one; `None` outside
/// for a line that is not a session header of version 3 or less.
fn header_timestamp(line: &str) -> Option<Option<f64>> {
    let fields = session_header(line)?;
    Some(
        fields
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_iso_ms)
            .map(|ms| ms as f64),
    )
}

/// The header's own `cwd`, when it carries a readable one; `None` outside
/// for a line that is not a session header of version 3 or less.
pub fn header_cwd(line: &str) -> Option<Option<String>> {
    let fields = session_header(line)?;
    Some(
        fields
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::to_string),
    )
}

/// The fields of a session header of version 3 or less.
fn session_header(line: &str) -> Option<Map<String, Value>> {
    let Value::Object(fields) = serde_json::from_str(line).ok()? else {
        return None;
    };
    if fields.get("type").and_then(Value::as_str) != Some("session") {
        return None;
    }
    match fields.get("version") {
        Some(Value::Number(version)) if version.as_f64().is_some_and(|version| version <= 3.0) => {}
        _ => return None,
    }
    Some(fields)
}

/// A user message's text: a string as it is, or its text blocks joined by
/// a space and trimmed; `None` when there is no text.
fn message_text(content: Option<&Value>) -> Option<String> {
    match content {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Array(blocks)) => {
            let parts: Vec<&str> = blocks
                .iter()
                .filter_map(|block| match block {
                    Value::Object(fields)
                        if fields.get("type").and_then(Value::as_str) == Some("text") =>
                    {
                        fields.get("text").and_then(Value::as_str)
                    }
                    _ => None,
                })
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(identity::trim(&parts.join(" ")).to_string())
            }
        }
        _ => None,
    }
}

fn resolve_timestamp(
    entry: &Map<String, Value>,
    message: &Map<String, Value>,
    header_ts: Option<f64>,
    file_mtime_ms: Option<f64>,
) -> Option<f64> {
    if let Some(ts) = message
        .get("timestamp")
        .and_then(Value::as_f64)
        .filter(|ts| ts.is_finite())
    {
        return Some(ts);
    }
    if let Some(ts) = entry
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(parse_iso_ms)
    {
        return Some(ts as f64);
    }
    header_ts.or(file_mtime_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRANSCRIPT: &str = r#"{"type":"session","version":3,"timestamp":"2026-12-09T08:00:00.000Z"}
{"type":"message","message":{"role":"user","content":"first prompt","timestamp":1700000000000}}
{"type":"message","message":{"role":"user","content":[{"type":"text","text":"second"},{"type":"text","text":"prompt"},{"type":"image","data":"…"}]}}
{"type":"message","timestamp":"2026-12-09T09:30:00.000Z","message":{"role":"user","content":"third"}}
{"type":"message","message":{"role":"user","content":"   "}}
{"type":"message","message":{"role":"assistant","content":"not a prompt"}}
{"type":"other","message":{"role":"user","content":"not a message"}}
{"type":"message","message":{"role":"user","content":{"not parsed
"#;

    fn iso(text: &str) -> Option<f64> {
        parse_iso_ms(text).map(|ms| ms as f64)
    }

    #[test]
    fn user_messages_yield_their_text_and_an_ordering_time() {
        let scan = extract_prompts(TRANSCRIPT, Some(999.0));
        assert_eq!(
            scan.skipped_lines, 1,
            "a line that does not parse is counted"
        );
        assert_eq!(scan.prompts.len(), 3);
        assert_eq!(
            scan.prompts[0],
            ExtractedPrompt {
                text: "first prompt".into(),
                ts: Some(1_700_000_000_000.0),
            }
        );
        assert_eq!(
            scan.prompts[1].text, "second prompt",
            "text blocks join with a space"
        );
        assert_eq!(
            scan.prompts[1].ts,
            iso("2026-12-09T08:00:00.000Z"),
            "then the header's time"
        );
        assert_eq!(
            scan.prompts[2],
            ExtractedPrompt {
                text: "third".into(),
                ts: iso("2026-12-09T09:30:00.000Z"),
            },
            "then the entry's time"
        );
    }

    #[test]
    fn the_file_age_is_the_last_resort() {
        let transcript = r#"{"type":"session","version":1}
{"type":"message","message":{"role":"user","content":"old"}}
"#;
        let scan = extract_prompts(transcript, Some(42.0));
        assert_eq!(
            scan.prompts,
            [ExtractedPrompt {
                text: "old".into(),
                ts: Some(42.0),
            }]
        );
        assert_eq!(extract_prompts(transcript, None).prompts[0].ts, None);
    }

    #[test]
    fn the_header_cwd_is_read_from_a_session_header_only() {
        let line = |fields: &str| String::from(r#"{"type":"session","version":3"#) + fields + "}";
        assert_eq!(line(""), r#"{"type":"session","version":3}"#);
        assert_eq!(
            header_cwd(&line(r#","cwd":"/x/y""#)),
            Some(Some("/x/y".to_string()))
        );
        assert_eq!(
            header_cwd(&line("")),
            Some(None),
            "a header without a cwd still admits the file"
        );
        assert_eq!(
            header_cwd(&line(r#","cwd":7"#)),
            Some(None),
            "a cwd that is not a string is none"
        );
        assert_eq!(header_cwd("not json"), None);
        assert_eq!(
            header_cwd(r#"{"type":"session","version":4,"cwd":"/x/y"}"#),
            None
        );
    }

    #[test]
    fn a_file_needs_a_session_header_of_version_three_or_less() {
        for head in [
            "",
            "not json",
            r#"{"type":"session","version":4}"#,
            r#"{"type":"session","version":"3"}"#,
            r#"{"type":"other","version":3}"#,
            r#"{"type":"session"}"#,
        ] {
            let transcript = format!(
                "{head}\n{}",
                r#"{"type":"message","message":{"role":"user","content":"x"}}"#
            );
            assert_eq!(
                extract_prompts(&transcript, None),
                FileScan::default(),
                "{head:?}"
            );
        }
    }

    #[test]
    fn a_prompt_longer_than_the_limit_is_skipped_and_the_limit_itself_kept() {
        let at_limit = "a".repeat(MAX_PROMPT_CHARS);
        let over = "a".repeat(MAX_PROMPT_CHARS + 1);
        let line = |text: &str| {
            format!(r#"{{"type":"message","message":{{"role":"user","content":"{text}"}}}}"#)
        };
        let transcript = format!(
            "{}\n{}\n{}\n",
            r#"{"type":"session","version":3}"#,
            line(&at_limit),
            line(&over)
        );
        let scan = extract_prompts(&transcript, None);
        assert_eq!(scan.prompts.len(), 1);
        assert_eq!(scan.prompts[0].text.len(), MAX_PROMPT_CHARS);
    }
}
