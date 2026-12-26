//! What generative UI keeps in the app's data folder
//! (`<data>/gentle-shell-gpui/`): saved templates, one JSON file each in
//! `genui-templates/` (format in `gentle_core::genui::template`), the
//! surfaces pinned per conversation in `genui-pins.json`
//! (`{"sessions": {"<session file>": ["id", …]}}`) and the edits not sent
//! yet in `genui-edits.json` (`{"sessions": {"<session file>": {"id":
//! {"kind", "version", "base", "working", "sent"?}}}}`, `gentle_core::genui::edits::Kept`).

use std::io;
use std::path::{Path, PathBuf};

use gentle_core::genui::template::{self, Template};
use gpui_kit::{App, Global};
use serde_json::{Map, Value, json};

/// Where the files live instead of the data folder (tests).
pub struct StoreDir(pub PathBuf);

impl Global for StoreDir {}

/// The app's data folder, or [`StoreDir`] when set.
pub fn dir(cx: &App) -> Option<PathBuf> {
    match cx.try_global::<StoreDir>() {
        Some(dir) => Some(dir.0.clone()),
        None => crate::shared::data_dir::app(),
    }
}

fn templates_dir(dir: &Path) -> PathBuf {
    dir.join("genui-templates")
}

/// Write `text` to `path` through a temporary file, so a reader never sees
/// half of it.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// The saved templates by name, with their files; unreadable files are skipped.
pub fn templates(dir: &Path) -> Vec<(PathBuf, Template)> {
    let Ok(entries) = std::fs::read_dir(templates_dir(dir)) else {
        return Vec::new();
    };
    let mut list: Vec<(PathBuf, Template)> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| {
            let text = std::fs::read_to_string(&p).ok()?;
            Some((p, Template::parse(&text).ok()?))
        })
        .collect();
    list.sort_by_key(|(_, t)| t.name.to_lowercase());
    list
}

/// A name no other template has, whose file stem is free too.
fn free_name(dir: &Path, name: &str, except: Option<&Path>) -> String {
    let others: Vec<Template> = templates(dir)
        .into_iter()
        .filter(|(p, _)| Some(p.as_path()) != except)
        .map(|(_, t)| t)
        .collect();
    let file_taken = |stem: &str| {
        let file = templates_dir(dir).join(format!("{stem}.json"));
        file.exists() && Some(file.as_path()) != except
    };
    template::free_name(name, |candidate| {
        others
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case(candidate))
            || file_taken(candidate)
    })
}

/// Save `template` under a free name (`Name (2)`… when taken); its file.
pub fn save_template(dir: &Path, mut template: Template) -> io::Result<PathBuf> {
    template.name = free_name(dir, &template.name, None);
    let path = templates_dir(dir).join(format!("{}.json", template::stem(&template.name)));
    write_atomic(&path, &template.to_json())?;
    Ok(path)
}

