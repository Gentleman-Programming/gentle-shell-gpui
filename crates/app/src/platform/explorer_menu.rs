//! "Open with Gentle Shell" in the right-click menu of Windows' File
//! Explorer: on a folder, on the background of an open one and on a drive.
//! It starts this executable with the folder, like `gsd <folder>`; with the
//! app already running, the single-instance server switches its window there.
//!
//! The entries are the user's own (`HKCU\Software\Classes`, no admin rights).
//! The Windows installer writes the same ones (`packaging/windows/installer.iss`)
//! and its uninstaller takes them out; the palette adds and removes them for
//! an app updated in place or run from the zip, which never runs the installer.
//! An isolated copy (`GENTLE_SHELL_GPUI_DATA_DIR`) leaves the account's menu
//! alone: its data folder is its own, `HKCU\Software\Classes` isn't.

use std::path::Path;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RegDeleteTreeW, RegSetKeyValueW,
};
use windows::core::HSTRING;

const CLASSES: &str = r"Software\Classes";

/// The app's key under each place Explorer shows it.
const ENTRIES: [&str; 3] = [
    r"Directory\shell\GentleShell",
    r"Directory\Background\shell\GentleShell",
    r"Drive\shell\GentleShell",
];

/// What Explorer runs, with the folder in place of `%V`. The `\.` names the
/// same folder and keeps the `\` a drive's root ends in (`C:\`) from escaping
/// the closing quote.
fn command(exe: &Path) -> String {
    format!(r#""{}" "%V\.""#, exe.display())
}

/// Palette → Add / Remove "Open with Gentle Shell". `label` is the entry's
/// text, in the interface language.
pub fn run(install: bool, label: &str) -> Result<(), String> {
    if crate::shared::data_dir::overridden() {
        return Err(
            "File Explorer's menu is shared by your whole account, so an isolated copy won't change it; use your installed app"
                .into(),
        );
    }
    if install {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        add(CLASSES, &exe, label)
    } else {
        remove(CLASSES)
    }
}

fn add(classes: &str, exe: &Path, label: &str) -> Result<(), String> {
    for entry in ENTRIES {
        let key = format!(r"{classes}\{entry}");
        // First, so a failure never leaves an entry with nothing to run.
        set(&format!(r"{key}\command"), "", &command(exe))?;
        set(&key, "", label)?;
        set(&key, "Icon", &exe.to_string_lossy())?;
    }
    Ok(())
}

fn remove(classes: &str) -> Result<(), String> {
    ENTRIES
        .iter()
        .try_for_each(|entry| delete(&format!(r"{classes}\{entry}")))
}

/// Write a text value, creating its key; an empty `name` is the key's default.
fn set(key: &str, name: &str, value: &str) -> Result<(), String> {
    let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
    // SAFETY: `data` is a NUL-terminated UTF-16 string that outlives the call,
    // passed with its size in bytes.
    done(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            std::mem::size_of_val(data.as_slice()) as u32,
        )
    })
}

/// Delete `key` and what is under it; one that isn't there is no error.
fn delete(key: &str) -> Result<(), String> {
    // SAFETY: the key's name outlives the call.
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        result => done(result),
    }
}

