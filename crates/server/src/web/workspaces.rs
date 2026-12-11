//! The phone's read-only projection of the host desktop workspace catalog.

use std::io::ErrorKind;
use std::path::PathBuf;
use std::{env, fs};

use serde_json::{Value, json};

use super::Answer;

const UNAVAILABLE: &str = "workspace catalog is unavailable";

fn desktop_dir() -> Option<PathBuf> {
    let var = |name| env::var_os(name).filter(|value| !value.is_empty());
    if let Some(dir) = var("GENTLE_SHELL_GPUI_DATA_DIR") {
        return Some(dir.into());
    }
    // An isolated server must not read the regular desktop's data.
    if var("GENTLE_SHELL_SERVER_DIR").is_some() {
        return None;
    }
    // Same platform data directory as Desktop, not the server's state folder.
    let data = if cfg!(target_os = "macos") {
        env::home_dir()?.join("Library/Application Support")
    } else if cfg!(windows) {
        PathBuf::from(var("APPDATA")?)
    } else {
        match var("XDG_DATA_HOME").map(PathBuf::from) {
            Some(dir) if dir.is_absolute() => dir,
            _ => env::home_dir()?.join(".local/share"),
        }
    };
    Some(data.join("gentle-shell-gpui"))
}

pub(super) fn catalog() -> Answer {
    let unavailable = || (503, UNAVAILABLE.into());
    let path = desktop_dir()
        .ok_or((404, UNAVAILABLE.into()))?
        .join("workspaces.json");
    let bytes = fs::metadata(&path)
        .and_then(|metadata| {
            if !metadata.is_file() {
                return Err(ErrorKind::InvalidData.into());
            }
            fs::read(path)
        })
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => (404, UNAVAILABLE.into()),
            _ => unavailable(),
        })?;
    let saved: Value = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
    let workspaces = saved["workspaces"]
        .as_array()
        .ok_or_else(unavailable)?
        .iter()
        .map(|workspace| {
            let root = workspace["root"].as_str()?;
            let name = workspace["name"].as_str()?;
            let color = color(name, workspace["badge"]["color"].as_str());
            Some(json!({ "root": root, "name": name, "color": color }))
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(unavailable)?;
    Ok(json!({ "workspaces": workspaces }))
}

fn color(name: &str, chosen: Option<&str>) -> &'static str {
    // Keep the order and the name hash in sync with Desktop's BadgeColor.
    const COLORS: [&str; 8] = [
        "accent",
        "info",
        "teal",
        "success",
        "champagne",
        "warning",
        "danger",
        "purple",
    ];
    if let Some(role) = COLORS.into_iter().find(|role| Some(*role) == chosen) {
        return role;
    }
    let hash = name.bytes().fold(5381u32, |hash, byte| {
        hash.wrapping_mul(33) ^ u32::from(byte)
    });
    COLORS[hash as usize % COLORS.len()]
}
