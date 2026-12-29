//! Settings an extension declares in its manifest. The core draws them in
//! Configuration, keeps their values and hands the extension the current
//! ones; the extension never sees a value its declaration doesn't allow.
//!
//! Kinds: `toggle` (a boolean), `choice` (one of a list of numbers or of
//! strings, with optional localized `labels`), `text` (up to `maxLength`
//! characters, at most 1024) and `number` (optional `min`, `max`, and `step`,
//! which only paces the control: any number in range is accepted).

use std::cmp::Ordering;

use serde_json::{Map, Number, Value};

use super::localized::{self, Localized};
use super::manifest::{DESCRIPTION_MAX, TITLE_MAX};
use super::{required_id, text_value};

pub const CHOICES_MAX: usize = 32;
/// A string choice is shown when it has no label, so it is as long as a title.
pub const CHOICE_TEXT_MAX: usize = 80;
pub const TEXT_MAX_LENGTH: usize = 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct SettingDecl {
    pub id: String,
    pub title: Localized,
    pub description: Option<Localized>,
    pub kind: SettingKind,
    /// Valid for `kind`; for a choice, the declared choice itself.
    pub default: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SettingKind {
    Toggle,
    Choice {
        /// All numbers or all strings, without repeats.
        choices: Vec<Value>,
        /// One per choice when present.
        labels: Option<Vec<Localized>>,
    },
    Text {
        max_length: usize,
    },
    Number {
        /// Kept as declared, so `20` stays a whole number.
        min: Option<Number>,
        max: Option<Number>,
        step: Option<f64>,
    },
}

impl SettingKind {
    /// `value` as this kind stores it, or why it doesn't fit. A choice
    /// matches by value (`20.0` is the choice `20`) and comes back as
    /// declared; a number must be one JavaScript holds exactly.
    pub fn check(&self, value: &Value) -> Result<Value, String> {
        match self {
            SettingKind::Toggle => match value {
                Value::Bool(_) => Ok(value.clone()),
                _ => Err("must be true or false".to_string()),
            },
            SettingKind::Choice { .. } if value.as_number().is_some_and(|n| !exact_in_js(n)) => {
                Err(NOT_EXACT.to_string())
            }
            SettingKind::Choice { choices, .. } => choices
                .iter()
                .find(|c| same(c, value))
                .cloned()
                .ok_or_else(|| {
                    let list: Vec<String> = choices.iter().map(Value::to_string).collect();
                    format!("must be one of {}", list.join(", "))
                }),
            SettingKind::Text { max_length } => match value.as_str() {
                Some(text) if text.chars().count() <= *max_length => Ok(value.clone()),
                Some(_) => Err(format!("must be at most {max_length} characters")),
                None => Err("must be a string".to_string()),
            },
            SettingKind::Number { min, max, .. } => {
                let Value::Number(n) = value else {
                    return Err("must be a number".to_string());
                };
                if !exact_in_js(n) {
                    Err(NOT_EXACT.to_string())
                } else if let Some(min) = min
                    .as_ref()
                    .filter(|min| compare(n, min) == Some(Ordering::Less))
                {
                    Err(format!("must be at least {min}"))
                } else if let Some(max) = max
                    .as_ref()
                    .filter(|max| compare(n, max) == Some(Ordering::Greater))
                {
                    Err(format!("must be at most {max}"))
                } else {
                    Ok(value.clone())
                }
            }
        }
    }
}

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => compare(a, b) == Some(Ordering::Equal),
        _ => a == b,
    }
}

const NOT_EXACT: &str = "must be a number JavaScript holds exactly";

/// `n` reaches the extension as itself. JavaScript numbers are `f64`: a
/// whole number with no `f64` (2^53 + 1) would arrive as another one, so a
/// declared value, a choice or a stored value must have one. Every number
/// compared then is an `f64`, so comparing is exact.
fn exact_in_js(n: &Number) -> bool {
    let whole = n
        .as_i64()
        .map(i128::from)
        .or_else(|| n.as_u64().map(i128::from));
    whole.is_none_or(|w| w as f64 as i128 == w)
}

/// `a` against `b` by value: exactly when both are whole numbers (any
/// `i64` or `u64`), as `f64` when either has a fraction (`20.0` is `20`).
fn compare(a: &Number, b: &Number) -> Option<Ordering> {
    let whole = |n: &Number| {
        n.as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
    };
    match (whole(a), whole(b)) {
        (Some(a), Some(b)) => Some(a.cmp(&b)),
        _ => a.as_f64()?.partial_cmp(&b.as_f64()?),
    }
}

