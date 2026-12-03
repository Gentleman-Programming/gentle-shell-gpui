//! Persistent opt-in discovery settings. No passwords, tokens or SSH keys.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Remote, Source, configured_sources};

const KEY: &str = "discovery";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Config {
    pub enabled: bool,
    pub automatic_local: bool,
    pub bin: PathBuf,
    pub cli: PathBuf,
    pub node: Option<PathBuf>,
    pub remotes: Vec<Remote>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            automatic_local: true,
            bin: PathBuf::new(),
            cli: PathBuf::new(),
            node: None,
            remotes: Vec::new(),
        }
    }
}

impl Config {
    /// Old helper paths are accepted on disk for migration only. Machine IDs,
    /// SSH destinations, authentication and the discovery opt-in survive.
    pub(super) fn into_automatic(mut self) -> Self {
        self.automatic_local = true;
        self.bin.clear();
        self.cli.clear();
        self.node = None;
        for remote in &mut self.remotes {
            remote.cli.clear();
            remote.node = None;
        }
        self
    }

    pub fn sources(&self) -> Result<Vec<Source>, String> {
        if self.remotes.len() > 32 {
            return Err("At most 32 remote machines are supported".into());
        }
        if !self.enabled {
            return Ok(Vec::new());
        }
        let automatic = self.clone().into_automatic();
        configured_sources(PathBuf::new(), PathBuf::new(), &automatic.remotes, true)
    }
}

fn path() -> Result<PathBuf, String> {
    crate::shared::data_dir::app()
        .map(|dir| dir.join("external-discovery.json"))
        .ok_or_else(|| "No app data directory available".into())
}

fn read(path: &Path) -> Result<Option<Config>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let value = value.get(KEY).ok_or("Missing discovery configuration")?;
    serde_json::from_value::<Config>(value.clone())
        .map(|config| Some(config.into_automatic()))
        .map_err(|e| e.to_string())
}

fn write(path: &Path, config: &Config) -> Result<(), String> {
    config.sources()?;
    let value = serde_json::to_value(config.clone().into_automatic()).map_err(|e| e.to_string())?;
    crate::shared::themes::write_key(path, KEY, value).map_err(|e| e.to_string())
}

pub(super) fn save(config: &Config) -> Result<(), String> {
    write(&path()?, config)
}

