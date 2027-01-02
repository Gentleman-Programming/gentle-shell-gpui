//! The user's keymap file (`<data>/gentle-shell-gpui/keymap.json`): parsing
//! and validation, without touching GPUI or the disk.
//!
//! The file is forgiving: `//` and `/* */` comments and a comma before a
//! closing bracket are allowed (JSONC), a bad entry is reported with its index
//! and the rest still apply; an unreadable file means the defaults plus one
//! error.

use serde_json::Value;

/// The leader prefix when the file doesn't set a valid one.
pub const DEFAULT_LEADER: &str = "ctrl-space";

/// The composer's conversation chords, as the keymap names them. A null
/// written everywhere on the keys of one (`"action": null`, no context)
/// unbinds the window-wide action that shares them (ctrl-t opens a tab),
/// never the chord: ctrl-t folds the thinking blocks unless another action
/// is given those keys.
pub const CONVERSATION_CHORDS: [&str; 6] = [
    "session::ScrollToStart",
    "session::ScrollToEnd",
    "session::PreviousPrompt",
    "session::NextPrompt",
    "session::ToggleThinking",
    "session::EditQueued",
];

/// One `bindings` entry that passed the syntax checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// Position in the file's `bindings` array, for later error messages.
    pub index: usize,
    /// A keystroke or a space-separated sequence, e.g. `ctrl-space o`.
    pub keys: String,
    /// Registered action name (`gentle::OpenPalette`); `None` unbinds `keys`.
    pub action: Option<String>,
    /// Key context predicate, e.g. `GentleWorkspace`; `None` is everywhere.
    pub context: Option<String>,
}

/// Something wrong in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// The `bindings` entry it is about; `None` for the file or the leader.
    pub index: Option<usize>,
    pub message: String,
}

impl Issue {
    /// One line for the user, e.g. `keymap.json bindings[2]: …`.
    pub fn describe(&self) -> String {
        match self.index {
            Some(i) => format!("keymap.json bindings[{i}]: {}", self.message),
            None => format!("keymap.json: {}", self.message),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    /// The leader prefix; `None` when the file sets `"leader": null` (no
    /// leader keys at all).
    pub leader: Option<String>,
    pub bindings: Vec<Binding>,
    pub errors: Vec<Issue>,
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap {
            leader: Some(DEFAULT_LEADER.into()),
            bindings: Vec::new(),
            errors: Vec::new(),
        }
    }
}

/// `super` and `win` are other names of `cmd`: the keys the app binds off
/// macOS with Super as its command key are written that way.
const MODIFIERS: [&str; 9] = [
    "cmd",
    "super",
    "win",
    "ctrl",
    "alt",
    "shift",
    "fn",
    "function",
    "secondary",
];

/// Parse the file's text. Never fails: problems land in `errors`.
pub fn parse(text: &str) -> Keymap {
    let mut keymap = Keymap::default();
    if text.trim().is_empty() {
        return keymap;
    }
    let root = match read_root(text) {
        Ok(root) => root,
        Err(Unreadable::Json(e)) => {
            keymap
                .errors
                .push(file_issue(format!("{e}; using the default shortcuts")));
            return keymap;
        }
        Err(Unreadable::NotAnObject(e)) => {
            keymap.errors.push(file_issue(e));
            return keymap;
        }
    };
    match root.get("leader") {
        None => {}
        Some(Value::Null) => keymap.leader = None,
        Some(leader) => match leader_ok(leader) {
            Ok(l) => keymap.leader = Some(l),
            Err(e) => keymap
                .errors
                .push(file_issue(format!("leader: {e}; using {DEFAULT_LEADER}"))),
        },
    }
    match root.get("bindings") {
        None | Some(Value::Null) => {}
        Some(Value::Array(entries)) => {
            for (index, entry) in entries.iter().enumerate() {
                match binding(index, entry, keymap.leader.as_deref()) {
                    Ok(b) => keymap.bindings.push(b),
                    Err(message) => keymap.errors.push(Issue {
                        index: Some(index),
                        message,
                    }),
                }
            }
        }
        Some(_) => keymap
            .errors
            .push(file_issue("bindings: expected an array".into())),
    }
    keymap
}

fn file_issue(message: String) -> Issue {
    Issue {
        index: None,
        message,
    }
}

/// Why the file's text is not a keymap at all, in plain words.
enum Unreadable {
    /// A JSON mistake (`not valid JSON at line 8: …`).
    Json(String),
    /// Valid JSON that is not an object.
    NotAnObject(String),
}

impl Unreadable {
    fn message(self) -> String {
        match self {
            Unreadable::Json(m) | Unreadable::NotAnObject(m) => m,
        }
    }
}

/// The file's top-level object, comments and trailing commas allowed.
fn read_root(text: &str) -> Result<serde_json::Map<String, Value>, Unreadable> {
    let sanitized =
        strip_jsonc(text).map_err(|e| Unreadable::Json(format!("not valid JSON: {e}")))?;
    let root: Value =
        serde_json::from_str(&sanitized).map_err(|e| Unreadable::Json(json_error(&e)))?;
    match root {
        Value::Object(root) => Ok(root),
        _ => Err(Unreadable::NotAnObject(
            "expected an object with \"leader\" and \"bindings\"".into(),
        )),
    }
}

/// The file's text as plain JSON: `//` line comments and `/* */` block
/// comments removed, and a comma before a closing `]` or `}` dropped. Both are
/// replaced with spaces (newlines kept), so the parser's line and column still
/// point at the original place.
fn strip_jsonc(text: &str) -> Result<String, String> {
    Ok(drop_trailing_commas(&strip_comments(text)?))
}

fn strip_comments(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let byte = bytes[i];
        if in_string {
            out.push(byte);
            match byte {
                // A backslash escapes the next byte, `"` included.
                b'\\' => {
                    if let Some(next) = bytes.get(i + 1) {
                        out.push(*next);
                    }
                    i += 2;
                    continue;
                }
                b'"' => in_string = false,
                _ => {}
            }
            i += 1;
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                out.push(byte);
                i += 1;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out.push(b' ');
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                out.extend_from_slice(b"  ");
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        i += 2;
                        out.extend_from_slice(b"  ");
                        closed = true;
                        break;
                    }
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                }
                if !closed {
                    return Err("a /* comment is never closed".into());
                }
            }
            _ => {
                out.push(byte);
                i += 1;
            }
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn drop_trailing_commas(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let byte = bytes[i];
        if in_string {
            out.push(byte);
            match byte {
                b'\\' => {
                    if let Some(next) = bytes.get(i + 1) {
                        out.push(*next);
                    }
                    i += 2;
                    continue;
                }
                b'"' => in_string = false,
                _ => {}
            }
            i += 1;
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                out.push(byte);
            }
            b',' => {
                let mut next = i + 1;
                while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                    next += 1;
                }
                if matches!(bytes.get(next), Some(b']') | Some(b'}')) {
                    // A comma directly inside an empty container (`[,]` or
                    // `{,}`) is not a trailing comma: keep it so it becomes
                    // one file-level JSON error instead of silently
                    // disappearing.
                    if matches!(previous_non_whitespace(bytes, i), Some(b'[') | Some(b'{')) {
                        out.push(byte);
                    } else {
                        out.push(b' ');
                    }
                } else {
                    out.push(byte);
                }
            }
            _ => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The nearest non-whitespace byte before `index`, scanning backwards.
fn previous_non_whitespace(bytes: &[u8], index: usize) -> Option<u8> {
    let mut j = index;
    while j > 0 {
        j -= 1;
        if !bytes[j].is_ascii_whitespace() {
            return Some(bytes[j]);
        }
    }
    None
}

fn leader_ok(value: &Value) -> Result<String, String> {
    let keys = value.as_str().ok_or("expected a string")?;
    validate_keys(keys)?;
    if keys.split_whitespace().count() != 1 {
        return Err("must be a single keystroke".into());
    }
    let keys = keys.trim();
    // A bare key as the prefix would swallow typing everywhere.
    if !MODIFIERS.iter().any(|m| keys.starts_with(&format!("{m}-"))) {
        return Err("needs a modifier (ctrl, alt, cmd…)".into());
    }
    Ok(keys.into())
}

/// The word that stands for the leader key in an entry's `keys`.
pub const LEADER_WORD: &str = "leader";

fn binding(index: usize, entry: &Value, leader: Option<&str>) -> Result<Binding, String> {
    let entry = entry.as_object().ok_or("expected an object")?;
    let keys = entry
        .get("keys")
        .and_then(Value::as_str)
        .ok_or("\"keys\" must be a string")?;
    let keys = keys
        .split_whitespace()
        .map(|stroke| match (stroke, leader) {
            (LEADER_WORD, Some(leader)) => Ok(leader),
            (LEADER_WORD, None) => Err(format!(
                "keys {keys:?}: \"leader\" is null, so there is no leader key"
            )),
            _ => Ok(stroke),
        })
        .collect::<Result<Vec<_>, _>>()?
        .join(" ");
    validate_keys(&keys).map_err(|e| format!("keys {keys:?}: {e}"))?;
    let action = match entry.get("action") {
        Some(Value::Null) => None,
        Some(Value::String(name)) if !name.trim().is_empty() => Some(name.trim().to_string()),
        _ => return Err("\"action\" must be an action name or null".into()),
    };
    let context = match entry.get("context") {
        None | Some(Value::Null) => None,
        Some(Value::String(c)) if !c.trim().is_empty() => Some(c.trim().to_string()),
        Some(_) => return Err("\"context\" must be a string".into()),
    };
    Ok(Binding {
        index,
        keys,
        action,
        context,
    })
}

/// Check a keystroke or space-separated sequence; the error says what's wrong.
pub fn validate_keys(keys: &str) -> Result<(), String> {
    let mut any = false;
    for stroke in keys.split_whitespace() {
        any = true;
        validate_keystroke(stroke)?;
    }
    if any { Ok(()) } else { Err("empty".into()) }
}

/// `modifier-…-key`; the key may be `-` itself (`cmd--`).
fn validate_keystroke(stroke: &str) -> Result<(), String> {
    let mut rest = stroke;
    while let Some((head, tail)) = rest.split_once('-') {
        if tail.is_empty() || !MODIFIERS.contains(&head) {
            break;
        }
        rest = tail;
    }
    if rest.is_empty() || (rest.contains('-') && rest != "-") {
        return Err(format!("{stroke:?} is not modifiers followed by one key"));
    }
    if MODIFIERS.contains(&rest) {
        return Err(format!("{stroke:?} has no key after its modifiers"));
    }
    Ok(())
}

/// A JSON syntax error in plain words, with the line it is on. serde_json
/// reports an unclosed quote where the string hits the end of its line (the
/// next line's column 0), so that case names the line before.
fn json_error(e: &serde_json::Error) -> String {
    let full = e.to_string();
    let raw = full
        .rsplit_once(" at line ")
        .map_or(full.as_str(), |(m, _)| m);
    if e.is_eof() {
        return "not valid JSON: the file ends too soon (a } or ] is missing)".into();
    }
    let plain = if raw.starts_with("control character") {
        "a quoted text is never closed (missing \")"
    } else if raw.starts_with("expected `,` or `}`") {
        "a comma or a } is missing"
    } else if raw.starts_with("expected `,` or `]`") {
        "a comma or a ] is missing"
    } else if raw.starts_with("key must be a string") {
        "a name is not in quotes"
    } else if raw.starts_with("expected `:`") {
        "a : is missing after a name"
    } else if raw.starts_with("trailing characters") {
        "there is text after the closing }"
    } else {
        raw
    };
    let line = if e.column() == 0 && e.line() > 1 {
        e.line() - 1
    } else {
        e.line()
    };
    format!("not valid JSON at line {line}: {plain}")
}

/// One bound key: the template's reference lists the defaults, and the
/// replace notices compare user entries and the leader against them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultKey {
    /// A keystroke or a space-separated sequence (`ctrl-space f`).
    pub keys: String,
    /// The action's registered name (`gentle::FocusFiles`).
    pub action: String,
    /// The key context predicate it is bound in, if any.
    pub context: Option<String>,
}

/// Namespaces of the app's own actions, in the reference's order. Actions of
/// other namespaces (text inputs, GPUI internals) are not listed.
pub const APP_NAMESPACES: [&str; 6] = [
    "gentle",
    "session",
    "canvas",
    "file_view",
    "file_tree",
    "changes",
];

/// The app's own actions among `actions` (namespaces in [`APP_NAMESPACES`]),
/// each once, in the reference's order: by namespace, then by name.
pub fn app_actions(actions: &[String]) -> Vec<String> {
    let mut listed: Vec<(usize, &str)> = actions
        .iter()
        .filter_map(|action| {
            let (namespace, _) = action.split_once("::")?;
            let rank = APP_NAMESPACES.iter().position(|n| *n == namespace)?;
            Some((rank, action.as_str()))
        })
        .collect();
    listed.sort();
    listed.dedup();
    listed.into_iter().map(|(_, a)| a.to_string()).collect()
}

