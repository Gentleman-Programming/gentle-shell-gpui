//! Local subscription CLI updates, independent of the active tab's backend.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use gentle_core::native_updates::{
    agy_has_models, agy_version, available, claude_channel, claude_connected,
};
use pi_rpc::remote::relay::Agent;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::features::settings) struct Offer {
    pub agent: Agent,
    pub current: String,
    pub latest: String,
    program: PathBuf,
}

pub(in crate::features::settings) fn check(agent: Agent) -> Option<Offer> {
    check_with(agent, &mut pi_rpc::find_program, &mut execute, fetch)
}

fn check_with(
    agent: Agent,
    find: &mut impl FnMut(&str) -> Option<PathBuf>,
    execute: &mut impl FnMut(&mut Command, Duration) -> Option<(bool, String)>,
    fetch: impl FnOnce(&str) -> Option<String>,
) -> Option<Offer> {
    let (program, current) = installed(agent, find, execute)?;
    let latest = match agent {
        Agent::Claude => {
            let status = run(agent, &program, &["auth", "status", "--json"], execute)?;
            if !claude_connected(&status) {
                return None;
            }
            let report = run(agent, &program, &["doctor"], execute)?;
            let channel = claude_channel(&report, &current)?;
            fetch(&format!(
                "https://downloads.claude.ai/claude-code-releases/{channel}"
            ))?
            .trim()
            .to_owned()
        }
        Agent::Antigravity => {
            if !agy_connected(&program, execute) {
                return None;
            }
            let os = match std::env::consts::OS {
                "macos" => "darwin",
                os @ ("windows" | "linux") => os,
                _ => return None,
            };
            let arch = match std::env::consts::ARCH {
                "x86_64" => "amd64",
                "aarch64" => "arm64",
                _ => return None,
            };
            agy_version(&fetch(&format!(
                "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/{os}_{arch}.json"
            ))?)?
        }
    };
    available(&current, &latest).then_some(Offer {
        agent,
        program,
        current,
        latest,
    })
}

fn fetch(url: &str) -> Option<String> {
    let client: ureq::Agent = crate::shared::http::config()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let mut response = client.get(url).call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    response
        .body_mut()
        .with_config()
        .limit(64 * 1024)
        .read_to_string()
        .ok()
}

fn installed(
    agent: Agent,
    find: &mut impl FnMut(&str) -> Option<PathBuf>,
    execute: &mut impl FnMut(&mut Command, Duration) -> Option<(bool, String)>,
) -> Option<(PathBuf, String)> {
    let program = find(agent.program())?;
    if !program.is_absolute()
        || (cfg!(windows) && !program.extension()?.eq_ignore_ascii_case("exe"))
    {
        return None;
    }
    let output = run(agent, &program, &["--version"], execute)?;
    let version = match agent {
        Agent::Claude => output.trim().strip_suffix(" (Claude Code)")?,
        Agent::Antigravity => output.trim(),
    };
    Some((program, version.to_owned()))
}

// The session harness can install tools. Settings only needs the CLI's model list.
fn agy_connected(
    program: &Path,
    probe: impl FnOnce(&mut Command, Duration) -> Option<(bool, String)>,
) -> bool {
    let mut command = command(Agent::Antigravity, program, &["--no-server", "models"]);
    probe(&mut command, Duration::from_secs(60))
        .is_some_and(|(success, stdout)| success && agy_has_models(&stdout))
}

fn command(agent: Agent, program: &Path, args: &[&str]) -> Command {
    let mut command = pi_rpc::command(program);
    command
        .args(args)
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if args != ["update"] {
        command.env("NO_COLOR", "1");
        match agent {
            Agent::Claude => {
                command
                    .env("DISABLE_AUTOUPDATER", "1")
                    .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
            }
            Agent::Antigravity => {
                command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
            }
        }
    }
    command
}

fn execute(command: &mut Command, timeout: Duration) -> Option<(bool, String)> {
    command.env("PATH", pi_rpc::child_path());
    pi_rpc::output_within(command, timeout)
}

fn run(
    agent: Agent,
    program: &Path,
    args: &[&str],
    execute: &mut impl FnMut(&mut Command, Duration) -> Option<(bool, String)>,
) -> Option<String> {
    let timeout = if args == ["update"] { 300 } else { 15 };
    let mut command = command(agent, program, args);
    let (success, stdout) = execute(&mut command, Duration::from_secs(timeout))?;
    success.then_some(stdout)
}

impl Offer {
    pub(in crate::features::settings) fn update(&self) -> bool {
        self.update_with(&mut pi_rpc::find_program, &mut execute, fetch)
    }

