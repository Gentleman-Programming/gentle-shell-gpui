//! The GitHub panel's models and the parsers for what the `gh` CLI prints:
//! the repository slug a git remote points at, issues, pull requests, their
//! details and recent workflow runs. The app runs `gh`; this module only
//! reads its JSON output.

use std::fmt;

use serde_json::{Map, Value};

/// A GitHub repository as `owner/name`.
#[derive(Debug, Clone, PartialEq)]
pub struct RepoSlug {
    pub owner: String,
    pub name: String,
}

impl fmt::Display for RepoSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// The prefixes a GitHub remote URL is written with.
const GITHUB_PREFIXES: [&str; 3] = [
    "https://github.com/",
    "ssh://git@github.com/",
    "git@github.com:",
];

/// The GitHub repository a git remote URL points at: `https://github.com/o/r`,
/// `git@github.com:o/r` or `ssh://git@github.com/o/r`, with or without a
/// trailing `.git` or slash. `None` for any other host or path shape.
pub fn repo_from_remote(remote: &str) -> Option<RepoSlug> {
    let path = GITHUB_PREFIXES
        .iter()
        .find_map(|prefix| remote.strip_prefix(prefix))?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return None;
    }
    Some(RepoSlug {
        owner: owner.to_string(),
        name: name.to_string(),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub author: String,
    pub labels: Vec<String>,
    pub updated_at: String,
}

/// Parse `gh issue list --json number,title,state,author,labels,updatedAt`.
pub fn parse_issues(json: &str) -> Result<Vec<Issue>, String> {
    objects(json, "issue")?
        .into_iter()
        .map(|issue| {
            Ok(Issue {
                number: number(&issue, "issue")?,
                title: text(&issue, "title"),
                state: text(&issue, "state"),
                author: author(&issue),
                labels: labels(&issue),
                updated_at: text(&issue, "updatedAt"),
            })
        })
        .collect()
}

fn labels(issue: &Map<String, Value>) -> Vec<String> {
    issue
        .get("labels")
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| label.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChecksSummary {
    pub passing: u32,
    pub failing: u32,
    pub pending: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub branch: String,
    pub author: String,
    pub draft: bool,
    pub review_decision: String,
    pub checks: ChecksSummary,
    pub updated_at: String,
}

/// Parse `gh pr list --json number,title,state,headRefName,author,isDraft,reviewDecision,statusCheckRollup,updatedAt`.
pub fn parse_pull_requests(json: &str) -> Result<Vec<PullRequest>, String> {
    objects(json, "pull request")?
        .into_iter()
        .map(|pull| {
            Ok(PullRequest {
                number: number(&pull, "pull request")?,
                title: text(&pull, "title"),
                state: text(&pull, "state"),
                branch: text(&pull, "headRefName"),
                author: author(&pull),
                draft: pull
                    .get("isDraft")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                review_decision: text(&pull, "reviewDecision"),
                checks: checks_summary(pull.get("statusCheckRollup")),
                updated_at: text(&pull, "updatedAt"),
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Comment {
    pub author: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IssueDetail {
    pub title: String,
    pub body: String,
    pub state: String,
    pub author: String,
    pub labels: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    pub comments: Vec<Comment>,
}

/// Parse `gh issue view <number> --json title,body,state,author,labels,createdAt,updatedAt,comments`.
pub fn parse_issue_detail(json: &str) -> Result<IssueDetail, String> {
    let issue = object(json, "issue")?;
    Ok(IssueDetail {
        title: text(&issue, "title"),
        body: text(&issue, "body"),
        state: text(&issue, "state"),
        author: author(&issue),
        labels: labels(&issue),
        created_at: text(&issue, "createdAt"),
        updated_at: text(&issue, "updatedAt"),
        comments: comments(&issue),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct PullRequestDetail {
    pub title: String,
    pub body: String,
    pub state: String,
    pub author: String,
    pub head_branch: String,
    pub base_branch: String,
    pub review_decision: String,
    pub checks: ChecksSummary,
    pub created_at: String,
    pub updated_at: String,
    pub comments: Vec<Comment>,
}

/// Parse `gh pr view <number> --json title,body,state,author,headRefName,baseRefName,reviewDecision,statusCheckRollup,createdAt,updatedAt,comments`.
pub fn parse_pull_request_detail(json: &str) -> Result<PullRequestDetail, String> {
    let pull = object(json, "pull request")?;
    Ok(PullRequestDetail {
        title: text(&pull, "title"),
        body: text(&pull, "body"),
        state: text(&pull, "state"),
        author: author(&pull),
        head_branch: text(&pull, "headRefName"),
        base_branch: text(&pull, "baseRefName"),
        review_decision: text(&pull, "reviewDecision"),
        checks: checks_summary(pull.get("statusCheckRollup")),
        created_at: text(&pull, "createdAt"),
        updated_at: text(&pull, "updatedAt"),
        comments: comments(&pull),
    })
}

fn comments(object: &Map<String, Value>) -> Vec<Comment> {
    object
        .get("comments")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_object)
                .map(|comment| Comment {
                    author: author(comment),
                    body: text(comment, "body"),
                })
                .collect()
        })
        .unwrap_or_default()
}

enum Verdict {
    Passing,
    Failing,
    Pending,
}

/// The checks a pull request's `statusCheckRollup` carries: a `CheckRun`
/// reports a `conclusion`, a `StatusContext` a `state`.
fn checks_summary(rollup: Option<&Value>) -> ChecksSummary {
    let mut summary = ChecksSummary {
        passing: 0,
        failing: 0,
        pending: 0,
    };
    let entries = rollup
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for entry in entries.iter().filter(|entry| entry.is_object()) {
        let verdict = if entry.get("conclusion").is_some() {
            check_run(
                entry
                    .get("conclusion")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
        } else {
            status_context(
                entry
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
        };
        match verdict {
            Verdict::Passing => summary.passing += 1,
            Verdict::Failing => summary.failing += 1,
            Verdict::Pending => summary.pending += 1,
        }
    }
    summary
}

fn check_run(conclusion: &str) -> Verdict {
    match conclusion {
        "SUCCESS" | "NEUTRAL" | "SKIPPED" => Verdict::Passing,
        "FAILURE" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
            Verdict::Failing
        }
        _ => Verdict::Pending,
    }
}

fn status_context(state: &str) -> Verdict {
    match state {
        "SUCCESS" => Verdict::Passing,
        "FAILURE" | "ERROR" => Verdict::Failing,
        _ => Verdict::Pending,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowRun {
    pub id: u64,
    pub workflow: String,
    pub title: String,
    pub branch: String,
    pub status: String,
    pub conclusion: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunStep {
    pub name: String,
    pub status: String,
    pub conclusion: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunJob {
    pub name: String,
    pub status: String,
    pub conclusion: String,
    pub steps: Vec<RunStep>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunDetail {
    pub workflow: String,
    pub title: String,
    pub branch: String,
    pub event: String,
    pub status: String,
    pub conclusion: String,
    pub created_at: String,
    pub updated_at: String,
    pub jobs: Vec<RunJob>,
}

/// Which workflow runs the CI section shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFilter {
    /// Not yet completed: queued, in progress, waiting, pending or requested.
    Run,
    Success,
    Failed,
}

impl RunFilter {
    pub const ALL: [Self; 3] = [Self::Run, Self::Success, Self::Failed];

    pub fn matches(&self, run: &WorkflowRun) -> bool {
        let completed = run.status.trim().eq_ignore_ascii_case("completed");
        let conclusion = run.conclusion.trim();
        match self {
            Self::Run => !completed,
            Self::Success => completed && conclusion.eq_ignore_ascii_case("success"),
            Self::Failed => {
                completed
                    && matches!(
                        conclusion.to_ascii_lowercase().as_str(),
                        "failure"
                            | "timed_out"
                            | "cancelled"
                            | "action_required"
                            | "startup_failure"
                            | "stale"
                    )
            }
        }
    }
}

/// Whether a shell command an agent runs can change GitHub state, so the
/// GitHub panel should refresh: a `git push` or a `gh` subcommand invocation,
/// including after path prefixes, wrappers, git global flags and shell
/// chains (`&&`, `;`, `|`, newlines). Quoted mentions such as `echo 'git push'`
/// are not commands.
pub fn command_refreshes_github(command: &str) -> bool {
    command_segments(command).into_iter().any(|segment| {
        let start = segment_program_start(&segment);
        let Some(program) = segment.get(start).map(|word| command_program_name(word)) else {
            return false;
        };
        match program {
            "git" => git_runs_push(&segment[start + 1..]),
            "gh" => gh_runs_subcommand(&segment[start + 1..]),
            _ => false,
        }
    })
}

fn command_segments(command: &str) -> Vec<Vec<String>> {
    let mut segments = Vec::new();
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    let finish_word = |tokens: &mut Vec<String>, current: &mut String, started: &mut bool| {
        if *started {
            tokens.push(std::mem::take(current));
            *started = false;
        }
    };
    let finish_segment = |segments: &mut Vec<Vec<String>>, tokens: &mut Vec<String>| {
        if !tokens.is_empty() {
            segments.push(std::mem::take(tokens));
        }
    };
    for c in command.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c == '\n' || c == ';' || c == '|' || c == '&' => {
                finish_word(&mut tokens, &mut current, &mut started);
                finish_segment(&mut segments, &mut tokens);
            }
            None if c.is_whitespace() => {
                finish_word(&mut tokens, &mut current, &mut started);
            }
            None => {
                current.push(c);
                started = true;
            }
        }
    }
    finish_word(&mut tokens, &mut current, &mut started);
    finish_segment(&mut segments, &mut tokens);
    segments
}

fn segment_program_start(segment: &[String]) -> usize {
    let token = |at: usize| segment.get(at).map(String::as_str);
    let mut at = 0;
    while token(at).is_some_and(is_shell_assignment) {
        at += 1;
    }
    while token(at).is_some_and(|word| {
        matches!(word, "env" | "sudo" | "nohup" | "exec" | "command")
            || word.eq_ignore_ascii_case("cmd")
            || word.eq_ignore_ascii_case("start")
    }) {
        at += 1;
        while token(at).is_some_and(|word| {
            word.starts_with('-')
                || is_cmd_flag(word)
                || word.is_empty()
                || is_shell_assignment(word)
        }) {
            at += 1;
        }
    }
    at
}

fn is_shell_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_cmd_flag(word: &str) -> bool {
    word.strip_prefix('/').is_some_and(|rest| {
        !rest.is_empty() && rest.len() <= 8 && rest.chars().all(|c| c.is_ascii_alphabetic())
    })
}

fn command_program_name(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    if name
        .get(name.len().saturating_sub(4)..)
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".exe"))
    {
        &name[..name.len() - 4]
    } else {
        name
    }
}

fn git_option_takes_value(word: &str) -> bool {
    matches!(
        word,
        "-C" | "-c"
            | "--git-dir"
            | "--work-tree"
            | "--namespace"
            | "--super-prefix"
            | "--config-env"
    )
}

fn git_runs_push(args: &[String]) -> bool {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        if word == "--" {
            at += 1;
            continue;
        }
        if !word.starts_with('-') {
            return word == "push";
        }
        if git_option_takes_value(word) {
            at += 2;
        } else {
            at += 1;
        }
    }
    false
}

fn gh_runs_subcommand(args: &[String]) -> bool {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        if word == "--" {
            return args.get(at + 1).is_some_and(|next| !next.starts_with('-'));
        }
        if !word.starts_with('-') {
            return true;
        }
        if matches!(word.as_str(), "--repo" | "-R" | "--hostname") {
            at += 2;
        } else {
            at += 1;
        }
    }
    false
}

/// Parse `gh run list --json workflowName,displayTitle,headBranch,status,conclusion,updatedAt,databaseId`.
pub fn parse_runs(json: &str) -> Result<Vec<WorkflowRun>, String> {
    objects(json, "run")?
        .into_iter()
        .map(|run| {
            let workflow =
                workflow_name(&run).ok_or_else(|| "run without a workflow".to_string())?;
            Ok(WorkflowRun {
                id: run.get("databaseId").and_then(Value::as_u64).unwrap_or(0),
                workflow,
                title: text(&run, "displayTitle"),
                branch: text(&run, "headBranch"),
                status: text(&run, "status"),
                conclusion: text(&run, "conclusion"),
                updated_at: text(&run, "updatedAt"),
            })
        })
        .collect()
}

/// Parse `gh run view <id> --json workflowName,displayTitle,headBranch,event,status,conclusion,createdAt,updatedAt,jobs`.
pub fn parse_run_detail(json: &str) -> Result<RunDetail, String> {
    let run = object(json, "run")?;
    Ok(RunDetail {
        workflow: workflow_name(&run).unwrap_or_default(),
        title: text(&run, "displayTitle"),
        branch: text(&run, "headBranch"),
        event: text(&run, "event"),
        status: text(&run, "status"),
        conclusion: text(&run, "conclusion"),
        created_at: text(&run, "createdAt"),
        updated_at: text(&run, "updatedAt"),
        jobs: jobs(&run),
    })
}

fn jobs(run: &Map<String, Value>) -> Vec<RunJob> {
    run.get("jobs")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_object)
                .map(|job| RunJob {
                    name: text(job, "name"),
                    status: text(job, "status"),
                    conclusion: text(job, "conclusion"),
                    steps: steps(job),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn steps(job: &Map<String, Value>) -> Vec<RunStep> {
    job.get("steps")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_object)
                .map(|step| RunStep {
                    name: text(step, "name"),
                    status: text(step, "status"),
                    conclusion: text(step, "conclusion"),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `workflowName`, falling back to `name` for an older `gh`.
fn workflow_name(run: &Map<String, Value>) -> Option<String> {
    ["workflowName", "name"]
        .iter()
        .find_map(|key| run.get(*key).and_then(Value::as_str))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

fn objects(json: &str, what: &str) -> Result<Vec<Map<String, Value>>, String> {
    let value: Value = serde_json::from_str(json).map_err(|_| "invalid JSON".to_string())?;
    match value {
        Value::Array(items) => items
            .into_iter()
            .map(|item| match item {
                Value::Object(object) => Ok(object),
                _ => Err(format!("{what} entry is not an object")),
            })
            .collect(),
        _ => Err("expected a JSON array".to_string()),
    }
}

fn object(json: &str, what: &str) -> Result<Map<String, Value>, String> {
    let value: Value = serde_json::from_str(json).map_err(|_| "invalid JSON".to_string())?;
    match value {
        Value::Object(object) => Ok(object),
        _ => Err(format!("expected a JSON object for the {what}")),
    }
}

fn text(object: &Map<String, Value>, key: &str) -> String {
    object
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn number(object: &Map<String, Value>, what: &str) -> Result<u64, String> {
    object
        .get("number")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{what} without a number"))
}

fn author(object: &Map<String, Value>) -> String {
    object
        .get("author")
        .and_then(|author| author.get("login"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::{
        ChecksSummary, Comment, Issue, IssueDetail, PullRequest, PullRequestDetail, RepoSlug,
        RunDetail, RunFilter, RunJob, RunStep, WorkflowRun, command_refreshes_github,
        parse_issue_detail, parse_issues, parse_pull_request_detail, parse_pull_requests,
        parse_run_detail, parse_runs, repo_from_remote,
    };

    fn slug(owner: &str, name: &str) -> Option<RepoSlug> {
        Some(RepoSlug {
            owner: owner.to_string(),
            name: name.to_string(),
        })
    }

    #[test]
    fn a_github_remote_names_its_repository() {
        assert_eq!(repo_from_remote("https://github.com/o/r"), slug("o", "r"));
        assert_eq!(
            repo_from_remote("https://github.com/o/r.git"),
            slug("o", "r")
        );
        assert_eq!(repo_from_remote("https://github.com/o/r/"), slug("o", "r"));
        assert_eq!(
            repo_from_remote("https://github.com/o/r.git/"),
            slug("o", "r")
        );
        assert_eq!(repo_from_remote("git@github.com:o/r"), slug("o", "r"));
        assert_eq!(repo_from_remote("git@github.com:o/r.git"), slug("o", "r"));
        assert_eq!(repo_from_remote("ssh://git@github.com/o/r"), slug("o", "r"));
        assert_eq!(
            repo_from_remote("ssh://git@github.com/o/r.git"),
            slug("o", "r")
        );
        assert_eq!(
            repo_from_remote("ssh://git@github.com/o/r/"),
            slug("o", "r")
        );
    }

    #[test]
    fn the_slug_prints_owner_and_name() {
        assert_eq!(slug("o", "r").unwrap().to_string(), "o/r");
    }

    #[test]
    fn other_hosts_paths_and_garbage_are_not_github() {
        for remote in [
            "",
            "not a url",
            "https://gitlab.com/o/r",
            "https://gitlab.com/o/r.git",
            "git@gitlab.com:o/r.git",
            "ssh://git@gitlab.com/o/r",
            "https://github.com/",
            "https://github.com/owner-only",
            "https://github.com/o/r/extra",
            "git@github.com:o/r/extra",
            "https://github.com/o",
            "/local/path/repo",
            "git@github.com:o/.git",
            "https://github.com//r",
            "https://notgithub.com/o/r",
        ] {
            assert_eq!(repo_from_remote(remote), None, "{remote}");
        }
    }

    #[test]
    fn an_issue_payload_becomes_issues() {
        let json = r#"[
            {
                "number": 12,
                "title": "Fix the login screen",
                "state": "OPEN",
                "author": { "login": "ana" },
                "labels": [ { "name": "bug" }, { "name": "ui" } ],
                "updatedAt": "2024-05-01T10:00:00Z"
            },
            {
                "number": 13,
                "title": "Add the panel",
                "state": "CLOSED",
                "author": { "login": "bo" },
                "labels": [],
                "updatedAt": "2024-05-02T11:30:00Z"
            }
        ]"#;
        assert_eq!(
            parse_issues(json),
            Ok(vec![
                Issue {
                    number: 12,
                    title: "Fix the login screen".to_string(),
                    state: "OPEN".to_string(),
                    author: "ana".to_string(),
                    labels: vec!["bug".to_string(), "ui".to_string()],
                    updated_at: "2024-05-01T10:00:00Z".to_string(),
                },
                Issue {
                    number: 13,
                    title: "Add the panel".to_string(),
                    state: "CLOSED".to_string(),
                    author: "bo".to_string(),
                    labels: Vec::new(),
                    updated_at: "2024-05-02T11:30:00Z".to_string(),
                },
            ])
        );
    }

    #[test]
    fn an_empty_issue_list_is_empty() {
        assert_eq!(parse_issues("[]"), Ok(Vec::new()));
    }

    #[test]
    fn issues_tolerate_missing_optional_fields() {
        let json = r#"[
            { "number": 7, "title": "Bare" }
        ]"#;
        assert_eq!(
            parse_issues(json),
            Ok(vec![Issue {
                number: 7,
                title: "Bare".to_string(),
                state: String::new(),
                author: String::new(),
                labels: Vec::new(),
                updated_at: String::new(),
            }])
        );
    }

    #[test]
    fn a_pull_request_payload_becomes_pull_requests() {
        let json = r#"[
            {
                "number": 33,
                "title": "Add the GitHub panel",
                "state": "OPEN",
                "headRefName": "feat/1404-github-panel",
                "author": { "login": "ana" },
                "isDraft": true,
                "reviewDecision": "APPROVED",
                "statusCheckRollup": [
                    { "__typename": "CheckRun", "conclusion": "SUCCESS" },
                    { "__typename": "CheckRun", "conclusion": "NEUTRAL" },
                    { "__typename": "CheckRun", "conclusion": "SKIPPED" },
                    { "__typename": "CheckRun", "conclusion": "FAILURE" },
                    { "__typename": "CheckRun", "conclusion": "CANCELLED" },
                    { "__typename": "CheckRun", "conclusion": "TIMED_OUT" },
                    { "__typename": "CheckRun", "conclusion": "ACTION_REQUIRED" },
                    { "__typename": "CheckRun", "conclusion": "STARTUP_FAILURE" },
                    { "__typename": "CheckRun", "conclusion": null, "status": "IN_PROGRESS" },
                    { "__typename": "CheckRun", "conclusion": "" },
                    { "__typename": "StatusContext", "state": "SUCCESS" },
                    { "__typename": "StatusContext", "state": "FAILURE" },
                    { "__typename": "StatusContext", "state": "ERROR" },
                    { "__typename": "StatusContext", "state": "PENDING" }
                ],
                "updatedAt": "2024-05-03T09:15:00Z"
            }
        ]"#;
        assert_eq!(
            parse_pull_requests(json),
            Ok(vec![PullRequest {
                number: 33,
                title: "Add the GitHub panel".to_string(),
                state: "OPEN".to_string(),
                branch: "feat/1404-github-panel".to_string(),
                author: "ana".to_string(),
                draft: true,
                review_decision: "APPROVED".to_string(),
                checks: ChecksSummary {
                    passing: 4,
                    failing: 7,
                    pending: 3,
                },
                updated_at: "2024-05-03T09:15:00Z".to_string(),
            }])
        );
    }

    #[test]
    fn an_empty_pull_request_list_is_empty() {
        assert_eq!(parse_pull_requests("[]"), Ok(Vec::new()));
    }

    #[test]
    fn pull_requests_tolerate_missing_optional_fields() {
        let json = r#"[
            {
                "number": 34,
                "title": "No checks yet",
                "headRefName": "fix/34",
                "isDraft": false,
                "reviewDecision": null,
                "statusCheckRollup": []
            },
            {
                "number": 35,
                "title": "Bare"
            }
        ]"#;
        assert_eq!(
            parse_pull_requests(json),
            Ok(vec![
                PullRequest {
                    number: 34,
                    title: "No checks yet".to_string(),
                    state: String::new(),
                    branch: "fix/34".to_string(),
                    author: String::new(),
                    draft: false,
                    review_decision: String::new(),
                    checks: ChecksSummary {
                        passing: 0,
                        failing: 0,
                        pending: 0,
                    },
                    updated_at: String::new(),
                },
                PullRequest {
                    number: 35,
                    title: "Bare".to_string(),
                    state: String::new(),
                    branch: String::new(),
                    author: String::new(),
                    draft: false,
                    review_decision: String::new(),
                    checks: ChecksSummary {
                        passing: 0,
                        failing: 0,
                        pending: 0,
                    },
                    updated_at: String::new(),
                },
            ])
        );
    }

    #[test]
    fn a_run_payload_becomes_runs() {
        let json = r#"[
            {
                "workflowName": "CI",
                "displayTitle": "Fix the login screen",
                "headBranch": "main",
                "status": "completed",
                "conclusion": null,
                "updatedAt": "2024-05-04T08:00:00Z",
                "databaseId": 1001
            },
            {
                "workflowName": "Release",
                "displayTitle": "Publish 1.2.3",
                "headBranch": "release/1.2.3",
                "status": "completed",
                "conclusion": "SUCCESS",
                "updatedAt": "2024-05-04T09:00:00Z",
                "databaseId": 1002
            }
        ]"#;
        assert_eq!(
            parse_runs(json),
            Ok(vec![
                WorkflowRun {
                    id: 1001,
                    workflow: "CI".to_string(),
                    title: "Fix the login screen".to_string(),
                    branch: "main".to_string(),
                    status: "completed".to_string(),
                    conclusion: String::new(),
                    updated_at: "2024-05-04T08:00:00Z".to_string(),
                },
                WorkflowRun {
                    id: 1002,
                    workflow: "Release".to_string(),
                    title: "Publish 1.2.3".to_string(),
                    branch: "release/1.2.3".to_string(),
                    status: "completed".to_string(),
                    conclusion: "SUCCESS".to_string(),
                    updated_at: "2024-05-04T09:00:00Z".to_string(),
                },
            ])
        );
    }

    #[test]
    fn an_empty_run_list_is_empty() {
        assert_eq!(parse_runs("[]"), Ok(Vec::new()));
    }

    #[test]
    fn runs_tolerate_missing_optional_fields() {
        let json = r#"[
            {
                "name": "CI",
                "displayTitle": "Older gh",
                "headBranch": "main",
                "status": "in_progress",
                "databaseId": 42
            },
            {
                "workflowName": "Deploy",
                "displayTitle": "Bare"
            }
        ]"#;
        assert_eq!(
            parse_runs(json),
            Ok(vec![
                WorkflowRun {
                    id: 42,
                    workflow: "CI".to_string(),
                    title: "Older gh".to_string(),
                    branch: "main".to_string(),
                    status: "in_progress".to_string(),
                    conclusion: String::new(),
                    updated_at: String::new(),
                },
                WorkflowRun {
                    id: 0,
                    workflow: "Deploy".to_string(),
                    title: "Bare".to_string(),
                    branch: String::new(),
                    status: String::new(),
                    conclusion: String::new(),
                    updated_at: String::new(),
                },
            ])
        );
    }

    #[test]
    fn a_run_detail_parses_jobs_and_steps() {
        let json = r#"{
            "workflowName": "CI",
            "displayTitle": "Fix the login screen",
            "headBranch": "feat/1404-github-panel",
            "event": "pull_request",
            "status": "completed",
            "conclusion": "success",
            "createdAt": "2024-05-04T08:00:00Z",
            "updatedAt": "2024-05-04T08:05:00Z",
            "jobs": [
                {
                    "name": "test",
                    "status": "completed",
                    "conclusion": "success",
                    "steps": [
                        { "name": "checkout", "status": "completed", "conclusion": "success" },
                        { "name": "cargo test", "status": "completed", "conclusion": "failure" }
                    ]
                },
                {
                    "name": "lint",
                    "status": "in_progress",
                    "conclusion": null,
                    "steps": []
                }
            ]
        }"#;
        assert_eq!(
            parse_run_detail(json),
            Ok(RunDetail {
                workflow: "CI".to_string(),
                title: "Fix the login screen".to_string(),
                branch: "feat/1404-github-panel".to_string(),
                event: "pull_request".to_string(),
                status: "completed".to_string(),
                conclusion: "success".to_string(),
                created_at: "2024-05-04T08:00:00Z".to_string(),
                updated_at: "2024-05-04T08:05:00Z".to_string(),
                jobs: vec![
                    RunJob {
                        name: "test".to_string(),
                        status: "completed".to_string(),
                        conclusion: "success".to_string(),
                        steps: vec![
                            RunStep {
                                name: "checkout".to_string(),
                                status: "completed".to_string(),
                                conclusion: "success".to_string(),
                            },
                            RunStep {
                                name: "cargo test".to_string(),
                                status: "completed".to_string(),
                                conclusion: "failure".to_string(),
                            },
                        ],
                    },
                    RunJob {
                        name: "lint".to_string(),
                        status: "in_progress".to_string(),
                        conclusion: String::new(),
                        steps: Vec::new(),
                    },
                ],
            })
        );
    }

    #[test]
    fn run_details_tolerate_missing_optional_fields() {
        let json = r#"{ "displayTitle": "Bare" }"#;
        assert_eq!(
            parse_run_detail(json),
            Ok(RunDetail {
                workflow: String::new(),
                title: "Bare".to_string(),
                branch: String::new(),
                event: String::new(),
                status: String::new(),
                conclusion: String::new(),
                created_at: String::new(),
                updated_at: String::new(),
                jobs: Vec::new(),
            })
        );
    }

    #[test]
    fn github_refresh_commands_are_git_push_and_gh_subcommands() {
        for command in [
            "git push",
            "git push --force-with-lease origin main",
            "/usr/bin/git push",
            "GIT_TERMINAL_PROMPT=0 git push",
            "env FOO=1 git push",
            "sudo git push",
            "git -C repo push",
            "git -C repo --no-pager push",
            "git --no-pager -C repo -c user.name=x push origin",
            "cd repo && git push",
            "npm test; git push",
            "echo ok\n git push",
            "gh pr create --fill",
            "/opt/homebrew/bin/gh pr create",
            "GH_DEBUG=1 gh run rerun 123 --failed",
            "cd repo && gh issue list",
            "gh --repo owner/name pr list",
            "gh -R owner/name run view 42",
            "git status && gh pr list",
        ] {
            assert!(command_refreshes_github(command), "{command}");
        }
        for command in [
            "",
            "git commit -m 'git push'",
            "git status",
            "git log --grep 'gh pr create'",
            "git pushup",
            "echo 'git push'",
            "echo gh pr create",
            "printf 'gh run rerun'",
            "gh",
            "gh --version",
            "/usr/bin/gh",
            "gh --help",
            "ghost pr create",
            "npm run build",
            "git -C repo status",
        ] {
            assert!(!command_refreshes_github(command), "{command}");
        }
    }

    #[test]
    fn run_filter_classifies_running_successful_and_failed_runs() {
        let run = |status: &str, conclusion: &str| WorkflowRun {
            id: 1,
            workflow: "CI".to_string(),
            title: "Build".to_string(),
            branch: "main".to_string(),
            status: status.to_string(),
            conclusion: conclusion.to_string(),
            updated_at: String::new(),
        };
        assert_eq!(
            RunFilter::ALL,
            [RunFilter::Run, RunFilter::Success, RunFilter::Failed]
        );
        for status in [
            "queued",
            "in_progress",
            "waiting",
            "pending",
            "requested",
            "",
            "mystery",
        ] {
            let candidate = run(status, "");
            assert!(RunFilter::Run.matches(&candidate), "{status}");
            assert!(!RunFilter::Success.matches(&candidate), "{status}");
            assert!(!RunFilter::Failed.matches(&candidate), "{status}");
        }
        let successful = run("completed", "success");
        assert!(!RunFilter::Run.matches(&successful));
        assert!(RunFilter::Success.matches(&successful));
        assert!(!RunFilter::Failed.matches(&successful));
        for conclusion in [
            "failure",
            "timed_out",
            "cancelled",
            "action_required",
            "startup_failure",
            "stale",
        ] {
            let failed = run("completed", conclusion);
            assert!(RunFilter::Failed.matches(&failed), "{conclusion}");
            assert!(!RunFilter::Run.matches(&failed), "{conclusion}");
            assert!(!RunFilter::Success.matches(&failed), "{conclusion}");
        }
        for conclusion in ["", "SomethingElse"] {
            let unknown = run("completed", conclusion);
            assert!(!RunFilter::Success.matches(&unknown), "{conclusion}");
            assert!(!RunFilter::Failed.matches(&unknown), "{conclusion}");
        }
    }

    #[test]
    fn pull_request_state_keeps_open_closed_and_merged() {
        let json = r#"[
            { "number": 1, "title": "Open", "state": "OPEN" },
            { "number": 2, "title": "Closed", "state": "CLOSED" },
            { "number": 3, "title": "Merged", "state": "MERGED" }
        ]"#;
        let states: Vec<String> = parse_pull_requests(json)
            .unwrap()
            .into_iter()
            .map(|pull| pull.state)
            .collect();
        assert_eq!(states, ["OPEN", "CLOSED", "MERGED"]);
    }

    #[test]
    fn issue_detail_parses_body_labels_and_comments() {
        let json = r#"{
            "title": "Fix the login screen",
            "body": "Steps to reproduce\n\nAnd a fix.",
            "state": "OPEN",
            "author": { "login": "ana" },
            "labels": [ { "name": "bug" }, { "name": "ui" } ],
            "createdAt": "2024-05-01T09:00:00Z",
            "updatedAt": "2024-05-02T10:00:00Z",
            "comments": [
                { "author": { "login": "bo" }, "body": "Looks good" },
                { "author": { "login": "cy" }, "body": "Thanks!" }
            ]
        }"#;
        assert_eq!(
            parse_issue_detail(json),
            Ok(IssueDetail {
                title: "Fix the login screen".to_string(),
                body: "Steps to reproduce\n\nAnd a fix.".to_string(),
                state: "OPEN".to_string(),
                author: "ana".to_string(),
                labels: vec!["bug".to_string(), "ui".to_string()],
                created_at: "2024-05-01T09:00:00Z".to_string(),
                updated_at: "2024-05-02T10:00:00Z".to_string(),
                comments: vec![
                    Comment {
                        author: "bo".to_string(),
                        body: "Looks good".to_string(),
                    },
                    Comment {
                        author: "cy".to_string(),
                        body: "Thanks!".to_string(),
                    },
                ],
            })
        );
    }

    #[test]
    fn pull_request_detail_parses_branches_review_checks_and_comments() {
        let json = r#"{
            "title": "Add the GitHub panel",
            "body": "Read-only panel.",
            "state": "MERGED",
            "author": { "login": "ana" },
            "headRefName": "feat/1404-github-panel",
            "baseRefName": "main",
            "reviewDecision": "APPROVED",
            "statusCheckRollup": [
                { "__typename": "CheckRun", "conclusion": "SUCCESS" },
                { "__typename": "StatusContext", "state": "FAILURE" },
                { "__typename": "StatusContext", "state": "PENDING" }
            ],
            "createdAt": "2024-05-01T09:00:00Z",
            "updatedAt": "2024-05-02T10:00:00Z",
            "comments": [
                { "author": { "login": "bo" }, "body": "Nice" }
            ]
        }"#;
        assert_eq!(
            parse_pull_request_detail(json),
            Ok(PullRequestDetail {
                title: "Add the GitHub panel".to_string(),
                body: "Read-only panel.".to_string(),
                state: "MERGED".to_string(),
                author: "ana".to_string(),
                head_branch: "feat/1404-github-panel".to_string(),
                base_branch: "main".to_string(),
                review_decision: "APPROVED".to_string(),
                checks: ChecksSummary {
                    passing: 1,
                    failing: 1,
                    pending: 1,
                },
                created_at: "2024-05-01T09:00:00Z".to_string(),
                updated_at: "2024-05-02T10:00:00Z".to_string(),
                comments: vec![Comment {
                    author: "bo".to_string(),
                    body: "Nice".to_string(),
                }],
            })
        );
    }

    #[test]
    fn details_tolerate_missing_optional_fields() {
        let json = r#"{ "title": "Bare" }"#;
        assert_eq!(
            parse_issue_detail(json),
            Ok(IssueDetail {
                title: "Bare".to_string(),
                body: String::new(),
                state: String::new(),
                author: String::new(),
                labels: Vec::new(),
                created_at: String::new(),
                updated_at: String::new(),
                comments: Vec::new(),
            })
        );
        assert_eq!(
            parse_pull_request_detail(json),
            Ok(PullRequestDetail {
                title: "Bare".to_string(),
                body: String::new(),
                state: String::new(),
                author: String::new(),
                head_branch: String::new(),
                base_branch: String::new(),
                review_decision: String::new(),
                checks: ChecksSummary {
                    passing: 0,
                    failing: 0,
                    pending: 0,
                },
                created_at: String::new(),
                updated_at: String::new(),
                comments: Vec::new(),
            })
        );
    }

    #[test]
    fn detail_parsers_reject_bad_json_and_wrong_shapes() {
        for bad in ["", "{", "not json", "[]", "[{}]", "\"text\"", "42"] {
            assert!(parse_issue_detail(bad).is_err(), "issue detail {bad}");
            assert!(
                parse_pull_request_detail(bad).is_err(),
                "pull request detail {bad}"
            );
            assert!(parse_run_detail(bad).is_err(), "run detail {bad}");
        }
    }

    #[test]
    fn malformed_json_and_wrong_shapes_are_errors() {
        for bad in ["", "{", "not json", "{}", "\"text\"", "42", "[1]", "[{}]"] {
            assert!(parse_issues(bad).is_err(), "issues {bad}");
            assert!(parse_pull_requests(bad).is_err(), "pulls {bad}");
            assert!(parse_runs(bad).is_err(), "runs {bad}");
        }
        assert!(parse_issues("[{\"title\":\"no number\"}]").is_err());
        assert!(parse_pull_requests("[{\"title\":\"no number\"}]").is_err());
    }
}
