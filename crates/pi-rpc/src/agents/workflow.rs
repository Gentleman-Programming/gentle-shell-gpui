//! How the user's profile has the work done, which Gentle Shell tells its own
//! agents and the user's Claude and Antigravity don't know: Controlled
//! Engineering and who writes the code.

use std::path::Path;

use gentle_core::profiles::OrchestratorMode;

use super::profile;

// Gentle Pi's own (`CONTROLLED_ENGINEERING_PROMPTS` in `extensions/gentle-ai.ts`),
// word for word.
const WRITER: &str = include_str!("workflow/writer.md");
const VERIFIER: &str = include_str!("workflow/verifier.md");
/// Gentle Pi's names tools and files of its own, so this says the same for
/// `run_agent`.
const FULL_DELEGATION: &str = include_str!("workflow/full-delegation.md");

/// What a profile says of it.
#[derive(Clone, Copy, Default)]
pub(super) struct Workflow {
    mode: OrchestratorMode,
    controlled: bool,
}

impl Workflow {
    /// What the profile `name` says now, as Gentle Shell reads it: with each
    /// message, and the defaults when it can't be read.
    pub fn of(name: Option<&str>, config: &Path) -> Self {
        let Some((name, file)) = name.zip(profile::file(config)) else {
            return Self::default();
        };
        Self {
            mode: file.orchestrator_mode(name),
            controlled: file.controlled_engineering(name),
        }
    }

    /// The rules for who talks with the user; empty when there are none.
    pub fn orchestrator(self) -> &'static str {
        match self.mode {
            OrchestratorMode::FullDelegation => FULL_DELEGATION.trim_end(),
            OrchestratorMode::Organic if self.controlled => WRITER.trim_end(),
            OrchestratorMode::Organic => "",
        }
    }

    /// The rules for the role `name`.
    pub fn role(self, name: &str) -> Option<&'static str> {
        let rules = match name {
            "gentle-ai-worker" | "jd-fix-agent" => WRITER,
            "gentle-ai-verify" => VERIFIER,
            _ => return None,
        };
        self.controlled.then(|| rules.trim_end())
    }
}
