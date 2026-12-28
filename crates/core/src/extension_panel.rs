//! `gentle-shell.panel/v1`: a panel a Pi extension docks in the right
//! sidebar, declared through the widget channel as
//! `setWidget("gentle-shell.panel:<id>", [json])`. Schema and example:
//! `docs/integrations.md#extension-panels`.

use serde::Deserialize;

pub const SCHEMA: &str = "gentle-shell.panel/v1";
/// Every widget key with this prefix is a panel, never a composer chip.
pub const KEY_PREFIX: &str = "gentle-shell.panel:";

/// The longest panel title, section title, label or action label (chars).
pub const LABEL_MAX: usize = 80;
/// The longest item detail (chars).
pub const DETAIL_MAX: usize = 200;
pub const SECTIONS_MAX: usize = 20;
pub const ITEMS_MAX: usize = 100;
pub const ACTIONS_MAX: usize = 4;
/// The longest action id a panel provider may name (chars).
pub const ID_MAX: usize = 200;
/// A larger record is not read at all.
pub const RECORD_MAX: usize = 1 << 20;

/// A panel to dock. Only `kind: "items"` exists in v1; a later kind (a page
/// shown in the built-in browser) becomes another [`Body`].
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub title: String,
    /// A line under the title (at most [`DETAIL_MAX`] chars).
    pub description: Option<String>,
    /// A bundled icon's name (`lock`, `key-round`…), as the extension sent it.
    pub icon: Option<String>,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Items(Vec<Section>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub title: Option<String>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub label: String,
    pub detail: Option<String>,
    pub tone: Tone,
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Normal,
    Muted,
    Success,
    Warning,
    Danger,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub label: String,
    /// What an agent-declared panel's button runs: a `/command` the
    /// session's backend registered.
    pub command: Option<String>,
    /// What a provider panel's button sends back to its provider. An action
    /// has one or both; the panel's origin decides which one it uses.
    pub id: Option<String>,
}

/// Whether `key` names a panel (valid or not): such a widget is never a chip.
pub fn is_panel_key(key: &str) -> bool {
    key.starts_with(KEY_PREFIX)
}

/// The panel id in `key`, when it is a valid one ([`valid_id`]).
pub fn panel_id(key: &str) -> Option<&str> {
    let id = key.strip_prefix(KEY_PREFIX)?;
    valid_id(id).then_some(id)
}

/// Whether `id` names a panel or a panel provider:
/// `[a-z0-9][a-z0-9._-]{0,63}`.
pub fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    id.len() <= 64
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
}

/// The panel a widget's lines declare: one JSON record of this schema. An
/// unknown `kind`, bad JSON, a missing title or a wrong type is none. Text
/// past its bound is cut, and sections, items and actions past theirs are
/// dropped.
pub fn parse(lines: &[String]) -> Option<Panel> {
    let [line] = lines else {
        return None;
    };
    record(line, false)
}

/// A provider's stdout line as a panel (`docs/integrations.md#panel-providers`):
/// a record of this schema with `"type": "panel"`. Anything else, or a line
/// over [`RECORD_MAX`], is none.
pub fn parse_provider_line(line: &str) -> Option<Panel> {
    record(line.strip_suffix('\r').unwrap_or(line), true)
}

/// One record as [`parse`] reads it; a provider's also says `type: panel`.
fn record(line: &str, provider: bool) -> Option<Panel> {
    if line.len() > RECORD_MAX {
        return None;
    }
    let raw: RawPanel = serde_json::from_str(line).ok()?;
    if provider && raw.record.as_deref() != Some("panel") {
        return None;
    }
    if raw.schema != SCHEMA || raw.kind.as_deref().is_some_and(|kind| kind != "items") {
        return None;
    }
    let title = clip(&raw.title, LABEL_MAX).filter(|title| !title.is_empty())?;
    let mut sections = Vec::new();
    for section in raw.sections.into_iter().take(SECTIONS_MAX) {
        let mut items = Vec::new();
        for item in section.items.into_iter().take(ITEMS_MAX) {
            let mut actions = Vec::new();
            for action in item.actions.into_iter().take(ACTIONS_MAX) {
                let id_ok = |id: &String| !id.is_empty() && id.chars().count() <= ID_MAX;
                if (action.command.is_none() && action.id.is_none())
                    || action.id.as_ref().is_some_and(|id| !id_ok(id))
                {
                    return None;
                }
                actions.push(Action {
                    label: clip(&action.label, LABEL_MAX).unwrap_or_default(),
                    command: action.command,
                    id: action.id,
                });
            }
            items.push(Item {
                label: clip(&item.label, LABEL_MAX).unwrap_or_default(),
                detail: item.detail.and_then(|d| clip(&d, DETAIL_MAX)),
                tone: match item.tone.as_deref() {
                    Some("muted") => Tone::Muted,
                    Some("success") => Tone::Success,
                    Some("warning") => Tone::Warning,
                    Some("danger") => Tone::Danger,
                    _ => Tone::Normal,
                },
                actions,
            });
        }
        sections.push(Section {
            title: section.title.and_then(|t| clip(&t, LABEL_MAX)),
            items,
        });
    }
    Some(Panel {
        title,
        description: raw.description.and_then(|d| clip(&d, DETAIL_MAX)),
        icon: raw.icon.filter(|icon| !icon.is_empty()),
        body: Body::Items(sections),
    })
}

