//! The devices a host accepts: `devices.json` in the host's directory, a JSON
//! array of [`Device`]. One entry per key. The host's [`super::Host`]
//! serializes every change.

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FILE: &str = "devices.json";

/// A device paired with this host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// The name the device gave when it paired.
    pub name: String,
    /// Its public key, in [`super::Identity::public_key`]'s text form.
    pub key: String,
    /// When it was added, in seconds since the Unix epoch.
    pub added: u64,
}

pub(super) fn list(dir: &Path) -> Result<Vec<Device>> {
    let path = dir.join(FILE);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("{} is not a device list", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
    }
}

/// Add `device` unless its key is already listed.
pub(super) fn add(dir: &Path, device: Device) -> Result<()> {
    let mut devices = list(dir)?;
    if devices.iter().any(|known| known.key == device.key) {
        return Ok(());
    }
    devices.push(device);
    write(dir, &devices)
}

/// Remove the device with `key`; `false` when none has it.
pub(super) fn remove(dir: &Path, key: &str) -> Result<bool> {
    let mut devices = list(dir)?;
    let before = devices.len();
    devices.retain(|device| device.key != key);
    if devices.len() == before {
        return Ok(false);
    }
    write(dir, &devices)?;
    Ok(true)
}

fn write(dir: &Path, devices: &[Device]) -> Result<()> {
    let mut text = serde_json::to_vec_pretty(devices)?;
    text.push(b'\n');
    super::write_private(dir, FILE, &text)
        .with_context(|| format!("could not write {}", dir.join(FILE).display()))
}