/// The explicitly saved settings win. Environment variables only seed an
/// unsaved installation; opening the view alone does not persist or enable it.
pub(super) fn load() -> Result<Config, String> {
    if let Some(saved) = path().and_then(|path| read(&path))? {
        return Ok(saved);
    }
    let remotes = match std::env::var("GENTLE_BRIDGE_DISCOVERY_REMOTES") {
        Ok(value) => serde_json::from_str(&value).map_err(|_| "Invalid remote machines JSON")?,
        Err(std::env::VarError::NotPresent) => Vec::new(),
        Err(_) => return Err("Invalid remote machines environment".into()),
    };
    Ok(Config {
        enabled: true,
        remotes,
        ..Config::default()
    }.into_automatic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_configuration_round_trips_without_starting_sources() {
        let dir = std::env::temp_dir().join(format!(
            "gentle-discovery-config-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("external-discovery.json");
        let config = Config {
            remotes: vec![Remote {
                id: "linux".into(),
                host: "ssh-alias".into(),
                cli: "/bridge/src/cli.ts".into(),
                node: None,
                password_auth: false,
                remember_password: false,
            }],
            ..Config::default()
        };
        assert!(read(&path).unwrap().is_none());
        write(&path, &config).unwrap();
        assert_eq!(read(&path).unwrap(), Some(config.clone().into_automatic()));
        assert!(config.sources().unwrap().is_empty());
        let changed = Config { remotes: Vec::new(), ..config };
        write(&path, &changed).unwrap();
        assert_eq!(read(&path).unwrap(), Some(changed));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn automatic_local_needs_no_paths_and_disabled_config_stays_off() {
        let config = Config {
            enabled: true,
            automatic_local: true,
            ..Config::default()
        };
        let sources = config.sources().unwrap();
        assert_eq!(sources.len(), 1);
        assert!(sources[0].automatic);
        assert_eq!(sources[0].id(), "local");
        let disabled = Config { enabled: false, ..config };
        assert!(disabled.sources().unwrap().is_empty());
    }

    #[test]
    fn automatic_remote_ignores_legacy_paths() {
        let mut config = Config {
            enabled: true,
            automatic_local: true,
            remotes: vec![Remote {
                id: "remote-linux".into(),
                host: "javiomarchi".into(),
                cli: String::new(),
                node: None,
                password_auth: false,
                remember_password: false,
            }],
            ..Config::default()
        };
        let sources = config.sources().unwrap();
        assert_eq!(sources.len(), 2);
        assert!(sources.iter().all(|source| source.automatic));
        assert_eq!(sources[1].id(), "remote-linux");
        config.remotes[0].cli = "/legacy/src/cli.ts".into();
        config.remotes[0].node = Some("/legacy/node".into());
        config.automatic_local = false;
        config.bin = "obsolete-helper".into();
        config.cli = "obsolete-cli".into();
        config.node = Some("obsolete-node".into());
        let sources = config.sources().unwrap();
        assert!(sources.iter().all(|source| source.automatic));
        assert_eq!(sources[1].id(), "remote-linux");
        let migrated = config.into_automatic();
        assert!(migrated.automatic_local);
        assert!(migrated.bin.as_os_str().is_empty());
        assert!(migrated.cli.as_os_str().is_empty());
        assert!(migrated.node.is_none());
        assert_eq!(migrated.remotes[0].host, "javiomarchi");
        assert!(migrated.remotes[0].cli.is_empty());
        assert!(migrated.remotes[0].node.is_none());
    }

    #[test]
    fn password_mode_requires_direct_destination_and_never_serializes_secret() {
        let mut config = Config {
            enabled: true,
            automatic_local: true,
            remotes: vec![Remote {
                id: "remote".into(),
                host: "user@host".into(),
                cli: String::new(),
                node: None,
                password_auth: true,
                remember_password: true,
            }],
            ..Config::default()
        };
        let sources = config.sources().unwrap();
        assert!(sources[1].password_mode());
        assert!(sources[1].password.is_none());
        let encoded = serde_json::to_value(&config).unwrap();
        let remote = encoded["remotes"][0].as_object().unwrap();
        assert_eq!(remote["password_auth"], true);
        assert_eq!(remote["remember_password"], true);
        assert!(!remote.contains_key("password"));

        let mut duplicate = config.remotes[0].clone();
        duplicate.id = "duplicate".into();
        config.remotes.push(duplicate);
        assert!(config.sources().is_err());
        config.remotes.pop();
        config.remotes[0].host = "alias".into();
        assert!(config.sources().is_err());
    }

    #[test]
    fn saved_legacy_configuration_migrates_without_losing_authentication() {
        let dir = std::env::temp_dir().join(format!(
            "gentle-discovery-migration-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("external-discovery.json");
        let legacy = serde_json::json!({"discovery": {
            "enabled": true, "automatic_local": false, "bin": "old-helper",
            "cli": "old-cli", "node": "old-node",
            "remotes": [
                {"id":"linux","host":"javiomarchi","cli":"/old/cli.ts","node":"/old/node"},
                {"id":"password","host":"user@host","password_auth":true,"remember_password":true}
            ]
        }});
        std::fs::write(&path, legacy.to_string()).unwrap();
        let migrated = read(&path).unwrap().unwrap();
        assert!(migrated.enabled && migrated.automatic_local);
        assert!(migrated.sources().unwrap().iter().all(|source| source.automatic));
        assert_eq!(migrated.remotes[0].id, "linux");
        assert_eq!(migrated.remotes[0].host, "javiomarchi");
        assert!(migrated.remotes[0].cli.is_empty());
        assert!(migrated.remotes[1].password_auth && migrated.remotes[1].remember_password);
        write(&path, &migrated).unwrap();
        assert_eq!(read(&path).unwrap(), Some(migrated));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
