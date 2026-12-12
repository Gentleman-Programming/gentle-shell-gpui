//! Where the extension keeps its files, decided as it decides: in the
//! agent home Pi runs with while it runs from a bundled install, and else
//! under `~/.pi/agent` whatever the agent home is (`index.ts:127-133`,
//! `1325-1331`; `agent-home.ts:9-11,28-30`); and the preference in the
//! first of the bundled config folder, `GENTLE_PI_CONFIG_HOME`, an
//! absolute `GENTLE_SHELL_CONFIG_HOME` and `~/.pi/gentle-ai`
//! (`gentle-shell-bundled.ts:231-239`).

use std::path::{Path, PathBuf};

/// `GENTLE_PI_AGENT_HOME`: the agent home, under a bundled install.
pub const AGENT_HOME_ENV: &str = "GENTLE_PI_AGENT_HOME";
/// `PI_CODING_AGENT_DIR`: the same, second in line.
pub const PI_DIR_ENV: &str = "PI_CODING_AGENT_DIR";
/// `GENTLE_PI_CONFIG_HOME`: the config home, when it is not empty.
pub const CONFIG_HOME_ENV: &str = "GENTLE_PI_CONFIG_HOME";
/// `GENTLE_SHELL_CONFIG_HOME`: the same, third in line, when absolute.
pub const SHELL_CONFIG_HOME_ENV: &str = "GENTLE_SHELL_CONFIG_HOME";

const HISTORY: &str = "history";
const SESSIONS: &str = "sessions";
const PI: &str = ".pi";
const AGENT: &str = "agent";
const GENTLE_AI: &str = "gentle-ai";
const CONFIG: &str = "config";

/// What the environment of the process that runs the extension says.
#[derive(Debug, Clone, Copy)]
pub struct Env<'a> {
    /// The install the agent runs from, when that is a bundled one.
    pub prefix: Option<&'a Path>,
    /// `GENTLE_PI_AGENT_HOME`.
    pub agent_home: Option<&'a str>,
    /// `PI_CODING_AGENT_DIR`.
    pub pi_dir: Option<&'a str>,
    /// `GENTLE_PI_CONFIG_HOME`.
    pub config_home: Option<&'a str>,
    /// `GENTLE_SHELL_CONFIG_HOME`.
    pub shell_config_home: Option<&'a str>,
    /// The home folder of the user the process runs as.
    pub home: &'a Path,
}

/// The four folders the extension reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
    /// The store: `history/` in the agent folder.
    pub store: PathBuf,
    /// The agent folder, where the legacy `editor-history` files are.
    pub agent: PathBuf,
    /// The transcripts the seed reads.
    pub sessions: PathBuf,
    /// The folder of `history-capture.json`.
    pub config: PathBuf,
}

/// The folders, by the rules of the extension.
pub fn resolve(env: Env<'_>) -> Roots {
    let agent = agent_folder(env);
    Roots {
        store: agent.join(HISTORY),
        sessions: agent.join(SESSIONS),
        agent,
        config: config_folder(env),
    }
}

/// The two stores the app reads: Pi's, by the rules of the extension, and
/// the one under the agent home Gentle Shell runs a tab with, laid out the
/// same and sharing the preference folder. Without a known Gentle Shell
/// home, or when it is Pi's, the two are one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stores {
    /// The store of the extension.
    pub pi: Roots,
    /// The store the app writes.
    pub shell: Roots,
}

impl Stores {
    /// The distinct roots, Pi first.
    pub fn roots(&self) -> Vec<&Roots> {
        let mut roots = vec![&self.pi];
        if self.shell != self.pi {
            roots.push(&self.shell);
        }
        roots
    }
}

