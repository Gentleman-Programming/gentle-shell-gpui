//! The persistent prompt history: the store the Gentle Shell TUI's
//! prompt-history extension reads and writes. The app remembers a prompt
//! when it is sent and lists the store in the composer's history panel;
//! whether anything is remembered follows the preference the TUI's
//! Customize honors. The pure rules are `gentle_core::prompt_history`; this
//! feature owns the files, off the UI thread.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::prompt_history::policy::{Policy, Resolution};
use gentle_core::prompt_history::selector::Scope;

use gpui_kit::*;
pub use load::{Deleted, Loaded};

mod init;
mod load;
mod policy;
mod roots;
mod store;

/// Remember a prompt just sent from `cwd`, when capture is on. The
/// preference is read in the job the submit starts, before anything else
/// runs: nothing is read before the prompt is sent. A failure is dropped:
/// nothing of a capture may disturb the conversation.
pub fn capture(cwd: PathBuf, text: String, cx: &App) {
    cx.background_executor()
        .spawn(async move { store::capture(&cwd, &text) })
        .detach();
}

/// The capture preference as it stands, read from its file on every call:
/// the settings screen shows what the next prompt will do, and a change
/// made in the TUI shows on the next draw. It reads a file and the
/// environment; the caller keeps it off the UI thread.
pub fn setting() -> Resolution {
    policy::resolve(&roots::resolve().config)
}

/// The same for the history panel, after the leading copy of the
/// preference, `~/.pi/gentle-ai/history-capture.json`, has been copied
/// into the folder the panel reads.
pub fn panel_setting() -> Resolution {
    policy::resolve_for_panel(&roots::resolve().config)
}

/// The preference's file, to name it when it cannot be used.
pub fn preference_file() -> PathBuf {
    roots::resolve()
        .config
        .join(gentle_core::prompt_history::policy::FILE)
}

/// The notice that says why `/history` stays closed, as the TUI's extension
/// puts it: the environment value first, then a file nobody can use, then
/// the preference itself. `None` while capture is on.
pub fn capture_notice_key(setting: &Resolution) -> Option<&'static str> {
    if setting.enabled {
        return None;
    }
    Some(if setting.environment_override == Some(Policy::Off) {
        "session.history_panel.capture_off_env"
    } else if setting.malformed {
        "session.history_panel.capture_off_malformed"
    } else {
        "session.history_panel.capture_off"
    })
}

/// Turn capture on or off and save it, as the TUI's Customize does, in
/// every folder the preference is read from: the launcher's config and
/// where the extension's own rule keeps it. A missing file is created; a
/// malformed or unreadable one in either is left as it is, nothing is
/// written, and the error names the file to fix or remove.
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let choice = if enabled { Policy::On } else { Policy::Off };
    policy::write_everywhere(
        &roots::resolve().config,
        &[roots::extension_config()],
        choice,
    )
}

/// The prompts a scope lists, drained from the store; it reads files, so/// the caller keeps it off the UI thread.
pub fn drain(scope: Scope, cwd: &Path) -> Loaded {
    load::drain(scope, cwd)
}

/// Delete a prompt from the scope: every copy leaves the store and a
/// tombstone keeps it out. Reads and rewrites files: keep it off the UI
/// thread.
pub fn delete(scope: Scope, cwd: &Path, text: &str) -> Deleted {
    load::delete(scope, cwd, text)
}

/// Move a hide list nobody can trust (`hidden.json`) out of the way, under
/// `hidden.json.corrupt-<ms>` beside it: a rename, so it touches the disk.
pub fn discard_hide_list(file: &Path) -> io::Result<PathBuf> {
    load::discard_hide_list(file)
}

/// Compact the store of `cwd` in the background, as the extension does when
/// a session of that folder ends. The task ends once the files are written.
pub fn collect_garbage(cwd: PathBuf, cx: &App) -> Task<()> {
    cx.background_executor().spawn(async move {
        load::compact(&cwd);
    })
}

/// Milliseconds since the epoch, as the extension's `Date.now()`.
pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Numbers the temporary files, so that two writes in the same millisecond
/// never share one.
static TEMPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The name of the temporary file a write to `target` goes through: never
/// another write's.
fn temp_name(target: &Path) -> std::ffi::OsString {
    let mut temp = target.as_os_str().to_owned();
    temp.push(format!(
        ".tmp-{}-{}-{}",
        std::process::id(),
        now_ms(),
        TEMPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ));
    temp
}

/// Replace a file's content whole, for this user alone: the new content
/// goes to a temporary file next to it and takes its place by a rename,
/// so a reader sees the old content or the new one, never a half.
pub(super) fn replace_private(target: &Path, text: &str) -> io::Result<()> {
    let temp = temp_name(target);
    let result = write_new_private(Path::new(&temp), text.as_bytes())
        .and_then(|()| std::fs::rename(&temp, target));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Write a new file whole, for this user alone: through a temporary file
/// next to it, so a reader sees the old content or the new one.
pub(super) fn write_new_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        store::create_private_dir(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use gentle_core::prompt_history::policy::{Policy, Resolution, Source};

    use super::capture_notice_key;

    const OFF_ENV: &str = "session.history_panel.capture_off_env";
    const OFF_FILE: &str = "session.history_panel.capture_off_malformed";
    const OFF: &str = "session.history_panel.capture_off";

    fn resolution(
        enabled: bool,
        environment_override: Option<Policy>,
        malformed: bool,
    ) -> Resolution {
        Resolution {
            enabled,
            source: Source::Default,
            preference: if enabled { Policy::On } else { Policy::Off },
            environment_override,
            malformed,
        }
    }

    #[test]
    fn a_disabled_history_names_its_cause_in_the_extensions_order() {
        // The variable wins, even over a file nobody can use.
        assert_eq!(
            capture_notice_key(&resolution(false, Some(Policy::Off), true)),
            Some(OFF_ENV)
        );
        assert_eq!(
            capture_notice_key(&resolution(false, None, true)),
            Some(OFF_FILE),
            "an invalid or unreadable preference names its file"
        );
        assert_eq!(
            capture_notice_key(&resolution(false, None, false)),
            Some(OFF),
            "otherwise the preference is off"
        );
    }

    #[test]
    fn an_enabled_history_opens_without_a_notice() {
        assert_eq!(
            capture_notice_key(&resolution(true, Some(Policy::On), true)),
            None
        );
        assert_eq!(capture_notice_key(&resolution(true, None, false)), None);
    }
}
