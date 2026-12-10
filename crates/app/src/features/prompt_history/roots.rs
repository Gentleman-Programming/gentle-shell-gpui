//! The folders the extension keeps its files in, found as the process of
//! the extension finds them (`gentle_core::prompt_history::roots`): the
//! app gives the rules the environment the backend runs with and the
//! install its launcher hands down, which is how that process learns
//! whether it is bundled.

use std::path::Path;

use gentle_core::prompt_history::roots::{self, Roots};

/// The store, the legacy agent folder, the sessions and the folder of the
/// preference, found again for every use: nothing is cached, as nothing
/// is in the extension.
pub(super) fn resolve() -> Roots {
    let backend = pi_rpc::backend();
    resolve_with(&backend.home, backend.prefix.as_deref(), |name| {
        backend.env(name)
    })
}

/// The same over given facts, for the tests.
fn resolve_with(home: &Path, prefix: Option<&Path>, env: impl Fn(&str) -> Option<String>) -> Roots {
    let agent_home = env(roots::AGENT_HOME_ENV);
    let pi_dir = env(roots::PI_DIR_ENV);
    let config_home = env(roots::CONFIG_HOME_ENV);
    let shell_config_home = env(roots::SHELL_CONFIG_HOME_ENV);
    roots::resolve(roots::Env {
        prefix,
        agent_home: agent_home.as_deref(),
        pi_dir: pi_dir.as_deref(),
        config_home: config_home.as_deref(),
        shell_config_home: shell_config_home.as_deref(),
        home,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_managed_backend_is_read_as_its_extension_sees_itself() {
        // gentle-ai's managed install: a home of its own, an environment
        // of its own, and no GENTLE_SHELL_PREFIX.
        let vars = [
            (roots::CONFIG_HOME_ENV, "/root/config"),
            (roots::PI_DIR_ENV, "/root/agent"),
            (roots::AGENT_HOME_ENV, "/root/agent"),
        ];
        let roots = resolve_with(Path::new("/root/home"), None, |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        });
        assert_eq!(roots.agent, Path::new("/root/home/.pi/agent"));
        assert_eq!(roots.store, Path::new("/root/home/.pi/agent/history"));
        assert_eq!(roots.sessions, Path::new("/root/home/.pi/agent/sessions"));
        assert_eq!(roots.config, Path::new("/root/config"));
    }

    #[test]
    fn a_bundled_launcher_hands_down_its_install() {
        let roots = resolve_with(
            Path::new("/home/me"),
            Some(Path::new("/opt/gentle")),
            |_| None,
        );
        assert_eq!(roots.store, Path::new("/home/me/.pi/agent/history"));
        assert_eq!(roots.config, Path::new("/opt/gentle/config/gentle-ai"));
    }
}
