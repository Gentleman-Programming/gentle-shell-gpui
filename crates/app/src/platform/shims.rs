//! The small commands agents (and the user's terminal) get on PATH to reach
//! the running app: `gentle-open <url>` shows a page in the in-app browser,
//! `gentle-browser …` drives pages there, `gentle-device …` opens and lists
//! simulators and emulators in the device panel, `gentle-screen …` launches
//! desktop apps and looks at and uses their windows, `gentle-secret …` asks
//! the user for a secret in a masked dialog (for extensions, not agents: its
//! answer is the secret).
//!
//! They are generated shims next to the app, not more binaries: each runs
//! `gentle-shell-gpui` with a flag (`--open-url`, `--browser`, `--device`,
//! `--screen`, `--secret`); all but `gentle-screen` hand the request to the
//! running app through the single-instance server.

use std::path::{Path, PathBuf};

/// A fallback only for local PTYs, never part of the agents' toolchain.
pub(crate) fn terminal_bin() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("terminal").join("bin"))
}

pub fn install() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Some(bin) = terminal_bin() {
        let name = if cfg!(windows) { "gsd.cmd" } else { "gsd" };
        let _ = super::gsd::write_terminal_shim(&bin.join(name), &exe);
    }

    // The following commands, unlike gsd, are on every agent child's PATH.
    let Some(dir) = shim_dir() else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    for (name, flag) in [
        ("gentle-open", "--open-url"),
        ("gentle-browser", "--browser"),
        ("gentle-device", "--device"),
        ("gentle-screen", "--screen"),
        ("gentle-secret", "--secret"),
    ] {
        let (file, body) = shim(&exe, name, flag);
        let path = dir.join(file);
        if std::fs::read_to_string(&path).ok().as_deref() == Some(body.as_str()) {
            continue;
        }
        if std::fs::write(&path, &body).is_ok() {
            make_executable(&path);
        }
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
}

/// Windows runs the `.cmd` shim as is.
#[cfg(not(unix))]
fn make_executable(_: &Path) {}

fn shim_dir() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join("toolchain").join("bin"))
}

#[cfg(unix)]
fn shim(exe: &Path, name: &str, flag: &str) -> (String, String) {
    let exe = exe.to_string_lossy().replace('\'', "'\\''");
    (
        name.to_string(),
        format!("#!/bin/sh\nexec '{exe}' {flag} \"$@\"\n"),
    )
}

#[cfg(windows)]
fn shim(exe: &Path, name: &str, flag: &str) -> (String, String) {
    // `%` would be expanded by cmd.exe; the exe path is the only place it can
    // appear here.
    let exe = exe.to_string_lossy().replace('%', "%%");
    (
        format!("{name}.cmd"),
        format!("@echo off\r\n\"{exe}\" {flag} %*\r\n"),
    )
}