/// The file "Open keymap file" creates: how the format works, every app
/// action among `actions` with its `defaults` (all as comments), then the
/// current leader and an empty `bindings` array.
pub fn template(leader: Option<&str>, actions: &[String], defaults: &[DefaultKey]) -> String {
    let shown = leader.unwrap_or(LEADER_WORD);
    let mut text = format!(
        "// Gentle Shell GPUI keymap. Comments and trailing commas are allowed.\n\
         // After editing, run \"Reload keymap\" (palette or Configuration > Keyboard).\n\
         //\n\
         // \"leader\": the prefix of the leader keys (default \"{DEFAULT_LEADER}\"), one key with a\n\
         //   modifier such as \"ctrl-a\", or null for no leader at all. Every \"{shown} …\"\n\
         //   key below follows it. It wins over a key with the same keys in the focused\n\
         //   view (text fields use ctrl-a to go to line start); press the leader twice to\n\
         //   run that key, or in a terminal to send the leader itself.\n\
         // \"bindings\": entries applied on top of the defaults, for example\n\
         //   {{ \"keys\": \"cmd-shift-p\", \"action\": \"gentle::OpenPalette\" }},\n\
         //   {{ \"keys\": \"leader o\", \"action\": \"gentle::FocusFiles\", \"context\": \"GentleWorkspace\" }},\n\
         //   {{ \"keys\": \"cmd-l\", \"action\": null }}  (null unbinds those keys)\n\
         //   An entry replaces whatever its keys ran; the Keymap pop-up lists what changed.\n\
         // \"keys\": modifiers (cmd, ctrl, alt, shift, fn) then the key, joined by \"-\";\n\
         //   a space separates the keys of a sequence (\"leader o\"). The word leader stands\n\
         //   for the leader key, so the entry follows it when you change it.\n\
         // \"context\" (optional; everywhere when omitted): GentleWorkspace (with pane_mode\n\
         //   while pane mode is on), GentleSession (an agent pane), Terminal, FileTree,\n\
         //   GentleChanges, GentleTabList (with Input while typing, vim with Vim keys on),\n\
         //   GentleFileView, GentleCanvas. Combine them with &&, || and !.\n\
         //\n\
         // Every action you can bind, with its default keys [and context]:\n\
         //\n"
    );
    let listed = app_actions(actions);
    let width = listed.iter().map(String::len).max().unwrap_or(0);
    for action in &listed {
        let mut keys: Vec<String> = Vec::new();
        for d in defaults.iter().filter(|d| d.action == *action) {
            let shown = match &d.context {
                Some(c) => format!("{} [{c}]", d.keys),
                None => d.keys.clone(),
            };
            if !keys.contains(&shown) {
                keys.push(shown);
            }
        }
        let keys = if keys.is_empty() {
            "(no default keys)".to_string()
        } else {
            keys.join(" · ")
        };
        text.push_str(&format!("//   {action:<width$}  {keys}\n"));
    }
    text.push_str(&format!(
        "\n{{\n  \"leader\": {},\n  \"bindings\": []\n}}\n",
        leader.map_or("null".to_string(), |l| format!("{l:?}"))
    ));
    text
}

/// One keystroke with its modifiers in a fixed order and their usual
/// aliases folded (`shift-ctrl-a` and `ctrl-shift-a` are the same chord).
pub fn canonical_keystroke(stroke: &str) -> String {
    let mut mods = [false; 5];
    let mut rest = stroke;
    while let Some((head, tail)) = rest.split_once('-') {
        let slot = match head {
            "ctrl" | "control" => 0,
            "cmd" | "super" | "win" => 1,
            "alt" | "option" => 2,
            "shift" => 3,
            "fn" => 4,
            _ => break,
        };
        mods[slot] = true;
        rest = tail;
    }
    let mut out = String::new();
    for (on, name) in mods.iter().zip(["ctrl", "super", "alt", "shift", "fn"]) {
        if *on {
            out.push_str(name);
            out.push('-');
        }
    }
    out.push_str(rest);
    out
}

/// Whether two keystroke sequences press the same keys, whatever order the
/// modifiers are written in.
pub fn same_keys(a: &str, b: &str) -> bool {
    let mut a = a.split_whitespace();
    let mut b = b.split_whitespace();
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) if canonical_keystroke(x) == canonical_keystroke(y) => {}
            _ => return false,
        }
    }
}

/// The warning for an entry that names a context but whose keys the app binds
/// without one by default: GPUI ranks a context-less binding deepest, so the
/// entry would never win. `globals` are the default bindings that have no
/// context, one binding string each. `None` when the entry is fine.
pub fn contextual_override_warning(entry: &Binding, globals: &[String]) -> Option<Issue> {
    entry.context.as_ref()?;
    globals
        .iter()
        .any(|g| same_keys(g, &entry.keys))
        .then(|| Issue {
            index: Some(entry.index),
            message: format!(
                "\"{}\" is bound globally by default; omit \"context\" to change it",
                entry.keys
            ),
        })
}

/// The notice for an entry that takes keys already bound to another action
/// where the entry applies (everywhere without a context, else in that same
/// context): what the keys run now and what they ran. `None` for an unbind,
/// the same action, or keys nothing else binds there.
pub fn replaced_warning(entry: &Binding, bound: &[DefaultKey]) -> Option<Issue> {
    let action = entry.action.as_deref()?;
    let replaced = describe_bound(
        bound
            .iter()
            .filter(|b| b.action != action && takes(entry, b)),
    );
    (!replaced.is_empty()).then(|| Issue {
        index: Some(entry.index),
        message: format!("\"{}\" now runs {action} instead of {replaced}", entry.keys),
    })
}

/// Applies one user binding to `bound`: an unbind (`"action": null`) drops
/// every default it takes over, and a binding that runs an action is added
/// after them (it never hides another action's entry on the same keys: the
/// rows keep both, and the later one runs).
pub fn apply_binding(bound: &mut Vec<DefaultKey>, entry: &Binding) {
    bound.retain(|b| !replaces(entry, b));
    if let Some(action) = &entry.action {
        bound.push(DefaultKey {
            keys: entry.keys.clone(),
            action: action.clone(),
            context: entry.context.clone(),
        });
    }
}

/// The notice for a leader that is also a key of its own somewhere (text
/// fields bind `ctrl-a`): the leader wins, and pressing it twice runs the
/// replaced action. `None` when nothing else binds it.
pub fn leader_warning(leader: &str, bound: &[DefaultKey]) -> Option<Issue> {
    let replaced = describe_bound(bound.iter().filter(|b| same_keys(&b.keys, leader)));
    (!replaced.is_empty()).then(|| {
        file_issue(format!(
            "leader \"{leader}\" now starts the leader keys instead of {replaced}; \
             press {leader} twice to run it"
        ))
    })
}

/// An action's name in words: `gentle::FocusFiles` is "Focus files",
/// `gentle::ActivateTab1` "Activate tab 1"; an all-capitals word (`URL`)
/// keeps its capitals.
pub fn action_label(action: &str) -> String {
    let name = action.rsplit_once("::").map_or(action, |(_, n)| n);
    let chars: Vec<char> = name.chars().collect();
    let mut words: Vec<String> = Vec::new();
    for (i, &c) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).map(|p| chars[p]);
        let next = chars.get(i + 1).copied();
        let starts = match prev {
            None => true,
            Some(p) => {
                (c.is_uppercase() && (p.is_lowercase() || p.is_ascii_digit()))
                    || (c.is_uppercase()
                        && p.is_uppercase()
                        && next.is_some_and(char::is_lowercase))
                    || (c.is_ascii_digit() != p.is_ascii_digit())
            }
        };
        match words.last_mut() {
            Some(word) if !starts => word.push(c),
            _ => words.push(c.to_string()),
        }
    }
    let acronym = |w: &str| w.chars().count() > 1 && w.chars().all(|c| !c.is_lowercase());
    words
        .iter()
        .enumerate()
        .map(|(i, w)| {
            if acronym(w) {
                w.clone()
            } else if i == 0 {
                let mut c = w.chars();
                c.next()
                    .map(|f| {
                        f.to_uppercase()
                            .chain(c.flat_map(char::to_lowercase))
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                w.to_lowercase()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The interface-text key of an action's name on the Keyboard page
/// (`keymap.action.gentle::ActivateTab1`). The id stays the technical name;
/// only the title is translated, and an action without a text keeps
/// [`action_label`].
pub fn action_text_key(action: &str) -> String {
    format!("keymap.action.{action}")
}

/// The interface-text key of a shortcut reference row's title
/// (`shortcut.go_to_tab_1` for "Go to tab 1"): the English title in lowercase
/// words joined by `_`.
pub fn shortcut_text_key(title: &str) -> String {
    let words: Vec<String> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    format!("shortcut.{}", words.join("_"))
}

/// Where a key shown on the Keyboard page comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The app binds it.
    Default,
    /// An entry in the user's `keymap.json` binds it.
    User,
}

/// One key an action runs on now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownKey {
    pub keys: String,
    pub context: Option<String>,
    pub source: Source,
}

/// One action on the Keyboard page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRow {
    /// Registered name, `gentle::FocusFiles`.
    pub action: String,
    /// [`action_label`] of it.
    pub label: String,
    /// The context its default keys share, which a change is written in;
    /// `None` when global (or the defaults differ, or there are none).
    pub context: Option<String>,
    /// What runs it now: its defaults the user's entries left alone, then
    /// the user's entries for it.
    pub keys: Vec<ShownKey>,
    /// The user's file has entries for it (its own, or nulls on its
    /// default keys): Reset has something to remove.
    pub customized: bool,
}

impl ActionRow {
    /// Whether every word of `query` is in the label, the action's name, a
    /// key or a context, ignoring case.
    pub fn matches(&self, query: &str) -> bool {
        let mut haystack = format!("{} {}", self.label, self.action);
        for key in &self.keys {
            haystack.push(' ');
            haystack.push_str(&key.keys);
            if let Some(c) = &key.context {
                haystack.push(' ');
                haystack.push_str(c);
            }
        }
        if let Some(c) = &self.context {
            haystack.push(' ');
            haystack.push_str(c);
        }
        let haystack = haystack.to_lowercase();
        query
            .split_whitespace()
            .all(|word| haystack.contains(&word.to_lowercase()))
    }
}

/// Whether a user entry takes the keys of a bound one: the same keys, and
/// everywhere or that same context (the rule [`replaced_warning`] reports).
/// A null written everywhere unbinds the window-wide defaults and the other
/// contextual ones, but never a conversation chord ([`CONVERSATION_CHORDS`]).
fn takes(entry: &Binding, bound: &DefaultKey) -> bool {
    same_keys(&bound.keys, &entry.keys)
        && (entry.context.is_none() || bound.context == entry.context)
        && !(entry.action.is_none()
            && entry.context.is_none()
            && CONVERSATION_CHORDS.contains(&bound.action.as_str()))
}

/// Whether a user entry replaces `bound` in the list of what runs now: it
/// unbinds it, or it runs the same action on the keys it took (the user's
/// word for that action). An entry that runs another action there hides
/// nothing: both stay listed, the chip is edged as shared, and the later
/// binding runs.
fn replaces(entry: &Binding, bound: &DefaultKey) -> bool {
    takes(entry, bound)
        && (entry.action.is_none() || entry.action.as_deref() == Some(bound.action.as_str()))
}

/// The keys bound now: `defaults` no null unbound, then the entries that run
/// an action. An entry that runs an action on the keys of a default keeps
/// that default listed (both rows show the chord; the entry runs).
fn effective(defaults: &[DefaultKey], user: &[Binding]) -> Vec<(DefaultKey, Source)> {
    let mut keys: Vec<(DefaultKey, Source)> = defaults
        .iter()
        .filter(|d| !user.iter().any(|u| replaces(u, d)))
        .map(|d| (d.clone(), Source::Default))
        .collect();
    keys.extend(user.iter().filter_map(|u| {
        Some((
            DefaultKey {
                keys: u.keys.clone(),
                action: u.action.clone()?,
                context: u.context.clone(),
            },
            Source::User,
        ))
    }));
    keys
}

/// The context a change to `action` is written in: the one its default keys
/// all share, else none.
fn change_context(action: &str, defaults: &[DefaultKey]) -> Option<String> {
    let mut own = defaults.iter().filter(|d| d.action == action);
    let first = own.next()?.context.clone();
    own.all(|d| d.context == first).then_some(first).flatten()
}

/// The user's entries Reset removes for `action`: its own, and the nulls on
/// its default keys (a null written everywhere or in the default's own
/// context, even on a conversation chord, which it never unbinds: it is
/// still the user's word against that default, and Reset takes it back).
fn own_entries<'a>(
    action: &'a str,
    defaults: &'a [DefaultKey],
    user: &'a [Binding],
) -> impl Iterator<Item = &'a Binding> + 'a {
    user.iter().filter(move |u| match &u.action {
        Some(a) => a == action,
        None => defaults.iter().any(|d| {
            d.action == action
                && same_keys(&u.keys, &d.keys)
                && (u.context.is_none() || u.context == d.context)
        }),
    })
}

/// Whether Reset has something to remove for `action`: an entry of its own,
/// or another action's entry on one of its default keys (the way back when
/// the user gave those keys to something else).
pub fn reset_removes(action: &str, defaults: &[DefaultKey], user: &[Binding]) -> bool {
    own_entries(action, defaults, user).next().is_some()
        || user.iter().any(|u| foreign_on_default(action, defaults, u))
}

/// Whether `entry` runs another action on the keys of one of `action`'s
/// defaults, where that default applies.
fn foreign_on_default(action: &str, defaults: &[DefaultKey], entry: &Binding) -> bool {
    entry.action.as_deref().is_some_and(|a| a != action)
        && defaults
            .iter()
            .any(|d| d.action == action && takes(entry, d))
}

/// The Keyboard page's rows: every app action among `actions`, with what
/// runs it now given the `defaults` the app binds and the `user` entries.
pub fn rows(actions: &[String], defaults: &[DefaultKey], user: &[Binding]) -> Vec<ActionRow> {
    let bound = effective(defaults, user);
    app_actions(actions)
        .into_iter()
        .map(|action| {
            let mut keys: Vec<ShownKey> = Vec::new();
            for (key, source) in bound.iter().filter(|(k, _)| k.action == action) {
                let shown = ShownKey {
                    keys: key.keys.clone(),
                    context: key.context.clone(),
                    source: *source,
                };
                if !keys.contains(&shown) {
                    keys.push(shown);
                }
            }
            let customized = own_entries(&action, defaults, user).next().is_some();
            ActionRow {
                label: action_label(&action),
                context: change_context(&action, defaults),
                customized,
                keys,
                action,
            }
        })
        .collect()
}

/// The entry that would give `keys` to `action` in `context`, as a change
/// from the Keyboard page writes it.
fn probe(keys: &str, context: Option<&str>, action: &str) -> Binding {
    Binding {
        index: 0,
        keys: keys.to_string(),
        action: Some(action.to_string()),
        context: context.map(String::from),
    }
}

/// What else runs `keys` where giving them to `action` in `context` applies
/// (everywhere without a context, else in that same context: the rule
/// [`replaced_warning`] reports): the bindings now in effect, each with its
/// context and where it comes from, never the same action's own. Empty when
/// the keys are free there.
pub fn holders(
    keys: &str,
    context: Option<&str>,
    action: &str,
    defaults: &[DefaultKey],
    user: &[Binding],
) -> Vec<(DefaultKey, Source)> {
    let entry = probe(keys, context, action);
    effective(defaults, user)
        .into_iter()
        .filter(|(k, _)| k.action != action && takes(&entry, k))
        .collect()
}

/// Whether an action is the text field's own (gpui-kit's `input::…`): its
/// bindings run only inside a field, so the Keyboard page never counts them
/// as holding a key ([`page_holders`], [`displaced_defaults`]).
fn text_field(action: &str) -> bool {
    action.starts_with("input::")
}

/// The in-use check of the Keyboard page: [`holders`] without the text
/// field's own bindings, which run only inside a field. `context` is the
/// change's, as for [`holders`]; a row, which shows bindings already in
/// effect, passes `None` to see the holders in every context.
pub fn page_holders(
    keys: &str,
    context: Option<&str>,
    action: &str,
    defaults: &[DefaultKey],
    user: &[Binding],
) -> Vec<(DefaultKey, Source)> {
    let entry = probe(keys, context, action);
    effective(defaults, user)
        .into_iter()
        .filter(|(k, _)| k.action != action && !text_field(&k.action) && takes(&entry, k))
        .collect()
}

/// The defaults an entry giving `keys` to `action` in `context` takes from
/// other actions ([`takes`]), whatever their context and never the text
/// field's: a user's key that took them over is in use all the same.
pub fn displaced_defaults(
    keys: &str,
    context: Option<&str>,
    action: &str,
    defaults: &[DefaultKey],
) -> Vec<DefaultKey> {
    let entry = probe(keys, context, action);
    defaults
        .iter()
        .filter(|d| d.action != action && !text_field(&d.action) && takes(&entry, d))
        .cloned()
        .collect()
}
/// What giving `keys` to `action` (in `context`) would take over, as the
/// reload reports it (`"cmd-k" now runs … instead of …`); `None` when
/// nothing else runs on those keys there now.
pub fn conflict(
    action: &str,
    keys: &str,
    context: Option<&str>,
    defaults: &[DefaultKey],
    user: &[Binding],
) -> Option<String> {
    let entry = probe(keys, context, action);
    let held: Vec<DefaultKey> = holders(keys, context, action, defaults, user)
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    replaced_warning(&entry, &held).map(|issue| issue.message)
}

/// The keys captured so far after one more keystroke: a new chord replaces
/// them, except after the leader alone, which waits for its key.
pub fn capture_next(captured: Option<&str>, stroke: &str, leader: Option<&str>) -> String {
    match (captured, leader) {
        (Some(so_far), Some(leader))
            if so_far.split_whitespace().count() == 1 && same_keys(so_far, leader) =>
        {
            format!("{so_far} {stroke}")
        }
        _ => stroke.to_string(),
    }
}

/// A change the Keyboard page makes to one action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// Run it on these keys instead of its current ones.
    Change(String),
    /// Run it on exactly these keys: the defaults still listed stay, the
    /// others are unbound, the new ones are added. No keys at all is the
    /// same as [`Edit::Unbind`].
    Set(Vec<String>),
    /// Back to its default keys: remove the user's entries for it.
    Reset,
    /// No keys at all: `"action": null` on each of its default keys.
    Unbind,
}

