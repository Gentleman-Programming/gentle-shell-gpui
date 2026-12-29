//! `extension.json`: what a package is and what it declares, validated before
//! any of its code runs. Every problem is reported at once, each naming its
//! field (`commands[1].id: …`), so an author fixes the file in one pass.
//! Unknown keys are ignored, so a newer manifest still loads where its
//! additions are not understood; a known key with the wrong type is an
//! error. The entry point is always [`MAIN`] at the package root.

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::localized::{self, Localized};
use super::settings::{self, SettingDecl};
use super::{is_valid_id, required_id, text_value};

/// The only contract version this app runs (ADR 0005, `api: 0`).
pub const API: u32 = 0;
/// The script the runtime loads, at the package root.
pub const MAIN: &str = "main.js";
/// Discovery reads at most this much of `extension.json`; a larger file is
/// not a manifest anyone wrote by hand and is rejected before parsing.
pub const MANIFEST_MAX_BYTES: usize = 64 * 1024;
/// The largest `main.js` the runtime loads: compiling it runs inside the
/// load budget, and 1 MiB of source is far beyond a hand-written extension.
pub const MAIN_MAX_BYTES: usize = 1024 * 1024;
/// Discovery looks at no more than this many folders in the extensions
/// folder, so a stray directory of thousands can't stall startup.
pub const PACKAGES_MAX: usize = 100;

pub const NAME_MAX: usize = 80;
pub const VERSION_MAX: usize = 32;
/// Shown under the name or a setting in Configuration: a paragraph.
pub const DESCRIPTION_MAX: usize = 500;
pub const TITLE_MAX: usize = 80;
pub const COMMANDS_MAX: usize = 32;
pub const SETTINGS_MAX: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub api: u32,
    pub id: String,
    pub name: Localized,
    pub version: String,
    pub description: Option<Localized>,
    pub commands: Vec<Command>,
    pub settings: Vec<SettingDecl>,
}

/// A palette entry; choosing it sends the `command` event with `id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub id: String,
    pub title: Localized,
}

impl Manifest {
    /// Parse and validate `extension.json` (at most [`MANIFEST_MAX_BYTES`]).
    /// Rules: `api` is [`API`] (a different number is reported alone, since
    /// the rest follows another contract); `id`, command and setting ids
    /// follow [`super::is_valid_id`] and are unique within their list;
    /// `name` and titles are 1–80 characters, `description` up to 500, each
    /// a string or a language → string object with `"en"`; `version` 1–32
    /// characters; at most 32 commands and 32 settings.
    pub fn parse(source: &str) -> Result<Self, Vec<String>> {
        if source.len() > MANIFEST_MAX_BYTES {
            return Err(vec![format!(
                "extension.json is larger than {} KiB",
                MANIFEST_MAX_BYTES / 1024
            )]);
        }
        let value: Value = serde_json::from_str(source)
            .map_err(|e| vec![format!("extension.json is not valid JSON: {e}")])?;
        let Some(obj) = value.as_object() else {
            return Err(vec!["extension.json must be a JSON object".to_string()]);
        };
        let mut errors = Vec::new();

        match obj.get("api") {
            None => errors.push("api: missing".to_string()),
            Some(Value::Number(n)) if n.as_u64() == Some(u64::from(API)) => {}
            Some(Value::Number(n)) => {
                return Err(vec![format!(
                    "api: needs a different version of Gentle Shell \
                     (extension api {n}, this app supports {API})"
                )]);
            }
            Some(_) => errors.push("api: must be a number".to_string()),
        }
        let id = required_id(obj, "id", &mut errors);
        let name = required(obj, "name", &mut errors)
            .map(|v| localized::parse(v, "name", 1, NAME_MAX, &mut errors))
            .unwrap_or_else(|| Localized::from(""));
        let version = required(obj, "version", &mut errors)
            .map(|v| text_value(v, "version", 1, VERSION_MAX, &mut errors))
            .unwrap_or_default();
        let description = obj
            .get("description")
            .map(|v| localized::parse(v, "description", 0, DESCRIPTION_MAX, &mut errors));
        let commands_list = list(obj, "commands", COMMANDS_MAX, &mut errors);
        let commands = commands_list
            .iter()
            .enumerate()
            .filter_map(|(i, v)| parse_command(v, &format!("commands[{i}]"), &mut errors))
            .collect::<Vec<_>>();
        duplicates(commands_list, "commands", &mut errors);
        let settings_list = list(obj, "settings", SETTINGS_MAX, &mut errors);
        let settings = settings_list
            .iter()
            .enumerate()
            .filter_map(|(i, v)| settings::parse_decl(v, &format!("settings[{i}]"), &mut errors))
            .collect::<Vec<_>>();
        duplicates(settings_list, "settings", &mut errors);

        if errors.is_empty() {
            Ok(Self {
                api: API,
                id,
                name,
                version,
                description,
                commands,
                settings,
            })
        } else {
            Err(errors)
        }
    }
}

