//! Dictation: the host turns speech into text for this machine's composer
//! and for the phone. Its settings live owner-only in
//! `<state>/dictation.json`, changed only by this machine's own clients
//! (`dictation` in `pi_rpc::remote::relay`), because the model runs here.
//! [`supervisor::Dictation`] keeps them, the model's worker and the
//! downloads it needs (`<state>/dictation/`).

pub mod catalog;
pub mod fetch;
mod ffi;
pub mod supervisor;
pub mod worker;

use std::path::Path;

use anyhow::Result;
use pi_rpc::remote::dictation::DictationSettings;
use serde_json::Value;

/// The file the settings are kept in, in the server's state folder.
const FILE: &str = "dictation.json";

/// What `state` keeps: the defaults when nothing is kept, and a damaged
/// field its default. A file that is there but can't be read is an error,
/// saying why: changing the settings then would overwrite them all.
pub fn load(state: &Path) -> Result<DictationSettings, String> {
    let path = state.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let saved = serde_json::from_str::<Value>(&text).ok();
            Ok(DictationSettings::from_saved(saved.as_ref()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(DictationSettings::default())
        }
        Err(error) => Err(format!("could not read {}: {error}", path.display())),
    }
}

/// Keep these settings, owner-only.
pub fn save(state: &Path, settings: &DictationSettings) -> Result<()> {
    crate::saved::write_private(&state.join(FILE), &settings.to_json().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_rpc::remote::dictation::UnloadAfter;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gss-dictation-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn nothing_kept_means_the_defaults_and_what_is_saved_is_read_back() {
        let state = scratch("kept");
        assert_eq!(load(&state), Ok(DictationSettings::default()));
        let settings = DictationSettings {
            unload_after: UnloadAfter::Min15,
            language: Some("es".into()),
            ..DictationSettings::default()
        };
        save(&state, &settings).unwrap();
        assert_eq!(load(&state), Ok(settings));
        std::fs::remove_dir_all(&state).unwrap();
    }

    #[test]
    fn a_damaged_file_reads_as_the_defaults() {
        let state = scratch("damaged");
        std::fs::write(state.join(FILE), "{ not json").unwrap();
        assert_eq!(load(&state), Ok(DictationSettings::default()));
        std::fs::remove_dir_all(&state).unwrap();
    }

    /// A file there that can't be read is not "nothing kept": reading it
    /// says why, so nobody saves defaults over it.
    #[test]
    fn a_file_that_cannot_be_read_is_an_error_not_the_defaults() {
        let state = scratch("unreadable");
        std::fs::create_dir_all(state.join(FILE)).unwrap();
        let error = load(&state).unwrap_err();
        assert!(
            error.starts_with(&format!("could not read {}", state.join(FILE).display())),
            "{error}"
        );
        std::fs::remove_dir_all(&state).unwrap();
    }
}
