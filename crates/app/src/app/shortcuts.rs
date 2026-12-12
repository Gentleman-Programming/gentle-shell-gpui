//! One declaration for each binding and its user-facing shortcut row.
//! Context-specific bindings stay with their owning features.

use std::borrow::Cow;

use crate::shared::language;
use gentle_core::command_key::{self, CommandKey, Desktop};
use gentle_core::keymap::shortcut_text_key;
use gpui_kit::{Action, App, KeyBinding, KeyBindingContextPredicate};

/// A row's keys: the same on every system, or a command chord.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Keys {
    Same(&'static str),
    /// ⌘ on macOS (`mac`); elsewhere `other`, written with Ctrl, which the
    /// command key setting can move to Super on Linux.
    Command {
        mac: &'static str,
        other: &'static str,
    },
}

impl From<&'static str> for Keys {
    fn from(keys: &'static str) -> Self {
        Keys::Same(keys)
    }
}

/// A command chord: `mac` on macOS, `other` (Ctrl) elsewhere, or Super in
/// Ctrl's place when the person picks it ([`command_key::keys`]).
pub(crate) const fn command(mac: &'static str, other: &'static str) -> Keys {
    Keys::Command { mac, other }
}

impl Keys {
    /// The keys bound with this command key on this desktop.
    pub fn resolve(self, (key, desktop): (CommandKey, Desktop)) -> Cow<'static, str> {
        match self {
            Keys::Same(keys) => Cow::Borrowed(keys),
            Keys::Command { mac, other } => command_key::keys(mac, other, key, desktop),
        }
    }
}

/// A row's binding. Keys written in the code bind as they are; a Super
/// spelling made at run time is parsed the way GPUI loads a keymap.
pub(crate) fn binding<A: Action>(
    keys: Keys,
    action: A,
    context: Option<&str>,
    command: (CommandKey, Desktop),
    cx: &App,
) -> KeyBinding {
    match keys.resolve(command) {
        Cow::Borrowed(keys) => KeyBinding::new(keys, action, context),
        Cow::Owned(keys) => {
            let context = context.map(|c| {
                std::rc::Rc::new(
                    KeyBindingContextPredicate::parse(c).expect("a shortcut's context parses"),
                )
            });
            KeyBinding::load(&keys, Box::new(action), context, false, None, cx)
                .expect("a command chord with Super parses")
        }
    }
}

