//! Agents asking the user for a secret in the app: what a `gentle-secret`
//! command (`gentle-shell-gpui --secret --json '<request>'`) asks for —
//! a masked value (`ask`) or a yes/no on a command that will receive one
//! (`confirm`) — and how the dialog shows the text that came with it.
//!
//! The request never carries a secret; the answer to `ask` does, and it goes
//! only to the stdout of the command that asked (`features/secret`). Every
//! piece of text in a request may have been written by the model, so it is
//! shown as plain text with control, bidi and invisible characters spelled
//! out ([`segments`]), and a `block` row is split into its real lines
//! ([`block_lines`]) so a soft wrap never looks like a second line.

use serde::Deserialize;
use serde_json::{Value, json};

/// The protocol version `capabilities` reports.
pub const VERSION: u32 = 1;

/// How long Enter is ignored after the dialog appears, so a keystroke meant
/// for something else doesn't answer it (focus-steal protection).
pub const ENTER_GUARD_MS: u64 = 600;

/// Whether Enter may answer a dialog shown `elapsed` ago (see
/// [`ENTER_GUARD_MS`]).
pub fn enter_ready(elapsed: std::time::Duration) -> bool {
    elapsed >= std::time::Duration::from_millis(ENTER_GUARD_MS)
}

/// `pid` and the processes above it, nearest first, walking up through
/// `parent` until init (pid 1), a process without a parent, a cycle or 64
/// levels. Reading a parent may be slow (macOS asks `ps`), so the app walks
/// off its UI thread and looks the chain up with [`owner`].
pub fn ancestors(pid: u32, parent: impl Fn(u32) -> Option<u32>) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut current = Some(pid);
    // A process tree is shallow; the bound only guards a broken table.
    while let Some(p) = current {
        if chain.len() == 64 || chain.contains(&p) {
            break;
        }
        chain.push(p);
        if p <= 1 {
            break;
        }
        current = parent(p);
    }
    chain
}

/// Which conversation a `gentle-secret` command runs under: the index in
/// `backends` (each conversation's agent process) of the nearest one in the
/// command's [`ancestors`]. None when it runs under none of them, so a
/// process outside this app's agents can't open the dialog.
pub fn owner(ancestors: &[u32], backends: &[u32]) -> Option<usize> {
    ancestors
        .iter()
        .find_map(|p| backends.iter().position(|backend| backend == p))
}

/// Limits that keep a request a dialog, not a document.
pub const MAX_ROWS: usize = 16;
pub const MAX_TEXT: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// What this app's secret dialog supports.
    Capabilities,
    /// A masked value.
    Ask(Ask),
    /// A yes/no on something that will use a secret.
    Confirm(Confirm),
}

/// One labelled line of context: a name, a purpose, a command, a directory.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Row {
    pub label: String,
    pub value: String,
    /// A command or other text whose real lines matter: each one is shown
    /// on its own line with a gutter.
    #[serde(default)]
    pub block: bool,
}

/// The optional checkbox under the field (for example "also save to the
/// vault"). Always off when the dialog opens.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Toggle {
    pub label: String,
    /// The model suggested ticking it: the dialog only says so.
    #[serde(default)]
    pub suggested: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    pub title: String,
    #[serde(default)]
    pub rows: Vec<Row>,
    /// The field's label; the app's own ("Secret:") when absent.
    #[serde(default)]
    pub field_label: Option<String>,
    #[serde(default)]
    pub toggle: Option<Toggle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Approve,
    /// Enter rejects unless the request says otherwise.
    #[default]
    Reject,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Confirm {
    pub title: String,
    #[serde(default)]
    pub rows: Vec<Row>,
    pub question: String,
    #[serde(default)]
    pub approve_label: Option<String>,
    #[serde(default)]
    pub reject_label: Option<String>,
    /// What Enter answers.
    #[serde(default)]
    pub default_answer: Answer,
}

impl Request {
    /// Read a request and check it fits a dialog.
    pub fn parse(json: &str) -> Result<Request, String> {
        let request: Request = serde_json::from_str(json).map_err(|e| e.to_string())?;
        request.check()?;
        Ok(request)
    }

