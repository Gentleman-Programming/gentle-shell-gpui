//! The user's keymap file on disk: `<data>/gentle-shell-gpui/keymap.json`.
//! The app owns it and only creates it when the user runs "Open keymap file"
//! or changes a shortcut in Configuration → Keyboard.
//! Parsing and validation live in `gentle_core::keymap`; the file accepts
//! `//` and `/* */` comments and a comma before a closing bracket (JSONC).

use std::io::Write;
use std::path::{Path, PathBuf};

use gentle_core::keymap::{self, Keymap};

use gpui_kit::{Keystroke, OperatingSystem};

use super::data_dir;

/// `cmd-shift-b ctrl-space f` as the platform shows keys (`⌘⇧B ⌃Space F`).
pub(crate) fn display_keys(keys: &str) -> String {
    let os = if cfg!(target_os = "macos") {
        OperatingSystem::Mac
    } else if cfg!(target_os = "windows") {
        OperatingSystem::Windows
    } else {
        OperatingSystem::Linux
    };
    keys.split_whitespace()
        .map(|stroke| {
            Keystroke::parse_with_os(stroke, os)
                .map(|k| k.display(os).to_string())
                .unwrap_or_else(|_| stroke.to_string())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn path() -> Option<PathBuf> {
    data_dir::app().map(|dir| dir.join("keymap.json"))
}

/// The file's keymap. A missing file is the defaults without an error; an
/// unreadable one is the defaults plus one error.
pub fn load() -> Keymap {
    let Some(path) = path() else {
        return Keymap::default();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => keymap::parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Keymap::default(),
        Err(e) => {
            let mut k = Keymap::default();
            k.errors.push(keymap::Issue {
                index: None,
                message: format!("couldn't read {}: {e}", path.display()),
            });
            k
        }
    }
}

/// The file's path, created with `template()` when missing. An existing file
/// is never touched.
pub fn ensure(template: impl FnOnce() -> String) -> Result<PathBuf, String> {
    let path = path().ok_or("no data folder on this system")?;
    create_if_missing(&path, template)?;
    Ok(path)
}

/// Rewrites the file with `change` applied to its text, creating it with
/// `template()` first when missing. `change` refuses a file it can't parse,
/// and then the file is left as it is.
pub fn edit(
    template: impl FnOnce() -> String,
    change: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(), String> {
    let path = path().ok_or("no data folder on this system")?;
    edit_at(&path, template, change)
}

fn edit_at(
    path: &Path,
    template: impl FnOnce() -> String,
    change: impl FnOnce(&str) -> Result<String, String>,
) -> Result<(), String> {
    create_if_missing(path, template)?;
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
    let changed = change(&text)?;
    if changed != text {
        // Written beside it and renamed over it, so a failed write never
        // leaves the user's file cut short.
        let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&temp, changed)
            .and_then(|()| std::fs::rename(&temp, path))
            .map_err(|e| {
                let _ = std::fs::remove_file(&temp);
                format!("couldn't write {}: {e}", path.display())
            })?;
    }
    Ok(())
}

fn create_if_missing(path: &Path, template: impl FnOnce() -> String) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("couldn't create {}: {e}", dir.display()))?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file
            .write_all(template().as_bytes())
            .map_err(|e| format!("couldn't write {}: {e}", path.display()))?,
        // Someone created it while we looked; never overwrite that.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("couldn't create {}: {e}", path.display())),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{create_if_missing, edit_at};
    use gentle_core::keymap;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gs-keymap-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("keymap.json")
    }

    #[test]
    fn creates_the_template_but_never_overwrites() {
        let file = scratch("create");
        create_if_missing(&file, || keymap::template(Some("ctrl-a"), &[], &[])).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("// "), "{text}");
        assert!(text.contains("\"leader\": \"ctrl-a\""));
        assert!(text.contains("\"bindings\": []"));

        // An existing file keeps every byte.
        std::fs::write(&file, "mine").unwrap();
        create_if_missing(&file, || unreachable!("the file exists")).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");

        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    /// An edit creates a missing file from the template first, rewrites a
    /// file it can parse, and leaves one it can't byte for byte, returning
    /// the reason.
    #[test]
    fn edits_create_rewrite_or_refuse() {
        let file = scratch("edit");
        let change = |text: &str| {
            keymap::edit(
                text,
                "gentle::FocusFiles",
                &keymap::Edit::Change("cmd-e".into()),
                &[],
            )
        };
        edit_at(&file, || keymap::template(Some("ctrl-a"), &[], &[]), change).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("// Gentle Shell GPUI keymap."), "{text}");
        let parsed = keymap::parse(&text);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        assert_eq!(parsed.leader.as_deref(), Some("ctrl-a"));
        assert_eq!(
            parsed
                .bindings
                .iter()
                .map(|b| (b.keys.as_str(), b.action.as_deref()))
                .collect::<Vec<_>>(),
            [("cmd-e", Some("gentle::FocusFiles"))]
        );

        let broken = "{ \"bindings\": [";
        std::fs::write(&file, broken).unwrap();
        assert_eq!(
            edit_at(&file, || unreachable!("the file exists"), change),
            Err("keymap.json: not valid JSON: the file ends too soon (a } or ] is missing); nothing was changed".into())
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);

        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }
}