fn done(result: WIN32_ERROR) -> Result<(), String> {
    result.ok().map_err(|e| e.message())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};
    use windows::Win32::UI::Shell::CommandLineToArgvW;

    /// A key of the test's own in place of `Software\Classes`.
    struct Classes(String);

    impl Classes {
        fn new(name: &str) -> Self {
            let key = format!(
                r"Software\gentle-shell-gpui-test-{name}-{}",
                std::process::id()
            );
            delete(&key).unwrap();
            Self(key)
        }
    }

    impl Drop for Classes {
        fn drop(&mut self) {
            let _ = delete(&self.0);
        }
    }

    fn get(key: &str, name: &str) -> Option<String> {
        let mut data = [0u16; 1024];
        let mut size = std::mem::size_of_val(&data) as u32;
        // SAFETY: `size` is the size in bytes of `data`, which outlives the call.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(key),
                &HSTRING::from(name),
                RRF_RT_REG_SZ,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        result.is_ok().then(|| {
            let text = &data[..size as usize / 2];
            String::from_utf16(text.strip_suffix(&[0]).unwrap_or(text)).unwrap()
        })
    }

    /// `line` taken apart as Windows does it for the program it starts.
    fn arguments(line: &str) -> Vec<String> {
        let mut count = 0;
        // SAFETY: the returned array holds `count` strings until it is freed.
        unsafe {
            let array = CommandLineToArgvW(&HSTRING::from(line), &mut count);
            let list = std::slice::from_raw_parts(array, count as usize)
                .iter()
                .map(|argument| argument.to_string().unwrap())
                .collect();
            LocalFree(Some(HLOCAL(array.cast())));
            list
        }
    }

    /// A folder with spaces and a drive's root, whose `\` would escape a
    /// closing quote right after it, both arrive as one folder.
    #[test]
    fn explorers_folder_reaches_the_app_whole() {
        let scratch = crate::TestDir::new();
        let folder = scratch.0.join("My Project");
        std::fs::create_dir(&folder).unwrap();
        let drive = folder.ancestors().last().unwrap();
        for place in [folder.as_path(), drive] {
            let line = command(Path::new(r"C:\Gentle Shell\gentle-shell-gpui.exe"))
                .replace("%V", place.to_str().unwrap());
            let arguments = arguments(&line);
            assert_eq!(arguments.len(), 2, "{line}");
            assert_eq!(arguments[0], r"C:\Gentle Shell\gentle-shell-gpui.exe");
            assert_eq!(
                dunce::canonicalize(&arguments[1]).ok(),
                dunce::canonicalize(place).ok(),
                "{line}"
            );
        }
    }

    #[test]
    fn entries_come_and_go_without_touching_other_programs() {
        let classes = Classes::new("entries");
        let other = format!(r"{}\Directory\shell\Other", classes.0);
        set(&other, "", "Open with Other").unwrap();

        let old = Path::new(r"C:\Old\gentle-shell-gpui.exe");
        let exe = Path::new(r"C:\Gentle Shell\gentle-shell-gpui.exe");
        add(&classes.0, old, "Open with Gentle Shell").unwrap();
        // Again from another place and in another language: the last one stays.
        add(&classes.0, exe, "Abrir con Gentle Shell").unwrap();
        for entry in ENTRIES {
            let key = format!(r"{}\{entry}", classes.0);
            assert_eq!(get(&key, "").as_deref(), Some("Abrir con Gentle Shell"));
            assert_eq!(get(&key, "Icon").as_deref(), exe.to_str());
            assert_eq!(get(&format!(r"{key}\command"), ""), Some(command(exe)));
        }

        remove(&classes.0).unwrap();
        for entry in ENTRIES {
            let key = format!(r"{}\{entry}", classes.0);
            assert_eq!(get(&key, ""), None);
            assert_eq!(get(&format!(r"{key}\command"), ""), None);
        }
        assert_eq!(get(&other, "").as_deref(), Some("Open with Other"));
        // Nothing left to remove is no error.
        remove(&classes.0).unwrap();
    }

    /// The uninstaller finds the entries the palette added, and the palette
    /// removes the installer's.
    #[test]
    fn the_installer_writes_and_removes_the_same_entries() {
        let script = include_str!("../../../../packaging/windows/installer.iss");
        let command = command(Path::new(r"{app}\gentle-shell-gpui.exe")).replace('"', "\"\"");
        for entry in ENTRIES {
            let key = format!(r"{CLASSES}\{entry}");
            for line in [
                format!(r#"Subkey: "{key}\command"; ValueType: string; ValueData: "{command}""#),
                format!("RemoveExplorerEntry('{key}');"),
            ] {
                assert!(script.contains(&line), "missing in installer.iss: {line}");
            }
        }
    }
}
