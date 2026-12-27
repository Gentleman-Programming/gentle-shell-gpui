//! The capture preference's file, `<config>/history-capture.json`, shared
//! with the TUI's Customize menu and read for every use, so a toggle applies
//! without a restart. The rules of the value are
//! `gentle_core::prompt_history::policy`.

use std::fs;
use std::io;
use std::path::Path;

use gentle_core::prompt_history::policy::{self, Policy, Preference, Resolution};

/// What decides capture right now: the environment value, else this file. The
/// variable is read from the environment the backend runs with, as the
/// extension reads the environment of the process that runs it.
pub(super) fn resolve(config: &Path) -> Resolution {
    let environment = pi_rpc::backend().env(policy::ENV);
    resolve_with(config, environment.as_deref())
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

#[cfg(test)]
mod tests {
    use super::*;
    use gentle_core::prompt_history::policy::{Policy, Source};
    use std::path::PathBuf;

    fn config(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("gs-history-policy-{name}-{}", std::process::id()))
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
