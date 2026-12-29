//! What the app keeps about each extension in its `settings.json`, under
//! [`KEY`] (docs/integrations.md, User extensions):
//!
//! ```json
//! "extensions": {
//!   "hello": {
//!     "enabled": true,
//!     "digest": "<sha-256 hex of extension.json and every .js file>",
//!     "disabled": { "reason": "overrun", "detail": "…", "at": 1765000000 },
//!     "settings": { "every-minutes": 30 }
//!   }
//! }
//! ```
//!
//! `disabled` is `null` unless the app disabled the extension (the person
//! turning it off leaves no reason); `at` is in seconds since 1970. A
//! malformed entry or field reads as its default, so a hand-edited file
//! never keeps the app from starting.

use std::collections::BTreeMap;

use gentle_core::extensions::{Budget, DisableReason, Fatal, is_valid_id};
use serde_json::{Map, Value, json};

/// The key in the app's `settings.json`.
pub const KEY: &str = "extensions";

/// One extension's saved state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    /// The person enabled it (and the app hasn't disabled it since).
    pub enabled: bool,
    /// The package's digest when the person enabled it.
    pub digest: String,
    /// Why the app disabled it, until the person enables it again.
    pub disabled: Option<Disabled>,
    /// The person's setting values, as stored (each checked against the
    /// declarations when used).
    pub settings: Map<String, Value>,
}

/// Why and when the app disabled an extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disabled {
    pub reason: Reason,
    /// The specifics in English, as an author reads them: the budget and
    /// the CPU time measured, or the error `main.js` threw.
    pub detail: String,
    /// Seconds since 1970.
    pub at: u64,
}

/// The kind of [`DisableReason`], stable in the file so Configuration can
/// explain it in the person's language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// A call went over its CPU budget (three times, or loading once).
    Overrun,
    /// `main.js` threw or didn't compile.
    LoadError,
    /// The heap reached its limit.
    OutOfMemory,
    /// The extension's thread failed.
    Panic,
}

impl Reason {
    pub fn code(self) -> &'static str {
        match self {
            Reason::Overrun => "overrun",
            Reason::LoadError => "load-error",
            Reason::OutOfMemory => "out-of-memory",
            Reason::Panic => "panic",
        }
    }

    fn from_code(code: &str) -> Option<Self> {
        [
            Reason::Overrun,
            Reason::LoadError,
            Reason::OutOfMemory,
            Reason::Panic,
        ]
        .into_iter()
        .find(|r| r.code() == code)
    }
}

impl Disabled {
    pub fn new(reason: &DisableReason, at: u64) -> Self {
        let (reason, detail) = match reason {
            DisableReason::Overrun {
                budget,
                limit,
                measured,
            } => {
                let call = match budget {
                    Budget::Load => "loading main.js",
                    Budget::Handler => "a timer or event handler",
                    Budget::Draw => "a canvas frame",
                };
                (
                    Reason::Overrun,
                    format!(
                        "{call} went over its {} ms CPU budget: {} ms",
                        limit.as_millis(),
                        measured.as_millis()
                    ),
                )
            }
            DisableReason::Fatal(Fatal::LoadError(message)) => (Reason::LoadError, message.clone()),
            DisableReason::Fatal(Fatal::OutOfMemory) => (
                Reason::OutOfMemory,
                "the heap reached its 32 MiB limit".to_string(),
            ),
            DisableReason::Fatal(Fatal::Panic(message)) => (Reason::Panic, message.clone()),
        };
        Self { reason, detail, at }
    }
}

/// Seconds since 1970 now.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The saved states in `value` (the key's value); entries whose key isn't a
/// valid id are dropped.
pub fn from_json(value: &Value) -> BTreeMap<String, Saved> {
    let Some(object) = value.as_object() else {
        return BTreeMap::new();
    };
    object
        .iter()
        .filter(|(id, _)| is_valid_id(id))
        .map(|(id, entry)| {
            let disabled = entry.get("disabled").and_then(|d| {
                Some(Disabled {
                    reason: Reason::from_code(d.get("reason")?.as_str()?)?,
                    detail: d.get("detail").and_then(Value::as_str)?.to_string(),
                    at: d.get("at").and_then(Value::as_u64).unwrap_or(0),
                })
            });
            let saved = Saved {
                enabled: entry
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                digest: entry
                    .get("digest")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                disabled,
                settings: entry
                    .get("settings")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
            };
            (id.clone(), saved)
        })
        .collect()
}

/// `saved` as the key's value.
pub fn to_json(saved: &BTreeMap<String, Saved>) -> Value {
    Value::Object(
        saved
            .iter()
            .map(|(id, s)| {
                let disabled = s.disabled.as_ref().map_or(
                    Value::Null,
                    |d| json!({ "reason": d.reason.code(), "detail": d.detail, "at": d.at }),
                );
                let entry = json!({
                    "enabled": s.enabled,
                    "digest": s.digest,
                    "disabled": disabled,
                    "settings": s.settings,
                });
                (id.clone(), entry)
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn saved_state_round_trips_and_bad_entries_read_as_defaults() {
        let mut saved = BTreeMap::new();
        saved.insert(
            "water".to_string(),
            Saved {
                enabled: false,
                digest: "ab12".to_string(),
                disabled: Some(Disabled::new(
                    &DisableReason::Overrun {
                        budget: Budget::Handler,
                        limit: Duration::from_millis(50),
                        measured: Duration::from_millis(73),
                    },
                    1_765_000_000,
                )),
                settings: [("every".to_string(), json!(30))].into_iter().collect(),
            },
        );
        let value = to_json(&saved);
        assert_eq!(
            value["water"]["disabled"],
            json!({
                "reason": "overrun",
                "detail": "a timer or event handler went over its 50 ms CPU budget: 73 ms",
                "at": 1_765_000_000u64,
            })
        );
        assert_eq!(from_json(&value), saved);

        let odd = json!({
            "Bad Id": { "enabled": true },
            "hello": { "enabled": "yes", "digest": 3, "disabled": { "reason": "?" }, "settings": [] },
        });
        let read = from_json(&odd);
        assert_eq!(read.len(), 1);
        assert_eq!(read["hello"], Saved::default());
        assert!(from_json(&json!("nope")).is_empty());
    }
}
