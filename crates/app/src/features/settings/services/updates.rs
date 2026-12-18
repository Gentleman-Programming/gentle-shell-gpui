//! Blocking upgrade commands, separate from GPUI task orchestration.
//!
//! These preserve the existing launch resolution, process arguments, version
//! verification, and Engram output collection without taking ownership of
//! upgrade state or events.

use std::path::{Path, PathBuf};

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

/// The answer for a launcher `gentle-shell upgrade` must never run: the
/// Gentle Shell shipped inside the app, which the app's update replaces.
/// `refusal` says so, in the interface language.
fn refused(spec: &pi_rpc::LaunchSpec, refusal: &str) -> Option<ShellUpgrade> {
    spec.embedded().then(|| ShellUpgrade {
        succeeded: false,
        text: refusal.to_string(),
        before: None,
        running: None,
        launcher: Some(spec.launcher.clone()),
    })
}

/// Install and verify the Gentle Shell version the app will run afterwards.
/// `refusal` is the answer for the Gentle Shell shipped in the app, which
/// is never upgraded ([`refused`]).
pub(in crate::features::settings) fn upgrade_shell(
    cwd: &Path,
    args: &[&str],
    refusal: &str,
) -> ShellUpgrade {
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
    if let Some(refused) = refused(&spec, refusal) {
        return refused;
    }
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
) -> (Result<String, String>, Vec<String>) {
    let lines = std::sync::Mutex::new(Vec::new());
    let log = |line: String| {
        lines.lock().unwrap().push(line);
    };
    let result = crate::features::setup::upgrade_engram(&log, words);
    (result, lines.into_inner().unwrap())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::refused;

    fn spec(embedded: bool) -> pi_rpc::LaunchSpec {
        let launcher = PathBuf::from("nonexistent-gentle-shell");
        pi_rpc::LaunchSpec {
            program: launcher.clone(),
            args: Vec::new(),
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            launcher,
            bundled: embedded.then(|| pi_rpc::BundledInstall {
                node: PathBuf::from("nonexistent-node"),
                package: PathBuf::from("nonexistent-gentle-pi"),
                managed: false,
                embedded: true,
            }),
        }
    }

    /// S14: `gentle-shell upgrade` never runs against the Gentle Shell
    /// shipped in the app; the upgrade fails with the refusal instead.
    #[test]
    fn the_embedded_shell_is_never_upgraded() {
        let upgrade = refused(&spec(true), "update the app").unwrap();
        assert!(!upgrade.succeeded);
        assert_eq!(upgrade.text, "update the app");
        assert_eq!(upgrade.before, None);
        assert_eq!(upgrade.running, None);
        assert_eq!(
            upgrade.launcher,
            Some(PathBuf::from("nonexistent-gentle-shell"))
        );
        assert!(refused(&spec(false), "update the app").is_none());
    }
}
