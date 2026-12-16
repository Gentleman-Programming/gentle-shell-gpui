//! The interface language: which language the app's own text is shown in.
//!
//! The text lives in `crates/core/locales/<code>.json`, one file per language,
//! and [`LANGUAGES`] lists the languages the interface offers, in the order the
//! selector shows them. [`DEFAULT`] is the default and the fallback: text
//! missing from another language is shown in English, and a saved value the app
//! does not know falls back to it as well. Adding a language is a file plus its
//! entry in [`LANGUAGES`]; no screen branches on which language it is drawing.

use std::collections::BTreeMap;

/// The language the interface uses when the setting is unset, unknown or
/// missing a text.
pub const DEFAULT: &str = "en";

/// The `settings.json` key the chosen language is saved under.
pub const SETTINGS_KEY: &str = "interfaceLanguage";

/// A language the interface offers, named in its own language.
pub struct Language {
    code: &'static str,
    name: &'static str,
    /// The text file for this language, one JSON object of key to text.
    texts: &'static str,
}

impl Language {
    /// The saved value (`es`) and the text file's name.
    pub fn code(&self) -> &'static str {
        self.code
    }

    /// The name shown in the selector, in that language (`Español`).
    pub fn name(&self) -> &'static str {
        self.name
    }
}

/// The languages the setting offers, in the order to show them. The first is
/// [`DEFAULT`]; the rest are the additional languages, Spanish first.
pub const LANGUAGES: &[Language] = &[
    Language {
        code: "en",
        name: "English",
        texts: include_str!("../locales/en.json"),
    },
    Language {
        code: "es",
        name: "Español",
        texts: include_str!("../locales/es.json"),
    },
];