/// Every declared setting's current value from what was stored: each field
/// that is missing or no longer fits its declaration falls back to its
/// default on its own; stored keys nothing declares are dropped.
pub fn resolve(decls: &[SettingDecl], stored: &Value) -> Map<String, Value> {
    decls
        .iter()
        .map(|d| {
            let value = stored
                .get(&d.id)
                .and_then(|v| d.kind.check(v).ok())
                .unwrap_or_else(|| d.default.clone());
            (d.id.clone(), value)
        })
        .collect()
}

/// A proposed change to setting `id`: the value to store, or why not.
pub fn validate_set(decls: &[SettingDecl], id: &str, value: &Value) -> Result<Value, String> {
    let decl = decls
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| format!("unknown setting \"{id}\""))?;
    decl.kind.check(value).map_err(|e| format!("{id}: {e}"))
}

/// One `settings[i]` entry of the manifest; problems name `path`.
pub(super) fn parse_decl(
    value: &Value,
    path: &str,
    errors: &mut Vec<String>,
) -> Option<SettingDecl> {
    let Some(obj) = value.as_object() else {
        errors.push(format!("{path}: must be an object"));
        return None;
    };
    let before = errors.len();
    let id = required_id(obj, &format!("{path}.id"), errors);
    let title = match obj.get("title") {
        Some(v) => localized::parse(v, &format!("{path}.title"), 1, TITLE_MAX, errors),
        None => {
            errors.push(format!("{path}.title: missing"));
            Localized::from("")
        }
    };
    let description = obj.get("description").map(|v| {
        localized::parse(
            v,
            &format!("{path}.description"),
            0,
            DESCRIPTION_MAX,
            errors,
        )
    });
    let before_kind = errors.len();
    let kind = match obj.get("type").map(Value::as_str) {
        None => {
            errors.push(format!("{path}.type: missing"));
            None
        }
        Some(Some("toggle")) => Some(SettingKind::Toggle),
        Some(Some("choice")) => Some(parse_choice(obj, path, errors)),
        Some(Some("text")) => Some(SettingKind::Text {
            max_length: match obj.get("maxLength") {
                None => TEXT_MAX_LENGTH,
                Some(v) => match v
                    .as_u64()
                    .filter(|n| (1..=TEXT_MAX_LENGTH as u64).contains(n))
                {
                    Some(n) => n as usize,
                    None => {
                        errors.push(format!(
                            "{path}.maxLength: must be a whole number from 1 to {TEXT_MAX_LENGTH}"
                        ));
                        TEXT_MAX_LENGTH
                    }
                },
            },
        }),
        Some(Some("number")) => {
            let min = number(obj, "min", path, errors);
            let max = number(obj, "max", path, errors);
            let step = number(obj, "step", path, errors).and_then(|s| s.as_f64());
            if let (Some(min), Some(max)) = (&min, &max)
                && compare(min, max) == Some(Ordering::Greater)
            {
                errors.push(format!("{path}.max: must not be less than min"));
            }
            if step.is_some_and(|s| s <= 0.) {
                errors.push(format!("{path}.step: must be greater than 0"));
            }
            Some(SettingKind::Number { min, max, step })
        }
        Some(_) => {
            errors.push(format!(
                "{path}.type: must be toggle, choice, text or number"
            ));
            None
        }
    };
    // The default is checked only against constraints that parsed.
    let kind_ok = errors.len() == before_kind;
    let default = match (obj.get("default"), &kind) {
        (None, _) => {
            errors.push(format!("{path}.default: missing"));
            None
        }
        (Some(raw), Some(kind)) if kind_ok => match kind.check(raw) {
            Ok(value) => Some(value),
            Err(e) => {
                errors.push(format!("{path}.default: {e}"));
                None
            }
        },
        _ => None,
    };
    if errors.len() != before {
        return None;
    }
    Some(SettingDecl {
        id,
        title,
        description,
        kind: kind?,
        default: default?,
    })
}

