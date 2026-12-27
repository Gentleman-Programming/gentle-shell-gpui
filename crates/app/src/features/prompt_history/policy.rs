//! The capture preference's file, `<config>/history-capture.json`, shared
//! with the TUI's Customize menu and read for every use, so a toggle applies
//! without a restart. The rules of the value are
//! `gentle_core::prompt_history::policy`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use gentle_core::prompt_history::policy::{self, Policy, Preference, Resolution, Source};

/// What decides capture right now: the environment value, else this
/// file. The variable is read from the environment the backend runs with,
/// as the extension reads the environment of the process that runs it.
pub(super) fn resolve(config: &Path) -> Resolution {
    let environment = pi_rpc::backend().env(policy::ENV);
    resolve_with(config, environment.as_deref())
}

/// The same for the history panel, after the leading copy has been made
/// to say what it does: the one read that copies.
pub(super) fn resolve_for_panel(config: &Path) -> Resolution {
    let environment = pi_rpc::backend().env(policy::ENV);
    sync_with(config, leading_config().as_deref(), environment.as_deref())
}

/// Where the leading copy of the preference lives, `~/.pi/gentle-ai` on
/// this computer whatever folder the Shell's config is in.
fn leading_config() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".pi").join("gentle-ai"))
}

/// The same with the leading folder given: when `leading` has a sound
/// preference, `config`'s copy is made to say the same before it is read.
/// A missing or damaged leading file leaves the copy as it is, a copy
/// nobody can use is never rewritten, and a copy that fails is not
/// reported: the read goes on with what the copy says.
pub(super) fn sync_with(
    config: &Path,
    leading: Option<&Path>,
    environment: Option<&str>,
) -> Resolution {
    if let Some(leading) = leading {
        let from = resolve_with(leading, None);
        if from.source != Source::Default && !from.malformed {
            let to = resolve_with(config, None);
            if !to.malformed && to.preference != from.preference {
                let _ = super::replace_private(
                    &config.join(policy::FILE),
                    &policy::serialize_preference(from.preference),
                );
            }
        }
    }
    resolve_with(config, environment)
}

/// The same with the environment value given, for the tests.
pub(super) fn resolve_with(config: &Path, environment: Option<&str>) -> Resolution {
    let text = fs::read_to_string(config.join(policy::FILE));
    let file = match &text {
        Ok(text) => Preference::Text(text),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Preference::Missing,
        Err(_) => Preference::Unreadable,
    };
    policy::resolve(environment, file)
}