/// `template` with each placeholder of `values` (such as `{app}`) replaced
/// in one pass, so a value that holds another placeholder is left as is.
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while !rest.is_empty() {
        if let Some((key, value)) = values
            .iter()
            .find(|(key, _)| !key.is_empty() && rest.starts_with(key))
        {
            out.push_str(value);
            rest = &rest[key.len()..];
        } else {
            let c = rest.chars().next().unwrap_or_default();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The language a saved or inherited value means: `es-AR` and `es_AR` are `es`,
/// case does not matter, and an empty or unknown value is [`DEFAULT`].
pub fn normalize(value: &str) -> String {
    let primary = value
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    LANGUAGES
        .iter()
        .find(|language| language.code() == primary)
        .map_or_else(
            || DEFAULT.to_string(),
            |language| language.code().to_string(),
        )
}

/// The language a saved `settings.json` value means. A value that is not a
/// string the app wrote reads as [`DEFAULT`].
pub fn from_json(value: &serde_json::Value) -> String {
    value
        .as_str()
        .map(normalize)
        .unwrap_or_else(|| DEFAULT.to_string())
}

/// The `settings.json` value for a language.
pub fn to_json(code: &str) -> serde_json::Value {
    serde_json::Value::from(normalize(code))
}

/// The text of every language, parsed once and then looked up by key.
pub struct Catalog {
    /// Language code, then text key, then the text itself.
    texts: BTreeMap<String, BTreeMap<String, String>>,
}

impl Catalog {
    /// The text bundled with the app.
    pub fn builtin() -> Self {
        Self::new(LANGUAGES)
    }

    fn new(languages: &[Language]) -> Self {
        let texts = languages
            .iter()
            .map(|language| {
                let parsed: BTreeMap<String, String> =
                    serde_json::from_str(language.texts).unwrap_or_default();
                (language.code().to_string(), parsed)
            })
            .collect();
        Self { texts }
    }

    /// The text for `key` in `locale`, in English when that language lacks it.
    ///
    /// A key is a stable dotted name (`settings.language.title`), not the
    /// English sentence, so rewording English does not invalidate translations.
    pub fn text<'a>(&'a self, locale: &str, key: &'a str) -> &'a str {
        self.lookup(locale, key).unwrap_or_else(|| {
            // Only a key missing from the English file gets here, which a test
            // rules out for every key the app ships.
            debug_assert!(false, "no text for `{key}` in its default language");
            key
        })
    }

    /// [`Catalog::text`] for a key that may not exist: the text in `locale`,
    /// else in English, else `None`. For keys built from an id at run time
    /// (an action's name), where a missing one means "show the plain name".
    pub fn lookup(&self, locale: &str, key: &str) -> Option<&str> {
        let locale = normalize(locale);
        [locale.as_str(), DEFAULT].into_iter().find_map(|code| {
            self.texts
                .get(code)
                .and_then(|texts| texts.get(key))
                .map(String::as_str)
                .filter(|text| !text.is_empty())
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fill_puts_each_value_in_once() {
        // A value holding another placeholder stays as written.
        assert_eq!(
            super::fill(
                "In {app}, press {label}.",
                &[("{app}", "My {label} app"), ("{label}", "Delete")]
            ),
            "In My {label} app, press Delete."
        );
        assert_eq!(super::fill("{a}{a} {b}", &[("{a}", "x")]), "xx {b}");
    }

    use super::*;

    const TITLE: &str = "settings.language.title";
    const DESCRIPTION: &str = "settings.language.description";

    #[test]
    fn english_is_the_default_and_spanish_is_the_first_additional_language() {
        assert_eq!(LANGUAGES[0].code(), DEFAULT);
        assert_eq!(LANGUAGES[0].name(), "English");
        assert_eq!(LANGUAGES[1].code(), "es");
        assert_eq!(LANGUAGES[1].name(), "Español");
        assert!(
            LANGUAGES[0].texts.contains("\"settings.language.title\""),
            "the default language's file holds the keys"
        );
    }

    #[test]
    fn a_saved_or_inherited_value_is_reduced_to_a_language_the_interface_offers() {
        assert_eq!(normalize("es"), "es");
        assert_eq!(normalize("ES"), "es");
        assert_eq!(normalize("es-AR"), "es");
        assert_eq!(normalize("es_AR"), "es");
        assert_eq!(normalize("en-GB"), "en");
        assert_eq!(normalize(""), "en");
        assert_eq!(normalize("  "), "en");
        assert_eq!(normalize("fr"), "en");
    }

    #[test]
    fn the_saved_value_round_trips_and_anything_else_means_the_default() {
        use serde_json::Value;

        assert_eq!(from_json(&to_json("es")), "es");
        assert_eq!(from_json(&to_json(DEFAULT)), DEFAULT);
        assert_eq!(to_json("es"), Value::from("es"));
        assert_eq!(from_json(&Value::from("es-AR")), "es");
        assert_eq!(from_json(&Value::from("fr")), DEFAULT);
        assert_eq!(from_json(&Value::Null), DEFAULT);
        assert_eq!(from_json(&Value::from(3)), DEFAULT);
        assert_eq!(from_json(&Value::Array(vec![])), DEFAULT);
        assert_eq!(to_json("nonsense"), Value::from(DEFAULT));
    }

    #[test]
    fn text_missing_from_a_language_is_shown_in_english() {
        let catalog = Catalog::new(&[
            Language {
                code: "en",
                name: "English",
                texts: r#"{"settings.language.title": "Interface language"}"#,
            },
            Language {
                code: "es",
                name: "Español",
                texts: r#"{"settings.other.title": "Otro"}"#,
            },
        ]);
        assert_eq!(catalog.text("es", TITLE), "Interface language");
        assert_eq!(catalog.text("es", "settings.other.title"), "Otro");
        assert_eq!(catalog.text("fr", TITLE), "Interface language");
    }

    #[test]
    fn empty_text_counts_as_missing_instead_of_an_empty_label() {
        let catalog = Catalog::new(&[
            Language {
                code: "en",
                name: "English",
                texts: r#"{"settings.language.title": "Interface language"}"#,
            },
            Language {
                code: "es",
                name: "Español",
                texts: r#"{"settings.language.title": ""}"#,
            },
        ]);
        assert_eq!(catalog.text("es", TITLE), "Interface language");
    }

    #[test]
    fn a_key_built_at_run_time_is_found_or_reported_missing() {
        let catalog = Catalog::new(&[
            Language {
                code: "en",
                name: "English",
                texts: r#"{"a": "A", "b": "B"}"#,
            },
            Language {
                code: "es",
                name: "Español",
                texts: r#"{"a": "Á", "b": ""}"#,
            },
        ]);
        assert_eq!(catalog.lookup("es", "a"), Some("Á"));
        assert_eq!(catalog.lookup("es", "b"), Some("B"));
        assert_eq!(catalog.lookup("fr", "a"), Some("A"));
        assert_eq!(catalog.lookup("es", "missing"), None);
    }

    #[test]
    fn every_offered_language_resolves_every_key_so_no_label_is_ever_empty() {
        let catalog = Catalog::builtin();
        let english = catalog.texts.get(DEFAULT).expect("English text");
        for key in english.keys() {
            for language in LANGUAGES {
                assert!(
                    !catalog.text(language.code(), key).is_empty(),
                    "`{key}` has no text in `{}`",
                    language.code()
                );
            }
        }
    }

    #[test]
    fn a_translation_never_holds_a_key_english_does_not_have() {
        let catalog = Catalog::builtin();
        let english = catalog.texts.get(DEFAULT).expect("English text");
        for language in LANGUAGES {
            let texts = catalog.texts.get(language.code()).expect("parsed text");
            assert!(!texts.is_empty(), "`{}` ships text", language.code());
            for key in texts.keys() {
                assert!(
                    english.contains_key(key),
                    "`{}` translates `{key}`, which English does not have",
                    language.code()
                );
            }
        }
    }

    #[test]
    fn spanish_really_translates_the_settings_row() {
        let catalog = Catalog::builtin();
        assert_eq!(catalog.text("en", TITLE), "Interface language");
        assert_eq!(catalog.text("es", TITLE), "Idioma de la interfaz");
        assert_eq!(
            catalog.text("en", DESCRIPTION),
            "Language of the app's own text. The language you use with agents does not change."
        );
        assert_eq!(
            catalog.text("es", DESCRIPTION),
            "Idioma del texto propio de la app. El idioma que usas con los agentes no cambia."
        );
    }
}
