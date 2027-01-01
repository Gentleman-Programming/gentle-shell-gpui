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
    let (program, current) = installed(agent)?;
    let latest = match agent {
        Agent::Claude => {
            if !claude_connected(&run(agent, &program, &["auth", "status", "--json"])?) {
                return None;
            }
            let report = run(agent, &program, &["doctor"])?;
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

fn installed(agent: Agent) -> Option<(PathBuf, String)> {
    let program = pi_rpc::find_program(agent.program())?;
    if !program.is_absolute()
        || (cfg!(windows) && !program.extension()?.eq_ignore_ascii_case("exe"))
    {
        return None;
    }
    let output = run(agent, &program, &["--version"])?;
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

fn run(agent: Agent, program: &Path, args: &[&str]) -> Option<String> {
    let timeout = if args == ["update"] { 300 } else { 15 };
    let mut command = command(agent, program, args);
    let (success, stdout) = execute(&mut command, Duration::from_secs(timeout))?;
    success.then_some(stdout)
}

impl Offer {
    pub(in crate::features::settings) fn update(&self) -> bool {
        self.apply(
            check(self.agent),
            |program| run(self.agent, program, &["update"]).is_some(),
            || installed(self.agent),
        )
    }

    fn apply(
        &self,
        fresh: Option<Self>,
        update: impl FnOnce(&Path) -> bool,
        verify: impl FnOnce() -> Option<(PathBuf, String)>,
    ) -> bool {
        fresh.as_ref() == Some(self)
            && update(&self.program)
            && verify()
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
    fn update_requires_the_same_confirmed_offer_and_a_verified_install() {
        let bin = std::env::temp_dir();
        let offer = Offer {
            agent: Agent::Antigravity,
            program: bin.join("agy"),
            current: "1.6.7".into(),
            latest: "1.6.10".into(),
        };
        let moved = Offer {
            program: bin.join("other/agy"),
            ..offer.clone()
        };
        let changed = Offer {
            latest: "1.6.11".into(),
            ..offer.clone()
        };
        for fresh in [None, Some(moved.clone()), Some(changed)] {
            assert!(!offer.apply(fresh, |_| panic!("must not run"), || panic!()));
        }
        for (installed, expected) in [
            (None, false),
            (Some((moved.program, offer.latest.clone())), false),
            (Some((offer.program.clone(), offer.current.clone())), false),
            (Some((offer.program.clone(), offer.latest.clone())), true),
        ] {
            assert_eq!(
                offer.apply(
                    Some(offer.clone()),
                    |program| {
                        assert_eq!(program, offer.program);
                        true
                    },
                    || installed,
                ),
                expected
            );
        }
        assert!(!offer.apply(Some(offer.clone()), |_| false, || panic!()));
    }
}
