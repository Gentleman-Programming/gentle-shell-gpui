//! Text a manifest shows to the person (names, titles, descriptions, choice
//! labels): either one string, or an object of language code → string that
//! must include `"en"`, the fallback for every other language.

use std::collections::BTreeMap;

use serde_json::Value;

use super::text_value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Localized {
    pub en: String,
    /// Other languages by code (`"es"`), without `en`.
    pub translations: BTreeMap<String, String>,
}

impl Localized {
    /// The text in `lang`, or the English one when it has none.
    pub fn get(&self, lang: &str) -> &str {
        self.translations
            .get(lang)
            .map_or(self.en.as_str(), String::as_str)
    }
}

impl From<&str> for Localized {
    fn from(en: &str) -> Self {
        Self {
            en: en.to_string(),
            translations: BTreeMap::new(),
        }
    }
}

/// Parse `value` as localized text whose every translation is `min`–`max`
/// characters; problems name `path` (`name.es: must be a string`).
pub(super) fn parse(
    value: &Value,
    path: &str,
    min: usize,
    max: usize,
    errors: &mut Vec<String>,
) -> Localized {
    match value {
        Value::Object(map) => {
            if !map.contains_key("en") {
                errors.push(format!("{path}: must include \"en\""));
            }
            let mut text = Localized::from("");
            for (lang, value) in map {
                let t = text_value(value, &format!("{path}.{lang}"), min, max, errors);
                if lang == "en" {
                    text.en = t;
                } else {
                    text.translations.insert(lang.clone(), t);
                }
            }
            text
        }
        Value::String(_) => Localized::from(text_value(value, path, min, max, errors).as_str()),
        _ => {
            errors.push(format!(
                "{path}: must be a string or an object of language → string"
            ));
            Localized::from("")
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_language_without_its_text_falls_back_to_english() {
        let mut errors = Vec::new();
        let t = parse(
            &json!({ "en": "Every", "es": "Cada" }),
            "title",
            1,
            80,
            &mut errors,
        );
        assert!(errors.is_empty());
        assert_eq!(
            (t.get("es"), t.get("en"), t.get("fr")),
            ("Cada", "Every", "Every")
        );
        let plain = parse(&json!("Every"), "title", 1, 80, &mut errors);
        assert_eq!((plain.get("es"), plain.get("en")), ("Every", "Every"));
        assert!(errors.is_empty());
    }

    #[test]
    fn every_translation_is_checked_and_english_is_required() {
        let mut errors = Vec::new();
        parse(&json!({ "es": "Cada" }), "title", 1, 80, &mut errors);
        parse(
            &json!({ "en": "Ok", "es": 5, "fr": "x".repeat(81) }),
            "title",
            1,
            80,
            &mut errors,
        );
        parse(&json!(["Every"]), "title", 1, 80, &mut errors);
        assert_eq!(
            errors,
            [
                "title: must include \"en\"",
                "title.es: must be a string",
                "title.fr: must be at most 80 characters",
                "title: must be a string or an object of language → string",
            ]
        );
    }
}
