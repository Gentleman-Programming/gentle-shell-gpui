//! Dictation: the host turns speech into text for this machine's composer
//! and for the phone. Its settings live owner-only in
//! `<state>/dictation.json`, changed only by this machine's own clients
//! (`dictation` in `pi_rpc::remote::relay`), because the model runs here.

pub mod catalog;
pub mod fetch;
mod ffi;
pub mod worker;

use std::path::Path;

use anyhow::Result;
use pi_rpc::remote::dictation::DictationSettings;
use serde_json::Value;

/// The file the settings are kept in, in the server's state folder.
const FILE: &str = "dictation.json";

/// What `state` keeps; the defaults when nothing readable is kept.
pub fn load(state: &Path) -> DictationSettings {
    let saved = std::fs::read_to_string(state.join(FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    DictationSettings::from_saved(saved.as_ref())
}

/// Keep these settings, owner-only.
pub fn save(state: &Path, settings: &DictationSettings) -> Result<()> {
    crate::saved::write_private(&state.join(FILE), &settings.to_json().to_string())
}

/// Apply a client's `change` to what `state` keeps and keep the result.
/// An invalid change keeps nothing and says why.
pub fn change(state: &Path, change: &Value) -> Result<DictationSettings, String> {
    let settings = DictationSettings::merged(&load(state), change)?;
    save(state, &settings).map_err(|error| format!("{error:#}"))?;
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_rpc::remote::dictation::{Device, UnloadAfter};
    use serde_json::json;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gss-dictation-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn nothing_kept_means_the_defaults_and_a_change_is_kept() {
        let state = scratch("kept");
        assert_eq!(load(&state), DictationSettings::default());
        let changed = change(
            &state,
            &json!({"unloadAfter": "15m", "device": {"kind": "cpu", "threads": 4}}),
        )
        .unwrap();
        assert_eq!(changed.unload_after, UnloadAfter::Min15);
        assert_eq!(load(&state), changed);
        let again = change(&state, &json!({"language": "es"})).unwrap();
        assert_eq!(again.device, Device::Cpu(Some(4)));
        assert_eq!(load(&state).language.as_deref(), Some("es"));
        std::fs::remove_dir_all(&state).unwrap();
    }

    #[test]
    fn an_invalid_change_keeps_what_was_kept() {
        let state = scratch("invalid");
        change(&state, &json!({"unloadAfter": "1h"})).unwrap();
        let before = std::fs::read_to_string(state.join(FILE)).unwrap();
        assert_eq!(
            change(&state, &json!({"unloadAfter": "1h", "style": "pretty"})),
            Err("style must be verbatim or clean".to_string())
        );
        assert_eq!(std::fs::read_to_string(state.join(FILE)).unwrap(), before);
        std::fs::remove_dir_all(&state).unwrap();
    }

    #[test]
    fn a_damaged_file_reads_as_the_defaults() {
        let state = scratch("damaged");
        std::fs::write(state.join(FILE), "{ not json").unwrap();
        assert_eq!(load(&state), DictationSettings::default());
        std::fs::remove_dir_all(&state).unwrap();
    }
}