/// The two stores, from the environment and the agent home Gentle Shell
/// runs a tab with (`shell_home`), already resolved the way the launcher
/// resolves it.
pub fn stores(env: Env<'_>, shell_home: Option<&Path>) -> Stores {
    let pi = resolve(env);
    let shell = match shell_home {
        Some(agent) => Roots {
            store: agent.join(HISTORY),
            sessions: agent.join(SESSIONS),
            agent: agent.to_path_buf(),
            config: pi.config.clone(),
        },
        None => pi.clone(),
    };
    Stores { pi, shell }
}

/// The agent folder: the one Pi runs with under a bundled install, by
/// `GENTLE_PI_AGENT_HOME`, then `PI_CODING_AGENT_DIR`, then the default;
/// and always the default anywhere else, where the extension names
/// `~/.pi/agent` outright.
fn agent_folder(env: Env<'_>) -> PathBuf {
    let default = || env.home.join(PI).join(AGENT);
    if env.prefix.is_none() {
        return default();
    }
    named(env.agent_home)
        .or_else(|| named(env.pi_dir))
        .map_or_else(default, PathBuf::from)
}

/// A variable's value when it says something.
fn named(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// The folder of the preference: that of the bundled install, then
/// `GENTLE_PI_CONFIG_HOME` when it is not empty, then an absolute
/// `GENTLE_SHELL_CONFIG_HOME`, then `~/.pi/gentle-ai`.
fn config_folder(env: Env<'_>) -> PathBuf {
    if let Some(prefix) = env.prefix {
        return prefix.join(CONFIG).join(GENTLE_AI);
    }
    if let Some(folder) = named(env.config_home) {
        return PathBuf::from(folder);
    }
    if let Some(folder) = named(env.shell_config_home)
        && Path::new(folder).has_root()
    {
        return PathBuf::from(folder);
    }
    env.home.join(PI).join(GENTLE_AI)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/me";
    const PREFIX: &str = "/opt/gentle";

    fn env<'a>() -> Env<'a> {
        Env {
            prefix: None,
            agent_home: None,
            pi_dir: None,
            config_home: None,
            shell_config_home: None,
            home: Path::new(HOME),
        }
    }

    fn at(root: &str, tail: &str) -> PathBuf {
        PathBuf::from(root).join(tail)
    }

    #[test]
    fn outside_a_bundled_install_everything_is_under_the_pi_agent_folder() {
        let roots = resolve(env());
        assert_eq!(roots.agent, at(HOME, ".pi/agent"));
        assert_eq!(roots.store, at(HOME, ".pi/agent/history"));
        assert_eq!(roots.sessions, at(HOME, ".pi/agent/sessions"));
        assert_eq!(roots.config, at(HOME, ".pi/gentle-ai"));
    }

    #[test]
    fn outside_a_bundled_install_the_agent_home_variables_are_ignored() {
        let roots = resolve(Env {
            agent_home: Some("/elsewhere/agent"),
            pi_dir: Some("/other/agent"),
            ..env()
        });
        assert_eq!(
            roots.store,
            at(HOME, ".pi/agent/history"),
            "the extension names ~/.pi/agent outright there"
        );
        assert_eq!(roots.agent, at(HOME, ".pi/agent"));
    }

    #[test]
    fn under_a_bundled_install_the_agent_home_decides() {
        let bundled = Env {
            prefix: Some(Path::new(PREFIX)),
            agent_home: Some("/kept/agent"),
            ..env()
        };
        let roots = resolve(bundled);
        assert_eq!(roots.agent, Path::new("/kept/agent"));
        assert_eq!(roots.store, Path::new("/kept/agent/history"));
        assert_eq!(roots.sessions, Path::new("/kept/agent/sessions"));
        assert_eq!(roots.config, at(PREFIX, "config/gentle-ai"));
    }

    #[test]
    fn an_empty_agent_home_falls_through_to_the_pi_folder_and_then_the_default() {
        let pi_dir = Env {
            prefix: Some(Path::new(PREFIX)),
            agent_home: Some(""),
            pi_dir: Some("/pi/dir"),
            ..env()
        };
        assert_eq!(resolve(pi_dir).agent, Path::new("/pi/dir"));
        let neither = Env {
            prefix: Some(Path::new(PREFIX)),
            agent_home: Some(""),
            pi_dir: Some(""),
            ..env()
        };
        assert_eq!(resolve(neither).agent, at(HOME, ".pi/agent"));
    }

    #[test]
    fn a_bundled_install_keeps_its_config_folder_ahead_of_the_variable() {
        let bundled = Env {
            prefix: Some(Path::new(PREFIX)),
            config_home: Some("/config/var"),
            ..env()
        };
        assert_eq!(resolve(bundled).config, at(PREFIX, "config/gentle-ai"));
    }

    #[test]
    fn the_config_variable_wins_when_it_is_not_empty() {
        let roots = resolve(Env {
            config_home: Some("/config/var"),
            shell_config_home: Some("/config/shell"),
            ..env()
        });
        assert_eq!(roots.config, Path::new("/config/var"));
        let empty = resolve(Env {
            config_home: Some(""),
            ..env()
        });
        assert_eq!(empty.config, at(HOME, ".pi/gentle-ai"));
    }

    #[test]
    fn the_shell_config_folder_counts_only_when_absolute() {
        let absolute = resolve(Env {
            shell_config_home: Some("/config/shell"),
            ..env()
        });
        assert_eq!(absolute.config, Path::new("/config/shell"));
        let relative = resolve(Env {
            shell_config_home: Some("config/shell"),
            ..env()
        });
        assert_eq!(relative.config, at(HOME, ".pi/gentle-ai"));
        #[cfg(windows)]
        {
            let drive_absolute = resolve(Env {
                shell_config_home: Some(r"C:\config\shell"),
                ..env()
            });
            assert_eq!(drive_absolute.config, Path::new(r"C:\config\shell"));
            let drive_relative = resolve(Env {
                shell_config_home: Some(r"C:config\shell"),
                ..env()
            });
            assert_eq!(drive_relative.config, at(HOME, ".pi/gentle-ai"));
        }
    }

    const SHELL_HOME: &str = "/home/me/.gentle-shell/agent";

    #[test]
    fn the_shell_store_is_under_the_agent_home_gentle_shell_runs_with() {
        let stores = stores(env(), Some(Path::new(SHELL_HOME)));
        assert_eq!(stores.pi.store, at(HOME, ".pi/agent/history"));
        assert_eq!(stores.shell.store, at(SHELL_HOME, "history"));
        assert_eq!(stores.shell.sessions, at(SHELL_HOME, "sessions"));
        assert_eq!(stores.shell.agent, Path::new(SHELL_HOME));
        assert_eq!(stores.shell.config, stores.pi.config);
        assert_eq!(stores.roots().len(), 2);
    }

    #[test]
    fn without_a_shell_home_there_is_one_store() {
        let stores = stores(env(), None);
        assert_eq!(stores.shell, stores.pi);
        assert_eq!(stores.roots().len(), 1);
    }

    #[test]
    fn the_same_home_for_both_is_one_store() {
        let stores = stores(env(), Some(Path::new(HOME).join(".pi/agent").as_path()));
        assert_eq!(stores.shell, stores.pi);
        assert_eq!(stores.roots().len(), 1);
    }

    #[test]
    fn under_a_bundled_install_the_two_stores_follow_their_own_homes() {
        let bundled = Env {
            prefix: Some(Path::new(PREFIX)),
            agent_home: Some("/kept/agent"),
            ..env()
        };
        let stores = stores(bundled, Some(Path::new(SHELL_HOME)));
        assert_eq!(stores.pi, resolve(bundled));
        assert_eq!(stores.pi.store, Path::new("/kept/agent/history"));
        assert_eq!(stores.shell.store, at(SHELL_HOME, "history"));
        assert_eq!(stores.shell.config, at(PREFIX, "config/gentle-ai"));
        assert_eq!(stores.roots().len(), 2);
    }
}
