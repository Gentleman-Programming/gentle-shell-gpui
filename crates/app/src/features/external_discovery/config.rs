//! Persistent opt-in discovery settings. No passwords, tokens or SSH keys.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Remote, Source, configured_sources};

const KEY: &str = "discovery";

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Config {
    pub enabled: bool,
    pub automatic_local: bool,
    pub bin: PathBuf,
    pub cli: PathBuf,
    pub node: Option<PathBuf>,
    pub remotes: Vec<Remote>,
}

impl Config {
    pub fn sources(&self) -> Result<Vec<Source>, String> {
        if self.remotes.len() > 32 {
            return Err("At most 32 remote machines are supported".into());
        }
        if !self.enabled {
            return Ok(Vec::new());
        }
        let mut sources = configured_sources(
            self.bin.clone(),
            self.cli.clone(),
            &self.remotes,
            self.automatic_local,
        )?;
        for source in &mut sources {
            source.node = self.node.clone();
        }
        Ok(sources)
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
    serde_json::from_value(value.clone()).map(Some).map_err(|e| e.to_string())
}

fn write(path: &Path, config: &Config) -> Result<(), String> {
    config.sources()?;
    let value = serde_json::to_value(config).map_err(|e| e.to_string())?;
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
    let bin = std::env::var_os("GENTLE_BRIDGE_DISCOVERY_BIN");
    let automatic_local = bin.as_ref().is_none_or(|v| v.is_empty());
    let cli = std::env::var_os("GENTLE_BRIDGE_CLI");
    let remotes = match std::env::var("GENTLE_BRIDGE_DISCOVERY_REMOTES") {
        Ok(value) => serde_json::from_str(&value).map_err(|_| "Invalid remote machines JSON")?,
        Err(std::env::VarError::NotPresent) => Vec::new(),
        Err(_) => return Err("Invalid remote machines environment".into()),
    };
    Ok(Config {
        enabled: true,
        automatic_local,
        bin: bin.unwrap_or_default().into(),
        cli: cli.unwrap_or_default().into(),
        node: std::env::var_os("GENTLE_BRIDGE_NODE").map(Into::into),
        remotes,
    })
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
        assert_eq!(read(&path).unwrap(), Some(config.clone()));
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
    fn automatic_remote_requires_only_alias_and_keeps_legacy_validation() {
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
        assert!(config.sources().is_err());
        let root = std::env::current_dir().unwrap();
        config.bin = root.join("helper");
        config.cli = root.join("cli.ts");
        let sources = config.sources().unwrap();
        assert!(sources[0].automatic);
        assert!(!sources[1].automatic);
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
    fn enabled_configuration_requires_absolute_local_paths() {
        let config = Config {
            enabled: true,
            bin: "relative".into(),
            ..Config::default()
        };
        assert!(config.sources().is_err());
    }
}