/// Give the template in `path` a new name (made free); its file now.
pub fn rename_template(dir: &Path, path: &Path, name: &str) -> io::Result<PathBuf> {
    let text = std::fs::read_to_string(path)?;
    let mut template =
        Template::parse(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    template.name = free_name(dir, name, Some(path));
    let target = templates_dir(dir).join(format!("{}.json", template::stem(&template.name)));
    write_atomic(&target, &template.to_json())?;
    if target != path {
        std::fs::remove_file(path)?;
    }
    Ok(target)
}

pub fn delete_template(path: &Path) -> io::Result<()> {
    std::fs::remove_file(path)
}

fn pins_file(dir: &Path) -> PathBuf {
    dir.join("genui-pins.json")
}

fn edits_file(dir: &Path) -> PathBuf {
    dir.join("genui-edits.json")
}

/// What `file` keeps by session file; nothing when it can't be read.
fn read_sessions(file: &Path) -> Map<String, Value> {
    stored_sessions(file).unwrap_or_default()
}

/// The same for who writes it back: a file that isn't there or is damaged
/// has nothing to keep, but one that can't be read now must not be replaced.
fn stored_sessions(file: &Path) -> io::Result<Map<String, Value>> {
    let text = match std::fs::read_to_string(file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => return Ok(Map::new()),
        read => read?,
    };
    let value = serde_json::from_str::<Value>(&text).ok();
    let sessions = value.and_then(|v| v.get("sessions").and_then(Value::as_object).cloned());
    Ok(sessions.unwrap_or_default())
}

/// The ids pinned in the conversation saved at `session`, in pin order.
pub fn pins(dir: &Path, session: &Path) -> Vec<String> {
    read_sessions(&pins_file(dir))
        .get(&session.to_string_lossy().into_owned())
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Remember `ids` as `session`'s pins (none: forget it).
pub fn set_pins(dir: &Path, session: &Path, ids: &[String]) -> io::Result<()> {
    let ids = (!ids.is_empty()).then(|| json!(ids));
    write_session(&pins_file(dir), session, ids)
}

/// Keep `value` for `session` in `path` (none: forget it). Conversations
/// whose file was deleted are dropped on the way; one whose folder isn't
/// there either is out of this computer's sight (WSL, a container).
fn write_session(path: &Path, session: &Path, value: Option<Value>) -> io::Result<()> {
    let mut sessions = stored_sessions(path)?;
    let key = session.to_string_lossy().into_owned();
    match value {
        Some(value) => sessions.insert(key.clone(), value),
        None => sessions.remove(&key),
    };
    let deleted = |file: &Path| !file.exists() && file.parent().is_some_and(Path::is_dir);
    sessions.retain(|file, _| *file == key || !deleted(Path::new(file)));
    let text = serde_json::to_string_pretty(&json!({ "sessions": sessions })).unwrap_or_default();
    write_atomic(path, &text)
}

/// The unsent edits of the conversation saved at `session`, by surface.
pub fn edits(dir: &Path, session: &Path) -> Map<String, Value> {
    read_sessions(&edits_file(dir))
        .get(&session.to_string_lossy().into_owned())
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// Keep `edits` as `session`'s, as [`set_pins`] keeps its pins.
pub fn set_edits(dir: &Path, session: &Path, edits: &Map<String, Value>) -> io::Result<()> {
    let edits = (!edits.is_empty()).then(|| json!(edits));
    write_session(&edits_file(dir), session, edits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("genui-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn template(name: &str) -> Template {
        Template {
            name: name.into(),
            kind: "table".into(),
            title: "Flaky".into(),
            spec: json!({"columns": ["name"], "rows": []}),
            saved_at: 1,
        }
    }

    #[test]
    fn templates_save_list_rename_and_delete() {
        let dir = temp("templates");
        let first = save_template(&dir, template("Flaky tests")).unwrap();
        let second = save_template(&dir, template("Flaky tests")).unwrap();
        assert_eq!(first.file_name().unwrap(), "flaky-tests.json");
        assert_eq!(second.file_name().unwrap(), "flaky-tests-2.json");
        let names: Vec<String> = templates(&dir).into_iter().map(|(_, t)| t.name).collect();
        assert_eq!(names, ["Flaky tests", "Flaky tests (2)"]);
        let renamed = rename_template(&dir, &second, "Release plan").unwrap();
        assert_eq!(renamed.file_name().unwrap(), "release-plan.json");
        assert!(!second.exists());
        delete_template(&first).unwrap();
        let names: Vec<String> = templates(&dir).into_iter().map(|(_, t)| t.name).collect();
        assert_eq!(names, ["Release plan"]);
        std::fs::write(templates_dir(&dir).join("junk.json"), "{").unwrap();
        assert_eq!(templates(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn duplicate_and_renamed_long_templates_save_distinct_files() {
        let dir = temp("long-templates");
        let long = "Release checklist for Q3 production deployment v1";
        let first = save_template(&dir, template(long)).unwrap();
        let second = save_template(&dir, template(long)).unwrap();
        assert_ne!(first, second);
        let renamed = save_template(&dir, template("Short")).unwrap();
        let renamed = rename_template(&dir, &renamed, long).unwrap();
        assert_ne!(renamed, first);
        assert_ne!(renamed, second);
        let loaded = templates(&dir);
        assert_eq!(loaded.len(), 3);
        let names: Vec<&str> = loaded.iter().map(|(_, t)| t.name.as_str()).collect();
        assert!(names.contains(&long));
        assert!(names.iter().any(|n| n.ends_with(" (2)")));
        assert!(names.iter().any(|n| n.ends_with(" (3)")));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Pins and edits alike: an entry goes with its session file, but a path
    /// this computer can't see (WSL, a container) is not a deleted file.
    #[test]
    fn only_a_deleted_session_file_drops_its_entry() {
        let dir = temp("sight");
        let (deleted, other) = (dir.join("deleted.jsonl"), dir.join("other.jsonl"));
        let unseen = Path::new("/genui-store-unseen/a.jsonl");
        let entry: Map<String, Value> = [("plan".to_string(), json!({}))].into_iter().collect();
        for session in [&deleted, unseen, &other] {
            set_pins(&dir, session, &["plan".into()]).unwrap();
            set_edits(&dir, session, &entry).unwrap();
        }
        assert_eq!(pins(&dir, unseen), ["plan"], "pins");
        assert_eq!(edits(&dir, unseen), entry, "edits");
        assert!(pins(&dir, &deleted).is_empty(), "pins of a deleted file");
        assert!(edits(&dir, &deleted).is_empty(), "edits of a deleted file");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pins_are_kept_per_session() {
        let dir = temp("pins");
        let a = dir.join("a.jsonl");
        let b = dir.join("b.jsonl");
        std::fs::write(&a, "").unwrap();
        set_pins(&dir, &a, &["arch".into(), "plan".into()]).unwrap();
        set_pins(&dir, &b, &["x".into()]).unwrap();
        assert_eq!(pins(&dir, &a), ["arch", "plan"]);
        assert_eq!(pins(&dir, &b), ["x"]);
        // b's file doesn't exist: dropped the next time another is saved.
        set_pins(&dir, &a, &["plan".into()]).unwrap();
        assert_eq!(pins(&dir, &b), Vec::<String>::new());
        set_pins(&dir, &a, &[]).unwrap();
        assert!(pins(&dir, &a).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A file that is there and can't be read now isn't an empty one: writing
    /// one conversation would drop the others'.
    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_read_is_not_replaced() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp("unreadable");
        let (a, b) = (dir.join("a.jsonl"), dir.join("b.jsonl"));
        std::fs::write(&a, "").unwrap();
        std::fs::write(&b, "").unwrap();
        let entry: Map<String, Value> = [("plan".to_string(), json!({}))].into_iter().collect();
        set_pins(&dir, &a, &["plan".into()]).unwrap();
        set_edits(&dir, &a, &entry).unwrap();
        let allow = |mode| {
            for file in [pins_file(&dir), edits_file(&dir)] {
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode)).unwrap();
            }
        };
        allow(0o000);
        // Whoever may read everything (root) has nothing to show here.
        if std::fs::read(edits_file(&dir)).is_err() {
            assert!(set_edits(&dir, &b, &entry).is_err(), "edits");
            assert!(set_pins(&dir, &b, &["plan".into()]).is_err(), "pins");
        }
        allow(0o600);
        assert_eq!(edits(&dir, &a), entry, "the other conversation's edits");
        assert_eq!(pins(&dir, &a), ["plan"], "the other conversation's pins");
        let _ = std::fs::remove_dir_all(dir);
    }
}
