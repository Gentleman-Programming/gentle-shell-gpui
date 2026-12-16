//! Which desktop-control inputs need the user's confirmation first: a click
//! or key that activates a detected risky action, or Return in a message
//! composer. An input that may press something on a target that can't be
//! read needs confirmation too ([`Risk::Unreadable`]).
//! Ported from Gentle Dot's risk rules, with neutral roles
//! the platform readers (macOS AX, Windows UI Automation, Linux AT-SPI) map
//! theirs to, and a structured [`Risk`] the app words in the user's language.

#[cfg(any(windows, test))]
pub mod windows;

/// Words that make an action risky, in English, Spanish, French, German,
/// Portuguese and Italian. `place order` is a phrase.
const RISKY: &[&str] = &[
    "send",
    "pay",
    "buy",
    "purchase",
    "delete",
    "remove",
    "submit",
    "confirm",
    "transfer",
    "place order",
    "checkout",
    "enviar",
    "pagar",
    "comprar",
    "eliminar",
    "borrar",
    "confirmar",
    "transferir",
    "envoyer",
    "payer",
    "acheter",
    "supprimer",
    "confirmer",
    "transférer",
    "commander",
    "senden",
    "absenden",
    "bezahlen",
    "kaufen",
    "löschen",
    "entfernen",
    "bestätigen",
    "überweisen",
    "excluir",
    "invia",
    "inviare",
    "paga",
    "pagare",
    "acquista",
    "elimina",
    "conferma",
    "trasferisci",
];

/// Extra words that make a text field send-like (a chat or comment composer),
/// where Return usually sends.
const SEND_LIKE_FIELD: &[&str] = &[
    "message",
    "messages",
    "reply",
    "comment",
    "chat",
    "post",
    "mensaje",
    "mensajes",
    "responder",
    "respuesta",
    "comentario",
    "comentar",
    "publicar",
];

/// An element's role, as the platform reader maps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Button,
    MenuItem,
    Link,
    TextField,
    /// A window, pane or group: hit, it means the real control is unknown.
    Container,
    #[default]
    Other,
}

/// What the accessibility API reports about an element: its role and its
/// title, description and value joined into one label.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Element {
    pub role: Role,
    pub label: String,
}

/// The focused element and its window's default button, if any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Focus {
    pub element: Element,
    pub is_default_button: bool,
    pub default_button: Option<Element>,
}