/// Save the preference, as the TUI's Customize does: through a temporary
/// file next to it that takes its place by a rename, for this user alone.
/// A malformed or unreadable preference is reported and never rewritten:
/// fix or remove the file by hand.
#[cfg(test)]
pub(super) fn write(config: &Path, choice: Policy) -> io::Result<()> {
    if resolve_with(config, None).malformed {
        return Err(io::Error::other(format!(
            "{} is malformed or unreadable; it is left as it is",
            config.join(policy::FILE).display()
        )));
    }
    super::replace_private(
        &config.join(policy::FILE),
        &policy::serialize_preference(choice),
    )
}
/// Save the preference in `config` and then in every folder of `others`,
/// once each: the launcher keeps one copy and the extension's own rule
/// another, and the switch must leave them saying the same thing. A file
/// that is missing is created; a malformed or unreadable one in any of the
/// folders is reported first and nothing is written anywhere.
pub(super) fn write_everywhere(
    config: &Path,
    others: &[PathBuf],
    choice: Policy,
) -> io::Result<()> {
    let mut folders: Vec<&Path> = vec![config];
    for other in others {
        if !folders.contains(&other.as_path()) {
            folders.push(other);
        }
    }
    for folder in &folders {
        if resolve_with(folder, None).malformed {
            return Err(io::Error::other(format!(
                "{} is malformed or unreadable; it is left as it is",
                folder.join(policy::FILE).display()
            )));
        }
    }
    for folder in folders {
        super::replace_private(
            &folder.join(policy::FILE),
            &policy::serialize_preference(choice),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::sync_with;
    use super::*;
    use gentle_core::prompt_history::policy::{Policy, Source};
    use std::path::PathBuf;

    fn config(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("gs-history-policy-{name}-{}", std::process::id()))
    }

    #[test]
    fn the_switch_writes_the_preference_in_every_folder() {
        let base = config("everywhere");
        let _ = fs::remove_dir_all(&base);
        let launcher = base.join("gentle-ai");
        let extension = base.join("pi-gentle-ai");
        fs::create_dir_all(&launcher).unwrap();

        write_everywhere(&launcher, std::slice::from_ref(&extension), Policy::On).unwrap();

        assert_eq!(
            fs::read_to_string(launcher.join(policy::FILE)).unwrap(),
            policy::serialize_preference(Policy::On)
        );
        assert_eq!(
            fs::read_to_string(extension.join(policy::FILE)).unwrap(),
            policy::serialize_preference(Policy::On),
            "the other folder, created when missing, says the same"
        );
        write_everywhere(&launcher, std::slice::from_ref(&extension), Policy::Off).unwrap();
        assert_eq!(
            fs::read_to_string(extension.join(policy::FILE)).unwrap(),
            policy::serialize_preference(Policy::Off)
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_malformed_file_in_any_folder_keeps_every_file_as_it_was() {
        let base = config("everywhere-malformed");
        let _ = fs::remove_dir_all(&base);
        let launcher = base.join("gentle-ai");
        let extension = base.join("pi-gentle-ai");
        fs::create_dir_all(&launcher).unwrap();
        fs::create_dir_all(&extension).unwrap();
        write(&launcher, Policy::Off).unwrap();
        fs::write(extension.join(policy::FILE), "{not the preference").unwrap();

        let error =
            write_everywhere(&launcher, std::slice::from_ref(&extension), Policy::On).unwrap_err();

        assert!(
            error.to_string().contains(&extension.display().to_string()),
            "{error}"
        );
        assert_eq!(
            fs::read_to_string(launcher.join(policy::FILE)).unwrap(),
            policy::serialize_preference(Policy::Off),
            "the sound file is not changed"
        );
        assert_eq!(
            fs::read_to_string(extension.join(policy::FILE)).unwrap(),
            "{not the preference",
            "the malformed file is not rewritten"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn one_folder_named_twice_is_written_once() {
        let base = config("everywhere-same");
        let _ = fs::remove_dir_all(&base);
        let launcher = base.join("gentle-ai");
        fs::create_dir_all(&launcher).unwrap();

        write_everywhere(&launcher, std::slice::from_ref(&launcher), Policy::On).unwrap();

        assert_eq!(
            fs::read_dir(&launcher).unwrap().count(),
            1,
            "one file, no temporary left"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_missing_preference_is_off_by_default() {
        let dir = config("missing");
        let _ = fs::remove_dir_all(&dir);
        let resolution = resolve_with(&dir, None);
        assert!(!resolution.enabled);
        assert_eq!(resolution.source, Source::Default);
        assert!(!resolution.malformed);
    }

    #[test]
    fn a_saved_preference_decides_unless_the_environment_overrides_it() {
        let dir = config("saved");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(policy::FILE),
            policy::serialize_preference(Policy::On),
        )
        .unwrap();
        assert!(resolve_with(&dir, None).enabled);
        let overridden = resolve_with(&dir, Some("0"));
        assert!(!overridden.enabled);
        assert_eq!(overridden.source, Source::Environment);
        assert_eq!(
            overridden.preference,
            Policy::On,
            "the file is still reported"
        );
        fs::write(
            dir.join(policy::FILE),
            policy::serialize_preference(Policy::Off),
        )
        .unwrap();
        assert!(!resolve_with(&dir, None).enabled);
        fs::remove_dir_all(&dir).unwrap();
    }

    fn synced(name: &str, leading: Option<&str>, copy: &str) -> (bool, String, usize) {
        let base = config(&format!("sync-{name}"));
        let _ = fs::remove_dir_all(&base);
        let from = base.join("leading");
        let to = base.join("copy");
        fs::create_dir_all(&to).unwrap();
        fs::write(to.join(policy::FILE), copy).unwrap();
        let leading = leading.map(|text| {
            fs::create_dir_all(&from).unwrap();
            fs::write(from.join(policy::FILE), text).unwrap();
            from.as_path()
        });

        let resolution = sync_with(&to, leading, None);

        (
            resolution.enabled,
            fs::read_to_string(to.join(policy::FILE)).unwrap(),
            fs::read_dir(&to).unwrap().count(),
        )
    }

    const OFF_FILE: &str = r#"{"schema":"gentle-pi.history-capture/v1","policy":"off"}"#;

    #[test]
    fn a_leading_preference_on_is_copied_over_an_off_one() {
        let (enabled, text, _) = synced(
            "on",
            Some(&policy::serialize_preference(Policy::On)),
            OFF_FILE,
        );
        assert!(enabled, "the leading file decides");
        assert_eq!(
            text,
            policy::serialize_preference(Policy::On),
            "the copy says what the leading file says"
        );
    }

    #[test]
    fn a_leading_preference_off_is_copied_over_an_on_one() {
        let (enabled, text, _) = synced(
            "off",
            Some(OFF_FILE),
            &policy::serialize_preference(Policy::On),
        );
        assert!(!enabled, "the panel stays closed");
        assert_eq!(
            text,
            policy::serialize_preference(Policy::Off),
            "the copy says what the leading file says"
        );
    }

    #[test]
    fn a_missing_leading_preference_leaves_the_copy_as_it_is() {
        let (enabled, text, _) = synced("missing", None, &policy::serialize_preference(Policy::On));
        assert!(enabled, "the copy answers on its own");
        assert_eq!(
            text,
            policy::serialize_preference(Policy::On),
            "nothing is written"
        );
    }

    #[test]
    fn an_equal_preference_and_a_damaged_copy_are_not_rewritten() {
        let on = policy::serialize_preference(Policy::On);
        assert_eq!(
            synced("equal", Some(&on), &on).2,
            1,
            "a copy that already agrees is left alone: no temporary file"
        );
        let (enabled, text, _) = synced("damaged", Some(&on), "{not the preference");
        assert!(!enabled);
        assert_eq!(
            text, "{not the preference",
            "a damaged copy is never rewritten"
        );
    }

    #[test]
    fn a_read_outside_the_panel_copies_nothing() {
        let base = config("sync-plain");
        let _ = fs::remove_dir_all(&base);
        let from = base.join("leading");
        let to = base.join("copy");
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();
        fs::write(
            from.join(policy::FILE),
            policy::serialize_preference(Policy::On),
        )
        .unwrap();
        fs::write(to.join(policy::FILE), OFF_FILE).unwrap();

        // What compaction and the settings screen read: the copy, as it is.
        let seen = resolve_with(&to, None);

        assert!(!seen.enabled);
        assert_eq!(
            fs::read_to_string(to.join(policy::FILE)).unwrap(),
            OFF_FILE,
            "the leading file is not copied"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_damaged_leading_file_does_not_destroy_a_sound_copy() {
        let base = config("sync-damaged-leading");
        let _ = fs::remove_dir_all(&base);
        let from = base.join("leading");
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join(policy::FILE), "{not the preference").unwrap();
        let to = base.join("copy");
        fs::create_dir_all(&to).unwrap();
        let path = to.join(policy::FILE);
        fs::write(&path, policy::serialize_preference(Policy::On)).unwrap();
        let before = fs::read(&path).unwrap();

        let seen = sync_with(&to, Some(from.as_path()), None);

        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "a sound copy is not rewritten from a file nobody can use"
        );
        assert!(seen.enabled, "the copy still decides");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_unreadable_leading_file_does_not_destroy_a_sound_copy() {
        let base = config("sync-unreadable-leading");
        let _ = fs::remove_dir_all(&base);
        // A folder where the file should be: it cannot be read as a file.
        let from = base.join("leading");
        fs::create_dir_all(from.join(policy::FILE)).unwrap();
        let to = base.join("copy");
        fs::create_dir_all(&to).unwrap();
        let path = to.join(policy::FILE);
        fs::write(&path, policy::serialize_preference(Policy::On)).unwrap();
        let before = fs::read(&path).unwrap();

        let seen = sync_with(&to, Some(from.as_path()), None);

        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "a sound copy is left as it is"
        );
        assert!(seen.enabled, "the copy still decides");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_read_fails_closed_as_malformed() {
        let dir = config("unreadable");
        fs::create_dir_all(dir.join(policy::FILE)).unwrap();
        let resolution = resolve_with(&dir, None);
        assert!(!resolution.enabled);
        assert!(resolution.malformed);
        assert_eq!(resolution.source, Source::File);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saving_writes_the_preference_the_tuis_way() {
        let dir = config("saved-by-switch");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(policy::FILE);

        write(&dir, Policy::On).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            policy::serialize_preference(Policy::On)
        );
        assert!(resolve_with(&dir, None).enabled);
        #[cfg(unix)]
        assert_mode_600(&path);

        write(&dir, Policy::Off).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            policy::serialize_preference(Policy::Off)
        );
        assert!(!resolve_with(&dir, None).enabled);
        #[cfg(unix)]
        assert_mode_600(&path);

        let mut left: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            vec![policy::FILE.to_string()],
            "the temporary file took the name of the preference; none is left"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saving_creates_a_missing_preference_folder() {
        let base = config("fresh");
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("gentle-ai");
        write(&dir, Policy::On).unwrap();
        assert!(resolve_with(&dir, None).enabled);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_malformed_preference_is_reported_and_never_rewritten() {
        let dir = config("malformed");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(policy::FILE);
        fs::write(&path, "{not the preference").unwrap();
        let before = fs::read(&path).unwrap();

        let error = write(&dir, Policy::On).unwrap_err();

        assert!(error.to_string().contains(policy::FILE), "{error}");
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "the file is left as it is"
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    fn assert_mode_600(path: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
