use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

/// One stdout record.
#[derive(Debug, Clone)]
pub enum Record {
    Response(Response),
    Ui(UiRequest),
    /// Any other record is a session event; kept as JSON because its shape
    /// depends on `type` and Pi adds event types over time.
    Event(Value),
    /// A blank line.
    Empty,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Response {
    pub id: Option<String>,
    #[serde(default)]
    pub command: String,
    pub success: bool,
    #[serde(default)]
    pub data: Value,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UiRequest {
    pub id: String,
    /// Dialogs auto-resolve on the agent side after this many milliseconds.
    pub timeout: Option<u64>,
    #[serde(flatten)]
    pub method: UiMethod,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "method")]
pub enum UiMethod {
    #[serde(rename = "select")]
    Select {
        #[serde(default)]
        title: String,
        #[serde(default)]
        options: Vec<String>,
    },
    #[serde(rename = "confirm")]
    Confirm {
        #[serde(default)]
        title: String,
        #[serde(default)]
        message: String,
    },
    #[serde(rename = "input")]
    Input {
        #[serde(default)]
        title: String,
        placeholder: Option<String>,
    },
    #[serde(rename = "editor")]
    Editor {
        #[serde(default)]
        title: String,
        prefill: Option<String>,
    },
    #[serde(rename = "notify")]
    Notify {
        #[serde(default)]
        message: String,
        #[serde(rename = "notifyType")]
        notify_type: Option<String>,
    },
    #[serde(rename = "setStatus")]
    SetStatus {
        #[serde(rename = "statusKey")]
        key: String,
        #[serde(rename = "statusText")]
        text: Option<String>,
    },
    #[serde(rename = "setWidget")]
    SetWidget {
        #[serde(rename = "widgetKey")]
        key: String,
        #[serde(rename = "widgetLines")]
        lines: Option<Vec<String>>,
        #[serde(rename = "widgetPlacement")]
        placement: Option<String>,
    },
    #[serde(rename = "setTitle")]
    SetTitle {
        #[serde(default)]
        title: String,
    },
    #[serde(rename = "set_editor_text")]
    SetEditorText {
        #[serde(default)]
        text: String,
    },
    #[serde(other)]
    Unknown,
}

impl UiMethod {
    /// Dialog methods block the extension until answered.
    pub fn is_dialog(&self) -> bool {
        matches!(
            self,
            Self::Select { .. } | Self::Confirm { .. } | Self::Input { .. } | Self::Editor { .. }
        )
    }

    /// Whether this dialog claims to be the Engram vault's passphrase
    /// prompt: any dialog whose title carries [`VAULT_PASSPHRASE_MARKER`].
    /// Its answer may be a secret, so it never reaches a tap, a relay or a
    /// log: only the window that asked for `unlock_vault` sees it, and that
    /// window shows a field only for [`Self::vault_passphrase_nonce`].
    pub fn is_vault_passphrase(&self) -> bool {
        match self {
            Self::Select { title, .. }
            | Self::Confirm { title, .. }
            | Self::Input { title, .. }
            | Self::Editor { title, .. } => title.contains(VAULT_PASSPHRASE_MARKER),
            _ => false,
        }
    }

    /// The nonce of a well-formed passphrase prompt: an `input` titled
    /// [`VAULT_PASSPHRASE_TITLE`] directly followed by it. Whether the nonce
    /// is one the session announced is the window's to check.
    pub fn vault_passphrase_nonce(&self) -> Option<&str> {
        match self {
            Self::Input { title, .. } => title
                .strip_prefix(VAULT_PASSPHRASE_TITLE)
                .filter(|nonce| !nonce.is_empty()),
            _ => None,
        }
    }

