//! The capture preference's file, `<config>/history-capture.json`, shared
//! with the TUI's Customize menu and read for every use, so a toggle applies
//! without a restart. The rules of the value are
//! `gentle_core::prompt_history::policy`.

use std::fs;
use std::io;
use std::path::Path;

use gentle_core::prompt_history::policy::{self, Preference, Resolution};

/// What decides capture right now: the environment value, else this file.
pub(super) fn resolve(config: &Path) -> Resolution {
    let environment = std::env::var(policy::ENV).ok();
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
}
