//! Reads one repository's GitHub issues, pull requests, their details and
//! workflow runs with the `gh` CLI: the app reuses the person's existing `gh`
//! login and stores no token. Everything here runs off the UI thread and only
//! reads.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use gentle_core::git::github::{
    self, Issue, IssueDetail, PullRequest, PullRequestDetail, RepoSlug, RunDetail, WorkflowRun,
};

use super::Filter;
use crate::features::git::{self as git_panel, Folder};

/// The localized text an error is made of. Reads run on the background
/// executor, where there is no `&App`, so the view builds these first.
pub struct Words {
    pub not_github: String,
    pub gh_missing: String,
    pub gh_not_logged_in: String,
    pub fetch_failed: String,
}

pub struct Snapshot {
    pub repo: RepoSlug,
    pub issues: Vec<Issue>,
    pub pull_requests: Vec<PullRequest>,
    /// `None` when the filter changed and the runs kept their listing.
    pub runs: Option<Vec<WorkflowRun>>,
}

/// The GitHub repository `folder`'s git remotes point at, preferring
/// `origin`. `None` when it is not a git repository or no remote is GitHub.
pub fn repository(folder: &Folder) -> Option<RepoSlug> {
    let top = git_panel::toplevel(folder)?;
    let names = git_panel::read(&top, &["remote"]).ok().flatten()?;
    let mut names: Vec<String> = names
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    if let Some(origin) = names.iter().position(|name| name == "origin") {
        let name = names.remove(origin);
        names.insert(0, name);
    }
    for name in names {
        let Ok(Some(url)) = git_panel::read(&top, &["remote", "get-url", &name]) else {
            continue;
        };
        if let Some(repo) = github::repo_from_remote(url.trim()) {
            return Some(repo);
        }
    }
    None
}

/// The repository's issues and pull requests for `filter`, and its recent
/// workflow runs when `with_runs`, or the localized reason they couldn't be
/// read.
pub fn load(
    folder: &Folder,
    filter: Filter,
    with_runs: bool,
    words: &Words,
) -> Result<Snapshot, String> {
    let repo = repository(folder).ok_or_else(|| words.not_github.clone())?;
    let slug = repo.to_string();
    let state = filter.argument();
    let issues_json = run_gh(
        &[
            "issue",
            "list",
            "-R",
            &slug,
            "--state",
            state,
            "--limit",
            "50",
            "--json",
            "number,title,state,author,labels,updatedAt",
        ],
        words,
    )?;
    let issues = github::parse_issues(&issues_json).map_err(|_| words.fetch_failed.clone())?;
    let pull_requests_json = run_gh(
        &[
            "pr",
            "list",
            "-R",
            &slug,
            "--state",
            state,
            "--limit",
            "50",
            "--json",
            "number,title,state,headRefName,author,isDraft,reviewDecision,statusCheckRollup,updatedAt",
        ],
        words,
    )?;
    let pull_requests =
        github::parse_pull_requests(&pull_requests_json).map_err(|_| words.fetch_failed.clone())?;
    let runs = if with_runs {
        let runs_json = run_gh(
            &[
                "run",
                "list",
                "-R",
                &slug,
                "--limit",
                "50",
                "--json",
                "workflowName,displayTitle,headBranch,status,conclusion,updatedAt,databaseId",
            ],
            words,
        )?;
        Some(github::parse_runs(&runs_json).map_err(|_| words.fetch_failed.clone())?)
    } else {
        None
    };
    Ok(Snapshot {
        repo,
        issues,
        pull_requests,
        runs,
    })
}

/// One issue's full detail, with its body, labels and comments.
pub fn issue_detail(folder: &Folder, number: u64, words: &Words) -> Result<IssueDetail, String> {
    let repo = repository(folder).ok_or_else(|| words.not_github.clone())?;
    let slug = repo.to_string();
    let number = number.to_string();
    let json = run_gh(
        &[
            "issue",
            "view",
            &number,
            "-R",
            &slug,
            "--json",
            "title,body,state,author,labels,createdAt,updatedAt,comments",
        ],
        words,
    )?;
    github::parse_issue_detail(&json).map_err(|_| words.fetch_failed.clone())
}

/// One pull request's full detail, with its body, branches, review, checks
/// and comments.
pub fn pull_request_detail(
    folder: &Folder,
    number: u64,
    words: &Words,
) -> Result<PullRequestDetail, String> {
    let repo = repository(folder).ok_or_else(|| words.not_github.clone())?;
    let slug = repo.to_string();
    let number = number.to_string();
    let json = run_gh(
        &[
            "pr",
            "view",
            &number,
            "-R",
            &slug,
            "--json",
            "title,body,state,author,headRefName,baseRefName,reviewDecision,statusCheckRollup,createdAt,updatedAt,comments",
        ],
        words,
    )?;
    github::parse_pull_request_detail(&json).map_err(|_| words.fetch_failed.clone())
}

