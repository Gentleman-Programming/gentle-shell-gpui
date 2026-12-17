//! The form kind: fields the agent asks the user to fill in. Submit sends
//! every value as one change; a submitted form shows read-only until the
//! agent updates it (which reopens it).

use serde_json::{Map, Value, json};

use super::diagram::{Errors, MAX_LABEL, MAX_TEXT, array, id_of, text, truncate};
use super::edits::{Editable, Words, counted, format_number, number};

pub const MAX_FIELDS: usize = 50;
pub const MAX_OPTIONS: usize = 50;
/// A text value is cut to this many characters (textarea: [`MAX_TEXT`] × 4).
pub const MAX_VALUE: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FieldType {
    #[default]
    Text,
    Textarea,
    Number,
    Select,
    Multiselect,
    Checkbox,
    Radio,
    Slider,
    Date,
}

impl FieldType {
    pub const ALL: [Self; 9] = [
        Self::Text,
        Self::Textarea,
        Self::Number,
        Self::Select,
        Self::Multiselect,
        Self::Checkbox,
        Self::Radio,
        Self::Slider,
        Self::Date,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Textarea => "textarea",
            Self::Number => "number",
            Self::Select => "select",
            Self::Multiselect => "multiselect",
            Self::Checkbox => "checkbox",
            Self::Radio => "radio",
            Self::Slider => "slider",
            Self::Date => "date",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|t| t.name().eq_ignore_ascii_case(s.trim()))
    }

    pub fn has_options(self) -> bool {
        matches!(self, Self::Select | Self::Multiselect | Self::Radio)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub id: String,
    pub kind: FieldType,
    pub label: String,
    pub help: Option<String>,
    pub placeholder: Option<String>,
    pub required: bool,
    pub options: Vec<Choice>,
    /// Select, radio and multiselect: an answer of the respondent's own
    /// besides the options (one per field). Off, only listed values pass.
    pub custom: bool,
    /// Numbers: the value's bounds; text: its length; multiselect: how
    /// many; dates: ISO dates as text in `min_date`/`max_date`.
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub min_date: Option<String>,
    pub max_date: Option<String>,
    pub step: Option<f64>,
    /// Valid for the field, or `Null`.
    pub default: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub description: Option<String>,
    pub submit_label: String,
    pub fields: Vec<Field>,
    /// The answers (the agent's prefill, or what the user submitted).
    pub values: Map<String, Value>,
    pub submitted: bool,
}

/// An option's value: what the answer carries back, so it is limited like an
/// answer ([`MAX_VALUE`]), not like an id. Options given as plain strings are
/// their own label too, and cutting them would cut what people read.
fn option_value(value: &Value) -> Option<String> {
    let value = match value {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (!value.is_empty()).then(|| value.chars().take(MAX_VALUE).collect())
}

/// `YYYY-MM-DD` with a real month and day.
pub fn is_date(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    let [y, m, d] = parts.as_slice() else {
        return false;
    };
    let all_digits = |p: &str, n: usize| p.len() == n && p.bytes().all(|b| b.is_ascii_digit());
    if !(all_digits(y, 4) && all_digits(m, 2) && all_digits(d, 2)) {
        return false;
    }
    let (y, m, d): (u32, u32, u32) = (y.parse().unwrap(), m.parse().unwrap(), d.parse().unwrap());
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&d)
}

impl Field {
    pub fn option_label<'a>(&'a self, value: &'a str) -> &'a str {
        self.options
            .iter()
            .find(|o| o.value == value)
            .map_or(value, |o| o.label.as_str())
    }

    fn is_option(&self, value: &str) -> bool {
        self.options.iter().any(|o| o.value == value)
    }