    fn update_with(
        &self,
        find: &mut impl FnMut(&str) -> Option<PathBuf>,
        execute: &mut impl FnMut(&mut Command, Duration) -> Option<(bool, String)>,
        fetch: impl FnOnce(&str) -> Option<String>,
    ) -> bool {
        check_with(self.agent, find, execute, fetch).as_ref() == Some(self)
            && run(self.agent, &self.program, &["update"], execute).is_some()
            && installed(self.agent, find, execute)
                .is_some_and(|(path, version)| path == self.program && version == self.latest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_probes_models_directly_without_starting_a_server_or_updating() {
        let bin = std::env::temp_dir();
        let program = bin.join("agy");
        let models = "id-with-dashes\tDisplay name (suffix)\r\n";
        for (success, stdout, expected) in [
            (true, models, true),
            (false, models, false),
            (true, "", false),
            (true, "Error: sign in first", false),
        ] {
            let connected = agy_connected(&program, |command, timeout| {
                assert_eq!(command.get_program(), program.as_os_str());
                assert!(command.get_args().eq(["--no-server", "models"]));
                assert_eq!(command.get_current_dir(), Some(bin.as_path()));
                assert_eq!(timeout, Duration::from_secs(60));
                for (key, value) in [("AGY_CLI_DISABLE_AUTO_UPDATE", "true"), ("NO_COLOR", "1")] {
                    assert!(
                        command
                            .get_envs()
                            .any(|(k, v)| k == key && v == Some(value.as_ref()))
                    );
                }
                Some((success, stdout.into()))
            });
            assert_eq!(connected, expected);
        }
    }

    #[test]
    fn update_rechecks_the_offer_runs_the_cli_and_verifies_the_install() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Case {
            Updated,
            Unchanged,
            Failed,
            Missing,
            Moved,
            Stale,
            MissingAfter,
            MovedAfter,
        }
        use Case::*;

        for (agent, name, before, after) in [
            (
                Agent::Claude,
                "claude",
                "1.6.7 (Claude Code)",
                "1.6.10 (Claude Code)",
            ),
            (Agent::Antigravity, "agy", "1.6.7", "1.6.10"),
        ] {
            let bin = std::env::temp_dir();
            let program = bin.join(format!("{name}.exe"));
            let moved = bin.join("other").join(format!("{name}.exe"));
            let offer = Offer {
                agent,
                program: program.clone(),
                current: "1.6.7".into(),
                latest: "1.6.10".into(),
            };
            for case in [
                Updated,
                Unchanged,
                Failed,
                Missing,
                Moved,
                Stale,
                MissingAfter,
                MovedAfter,
            ] {
                let initial = if case == Moved { &moved } else { &program };
                let final_path = if case == MovedAfter { &moved } else { &program };
                let mut paths = [
                    (case != Missing).then_some(initial),
                    (case != MissingAfter).then_some(final_path),
                ]
                .into_iter();
                let mut steps = Vec::new();
                if case != Missing {
                    steps.push((initial, vec!["--version"], true, before));
                    match agent {
                        Agent::Claude => {
                            steps.push((
                                initial,
                                vec!["auth", "status", "--json"],
                                true,
                                r#"{"loggedIn":true,"authMethod":"claude.ai"}"#,
                            ));
                            steps.push((
                                initial,
                                vec!["doctor"],
                                true,
                                "Running: native (1.6.7)\nConfig install method: native\nAuto-update channel: stable",
                            ));
                        }
                        Agent::Antigravity => {
                            steps.push((
                                initial,
                                vec!["--no-server", "models"],
                                true,
                                "custom\tModel",
                            ));
                        }
                    }
                }
                if !matches!(case, Missing | Moved | Stale) {
                    steps.push((&program, vec!["update"], case != Failed, ""));
                    if !matches!(case, Failed | MissingAfter) {
                        let version = if case == Unchanged { before } else { after };
                        steps.push((final_path, vec!["--version"], true, version));
                    }
                }
                let mut expected = steps.into_iter();
                let updated = offer.update_with(
                    &mut |requested| {
                        assert_eq!(requested, name);
                        paths.next().unwrap().cloned()
                    },
                    &mut |command, _| {
                        let (path, args, success, stdout) = expected.next().unwrap();
                        assert_eq!(command.get_program(), path.as_os_str());
                        assert!(
                            command.get_args().eq(args),
                            "{agent:?} {case:?}: {command:?}"
                        );
                        Some((success, stdout.into()))
                    },
                    |_| {
                        let latest = if case == Stale { "1.6.11" } else { "1.6.10" };
                        Some(match agent {
                            Agent::Claude => latest.into(),
                            Agent::Antigravity => format!(r#"{{"version":"{latest}"}}"#),
                        })
                    },
                );
                assert_eq!(updated, case == Updated, "{agent:?} {case:?}");
                assert_eq!(expected.len(), 0, "{agent:?} {case:?}");
            }
        }
    }
}
