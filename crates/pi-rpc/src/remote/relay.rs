//! The session relay's messages: what a paired device and its host say over
//! a [`super::Connection`] after `hello`, in protocol version
//! [`super::PROTOCOL_VERSION`]. A session is one of the host's agent tabs;
//! the relay forwards its own RPC records (Pi's events, UI requests and
//! responses) and translates only ids.
//!
//! A device sends:
//!
//! - `{"type":"list"}`: the host answers `sessions`.
//! - `{"type":"attach","session":"…"}`: the host sends `snapshot`, then an
//!   `event` for each record the session's backend writes, in order.
//! - `{"type":"detach","session":"…"}`: the host answers `detached`.
//! - `{"type":"request","session":"…","id":"…","command":{…}}`: any RPC
//!   command of an attached session; the host answers `response` with the
//!   device's `id`. Answers to questions go in `answer`, and prompts the
//!   window's own channels correlate (`/gentle:desktop`, `/gentle-ui:event`)
//!   are not relayed.
//! - `{"type":"answer","session":"…","id":"…","confirmed":true}` (or
//!   `"value":"…"`, or `"cancelled":true`): answers the attached session's
//!   question `id`. The first answer wins, from the window or any device.
//!
//! The host sends:
//!
//! - `{"type":"sessions","sessions":[{"id":"…","title":"…"}]}`: on `list`,
//!   and whenever a session opens, closes or is renamed.
//! - `{"type":"snapshot","session":"…","messages":[…],"state":{…},"questions":[…]}`:
//!   the backend's `get_messages` and `get_state` data and the open
//!   questions (`extension_ui_request` records).
//! - `{"type":"event","session":"…","record":{…}}`
//! - `{"type":"response","session":"…","id":"…","record":{…}}`: the
//!   backend's response record, its `id` the device's.
//! - `{"type":"resolved","session":"…","id":"…"}`: a question was answered,
//!   or ended unanswered (its timeout passed, or its run was aborted).
//! - `{"type":"detached","session":"…","reason":"…"}`: on `detach`, when the
//!   session closes or its backend stops, and when the host stops.
//! - `{"type":"error","message":"…"}`, with the `session` and `id` of the
//!   message it refuses when it has them; nothing changed.
//! - `{"type":"refused","reason":"…"}`: the host can't serve this
//!   connection (it could not read its device list to check this device
//!   is still paired); it closes the connection, and nothing the device sent
//!   is handled. Connecting again may succeed.

use crate::UiAnswer;
use crate::desktop_rpc::PROMPT_COMMAND;
use serde_json::{Map, Value, json};

/// The longest session or request id a device may send.
const ID_LIMIT: usize = 256;

/// Prompts a device may not send, because their answers reach the window by
/// a channel of its own: the Desktop channel's requests, and the generative
/// UI's events, whose outcome the window takes by surface id
/// (`gentle_core::genui::EVENT_COMMAND`, which this crate can't depend on:
/// the app's tests check the two match).
pub const WINDOW_PROMPTS: [&str; 2] = [PROMPT_COMMAND, "/gentle-ui:event"];

/// A message from a device, validated.
#[derive(Debug, Clone)]
pub enum DeviceMessage {
    List,
    Attach {
        session: String,
    },
    Detach {
        session: String,
    },
    /// `command` has a `type` and no `id`.
    Request {
        session: String,
        id: String,
        command: Value,
    },
    Answer {
        session: String,
        id: String,
        answer: UiAnswer,
    },
}

impl DeviceMessage {
    /// Validate a message from a device: every field it needs, with its
    /// type; why not, otherwise.
    pub fn parse(message: &Value) -> Result<Self, String> {
        let kind = message["type"].as_str().ok_or("a message needs a type")?;
        Ok(match kind {
            "list" => Self::List,
            "attach" => Self::Attach {
                session: id(message, "session")?,
            },
            "detach" => Self::Detach {
                session: id(message, "session")?,
            },
            "request" => Self::Request {
                session: id(message, "session")?,
                id: id(message, "id")?,
                command: command(&message["command"])?,
            },
            "answer" => Self::Answer {
                session: id(message, "session")?,
                id: id(message, "id")?,
                answer: answer(message)?,
            },
            other => return Err(format!("unknown message type {other:?}")),
        })
    }
}