    fn check(&self) -> Result<(), String> {
        // The single-line labels besides the title and the rows'.
        let (title, rows, labels): (&str, &[Row], Vec<(&str, &str)>) = match self {
            Request::Capabilities => return Ok(()),
            Request::Ask(ask) => (
                &ask.title,
                &ask.rows,
                [
                    ask.field_label.as_deref().map(|t| ("fieldLabel", t)),
                    ask.toggle
                        .as_ref()
                        .map(|t| ("toggle.label", t.label.as_str())),
                ]
                .into_iter()
                .flatten()
                .collect(),
            ),
            Request::Confirm(confirm) => (
                &confirm.title,
                &confirm.rows,
                [
                    confirm
                        .approve_label
                        .as_deref()
                        .map(|t| ("approveLabel", t)),
                    confirm.reject_label.as_deref().map(|t| ("rejectLabel", t)),
                ]
                .into_iter()
                .flatten()
                .collect(),
            ),
        };
        // Model-written text besides the rows' values: shown escaped.
        let shown = match self {
            Request::Confirm(confirm) => Some(confirm.question.as_str()),
            _ => None,
        };
        if title.trim().is_empty() {
            return Err("title must not be empty".into());
        }
        if rows.len() > MAX_ROWS {
            return Err(format!("at most {MAX_ROWS} rows"));
        }
        let labels: Vec<(&str, &str)> = [("title", title)]
            .into_iter()
            .chain(labels)
            .chain(rows.iter().map(|r| ("rows[].label", r.label.as_str())))
            .collect();
        let texts = labels
            .iter()
            .copied()
            .chain(shown.map(|q| ("question", q)))
            .chain(rows.iter().map(|r| ("rows[].value", r.value.as_str())));
        for (name, text) in texts {
            if text.len() > MAX_TEXT {
                return Err(format!("{name} is longer than {MAX_TEXT} bytes"));
            }
        }
        // A label is one line the app draws as is: a character it would have
        // to spell out has no business there.
        for (name, text) in labels {
            if let Some(spelled) = text.chars().find_map(spell) {
                return Err(format!(
                    "{name} contains a control, bidi or invisible character ({spelled})"
                ));
            }
        }
        Ok(())
    }

    /// Whether this request opens a dialog (and so waits for the user).
    pub fn opens_dialog(&self) -> bool {
        !matches!(self, Request::Capabilities)
    }
}

/// The answer the command prints: `{"ok": …}` or `{"error": {kind, message}}`.
pub fn ok(value: Value) -> Value {
    json!({ "ok": value })
}

pub fn error(kind: &str, message: impl Into<String>) -> Value {
    json!({ "error": { "kind": kind, "message": message.into() } })
}

pub fn capabilities() -> Value {
    ok(json!({ "version": VERSION, "ops": ["ask", "confirm"], "toggles": true }))
}

/// The user typed a value (and ticked the toggle or not). The value goes
/// nowhere else than this answer.
pub fn answered(value: &str, toggle: bool) -> Value {
    ok(json!({ "value": value, "toggle": toggle }))
}

/// Esc, closing the dialog, or an empty value.
pub fn cancelled() -> Value {
    ok(json!({ "cancelled": true }))
}

pub fn confirmed(approved: bool) -> Value {
    ok(json!({ "approved": approved }))
}

/// Overwrite a secret's bytes before its memory is freed, so the value
/// doesn't linger in the heap (best effort: copies made elsewhere, by the
/// OS or a serializer, are out of reach).
pub fn wipe(mut text: String) {
    zero(&mut text);
}

/// [`wipe`] for bytes: an [`answer_line`] once it was written.
pub fn wipe_bytes(mut bytes: Vec<u8>) {
    bytes.fill(0);
    std::hint::black_box(&mut bytes);
}