/// The command an action names: `/name args` gives `name`; text that is not
/// a slash command gives none, so it is never sent as a prompt.
pub fn command_name(command: &str) -> Option<&str> {
    let name = command.strip_prefix('/')?.split_whitespace().next()?;
    (!command[1..].starts_with(char::is_whitespace)).then_some(name)
}

/// `text` without terminal styling, at most `max` chars (an ellipsis ends a
/// cut one); none when nothing is left.
fn clip(text: &str, max: usize) -> Option<String> {
    let text = crate::text::plain(text);
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= max {
        return Some(text.to_string());
    }
    let cut: String = text.chars().take(max - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

#[derive(Deserialize)]
struct RawPanel {
    #[serde(rename = "type")]
    record: Option<String>,
    schema: String,
    kind: Option<String>,
    title: String,
    description: Option<String>,
    icon: Option<String>,
    sections: Vec<RawSection>,
}

#[derive(Deserialize)]
struct RawSection {
    title: Option<String>,
    items: Vec<RawItem>,
}

#[derive(Deserialize)]
struct RawItem {
    label: String,
    detail: Option<String>,
    tone: Option<String>,
    #[serde(default)]
    actions: Vec<RawAction>,
}

#[derive(Deserialize)]
struct RawAction {
    label: String,
    command: Option<String>,
    id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn record(value: Value) -> Vec<String> {
        vec![value.to_string()]
    }

    fn items(panel: &Panel) -> &[Section] {
        match &panel.body {
            Body::Items(sections) => sections,
        }
    }

    const DOCUMENTED: &str = r#"{"schema":"gentle-shell.panel/v1","title":"runeguard","icon":"lock","sections":[{"title":"Candados","items":[{"label":"hml","detail":"abierto · 3 keys","tone":"success","actions":[{"label":"Cerrar","command":"/runeguard close hml"}]},{"label":"prod","detail":"cerrado"}]}]}"#;

    /// S1: the documented record parses, with `kind` defaulting to items.
    #[test]
    fn the_documented_panel_parses() {
        let panel = parse(&[DOCUMENTED.to_string()]).unwrap();
        assert_eq!(panel.title, "runeguard");
        assert_eq!(panel.icon.as_deref(), Some("lock"));
        let sections = items(&panel);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].title.as_deref(), Some("Candados"));
        let open = &sections[0].items[0];
        assert_eq!(open.label, "hml");
        assert_eq!(open.detail.as_deref(), Some("abierto · 3 keys"));
        assert_eq!(open.tone, Tone::Success);
        assert_eq!(
            open.actions,
            [Action {
                label: "Cerrar".into(),
                command: Some("/runeguard close hml".into()),
                id: None,
            }]
        );
        let closed = &sections[0].items[1];
        assert_eq!((closed.tone, closed.actions.len()), (Tone::Normal, 0));
        assert_eq!(closed.detail.as_deref(), Some("cerrado"));
    }

    #[test]
    fn every_tone_is_read_and_an_unknown_one_is_normal() {
        let tones = ["normal", "muted", "success", "warning", "danger", "neon"];
        let panel = parse(&record(json!({
            "schema": SCHEMA, "kind": "items", "title": "t",
            "sections": [{"items": tones.map(|tone| json!({"label": tone, "tone": tone}))}],
        })))
        .unwrap();
        let read: Vec<_> = items(&panel)[0].items.iter().map(|i| i.tone).collect();
        use Tone::*;
        assert_eq!(read, [Normal, Muted, Success, Warning, Danger, Normal]);
    }

    /// S1/S7: a kind v1 doesn't know is no panel, and no failure.
    #[test]
    fn an_unknown_kind_is_no_panel() {
        let page = json!({"schema": SCHEMA, "kind": "page", "title": "Atalaya",
            "url": "https://example.com", "sections": []});
        assert_eq!(parse(&record(page)), None);
    }

    /// S1: bad JSON, another schema, wrong types, no title or more than one
    /// line declare no panel.
    #[test]
    fn an_invalid_record_is_no_panel() {
        let valid = json!({"schema": SCHEMA, "title": "t", "sections": []});
        assert!(parse(&record(valid.clone())).is_some());
        let mut cases = vec![
            vec!["{not json".to_string()],
            vec![],
            vec![valid.to_string(), valid.to_string()],
        ];
        for broken in [
            json!({"schema": "gentle-shell.panel/v2", "title": "t", "sections": []}),
            json!({"title": "t", "sections": []}),
            json!({"schema": SCHEMA, "sections": []}),
            json!({"schema": SCHEMA, "title": "  ", "sections": []}),
            json!({"schema": SCHEMA, "title": "t"}),
            json!({"schema": SCHEMA, "title": 3, "sections": []}),
            json!({"schema": SCHEMA, "title": "t", "sections": [{"items": [{"detail": "x"}]}]}),
            json!({"schema": SCHEMA, "title": "t", "sections": [{"items": [
                {"label": "x", "actions": [{"label": "Go"}]}]}]}),
            json!({"schema": SCHEMA, "kind": 1, "title": "t", "sections": []}),
        ] {
            cases.push(record(broken));
        }
        for case in cases {
            assert_eq!(parse(&case), None, "{case:?}");
        }
        let huge = format!(
            r#"{{"schema":"{SCHEMA}","title":"t","sections":[],"pad":"{}"}}"#,
            "x".repeat(RECORD_MAX)
        );
        assert_eq!(parse(&[huge]), None);
    }

    /// S1: text is cut at its bound and counts past theirs are dropped.
    #[test]
    fn sizes_are_bounded() {
        let long = "a".repeat(300);
        let action = json!({"label": long, "command": "/x"});
        let item = json!({"label": long, "detail": long, "actions": vec![action; 6]});
        let mut list = vec![item];
        list.extend(vec![json!({"label": "x"}); 120]);
        let section = json!({"title": long, "items": list});
        let panel = parse(&record(json!({
            "schema": SCHEMA, "title": long, "sections": vec![section; 25],
        })))
        .unwrap();
        let chars = |text: &str| text.chars().count();
        assert_eq!(chars(&panel.title), LABEL_MAX);
        assert!(panel.title.ends_with('…'));
        let sections = items(&panel);
        assert_eq!(sections.len(), SECTIONS_MAX);
        assert_eq!(chars(sections[0].title.as_deref().unwrap()), LABEL_MAX);
        assert_eq!(sections[0].items.len(), ITEMS_MAX);
        let item = &sections[0].items[0];
        assert_eq!(chars(&item.label), LABEL_MAX);
        assert_eq!(chars(item.detail.as_deref().unwrap()), DETAIL_MAX);
        assert_eq!(item.actions.len(), ACTIONS_MAX);
        assert_eq!(chars(&item.actions[0].label), LABEL_MAX);
        // At the bound, nothing is cut.
        let exact = "b".repeat(LABEL_MAX);
        let panel = parse(&record(
            json!({"schema": SCHEMA, "title": exact, "sections": []}),
        ));
        assert_eq!(panel.unwrap().title, exact);
    }

    #[test]
    fn terminal_styling_never_reaches_a_label() {
        let panel = parse(&record(
            json!({"schema": SCHEMA, "title": "\u{1b}[32mok\u{1b}[0m",
            "icon": "", "sections": []}),
        ))
        .unwrap();
        assert_eq!((panel.title.as_str(), panel.icon), ("ok", None));
    }

    /// S1: ids match `[a-z0-9][a-z0-9._-]{0,63}`; any key with the prefix is
    /// a panel's, valid or not.
    #[test]
    fn panel_ids_are_validated() {
        let key = |id: &str| format!("{KEY_PREFIX}{id}");
        for valid in ["runeguard", "0", "a.b_c-d", &"a".repeat(64)] {
            assert_eq!(panel_id(&key(valid)), Some(valid), "{valid}");
            assert!(is_panel_key(&key(valid)));
        }
        for invalid in ["", "Rune", "-a", ".a", "a b", "a/b", "ñ", &"a".repeat(65)] {
            assert_eq!(panel_id(&key(invalid)), None, "{invalid:?}");
            assert!(is_panel_key(&key(invalid)));
        }
        for other in [
            "runeguard",
            "gentle-agents",
            "gentle-shell.panel",
            "gentle:yolo",
        ] {
            assert_eq!(panel_id(other), None);
            assert!(!is_panel_key(other));
        }
    }

    /// S3: only a slash command names one; its name ends at a space.
    #[test]
    fn an_action_names_a_slash_command() {
        assert_eq!(command_name("/runeguard open hml"), Some("runeguard"));
        assert_eq!(command_name("/gentle:panel"), Some("gentle:panel"));
        for not in ["runeguard open", "", "/", "/ runeguard", " /runeguard"] {
            assert_eq!(command_name(not), None, "{not:?}");
        }
    }

    /// S9: `description` is read for agent-declared panels too, cut at 200.
    #[test]
    fn a_description_is_read_and_bounded() {
        let panel = parse(&record(json!({"schema": SCHEMA, "title": "t",
            "description": "Credenciales fuera del alcance", "sections": []})))
        .unwrap();
        assert_eq!(
            panel.description.as_deref(),
            Some("Credenciales fuera del alcance")
        );
        let long = "d".repeat(300);
        let panel = parse(&record(
            json!({"schema": SCHEMA, "title": "t", "description": long, "sections": []}),
        ))
        .unwrap();
        assert_eq!(panel.description.unwrap().chars().count(), DETAIL_MAX);
        let none = parse(&record(
            json!({"schema": SCHEMA, "title": "t", "sections": []}),
        ));
        assert_eq!(none.unwrap().description, None);
    }

    /// S9: an action names a `command`, an `id` (≤ 200 chars) or both; one
    /// with neither, or a longer id, is no panel.
    #[test]
    fn an_action_names_a_command_or_an_id() {
        let with = |action: Value| {
            parse(&record(json!({"schema": SCHEMA, "title": "t",
                "sections": [{"items": [{"label": "x", "actions": [action]}]}]})))
            .map(|panel| items(&panel)[0].items[0].actions[0].clone())
        };
        let id = with(json!({"label": "Abrir", "id": "open:hml"})).unwrap();
        assert_eq!((id.command, id.id.as_deref()), (None, Some("open:hml")));
        let both = with(json!({"label": "A", "id": "a", "command": "/a"})).unwrap();
        assert_eq!(
            (both.command.as_deref(), both.id.as_deref()),
            (Some("/a"), Some("a"))
        );
        let longest = "i".repeat(ID_MAX);
        assert_eq!(
            with(json!({"label": "A", "id": longest})).unwrap().id,
            Some(longest)
        );
        for broken in [
            json!({"label": "A"}),
            json!({"label": "A", "id": "i".repeat(ID_MAX + 1)}),
            json!({"label": "A", "id": ""}),
            json!({"label": "A", "id": 3}),
        ] {
            assert_eq!(with(broken.clone()), None, "{broken}");
        }
    }

    const PROVIDER_LINE: &str = r#"{"type":"panel","schema":"gentle-shell.panel/v1","kind":"items","title":"runeguard","description":"Credenciales","sections":[{"title":"Candados","items":[{"label":"hml","actions":[{"label":"Cerrar","id":"close:hml"}]}]}]}"#;

    /// S9: a provider line is a panel record with `type: panel`.
    #[test]
    fn a_provider_line_is_a_panel_record() {
        let panel = parse_provider_line(PROVIDER_LINE).unwrap();
        assert_eq!(panel.title, "runeguard");
        assert_eq!(panel.description.as_deref(), Some("Credenciales"));
        let action = &items(&panel)[0].items[0].actions[0];
        assert_eq!(action.id.as_deref(), Some("close:hml"));
        // A trailing CR (a Windows provider) is fine.
        assert!(parse_provider_line(&format!("{PROVIDER_LINE}\r")).is_some());
        let mut value: Value = serde_json::from_str(PROVIDER_LINE).unwrap();
        for broken in [json!(null), json!("action"), json!("Panel")] {
            if broken.is_null() {
                value.as_object_mut().unwrap().remove("type");
            } else {
                value["type"] = broken;
            }
            assert_eq!(parse_provider_line(&value.to_string()), None, "{value}");
        }
        for broken in ["", "{", "[]", "null", "{\"type\":\"panel\"}"] {
            assert_eq!(parse_provider_line(broken), None, "{broken:?}");
        }
        let huge = PROVIDER_LINE.replace(
            "\"title\":\"runeguard\"",
            &format!(
                "\"pad\":\"{}\",\"title\":\"runeguard\"",
                "x".repeat(RECORD_MAX)
            ),
        );
        assert_eq!(parse_provider_line(&huge), None, "over 1 MiB");
    }
}