fn number(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    errors: &mut Vec<String>,
) -> Option<Number> {
    match obj.get(key)? {
        Value::Number(n) if !exact_in_js(n) => {
            errors.push(format!("{path}.{key}: {NOT_EXACT}"));
            None
        }
        Value::Number(n) => Some(n.clone()),
        _ => {
            errors.push(format!("{path}.{key}: must be a number"));
            None
        }
    }
}

fn parse_choice(obj: &Map<String, Value>, path: &str, errors: &mut Vec<String>) -> SettingKind {
    let choices = match obj.get("choices") {
        None => {
            errors.push(format!("{path}.choices: missing"));
            Vec::new()
        }
        Some(Value::Array(items)) if items.is_empty() => {
            errors.push(format!("{path}.choices: must have at least one choice"));
            Vec::new()
        }
        Some(Value::Array(items)) if items.len() > CHOICES_MAX => {
            errors.push(format!("{path}.choices: at most {CHOICES_MAX} choices"));
            Vec::new()
        }
        Some(Value::Array(items)) => items.clone(),
        Some(_) => {
            errors.push(format!("{path}.choices: must be a list"));
            Vec::new()
        }
    };
    if !(choices.iter().all(Value::is_number) || choices.iter().all(Value::is_string)) {
        errors.push(format!(
            "{path}.choices: must be all numbers or all strings"
        ));
    } else {
        for (i, choice) in choices.iter().enumerate() {
            if let Value::Number(n) = choice
                && !exact_in_js(n)
            {
                errors.push(format!("{path}.choices[{i}]: {NOT_EXACT}"));
                continue;
            }
            if choice.is_string() {
                text_value(
                    choice,
                    &format!("{path}.choices[{i}]"),
                    1,
                    CHOICE_TEXT_MAX,
                    errors,
                );
            }
            if choices[..i].iter().any(|c| same(c, choice)) {
                errors.push(format!("{path}.choices: {choice} appears twice"));
            }
        }
    }
    let labels = match obj.get("labels") {
        None => None,
        Some(Value::Array(items)) if items.len() == choices.len() => Some(
            items
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    localized::parse(v, &format!("{path}.labels[{i}]"), 1, TITLE_MAX, errors)
                })
                .collect(),
        ),
        Some(Value::Array(_)) => {
            errors.push(format!("{path}.labels: must have one label per choice"));
            None
        }
        Some(_) => {
            errors.push(format!("{path}.labels: must be a list"));
            None
        }
    };
    SettingKind::Choice { choices, labels }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn decl(value: Value) -> Result<SettingDecl, Vec<String>> {
        let mut errors = Vec::new();
        let d = parse_decl(&value, "settings[0]", &mut errors);
        match d {
            Some(d) if errors.is_empty() => Ok(d),
            _ => Err(errors),
        }
    }

    fn decls() -> Vec<SettingDecl> {
        [
            json!({ "id": "on", "type": "toggle", "title": "On", "default": true }),
            json!({ "id": "every", "type": "choice", "title": "Every", "choices": [20, 30, 60], "default": 60 }),
            json!({ "id": "name", "type": "text", "title": "Name", "maxLength": 4, "default": "ana" }),
            json!({ "id": "level", "type": "number", "title": "Level", "min": 0, "max": 10, "step": 0.5, "default": 5 }),
        ]
        .into_iter()
        .map(|v| decl(v).unwrap())
        .collect()
    }

    #[test]
    fn each_kind_parses_with_its_constraints() {
        let d = decls();
        assert_eq!(d[0].kind, SettingKind::Toggle);
        assert_eq!(d[0].default, json!(true));
        assert_eq!(
            d[1].kind,
            SettingKind::Choice {
                choices: vec![json!(20), json!(30), json!(60)],
                labels: None
            }
        );
        assert_eq!(d[2].kind, SettingKind::Text { max_length: 4 });
        assert_eq!(
            d[3].kind,
            SettingKind::Number {
                min: Some(0.into()),
                max: Some(10.into()),
                step: Some(0.5)
            }
        );
        let text = decl(json!({ "id": "t", "type": "text", "title": "T", "default": "" })).unwrap();
        assert_eq!(text.kind, SettingKind::Text { max_length: 1024 });
    }

    #[test]
    fn choices_take_localized_labels_one_per_choice() {
        let d = decl(json!({
            "id": "size", "type": "choice", "title": { "en": "Size", "es": "Tamaño" },
            "description": "How big.",
            "choices": ["s", "l"], "labels": [{ "en": "Small", "es": "Pequeño" }, "Large"], "default": "l"
        }))
        .unwrap();
        assert_eq!(d.title.get("es"), "Tamaño");
        let SettingKind::Choice {
            labels: Some(labels),
            ..
        } = &d.kind
        else {
            panic!("{:?}", d.kind)
        };
        assert_eq!(
            (labels[0].get("es"), labels[1].get("es")),
            ("Pequeño", "Large")
        );
        assert_eq!(
            decl(
                json!({ "id": "size", "type": "choice", "title": "S", "choices": ["s", "l"], "labels": ["Small"], "default": "s" })
            ),
            Err(vec![
                "settings[0].labels: must have one label per choice".to_string()
            ])
        );
    }

    #[test]
    fn invalid_declarations_name_the_field() {
        let cases = [
            (
                json!({ "id": "c", "type": "choice", "title": "C", "choices": [20, 30], "default": 45 }),
                "settings[0].default: must be one of 20, 30",
            ),
            (
                json!({ "id": "c", "type": "choice", "title": "C", "choices": [], "default": 1 }),
                "settings[0].choices: must have at least one choice",
            ),
            (
                json!({ "id": "c", "type": "choice", "title": "C", "choices": [1, "a"], "default": 1 }),
                "settings[0].choices: must be all numbers or all strings",
            ),
            (
                json!({ "id": "c", "type": "choice", "title": "C", "choices": [1, 1.0], "default": 1 }),
                "settings[0].choices: 1.0 appears twice",
            ),
            (
                json!({ "id": "c", "type": "choice", "title": "C", "choices": (0..33).collect::<Vec<_>>(), "default": 1 }),
                "settings[0].choices: at most 32 choices",
            ),
            (
                json!({ "id": "t", "type": "toggle", "title": "T", "default": "yes" }),
                "settings[0].default: must be true or false",
            ),
            (
                json!({ "id": "t", "type": "text", "title": "T", "maxLength": 1025, "default": "" }),
                "settings[0].maxLength: must be a whole number from 1 to 1024",
            ),
            (
                json!({ "id": "t", "type": "text", "title": "T", "maxLength": 3, "default": "abcd" }),
                "settings[0].default: must be at most 3 characters",
            ),
            (
                json!({ "id": "n", "type": "number", "title": "N", "min": 0, "max": 10, "default": 11 }),
                "settings[0].default: must be at most 10",
            ),
            (
                json!({ "id": "n", "type": "number", "title": "N", "min": 0, "default": -1 }),
                "settings[0].default: must be at least 0",
            ),
            (
                json!({ "id": "n", "type": "number", "title": "N", "min": 5, "max": 1, "default": 3 }),
                "settings[0].max: must not be less than min",
            ),
            (
                json!({ "id": "n", "type": "number", "title": "N", "step": 0, "default": 3 }),
                "settings[0].step: must be greater than 0",
            ),
            (
                json!({ "id": "n", "type": "slider", "title": "N", "default": 3 }),
                "settings[0].type: must be toggle, choice, text or number",
            ),
            (
                json!({ "id": "n", "type": "toggle", "title": "N" }),
                "settings[0].default: missing",
            ),
            (
                json!({ "id": "everyMinutes", "type": "toggle", "title": "N", "default": true }),
                "settings[0].id: must be 1-64 characters of a-z, 0-9 and -, start with a letter, not contain -- and not be a Windows device name",
            ),
        ];
        for (value, error) in cases {
            assert_eq!(decl(value.clone()), Err(vec![error.to_string()]), "{value}");
        }
        // Boundaries that pass.
        assert!(decl(json!({ "id": "t", "type": "text", "title": "T", "maxLength": 1024, "default": "x".repeat(1024) })).is_ok());
        assert!(decl(json!({ "id": "n", "type": "number", "title": "N", "min": 0, "max": 10, "default": 10 })).is_ok());
    }

    #[test]
    fn stored_values_fall_back_to_defaults_field_by_field() {
        let d = decls();
        let all_default = json!({ "on": true, "every": 60, "name": "ana", "level": 5 });
        assert_eq!(Value::Object(resolve(&d, &Value::Null)), all_default);
        let stored = json!({
            "on": false,            // kept
            "every": 45,            // no longer a choice → default
            "name": "too long",     // over maxLength → default
            "level": 2.5,           // kept
            "gone": 1               // nothing declares it → dropped
        });
        assert_eq!(
            Value::Object(resolve(&d, &stored)),
            json!({ "on": false, "every": 60, "name": "ana", "level": 2.5 })
        );
        // A choice stored as 30.0 comes back as the declared 30.
        assert_eq!(resolve(&d, &json!({ "every": 30.0 }))["every"], json!(30));
    }

    #[test]
    fn numbers_a_script_cannot_hold_exactly_are_refused() {
        // 2^53 + 1 has no f64: the extension would read it as 2^53.
        let past = 9_007_199_254_740_993u64;
        let exact = "must be a number JavaScript holds exactly";
        let cases = [
            (
                json!({ "id": "n", "type": "number", "title": "N", "min": past, "default": 1 }),
                format!("settings[0].min: {exact}"),
            ),
            (
                json!({ "id": "n", "type": "number", "title": "N", "max": past, "default": 1 }),
                format!("settings[0].max: {exact}"),
            ),
            (
                json!({ "id": "n", "type": "number", "title": "N", "max": 9_007_199_254_740_992.0, "default": past }),
                format!("settings[0].default: {exact}"),
            ),
            (
                json!({ "id": "c", "type": "choice", "title": "C", "choices": [9_007_199_254_740_992.0, past], "default": 9_007_199_254_740_992.0 }),
                format!("settings[0].choices[1]: {exact}"),
            ),
            (
                json!({ "id": "c", "type": "choice", "title": "C", "choices": [9_007_199_254_740_992.0], "default": past }),
                format!("settings[0].default: {exact}"),
            ),
        ];
        for (value, error) in cases {
            assert_eq!(decl(value.clone()), Err(vec![error]), "{value}");
        }
        // 2^53 and 2^60 are f64s: kept as declared, whole or not.
        let d = vec![
            decl(json!({ "id": "n", "type": "number", "title": "N", "max": 1_152_921_504_606_846_976u64, "default": 9_007_199_254_740_992u64 })).unwrap(),
            decl(json!({ "id": "c", "type": "choice", "title": "C", "choices": [9_007_199_254_740_992u64, 1.5], "default": 9_007_199_254_740_992.0 })).unwrap(),
        ];
        assert_eq!(d[1].default, json!(9_007_199_254_740_992u64));
        assert_eq!(
            validate_set(&d, "n", &json!(past)),
            Err(format!("n: {exact}"))
        );
        assert_eq!(
            validate_set(&d, "n", &json!(1_152_921_504_606_846_976.0)),
            Ok(json!(1_152_921_504_606_846_976.0))
        );
        assert_eq!(
            resolve(&d, &json!({ "n": past, "c": past }))["n"],
            json!(9_007_199_254_740_992u64)
        );
        // A stored integer with no f64 never matches the whole float choice
        // it would round to: it falls back to the default.
        let f = vec![decl(json!({ "id": "f", "type": "choice", "title": "F", "choices": [9_007_199_254_740_992.0, 1], "default": 1 })).unwrap()];
        assert_eq!(resolve(&f, &json!({ "f": past }))["f"], json!(1));
        assert_eq!(
            validate_set(&f, "f", &json!(past)),
            Err(format!("f: {exact}"))
        );
        // A fraction still compares by value: 30.0 is the choice 30.
        assert_eq!(validate_set(&decls(), "every", &json!(30.0)), Ok(json!(30)));
    }

    #[test]
    fn a_proposed_change_is_checked_against_its_declaration() {
        let d = decls();
        assert_eq!(validate_set(&d, "every", &json!(30.0)), Ok(json!(30)));
        assert_eq!(validate_set(&d, "level", &json!(0)), Ok(json!(0)));
        assert_eq!(
            validate_set(&d, "every", &json!(45)),
            Err("every: must be one of 20, 30, 60".to_string())
        );
        assert_eq!(
            validate_set(&d, "level", &json!(10.5)),
            Err("level: must be at most 10".to_string())
        );
        assert_eq!(
            validate_set(&d, "on", &json!(1)),
            Err("on: must be true or false".to_string())
        );
        assert_eq!(
            validate_set(&d, "name", &json!("abcde")),
            Err("name: must be at most 4 characters".to_string())
        );
        assert_eq!(
            validate_set(&d, "missing", &json!(true)),
            Err("unknown setting \"missing\"".to_string())
        );
    }
}