/// One workflow run's full detail, with its event and its jobs and steps.
pub fn run_detail(folder: &Folder, id: u64, words: &Words) -> Result<RunDetail, String> {
    if id == 0 {
        return Err(words.fetch_failed.clone());
    }
    let repo = repository(folder).ok_or_else(|| words.not_github.clone())?;
    let slug = repo.to_string();
    let id = id.to_string();
    let json = run_gh(
        &[
            "run",
            "view",
            &id,
            "-R",
            &slug,
            "--json",
            "workflowName,displayTitle,headBranch,event,status,conclusion,createdAt,updatedAt,jobs",
        ],
        words,
    )?;
    github::parse_run_detail(&json).map_err(|_| words.fetch_failed.clone())
}

/// Resolve the `gh` executable from the override, the current PATH and the
/// usual install locations (a Finder-launched app inherits a minimal PATH).
fn resolve_gh() -> Option<PathBuf> {
    let override_path = std::env::var_os("GENTLE_GH");
    let path_env = std::env::var_os("PATH");
    let home = dirs::home_dir();
    resolve_gh_with(
        override_path.as_deref(),
        path_env.as_deref(),
        home.as_deref(),
        &|path| path.is_file(),
    )
}

fn resolve_gh_with(
    override_path: Option<&OsStr>,
    path_env: Option<&OsStr>,
    home: Option<&Path>,
    exists: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(value) = override_path.filter(|path| !path.is_empty())
        && let Some(found) = find_program(value, path_env, exists)
    {
        return Some(found);
    }
    if let Some(found) = find_program(OsStr::new("gh"), path_env, exists) {
        return Some(found);
    }
    fallback_candidates(home)
        .into_iter()
        .find(|candidate| exists(candidate))
}

fn find_program(
    program: &OsStr,
    path_env: Option<&OsStr>,
    exists: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let program = Path::new(program);
    if program.is_absolute() || program.components().count() > 1 {
        return exists(program).then(|| program.to_path_buf());
    }
    for dir in path_env.into_iter().flat_map(std::env::split_paths) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for name in executable_names(program.as_os_str()) {
            let candidate = dir.join(name);
            if exists(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn executable_names(program: &OsStr) -> Vec<OsString> {
    #[cfg(not(windows))]
    {
        vec![program.to_os_string()]
    }
    #[cfg(windows)]
    {
        let name = program.to_string_lossy();
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat") {
            vec![program.to_os_string()]
        } else {
            vec![
                OsString::from(format!("{name}.exe")),
                OsString::from(format!("{name}.cmd")),
                program.to_os_string(),
            ]
        }
    }
}

fn fallback_candidates(home: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(not(windows))]
    {
        candidates.push(PathBuf::from("/opt/homebrew/bin/gh"));
        candidates.push(PathBuf::from("/usr/local/bin/gh"));
        candidates.push(PathBuf::from("/usr/bin/gh"));
    }
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("ProgramFiles") {
            candidates.push(PathBuf::from(dir).join("GitHub CLI").join("gh.exe"));
        }
        if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(
                PathBuf::from(dir)
                    .join("GitHubCLI")
                    .join("bin")
                    .join("gh.exe"),
            );
        }
    }
    if let Some(home) = home {
        #[cfg(windows)]
        let name = "gh.exe";
        #[cfg(not(windows))]
        let name = "gh";
        candidates.push(home.join(".local").join("bin").join(name));
        candidates.push(home.join(".cargo").join("bin").join(name));
    }
    candidates
}

fn path_with_program_dir(program: &Path, base: &OsStr) -> OsString {
    let Some(dir) = program.parent().filter(|dir| !dir.as_os_str().is_empty()) else {
        return base.to_os_string();
    };
    std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(base)))
        .unwrap_or_else(|_| base.to_os_string())
}

/// Runs `gh` with `args` read-only. Never prints or stores its stderr, which
/// could carry an account name or token hint; only the localized cause is
/// returned.
fn run_gh(args: &[&str], words: &Words) -> Result<String, String> {
    let program = resolve_gh().ok_or_else(|| words.gh_missing.clone())?;
    let mut command = pi_rpc::command(&program);
    command.args(args).stdin(Stdio::null()).env(
        "PATH",
        path_with_program_dir(&program, &pi_rpc::child_path()),
    );
    let output = match command.output() {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(words.gh_missing.clone());
        }
        Err(_) => return Err(words.fetch_failed.clone()),
    };
    if !output.status.success() {
        return Err(classify_failure(
            &String::from_utf8_lossy(&output.stderr),
            words,
        ));
    }
    String::from_utf8(output.stdout).map_err(|_| words.fetch_failed.clone())
}