/// `message[field]` as an id: a string of 1 to [`ID_LIMIT`] bytes.
fn id(message: &Value, field: &str) -> Result<String, String> {
    match message[field].as_str() {
        Some(id) if !id.is_empty() && id.len() <= ID_LIMIT => Ok(id.to_string()),
        _ => Err(format!("{field} must be text of 1 to {ID_LIMIT} bytes")),
    }
}

fn command(command: &Value) -> Result<Value, String> {
    let Some(object) = command.as_object() else {
        return Err("a request needs a command object".into());
    };
    match object.get("type").and_then(Value::as_str) {
        None | Some("") => return Err("a command needs a type".into()),
        Some(kind) if starts_with(kind, "extension_ui_response") => {
            return Err("questions are answered with an answer message".into());
        }
        Some(_) => {}
    }
    match object.get("message") {
        None => {}
        Some(Value::String(text)) => {
            if WINDOW_PROMPTS
                .iter()
                .any(|prefix| starts_with(text, prefix))
            {
                return Err("prompts for the window's own channels are not relayed".into());
            }
        }
        Some(_) => return Err("a command's message must be text".into()),
    }
    let mut object: Map<String, Value> = object.clone();
    // The host numbers it.
    object.remove("id");
    Ok(Value::Object(object))
}

