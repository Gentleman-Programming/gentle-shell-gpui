//! Read and enrich one configuration snapshot, in phases.
//!
//! Runs only on the background executor. The files come first, so
//! Configuration shows at once; then the launcher probe; the Claude Code and
//! update checks run only for the pages that show them. Each phase keeps the
//! order and rules of the prior single `load`.

use std::path::Path;

use super::super::snapshot::{Probed, Snapshot, probe, read_snapshot};
use crate::features::updates::UpdateOffer;

/// The configuration files, from the homes the launcher uses.
pub(in crate::features::settings) fn read_files(cwd: &Path) -> Snapshot {
    // Where agents run in WSL, its homes; never this computer's by mistake
    // while they are still being asked for.
    crate::features::backend::ensure_homes();
    let homes = pi_rpc::resolve_homes();
    let mut snapshot = read_snapshot(&homes.agent, &homes.config, cwd);
    snapshot.skipped_release = crate::features::updates::skipped();
    snapshot
}

/// The launcher, its `--version` and whether gentle-ai manages it, and the
/// environment that answered.
pub(in crate::features::settings) fn probe_launcher(
    cwd: &Path,
) -> (gentle_core::backend::Backend, Probed) {
    let mut probed = Probed::default();
    let choice = crate::features::backend::for_tab(cwd);
    let spec = or_home(
        crate::features::backend::shell_spec(cwd).ok(),
        choice == crate::features::backend::saved(),
        || crate::features::backend::home_shell_spec().ok(),
    );
    if let Some(spec) = &spec {
        probe(spec, &mut probed);
    }
    // In a backend the launcher is its own `gentle-shell`, named with where;
    // a Windows one WSL sees through interop isn't (as Setup says).
    if choice != gentle_core::backend::Backend::Local {
        let label = choice.label();
        probed.launcher = crate::features::backend::own_shell(&choice).map(|path| {
            if gentle_core::backend::is_windows_file(&path) {
                format!("not found in {label} (only Windows' {path})").into()
            } else {
                format!("{path} ({label})").into()
            }
        });
    }
    // gentle-ai owns updates of installs it manages; a responding Shell
    // supplies update status in preference to the launcher registry check.
    probed.managed = spec
        .as_ref()
        .is_some_and(pi_rpc::LaunchSpec::managed_by_gentle_ai);
    (choice, probed)
}

/// The folder's `gentle-shell`, else the one new tabs use (`home`), only when
/// both are the same environment's: another's version isn't this one's.
fn or_home<T>(
    folder: Option<T>,
    same_environment: bool,
    home: impl FnOnce() -> Option<T>,
) -> Option<T> {
    folder.or_else(|| same_environment.then(home).flatten())
}

/// Claude Code's sign-in, only for an installed Claude bridge.
pub(in crate::features::settings) fn claude_code(
    has_bridge: bool,
) -> Option<super::super::claude::ClaudeAuth> {
    has_bridge
        .then(super::super::claude::claude_auth_status)
        .flatten()
}

/// A newer Gentle Shell (the npm path, only when gentle-ai doesn't manage
/// it and the active tab's Shell doesn't report its update status) and a
/// newer Engram.
pub(in crate::features::settings) fn check_updates(
    versions: &[String],
    managed: bool,
    npm_updates: bool,
) -> (Option<UpdateOffer>, Option<UpdateOffer>) {
    let update = if !managed && npm_updates {
        crate::features::updates::current_from_versions(versions)
            .and_then(crate::features::updates::check)
    } else {
        None
    };
    let engram = crate::features::setup::engram_version()
        .and_then(|v| crate::features::updates::engram::check(&v));
    (update, engram)
}

#[cfg(test)]
mod tests {
    use super::or_home;

    #[test]
    fn another_environments_launcher_is_not_shown_as_the_folders() {
        assert_eq!(or_home(None, false, || Some("home")), None);
        assert_eq!(or_home(None, true, || Some("home")), Some("home"));
        let folder = or_home(Some("folder"), true, || panic!("the folder's is enough"));
        assert_eq!(folder, Some("folder"));
    }
}
