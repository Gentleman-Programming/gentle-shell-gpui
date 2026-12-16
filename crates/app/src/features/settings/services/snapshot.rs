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
    let spec = crate::features::backend::shell_spec(cwd)
        .or_else(|_| crate::features::backend::home_shell_spec())
        .ok();
    if let Some(spec) = &spec {
        probe(spec, &mut probed);
    }
    // In a backend the launcher is its own `gentle-shell`, named with where;
    // a Windows one WSL sees through interop isn't (as Setup says).
    let choice = crate::features::backend::for_tab(cwd);
    if choice != gentle_core::backend::Backend::Local {
        // Raw facts only: the row is worded when drawn, so a language switch
        // reaches it without another probe.
        probed.launcher = crate::features::backend::own_shell(&choice).map(Into::into);
        probed.launcher_in = probed.launcher.as_ref().map(|_| choice.clone());
    }
    // gentle-ai owns updates of installs it manages; a responding Shell
    // supplies update status in preference to the launcher registry check.
    probed.managed = spec
        .as_ref()
        .is_some_and(pi_rpc::LaunchSpec::managed_by_gentle_ai);
    (choice, probed)
}

/// The launcher row when agents run on the backend named `label`: its own
/// `gentle-shell` at `path`, or the Windows one WSL sees through interop,
/// which doesn't count.
pub(in crate::features::settings) fn launcher_there(
    text: &dyn Fn(&'static str) -> String,
    backend: &gentle_core::backend::Backend,
    path: &str,
) -> String {
    let label = backend.label_text(text);
    let key = if gentle_core::backend::is_windows_file(path) {
        "settings.general.shell.launcher_windows_only"
    } else {
        "settings.general.shell.launcher_in"
    };
    gentle_core::locale::fill(&text(key), &[("backend", &label), ("path", path)])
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
    use super::launcher_there;
    use gentle_core::locale::{Catalog, DEFAULT, LANGUAGES};

    fn ubuntu() -> gentle_core::backend::Backend {
        gentle_core::backend::Backend::Wsl {
            distro: "Ubuntu".into(),
        }
    }

    /// The row is worded from the stored facts each time it is drawn, so the
    /// same facts follow a language switch without another probe.
    #[test]
    fn the_same_launcher_facts_follow_a_language_switch() {
        let catalog = Catalog::builtin();
        let facts = (ubuntu(), "/mnt/c/npm/gentle-shell");
        let row = |code: &str| {
            launcher_there(
                &|key| catalog.text(code, key).to_string(),
                &facts.0,
                facts.1,
            )
        };
        assert_eq!(
            row(DEFAULT),
            "not found in WSL · Ubuntu (only Windows' /mnt/c/npm/gentle-shell)"
        );
        assert_ne!(row("es"), row(DEFAULT));
    }

    /// Both launcher rows read in every language, and English keeps its words.
    #[test]
    fn the_launcher_row_names_where_it_was_found() {
        let catalog = Catalog::builtin();
        for language in LANGUAGES {
            let text = |key: &'static str| {
                catalog
                    .lookup(language.code(), key)
                    .unwrap_or_else(|| panic!("{key} is missing from {}", language.code()))
                    .to_string()
            };
            for path in ["/mnt/c/npm/gentle-shell", "/usr/bin/gentle-shell"] {
                let row = launcher_there(&text, &ubuntu(), path);
                assert!(row.contains(path) && row.contains("WSL · Ubuntu"), "{row}");
                assert!(!row.contains("settings.") && !row.contains('{'), "{row}");
            }
        }
        let english = |key: &'static str| catalog.text(DEFAULT, key).to_string();
        let spanish = |key: &'static str| catalog.text("es", key).to_string();
        assert_eq!(
            launcher_there(&english, &ubuntu(), "/mnt/c/npm/gentle-shell"),
            "not found in WSL · Ubuntu (only Windows' /mnt/c/npm/gentle-shell)"
        );
        assert_eq!(
            launcher_there(&english, &ubuntu(), "/usr/bin/gentle-shell"),
            "/usr/bin/gentle-shell (WSL · Ubuntu)"
        );
        assert_eq!(
            launcher_there(&spanish, &ubuntu(), "/mnt/c/npm/gentle-shell"),
            "no está en WSL · Ubuntu (solo el de Windows: /mnt/c/npm/gentle-shell)"
        );
    }
}