    /// Whether this dialog can take `answer`: any can be cancelled, a
    /// confirm takes yes or no, a select one of its options, an input or an
    /// editor any text.
    pub fn accepts(&self, answer: &crate::UiAnswer) -> bool {
        use crate::UiAnswer;
        match (self, answer) {
            (_, UiAnswer::Cancelled) => true,
            (Self::Confirm { .. }, UiAnswer::Confirmed(_)) => true,
            (Self::Select { options, .. }, UiAnswer::Value(value)) => options.contains(value),
            (Self::Input { .. } | Self::Editor { .. }, UiAnswer::Value(_)) => true,
            _ => false,
        }
    }
}

/// What every title claiming to be the vault passphrase prompt carries.
pub const VAULT_PASSPHRASE_MARKER: &str = "gentle-shell.vault-passphrase";

/// The start of the passphrase prompt's title: the session's `input` after
/// `unlock_vault` is titled this followed by the nonce its
/// `vault_passphrase_requested` event announced.
pub const VAULT_PASSPHRASE_TITLE: &str = "gentle-shell.vault-passphrase/v1:";

/// Parse one LF-terminated record (the terminator and an optional CR are stripped).
pub fn parse_record(line: &[u8]) -> Result<Record> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.iter().all(u8::is_ascii_whitespace) {
        return Ok(Record::Empty);
    }
    let value: Value = serde_json::from_slice(line)?;
    Ok(match value.get("type").and_then(Value::as_str) {
        Some("response") => Record::Response(serde_json::from_value(value)?),
        Some("extension_ui_request") => Record::Ui(serde_json::from_value(value)?),
        _ => Record::Event(value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_line_separators_stay_inside_one_record() {
        let line = "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"text_delta\",\"delta\":\"a\u{2028}b\"}}\r\n";
        let Record::Event(event) = parse_record(line.as_bytes()).unwrap() else {
            panic!("expected event");
        };
        assert_eq!(event["assistantMessageEvent"]["delta"], "a\u{2028}b");
    }

    #[test]
    fn responses_and_failures_parse() {
        let ok = br#"{"id":"gs-1","type":"response","command":"get_state","success":true,"data":{"isStreaming":false}}"#;
        let Record::Response(r) = parse_record(ok).unwrap() else {
            panic!()
        };
        assert_eq!(r.id.as_deref(), Some("gs-1"));
        assert!(r.success);
        assert_eq!(r.data["isStreaming"], false);

        let parse_error = br#"{"type":"response","command":"parse","success":false,"error":"bad"}"#;
        let Record::Response(r) = parse_record(parse_error).unwrap() else {
            panic!()
        };
        assert!(r.id.is_none() && !r.success);
        assert_eq!(r.error.as_deref(), Some("bad"));
    }

    #[test]
    fn ui_requests_map_wire_names() {
        let widget = br#"{"type":"extension_ui_request","id":"u1","method":"setWidget","widgetKey":"gentle-agents","widgetLines":["{}"]}"#;
        let Record::Ui(req) = parse_record(widget).unwrap() else {
            panic!()
        };
        assert_eq!(req.id, "u1");
        match req.method {
            UiMethod::SetWidget { key, lines, .. } => {
                assert_eq!(key, "gentle-agents");
                assert_eq!(lines.unwrap(), vec!["{}".to_string()]);
            }
            other => panic!("unexpected {other:?}"),
        }

        // A cleared status omits statusText.
        let clear = br#"{"type":"extension_ui_request","id":"u2","method":"setStatus","statusKey":"gentle:yolo"}"#;
        let Record::Ui(req) = parse_record(clear).unwrap() else {
            panic!()
        };
        assert!(matches!(req.method, UiMethod::SetStatus { text: None, .. }));

        let select = br#"{"type":"extension_ui_request","id":"u3","method":"select","title":"Allow?","options":["Allow","Block"],"timeout":1000}"#;
        let Record::Ui(req) = parse_record(select).unwrap() else {
            panic!()
        };
        assert!(req.method.is_dialog());

        let future = br#"{"type":"extension_ui_request","id":"u4","method":"somethingNew"}"#;
        let Record::Ui(req) = parse_record(future).unwrap() else {
            panic!()
        };
        assert!(matches!(req.method, UiMethod::Unknown));
    }

    #[test]
    fn any_dialog_carrying_the_marker_is_a_vault_prompt_but_only_an_input_has_a_nonce() {
        let parse = |line: &str| match parse_record(line.as_bytes()).unwrap() {
            Record::Ui(request) => request.method,
            other => panic!("unexpected {other:?}"),
        };
        let nonce = "0123456789abcdef0123456789abcdef";
        let marked = parse(&format!(
            r#"{{"type":"extension_ui_request","id":"v1","method":"input","title":"gentle-shell.vault-passphrase/v1:{nonce}","placeholder":"Engram vault passphrase"}}"#
        ));
        assert!(marked.is_vault_passphrase());
        assert_eq!(marked.vault_passphrase_nonce(), Some(nonce));
        // Marked without a usable nonce: still kept from taps, never a field.
        for claimed in [
            r#"{"type":"extension_ui_request","id":"v2","method":"input","title":"gentle-shell.vault-passphrase/v1"}"#,
            r#"{"type":"extension_ui_request","id":"v3","method":"input","title":"gentle-shell.vault-passphrase/v1:"}"#,
            r#"{"type":"extension_ui_request","id":"v4","method":"input","title":"Enter gentle-shell.vault-passphrase/v2:abc"}"#,
            r#"{"type":"extension_ui_request","id":"v5","method":"editor","title":"gentle-shell.vault-passphrase/v1:0123"}"#,
            r#"{"type":"extension_ui_request","id":"v6","method":"confirm","title":"gentle-shell.vault-passphrase/v1:0123"}"#,
            r#"{"type":"extension_ui_request","id":"v7","method":"select","title":"gentle-shell.vault-passphrase","options":["a"]}"#,
        ] {
            let method = parse(claimed);
            assert!(method.is_vault_passphrase(), "{claimed}");
            assert_eq!(method.vault_passphrase_nonce(), None, "{claimed}");
        }
        let plain =
            parse(r#"{"type":"extension_ui_request","id":"v8","method":"input","title":"Name?"}"#);
        assert!(!plain.is_vault_passphrase());
        assert_eq!(plain.vault_passphrase_nonce(), None);
    }
}