/// An input, with what the reader could see of its target (`None`: nothing).
#[derive(Debug, Clone, Copy)]
pub enum Act<'a> {
    /// A click: the element under the point first, then its ancestors.
    Click(Option<&'a [Element]>),
    /// Return (or Enter).
    Return(Option<&'a Focus>),
    /// Space: it presses a focused button.
    Space(Option<&'a Focus>),
    /// Typed text: a newline presses Return and a space presses a focused button.
    Type(&'a str, Option<&'a Focus>),
    /// Any other input (scrolling, other keys).
    Other,
}

/// Why an input needs a confirmation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Risk {
    /// It presses a button, menu item or link whose text is risky.
    Press { role: Role, label: String },
    /// It presses the window's default button.
    DefaultButton { label: String },
    /// Return in a field where it may send (a risky or message-like field).
    SendField { label: String },
    /// A key chord that deletes whatever is selected (Delete, or
    /// cmd+Backspace, which moves files to the Trash on macOS), as written.
    DeleteKey { keys: String },
    /// It may press something, but the target can't be read.
    Unreadable,
}

/// The first risky word or phrase in `text`, on whole words, case-insensitively.
pub fn risky_word(text: &str) -> Option<&'static str> {
    find_in(text, RISKY)
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The first entry of `list` found in `text` as whole words, in order.
fn find_in(text: &str, list: &[&'static str]) -> Option<&'static str> {
    let words = words(text);
    list.iter().copied().find(|entry| {
        let entry: Vec<&str> = entry.split(' ').collect();
        words
            .windows(entry.len())
            .any(|window| window.iter().zip(&entry).all(|(a, b)| a == b))
    })
}

impl Element {
    fn is_pressable(&self) -> bool {
        matches!(self.role, Role::Button | Role::MenuItem | Role::Link)
    }
}

/// `parts` of a label (an element's name, description and value, or the
/// labels of an element and those inside it) joined by spaces, without
/// empty ones or one already said (ignoring case): a menu item named and
/// described "Delete" reads "Delete", not "Delete Delete".
pub fn join_label<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for part in parts.into_iter().map(str::trim) {
        if !part.is_empty() && !kept.iter().any(|k| k.to_lowercase() == part.to_lowercase()) {
            kept.push(part);
        }
    }
    kept.join(" ")
}

/// A pressable element in `chain` (the one under the point or an ancestor)
/// whose own text, or the text of the elements inside it, is risky.
fn risky_click(chain: &[Element]) -> Option<Risk> {
    if let Some(pressable) = chain.iter().position(Element::is_pressable) {
        let label = join_label(chain[..=pressable].iter().map(|e| e.label.as_str()));
        if risky_word(&label).is_some() {
            return Some(Risk::Press {
                role: chain[pressable].role,
                label,
            });
        }
    }

    // A neutral inner control can sit inside a risky action, for example
    // "Continue" in a "Delete account" group. Keep that evidence.
    chain.iter().find_map(|element| {
        if !element.is_pressable() && element.role != Role::Container {
            return None;
        }
        let label = element.label.trim();
        risky_word(label).map(|_| Risk::Press {
            role: element.role,
            label: label.to_string(),
        })
    })
}

/// Space presses the focused button; in a field it only types a space.
fn risky_space(focus: &Focus) -> Option<Risk> {
    let element = &focus.element;
    if !focus.is_default_button && !element.is_pressable() {
        return None;
    }
    let label = element.label.trim();
    risky_word(label)?;
    let label = label.to_string();
    if focus.is_default_button {
        return Some(Risk::DefaultButton { label });
    }
    Some(Risk::Press {
        role: element.role,
        label,
    })
}

fn risky_return(focus: &Focus) -> Option<Risk> {
    if let Some(risk) = risky_space(focus) {
        return Some(risk);
    }
    let element = &focus.element;
    let label = element.label.trim();
    if element.role == Role::TextField
        && (risky_word(label).is_some() || find_in(label, SEND_LIKE_FIELD).is_some())
    {
        return Some(Risk::SendField {
            label: label.to_string(),
        });
    }
    let default = focus.default_button.as_ref()?.label.trim();
    risky_word(default).map(|_| Risk::DefaultButton {
        label: default.to_string(),
    })
}

/// Whether typing `text` presses Return: Linux sends a carriage return as
/// Return too, Windows drops it.
fn types_return(text: &str) -> bool {
    text.contains('\n') || (cfg!(target_os = "linux") && text.contains('\r'))
}

/// Why `act` needs a confirmation, or `None` when it doesn't.
pub fn assess(act: Act<'_>) -> Option<Risk> {
    match act {
        Act::Click(None) | Act::Return(None) | Act::Space(None) => Some(Risk::Unreadable),
        Act::Click(Some(chain)) => risky_click(chain),
        Act::Return(Some(focus)) => risky_return(focus),
        Act::Space(Some(focus)) => risky_space(focus),
        // Return or Space typed into something unread.
        Act::Type(text, None) => {
            (types_return(text) || text.contains(' ')).then_some(Risk::Unreadable)
        }
        Act::Type(text, Some(focus)) => types_return(text)
            .then(|| risky_return(focus))
            .flatten()
            .or_else(|| text.contains(' ').then(|| risky_space(focus)).flatten()),
        Act::Other => None,
    }
}

/// The risk of a `gentle-screen` input op, given what the platform reader
/// saw: the element under the click point (then its ancestors) and the
/// focused element. `None` (nothing read) makes an input that may press
/// something [`Risk::Unreadable`].
/// Keys: Return or Space in any chord (`ctrl+enter` sends too) are checked.
pub fn op_risk(
    op: &crate::screen::Op,
    under: Option<&[Element]>,
    focus: Option<&Focus>,
) -> Option<Risk> {
    use crate::screen::{Key, Op, parse_keys};
    match op {
        Op::Click { .. } => assess(Act::Click(under)),
        Op::Type { text, .. } => assess(Act::Type(text, focus)),
        // Keys it can't read are checked by the op itself, which refuses them.
        Op::Key { keys, .. } => parse_keys(keys)
            .ok()?
            .iter()
            .zip(keys.split_whitespace())
            .find_map(|(chord, written)| match chord.key {
                Key::Enter => assess(Act::Return(focus)),
                Key::Space => assess(Act::Space(focus)),
                // Deletes the selection whatever has the focus.
                Key::Delete => Some(Risk::DeleteKey {
                    keys: written.into(),
                }),
                Key::Backspace if chord.modifiers.cmd => Some(Risk::DeleteKey {
                    keys: written.into(),
                }),
                _ => None,
            }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(role: Role, label: &str) -> Element {
        Element {
            role,
            label: label.into(),
        }
    }

    fn focus(element: Element) -> Focus {
        Focus {
            element,
            ..Focus::default()
        }
    }

    #[test]
    fn risky_words_match_whole_and_case_insensitively() {
        assert_eq!(risky_word("SEND now"), Some("send"));
        assert_eq!(risky_word("Pagar ahora"), Some("pagar"));
        assert_eq!(risky_word("Eliminar conversación"), Some("eliminar"));
        assert_eq!(risky_word("Place Order"), Some("place order"));
        // French, German, Portuguese and Italian too.
        assert_eq!(risky_word("Supprimer le fichier"), Some("supprimer"));
        assert_eq!(risky_word("Jetzt LÖSCHEN"), Some("löschen"));
        assert_eq!(risky_word("Excluir conta"), Some("excluir"));
        assert_eq!(risky_word("Invia messaggio"), Some("invia"));
        assert_eq!(risky_word("Sender settings"), None);
        assert_eq!(risky_word("order placed"), None);
        assert_eq!(risky_word(""), None);
    }

    #[test]
    fn clicking_a_risky_button_menu_item_or_link_is_risky() {
        for role in [Role::Button, Role::MenuItem, Role::Link] {
            for label in [
                "Delete account",
                "Enviar correo",
                "Comprar",
                "Pagar",
                "Transferir",
            ] {
                let chain = [element(role, label)];
                assert_eq!(
                    assess(Act::Click(Some(&chain))),
                    Some(Risk::Press {
                        role,
                        label: label.into()
                    })
                );
            }
        }
    }

    #[test]
    fn a_click_inside_a_risky_button_counts_the_button() {
        let chain = [element(Role::Other, "Send"), element(Role::Button, "")];
        assert_eq!(
            assess(Act::Click(Some(&chain))),
            Some(Risk::Press {
                role: Role::Button,
                label: "Send".into()
            })
        );
    }

    #[test]
    fn harmless_clicks_are_not_risky() {
        assert_eq!(
            assess(Act::Click(Some(&[element(Role::Button, "Open")]))),
            None
        );
        // Risky text that nothing presses (a paragraph).
        assert_eq!(
            assess(Act::Click(Some(&[element(Role::Other, "Delete")]))),
            None
        );
        assert_eq!(assess(Act::Click(Some(&[]))), None);
    }

    #[test]
    fn input_on_a_target_that_cant_be_read_needs_confirmation() {
        assert_eq!(assess(Act::Click(None)), Some(Risk::Unreadable));
        assert_eq!(assess(Act::Return(None)), Some(Risk::Unreadable));
        assert_eq!(assess(Act::Space(None)), Some(Risk::Unreadable));
        assert_eq!(assess(Act::Type("hi\n", None)), Some(Risk::Unreadable));
        assert_eq!(assess(Act::Type("hi there", None)), Some(Risk::Unreadable));
        // A single word presses nothing, whatever has the focus.
        assert_eq!(assess(Act::Type("hello", None)), None);
    }

    #[test]
    fn typing_a_single_word_into_anything_is_not_risky() {
        assert_eq!(assess(Act::Type("hello", None)), None);
        assert_eq!(
            assess(Act::Type(
                "hello",
                Some(&focus(element(Role::Button, "Send")))
            )),
            None
        );
    }

    #[test]
    fn a_focused_default_button_needs_a_risky_label() {
        let mut f = Focus {
            element: element(Role::Button, "Search"),
            is_default_button: true,
            ..Focus::default()
        };
        assert_eq!(assess(Act::Return(Some(&f))), None);
        assert_eq!(assess(Act::Space(Some(&f))), None);
        f.element.label = "Pay".into();
        let pay = Some(Risk::DefaultButton {
            label: "Pay".into(),
        });
        assert_eq!(assess(Act::Return(Some(&f))), pay);
        assert_eq!(assess(Act::Space(Some(&f))), pay);
    }

    #[test]
    fn return_or_space_on_a_risky_button_is_risky() {
        let f = focus(element(Role::Button, "Pay now"));
        let press = Some(Risk::Press {
            role: Role::Button,
            label: "Pay now".into(),
        });
        assert_eq!(assess(Act::Return(Some(&f))), press);
        assert_eq!(assess(Act::Space(Some(&f))), press);
    }

    /// Linux sends a carriage return as Return; Windows drops it.
    #[test]
    fn a_carriage_return_is_return_where_the_backend_sends_it() {
        let f = focus(element(Role::TextField, "Write a message"));
        let sends = cfg!(target_os = "linux");
        assert_eq!(
            assess(Act::Type("hi\r", Some(&f))),
            sends.then(|| Risk::SendField {
                label: "Write a message".into()
            })
        );
        assert_eq!(
            assess(Act::Type("hi\r", None)),
            sends.then_some(Risk::Unreadable)
        );
        // Ordinary text stays as it was.
        assert_eq!(assess(Act::Type("hello", Some(&f))), None);
    }

    #[test]
    fn return_in_a_message_field_may_send() {
        for label in ["Write a message", "Escribe un comentario", "Confirm code"] {
            let f = focus(element(Role::TextField, label));
            assert_eq!(
                assess(Act::Return(Some(&f))),
                Some(Risk::SendField {
                    label: label.into()
                }),
                "{label}"
            );
            assert_eq!(
                assess(Act::Type("hi\n", Some(&f))),
                Some(Risk::SendField {
                    label: label.into()
                })
            );
        }
    }

    #[test]
    fn return_with_a_risky_default_button_in_the_window_is_risky() {
        let f = Focus {
            element: element(Role::TextField, "Name"),
            is_default_button: false,
            default_button: Some(element(Role::Button, "Submit")),
        };
        assert_eq!(
            assess(Act::Return(Some(&f))),
            Some(Risk::DefaultButton {
                label: "Submit".into()
            })
        );
        // Space in a field only types a space.
        assert_eq!(assess(Act::Space(Some(&f))), None);
    }

    #[test]
    fn return_in_an_ordinary_field_is_not_risky() {
        let f = focus(element(Role::TextField, "Search"));
        assert_eq!(assess(Act::Return(Some(&f))), None);
        assert_eq!(assess(Act::Type("two words\n", Some(&f))), None);
    }

    #[test]
    fn typed_spaces_on_a_risky_focused_button_are_risky() {
        let f = focus(element(Role::Button, "Borrar"));
        assert_eq!(
            assess(Act::Type("a b", Some(&f))),
            Some(Risk::Press {
                role: Role::Button,
                label: "Borrar".into()
            })
        );
    }

    #[test]
    fn other_input_is_never_risky() {
        assert_eq!(assess(Act::Other), None);
    }
}

#[cfg(test)]
mod op_tests {
    use super::*;
    use crate::screen::parse_args;

    fn op(line: &str) -> crate::screen::Op {
        parse_args(&line.split(' ').map(String::from).collect::<Vec<_>>()).unwrap()
    }

    fn field(label: &str) -> Focus {
        Focus {
            element: Element {
                role: Role::TextField,
                label: label.into(),
            },
            ..Focus::default()
        }
    }

    #[test]
    fn unread_clicks_and_pressing_keys_need_confirmation() {
        for line in [
            "click 1 10 10",
            "key 1 tab enter",
            "key 1 ctrl+enter",
            "key 1 space",
        ] {
            assert_eq!(
                op_risk(&op(line), None, None),
                Some(Risk::Unreadable),
                "{line}"
            );
        }
        // Keys that press nothing and scrolling don't.
        assert_eq!(op_risk(&op("key 1 tab"), None, None), None);
        assert_eq!(op_risk(&op("scroll 1 300"), None, None), None);
    }

    #[test]
    fn labels_join_their_parts_once() {
        // A menu item whose name and help text read the same.
        assert_eq!(
            join_label(["Eliminar", " eliminar ", "", "Supr"]),
            "Eliminar Supr"
        );
        assert_eq!(join_label(["", "  "]), "");
    }

    #[test]
    fn a_pressable_and_its_text_with_the_same_label_show_it_once() {
        let chain = [
            Element {
                role: Role::Other,
                label: "Eliminar".into(),
            },
            Element {
                role: Role::MenuItem,
                label: "Eliminar".into(),
            },
        ];
        assert_eq!(
            op_risk(&op("click 1 10 10"), Some(&chain), None),
            Some(Risk::Press {
                role: Role::MenuItem,
                label: "Eliminar".into()
            })
        );
    }

    #[test]
    fn deleting_keys_need_confirmation_even_unread() {
        for (line, keys) in [
            ("key 1 delete", "delete"),
            ("key 1 tab shift+Delete", "shift+Delete"),
            ("key 1 cmd+backspace", "cmd+backspace"),
        ] {
            assert_eq!(
                op_risk(&op(line), None, None),
                Some(Risk::DeleteKey { keys: keys.into() }),
                "{line}"
            );
        }
        // Backspace alone corrects typing.
        assert_eq!(op_risk(&op("key 1 backspace"), None, None), None);
    }

    #[test]
    fn scrolling_other_keys_and_one_word_are_never_risky() {
        assert_eq!(op_risk(&op("scroll 1 300"), None, None), None);
        assert_eq!(op_risk(&op("key 1 ctrl+s tab"), None, None), None);
        assert_eq!(op_risk(&op("type 1 hello"), None, None), None);
    }

    #[test]
    fn what_the_reader_saw_decides_when_it_saw_it() {
        let send = [Element {
            role: Role::Button,
            label: "Send".into(),
        }];
        assert_eq!(
            op_risk(&op("click 1 10 10"), Some(&send), None),
            Some(Risk::Press {
                role: Role::Button,
                label: "Send".into()
            })
        );
        assert_eq!(
            op_risk(&op("key 1 enter"), None, Some(&field("Search"))),
            None
        );
        assert_eq!(
            op_risk(&op("key 1 enter"), None, Some(&field("Message"))),
            Some(Risk::SendField {
                label: "Message".into()
            })
        );
    }
}

#[cfg(test)]
mod reader_gap_tests {
    use super::*;

    fn element(role: Role, label: &str) -> Element {
        Element {
            role,
            label: label.into(),
        }
    }

    #[test]
    fn a_container_alone_does_not_require_confirmation() {
        // A window, pane or group under the point: the real control is unknown
        // (custom-drawn, or a web view whose tree isn't built yet).
        let window = [element(Role::Container, "Chat — Slack")];
        assert_eq!(assess(Act::Click(Some(&window))), None);
        // Plain text in a container still isn't risky.
        let text = [
            element(Role::Other, "Delete"),
            element(Role::Container, "Doc"),
        ];
        assert_eq!(assess(Act::Click(Some(&text))), None);
    }

    #[test]
    fn enter_without_a_known_default_uses_the_focused_field() {
        for label in [
            "Address and search bar google.com",
            "Buscar perros con calcetines",
        ] {
            let field = Focus {
                element: element(Role::TextField, label),
                ..Focus::default()
            };
            assert_eq!(assess(Act::Return(Some(&field))), None);
            assert_eq!(assess(Act::Type("two words\n", Some(&field))), None);
        }
        let message = Focus {
            element: element(Role::TextField, "Mensaje"),
            ..Focus::default()
        };
        assert_eq!(
            assess(Act::Return(Some(&message))),
            Some(Risk::SendField {
                label: "Mensaje".into()
            })
        );
    }
}