/// The keymap file's text with `edit` applied to `action`, given the
/// `defaults` the app binds. Only the `bindings` array changes: the other
/// entries, the leader and comments outside it keep every byte. A file that
/// is not a keymap (bad JSON, not an object, `bindings` not an array) is
/// refused with the reason in plain words, never rewritten.
pub fn edit(
    text: &str,
    action: &str,
    edit: &Edit,
    defaults: &[DefaultKey],
) -> Result<String, String> {
    let refuse = |reason: String| format!("keymap.json: {reason}; nothing was changed");
    let blank = text.trim().is_empty();
    if !blank {
        let root = read_root(text).map_err(|e| refuse(e.message()))?;
        if !matches!(
            root.get("bindings"),
            None | Some(Value::Null | Value::Array(_))
        ) {
            return Err(refuse("bindings: expected an array".into()));
        }
    }
    let parsed = parse(text);
    let mut remove: Vec<usize> = own_entries(action, defaults, &parsed.bindings)
        .map(|b| b.index)
        .collect();
    let context = change_context(action, defaults);
    let mut add: Vec<String> = Vec::new();
    let unbind = |keys: &str, context: &Option<String>, add: &mut Vec<String>| {
        let line = entry_json(keys, None, context.as_deref(), parsed.leader.as_deref());
        if !add.contains(&line) {
            add.push(line);
        }
    };
    // Change and Set: a default of the action stays when its keys are in the
    // list, whichever of its contexts binds it (ctrl-n opens a tab in an agent
    // pane), the others are unbound, and each listed chord that is not such a
    // default is written, once.
    // The other users' entries: what also runs a default of the action.
    let others: Vec<Binding> = parsed
        .bindings
        .iter()
        .filter(|b| !remove.contains(&b.index))
        .cloned()
        .collect();
    // Reset is also the way back from another action's entry on one of the
    // action's default keys: that entry goes, so the default runs there again.
    // (An entry of the action's own never counts as foreign, so nothing is
    // removed twice.)
    if matches!(edit, Edit::Reset) {
        remove.extend(
            parsed
                .bindings
                .iter()
                .filter(|b| foreign_on_default(action, defaults, b))
                .map(|b| b.index),
        );
        remove.sort_unstable();
    }
    let set = |list: &[String], add: &mut Vec<String>| {
        let kept = |d: &DefaultKey| list.iter().any(|keys| same_keys(&d.keys, keys));
        for d in defaults.iter().filter(|d| d.action == action && !kept(d)) {
            unbind(&d.keys, &d.context, add);
        }
        let mut seen: Vec<&str> = Vec::new();
        for keys in list {
            let own = |d: &DefaultKey| d.action == action && same_keys(&d.keys, keys);
            let shared = others
                .iter()
                .any(|u| defaults.iter().any(|d| own(d) && takes(u, d)));
            // A default of the action stays as the default, unless another of
            // the user's entries also runs its keys there: then it is written
            // too, after that entry, so it is the one that runs.
            if (defaults.iter().any(own) && !shared) || seen.iter().any(|s| same_keys(s, keys)) {
                continue;
            }
            seen.push(keys);
            add.push(entry_json(
                keys,
                Some(action),
                context.as_deref(),
                parsed.leader.as_deref(),
            ));
        }
    };
    match edit {
        Edit::Reset => {}
        Edit::Unbind => {
            for d in defaults.iter().filter(|d| d.action == action) {
                unbind(&d.keys, &d.context, &mut add);
            }
        }
        Edit::Change(keys) => set(std::slice::from_ref(keys), &mut add),
        Edit::Set(list) => set(list, &mut add),
    }
    if blank {
        return Ok(if add.is_empty() {
            text.to_string()
        } else {
            format!("{{\n  \"bindings\": {}\n}}\n", array_text(&add, "  "))
        });
    }
    Ok(splice_bindings(text, &remove, &add))
}

/// The file's text with `leader` set to `new_leader`, which must be one
/// keystroke with a modifier. Each entry whose keys start with the leader the
/// file had (its own, else the default), spelled as that key, is rewritten
/// with the new one so it keeps following the leader; one written with the
/// word `leader` already does. Everything else keeps every byte. A file that
/// is not a keymap is refused like [`edit`].
pub fn edit_leader(text: &str, new_leader: &str) -> Result<String, String> {
    let refuse = |reason: String| format!("keymap.json: {reason}; nothing was changed");
    let new_leader = leader_ok(&Value::String(new_leader.to_string())).map_err(refuse)?;
    let quote = Value::String(new_leader.clone()).to_string();
    if text.trim().is_empty() {
        return Ok(format!("{{\n  \"leader\": {quote}\n}}\n"));
    }
    let root = read_root(text).map_err(|e| refuse(e.message()))?;
    if !matches!(
        root.get("bindings"),
        None | Some(Value::Null | Value::Array(_))
    ) {
        return Err(refuse("bindings: expected an array".into()));
    }
    let old = match root.get("leader") {
        Some(Value::String(leader)) => Some(leader.clone()),
        Some(Value::Null) => None,
        None => Some(DEFAULT_LEADER.into()),
        _ => None,
    };
    let scan = Scan {
        bytes: text.as_bytes(),
    };
    let b = scan.bytes;
    let open = scan.skip(0);
    let mut i = scan.skip(open + 1);
    let mut leader_at: Option<(usize, usize)> = None;
    let mut first_member: Option<usize> = None;
    let mut bindings: Option<(usize, usize)> = None;
    while i < b.len() && b[i] == b'"' {
        let key_end = scan.string_end(i);
        let name: Option<String> = serde_json::from_slice(&b[i..key_end]).ok();
        let value = scan.skip(scan.skip(key_end) + 1);
        let value_end = scan.value_end(value);
        match name.as_deref() {
            Some("leader") => leader_at = Some((value, value_end)),
            Some("bindings") if b[value] == b'[' => bindings = Some((value, value_end)),
            _ => {}
        }
        first_member.get_or_insert(i);
        let next = scan.skip(value_end);
        i = if b.get(next) == Some(&b',') {
            scan.skip(next + 1)
        } else {
            next
        };
    }
    let mut ops: Vec<Op> = Vec::new();
    match leader_at {
        Some((value, value_end)) => {
            ops.push(Op::Delete(value, value_end));
            ops.push(Op::Insert(value, quote));
        }
        None => match first_member {
            Some(key) => ops.push(Op::Insert(
                open + 1,
                if scan.starts_line(key) {
                    format!("\n{}\"leader\": {quote},", scan.indent(key))
                } else {
                    format!(" \"leader\": {quote},")
                },
            )),
            None => ops.push(Op::Insert(open + 1, format!("\n  \"leader\": {quote}\n"))),
        },
    }
    if let Some(old) = old
        && let Some((value, value_end)) = bindings
    {
        let mut i = scan.skip(value + 1);
        while i < value_end - 1 {
            let end = scan.value_end(i);
            if let Some((at, at_end)) = member_span(&scan, i, end, "keys") {
                let keys: String = serde_json::from_slice(&b[at..at_end]).unwrap_or_default();
                let mut strokes = keys.split_whitespace();
                if strokes.next().is_some_and(|first| same_keys(first, &old))
                    && let Some(second) = strokes.next()
                {
                    let rest = std::iter::once(second)
                        .chain(strokes)
                        .collect::<Vec<_>>()
                        .join(" ");
                    let keys = format!("{new_leader} {rest}");
                    ops.push(Op::Delete(at, at_end));
                    ops.push(Op::Insert(at, Value::String(keys).to_string()));
                }
            }
            let after = scan.skip(end);
            i = if b.get(after) == Some(&b',') {
                scan.skip(after + 1)
            } else {
                after
            };
        }
    }
    Ok(apply(text, ops))
}

/// In the object spanning `start..end`, the value of the member `name`: where
/// it starts and ends.
fn member_span(scan: &Scan<'_>, start: usize, end: usize, name: &str) -> Option<(usize, usize)> {
    let b = scan.bytes;
    let mut i = scan.skip(scan.skip(start) + 1);
    while i < end && b[i] == b'"' {
        let key_end = scan.string_end(i);
        let key: Option<String> = serde_json::from_slice(&b[i..key_end]).ok();
        let value = scan.skip(scan.skip(key_end) + 1);
        let value_end = scan.value_end(value);
        if key.as_deref() == Some(name) && b.get(value) == Some(&b'"') {
            return Some((value, value_end));
        }
        let next = scan.skip(value_end);
        i = if b.get(next) == Some(&b',') {
            scan.skip(next + 1)
        } else {
            next
        };
    }
    None
}

/// One `bindings` entry as the file writes it; keys that start with the
/// file's leader are written with the word `leader`, so they follow it.
fn entry_json(
    keys: &str,
    action: Option<&str>,
    context: Option<&str>,
    leader: Option<&str>,
) -> String {
    let strokes: Vec<&str> = keys.split_whitespace().collect();
    let keys = match (leader, strokes.as_slice()) {
        (Some(leader), [first, rest @ ..]) if !rest.is_empty() && same_keys(first, leader) => {
            format!("{LEADER_WORD} {}", rest.join(" "))
        }
        _ => strokes.join(" "),
    };
    let quote = |s: &str| Value::String(s.to_string()).to_string();
    let mut line = format!(
        "{{ \"keys\": {}, \"action\": {}",
        quote(&keys),
        action.map_or("null".to_string(), quote)
    );
    if let Some(c) = context {
        line.push_str(&format!(", \"context\": {}", quote(c)));
    }
    line.push_str(" }");
    line
}

/// `[` entries one per line `]`, the bracket at `indent`.
fn array_text(entries: &[String], indent: &str) -> String {
    if entries.is_empty() {
        return "[]".into();
    }
    let inner = format!("{indent}  ");
    format!(
        "[\n{inner}{}\n{indent}]",
        entries.join(&format!(",\n{inner}"))
    )
}

/// The JSONC text as values with their byte spans: just enough of a scanner
/// to find the root's members and the `bindings` entries in a text that
/// [`read_root`] accepted.
struct Scan<'a> {
    bytes: &'a [u8],
}

