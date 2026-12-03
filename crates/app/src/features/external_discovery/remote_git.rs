//! Git operations on a discovered SSH workspace. A target carries its
//! machine identity, remote path and authentication independently of desktop
//! paths or the agent's session bridge.
use std::sync::Arc;

use super::{ExternalDiscovery, State, WorkspaceKey, askpass::Secret, ssh_auto};
use gentle_core::git::status::{WorkTree, parse_status_v2};

#[derive(Clone)]
pub struct RemoteGitTarget {
    source: String,
    host: String,
    cwd: String,
    password: Option<Arc<Secret>>,
}

impl PartialEq for RemoteGitTarget {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source && self.host == other.host && self.cwd == other.cwd
    }
}

impl RemoteGitTarget {
    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    pub(crate) async fn file_request(&self, request: serde_json::Value) -> Result<serde_json::Value, String> {
        ssh_auto::file_request(&self.host, &self.cwd, self.password.as_ref(), request).await
    }

    pub(crate) fn terminal_argv(&self) -> Result<Vec<String>, String> {
        ssh_auto::terminal_argv(&self.host, &self.cwd, self.password.is_some())
    }

    /// Run exactly once on this target. In particular, an SSH or Git error
    /// must never cause an operation to run on the desktop instead.
    pub async fn run(&self, args: &[&str]) -> Result<String, String> {
        ssh_auto::git_output(&self.host, &self.cwd, args, self.password.as_ref()).await
    }

    pub(crate) fn in_progress(&self) -> Option<gentle_core::git::ops::InProgress> {
        let markers = smol::block_on(ssh_auto::git_markers(&self.host, &self.cwd, self.password.as_ref())).ok()?;
        gentle_core::git::ops::InProgress::detect(|name| markers.iter().any(|marker| marker == name))
    }

    /// Resolve the repository's top level on the same remote machine.
    pub async fn repository(&self) -> Result<Self, String> {
        let output = self.run(&["rev-parse", "--show-toplevel"]).await?;
        let path = output.trim_end_matches(['\r', '\n']);
        if !valid_path(path) || ssh_auto::windows_git_path(path) != ssh_auto::windows_git_path(&self.cwd) {
            return Err("Invalid remote Git repository root".into());
        }
        Ok(Self { cwd: path.to_owned(), ..self.clone() })
    }

    pub(crate) async fn commit_patch(&self, rel: &str, hash: &str, parent: Option<&str>) -> Result<String, String> {
        let valid_hash = |s: &str| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit());
        if !valid_relative(rel) || !valid_hash(hash) || parent.is_some_and(|p| !valid_hash(p)) {
            return Err("Invalid Git commit or repository-relative path".into());
        }
        let mut args = vec!["--literal-pathspecs", "diff-tree", "-r", "-p", "-M", "--no-color", "--no-ext-diff", "--no-commit-id"];
        match parent {
            Some(parent) => args.extend([parent, hash]),
            None => args.extend(["--root", hash]),
        }
        args.extend(["--", rel]);
        self.run(&args).await
    }

    /// Read a working-tree diff without resolving a path on the desktop.
    pub async fn worktree_patch(&self, rel: &str) -> Result<String, String> {
        if !valid_relative(rel) {
            return Err("Invalid repository-relative path".into());
        }
        let status = self.run(&["--literal-pathspecs", "--no-optional-locks", "status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--", rel]).await?;
        if status.split('\0').any(|row| row.strip_prefix("? ") == Some(rel)) {
            return self.run(&["--literal-pathspecs", "diff", "--no-index", "--no-color", "--no-ext-diff", "--", "/dev/null", rel]).await;
        }
        let initial = status.split('\0').any(|row| row == "# branch.oid (initial)");
        if initial {
            let staged = self.run(&["--literal-pathspecs", "--no-optional-locks", "diff", "--cached", "--no-color", "--no-ext-diff", "--", rel]).await?;
            if !staged.is_empty() { return Ok(staged); }
            return self.run(&["--literal-pathspecs", "-c", "diff.autoRefreshIndex=false", "--no-optional-locks", "diff", "--no-color", "--no-ext-diff", "--", rel]).await;
        }
        self.run(&["--literal-pathspecs", "-c", "diff.autoRefreshIndex=false", "--no-optional-locks", "diff", "--no-color", "--no-ext-diff", "HEAD", "--", rel]).await
    }

    /// The same porcelain parser and status model used by the native Changes
    /// view. Remote paths are not interpreted on the desktop.
    pub async fn work_tree(&self) -> Result<WorkTree, String> {
        let raw = self.run(&[
            "--no-optional-locks", "status", "--porcelain=v2", "--branch",
            "-z", "--untracked-files=all",
        ]).await?;
        let mut tree = parse_status_v2(&raw);
        let staged = self.run(&[
            "--no-optional-locks", "diff", "--numstat", "-z", "--cached",
        ]).await?;
        let unstaged = self.run(&[
            "-c", "diff.autoRefreshIndex=false", "--no-optional-locks",
            "diff", "--numstat", "-z",
        ]).await?;
        tree.apply_numstat(&staged, &unstaged);
        Ok(tree)
    }
}

fn valid_relative(rel: &str) -> bool {
    !rel.contains('\0') && !ssh_auto::windows_git_path(rel) && !rel.split('/').any(|p| p.is_empty() || p == "." || p == "..")
}

fn valid_path(path: &str) -> bool {
    (path.starts_with('/') || ssh_auto::windows_git_path(path)) && !path.chars().any(char::is_control)
}

impl ExternalDiscovery {
    /// Capture an explicitly configured, live machine and workspace.
    /// Stale sessions, unknown sources, missing credentials and unsupported
    /// remote paths fail closed. An existing target keeps its own identity.
    pub fn remote_git_target(&self, key: &WorkspaceKey) -> Result<RemoteGitTarget, String> {
        if !self.config.enabled || key.source == "local" || !valid_path(&key.cwd) {
            return Err("Remote Git requires an enabled SSH workspace with an absolute path".into());
        }
        let snapshot = self.sources.get(&key.source).ok_or("Unknown external machine")?;
        if snapshot.state != State::Ready || !snapshot.sessions.iter().any(|row| row.cwd == key.cwd) {
            return Err("The external workspace is not currently available".into());
        }
        let remote = self.config.remotes.iter().find(|remote| remote.id == key.source)
            .ok_or("External machine configuration is unavailable")?;
        let password = if remote.password_auth {
            Some(self.passwords.get(&remote.host).cloned()
                .ok_or("Password required. Edit this machine and enter its password.")?)
        } else {
            None
        };
        Ok(RemoteGitTarget {
            source: key.source.clone(),
            host: remote.host.clone(),
            cwd: key.cwd.clone(),
            password,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths_do_not_depend_on_the_desktop_os() {
        assert!(valid_path("/home/user/project"));
        assert!(valid_path("/home/user's project"));
        assert!(!valid_path("relative/project"));
        assert!(valid_path("C:\\project"));
        assert!(valid_path("D:/project"));
        assert!(!valid_path("C:project"));
        assert!(!valid_path("/project\nother"));
    }

    #[test]
    fn unavailable_sources_do_not_create_a_git_target() {
        let mut catalog = ExternalDiscovery::default();
        catalog.config.enabled = true;
        let key = WorkspaceKey { source: "remote".into(), cwd: "/repo".into() };
        assert!(catalog.remote_git_target(&key).is_err());
        let local = WorkspaceKey { source: "local".into(), cwd: "/repo".into() };
        assert!(catalog.remote_git_target(&local).is_err());
    }
}