/// Map `gh`'s stderr onto the right localized cause.
pub fn classify_failure(stderr: &str, words: &Words) -> String {
    let lower = stderr.to_ascii_lowercase();
    const LOGIN: [&str; 10] = [
        "not logged into",
        "not logged in",
        "gh auth login",
        "no oauth token",
        "bad credentials",
        "authentication failed",
        "requires authentication",
        "http 401",
        "http 403",
        "unauthorized",
    ];
    if LOGIN.iter().any(|needle| lower.contains(needle)) {
        return words.gh_not_logged_in.clone();
    }
    words.fetch_failed.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words() -> Words {
        Words {
            not_github: "not github".into(),
            gh_missing: "missing".into(),
            gh_not_logged_in: "login".into(),
            fetch_failed: "failed".into(),
        }
    }

    #[test]
    fn gh_resolution_prefers_gentle_gh_then_path_then_fallback_locations() {
        let root = crate::TestDir::new();
        let name = if cfg!(windows) { "gh.exe" } else { "gh" };
        let custom = root.0.join("custom").join(name);
        let path_dir = root.0.join("bin");
        let path_gh = path_dir.join(name);
        let home = root.0.join("home");
        let local = home.join(".local").join("bin").join(name);
        let cargo = home.join(".cargo").join("bin").join(name);
        let probes = [
            custom.clone(),
            path_gh.clone(),
            local.clone(),
            cargo.clone(),
        ];
        let path_env = std::env::join_paths([&path_dir]).unwrap();
        let exists = |path: &Path| probes.iter().any(|probe| probe == path);

        assert_eq!(
            resolve_gh_with(
                Some(custom.as_os_str()),
                Some(path_env.as_os_str()),
                Some(&home),
                &exists
            ),
            Some(custom.clone())
        );
        assert_eq!(
            resolve_gh_with(None, Some(path_env.as_os_str()), Some(&home), &exists),
            Some(path_gh.clone())
        );
        assert_eq!(
            resolve_gh_with(
                Some(root.0.join("missing").as_os_str()),
                Some(path_env.as_os_str()),
                Some(&home),
                &exists
            ),
            Some(path_gh)
        );
        assert_eq!(
            resolve_gh_with(None, None, Some(&home), &exists),
            Some(local)
        );
        let cargo_only = |path: &Path| path == cargo;
        assert_eq!(
            resolve_gh_with(None, None, Some(&home), &cargo_only),
            Some(cargo)
        );
        let none = |_: &Path| false;
        assert_eq!(
            resolve_gh_with(
                Some(Path::new("missing").as_os_str()),
                Some(path_env.as_os_str()),
                Some(&home),
                &none
            ),
            None
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn gh_resolution_uses_the_usual_unix_install_locations_in_order() {
        let home = Path::new("/home/tester");
        let candidates = [
            PathBuf::from("/opt/homebrew/bin/gh"),
            PathBuf::from("/usr/local/bin/gh"),
            PathBuf::from("/usr/bin/gh"),
            home.join(".local/bin/gh"),
            home.join(".cargo/bin/gh"),
        ];
        for start in 0..candidates.len() {
            let present = candidates[start..].to_vec();
            let exists = |path: &Path| present.iter().any(|probe| probe == path);
            assert_eq!(
                resolve_gh_with(None, None, Some(home), &exists),
                Some(candidates[start].clone())
            );
        }
    }

    #[test]
    fn gh_child_path_includes_the_resolved_directory() {
        let root = crate::TestDir::new();
        let bin = root.0.join("gh-bin");
        let other = root.0.join("other-bin");
        let program = bin.join(if cfg!(windows) { "gh.exe" } else { "gh" });
        let base = std::env::join_paths([&other]).unwrap();
        let path = path_with_program_dir(&program, &base);
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(dirs.first(), Some(&bin));
        assert!(dirs.contains(&other));
    }

    #[test]
    fn github_command_errors_name_the_cause() {
        let words = words();
        for stderr in [
            "To get started with GitHub CLI, please run:  gh auth login",
            "not logged into any GitHub hosts. To log in, run: gh auth login",
            "HTTP 401: Bad credentials (https://api.github.com/graphql)",
            "HTTP 403: Resource not accessible by integration",
        ] {
            assert_eq!(
                classify_failure(stderr, &words),
                words.gh_not_logged_in,
                "{stderr}"
            );
        }
        assert_eq!(
            classify_failure(
                "Could not resolve to a Repository with the name 'o/r'.",
                &words
            ),
            words.fetch_failed
        );
    }
}