/// A package's folder must carry its id, so the folder the person sees in
/// the extensions folder and the id the app stores (enabled state, storage)
/// always name the same thing, and two packages can't claim one id.
pub fn validate_folder(folder_name: &str, manifest: &Manifest) -> Result<(), String> {
    if folder_name == manifest.id {
        Ok(())
    } else {
        Err(format!(
            "the folder \"{folder_name}\" must be named after the extension id \"{}\"",
            manifest.id
        ))
    }
}

fn required<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    errors: &mut Vec<String>,
) -> Option<&'a Value> {
    let value = obj.get(key);
    if value.is_none() {
        errors.push(format!("{key}: missing"));
    }
    value
}

/// An optional array of at most `max` items; missing is empty.
fn list<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    max: usize,
    errors: &mut Vec<String>,
) -> &'a [Value] {
    match obj.get(key) {
        None => &[],
        Some(Value::Array(items)) if items.len() > max => {
            errors.push(format!("{key}: at most {max} entries"));
            &[]
        }
        Some(Value::Array(items)) => items,
        Some(_) => {
            errors.push(format!("{key}: must be a list"));
            &[]
        }
    }
}

fn parse_command(value: &Value, path: &str, errors: &mut Vec<String>) -> Option<Command> {
    let Some(obj) = value.as_object() else {
        errors.push(format!("{path}: must be an object"));
        return None;
    };
    let before = errors.len();
    let id = required_id(obj, &format!("{path}.id"), errors);
    let title_path = format!("{path}.title");
    let title = match obj.get("title") {
        Some(v) => localized::parse(v, &title_path, 1, TITLE_MAX, errors),
        None => {
            errors.push(format!("{title_path}: missing"));
            Localized::from("")
        }
    };
    (errors.len() == before).then_some(Command { id, title })
}

