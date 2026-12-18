//! Reads one repository's GitHub issues, pull requests, their details and
//! workflow runs with the `gh` CLI: the app reuses the person's existing `gh`
//! login and stores no token. Everything here runs off the UI thread and only
//! reads.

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

/// Runs `gh` with `args` read-only. Never prints or stores its stderr, which
/// could carry an account name or token hint; only the localized cause is
/// returned.
fn run_gh(args: &[&str], words: &Words) -> Result<String, String> {
    let output = match pi_rpc::command("gh")
        .args(args)
        .stdin(Stdio::null())
        .output()
    {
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