/// A command chord on `key` as a hint shows it: `⌘=` on a Mac; elsewhere
/// the keys `ctrl-{key}` binds with the command key chosen (`Ctrl+=`, or
/// `Super+=` unless the desktop keeps it).
pub(crate) fn command_hint(key: &str, cx: &App) -> String {
    let (command, desktop) = crate::shared::command_key::current(cx);
    if desktop == Desktop::Mac {
        return crate::shared::ui::shortcut(key);
    }
    let other = format!("ctrl-{key}");
    command_key::display(
        &command_key::keys(&other, &other, command, desktop),
        desktop,
    )
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Shortcut {
    pub group: &'static str,
    pub label: &'static str,
    pub keys: Keys,
}

impl Shortcut {
    /// The keys as the list shows them (`Ctrl+Shift+T`, `Super+K`).
    pub fn display(self, command: (CommandKey, Desktop)) -> String {
        command_key::display(&self.keys.resolve(command), command.1)
    }

    /// Its title in the interface language; the English `label` is the
    /// shortcut's name in code and the fallback.
    pub fn title(self, cx: &gpui_kit::App) -> String {
        language::text_or(cx, &shortcut_text_key(self.label), self.label)
    }

    /// Whether every word of `query` is in the row (its group, its English
    /// label, the `title` it is shown under, its keys), ignoring case: a
    /// search in either language finds it.
    pub fn matches_titled(self, title: &str, query: &str, command: (CommandKey, Desktop)) -> bool {
        let text = format!(
            "{} {} {} {} {}",
            self.group,
            self.label,
            title,
            self.keys.resolve(command),
            self.display(command)
        )
        .to_lowercase();
        query
            .split_whitespace()
            .all(|word| text.contains(&word.to_lowercase()))
    }
}

/// Generate the actual bindings and the searchable catalog from the same
/// key expressions. An empty label hides an alternative spelling of a key.
macro_rules! define_shortcuts {
    ($bind:ident, $catalog:ident; $(
        $(#[$attr:meta])*
        ($group:literal, $label:literal, $key:expr, $action:expr, $context:expr)
    ),* $(,)?) => {
        pub(crate) fn $bind(cx: &mut gpui_kit::App) {
            let command = $crate::shared::command_key::current(cx);
            let bindings = [
                $(
                    $(#[$attr])*
                    $crate::app::shortcuts::binding(
                        $crate::app::shortcuts::Keys::from($key),
                        $action,
                        $context,
                        command,
                        cx,
                    ),
                )*
            ];
            cx.bind_keys(bindings);
        }

        pub(crate) fn $catalog() -> Vec<$crate::app::shortcuts::Shortcut> {
            [
                $(
                    $(#[$attr])*
                    $crate::app::shortcuts::Shortcut {
                        group: $group,
                        label: $label,
                        keys: $crate::app::shortcuts::Keys::from($key),
                    },
                )*
            ]
            .into_iter()
            .filter(|shortcut| !shortcut.label.is_empty())
            .collect()
        }
    };
}

pub(crate) use define_shortcuts;

pub(crate) fn catalog() -> Vec<Shortcut> {
    let mut rows = super::shortcut_catalog();
    rows.extend(crate::features::files::tree_shortcuts());
    rows.extend(crate::features::files::FileView::shortcut_catalog());
    rows.extend(crate::features::canvas::shortcut_catalog());
    rows.extend(crate::features::terminal::shortcut_catalog());
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ctrl on the system the tests run on.
    fn here() -> (CommandKey, Desktop) {
        let desktop = if cfg!(target_os = "macos") {
            Desktop::Mac
        } else if cfg!(windows) {
            Desktop::Windows
        } else {
            Desktop::Linux
        };
        (CommandKey::Ctrl, desktop)
    }

    #[test]
    fn display_and_search_use_the_actual_platform_binding() {
        let here = here();
        let rows = catalog();
        let row = rows
            .iter()
            .find(|row| row.label == "New agent tab")
            .unwrap();
        assert_eq!(
            row.display(here),
            if cfg!(target_os = "macos") {
                "Cmd+T"
            } else {
                "Ctrl+T"
            }
        );
        assert!(row.matches_titled(row.label, "agent tab", here));
        assert!(row.matches_titled(row.label, &row.display(here), here));
        assert!(!row.matches_titled(row.label, "no-such-shortcut", here));
        let minus = rows.iter().find(|row| row.label == "Zoom out").unwrap();
        assert!(minus.display(here).ends_with("+-"));
        let next_space = rows
            .iter()
            .find(|row| row.label == "Next workspace")
            .unwrap();
        assert_eq!(
            next_space.display(here),
            if cfg!(target_os = "macos") {
                "Ctrl+Cmd+]"
            } else {
                "Ctrl+Alt+Page Down"
            }
        );
        // S4: Open Review, beside Focus Changes.
        let review = rows.iter().find(|row| row.label == "Open Review").unwrap();
        assert_eq!(
            review.display(here),
            if cfg!(target_os = "macos") {
                "Cmd+Shift+R"
            } else {
                "Ctrl+Shift+R"
            }
        );
        assert!(rows.iter().any(|row| row.group == "File explorer"));
        assert!(rows.iter().any(|row| row.group == "Canvas"));
    }

    /// With Super as the command key on Linux the list shows (and finds)
    /// the keys that moved; on Windows a saved Super changes nothing.
    #[test]
    fn the_list_shows_the_chosen_command_key() {
        let rows = catalog();
        let row = |label: &str| *rows.iter().find(|row| row.label == label).unwrap();
        let gnome = (CommandKey::Super, Desktop::Gnome);
        assert_eq!(row("Command palette").display(gnome), "Super+K");
        assert_eq!(row("New terminal tab").display(gnome), "Super+Shift+T");
        assert!(row("Command palette").matches_titled("Command palette", "super+k", gnome));
        // Super takes Ctrl's place in the keys written for Linux.
        assert_eq!(row("Focus composer").display(gnome), "Super+Shift+L");
        assert_eq!(row("Go to workspace 1").display(gnome), "Alt+1");
        // KDE Plasma's Meta+W is its overview: Close pane stays on Ctrl.
        let kde = (CommandKey::Super, Desktop::Kde);
        assert_eq!(row("Close pane").display(kde), "Ctrl+W");
        assert_eq!(row("Close tab").display(kde), "Super+Shift+W");
        let windows = (CommandKey::Super, Desktop::Windows);
        assert_eq!(row("Command palette").display(windows), "Ctrl+K");
        assert_eq!(row("Close tab").display(windows), "Ctrl+Shift+W");
        let mac = (CommandKey::Super, Desktop::Mac);
        assert_eq!(row("Command palette").display(mac), "Cmd+K");
    }

    /// Every shortcut row has a title in each language, found by a key made
    /// from its English label (which stays the fallback), and no two labels
    /// share a key.
    #[test]
    fn every_shortcut_title_exists_in_both_languages() {
        let texts = gentle_core::locale::Catalog::builtin();
        let mut keys = std::collections::BTreeMap::new();
        for row in catalog() {
            let key = shortcut_text_key(row.label);
            assert_eq!(texts.lookup("en", &key), Some(row.label), "{key}");
            assert!(
                texts.lookup("es", &key).is_some_and(|t| !t.is_empty()),
                "`{key}` has no Spanish title"
            );
            assert_eq!(keys.insert(key, row.label).unwrap_or(row.label), row.label);
        }
        let key = shortcut_text_key("Dismiss, or press twice to stop the response");
        assert_eq!(
            texts.lookup("es", &key),
            Some("Descartar, o pulsa dos veces para detener la respuesta")
        );
    }

    /// A search finds a row by its English label and by its title.
    #[test]
    fn a_search_matches_the_title_and_the_english_label() {
        let rows = catalog();
        let row = rows.iter().find(|r| r.label == "Save file").unwrap();
        let here = here();
        assert!(row.matches_titled("Guardar archivo", "guardar", here));
        assert!(row.matches_titled("Guardar archivo", "save", here));
        assert!(!row.matches_titled("Guardar archivo", "cerrar", here));
    }
}