    /// The answer of a field taking a custom one: `chosen` (the options
    /// picked) with `custom` typed text, which replaces a single choice and
    /// joins a multiselect's. Blank text leaves `chosen` as it is.
    pub fn with_custom(&self, chosen: &Value, custom: &str) -> Value {
        let custom = custom.trim();
        if !self.custom || custom.is_empty() {
            return chosen.clone();
        }
        match self.kind {
            FieldType::Multiselect => {
                let mut items: Vec<Value> = chosen
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|v| v.as_str().is_some_and(|s| self.is_option(s)))
                    .cloned()
                    .collect();
                items.push(json!(custom));
                Value::Array(items)
            }
            _ => json!(custom),
        }
    }

    /// `value` split into the options it picks and the custom answer it
    /// holds (empty when none), the inverse of [`Field::with_custom`].
    pub fn split_custom(&self, value: &Value) -> (Value, String) {
        if !self.custom {
            return (value.clone(), String::new());
        }
        match value {
            Value::String(s) if !self.is_option(s) => (Value::Null, s.clone()),
            Value::Array(items) => {
                let (options, custom): (Vec<&Value>, Vec<&Value>) = items
                    .iter()
                    .partition(|v| v.as_str().is_some_and(|s| self.is_option(s)));
                let custom = custom.first().and_then(|v| v.as_str()).unwrap_or_default();
                (
                    Value::Array(options.into_iter().cloned().collect()),
                    custom.to_string(),
                )
            }
            _ => (value.clone(), String::new()),
        }
    }

    fn max_len(&self) -> usize {
        if self.kind == FieldType::Textarea {
            MAX_TEXT * 4
        } else {
            MAX_VALUE
        }
    }

    /// What an untouched field holds: the default, else empty (unchecked,
    /// nothing chosen, a slider at its minimum).
    pub fn empty_value(&self) -> Value {
        if !self.default.is_null() {
            return self.default.clone();
        }
        match self.kind {
            FieldType::Checkbox => json!(false),
            FieldType::Multiselect => json!([]),
            FieldType::Slider => json!(self.min.unwrap_or(0.)),
            _ => Value::Null,
        }
    }

    /// `value` in this field's shape, or why it doesn't fit (ignoring
    /// `required`). Numbers may come as text.
    pub fn coerce(&self, value: &Value) -> Result<Value, String> {
        let label = &self.label;
        if value.is_null() || value.as_str().is_some_and(|s| s.trim().is_empty()) {
            return Ok(match self.kind {
                FieldType::Checkbox => json!(false),
                FieldType::Multiselect => json!([]),
                _ => Value::Null,
            });
        }
        match self.kind {
            FieldType::Text | FieldType::Textarea => {
                let s = match value {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(_) | Value::Bool(_) => value.to_string(),
                    _ => return Err(format!("{label} must be text")),
                };
                let chars = s.chars().count() as f64;
                if let Some(min) = self.min.filter(|min| chars < *min) {
                    return Err(format!("{label} needs at least {min} characters"));
                }
                if let Some(max) = self.max.filter(|max| chars > *max) {
                    return Err(format!("{label} takes at most {max} characters"));
                }
                Ok(json!(truncate(&s, self.max_len())))
            }
            FieldType::Number | FieldType::Slider => {
                let n = number(value).ok_or_else(|| format!("{label} must be a number"))?;
                if let Some(min) = self.min.filter(|min| n < *min) {
                    return Err(format!("{label} must be at least {}", format_number(min)));
                }
                if let Some(max) = self.max.filter(|max| n > *max) {
                    return Err(format!("{label} must be at most {}", format_number(max)));
                }
                Ok(json!(n))
            }
            FieldType::Checkbox => match value {
                Value::Bool(_) => Ok(value.clone()),
                _ => Err(format!("{label} must be true or false")),
            },
            FieldType::Select | FieldType::Radio => {
                let s = value
                    .as_str()
                    .ok_or_else(|| format!("{label} must be one of its options"))?;
                if self.is_option(s) {
                    Ok(json!(s))
                } else if self.custom {
                    Ok(json!(truncate(s.trim(), MAX_VALUE)))
                } else {
                    Err(format!("“{s}” is not an option of {label}"))
                }
            }
            FieldType::Multiselect => {
                let items = value
                    .as_array()
                    .ok_or_else(|| format!("{label} must be a list of options"))?;
                let mut chosen = Vec::new();
                let mut custom: Option<String> = None;
                for item in items {
                    let s = item.as_str().unwrap_or_default();
                    if self.is_option(s) {
                        if !chosen.contains(&s) {
                            chosen.push(s);
                        }
                    } else if !self.custom {
                        return Err(format!("“{s}” is not an option of {label}"));
                    } else if s.trim().is_empty() {
                        continue;
                    } else if custom.is_some() {
                        return Err(format!("{label} takes one answer of your own"));
                    } else {
                        custom = Some(truncate(s.trim(), MAX_VALUE));
                    }
                }
                // Options order, so the answer doesn't depend on click order;
                // the custom answer last.
                let mut chosen: Vec<Value> = self
                    .options
                    .iter()
                    .filter(|o| chosen.contains(&o.value.as_str()))
                    .map(|o| json!(o.value))
                    .collect();
                chosen.extend(custom.map(Value::String));
                let count = chosen.len() as f64;
                if let Some(min) = self.min.filter(|min| count < *min) {
                    return Err(format!("{label}: choose at least {min}"));
                }
                if let Some(max) = self.max.filter(|max| count > *max) {
                    return Err(format!("{label}: choose at most {max}"));
                }
                Ok(json!(chosen))
            }
            FieldType::Date => {
                let s = value.as_str().map(str::trim).unwrap_or_default();
                if !is_date(s) {
                    return Err(format!("{label} must be a date (YYYY-MM-DD)"));
                }
                if let Some(min) = self.min_date.as_deref().filter(|min| s < *min) {
                    return Err(format!("{label} must be on or after {min}"));
                }
                if let Some(max) = self.max_date.as_deref().filter(|max| s > *max) {
                    return Err(format!("{label} must be on or before {max}"));
                }
                Ok(json!(s))
            }
        }
    }

    fn is_empty(value: &Value) -> bool {
        match value {
            Value::Null => true,
            Value::Bool(b) => !b,
            Value::Array(items) => items.is_empty(),
            Value::String(s) => s.trim().is_empty(),
            _ => false,
        }
    }

    /// A value for people: option labels, "yes"/"no", numbers without ".0".
    pub fn display(&self, value: &Value) -> String {
        match value {
            Value::Null => "—".into(),
            Value::Bool(b) => if *b { "yes" } else { "no" }.into(),
            Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), format_number),
            Value::String(s) if self.kind.has_options() => self.option_label(s).to_string(),
            Value::String(s) => s.clone(),
            Value::Array(items) if items.is_empty() => "—".into(),
            Value::Array(_) => self.answers(value).join(", "),
            Value::Object(_) => value.to_string(),
        }
    }

    /// A value for people, one entry per answer: each chosen option of a
    /// multiselect, else the value as [`Field::display`] shows it.
    pub fn answers(&self, value: &Value) -> Vec<String> {
        match value {
            Value::Array(items) if !items.is_empty() => items
                .iter()
                .filter_map(Value::as_str)
                .map(|s| self.option_label(s).to_string())
                .collect(),
            _ => vec![self.display(value)],
        }
    }
}