/// Report once each valid id that more than one entry of a list has,
/// whatever else is wrong with those entries.
fn duplicates(entries: &[Value], list: &str, errors: &mut Vec<String>) {
    let (mut seen, mut reported) = (HashSet::new(), HashSet::new());
    for id in entries
        .iter()
        .filter_map(|entry| entry.get("id")?.as_str())
        .filter(|id| is_valid_id(id))
    {
        if !seen.insert(id) && reported.insert(id) {
            errors.push(format!("{list}: duplicate id \"{id}\""));
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::extensions::{ID_RULE, SettingKind};

    fn base() -> Value {
        json!({ "api": 0, "id": "water", "name": "Water reminder", "version": "0.1.0" })
    }

    fn with(key: &str, value: Value) -> String {
        let mut m = base();
        m[key] = value;
        m.to_string()
    }

    fn errors(source: &str) -> Vec<String> {
        Manifest::parse(source).expect_err("should be rejected")
    }

    #[test]
    fn a_minimal_manifest_parses_and_ignores_unknown_keys_and_main() {
        let mut m = base();
        m["future"] = json!({ "anything": [1] });
        m["main"] = json!("../elsewhere.js");
        let m = Manifest::parse(&m.to_string()).unwrap();
        assert_eq!(
            (m.api, m.id.as_str(), m.name.en.as_str()),
            (0, "water", "Water reminder")
        );
        assert_eq!(m.description, None);
        assert!(m.commands.is_empty() && m.settings.is_empty());
    }

    #[test]
    fn a_full_manifest_keeps_its_localized_text_commands_and_settings() {
        let mut m = base();
        m["name"] = json!({ "en": "Water reminder", "es": "Recordatorio de agua" });
        m["description"] = json!("Drink water.");
        m["commands"] =
            json!([{ "id": "show", "title": { "en": "Show now", "es": "Mostrar ahora" } }]);
        m["settings"] = json!([
            { "id": "every-minutes", "type": "choice", "title": "Every", "choices": [20, 30, 60], "default": 60 },
            { "id": "enabled", "type": "toggle", "title": "Remind me", "default": true }
        ]);
        let m = Manifest::parse(&m.to_string()).unwrap();
        assert_eq!(m.name.get("es"), "Recordatorio de agua");
        assert_eq!(
            m.description.as_ref().map(|d| d.get("es")),
            Some("Drink water.")
        );
        assert_eq!(m.commands[0].id, "show");
        assert_eq!(m.commands[0].title.get("es"), "Mostrar ahora");
        let ids: Vec<_> = m.settings.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["every-minutes", "enabled"]);
        assert_eq!(m.settings[1].kind, SettingKind::Toggle);
        assert_eq!(m.settings[1].default, json!(true));
    }

    #[test]
    fn only_api_zero_runs_and_another_version_is_the_only_error() {
        let other = |api: Value| {
            let mut m = json!({ "api": api, "id": "Bad id" });
            m["name"] = json!(5);
            errors(&m.to_string())
        };
        assert_eq!(
            other(json!(1)),
            [
                "api: needs a different version of Gentle Shell (extension api 1, this app supports 0)"
            ]
        );
        assert_eq!(
            other(json!(-1)),
            [
                "api: needs a different version of Gentle Shell (extension api -1, this app supports 0)"
            ]
        );
        assert_eq!(errors(&with("api", json!("0"))), ["api: must be a number"]);
        let mut missing = base();
        missing.as_object_mut().unwrap().remove("api");
        assert_eq!(errors(&missing.to_string()), ["api: missing"]);
    }

    #[test]
    fn the_id_must_be_a_safe_directory_name() {
        for bad in [
            "..", "../evil", "a/b", "a\\b", "Water", "a--b", "", "con", "lpt1",
        ] {
            assert_eq!(
                errors(&with("id", json!(bad))),
                [format!("id: {ID_RULE}")],
                "{bad}"
            );
        }
        assert!(Manifest::parse(&with("id", json!("a".repeat(64)))).is_ok());
        assert_eq!(
            errors(&with("id", json!("a".repeat(65)))),
            [format!("id: {ID_RULE}")]
        );
        assert_eq!(errors(&with("id", json!(7))), ["id: must be a string"]);
    }

    #[test]
    fn the_folder_must_be_named_after_the_id() {
        let m = Manifest::parse(&base().to_string()).unwrap();
        assert_eq!(validate_folder("water", &m), Ok(()));
        assert_eq!(
            validate_folder("Water", &m),
            Err("the folder \"Water\" must be named after the extension id \"water\"".to_string())
        );
    }

    #[test]
    fn name_description_and_version_lengths_are_bounded() {
        assert!(Manifest::parse(&with("name", json!("n".repeat(80)))).is_ok());
        assert_eq!(
            errors(&with("name", json!("n".repeat(81)))),
            ["name: must be at most 80 characters"]
        );
        assert_eq!(
            errors(&with("name", json!("  "))),
            ["name: must not be empty"]
        );
        assert_eq!(
            errors(&with("name", json!({ "es": "Agua" }))),
            ["name: must include \"en\""]
        );
        assert!(Manifest::parse(&with("description", json!("d".repeat(500)))).is_ok());
        assert_eq!(
            errors(&with("description", json!("d".repeat(501)))),
            ["description: must be at most 500 characters"]
        );
        assert_eq!(
            errors(&with("version", json!(""))),
            ["version: must not be empty"]
        );
        assert!(Manifest::parse(&with("version", json!("v".repeat(32)))).is_ok());
        assert_eq!(
            errors(&with("version", json!("v".repeat(33)))),
            ["version: must be at most 32 characters"]
        );
    }

    #[test]
    fn commands_need_unique_valid_ids_and_titles() {
        let errs = errors(&with(
            "commands",
            json!([
                { "id": "show", "title": "Show" },
                { "id": "show", "title": "Again" },
                { "id": "Bad", "title": "t".repeat(81) },
                { "id": "untitled" },
                "show"
            ]),
        ));
        assert_eq!(
            errs,
            [
                format!("commands[2].id: {ID_RULE}"),
                "commands[2].title: must be at most 80 characters".to_string(),
                "commands[3].title: missing".to_string(),
                "commands[4]: must be an object".to_string(),
                "commands: duplicate id \"show\"".to_string(),
            ]
        );
        // Compared even when another field of the entry is wrong, and each
        // id reported once; ids that are wrong themselves are not compared.
        assert_eq!(
            errors(&with(
                "commands",
                json!([{ "id": "show", "title": "Show" }, { "id": "show" }]),
            )),
            [
                "commands[1].title: missing",
                "commands: duplicate id \"show\"",
            ]
        );
        assert_eq!(
            errors(&with(
                "commands",
                json!([{ "id": "a", "title": "A" }, { "id": "a", "title": "A" }, { "id": "a" }]),
            )),
            ["commands[2].title: missing", "commands: duplicate id \"a\""]
        );
        assert_eq!(
            errors(&with(
                "commands",
                json!([{ "id": "Bad", "title": "A" }, { "id": "Bad", "title": "B" }]),
            )),
            [
                format!("commands[0].id: {ID_RULE}"),
                format!("commands[1].id: {ID_RULE}"),
            ]
        );
        let many: Vec<_> = (0..33)
            .map(|i| json!({ "id": format!("c{i}"), "title": "T" }))
            .collect();
        assert_eq!(
            errors(&with("commands", json!(many))),
            ["commands: at most 32 entries"]
        );
        assert!(Manifest::parse(&with("commands", json!(many[..32]))).is_ok());
        assert_eq!(
            errors(&with("commands", json!({}))),
            ["commands: must be a list"]
        );
    }

    #[test]
    fn settings_need_unique_ids_and_are_capped() {
        let errs = errors(&with(
            "settings",
            json!([
                { "id": "on", "type": "toggle", "title": "On", "default": true },
                { "id": "on", "type": "toggle", "title": "Again", "default": false }
            ]),
        ));
        assert_eq!(errs, ["settings: duplicate id \"on\""]);
        assert_eq!(
            errors(&with(
                "settings",
                json!([
                    { "id": "on", "type": "toggle", "title": "On", "default": true },
                    { "id": "on", "type": "toggle", "title": "Again" }
                ]),
            )),
            [
                "settings[1].default: missing",
                "settings: duplicate id \"on\"",
            ]
        );
        let many: Vec<_> = (0..33)
            .map(|i| json!({ "id": format!("s{i}"), "type": "toggle", "title": "T", "default": true }))
            .collect();
        assert_eq!(
            errors(&with("settings", json!(many))),
            ["settings: at most 32 entries"]
        );
        assert!(Manifest::parse(&with("settings", json!(many[..32]))).is_ok());
    }

    #[test]
    fn every_problem_is_reported_at_once() {
        let errs = errors(r#"{ "api": 0, "id": "a..b", "name": 5 }"#);
        assert_eq!(
            errs,
            [
                format!("id: {ID_RULE}"),
                "name: must be a string or an object of language → string".to_string(),
                "version: missing".to_string(),
            ]
        );
        assert_eq!(errors("[]"), ["extension.json must be a JSON object"]);
        let bad = errors("{");
        assert!(bad.len() == 1 && bad[0].starts_with("extension.json is not valid JSON"));
    }

    #[test]
    fn an_oversized_manifest_is_rejected_before_parsing() {
        let source = base().to_string();
        let at_limit = format!("{source}{}", " ".repeat(MANIFEST_MAX_BYTES - source.len()));
        assert!(Manifest::parse(&at_limit).is_ok());
        assert_eq!(
            errors(&format!("{at_limit} ")),
            ["extension.json is larger than 64 KiB"]
        );
    }
}