impl Scan<'_> {
    /// The next byte that is not whitespace or inside a comment.
    fn skip(&self, mut i: usize) -> usize {
        let b = self.bytes;
        while i < b.len() {
            match b[i] {
                c if c.is_ascii_whitespace() => i += 1,
                b'/' if b.get(i + 1) == Some(&b'/') => {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                }
                b'/' if b.get(i + 1) == Some(&b'*') => {
                    i += 2;
                    while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                        i += 1;
                    }
                    i += 2;
                }
                _ => break,
            }
        }
        i.min(b.len())
    }

    /// The end of the value that starts at `i`.
    fn value_end(&self, i: usize) -> usize {
        let b = self.bytes;
        match b.get(i) {
            Some(b'"') => self.string_end(i),
            Some(b'{' | b'[') => {
                let mut depth = 0usize;
                let mut j = i;
                while j < b.len() {
                    match b[j] {
                        b'"' => {
                            j = self.string_end(j);
                            continue;
                        }
                        b'/' if matches!(b.get(j + 1), Some(b'/' | b'*')) => {
                            j = self.skip(j);
                            continue;
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth -= 1;
                            if depth == 0 {
                                return j + 1;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                b.len()
            }
            _ => {
                let mut j = i;
                while j < b.len()
                    && !matches!(b[j], b',' | b']' | b'}' | b'/')
                    && !b[j].is_ascii_whitespace()
                {
                    j += 1;
                }
                j
            }
        }
    }

    fn string_end(&self, i: usize) -> usize {
        let b = self.bytes;
        let mut j = i + 1;
        while j < b.len() {
            match b[j] {
                b'\\' => j += 2,
                b'"' => return j + 1,
                _ => j += 1,
            }
        }
        b.len()
    }

    fn line_start(&self, i: usize) -> usize {
        self.bytes[..i]
            .iter()
            .rposition(|&c| c == b'\n')
            .map_or(0, |p| p + 1)
    }

    /// The whitespace that starts the line `i` is on.
    fn indent(&self, i: usize) -> String {
        let start = self.line_start(i);
        self.bytes[start..]
            .iter()
            .take_while(|c| **c == b' ' || **c == b'\t')
            .map(|&c| c as char)
            .collect()
    }

    /// Whether only spaces come before `i` on its line.
    fn starts_line(&self, i: usize) -> bool {
        self.bytes[self.line_start(i)..i]
            .iter()
            .all(|c| *c == b' ' || *c == b'\t')
    }
}

/// One entry of the array: its value, and the comma after it.
struct Element {
    start: usize,
    end: usize,
    comma: Option<usize>,
}

enum Op {
    Insert(usize, String),
    Delete(usize, usize),
}

impl Op {
    fn at(&self) -> usize {
        match self {
            Op::Insert(at, _) | Op::Delete(at, _) => *at,
        }
    }
}

fn apply(text: &str, mut ops: Vec<Op>) -> String {
    ops.sort_by_key(Op::at);
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for op in ops {
        match op {
            Op::Insert(at, s) => {
                out.push_str(&text[cursor..at.max(cursor)]);
                out.push_str(&s);
                cursor = cursor.max(at);
            }
            Op::Delete(start, end) => {
                out.push_str(&text[cursor..start.max(cursor)]);
                cursor = cursor.max(end);
            }
        }
    }
    out.push_str(&text[cursor..]);
    out
}

/// `text` with the `bindings` entries at `remove` taken out and `add`
/// appended, the rest untouched.
fn splice_bindings(text: &str, remove: &[usize], add: &[String]) -> String {
    if remove.is_empty() && add.is_empty() {
        return text.to_string();
    }
    let scan = Scan {
        bytes: text.as_bytes(),
    };
    let b = scan.bytes;
    // The root's members: the `bindings` value and the last member's end.
    let open = scan.skip(0);
    let mut i = scan.skip(open + 1);
    let mut bindings: Option<(usize, usize, usize)> = None;
    let mut last_member: Option<(usize, usize)> = None;
    while i < b.len() && b[i] == b'"' {
        let key_end = scan.string_end(i);
        let name: Option<String> = serde_json::from_slice(&b[i..key_end]).ok();
        let colon = scan.skip(key_end);
        let value = scan.skip(colon + 1);
        let value_end = scan.value_end(value);
        if name.as_deref() == Some("bindings") {
            bindings = Some((i, value, value_end));
        }
        last_member = Some((i, value_end));
        let next = scan.skip(value_end);
        i = if b.get(next) == Some(&b',') {
            scan.skip(next + 1)
        } else {
            next
        };
    }
    let Some((key, value, value_end)) = bindings else {
        if add.is_empty() {
            return text.to_string();
        }
        return match last_member {
            Some((key, end)) => {
                let indent = scan.indent(key);
                apply(
                    text,
                    vec![Op::Insert(
                        end,
                        format!(",\n{indent}\"bindings\": {}", array_text(add, &indent)),
                    )],
                )
            }
            None => apply(
                text,
                vec![Op::Insert(
                    open + 1,
                    format!("\n  \"bindings\": {}\n", array_text(add, "  ")),
                )],
            ),
        };
    };
    let key_indent = scan.indent(key);
    if b[value] != b'[' {
        // `null`: there is nothing to keep.
        return apply(
            text,
            vec![
                Op::Delete(value, value_end),
                Op::Insert(value_end, array_text(add, &key_indent)),
            ],
        );
    }
    let close = value_end - 1;
    let mut elements: Vec<Element> = Vec::new();
    let mut i = scan.skip(value + 1);
    while i < close {
        let end = scan.value_end(i);
        let after = scan.skip(end);
        let comma = (b.get(after) == Some(&b',')).then_some(after);
        elements.push(Element {
            start: i,
            end,
            comma,
        });
        i = comma.map_or(after, |c| scan.skip(c + 1));
    }
    let removed = |k: usize| remove.contains(&k);
    let kept: Vec<usize> = (0..elements.len()).filter(|k| !removed(*k)).collect();
    let mut ops: Vec<Op> = Vec::new();
    for el in elements
        .iter()
        .enumerate()
        .filter(|(k, _)| removed(*k))
        .map(|(_, el)| el)
    {
        let tail = el.comma.map_or(el.end, |c| c + 1);
        if scan.starts_line(el.start) {
            // The whole line, with the line comments right above it and a
            // line comment after it.
            let mut start = scan.line_start(el.start);
            while start > 0 {
                let above = scan.line_start(start - 1);
                let line = text[above..start].trim();
                if line.starts_with("//") && above > value {
                    start = above;
                } else {
                    break;
                }
            }
            let rest_end = b[tail..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(b.len(), |p| tail + p + 1);
            let rest = text[tail..rest_end].trim();
            let end = if rest.is_empty() || rest.starts_with("//") {
                rest_end
            } else {
                tail
            };
            ops.push(Op::Delete(start, end));
        } else if el.comma.is_some() {
            let mut end = tail;
            while matches!(b.get(end), Some(b' ' | b'\t')) {
                end += 1;
            }
            ops.push(Op::Delete(el.start, end));
        } else {
            let mut start = el.start;
            while start > 0 && matches!(b[start - 1], b' ' | b'\t') {
                start -= 1;
            }
            ops.push(Op::Delete(start, tail));
        }
    }
    let trailing_comma = elements.last().is_some_and(|el| el.comma.is_some());
    if kept.is_empty() {
        // Nothing of the old array stays: when only blanks would be left,
        // write it afresh.
        let left = apply(&text[value + 1..close], {
            ops.iter()
                .map(|op| match op {
                    Op::Delete(s, e) => Op::Delete(s - value - 1, e - value - 1),
                    Op::Insert(at, s) => Op::Insert(at - value - 1, s.clone()),
                })
                .collect()
        });
        if left.trim().is_empty() {
            return apply(
                text,
                vec![
                    Op::Delete(value, value_end),
                    Op::Insert(value_end, array_text(add, &key_indent)),
                ],
            );
        }
    }
    let last_kept = kept.last().map(|&k| &elements[k]);
    let last_is_kept = !elements.is_empty() && !removed(elements.len() - 1);
    if add.is_empty() {
        // The array ended without a comma: so does what is left.
        if !trailing_comma
            && !last_is_kept
            && let Some(comma) = last_kept.and_then(|el| el.comma)
        {
            ops.push(Op::Delete(comma, comma + 1));
        }
        return apply(text, ops);
    }
    if let Some(el) = last_kept
        && el.comma.is_none()
    {
        ops.push(Op::Insert(el.end, ",".into()));
    }
    let trail = if trailing_comma { "," } else { "" };
    if scan.starts_line(close) {
        let indent = elements
            .iter()
            .find(|el| scan.starts_line(el.start))
            .map_or_else(|| format!("{key_indent}  "), |el| scan.indent(el.start));
        let lines: Vec<String> = add.iter().map(|e| format!("{indent}{e}")).collect();
        ops.push(Op::Insert(
            scan.line_start(close),
            format!("{}{trail}\n", lines.join(",\n")),
        ));
    } else {
        let sep = if last_kept.is_some() { " " } else { "" };
        ops.push(Op::Insert(close, format!("{sep}{}{trail}", add.join(", "))));
    }
    apply(text, ops)
}

/// `action (in Context), …`, each once.
fn describe_bound<'a>(bound: impl Iterator<Item = &'a DefaultKey>) -> String {
    let mut shown: Vec<String> = Vec::new();
    for b in bound {
        let one = match &b.context {
            Some(c) => format!("{} (in {c})", b.action),
            None => b.action.clone(),
        };
        if !shown.contains(&one) {
            shown.push(one);
        }
    }
    shown.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_rebinding_nulls_a_shared_default_keeps_the_chord_and_resets() {
        let defaults = vec![
            DefaultKey {
                keys: "ctrl-t".into(),
                action: "gentle::NewTab".into(),
                context: None,
            },
            DefaultKey {
                keys: "ctrl-t".into(),
                action: "session::ToggleThinking".into(),
                context: Some("GentleSession".into()),
            },
        ];
        let actions = defaults
            .iter()
            .map(|d| d.action.clone())
            .collect::<Vec<_>>();
        let file = edit(
            "",
            "gentle::NewTab",
            &Edit::Change("ctrl-l".into()),
            &defaults,
        )
        .unwrap();
        let parsed = parse(&file);
        let shown = rows(&actions, &defaults, &parsed.bindings);
        let thinking = shown
            .iter()
            .find(|r| r.action == "session::ToggleThinking")
            .unwrap();
        assert!(thinking.keys.iter().any(|k| k.keys == "ctrl-t"));
        assert!(
            shown
                .iter()
                .find(|r| r.action == "gentle::NewTab")
                .unwrap()
                .keys
                .iter()
                .any(|k| k.keys == "ctrl-l"),
            "the new keys run the action"
        );
        assert!(
            parsed
                .bindings
                .iter()
                .any(|b| b.action.is_none() && b.context.is_none()),
            "a default another action shares in a context is nulled everywhere: {file}"
        );
        assert!(parse(&file).errors.is_empty(), "{file}");
        let reset = edit(&file, "gentle::NewTab", &Edit::Reset, &defaults).unwrap();
        let shown = rows(&actions, &defaults, &parse(&reset).bindings);
        assert!(
            shown
                .iter()
                .find(|r| r.action == "gentle::NewTab")
                .unwrap()
                .keys
                .iter()
                .any(|k| k.keys == "ctrl-t")
        );
        assert!(
            shown
                .iter()
                .find(|r| r.action == "session::ToggleThinking")
                .unwrap()
                .keys
                .iter()
                .any(|k| k.keys == "ctrl-t")
        );
        let unbound = edit(&file, "gentle::NewTab", &Edit::Unbind, &defaults).unwrap();
        let parsed = parse(&unbound);
        assert_eq!(
            parsed.bindings,
            vec![b(0, "ctrl-t", None, None)],
            "unbinding too nulls a default another action shares in a context: {unbound}"
        );
        let shown = rows(&actions, &defaults, &parsed.bindings);
        assert!(
            shown
                .iter()
                .find(|r| r.action == "gentle::NewTab")
                .unwrap()
                .keys
                .is_empty(),
            "its window-wide default is gone"
        );
        let deliberate = parse(r#"{"bindings":[{"keys":"ctrl-t","action":null}]}"#);
        let shown = rows(&actions, &defaults, &deliberate.bindings);
        assert!(
            shown
                .iter()
                .find(|r| r.action == "gentle::NewTab")
                .unwrap()
                .keys
                .is_empty(),
            "a null unbinds the window-wide default"
        );
        assert!(
            shown
                .iter()
                .find(|r| r.action == "session::ToggleThinking")
                .unwrap()
                .keys
                .iter()
                .any(|k| k.keys == "ctrl-t"),
            "a null written everywhere leaves the composer's chord its default"
        );
    }

    fn b(index: usize, keys: &str, action: Option<&str>, context: Option<&str>) -> Binding {
        Binding {
            index,
            keys: keys.into(),
            action: action.map(Into::into),
            context: context.map(Into::into),
        }
    }

    #[test]
    fn no_file_content_means_defaults() {
        assert_eq!(parse(""), Keymap::default());
        assert_eq!(Keymap::default().leader.as_deref(), Some("ctrl-space"));
    }

    #[test]
    fn valid_leader_overrides_the_default() {
        let k = parse(r#"{"leader": "ctrl-a"}"#);
        assert_eq!(k.leader.as_deref(), Some("ctrl-a"));
        assert!(k.errors.is_empty());
    }

    #[test]
    fn invalid_leader_falls_back_with_an_error() {
        for bad in [r#""ctrl-a b""#, r#""ctrl-""#, r#""a""#, "3"] {
            let k = parse(&format!(r#"{{"leader": {bad}}}"#));
            assert_eq!(k.leader.as_deref(), Some(DEFAULT_LEADER), "{bad}");
            assert_eq!(k.errors.len(), 1, "{bad}");
            assert_eq!(k.errors[0].index, None);
            assert!(k.errors[0].message.contains("leader"), "{bad}");
        }
    }

    /// `"leader": null` turns the leader off without an error; an entry
    /// that writes `leader` in its keys then has no leader to follow, so it
    /// is reported and skipped, and the other entries still apply.
    #[test]
    fn null_leader_turns_the_leader_off() {
        let k = parse(
            r#"{"leader": null, "bindings": [
                {"keys": "leader q", "action": "gentle::ClosePane"},
                {"keys": "ctrl-a q", "action": "gentle::ClosePane"}
            ]}"#,
        );
        assert_eq!(k.leader, None);
        assert_eq!(
            k.errors.iter().map(Issue::describe).collect::<Vec<_>>(),
            [
                "keymap.json bindings[0]: keys \"leader q\": \"leader\" is null, so there is no leader key"
            ]
        );
        assert_eq!(
            k.bindings,
            vec![b(1, "ctrl-a q", Some("gentle::ClosePane"), None)]
        );
        // The template for a file without a leader keeps it off.
        let parsed = parse(&template(None, &[], &[]));
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        assert_eq!(parsed.leader, None);
    }

    #[test]
    fn valid_binding_keeps_keys_action_and_context() {
        let k = parse(
            r#"{"bindings": [
              {"keys": "cmd-shift-p", "action": "gentle::OpenPalette"},
              {"keys": "ctrl-space o", "action": "gentle::FocusFiles", "context": "GentleWorkspace"}
            ]}"#,
        );
        assert!(k.errors.is_empty());
        assert_eq!(
            k.bindings,
            vec![
                b(0, "cmd-shift-p", Some("gentle::OpenPalette"), None),
                b(
                    1,
                    "ctrl-space o",
                    Some("gentle::FocusFiles"),
                    Some("GentleWorkspace")
                ),
            ]
        );
    }

    #[test]
    fn null_action_unbinds() {
        let k = parse(r#"{"bindings": [{"keys": "cmd-l", "action": null}]}"#);
        assert!(k.errors.is_empty());
        assert_eq!(k.bindings, vec![b(0, "cmd-l", None, None)]);
    }

    #[test]
    fn invalid_entry_is_reported_with_its_index_and_the_rest_kept() {
        let k = parse(
            r#"{"bindings": [
              {"keys": "cmd-p", "action": "gentle::OpenPalette"},
              {"keys": "ctrl-", "action": "gentle::OpenPalette"},
              {"action": "gentle::OpenPalette"},
              {"keys": "cmd-k", "action": 5},
              "nope",
              {"keys": "cmd-j", "action": "gentle::NewTab"}
            ]}"#,
        );
        let indexes: Vec<_> = k.errors.iter().map(|e| e.index).collect();
        assert_eq!(indexes, vec![Some(1), Some(2), Some(3), Some(4)]);
        let kept: Vec<_> = k.bindings.iter().map(|b| b.index).collect();
        assert_eq!(kept, vec![0, 5]);
        assert!(
            k.errors[0]
                .describe()
                .starts_with("keymap.json bindings[1]:")
        );
    }

    #[test]
    fn malformed_json_gives_defaults_and_one_error() {
        let k = parse("{ not json");
        assert_eq!(k.leader.as_deref(), Some(DEFAULT_LEADER));
        assert!(k.bindings.is_empty());
        assert_eq!(k.errors.len(), 1);
        assert_eq!(k.errors[0].index, None);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let k = parse(
            r#"{"version": 2, "bindings": [
              {"keys": "cmd-j", "action": "gentle::NewTab", "note": "x"}
            ]}"#,
        );
        assert!(k.errors.is_empty());
        assert_eq!(k.bindings.len(), 1);
    }

    #[test]
    fn keystroke_syntax() {
        for ok in [
            "a",
            "cmd-shift-p",
            "ctrl-space h",
            "cmd--",
            "shift-;",
            "f2",
            "alt-enter",
            "super-shift-t",
            "win-k",
        ] {
            assert_eq!(validate_keys(ok), Ok(()), "{ok}");
        }
        for bad in ["", "   ", "ctrl-", "ctrl-shift", "cmd-p-q", "ctrl- p"] {
            assert!(validate_keys(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn comments_and_trailing_commas_are_tolerated() {
        let k = parse(
            r#"// my keymap
            {
              /* the prefix */
              "leader": "ctrl-a", // one keystroke
              "bindings": [
                {"keys": "cmd-p", "action": "gentle::OpenPalette"}, // palette
                {"keys": "ctrl-a h", "action": "gentle::FocusPaneLeft"},
              ],
            }
            // the end
            "#,
        );
        assert!(k.errors.is_empty(), "{:?}", k.errors);
        assert_eq!(k.leader.as_deref(), Some("ctrl-a"));
        assert_eq!(
            k.bindings,
            vec![
                b(0, "cmd-p", Some("gentle::OpenPalette"), None),
                b(1, "ctrl-a h", Some("gentle::FocusPaneLeft"), None),
            ]
        );
    }

    #[test]
    fn slashes_and_commas_inside_strings_are_not_comments() {
        let k = parse(
            r#"{"leader": "ctrl-/", "bindings": [
              {"keys": "ctrl-/", "action": "gentle::OpenPalette", "url": "https://x//y/*z*/"},
              {"keys": "cmd-space", "action": null, "note": "a,],} and \"//\""},
            ],}"#,
        );
        assert!(k.errors.is_empty(), "{:?}", k.errors);
        assert_eq!(k.leader.as_deref(), Some("ctrl-/"));
        assert_eq!(
            k.bindings,
            vec![
                b(0, "ctrl-/", Some("gentle::OpenPalette"), None),
                b(1, "cmd-space", None, None),
            ]
        );
    }

    #[test]
    fn comments_do_not_move_the_reported_binding_index() {
        let k = parse(
            r#"{
              "bindings": [
                // the first one is fine
                {"keys": "cmd-p", "action": "gentle::OpenPalette"},
                /* this one is not */
                {"keys": "ctrl-", "action": "gentle::OpenPalette"},
                {"keys": "cmd-j", "action": "gentle::NewTab"}, // and this one
              ],
            }"#,
        );
        assert_eq!(k.errors.len(), 1, "{:?}", k.errors);
        assert_eq!(k.errors[0].index, Some(1));
        assert!(
            k.errors[0]
                .describe()
                .starts_with("keymap.json bindings[1]:"),
            "{}",
            k.errors[0].describe()
        );
        let kept: Vec<_> = k.bindings.iter().map(|b| b.index).collect();
        assert_eq!(kept, vec![0, 2]);
    }

    #[test]
    fn an_unterminated_block_comment_is_one_file_error() {
        let k = parse("/* never closed");
        assert_eq!(k.errors.len(), 1);
        assert_eq!(k.errors[0].index, None);
        assert_eq!(k.leader.as_deref(), Some(DEFAULT_LEADER));
        assert_eq!(
            k.errors[0].describe(),
            "keymap.json: not valid JSON: a /* comment is never closed; using the default shortcuts"
        );
    }

    #[test]
    fn an_unclosed_quote_names_its_line_in_plain_words() {
        // The quote after `gentle::OpenPalette` is missing on line 4; the
        // parser only notices at the start of line 5.
        let text = "{\n  \"leader\": \"ctrl-space\",\n  \"bindings\": [\n    { \"keys\": \"cmd-k\", \"action\": \"gentle::OpenPalette }\n  ]\n}\n";
        let k = parse(text);
        assert_eq!(k.errors.len(), 1);
        assert_eq!(
            k.errors[0].describe(),
            "keymap.json: not valid JSON at line 4: a quoted text is never closed (missing \"); using the default shortcuts"
        );
    }

    #[test]
    fn json_syntax_errors_read_in_plain_words() {
        let cases = [
            (
                "{\n  \"leader\": \"ctrl-a\"\n  \"bindings\": []\n}",
                "not valid JSON at line 3: a comma or a } is missing; using the default shortcuts",
            ),
            (
                "{ \"bindings\": [\n {\"keys\": \"cmd-k\"}\n {\"keys\": \"cmd-j\"} ] }",
                "not valid JSON at line 3: a comma or a ] is missing; using the default shortcuts",
            ),
            (
                "{\n  leader: \"ctrl-a\"\n}",
                "not valid JSON at line 2: a name is not in quotes; using the default shortcuts",
            ),
            (
                "{ \"bindings\": [",
                "not valid JSON: the file ends too soon (a } or ] is missing); using the default shortcuts",
            ),
        ];
        for (text, expected) in cases {
            let k = parse(text);
            assert_eq!(k.errors.len(), 1, "{text}");
            assert_eq!(k.errors[0].message, expected, "{text}");
            assert_eq!(k.leader.as_deref(), Some(DEFAULT_LEADER));
        }
    }

    #[test]
    fn contextual_entry_on_a_global_default_warns() {
        let globals = vec!["ctrl-space h".to_string(), "cmd-t".to_string()];
        let entry = b(3, "ctrl-space h", None, Some("GentleWorkspace"));
        let issue = contextual_override_warning(&entry, &globals).unwrap();
        assert_eq!(
            issue.describe(),
            "keymap.json bindings[3]: \"ctrl-space h\" is bound globally by default; omit \"context\" to change it"
        );
        // Spelled differently, same keys.
        let entry = b(0, "ctrl-space  h", Some("x"), Some("GentleWorkspace"));
        assert!(contextual_override_warning(&entry, &globals).is_some());
    }

    #[test]
    fn no_warning_without_context_or_without_a_global_default() {
        let globals = vec!["ctrl-space h".to_string()];
        assert!(contextual_override_warning(&b(0, "ctrl-space h", None, None), &globals).is_none());
        let other = b(0, "ctrl-space j", None, Some("GentleWorkspace"));
        assert!(contextual_override_warning(&other, &globals).is_none());
    }

    #[test]
    fn modifier_order_and_aliases_do_not_matter() {
        assert!(same_keys("shift-ctrl-a", "ctrl-shift-a"));
        assert!(same_keys("control-space h", "ctrl-space h"));
        assert!(!same_keys("ctrl-a", "ctrl-b"));
        assert!(!same_keys("ctrl-space h", "ctrl-space"));
    }

    #[test]
    fn empty_object_with_a_dangling_comma_is_one_file_error() {
        let k = parse("{,}");
        assert_eq!(k.leader.as_deref(), Some(DEFAULT_LEADER));
        assert!(k.bindings.is_empty());
        assert_eq!(k.errors.len(), 1);
        assert_eq!(k.errors[0].index, None);
    }

    #[test]
    fn empty_bindings_array_with_a_dangling_comma_is_one_file_error() {
        let k = parse(r#"{"bindings":[,]}"#);
        assert_eq!(k.leader.as_deref(), Some(DEFAULT_LEADER));
        assert!(k.bindings.is_empty());
        assert_eq!(k.errors.len(), 1);
        assert_eq!(k.errors[0].index, None);
    }

    #[test]
    fn unterminated_block_comment_after_valid_json_is_one_file_error() {
        let k = parse(r#"{"leader":"ctrl-a"} /* unfinished"#);
        assert_eq!(k.leader.as_deref(), Some(DEFAULT_LEADER));
        assert!(k.bindings.is_empty());
        assert_eq!(k.errors.len(), 1);
        assert_eq!(k.errors[0].index, None);
    }

    #[test]
    fn template_parses_with_the_leader_and_no_bindings() {
        let parsed = parse(&template(Some("ctrl-a"), &[], &[]));
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        assert_eq!(parsed.leader.as_deref(), Some("ctrl-a"));
        assert!(parsed.bindings.is_empty());
    }

    fn key(keys: &str, action: &str, context: Option<&str>) -> DefaultKey {
        DefaultKey {
            keys: keys.into(),
            action: action.into(),
            context: context.map(Into::into),
        }
    }

    #[test]
    fn template_lists_every_app_action_with_its_default_keys() {
        let actions: Vec<String> = [
            "file_tree::SelectNext",
            "gentle::OpenSettings",
            "input::Backspace",
            "gentle::FocusFiles",
            "session::Abort",
        ]
        .map(String::from)
        .to_vec();
        let defaults = [
            key("cmd-shift-b", "gentle::FocusFiles", None),
            key("ctrl-a f", "gentle::FocusFiles", None),
            key("down", "file_tree::SelectNext", Some("FileTree")),
            key(
                "j",
                "file_tree::SelectNext",
                Some("FileTree && vim && !Input"),
            ),
            key("backspace", "input::Backspace", Some("Input")),
        ];
        let text = template(Some("ctrl-a"), &actions, &defaults);
        let reference: Vec<&str> = text
            .lines()
            .skip_while(|l| !l.starts_with("// Every action"))
            .skip(2)
            .take_while(|l| l.starts_with("//   "))
            .collect();
        assert_eq!(
            reference,
            [
                "//   gentle::FocusFiles     cmd-shift-b · ctrl-a f",
                "//   gentle::OpenSettings   (no default keys)",
                "//   session::Abort         (no default keys)",
                "//   file_tree::SelectNext  down [FileTree] · j [FileTree && vim && !Input]",
            ]
        );
        // The reference is all comments: the file still parses clean.
        let parsed = parse(&text);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        assert_eq!(parsed.leader.as_deref(), Some("ctrl-a"));
        assert!(text.contains("\"action\": null"), "{text}");
        assert!(text.contains("GentleWorkspace"), "{text}");
    }

    /// `leader` in `keys` stands for the leader key, so entries follow it when
    /// the leader changes; without a `leader` the default one is used.
    #[test]
    fn leader_word_in_keys_follows_the_leader() {
        let k = parse(
            r#"{"leader": "ctrl-a", "bindings": [
                {"keys": "leader q", "action": "gentle::ClosePane"},
                {"keys": "ctrl-a  x", "action": "gentle::ClosePane"}
            ]}"#,
        );
        assert!(k.errors.is_empty(), "{:?}", k.errors);
        assert_eq!(k.bindings[0].keys, "ctrl-a q");
        assert_eq!(k.bindings[1].keys, "ctrl-a x");
        let k = parse(r#"{"bindings": [{"keys": "leader q", "action": "gentle::ClosePane"}]}"#);
        assert_eq!(k.bindings[0].keys, "ctrl-space q");
    }

    /// An entry that takes keys already bound to another action says which
    /// one it replaces and what the keys run now; the same action, an unbind,
    /// a context the entry doesn't cover or other keys say nothing.
    #[test]
    fn replaced_warning_names_what_an_entry_takes_over() {
        let bound = [
            key("ctrl-space x", "gentle::ClosePane", None),
            key("ctrl-a", "input::MoveHome", Some("Input")),
            key("ctrl-a", "input::SelectAll", Some("Editor")),
            key("cmd-l", "gentle::FocusComposer", None),
        ];
        let warn = |entry: Binding| replaced_warning(&entry, &bound).map(|i| i.describe());
        assert_eq!(
            warn(b(0, "ctrl-space x", Some("gentle::NewTab"), None)).as_deref(),
            Some(
                "keymap.json bindings[0]: \"ctrl-space x\" now runs gentle::NewTab instead of gentle::ClosePane"
            )
        );
        assert_eq!(
            warn(b(1, "ctrl-a", Some("gentle::NewTab"), None)).as_deref(),
            Some(
                "keymap.json bindings[1]: \"ctrl-a\" now runs gentle::NewTab instead of input::MoveHome (in Input), input::SelectAll (in Editor)"
            )
        );
        assert_eq!(
            warn(b(2, "ctrl-a", Some("gentle::NewTab"), Some("Input"))).as_deref(),
            Some(
                "keymap.json bindings[2]: \"ctrl-a\" now runs gentle::NewTab instead of input::MoveHome (in Input)"
            )
        );
        assert_eq!(
            warn(b(3, "ctrl-space x", Some("gentle::ClosePane"), None)),
            None
        );
        assert_eq!(warn(b(4, "cmd-l", None, None)), None);
        assert_eq!(
            warn(b(5, "ctrl-a", Some("gentle::NewTab"), Some("Terminal"))),
            None
        );
        assert_eq!(
            warn(b(6, "ctrl-space q", Some("gentle::NewTab"), None)),
            None
        );
    }

    /// Unbinding a default with `"action": null` clears it from the active set
    /// so a later binding on those keys is not reported as a replacement,
    /// while a second user binding on the same keys still warns.
    #[test]
    fn apply_binding_clears_unbound_defaults_and_tracks_user_collisions() {
        let mut active = vec![
            key("ctrl-shift-d", "gentle::TilePane", None),
            key("ctrl-n", "gentle::NewTab", Some("GentleSession")),
            key("ctrl-n", "terminal::Next", Some("Terminal")),
            key("ctrl-t", "gentle::NewTab", None),
        ];

        // Global unbind frees ctrl-shift-d; reassigning it produces no warning.
        let unbind_d = b(0, "ctrl-shift-d", None, None);
        assert_eq!(replaced_warning(&unbind_d, &active), None);
        apply_binding(&mut active, &unbind_d);

        let rebind_d = b(1, "ctrl-shift-d", Some("gentle::NewTab"), None);
        assert_eq!(replaced_warning(&rebind_d, &active), None);
        apply_binding(&mut active, &rebind_d);

        // Contextual unbind frees only GentleSession; Terminal still warns if taken globally.
        let unbind_n_session = b(2, "ctrl-n", None, Some("GentleSession"));
        apply_binding(&mut active, &unbind_n_session);
        let rebind_n_global = b(3, "ctrl-n", Some("gentle::NewAgentPane"), None);
        assert_eq!(
            replaced_warning(&rebind_n_global, &active).map(|i| i.describe()),
            Some(
                "keymap.json bindings[3]: \"ctrl-n\" now runs gentle::NewAgentPane instead of terminal::Next (in Terminal)"
                    .to_string()
            )
        );
        // Unbinding Terminal too leaves ctrl-n completely free.
        apply_binding(&mut active, &b(4, "ctrl-n", None, Some("Terminal")));
        assert_eq!(replaced_warning(&rebind_n_global, &active), None);

        // A contextual unbind does not clear a global default.
        apply_binding(&mut active, &b(5, "ctrl-t", None, Some("GentleSession")));
        let rebind_t = b(6, "ctrl-t", Some("gentle::NewTerminalPane"), None);
        assert_eq!(
            replaced_warning(&rebind_t, &active).map(|i| i.describe()),
            Some(
                "keymap.json bindings[6]: \"ctrl-t\" now runs gentle::NewTerminalPane instead of gentle::NewTab"
                    .to_string()
            )
        );

        // A second user binding on ctrl-shift-d warns about replacing the first user binding.
        let collide_d = b(7, "ctrl-shift-d", Some("gentle::ClosePane"), None);
        assert_eq!(
            replaced_warning(&collide_d, &active).map(|i| i.describe()),
            Some(
                "keymap.json bindings[7]: \"ctrl-shift-d\" now runs gentle::ClosePane instead of gentle::NewTab"
                    .to_string()
            )
        );
    }

    /// The Keyboard page names each action in words: the part after `::`
    /// split at its capitals and digits, only the first word capitalized.
    #[test]
    fn action_labels_read_as_words() {
        for (name, label) in [
            ("gentle::FocusFiles", "Focus files"),
            ("gentle::ActivateTab1", "Activate tab 1"),
            ("file_tree::SelectNext", "Select next"),
            ("session::Abort", "Abort"),
            ("gentle::ResizePaneLeft", "Resize pane left"),
            ("gentle::OpenURL", "Open URL"),
            ("Plain", "Plain"),
        ] {
            assert_eq!(action_label(name), label, "{name}");
        }
    }

    #[test]
    fn titles_are_translated_by_a_stable_key() {
        assert_eq!(
            action_text_key("gentle::ActivateTab1"),
            "keymap.action.gentle::ActivateTab1"
        );
        assert_eq!(shortcut_text_key("Go to tab 1"), "shortcut.go_to_tab_1");
        assert_eq!(
            shortcut_text_key("Dismiss, or press twice to stop the response"),
            "shortcut.dismiss_or_press_twice_to_stop_the_response"
        );
        assert_eq!(
            shortcut_text_key("Redo (alternative)"),
            "shortcut.redo_alternative"
        );
    }

    fn page_defaults() -> Vec<DefaultKey> {
        vec![
            key("cmd-shift-b", "gentle::FocusFiles", None),
            key("ctrl-space f", "gentle::FocusFiles", None),
            key("cmd-n", "session::NewSession", Some("GentleSession")),
            key("cmd-k", "gentle::OpenPalette", None),
            key("ctrl-a", "input::MoveHome", Some("Input")),
        ]
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// Every app action gets a row in the reference's order with its label,
    /// the context a change is written in, and its current keys: defaults
    /// marked as such unless a user entry took their keys, then the user's
    /// own entries. A row the user's file touches says so.
    #[test]
    fn rows_show_current_keys_marked_default_or_user() {
        let actions = names(&[
            "session::NewSession",
            "gentle::OpenPalette",
            "input::MoveHome",
            "gentle::FocusFiles",
            "canvas::Undo",
        ]);
        let user = parse(
            r#"{"bindings": [
                {"keys": "cmd-shift-b", "action": null},
                {"keys": "cmd-j", "action": "gentle::FocusFiles"},
                {"keys": "cmd-k", "action": "gentle::NewTab"}
            ]}"#,
        )
        .bindings;
        let rows = rows(&actions, &page_defaults(), &user);
        fn shown(k: &ShownKey) -> (&str, Option<&str>, Source) {
            (k.keys.as_str(), k.context.as_deref(), k.source)
        }
        assert_eq!(
            rows.iter().map(|r| r.action.as_str()).collect::<Vec<_>>(),
            [
                "gentle::FocusFiles",
                "gentle::OpenPalette",
                "session::NewSession",
                "canvas::Undo"
            ]
        );
        assert_eq!(rows[0].label, "Focus files");
        assert_eq!(
            rows[0].keys.iter().map(shown).collect::<Vec<_>>(),
            [
                ("ctrl-space f", None, Source::Default),
                ("cmd-j", None, Source::User)
            ]
        );
        assert!(rows[0].customized);
        assert_eq!(rows[0].context, None);
        // cmd-k also runs NewTab now: the palette row keeps its default (edged
        // as shared), and the user's file has no entry for the palette itself.
        assert_eq!(
            rows[1].keys.iter().map(shown).collect::<Vec<_>>(),
            [("cmd-k", rows[1].keys[0].context.as_deref(), Source::Default)]
        );
        assert!(!rows[1].customized);
        assert_eq!(rows[2].label, "New session");
        assert_eq!(rows[2].context.as_deref(), Some("GentleSession"));
        assert_eq!(
            rows[2].keys.iter().map(shown).collect::<Vec<_>>(),
            [("cmd-n", Some("GentleSession"), Source::Default)]
        );
        assert!(rows[3].keys.is_empty());
        assert!(!rows[3].customized);
    }

    /// The search matches every word against the label, the action name,
    /// the keys and the context, ignoring case.
    #[test]
    fn a_row_matches_words_of_its_label_name_keys_or_context() {
        let rows = rows(&names(&["session::NewSession"]), &page_defaults(), &[]);
        let row = &rows[0];
        for query in [
            "",
            "new",
            "SESSION new",
            "cmd-n",
            "gentlesession",
            "session::",
        ] {
            assert!(row.matches(query), "{query:?}");
        }
        for query in ["palette", "new palette", "cmd-k"] {
            assert!(!row.matches(query), "{query:?}");
        }
    }

    /// Before saving, the capture says what the keys run now, after the
    /// user's entries: a default the user unbound or took over doesn't count.
    #[test]
    fn conflict_names_what_the_keys_run_now() {
        let user = parse(
            r#"{"bindings": [
                {"keys": "cmd-k", "action": null},
                {"keys": "cmd-y", "action": "gentle::NewTab"}
            ]}"#,
        )
        .bindings;
        let defaults = page_defaults();
        let conflict = |keys: &str, context: Option<&str>| {
            conflict("gentle::FocusFiles", keys, context, &defaults, &user)
        };
        assert_eq!(
            conflict("cmd-y", None).as_deref(),
            Some("\"cmd-y\" now runs gentle::FocusFiles instead of gentle::NewTab")
        );
        assert_eq!(
            conflict("cmd-n", None).as_deref(),
            Some(
                "\"cmd-n\" now runs gentle::FocusFiles instead of session::NewSession (in GentleSession)"
            )
        );
        assert_eq!(conflict("cmd-k", None), None);
        assert_eq!(conflict("ctrl-space f", None), None);
        assert_eq!(conflict("cmd-n", Some("Terminal")), None);
    }

    /// A chip of a change says what else runs its keys where the change
    /// applies: the other actions on those keys (never the same action),
    /// each with its context and where its binding comes from.
    #[test]
    fn holders_name_the_other_actions_on_those_keys() {
        let user = parse(r#"{"bindings": [{"keys": "cmd-k", "action": null}]}"#).bindings;
        let defaults = page_defaults();
        let held = |keys: &str, context: Option<&str>, action: &str| {
            holders(keys, context, action, &defaults, &user)
                .into_iter()
                .map(|(k, source)| (k.action, k.context, source))
                .collect::<Vec<_>>()
        };
        // Held everywhere, by a default.
        assert_eq!(
            held("cmd-n", None, "gentle::FocusFiles"),
            [(
                "session::NewSession".into(),
                Some("GentleSession".into()),
                Source::Default
            )]
        );
        // The same action doesn't hold its own keys.
        assert!(held("cmd-shift-b", None, "gentle::FocusFiles").is_empty());
        // A default the user unbound holds nothing.
        assert!(held("cmd-k", None, "gentle::FocusFiles").is_empty());
        // A change in another context doesn't see it.
        assert!(held("cmd-n", Some("Terminal"), "gentle::FocusFiles").is_empty());
        // The same context does.
        assert_eq!(
            held("ctrl-a", Some("Input"), "gentle::FocusFiles"),
            [(
                "input::MoveHome".into(),
                Some("Input".into()),
                Source::Default
            )]
        );
        // Modifiers in another order are the same keys.
        assert_eq!(
            held("shift-cmd-b", None, "gentle::OpenPalette"),
            [("gentle::FocusFiles".into(), None, Source::Default)]
        );
    }

    /// One chord in two contexts: a change bound in one of them sees only
    /// that context's holder, a change everywhere sees both.
    #[test]
    fn holders_see_only_the_context_the_change_applies_in() {
        let defaults = vec![
            key("ctrl-n", "gentle::NewTab", Some("GentleSession")),
            key("ctrl-n", "terminal::Next", Some("Terminal")),
        ];
        let held = |context: Option<&str>| {
            holders("ctrl-n", context, "gentle::NewTab", &defaults, &[])
                .into_iter()
                .map(|(k, _)| k.action)
                .collect::<Vec<_>>()
        };
        let none: Vec<String> = Vec::new();
        assert_eq!(held(Some("GentleSession")), none);
        assert_eq!(held(Some("Terminal")), ["terminal::Next"]);
        assert_eq!(held(None), ["terminal::Next"]);
    }

    /// The in-use check of the page never counts the text field's own
    /// bindings, wherever they are bound; every other holder counts in any
    /// context, and a user's entry holds like a default.
    #[test]
    fn page_holders_skip_the_text_field_and_keep_every_other_holder() {
        let defaults = vec![
            key("cmd-]", "gentle::FocusNextPane", None),
            key("cmd-]", "input::Indent", Some("Input")),
            key("cmd-d", "gentle::TilePane", None),
            key("cmd-d", "canvas::Duplicate", Some("GentleCanvas")),
            key("f6", "gentle::FocusNextPane", None),
            key("f6", "gentle::Other", None),
        ];
        let user = vec![b(0, "ctrl-y", Some("gentle::UserAction"), None)];
        let held = |keys: &str, context: Option<&str>, action: &str| {
            page_holders(keys, context, action, &defaults, &user)
                .into_iter()
                .map(|(k, _)| (k.action, k.context))
                .collect::<Vec<_>>()
        };
        // A key only the text field also binds: free, in either direction.
        assert_eq!(
            held("cmd-]", None, "gentle::FocusNextPane"),
            Vec::<_>::new()
        );
        assert_eq!(
            held("cmd-]", Some("Input"), "gentle::FocusNextPane"),
            Vec::<_>::new()
        );
        // A window-wide key meets a contextual holder.
        assert_eq!(
            held("cmd-d", None, "gentle::TilePane"),
            [("canvas::Duplicate".into(), Some("GentleCanvas".into()))]
        );
        // A row (no context) sees the window-wide holder of a contextual key.
        assert_eq!(
            held("cmd-d", None, "canvas::Duplicate"),
            [("gentle::TilePane".into(), None)]
        );
        // A change in a context sees that context's holders only.
        assert_eq!(
            held("cmd-d", Some("GentleCanvas"), "canvas::Duplicate"),
            Vec::<_>::new()
        );
        // Window-wide against window-wide.
        assert_eq!(
            held("f6", None, "gentle::FocusNextPane"),
            [("gentle::Other".into(), None)]
        );
        // A user's entry holds the same way.
        assert_eq!(
            held("ctrl-y", None, "gentle::Other"),
            [("gentle::UserAction".into(), None)]
        );
        // The shown action's own entry never holds its keys.
        assert_eq!(held("ctrl-y", None, "gentle::UserAction"), Vec::<_>::new());
    }

    /// A user's key that took over another action's default is in use all
    /// the same, whatever the default's context; its own action's default,
    /// a default it doesn't take and the text field's are not named.
    #[test]
    fn displaced_defaults_name_what_an_entry_takes_from_other_actions() {
        let defaults = vec![
            key("ctrl-t", "session::ToggleThinking", Some("GentleSession")),
            key("cmd-t", "gentle::NewTab", None),
            key("ctrl-n", "gentle::ClosePane", Some("Terminal")),
            key("cmd-]", "input::Indent", Some("Input")),
        ];
        let displaced = |keys: &str, context: Option<&str>, action: &str| {
            displaced_defaults(keys, context, action, &defaults)
                .into_iter()
                .map(|d| d.action)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            displaced("ctrl-t", None, "gentle::NewTab"),
            ["session::ToggleThinking"]
        );
        assert_eq!(
            displaced("cmd-t", None, "gentle::NewTab"),
            Vec::<String>::new()
        );
        assert_eq!(
            displaced("ctrl-n", Some("Terminal"), "gentle::NewTab"),
            ["gentle::ClosePane"]
        );
        assert_eq!(
            displaced("ctrl-t", Some("Terminal"), "gentle::NewTab"),
            Vec::<String>::new()
        );
        assert_eq!(
            displaced("cmd-]", None, "gentle::NewTab"),
            Vec::<String>::new()
        );
    }

    /// A listed chord that is the action's default but a user entry for
    /// another action also runs is saved: that entry stays, the action's is
    /// written after it (so it wins where both apply), and both rows keep
    /// the chord. Nothing is refused.
    #[test]
    fn set_saves_a_listed_default_a_user_entry_also_runs() {
        let defaults = vec![
            key("ctrl-t", "session::ToggleThinking", Some("GentleSession")),
            key("cmd-shift-b", "gentle::FocusFiles", None),
        ];
        let file =
            r#"{"bindings": [{"keys": "ctrl-t", "action": "gentle::NewTab"}], "leader": null}"#;
        let out = edit(
            file,
            "session::ToggleThinking",
            &Edit::Set(vec!["ctrl-t".into()]),
            &defaults,
        )
        .unwrap();
        assert_eq!(
            entries(&out),
            [
                e("ctrl-t", Some("gentle::NewTab"), None),
                e(
                    "ctrl-t",
                    Some("session::ToggleThinking"),
                    Some("GentleSession")
                )
            ],
            "{out}"
        );
        let user = parse(&out).bindings;
        for (action, source) in [
            ("gentle::NewTab", Source::User),
            ("session::ToggleThinking", Source::User),
        ] {
            let shown = rows(&names(&[action]), &defaults, &user);
            assert_eq!(
                (
                    shown[0].keys.first().map(|k| k.keys.as_str()),
                    shown[0].keys.first().map(|k| k.source)
                ),
                (Some("ctrl-t"), Some(source)),
                "{action}"
            );
        }
        // Reset takes it all back: the saved entry and the other action's on
        // the toggle's default chord go, and ctrl-t is its default again.
        let out = edit(&out, "session::ToggleThinking", &Edit::Reset, &defaults).unwrap();
        assert_eq!(entries(&out), [], "{out}");
        let shown = rows(
            &names(&["session::ToggleThinking"]),
            &defaults,
            &parse(&out).bindings,
        );
        assert_eq!(
            (
                shown[0].keys.first().map(|k| k.keys.as_str()),
                shown[0].keys.first().map(|k| k.source),
                shown[0].customized
            ),
            (Some("ctrl-t"), Some(Source::Default), false),
            "{:?}",
            shown[0].keys
        );
        // A null on the chord is the action's own entry: nothing is refused,
        // and the null goes as such.
        let out = edit(
            r#"{"keys": "ctrl-t", "action": null}"#,
            "session::ToggleThinking",
            &Edit::Change("ctrl-t".into()),
            &defaults,
        )
        .unwrap();
        assert_eq!(entries(&out), [], "{out}");
        let out = edit(
            file,
            "gentle::FocusFiles",
            &Edit::Set(vec!["cmd-shift-b".into()]),
            &defaults,
        )
        .unwrap();
        assert_eq!(
            entries(&out),
            [e("ctrl-t", Some("gentle::NewTab"), None)],
            "{out}"
        );
    }

    /// Reset is also the way back when another action's entry sits on the
    /// action's default keys: that entry goes (the defaults run again), the
    /// rest of the user's file stays.
    #[test]
    fn reset_removes_the_other_actions_entries_on_its_default_keys() {
        let defaults = vec![
            key("ctrl-t", "session::ToggleThinking", Some("GentleSession")),
            key("cmd-shift-b", "gentle::FocusFiles", None),
        ];
        let file = r#"{"bindings": [
            {"keys": "cmd-shift-b", "action": "gentle::OpenPalette"},
            {"keys": "ctrl-t", "action": "gentle::NewTab"},
            {"keys": "ctrl-t", "action": null}
        ]}"#;
        let out = edit(file, "session::ToggleThinking", &Edit::Reset, &defaults).unwrap();
        assert_eq!(
            entries(&out),
            [e("cmd-shift-b", Some("gentle::OpenPalette"), None)],
            "{out}"
        );
        let shown = rows(
            &names(&["session::ToggleThinking"]),
            &defaults,
            &parse(&out).bindings,
        );
        assert_eq!(
            shown[0]
                .keys
                .iter()
                .map(|k| k.keys.as_str())
                .collect::<Vec<_>>(),
            ["ctrl-t"]
        );
        assert!(!shown[0].customized, "nothing of the user's is left");
        // An entry elsewhere, or on keys that are not a default of the
        // action, is not the action's to remove.
        let out = edit(
            r#"{"bindings": [{"keys": "cmd-j", "action": "gentle::NewTab"}]}"#,
            "session::ToggleThinking",
            &Edit::Reset,
            &defaults,
        )
        .unwrap();
        assert_eq!(
            entries(&out),
            [e("cmd-j", Some("gentle::NewTab"), None)],
            "{out}"
        );
    }

    /// A null the user (or an older build, or another action's Unbind) left
    /// on one of an action's default chords belongs to that action: it never
    /// unbinds a conversation chord (the rows keep showing the chord as the
    /// default), and Set, Change and Reset all remove it, written everywhere
    /// or in the default's context alike. Another action's null elsewhere
    /// stays.
    #[test]
    fn a_null_on_a_default_is_the_actions_to_remove() {
        let defaults = vec![
            key("ctrl-t", "session::ToggleThinking", Some("GentleSession")),
            key("cmd-shift-b", "gentle::FocusFiles", None),
        ];
        for nulled in [
            r#"{"keys": "ctrl-t", "action": null}"#,
            r#"{"keys": "ctrl-t", "action": null, "context": "GentleSession"}"#,
        ] {
            let file =
                format!(r#"{{"bindings": [{nulled}, {{"keys": "cmd-shift-b", "action": null}}]}}"#);
            for change in [
                Edit::Set(vec!["ctrl-t".into()]),
                Edit::Change("ctrl-t".into()),
                Edit::Reset,
            ] {
                let out = edit(&file, "session::ToggleThinking", &change, &defaults).unwrap();
                assert_eq!(entries(&out), [e("cmd-shift-b", None, None)], "{out}");
                let shown = rows(
                    &names(&["session::ToggleThinking"]),
                    &defaults,
                    &parse(&out).bindings,
                );
                assert_eq!(
                    shown[0]
                        .keys
                        .iter()
                        .map(|k| k.keys.as_str())
                        .collect::<Vec<_>>(),
                    ["ctrl-t"]
                );
                assert!(!shown[0].customized, "nothing of the user's is left");
            }
            // Before: the null is the action's own to reset. Written
            // everywhere it takes nothing from a conversation chord (the row
            // keeps the chord); in the default's context it unbinds it.
            let shown = rows(
                &names(&["session::ToggleThinking"]),
                &defaults,
                &parse(&file).bindings,
            );
            let keys = shown[0]
                .keys
                .iter()
                .map(|k| k.keys.as_str())
                .collect::<Vec<_>>();
            let expected: Vec<&str> = if nulled.contains("context") {
                vec![]
            } else {
                vec!["ctrl-t"]
            };
            assert_eq!(keys, expected);
            assert!(shown[0].customized, "Reset is the way back");
        }
    }

    /// The text outside the `bindings` array: what an edit must keep.
    fn outside_bindings(text: &str) -> (String, String) {
        let start = text.find("\"bindings\": [").expect("bindings") + "\"bindings\": [".len();
        let end = text.rfind(']').unwrap();
        (text[..start].to_string(), text[end..].to_string())
    }

    const USER_FILE: &str = r#"// my keys
{
  /* the prefix */
  "leader": "ctrl-a", // mine
  "bindings": [
    { "keys": "cmd-p", "action": "gentle::OpenPalette" },
    // files on j
    { "keys": "cmd-j", "action": "gentle::FocusFiles" },
    { "keys": "cmd-shift-b", "action": null }
  ],
  "other": true
}
// the end
"#;

    fn file_defaults() -> Vec<DefaultKey> {
        vec![
            key("cmd-shift-b", "gentle::FocusFiles", None),
            key("ctrl-a f", "gentle::FocusFiles", None),
            key("cmd-n", "session::NewSession", Some("GentleSession")),
        ]
    }

    fn entries(text: &str) -> Vec<(String, Option<String>, Option<String>)> {
        let k = parse(text);
        assert!(k.errors.is_empty(), "{:?}\n{text}", k.errors);
        k.bindings
            .into_iter()
            .map(|b| (b.keys, b.action, b.context))
            .collect()
    }

    fn e(
        keys: &str,
        action: Option<&str>,
        context: Option<&str>,
    ) -> (String, Option<String>, Option<String>) {
        (keys.into(), action.map(Into::into), context.map(Into::into))
    }

    /// Change: the action's old entries go, its default keys are unbound
    /// (a leader key written with the word `leader`, so it follows the
    /// leader), the new keys are added; everything outside `bindings` and
    /// the other entries keep every byte.
    #[test]
    fn change_rewrites_only_the_actions_entries() {
        let out = edit(
            USER_FILE,
            "gentle::FocusFiles",
            &Edit::Change("cmd-e".into()),
            &file_defaults(),
        )
        .unwrap();
        assert_eq!(outside_bindings(&out), outside_bindings(USER_FILE));
        assert!(
            out.contains("    { \"keys\": \"cmd-p\", \"action\": \"gentle::OpenPalette\" },\n"),
            "{out}"
        );
        assert!(
            out.contains(r#""keys": "leader f", "action": null"#),
            "{out}"
        );
        assert_eq!(
            entries(&out),
            [
                e("cmd-p", Some("gentle::OpenPalette"), None),
                e("cmd-shift-b", None, None),
                e("ctrl-a f", None, None),
                e("cmd-e", Some("gentle::FocusFiles"), None),
            ]
        );
        // A context-bound action is changed in its context; keys equal to a
        // default of its own add nothing for them.
        let out = edit(
            USER_FILE,
            "session::NewSession",
            &Edit::Change("cmd-n".into()),
            &file_defaults(),
        )
        .unwrap();
        assert_eq!(out, USER_FILE);
        let out = edit(
            USER_FILE,
            "session::NewSession",
            &Edit::Change("cmd-shift-n".into()),
            &file_defaults(),
        )
        .unwrap();
        assert_eq!(
            entries(&out)[3..],
            [
                e("cmd-n", None, Some("GentleSession")),
                e(
                    "cmd-shift-n",
                    Some("session::NewSession"),
                    Some("GentleSession")
                ),
            ]
        );
    }

    /// Reset removes the user's entries for the action, the nulls on its
    /// default keys included, and nothing else.
    #[test]
    fn reset_removes_only_the_actions_entries() {
        let out = edit(
            USER_FILE,
            "gentle::FocusFiles",
            &Edit::Reset,
            &file_defaults(),
        )
        .unwrap();
        assert_eq!(outside_bindings(&out), outside_bindings(USER_FILE));
        assert_eq!(
            out,
            USER_FILE.replace(
                "\n    // files on j\n    { \"keys\": \"cmd-j\", \"action\": \"gentle::FocusFiles\" },\n    { \"keys\": \"cmd-shift-b\", \"action\": null }",
                ""
            )
            .replace("\"gentle::OpenPalette\" },", "\"gentle::OpenPalette\" }")
        );
        assert_eq!(
            entries(&out),
            [e("cmd-p", Some("gentle::OpenPalette"), None)]
        );
        // Nothing of its own: the file is untouched.
        let out = edit(
            USER_FILE,
            "session::NewSession",
            &Edit::Reset,
            &file_defaults(),
        )
        .unwrap();
        assert_eq!(out, USER_FILE);
    }

    /// Unbind writes `"action": null` for each default key of the action and
    /// drops its own entries.
    #[test]
    fn unbind_nulls_every_default_key() {
        let out = edit(
            USER_FILE,
            "gentle::FocusFiles",
            &Edit::Unbind,
            &file_defaults(),
        )
        .unwrap();
        assert_eq!(outside_bindings(&out), outside_bindings(USER_FILE));
        assert_eq!(
            entries(&out),
            [
                e("cmd-p", Some("gentle::OpenPalette"), None),
                e("cmd-shift-b", None, None),
                e("ctrl-a f", None, None),
            ]
        );
    }

    /// Set: the action's old entries go, each of its default keys that is
    /// not in the list is unbound, and every shortcut of the list is written,
    /// in order; the action runs on all of them.
    #[test]
    fn set_writes_every_shortcut_of_the_list() {
        let out = edit(
            USER_FILE,
            "gentle::FocusFiles",
            &Edit::Set(vec!["cmd-e".into(), "cmd-j".into()]),
            &file_defaults(),
        )
        .unwrap();
        assert_eq!(
            entries(&out)[1..],
            [
                e("cmd-shift-b", None, None),
                e("ctrl-a f", None, None),
                e("cmd-e", Some("gentle::FocusFiles"), None),
                e("cmd-j", Some("gentle::FocusFiles"), None),
            ]
        );
        let shown = rows(
            &names(&["gentle::FocusFiles"]),
            &file_defaults(),
            &parse(&out).bindings,
        );
        assert_eq!(
            shown[0]
                .keys
                .iter()
                .map(|k| k.keys.as_str())
                .collect::<Vec<_>>(),
            ["cmd-e", "cmd-j"]
        );
    }

    /// Set without one of two default keys nulls only that one.
    #[test]
    fn set_nulls_only_the_default_keys_left_out() {
        let out = edit(
            "",
            "gentle::FocusFiles",
            &Edit::Set(vec!["ctrl-a f".into()]),
            &file_defaults(),
        )
        .unwrap();
        assert_eq!(entries(&out), [e("cmd-shift-b", None, None)]);
    }

    /// Set with a default key of the action writes no null for it, and no
    /// entry either: the default stays.
    #[test]
    fn set_keeps_a_default_key_that_is_still_listed() {
        let out = edit(
            USER_FILE,
            "gentle::FocusFiles",
            &Edit::Set(vec!["cmd-shift-b".into(), "cmd-e".into()]),
            &file_defaults(),
        )
        .unwrap();
        assert_eq!(
            entries(&out),
            [
                e("cmd-p", Some("gentle::OpenPalette"), None),
                e("ctrl-a f", None, None),
                e("cmd-e", Some("gentle::FocusFiles"), None),
            ]
        );
        let shown = rows(
            &names(&["gentle::FocusFiles"]),
            &file_defaults(),
            &parse(&out).bindings,
        );
        assert_eq!(
            shown[0]
                .keys
                .iter()
                .map(|k| k.keys.as_str())
                .collect::<Vec<_>>(),
            ["cmd-shift-b", "cmd-e"]
        );
    }

    /// A listed chord that is the action's default in another context (ctrl-n
    /// opens a tab in an agent pane) is kept as that default: no entry is
    /// written for it, wherever the edit writes.
    #[test]
    fn set_keeps_a_default_key_bound_in_another_context() {
        let defaults = vec![
            DefaultKey {
                keys: "ctrl-t".into(),
                action: "gentle::NewTab".into(),
                context: None,
            },
            DefaultKey {
                keys: "ctrl-n".into(),
                action: "gentle::NewTab".into(),
                context: Some("GentleSession".into()),
            },
        ];
        assert_eq!(
            edit(
                "",
                "gentle::NewTab",
                &Edit::Set(vec!["ctrl-t".into(), "ctrl-n".into()]),
                &defaults,
            )
            .unwrap(),
            "",
            "both are defaults: nothing is written"
        );
        let out = edit(
            "",
            "gentle::NewTab",
            &Edit::Set(vec!["ctrl-n".into()]),
            &defaults,
        )
        .unwrap();
        assert_eq!(
            entries(&out),
            [e("ctrl-t", None, None)],
            "only the default left out is nulled, once and without a context"
        );
    }

    /// A global default another action also binds in a context (ctrl-t) is
    /// nulled everywhere by Set when it is not listed; the other action keeps
    /// it in its context.
    #[test]
    fn set_nulls_a_default_shared_in_a_context_and_leaves_the_chord() {
        let defaults = vec![
            key("ctrl-t", "gentle::NewTab", None),
            key("ctrl-t", "session::ToggleThinking", Some("GentleSession")),
        ];
        let out = edit(
            "",
            "gentle::NewTab",
            &Edit::Set(vec!["ctrl-l".into()]),
            &defaults,
        )
        .unwrap();
        assert_eq!(
            entries(&out),
            [
                e("ctrl-t", None, None),
                e("ctrl-l", Some("gentle::NewTab"), None)
            ],
            "the shared key is nulled everywhere, without a context"
        );
        let shown = rows(
            &names(&["gentle::NewTab", "session::ToggleThinking"]),
            &defaults,
            &parse(&out).bindings,
        );
        assert_eq!(
            shown[0]
                .keys
                .iter()
                .map(|k| k.keys.as_str())
                .collect::<Vec<_>>(),
            ["ctrl-l"]
        );
        assert_eq!(
            shown[1]
                .keys
                .iter()
                .map(|k| k.keys.as_str())
                .collect::<Vec<_>>(),
            ["ctrl-t"]
        );
    }

    /// Set with no shortcut is Unbind: the same file.
    #[test]
    fn set_with_an_empty_list_is_unbind() {
        for (text, defaults) in [("", file_defaults()), (USER_FILE, file_defaults())] {
            assert_eq!(
                edit(text, "gentle::FocusFiles", &Edit::Set(vec![]), &defaults),
                edit(text, "gentle::FocusFiles", &Edit::Unbind, &defaults),
                "{text}"
            );
        }
    }

    /// Set changes only the `bindings` array: everything outside it keeps
    /// every byte, and the other entries too.
    #[test]
    fn set_keeps_every_byte_outside_bindings() {
        let out = edit(
            USER_FILE,
            "gentle::FocusFiles",
            &Edit::Set(vec!["cmd-e".into()]),
            &file_defaults(),
        )
        .unwrap();
        assert_eq!(outside_bindings(&out), outside_bindings(USER_FILE));
        assert!(
            out.contains("    { \"keys\": \"cmd-p\", \"action\": \"gentle::OpenPalette\" },\n"),
            "{out}"
        );
        assert!(!out.contains("// files on j"), "{out}");
    }

    /// The file "Open keymap file" creates has an empty `bindings`: an edit
    /// fills it and keeps the comments above byte for byte; emptying it
    /// again gives back `[]`.
    #[test]
    fn edits_fill_and_empty_the_templates_bindings() {
        let template = template(Some("ctrl-space"), &names(&["gentle::FocusFiles"]), &[]);
        let out = edit(
            &template,
            "gentle::FocusFiles",
            &Edit::Change("cmd-e".into()),
            &[],
        )
        .unwrap();
        let (head, _) = template.split_once("\"bindings\": []").unwrap();
        assert!(out.starts_with(head), "{out}");
        assert!(
            out.ends_with(
                "\"bindings\": [\n    { \"keys\": \"cmd-e\", \"action\": \"gentle::FocusFiles\" }\n  ]\n}\n"
            ),
            "{out}"
        );
        assert_eq!(
            entries(&out),
            [e("cmd-e", Some("gentle::FocusFiles"), None)]
        );
        let back = edit(&out, "gentle::FocusFiles", &Edit::Reset, &[]).unwrap();
        assert_eq!(back, template);
    }

    /// A file without `bindings` (or with `null`) gets the array; an empty
    /// file becomes a small object.
    #[test]
    fn edits_add_a_missing_bindings_array() {
        let change = Edit::Change("cmd-e".into());
        let out = edit(
            "{\n  \"leader\": \"ctrl-a\"\n}\n",
            "gentle::FocusFiles",
            &change,
            &[],
        )
        .unwrap();
        assert_eq!(
            out,
            "{\n  \"leader\": \"ctrl-a\",\n  \"bindings\": [\n    { \"keys\": \"cmd-e\", \"action\": \"gentle::FocusFiles\" }\n  ]\n}\n"
        );
        let out = edit("{ \"bindings\": null }", "gentle::FocusFiles", &change, &[]).unwrap();
        assert_eq!(
            entries(&out),
            [e("cmd-e", Some("gentle::FocusFiles"), None)]
        );
        assert!(out.starts_with("{ \"bindings\": ["), "{out}");
        for empty in ["", "  \n", "{}"] {
            let out = edit(empty, "gentle::FocusFiles", &change, &[]).unwrap();
            assert_eq!(
                entries(&out),
                [e("cmd-e", Some("gentle::FocusFiles"), None)],
                "{empty:?}"
            );
        }
        // Nothing to write, nothing changes.
        assert_eq!(
            edit("{}", "gentle::FocusFiles", &Edit::Reset, &[]).unwrap(),
            "{}"
        );
    }

    /// Removing the last entries keeps whether the array ended in a comma;
    /// entries on one line and trailing commas are handled.
    #[test]
    fn removal_keeps_the_arrays_shape() {
        let one_line = r#"{"bindings": [{"keys": "cmd-p", "action": "gentle::OpenPalette"}, {"keys": "cmd-j", "action": "gentle::FocusFiles"}]}"#;
        let out = edit(one_line, "gentle::FocusFiles", &Edit::Reset, &[]).unwrap();
        assert_eq!(
            out,
            r#"{"bindings": [{"keys": "cmd-p", "action": "gentle::OpenPalette"}]}"#
        );
        let out = edit(one_line, "gentle::OpenPalette", &Edit::Reset, &[]).unwrap();
        assert_eq!(
            out,
            r#"{"bindings": [{"keys": "cmd-j", "action": "gentle::FocusFiles"}]}"#
        );
        let trailing = "{\"bindings\": [\n  {\"keys\": \"cmd-p\", \"action\": \"gentle::OpenPalette\"},\n  {\"keys\": \"cmd-j\", \"action\": \"gentle::FocusFiles\"},\n]}";
        let out = edit(trailing, "gentle::FocusFiles", &Edit::Reset, &[]).unwrap();
        assert_eq!(
            out,
            "{\"bindings\": [\n  {\"keys\": \"cmd-p\", \"action\": \"gentle::OpenPalette\"},\n]}"
        );
        let out = edit(
            trailing,
            "gentle::FocusFiles",
            &Edit::Change("cmd-e".into()),
            &[],
        )
        .unwrap();
        assert_eq!(
            out,
            "{\"bindings\": [\n  {\"keys\": \"cmd-p\", \"action\": \"gentle::OpenPalette\"},\n  { \"keys\": \"cmd-e\", \"action\": \"gentle::FocusFiles\" },\n]}"
        );
    }

    /// A file that can't be parsed is never rewritten: the edit refuses with
    /// the same plain words the reload uses.
    #[test]
    fn an_unparsable_file_is_refused() {
        let text = "{\n  \"leader\": \"ctrl-space\",\n  \"bindings\": [\n    { \"keys\": \"cmd-k\", \"action\": \"gentle::OpenPalette }\n  ]\n}\n";
        assert_eq!(
            edit(text, "gentle::FocusFiles", &Edit::Unbind, &file_defaults()),
            Err("keymap.json: not valid JSON at line 4: a quoted text is never closed (missing \"); nothing was changed".to_string())
        );
        assert_eq!(
            edit("/* open", "gentle::FocusFiles", &Edit::Reset, &[]),
            Err(
                "keymap.json: not valid JSON: a /* comment is never closed; nothing was changed"
                    .to_string()
            )
        );
        assert_eq!(
            edit("[]", "gentle::FocusFiles", &Edit::Reset, &[]),
            Err("keymap.json: expected an object with \"leader\" and \"bindings\"; nothing was changed".to_string())
        );
        assert_eq!(
            edit("{\"bindings\": 3}", "gentle::FocusFiles", &Edit::Reset, &[]),
            Err("keymap.json: bindings: expected an array; nothing was changed".to_string())
        );
        // The reload's own messages are unchanged.
        assert_eq!(
            parse(text).errors[0].describe(),
            "keymap.json: not valid JSON at line 4: a quoted text is never closed (missing \"); using the default shortcuts"
        );
    }

    /// The capture takes one chord; after the leader alone it waits for the
    /// key that follows, as the leader keys are typed.
    #[test]
    fn capture_follows_the_leader_with_one_more_key() {
        let leader = Some("ctrl-space");
        assert_eq!(capture_next(None, "cmd-e", leader), "cmd-e");
        assert_eq!(capture_next(Some("cmd-e"), "cmd-j", leader), "cmd-j");
        assert_eq!(capture_next(None, "ctrl-space", leader), "ctrl-space");
        assert_eq!(
            capture_next(Some("ctrl-space"), "f", leader),
            "ctrl-space f"
        );
        assert_eq!(capture_next(Some("ctrl-space f"), "g", leader), "g");
        assert_eq!(capture_next(Some("ctrl-space"), "f", None), "f");
    }

    /// Changing the leader: the `leader` value, and each entry that spells
    /// the old leader literally, which follows the new one. An entry written
    /// with the word `leader`, one bound to the old leader alone, and every
    /// other byte keep theirs.
    #[test]
    fn edit_leader_follows_the_entries_spelled_with_the_old_one() {
        let file = USER_FILE.replace(
            "    { \"keys\": \"cmd-shift-b\", \"action\": null }",
            "    { \"keys\": \"ctrl-a x\", \"action\": \"gentle::ClosePane\" },\n\
             { \"keys\": \"leader y\", \"action\": \"gentle::NewTab\" },\n\
             { \"keys\": \"ctrl-a\", \"action\": \"gentle::NewTab\" },\n\
             { \"keys\": \"cmd-shift-b\", \"action\": null }",
        );
        let out = edit_leader(&file, "ctrl-tab").unwrap();
        let want = file
            .replace("\"ctrl-a\", // mine", "\"ctrl-tab\", // mine")
            .replace("\"ctrl-a x\"", "\"ctrl-tab x\"");
        assert_eq!(out, want);
        let k = parse(&out);
        assert!(k.errors.is_empty(), "{:?}", k.errors);
        assert_eq!(k.leader.as_deref(), Some("ctrl-tab"));
        assert_eq!(
            entries(&out)[2..5],
            [
                e("ctrl-tab x", Some("gentle::ClosePane"), None),
                e("ctrl-tab y", Some("gentle::NewTab"), None),
                e("ctrl-a", Some("gentle::NewTab"), None),
            ]
        );
    }

    /// A file with no `leader` follows the default one, so its entries
    /// spelled with that follow the new leader too; the member comes first,
    /// as the template writes it.
    #[test]
    fn edit_leader_adds_the_member_and_follows_the_default() {
        let out = edit_leader(
            "{\n  \"bindings\": [\n    { \"keys\": \"ctrl-space f\", \"action\": \"gentle::FocusFiles\" }\n  ]\n}\n",
            "ctrl-tab",
        )
        .unwrap();
        assert_eq!(
            out,
            "{\n  \"leader\": \"ctrl-tab\",\n  \"bindings\": [\n    { \"keys\": \"ctrl-tab f\", \"action\": \"gentle::FocusFiles\" }\n  ]\n}\n"
        );
        assert_eq!(
            edit_leader("{ \"bindings\": null }", "ctrl-tab").unwrap(),
            "{ \"leader\": \"ctrl-tab\", \"bindings\": null }"
        );
        assert_eq!(
            edit_leader("{}", "ctrl-tab").unwrap(),
            "{\n  \"leader\": \"ctrl-tab\"\n}"
        );
    }

    /// A leader that is not one, or a file that is not a keymap, changes
    /// nothing; a `null` leader has no entries to follow.
    #[test]
    fn edit_leader_refuses_what_it_cannot_write() {
        let refuse = edit_leader(USER_FILE, "a").unwrap_err();
        assert!(
            refuse.starts_with("keymap.json: needs a modifier"),
            "{refuse}"
        );
        assert!(refuse.ends_with("nothing was changed"));
        assert!(edit_leader("{ not json", "ctrl-tab").is_err());
        assert_eq!(
            edit_leader(
                "{ \"leader\": null, \"bindings\": [{ \"keys\": \"ctrl-a x\", \"action\": \"gentle::NewTab\" }] }",
                "ctrl-tab"
            )
            .unwrap(),
            "{ \"leader\": \"ctrl-tab\", \"bindings\": [{ \"keys\": \"ctrl-a x\", \"action\": \"gentle::NewTab\" }] }"
        );
    }

    /// A leader that is also a key of its own says what it replaces and how
    /// to reach that action now; a leader nothing else binds says nothing.
    #[test]
    fn leader_warning_names_what_the_leader_takes_over() {
        let bound = [
            key("ctrl-a", "input::MoveHome", Some("Input")),
            key("ctrl-a x", "gentle::ClosePane", None),
        ];
        assert_eq!(
            leader_warning("ctrl-a", &bound)
                .map(|i| i.describe())
                .as_deref(),
            Some(
                "keymap.json: leader \"ctrl-a\" now starts the leader keys instead of input::MoveHome (in Input); press ctrl-a twice to run it"
            )
        );
        assert_eq!(leader_warning("ctrl-space", &bound), None);
    }
}