/// Whether `text` starts with `prefix`, in any case and after any leading
/// whitespace or byte order marks.
fn starts_with(text: &str, prefix: &str) -> bool {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    text.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

fn answer(message: &Value) -> Result<UiAnswer, String> {
    let field = |name| message.get(name).filter(|value| !value.is_null());
    match (field("value"), field("confirmed"), field("cancelled")) {
        (Some(Value::String(value)), None, None) => Ok(UiAnswer::Value(value.clone())),
        (None, Some(Value::Bool(confirmed)), None) => Ok(UiAnswer::Confirmed(*confirmed)),
        (None, None, Some(Value::Bool(true))) => Ok(UiAnswer::Cancelled),
        _ => Err(
            "an answer needs one of value (text), confirmed (true or false) or cancelled (true)"
                .into(),
        ),
    }
}

/// `sessions`: each session's id and title.
pub fn sessions(list: &[(String, String)]) -> Value {
    let list: Vec<Value> = list
        .iter()
        .map(|(id, title)| json!({"id": id, "title": title}))
        .collect();
    json!({"type": "sessions", "sessions": list})
}

pub fn snapshot(session: &str, messages: Value, state: Value, questions: Vec<Value>) -> Value {
    json!({"type": "snapshot", "session": session, "messages": messages, "state": state,
        "questions": questions})
}

pub fn event(session: &str, record: Value) -> Value {
    json!({"type": "event", "session": session, "record": record})
}

/// `response` for the device's request `id`: the backend's `record`, with
/// that id in place of the host's.
pub fn response(session: &str, id: &str, mut record: Value) -> Value {
    record["id"] = json!(id);
    json!({"type": "response", "session": session, "id": id, "record": record})
}

pub fn resolved(session: &str, id: &str) -> Value {
    json!({"type": "resolved", "session": session, "id": id})
}

pub fn detached(session: &str, reason: &str) -> Value {
    json!({"type": "detached", "session": session, "reason": reason})
}

pub fn refused(reason: &str) -> Value {
    json!({"type": "refused", "reason": reason})
}

/// `attach`, from a device.
pub fn attach(session: &str) -> Value {
    json!({"type": "attach", "session": session})
}

/// `detach`, from a device.
pub fn detach(session: &str) -> Value {
    json!({"type": "detach", "session": session})
}

/// `request`, from a device: `command` under the device's `id`.
pub fn request(session: &str, id: &str, command: Value) -> Value {
    json!({"type": "request", "session": session, "id": id, "command": command})
}

/// `answer`, from a device, to the question `id`.
pub fn answer_to(session: &str, id: &str, answer: &UiAnswer) -> Value {
    let mut message = json!({"type": "answer", "session": session, "id": id});
    match answer {
        UiAnswer::Value(value) => message["value"] = json!(value),
        UiAnswer::Confirmed(confirmed) => message["confirmed"] = json!(confirmed),
        UiAnswer::Cancelled => message["cancelled"] = json!(true),
    }
    message
}

/// `error` for the device's `message`, refused for `reason`; it carries the
/// message's `session` and `id` when they are text.
pub fn error(message: &Value, reason: &str) -> Value {
    let mut error = json!({"type": "error", "message": reason});
    for field in ["session", "id"] {
        if let Some(text) = message.get(field).filter(|value| value.is_string()) {
            error[field] = text.clone();
        }
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_messages_parse_and_commands_lose_their_id() {
        assert!(matches!(
            DeviceMessage::parse(&json!({"type": "list"})),
            Ok(DeviceMessage::List)
        ));
        let request = json!({"type": "request", "session": "7", "id": "a",
            "command": {"type": "prompt", "message": "hi", "id": "x"}});
        let Ok(DeviceMessage::Request {
            session,
            id,
            command,
        }) = DeviceMessage::parse(&request)
        else {
            panic!("refused");
        };
        assert_eq!((session.as_str(), id.as_str()), ("7", "a"));
        assert_eq!(command, json!({"type": "prompt", "message": "hi"}));
        let answer = json!({"type": "answer", "session": "7", "id": "q", "value": "yes"});
        assert!(matches!(
            DeviceMessage::parse(&answer),
            Ok(DeviceMessage::Answer { answer: UiAnswer::Value(value), .. }) if value == "yes"
        ));
    }

    #[test]
    fn malformed_messages_are_refused_with_a_reason() {
        let long = "x".repeat(ID_LIMIT + 1);
        for message in [
            json!("list"),
            json!({"type": 1}),
            json!({"type": "teleport"}),
            json!({"type": "attach"}),
            json!({"type": "attach", "session": ""}),
            json!({"type": "attach", "session": long}),
            json!({"type": "detach", "session": 7}),
            json!({"type": "request", "session": "7", "id": "1"}),
            json!({"type": "request", "session": "7", "id": "1", "command": {"tag": "x"}}),
            json!({"type": "request", "session": "7", "command": {"type": "abort"}}),
            json!({"type": "request", "session": "7", "id": "1",
                "command": {"type": "extension_ui_response", "id": "q", "cancelled": true}}),
            json!({"type": "request", "session": "7", "id": "1",
                "command": {"type": "prompt", "message": " /gentle:desktop {}"}}),
            json!({"type": "answer", "session": "7", "id": "q"}),
            json!({"type": "answer", "session": "7", "id": "q", "value": 3}),
            json!({"type": "answer", "session": "7", "id": "q", "cancelled": false}),
            json!({"type": "answer", "session": "7", "id": "q", "value": "a", "confirmed": true}),
        ] {
            let refused = DeviceMessage::parse(&message);
            assert!(
                refused.as_ref().is_err_and(|reason| !reason.is_empty()),
                "{message}"
            );
        }
    }

    fn request(command: Value) -> Value {
        json!({"type": "request", "session": "7", "id": "1", "command": command})
    }

    #[test]
    fn commands_that_bypass_the_tab_are_refused_however_they_are_spelled() {
        let mut refused = Vec::new();
        for prefix in ["/gentle:desktop", "/gentle-ui:event"] {
            let spellings = [
                prefix.to_string(),
                prefix.to_uppercase(),
                prefix.replacen("/gentle", "/Gentle", 1),
                format!("{prefix}:2"),
            ];
            for lead in [
                "",
                " ",
                "   ",
                "\t",
                "\n",
                "\u{a0}",
                "\u{feff}",
                " \u{feff}\t",
            ] {
                for spelled in &spellings {
                    for kind in ["prompt", "steer", "follow_up"] {
                        let message = format!("{lead}{spelled} {{}}");
                        refused.push(request(json!({"type": kind, "message": message})));
                    }
                }
            }
        }
        for kind in [
            "extension_ui_response",
            "EXTENSION_UI_RESPONSE",
            "Extension_Ui_Response",
            " extension_ui_response",
            "\textension_ui_response",
            "\u{a0}extension_ui_response",
            "\u{feff}extension_ui_response",
        ] {
            refused.push(request(json!({"type": kind, "id": "q", "cancelled": true})));
        }
        for message in [
            json!(5),
            json!(null),
            json!(true),
            json!(["/gentle:desktop {}"]),
        ] {
            refused.push(request(json!({"type": "prompt", "message": message})));
        }
        let long = "x".repeat(ID_LIMIT + 1);
        let wide = format!("{}é", "x".repeat(ID_LIMIT - 1));
        for id in [long, wide] {
            refused.push(json!({"type": "attach", "session": id}));
            refused.push(json!({"type": "request", "session": "7", "id": id,
                "command": {"type": "abort"}}));
        }
        for message in refused {
            let parsed = DeviceMessage::parse(&message);
            assert!(
                parsed.as_ref().is_err_and(|reason| !reason.is_empty()),
                "{message} was not refused"
            );
        }

        let longest = "x".repeat(ID_LIMIT);
        for message in [
            json!({"type": "attach", "session": longest}),
            json!({"type": "request", "session": longest, "id": longest,
                "command": {"type": "abort"}}),
            request(json!({"type": "prompt", "message": "run /gentle:desktop later"})),
            request(json!({"type": "steer", "message": "/gentle:guide"})),
            request(json!({"type": "abort"})),
        ] {
            assert!(
                DeviceMessage::parse(&message).is_ok(),
                "{message} was refused"
            );
        }
    }

    #[test]
    fn errors_name_what_they_refuse_and_responses_carry_the_device_id() {
        let message = json!({"type": "answer", "session": "7", "id": "q", "value": 1});
        assert_eq!(
            error(&message, "no"),
            json!({"type": "error", "message": "no", "session": "7", "id": "q"})
        );
        assert_eq!(
            error(&json!({"id": 4}), "no"),
            json!({"type": "error", "message": "no"})
        );
        let record = json!({"type": "response", "id": "gs-9", "success": true});
        assert_eq!(
            response("7", "a", record),
            json!({"type": "response", "session": "7", "id": "a",
                "record": {"type": "response", "id": "a", "success": true}})
        );
    }

    #[test]
    fn more_spellings_of_refused_commands_and_non_text_messages_are_refused() {
        let req = |command: Value| json!({"type": "request", "session": "7", "id": "1", "command": command});
        for lead in [
            "\u{2028}",
            "\u{3000}",
            "\u{85}",
            "\u{1680}",
            "\u{202f}",
            "\u{feff}\u{feff} ",
            "\r\n",
        ] {
            for p in ["/gentle:desktop", "/GENTLE-UI:EVENT", "/gEnTlE-Ui:EvEnT"] {
                for kind in ["prompt", "steer", "follow_up", "anything"] {
                    let m = req(json!({"type": kind, "message": format!("{lead}{p}")}));
                    assert!(DeviceMessage::parse(&m).is_err(), "{m} accepted");
                }
            }
        }
        for message in [json!({}), json!([]), json!(1.5), json!(false)] {
            let m = req(json!({"type": "prompt", "message": message}));
            assert_eq!(
                DeviceMessage::parse(&m).unwrap_err(),
                "a command's message must be text"
            );
        }
        let multibyte = req(json!({"type": "prompt", "message": "/gentle:deskto\u{e9}"}));
        assert!(DeviceMessage::parse(&multibyte).is_ok());
        let steer = req(json!({"type": "steer", "message": "/gentle:desktop"}));
        assert!(DeviceMessage::parse(&steer).is_err());
    }
}
