//! Blocking upgrade commands, separate from GPUI task orchestration.
//!
//! These preserve the existing launch resolution, process arguments, version
//! verification, and Engram output collection without taking ownership of
//! upgrade state or events.

use std::path::{Path, PathBuf};

use crate::features::setup::EngramUpgrade;

/// How `gentle-shell upgrade` ran, and what the app resolves before and after.
pub(in crate::features::settings) struct ShellUpgrade {
    pub succeeded: bool,
    /// stdout+stderr.
    pub text: String,
    /// The version the launcher ran before the upgrade, when it answered.
    pub before: Option<String>,
    /// The version the launcher the app resolves now runs.
    pub running: Option<String>,
    pub launcher: Option<PathBuf>,
}

/// Install and verify the Gentle Shell version the app will run afterwards.
pub(in crate::features::settings) fn upgrade_shell(cwd: &Path, args: &[&str]) -> ShellUpgrade {
    let spec = match crate::features::backend::shell_spec(cwd) {
        Ok(spec) => spec,
        Err(error) => {
            return ShellUpgrade {
                succeeded: false,
                text: format!("{error:#}"),
                before: None,
                running: None,
                launcher: None,
            };
        }
    };
    // Cached per launcher build, so this usually runs nothing.
    let before = pi_rpc::backend_version(&spec);
    let mut command = spec.launcher_command(std::iter::once("upgrade").chain(args.iter().copied()));
    command.stdin(std::process::Stdio::null());
    let (succeeded, text) = match command.output() {
        Ok(out) => (
            out.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        ),
        Err(error) => (false, error.to_string()),
    };
    // The upgrade can move the launcher: resolve it again before reporting
    // success, just as Configuration did before the extraction.
    pi_rpc::forget_cached();
    crate::features::backend::forget_paths();
    let now = crate::features::backend::shell_spec(cwd).ok();
    let running = now.as_ref().and_then(pi_rpc::backend_version);
    ShellUpgrade {
        succeeded,
        text,
        before,
        running,
        launcher: now.map(|spec| spec.launcher),
    }
}

/// How long a prewarm may take before it is stopped.
const PREWARM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Load the Gentle Shell an upgrade just installed once, as an agent tab
/// starts it ([`pi_rpc::LaunchSpec::prewarm`]), before the tabs switch to it.
/// Pi caches its extensions' transforms and compiled code per file path and a
/// new version lives in a new folder, so without this every tab's first start
/// on it does that work itself (seconds; far more on a slow disk). Best
/// effort: a run that fails or outlives [`PREWARM_TIMEOUT`] leaves it to them.
pub(in crate::features::settings) fn prewarm_shell(cwd: &Path) {
    if let Ok(spec) = crate::features::backend::shell_spec(cwd) {
        spec.prewarm(PREWARM_TIMEOUT);
    }
}

/// Update Engram using its existing installer, capturing command output.
pub(in crate::features::settings) fn upgrade_engram(
    words: &crate::features::setup::Words,
) -> (Result<EngramUpgrade, String>, Vec<String>) {
    let lines = std::sync::Mutex::new(Vec::new());
    let log = |line: String| {
        lines.lock().unwrap().push(line);
    };
    let result = crate::features::setup::upgrade_engram(&log, words);
    (result, lines.into_inner().unwrap())
}
