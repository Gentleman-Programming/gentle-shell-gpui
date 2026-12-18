//! GitHub: a read-only right-dock panel with the session folder's repository
//! issues, open pull requests and recent CI runs, read through the `gh` CLI
//! as the person signed in there. No token is stored and nothing is written to
//! GitHub.

mod fetch;
mod view;

use gentle_core::git::github::{Issue, PullRequest, RepoSlug, WorkflowRun};
use gpui_kit::*;

use crate::features::git::Folder;
use crate::shared::language;

pub enum GithubEvent {
    Close,
}

impl EventEmitter<GithubEvent> for GithubView {}

pub struct GithubView {
    folder: Folder,
    repo: Option<RepoSlug>,
    issues: Vec<Issue>,
    pull_requests: Vec<PullRequest>,
    runs: Vec<WorkflowRun>,
    loading: bool,
    error: Option<String>,
    _load: Task<()>,
}

impl GithubView {
    pub fn new_docked(folder: Folder, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            folder,
            repo: None,
            issues: Vec::new(),
            pull_requests: Vec::new(),
            runs: Vec::new(),
            loading: false,
            error: None,
            _load: Task::ready(()),
        };
        this.reload(cx);
        this
    }

    /// Read for `folder` from now on, starting again when it changed.
    pub fn read_for(&mut self, folder: Folder, cx: &mut Context<Self>) {
        if self.folder == folder {
            return;
        }
        self.folder = folder;
        self.repo = None;
        self.issues.clear();
        self.pull_requests.clear();
        self.runs.clear();
        self.error = None;
        self.reload(cx);
    }

    fn words(cx: &App) -> fetch::Words {
        fetch::Words {
            not_github: language::text(cx, "github.error.not_github"),
            gh_missing: language::text(cx, "github.error.gh_missing"),
            gh_not_logged_in: language::text(cx, "github.error.gh_not_logged_in"),
            fetch_failed: language::text(cx, "github.error.fetch"),
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        let words = Self::words(cx);
        self.loading = true;
        self.error = None;
        self._load = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { fetch::load(&folder, &words) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(snapshot) => {
                        this.repo = Some(snapshot.repo);
                        this.issues = snapshot.issues;
                        this.pull_requests = snapshot.pull_requests;
                        this.runs = snapshot.runs;
                        this.error = None;
                    }
                    Err(error) => {
                        this.repo = None;
                        this.issues.clear();
                        this.pull_requests.clear();
                        this.runs.clear();
                        this.error = Some(error);
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gentle_core::locale::Catalog;

    const KEYS: [&str; 19] = [
        "github.title",
        "github.loading",
        "github.refresh",
        "github.retry",
        "github.section.issues",
        "github.section.pull_requests",
        "github.section.ci",
        "github.empty.issues",
        "github.empty.pull_requests",
        "github.empty.runs",
        "github.error.not_github",
        "github.error.gh_missing",
        "github.error.gh_not_logged_in",
        "github.error.fetch",
        "github.pr.draft",
        "github.checks.passing",
        "github.checks.failing",
        "github.checks.pending",
        "settings.appearance.layout.tool.github",
    ];

    #[test]
    fn github_strings_exist_in_both_languages() {
        let catalog = Catalog::builtin();
        for key in KEYS {
            for locale in ["en", "es"] {
                assert!(
                    catalog
                        .lookup(locale, key)
                        .is_some_and(|text| !text.is_empty()),
                    "{locale}: {key}"
                );
            }
        }
    }
}
