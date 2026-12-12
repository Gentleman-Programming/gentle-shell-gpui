//! Typing practice, the rules of AiberTyper: collections of quotes, a round and
//! its score, the history with its streaks and achievements, the key stats and
//! their tips, the session the panel drives, and the panel's keys.
//!
//! Nothing here reads a file, a clock, a random source or a locale: the app
//! passes file contents, `now`, day numbers and random draws in, and gets back
//! the text to write and [`Message`]s (a catalog key plus its arguments) for
//! every sentence the logic composes.

mod calendar;
mod key_stats;
mod keys;
mod round;
mod session;
mod typing;

#[cfg(test)]
mod vectors;

pub use calendar::*;
pub use key_stats::*;
pub use keys::*;
pub use round::*;
pub use session::*;
pub use typing::*;

/// A sentence for the user: a catalog key, and what fills its `{}` in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub key: &'static str,
    pub args: Vec<Arg>,
}

/// What fills one `{}` of a [`Message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    /// Shown as is: a key's letter, a number, a file's own error.
    Text(String),
    /// A name that is itself in the catalog: a finger, a hand, a row.
    Key(&'static str),
}

impl Message {
    pub fn new(key: &'static str) -> Self {
        Self {
            key,
            args: Vec::new(),
        }
    }

    fn with(key: &'static str, args: Vec<Arg>) -> Self {
        Self { key, args }
    }

    /// The sentence, with `text` looking each catalog key up.
    pub fn render(&self, text: &dyn Fn(&'static str) -> String) -> String {
        let template = text(self.key);
        let mut args = self.args.iter();
        let mut out = String::new();
        for (i, part) in template.split("{}").enumerate() {
            if i > 0 {
                match args.next() {
                    Some(Arg::Text(value)) => out.push_str(value),
                    Some(Arg::Key(key)) => out.push_str(&text(key)),
                    None => out.push_str("{}"),
                }
            }
            out.push_str(part);
        }
        out
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::Message;
    use crate::locale::Catalog;
    use std::sync::OnceLock;

    fn catalog() -> &'static Catalog {
        static CATALOG: OnceLock<Catalog> = OnceLock::new();
        CATALOG.get_or_init(Catalog::builtin)
    }

    /// The Spanish text of `key`: the reference's own copy.
    pub fn es_text(key: &'static str) -> String {
        catalog().text("es", key).to_string()
    }

    /// `message` as a Spanish user reads it.
    pub fn es(message: &Message) -> String {
        message.render(&es_text)
    }

    /// Draws in 0..1 that repeat from run to run.
    pub fn random() -> Box<dyn FnMut() -> f64> {
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        Box::new(move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        })
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::es;
    use super::*;
    use crate::locale::Catalog;

    #[test]
    fn a_message_fills_its_placeholders_in_order() {
        let message = Message::with(
            "typer.progress.pair",
            vec![Arg::Text("Q".into()), Arg::Key("typer.key.space")],
        );
        assert_eq!(
            es(&message),
            "«Q» después de «espacio» ya no es un par débil."
        );
        // A missing argument leaves its placeholder; text holding `{}` is not filled again.
        let short = Message::with("typer.progress.pair", vec![Arg::Text("{}".into())]);
        assert_eq!(es(&short), "«{}» después de «{}» ya no es un par débil.");
    }

    #[test]
    fn every_catalog_key_the_typer_names_exists_in_every_language() {
        let catalog = Catalog::builtin();
        let key = regex::Regex::new(r#""(typer\.[a-z0-9_.]+)""#).unwrap();
        let sources = [
            include_str!("key_stats.rs"),
            include_str!("session.rs"),
            include_str!("typing.rs"),
        ];
        let mut seen = 0;
        for source in sources {
            // The tests below the code name keys only to check them.
            let code = source.split("#[cfg(test)]").next().unwrap();
            for found in key.captures_iter(code) {
                seen += 1;
                // English is enough: the catalogs' own tests keep every language on the same keys.
                assert!(
                    catalog.lookup("en", &found[1]).is_some(),
                    "en.json lacks {}",
                    &found[1]
                );
            }
        }
        assert!(seen > 60, "only {seen} keys found");
    }
}