impl Form {
    pub fn parse(spec: &Value) -> Result<Form, Vec<String>> {
        let Some(spec) = spec.as_object() else {
            return Err(vec!["the spec must be a JSON object".into()]);
        };
        let Some(fields_raw) = spec.get("fields").and_then(Value::as_array) else {
            return Err(vec!["\"fields\" must be an array".into()]);
        };
        let mut errors = Errors::default();
        if fields_raw.is_empty() {
            errors.push("a form needs at least one field".into());
        }
        if fields_raw.len() > MAX_FIELDS {
            errors.push(format!(
                "too many fields ({}, at most {MAX_FIELDS})",
                fields_raw.len()
            ));
        }
        let mut fields: Vec<Field> = Vec::new();
        for (i, raw) in fields_raw.iter().enumerate().take(MAX_FIELDS) {
            let Some(id) = raw.get("id").and_then(id_of) else {
                errors.push(format!("field #{} has no id", i + 1));
                continue;
            };
            if fields.iter().any(|f| f.id == id) {
                errors.push(format!("duplicate field id \"{id}\""));
                continue;
            }
            let kind = match raw.get("type") {
                None | Some(Value::Null) => FieldType::Text,
                Some(t) => match t.as_str().and_then(FieldType::parse) {
                    Some(kind) => kind,
                    None => {
                        errors.push(format!(
                            "field \"{id}\": unknown type {t} (one of {})",
                            FieldType::ALL.map(FieldType::name).join(", ")
                        ));
                        continue;
                    }
                },
            };
            let options: Vec<Choice> = array(raw.get("options"))
                .iter()
                .take(MAX_OPTIONS)
                .filter_map(|o| {
                    let value = match o {
                        Value::Object(_) => o.get("value").and_then(option_value),
                        _ => option_value(o),
                    }?;
                    // Labels are questions and answers people read whole.
                    let label = text(o.get("label"), MAX_TEXT).unwrap_or_else(|| value.clone());
                    Some(Choice { value, label })
                })
                .collect();
            if kind.has_options() && options.is_empty() {
                errors.push(format!("field \"{id}\" ({}) needs options", kind.name()));
            }
            let bound = |key: &str| raw.get(key).and_then(number);
            let date = |key: &str| {
                raw.get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| is_date(s))
                    .map(str::to_string)
            };
            let (mut min, mut max) = (bound("min"), bound("max"));
            if kind == FieldType::Slider {
                min = min.or(Some(0.));
                max = max.or(Some(100.));
            }
            if let (Some(lo), Some(hi)) = (min, max)
                && lo > hi
            {
                errors.push(format!("field \"{id}\": min is greater than max"));
            }
            let mut field = Field {
                label: text(raw.get("label"), MAX_TEXT).unwrap_or_else(|| id.clone()),
                help: text(raw.get("help"), MAX_TEXT),
                placeholder: text(raw.get("placeholder"), MAX_LABEL),
                required: raw.get("required").and_then(Value::as_bool) == Some(true),
                custom: kind.has_options()
                    && raw.get("custom").and_then(Value::as_bool) == Some(true),
                options,
                min: if kind == FieldType::Date { None } else { min },
                max: if kind == FieldType::Date { None } else { max },
                min_date: date("min"),
                max_date: date("max"),
                step: bound("step").filter(|s| *s > 0.),
                default: Value::Null,
                kind,
                id,
            };
            // A default that doesn't fit is dropped rather than rejected.
            field.default = raw
                .get("default")
                .and_then(|d| field.coerce(d).ok())
                .filter(|d| !Field::is_empty(d) || d.is_boolean())
                .unwrap_or(Value::Null);
            fields.push(field);
        }
        let mut values = Map::new();
        if let Some(raw) = spec.get("values").and_then(Value::as_object) {
            for field in &fields {
                if let Some(value) = raw.get(&field.id).and_then(|v| field.coerce(v).ok()) {
                    values.insert(field.id.clone(), value);
                }
            }
        }
        if !errors.0.is_empty() {
            return Err(errors.0);
        }
        Ok(Form {
            description: text(spec.get("description"), MAX_TEXT),
            submit_label: text(spec.get("submitLabel"), 40).unwrap_or_else(|| "Submit".into()),
            fields,
            values,
            submitted: spec.get("submitted").and_then(Value::as_bool) == Some(true),
        })
    }

    pub fn field(&self, id: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.id == id)
    }

    /// A field's value now: the answer, else the default or empty.
    pub fn value(&self, id: &str) -> Value {
        match (self.values.get(id), self.field(id)) {
            (Some(value), _) => value.clone(),
            (None, Some(field)) => field.empty_value(),
            (None, None) => Value::Null,
        }
    }

    /// Every field's value checked and coerced: the answers to submit, or
    /// each failing field's id and message, in field order.
    pub fn validate(
        &self,
        values: &Map<String, Value>,
    ) -> Result<Map<String, Value>, Vec<(String, String)>> {
        let mut clean = Map::new();
        let mut errors = Vec::new();
        for field in &self.fields {
            let raw = values.get(&field.id).cloned().unwrap_or(Value::Null);
            match field.coerce(&raw) {
                Ok(value) if field.required && Field::is_empty(&value) => {
                    let message = if field.kind == FieldType::Checkbox {
                        format!("{} must be checked", field.label)
                    } else {
                        format!("{} is required", field.label)
                    };
                    errors.push((field.id.clone(), message));
                }
                Ok(value) => {
                    clean.insert(field.id.clone(), value);
                }
                Err(message) => errors.push((field.id.clone(), message)),
            }
        }
        if errors.is_empty() {
            Ok(clean)
        } else {
            Err(errors)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// The user submitted these answers (every field).
    Submit { values: Map<String, Value> },
}

impl Editable for Form {
    type Change = Change;

    fn diff(old: &Self, new: &Self) -> Vec<Change> {
        if new.submitted && (!old.submitted || old.values != new.values) {
            vec![Change::Submit {
                values: new.values.clone(),
            }]
        } else {
            Vec::new()
        }
    }

    fn apply(&mut self, change: &Change) -> Result<(), String> {
        let Change::Submit { values } = change;
        let values = self.validate(values).map_err(|errors| {
            errors
                .into_iter()
                .map(|(_, message)| message)
                .collect::<Vec<_>>()
                .join("; ")
        })?;
        self.values = values;
        self.submitted = true;
        Ok(())
    }

    fn change_value(change: &Change) -> Value {
        let Change::Submit { values } = change;
        json!({"op": "submit", "values": values})
    }

    fn describe(change: &Change, _: &Self, after: &Self) -> String {
        let Change::Submit { values } = change;
        let answers: Vec<String> = after
            .fields
            .iter()
            .map(|f| {
                let value = values.get(&f.id).unwrap_or(&Value::Null);
                format!("{}: {}", f.label, truncate(&f.display(value), 120))
            })
            .collect();
        format!("submitted the form ({})", answers.join("; "))
    }

    fn to_value(&self) -> Value {
        let fields: Vec<Value> = self
            .fields
            .iter()
            .map(|f| {
                let mut map = Map::new();
                map.insert("id".into(), json!(f.id));
                map.insert("type".into(), json!(f.kind.name()));
                map.insert("label".into(), json!(f.label));
                if let Some(help) = &f.help {
                    map.insert("help".into(), json!(help));
                }
                if let Some(placeholder) = &f.placeholder {
                    map.insert("placeholder".into(), json!(placeholder));
                }
                if f.required {
                    map.insert("required".into(), json!(true));
                }
                if f.custom {
                    map.insert("custom".into(), json!(true));
                }
                if !f.options.is_empty() {
                    map.insert(
                        "options".into(),
                        f.options
                            .iter()
                            .map(|o| json!({"value": o.value, "label": o.label}))
                            .collect(),
                    );
                }
                for (key, bound) in [("min", f.min), ("max", f.max), ("step", f.step)] {
                    if let Some(bound) = bound {
                        map.insert(key.into(), json!(bound));
                    }
                }
                for (key, bound) in [("min", &f.min_date), ("max", &f.max_date)] {
                    if let Some(bound) = bound {
                        map.insert(key.into(), json!(bound));
                    }
                }
                if !f.default.is_null() {
                    map.insert("default".into(), f.default.clone());
                }
                Value::Object(map)
            })
            .collect();
        let mut map = Map::new();
        if let Some(description) = &self.description {
            map.insert("description".into(), json!(description));
        }
        map.insert("submitLabel".into(), json!(self.submit_label));
        map.insert("fields".into(), Value::Array(fields));
        map.insert("values".into(), Value::Object(self.values.clone()));
        map.insert("submitted".into(), json!(self.submitted));
        Value::Object(map)
    }
}

/// "3 fields" / "3 fields, 1 required", in the interface language.
pub fn field_count(form: &Form, text: &dyn Fn(&'static str) -> String) -> String {
    let required = form.fields.iter().filter(|f| f.required).count();
    if required == 0 {
        counted(form.fields.len(), FIELDS, text)
    } else {
        format!(
            "{}, {required} {}",
            counted(form.fields.len(), FIELDS, text),
            // The word agrees with the count, as the fields' does.
            REQUIRED.text(required, text)
        )
    }
}

const FIELDS: Words = Words {
    one: "genui.form.counts.fields.one",
    other: "genui.form.counts.fields.other",
};

const REQUIRED: Words = Words {
    one: "genui.form.counts.required.one",
    other: "genui.form.counts.required.other",
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genui::diagram::MAX_ID;
    use crate::genui::edits::Edits;

    /// The text each key is drawn with in English: the header's words when the
    /// interface language is the default one.
    fn english() -> impl Fn(&'static str) -> String {
        let catalog = crate::locale::Catalog::builtin();
        move |key| catalog.text("en", key).to_string()
    }

    fn sample() -> Form {
        Form::parse(&json!({
            "description": "Deploy settings",
            "fields": [
                {"id": "name", "label": "Name", "required": true, "max": 10},
                {"id": "env", "type": "select", "label": "Environment", "options": ["staging", {"value": "prod", "label": "Production"}], "default": "staging"},
                {"id": "regions", "type": "multiselect", "options": ["eu", "us", "ap"], "max": 2},
                {"id": "replicas", "type": "number", "min": 1, "max": 9},
                {"id": "load", "type": "slider", "min": 0, "max": 100, "default": 50},
                {"id": "agree", "type": "checkbox", "label": "I agree", "required": true},
                {"id": "when", "type": "date", "min": "2026-01-01", "default": "nope"}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn parses_fields_with_defaults() {
        let f = sample();
        assert_eq!(f.submit_label, "Submit");
        assert_eq!(f.value("env"), json!("staging"));
        assert_eq!(f.value("load"), json!(50.0));
        assert_eq!(f.value("agree"), json!(false));
        assert_eq!(f.value("regions"), json!([]));
        // An invalid default is dropped.
        assert_eq!(f.value("when"), Value::Null);
        assert_eq!(
            f.field("when").unwrap().min_date.as_deref(),
            Some("2026-01-01")
        );
        assert_eq!(f.field("env").unwrap().option_label("prod"), "Production");
        assert_eq!(field_count(&f, &english()), "7 fields, 2 required");
    }

    #[test]
    fn long_labels_are_kept_whole() {
        let option =
            "Estado real 'sin workspace': no se crea ninguno y se abre el explorer (más cambios)";
        let question = format!("Ítem 6: arrancar sin workspace. {option}?");
        let form = Form::parse(&json!({"fields": [
            {"id": "start", "type": "radio", "label": question, "options": [{"value": "none", "label": option}]},
            {"id": "plus", "type": "checkbox", "label": option},
            {"id": "huge", "label": "x".repeat(MAX_TEXT + 5)}
        ]}))
        .unwrap();
        assert!(option.chars().count() > MAX_LABEL);
        assert_eq!(form.fields[0].label, question);
        assert_eq!(form.fields[0].options[0].label, option);
        assert_eq!(form.fields[1].label, option);
        // Past the text limit a label is still cut.
        let huge = &form.fields[2].label;
        assert_eq!(huge.chars().count(), MAX_TEXT);
        assert!(huge.ends_with('…'));
    }

    #[test]
    fn long_plain_options_are_kept_whole() {
        // Options given as plain strings are their own value and label: past
        // the id limit they must not be cut, collide or answer a cut text.
        let first =
            "Pantallas para administradores y departamentales (como los catálogos actuales)";
        let second = "Pantallas para administradores y departamentales (como los catálogos nuevos)";
        let form = Form::parse(&json!({"fields": [
            {"id": "origin", "type": "radio", "label": "Origin", "options": [first, second], "default": second},
            {"id": "fields", "type": "multiselect", "label": "Fields", "options": [first, {"value": second}]}
        ]}))
        .unwrap();
        assert!(first.chars().count() > MAX_ID);
        let origin = form.field("origin").unwrap();
        assert_eq!(origin.options[0].value, first);
        assert_eq!(origin.options[0].label, first);
        assert_eq!(origin.options[1].value, second);
        assert_eq!(origin.option_label(second), second);
        assert_eq!(form.value("origin"), json!(second));
        let fields = form.field("fields").unwrap();
        assert_eq!(fields.options[1].label, second);
        let answers = form
            .validate(
                &json!({"origin": first, "fields": [second, first]})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .unwrap();
        assert_eq!(answers["origin"], json!(first));
        assert_eq!(answers["fields"], json!([first, second]));
    }

    #[test]
    fn answers_list_each_chosen_option() {
        let f = sample();
        let regions = f.field("regions").unwrap();
        assert_eq!(regions.answers(&json!(["eu", "us"])), vec!["eu", "us"]);
        assert_eq!(regions.answers(&json!([])), vec!["—"]);
        let env = f.field("env").unwrap();
        assert_eq!(env.answers(&json!("prod")), vec!["Production"]);
        assert_eq!(f.field("agree").unwrap().answers(&json!(true)), vec!["yes"]);
        assert_eq!(
            f.field("replicas").unwrap().answers(&Value::Null),
            vec!["—"]
        );
        // `display` keeps joining them for one line.
        assert_eq!(regions.display(&json!(["eu", "us"])), "eu, us");
    }

    #[test]
    fn custom_answers_only_where_the_field_takes_them() {
        let form = Form::parse(&json!({"fields": [
            {"id": "db", "type": "radio", "label": "Database", "options": ["pg", "sqlite"], "custom": true},
            {"id": "tags", "type": "multiselect", "label": "Tags", "options": ["a", "b"], "custom": true, "max": 2},
            {"id": "env", "type": "select", "label": "Env", "options": ["prod"]},
            {"id": "name", "label": "Name", "custom": true}
        ]}))
        .unwrap();
        let (db, tags) = (form.field("db").unwrap(), form.field("tags").unwrap());
        // Only choice fields take the flag.
        assert!(!form.field("name").unwrap().custom);

        let answer = db.with_custom(&json!("pg"), "  MariaDB ");
        assert_eq!(db.coerce(&answer), Ok(json!("MariaDB")));
        assert_eq!(db.display(&answer), "MariaDB");
        assert_eq!(db.with_custom(&json!("pg"), "  "), json!("pg"));
        assert_eq!(
            db.split_custom(&json!("MariaDB")),
            (Value::Null, "MariaDB".into())
        );
        assert_eq!(db.split_custom(&json!("pg")), (json!("pg"), String::new()));

        // A multiselect's own answer goes last and counts toward `max`.
        let answer = tags.with_custom(&json!(["b", "a"]), "mine");
        assert_eq!(tags.coerce(&answer), Err("Tags: choose at most 2".into()));
        let answer = tags.with_custom(&json!(["b"]), "mine");
        assert_eq!(tags.coerce(&answer), Ok(json!(["b", "mine"])));
        assert_eq!(tags.split_custom(&answer), (json!(["b"]), "mine".into()));
        assert_eq!(
            tags.coerce(&json!(["x", "y"])),
            Err("Tags takes one answer of your own".into())
        );

        // A field without the flag stays closed to anything unlisted.
        let values = json!({"db": "MariaDB", "tags": ["a"], "env": "dev"});
        assert_eq!(
            form.validate(values.as_object().unwrap()).unwrap_err(),
            vec![("env".into(), "“dev” is not an option of Env".into())]
        );
        // The flag and a custom answer survive a round trip.
        let mut submitted = form.clone();
        submitted.values = form
            .validate(
                json!({"db": "MariaDB", "tags": ["a", "mine"]})
                    .as_object()
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(Form::parse(&submitted.to_value()).unwrap(), submitted);
    }

    #[test]
    fn readable_errors() {
        let errors = Form::parse(&json!({"fields": [
            {"id": "a", "type": "color"},
            {"id": "b", "type": "radio"},
            {"label": "no id"},
            {"id": "c", "type": "number", "min": 5, "max": 1}
        ]}))
        .unwrap_err();
        assert_eq!(
            errors,
            vec![
                "field \"a\": unknown type \"color\" (one of text, textarea, number, select, multiselect, checkbox, radio, slider, date)",
                "field \"b\" (radio) needs options",
                "field #3 has no id",
                "field \"c\": min is greater than max",
            ]
        );
        assert_eq!(
            Form::parse(&json!({})).unwrap_err(),
            vec!["\"fields\" must be an array"]
        );
    }

    #[test]
    fn validation_reports_every_failing_field() {
        let f = sample();
        let values = json!({
            "name": "a very long name",
            "regions": ["eu", "us", "ap"],
            "replicas": "12",
            "when": "2025-12-31",
        });
        let errors = f.validate(values.as_object().unwrap()).unwrap_err();
        assert_eq!(
            errors,
            vec![
                ("name".into(), "Name takes at most 10 characters".into()),
                ("regions".into(), "regions: choose at most 2".into()),
                ("replicas".into(), "replicas must be at most 9".into()),
                ("agree".into(), "I agree must be checked".into()),
                ("when".into(), "when must be on or after 2026-01-01".into()),
            ]
        );
        assert!(!is_date("2026-02-30"));
        assert!(is_date("2028-02-29"));
    }

    #[test]
    fn submit_is_one_change_and_round_trips() {
        let base = sample();
        let mut edits = Edits::new(base.clone());
        let answers = json!({
            "name": " Ada ", "env": "prod", "regions": ["us", "eu"], "replicas": "3",
            "load": 75, "agree": true, "when": "2026-03-01",
        });
        let submit = Change::Submit {
            values: answers.as_object().unwrap().clone(),
        };
        edits.edit(&submit).unwrap();
        let form = edits.working();
        assert!(form.submitted);
        assert_eq!(form.values["name"], json!("Ada"));
        // Multiselect answers keep the options' order.
        assert_eq!(form.values["regions"], json!(["eu", "us"]));
        assert_eq!(form.values["replicas"], json!(3.0));
        let (values, lines) = edits.summarize();
        assert_eq!(values.len(), 1);
        assert_eq!(values[0]["op"], "submit");
        assert_eq!(
            lines[0],
            "submitted the form (Name: Ada; Environment: Production; regions: eu, us; replicas: 3; load: 75; I agree: yes; when: 2026-03-01)"
        );
        assert_eq!(Form::parse(&form.to_value()).unwrap(), *form);
        // An agent update that reopens it (submitted false) keeps the values.
        let mut reopened = form.clone();
        reopened.submitted = false;
        assert!(Form::diff(&reopened, &reopened).is_empty());
        // A failing submit changes nothing.
        let bad = Change::Submit { values: Map::new() };
        assert_eq!(
            base.clone().apply(&bad).unwrap_err(),
            "Name is required; I agree must be checked"
        );
    }
}
