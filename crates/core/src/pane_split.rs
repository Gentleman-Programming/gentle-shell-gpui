//! What a split beside a pane opens, from what that pane is: a pane of this
//! computer splits into another of its own kind here, while a pane following
//! another machine's session splits into a new agent session there, in the
//! folder that session works in, never into one of this computer's
//! (`gentle-shell-gpui#1372`). Another machine's terminal and its files have
//! nothing of this computer to open beside them.

use std::path::PathBuf;

/// The folder a new session on another machine starts in when that machine
/// doesn't list the folder of the session it splits: the account's home.
pub const HOME: &str = "~";

/// The kind of pane a split opens, as far as the choice goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitKind {
    Agent,
    Browser,
    Terminal,
    File,
    History,
    Canvas,
    Tower,
}

/// Another machine's session a pane follows: the machine's key, and the
/// folder of that session there as that machine lists it (`None` when it
/// doesn't list one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSession {
    pub machine: String,
    pub folder: Option<String>,
}

/// What a pane is, as far as what a split beside it opens goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitFacts {
    pub kind: SplitKind,
    /// The folder it works in on this computer.
    pub cwd: PathBuf,
    /// The file of this computer's it shows, when it shows one.
    pub file: Option<PathBuf>,
    /// Whether it is a terminal of another machine's.
    pub remote_terminal: bool,
    /// Whether it shows another machine's file or its changes.
    pub remote_file: bool,
    /// Another machine's session it follows, when it follows one.
    pub remote_session: Option<RemoteSession>,
}

/// What a split beside a pane opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SplitPlan {
    /// Nothing: another machine's terminal or file has no pane of this
    /// computer to open beside it.
    Nothing,
    /// A pane of this computer's, of `kind` in `target` (the pane's file for
    /// a file pane, else its folder).
    Local { kind: SplitKind, target: PathBuf },
    /// A new agent session on `machine` in `folder` there: the folder its
    /// session works in, else the account's home.
    Remote { machine: String, folder: String },
}

/// What splitting `pane` opens.
pub fn plan(pane: &SplitFacts) -> SplitPlan {
    if pane.remote_terminal || pane.remote_file {
        return SplitPlan::Nothing;
    }
    if let Some(at) = &pane.remote_session {
        return SplitPlan::Remote {
            machine: at.machine.clone(),
            folder: at.folder.clone().unwrap_or_else(|| HOME.to_string()),
        };
    }
    // Browser pages aren't created by duplicating an existing stage.
    let kind = if pane.kind == SplitKind::Browser {
        SplitKind::Agent
    } else {
        pane.kind
    };
    let target = match (kind, &pane.file) {
        (SplitKind::File, Some(file)) => file.clone(),
        _ => pane.cwd.clone(),
    };
    SplitPlan::Local { kind, target }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here(kind: SplitKind) -> SplitFacts {
        SplitFacts {
            kind,
            cwd: PathBuf::from("/home/me/app"),
            file: None,
            remote_terminal: false,
            remote_file: false,
            remote_session: None,
        }
    }

    /// A pane following another machine's session: its tab sits in this
    /// computer's folder, which is never where the new session runs.
    fn elsewhere(folder: Option<&str>) -> SplitFacts {
        SplitFacts {
            remote_session: Some(RemoteSession {
                machine: "SHA256:studio".into(),
                folder: folder.map(str::to_string),
            }),
            ..here(SplitKind::Agent)
        }
    }

    /// A pane of this computer's splits into the same kind in its own
    /// folder; a file pane into its file, and a browser stage into an agent.
    #[test]
    fn a_local_pane_splits_into_its_own_kind_in_its_folder() {
        for kind in [
            SplitKind::Agent,
            SplitKind::Terminal,
            SplitKind::History,
            SplitKind::Canvas,
            SplitKind::Tower,
        ] {
            assert_eq!(
                plan(&here(kind)),
                SplitPlan::Local {
                    kind,
                    target: PathBuf::from("/home/me/app")
                },
                "{kind:?}"
            );
        }
        assert_eq!(
            plan(&here(SplitKind::Browser)),
            SplitPlan::Local {
                kind: SplitKind::Agent,
                target: PathBuf::from("/home/me/app")
            }
        );
        let file = SplitFacts {
            file: Some(PathBuf::from("/home/me/app/a.txt")),
            ..here(SplitKind::File)
        };
        assert_eq!(
            plan(&file),
            SplitPlan::Local {
                kind: SplitKind::File,
                target: PathBuf::from("/home/me/app/a.txt")
            }
        );
    }

    /// A pane following another machine's session splits into a new agent
    /// session on that same machine, in the folder that session works in
    /// there, else in that machine's home.
    #[test]
    fn a_pane_of_another_machines_session_splits_into_a_session_there() {
        assert_eq!(
            plan(&elsewhere(Some("/home/me/app"))),
            SplitPlan::Remote {
                machine: "SHA256:studio".into(),
                folder: "/home/me/app".into()
            }
        );
        assert_eq!(
            plan(&elsewhere(None)),
            SplitPlan::Remote {
                machine: "SHA256:studio".into(),
                folder: HOME.into()
            }
        );
    }

    /// Another machine's terminal and its files have no pane of this
    /// computer to open beside them: nothing splits.
    #[test]
    fn another_machines_terminal_and_file_split_into_nothing() {
        let terminal = SplitFacts {
            remote_terminal: true,
            ..here(SplitKind::Terminal)
        };
        assert_eq!(plan(&terminal), SplitPlan::Nothing);
        let file = SplitFacts {
            remote_file: true,
            file: Some(PathBuf::from("/home/me/app/a.txt")),
            ..here(SplitKind::File)
        };
        assert_eq!(plan(&file), SplitPlan::Nothing);
    }
}