/// Read one line (up to and including `\n`, or to the end) from `reader`
/// into `line`, wiped and emptied first; the bytes read, 0 at the end. It
/// reads byte by byte, so no reader buffer keeps part of an answer past its
/// wipe and nothing after the line is consumed; when `line` must grow, the
/// buffer it leaves is zeroed. On an error, what was read stays in `line`
/// for the caller to [`wipe_bytes`].
pub fn read_line_wiped(
    reader: &mut impl std::io::Read,
    line: &mut Vec<u8>,
) -> std::io::Result<usize> {
    line.fill(0);
    line.clear();
    let mut byte = [0u8; 1];
    let read = loop {
        match reader.read(&mut byte) {
            Ok(0) => break Ok(line.len()),
            Ok(_) => {
                if line.len() == line.capacity() {
                    let mut bigger = Vec::with_capacity((line.capacity() * 2).max(256));
                    bigger.extend_from_slice(line);
                    wipe_bytes(std::mem::replace(line, bigger));
                }
                line.push(byte[0]);
                if byte[0] == b'\n' {
                    break Ok(line.len());
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => break Err(error),
        }
    };
    byte[0] = 0;
    std::hint::black_box(&mut byte);
    read
}

/// `answer` as one JSON line (`\n`-terminated), serialized into a buffer
/// reserved up front for the longest form it could take, so writing it never
/// reallocates and leaves a copy of a value behind. [`wipe_bytes`] it after
/// writing.
pub fn answer_line(answer: &Value) -> Vec<u8> {
    let mut line = Vec::with_capacity(line_capacity(answer));
    // Writing a `Value` into a `Vec` can't fail.
    let _ = serde_json::to_writer(&mut line, answer);
    line.push(b'\n');
    line
}

/// The longest [`answer_line`] `answer` could make: each byte of a string
/// escapes to at most six (`\u001f`), plus quotes, separators and the
/// newline.
fn line_capacity(answer: &Value) -> usize {
    fn json_len(value: &Value) -> usize {
        let quoted = |text: &str| text.len() * 6 + 2;
        match value {
            Value::Null | Value::Bool(_) => 5,
            Value::Number(_) => 32,
            Value::String(text) => quoted(text),
            Value::Array(items) => 2 + items.iter().map(|v| json_len(v) + 1).sum::<usize>(),
            Value::Object(map) => {
                2 + map
                    .iter()
                    .map(|(k, v)| quoted(k) + 1 + json_len(v) + 1)
                    .sum::<usize>()
            }
        }
    }
    json_len(answer) + 1
}

/// Take the value out of an [`answered`] answer and [`wipe`] it, once the
/// answer was written; other answers are left as they are.
pub fn wipe_answer(answer: &mut Value) {
    if let Some(Value::String(value)) = answer.pointer_mut("/ok/value") {
        wipe(std::mem::take(value));
    }
}

/// `text`'s bytes set to zero in its own allocation (NUL is valid UTF-8,
/// so it stays a `String` without `unsafe`).
fn zero(text: &mut String) {
    let mut bytes = std::mem::take(text).into_bytes();
    bytes.fill(0);
    std::hint::black_box(&mut bytes);
    *text = String::from_utf8(bytes).unwrap_or_default();
}

/// A piece of model-written text as the dialog shows it: literal text, or a
/// character spelled out (`\n`, `\x1b`, `\u{202e}`), drawn apart so it can't
/// pass for typed text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Text(String),
    Escaped(String),
}

/// `text` as plain segments: control, bidi, invisible and line-separator
/// characters are spelled out, everything else is literal. A newline is
/// spelled out too: one value is one line (see [`block_lines`]).
pub fn segments(text: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut literal = String::new();
    for c in text.chars() {
        match spell(c) {
            Some(escaped) => {
                if !literal.is_empty() {
                    out.push(Segment::Text(std::mem::take(&mut literal)));
                }
                match out.last_mut() {
                    Some(Segment::Escaped(prev)) => prev.push_str(&escaped),
                    _ => out.push(Segment::Escaped(escaped)),
                }
            }
            None => literal.push(c),
        }
    }
    if !literal.is_empty() {
        out.push(Segment::Text(literal));
    }
    out
}

/// A `block` row's real lines (split at `\n`, and at `\r\n`), each as
/// [`segments`]. A trailing newline (`\n` or `\r\n`) doesn't add an empty
/// last line; a lone carriage return is never a line end, so it is spelled
/// out wherever it is.
pub fn block_lines(text: &str) -> Vec<Vec<Segment>> {
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    // `split_inclusive` keeps each line's `\n`: only a `\r` right before it
    // belongs to the line break.
    let mut lines: Vec<Vec<Segment>> = text
        .split_inclusive('\n')
        .map(|line| match line.strip_suffix('\n') {
            Some(line) => segments(line.strip_suffix('\r').unwrap_or(line)),
            None => segments(line),
        })
        .collect();
    // A text ending in a line break (after the trailing one was taken off)
    // has an empty last line, as `split` would give.
    if text.is_empty() || text.ends_with('\n') {
        lines.push(Vec::new());
    }
    lines
}

/// `segments` flattened back to a string, for a single-line label.
pub fn plain(text: &str) -> String {
    segments(text)
        .into_iter()
        .map(|s| match s {
            Segment::Text(t) | Segment::Escaped(t) => t,
        })
        .collect()
}

fn spell(c: char) -> Option<String> {
    let named = match c {
        '\n' => "\\n",
        '\r' => "\\r",
        '\t' => "\\t",
        '\0' => "\\0",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.into());
    }
    let code = c as u32;
    if code < 0x20 || code == 0x7f {
        return Some(format!("\\x{code:02x}"));
    }
    let hidden = (0x80..=0x9f).contains(&code)          // C1 controls
        || matches!(code, 0x061c | 0x200e | 0x200f)   // bidi marks
        || (0x202a..=0x202e).contains(&code)          // bidi embeddings, overrides
        || (0x2066..=0x2069).contains(&code)          // bidi isolates
        || (0x200b..=0x200d).contains(&code)          // zero-width space, joiners
        || matches!(code, 0x00ad | 0x034f | 0x115f | 0x1160 | 0x17b4 | 0x17b5 | 0x180e | 0x2060 | 0x2061..=0x2064 | 0x3164 | 0xfeff | 0xffa0)
        || matches!(code, 0x2028 | 0x2029)            // line, paragraph separators
        || (0xfff9..=0xfffb).contains(&code)          // interlinear annotations
        || (0xe0000..=0xe007f).contains(&code); // tags
    hidden.then(|| format!("\\u{{{code:x}}}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R1-003: lines come out one at a time, nothing past one is consumed,
    /// a line longer than the buffer still arrives whole, and an error (here
    /// after part of a line) is passed on with what was read.
    #[test]
    fn lines_are_read_one_at_a_time_into_the_callers_buffer() {
        let long = "x".repeat(1000);
        let text = format!("{{\"accepted\":true}}\n{long}\ntail");
        let mut reader = std::io::Cursor::new(text.as_bytes());
        let mut line = Vec::with_capacity(1);
        assert_eq!(read_line_wiped(&mut reader, &mut line).unwrap(), 18);
        assert_eq!(line, b"{\"accepted\":true}\n");
        assert_eq!(reader.position(), 18, "nothing past the line was read");
        assert_eq!(read_line_wiped(&mut reader, &mut line).unwrap(), 1001);
        assert_eq!(line, format!("{long}\n").as_bytes());
        assert_eq!(read_line_wiped(&mut reader, &mut line).unwrap(), 4);
        assert_eq!(line, b"tail");
        assert_eq!(read_line_wiped(&mut reader, &mut line).unwrap(), 0);
        assert!(line.is_empty());

        /// Two bytes, an interruption, then a timeout.
        struct Stalls(usize);
        impl std::io::Read for Stalls {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.0 += 1;
                match self.0 {
                    1 | 2 => {
                        buf[0] = b'{';
                        Ok(1)
                    }
                    3 => Err(std::io::ErrorKind::Interrupted.into()),
                    _ => Err(std::io::ErrorKind::WouldBlock.into()),
                }
            }
        }
        let error = read_line_wiped(&mut Stalls(0), &mut line).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
        assert_eq!(line, b"{{");
    }

    fn text(s: &str) -> Segment {
        Segment::Text(s.into())
    }
    fn esc(s: &str) -> Segment {
        Segment::Escaped(s.into())
    }

    #[test]
    fn reads_the_issue_requests() {
        assert_eq!(
            Request::parse(r#"{"op":"capabilities"}"#),
            Ok(Request::Capabilities)
        );

        let ask = Request::parse(
            r#"{"op":"ask","title":"Secret requested","rows":[
                {"label":"Name","value":"prod-db"},
                {"label":"Command that will receive this secret on stdin","value":"ssh host ./tool create-tenant","block":true}],
              "fieldLabel":"Secret:","toggle":{"label":"Also save to the vault as \"prod-db\"","suggested":true}}"#,
        )
        .unwrap();
        let Request::Ask(ask) = ask else {
            panic!("not ask")
        };
        assert_eq!(ask.title, "Secret requested");
        assert_eq!(ask.rows.len(), 2);
        assert!(!ask.rows[0].block && ask.rows[1].block);
        assert_eq!(ask.field_label.as_deref(), Some("Secret:"));
        assert_eq!(
            ask.toggle,
            Some(Toggle {
                label: "Also save to the vault as \"prod-db\"".into(),
                suggested: true
            })
        );

        let confirm = Request::parse(
            r#"{"op":"confirm","title":"Run with vault secret","rows":[],
              "question":"Run this command with the vault secret on its stdin?",
              "approveLabel":"Run","rejectLabel":"Reject","defaultAnswer":"approve"}"#,
        )
        .unwrap();
        let Request::Confirm(confirm) = confirm else {
            panic!("not confirm")
        };
        assert_eq!(confirm.default_answer, Answer::Approve);
        assert_eq!(confirm.approve_label.as_deref(), Some("Run"));
        assert_eq!(confirm.reject_label.as_deref(), Some("Reject"));
    }

    #[test]
    fn a_label_with_a_hidden_character_is_refused() {
        // Each single-line label: control, bidi or invisible characters are
        // a bad request, not something to spell out.
        for (field, request) in [
            ("title", r#"{"op":"ask","title":"Secret\u202erequested"}"#),
            (
                "rows[].label",
                r#"{"op":"ask","title":"t","rows":[{"label":"Na\nme","value":"v"}]}"#,
            ),
            (
                "fieldLabel",
                r#"{"op":"ask","title":"t","fieldLabel":"Secret\u0000:"}"#,
            ),
            (
                "toggle.label",
                r#"{"op":"ask","title":"t","toggle":{"label":"Save\u200b"}}"#,
            ),
            (
                "approveLabel",
                r#"{"op":"confirm","title":"t","question":"q","approveLabel":"Run\u001b[0m"}"#,
            ),
            (
                "rejectLabel",
                r#"{"op":"confirm","title":"t","question":"q","rejectLabel":"\tNo"}"#,
            ),
        ] {
            let refused = Request::parse(request).unwrap_err();
            assert!(
                refused.starts_with(&format!(
                    "{field} contains a control, bidi or invisible character"
                )),
                "{field}: {refused}"
            );
        }
        // Model-written values and the question are shown escaped instead.
        assert!(
            Request::parse(
                r#"{"op":"confirm","title":"t","question":"a\nb\u202e",
                  "rows":[{"label":"l","value":"x\u001b[31m\r\n","block":true}]}"#
            )
            .is_ok()
        );
    }

    #[test]
    fn an_answer_line_never_outgrows_its_buffer() {
        // Worst cases for JSON escaping: every byte a control character,
        // quotes and backslashes, multi-byte characters.
        let nasty: String = (0u8..0x20).map(char::from).collect::<String>() + "\"\\é日\u{1f511}";
        for answer in [
            answered(&nasty.repeat(50), true),
            answered("", false),
            cancelled(),
            confirmed(false),
            capabilities(),
            error("closed", nasty.clone()),
        ] {
            let reserved = line_capacity(&answer);
            let line = answer_line(&answer);
            assert!(line.len() <= reserved, "{} > {reserved}", line.len());
            assert_eq!(line.last(), Some(&b'\n'));
            let parsed: Value = serde_json::from_slice(&line).unwrap();
            assert_eq!(parsed, answer);
            wipe_bytes(line);
        }
    }

    #[test]
    fn enter_rejects_unless_the_request_says_approve() {
        let Ok(Request::Confirm(c)) =
            Request::parse(r#"{"op":"confirm","title":"t","question":"q"}"#)
        else {
            panic!()
        };
        assert_eq!(c.default_answer, Answer::Reject);
        assert!(
            Request::parse(
                r#"{"op":"confirm","title":"t","question":"q","defaultAnswer":"maybe"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_what_is_not_a_dialog() {
        for bad in [
            r#"{"op":"eval"}"#,
            r#"{"op":"ask"}"#,
            r#"{"op":"ask","title":"  "}"#,
            r#"{"op":"confirm","title":"t"}"#,
            "not json",
        ] {
            assert!(Request::parse(bad).is_err(), "{bad}");
        }
        let rows = vec![r#"{"label":"l","value":"v"}"#; MAX_ROWS + 1].join(",");
        assert_eq!(
            Request::parse(&format!(r#"{{"op":"ask","title":"t","rows":[{rows}]}}"#)),
            Err(format!("at most {MAX_ROWS} rows"))
        );
        let long = "x".repeat(MAX_TEXT + 1);
        assert!(
            Request::parse(&format!(
                r#"{{"op":"confirm","title":"t","question":"{long}"}}"#
            ))
            .unwrap_err()
            .starts_with("question is longer")
        );
        assert!(Request::parse(r#"{"op":"capabilities"}"#).is_ok_and(|r| !r.opens_dialog()));
    }

    #[test]
    fn answers_have_the_documented_shape() {
        assert_eq!(
            capabilities().to_string(),
            r#"{"ok":{"version":1,"ops":["ask","confirm"],"toggles":true}}"#
        );
        assert_eq!(
            answered("s3cret", false).to_string(),
            r#"{"ok":{"value":"s3cret","toggle":false}}"#
        );
        assert_eq!(cancelled().to_string(), r#"{"ok":{"cancelled":true}}"#);
        assert_eq!(confirmed(true).to_string(), r#"{"ok":{"approved":true}}"#);
        assert_eq!(
            error("busy", "a secret dialog is already open").to_string(),
            r#"{"error":{"kind":"busy","message":"a secret dialog is already open"}}"#
        );
    }

    #[test]
    fn model_text_is_shown_literally() {
        // Markup, mnemonics and escape sequences written as text stay text.
        for literal in [
            "<b>bold</b> <a href=x>link</a>",
            "_Run &Approve",
            r"a\nb \x1b[31m",
        ] {
            assert_eq!(segments(literal), vec![text(literal)]);
        }
        // Real control characters are spelled out, apart from the text.
        assert_eq!(
            segments("red\u{1b}[31mX"),
            vec![text("red"), esc("\\x1b"), text("[31mX")]
        );
        assert_eq!(
            segments("ok.txt\u{202e}gpj.exe"),
            vec![text("ok.txt"), esc("\\u{202e}"), text("gpj.exe")]
        );
        assert_eq!(segments("a\nb"), vec![text("a"), esc("\\n"), text("b")]);
        assert_eq!(segments("\r\n\t"), vec![esc("\\r\\n\\t")]);
        assert_eq!(
            segments("x\u{200b}\u{feff}\u{2028}"),
            vec![text("x"), esc("\\u{200b}\\u{feff}\\u{2028}")]
        );
        assert_eq!(segments("\u{85}\u{7f}"), vec![esc("\\u{85}\\x7f")]);
        assert_eq!(segments(""), vec![]);
        // Ordinary non-ASCII text is not touched.
        assert_eq!(
            segments("contraseña ✓ 日本"),
            vec![text("contraseña ✓ 日本")]
        );
        assert_eq!(plain("a\u{202e}b"), "a\\u{202e}b");
    }

    #[test]
    fn a_wiped_value_is_zeroed_where_it_lived() {
        let mut value = String::from("canary");
        let at = value.as_ptr();
        zero(&mut value);
        assert_eq!(value, "\0".repeat(6));
        assert_eq!(value.as_ptr(), at, "zeroed in place, not copied");
        wipe(String::from("canary"));
        wipe(String::new());
    }

    #[test]
    fn wiping_an_answer_takes_only_the_value_out() {
        let mut answer = answered("canary", true);
        wipe_answer(&mut answer);
        assert!(!answer.to_string().contains("canary"), "{answer}");
        assert_eq!(answer["ok"]["toggle"], true);
        // Answers without a value are left as they are.
        for other in [cancelled(), confirmed(true), error("busy", "b")] {
            let mut wiped = other.clone();
            wipe_answer(&mut wiped);
            assert_eq!(wiped, other);
        }
    }

    #[test]
    fn the_conversation_is_the_nearest_agent_above_the_command() {
        // 1 ← 100 (app) ← 200 (agent A) ← 300 (bash) ← 400 (gentle-secret);
        // 100 ← 250 (agent B) ← 260 (agent B's helper agent) ← 270.
        let parent = |pid: u32| match pid {
            400 => Some(300),
            300 => Some(200),
            200 | 250 => Some(100),
            270 => Some(260),
            260 => Some(250),
            100 => Some(1),
            _ => None,
        };
        assert_eq!(ancestors(400, parent), vec![400, 300, 200, 100, 1]);
        let owner = |pid, backends: &[u32]| owner(&ancestors(pid, parent), backends);
        assert_eq!(owner(400, &[250, 200]), Some(1));
        assert_eq!(owner(270, &[250, 200]), Some(0));
        // A nested agent that is itself a conversation wins over its parent.
        assert_eq!(owner(270, &[250, 260]), Some(1));
        // Not under any agent: the app itself, another process, init.
        assert_eq!(owner(100, &[250, 200]), None);
        assert_eq!(owner(999, &[250, 200]), None);
        assert_eq!(owner(1, &[250, 200]), None);
        assert_eq!(owner(400, &[]), None);
        // A cycle in a broken process table ends.
        assert_eq!(
            ancestors(5, |p| Some(if p == 5 { 6 } else { 5 })),
            vec![5, 6]
        );
        assert_eq!(ancestors(7, |p| Some(p + 1)).len(), 64, "bounded");
    }

    #[test]
    fn enter_waits_for_the_guard() {
        use std::time::Duration;
        assert!(!enter_ready(Duration::ZERO));
        assert!(!enter_ready(Duration::from_millis(ENTER_GUARD_MS - 1)));
        assert!(enter_ready(Duration::from_millis(ENTER_GUARD_MS)));
        assert!(enter_ready(Duration::from_secs(5)));
    }

    #[test]
    fn a_block_keeps_its_real_lines() {
        assert_eq!(
            block_lines("ssh host ./tool"),
            vec![vec![text("ssh host ./tool")]]
        );
        assert_eq!(
            block_lines("echo a\r\nrm -rf x\n"),
            vec![vec![text("echo a")], vec![text("rm -rf x")]]
        );
        assert_eq!(
            block_lines("a\n\nb"),
            vec![vec![text("a")], vec![], vec![text("b")]]
        );
        // Only a trailing "\n" or "\r\n" ends the last line: a lone
        // trailing carriage return is spelled out.
        assert_eq!(block_lines("x\r"), vec![vec![text("x"), esc("\\r")]]);
        assert_eq!(block_lines("a\r\r\n"), vec![vec![text("a"), esc("\\r")]]);
        assert_eq!(block_lines("x\r\n"), vec![vec![text("x")]]);
        // A lone carriage return or a line separator is not a line break.
        assert_eq!(
            block_lines("safe\rrm -rf /\u{2028}x"),
            vec![vec![
                text("safe"),
                esc("\\r"),
                text("rm -rf /"),
                esc("\\u{2028}"),
                text("x")
            ]]
        );
    }
}
