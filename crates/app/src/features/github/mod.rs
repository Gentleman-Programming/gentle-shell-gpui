//! GitHub: a read-only right-dock panel with the session folder's repository
//! issues, pull requests and recent CI runs, read through the `gh` CLI as the
//! person signed in there. No token is stored and nothing is written to
//! GitHub. Issues and pull requests filter open/closed; Enter or a double
//! click opens one item's detail with its body and comments.

mod fetch;
mod view;

use gentle_core::git::github::{
    Issue, IssueDetail, PullRequest, PullRequestDetail, RepoSlug, RunDetail, RunFilter, WorkflowRun,
};
use gpui_kit::*;

use crate::features::git::Folder;
use crate::features::session::{GithubCommand, SessionView};
use crate::shared::language;

pub enum GithubEvent {
    Close,
}

impl EventEmitter<GithubEvent> for GithubView {}

/// Which issues and pull requests the list shows; CI runs ignore it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Filter {
    Open,
    Closed,
}

impl Filter {
    pub(super) const ALL: [Self; 2] = [Self::Open, Self::Closed];

    pub(super) fn argument(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }

    pub(super) fn index(self) -> usize {
        match self {
            Self::Open => 0,
            Self::Closed => 1,
        }
    }

    pub(super) fn from_index(index: usize) -> Self {
        if index == 1 { Self::Closed } else { Self::Open }
    }
}

/// A row of the list, which the detail view can open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Item {
    Issue(u64),
    PullRequest(u64),
    Run(u64),
}

impl Item {
    pub(super) fn number(self) -> u64 {
        match self {
            Self::Issue(number) | Self::PullRequest(number) | Self::Run(number) => number,
        }
    }
}

/// A run row can open its detail only when it has a real id and the current
/// CI filter still shows it.
fn run_openable(id: u64, runs: &[WorkflowRun], filter: RunFilter) -> bool {
    id != 0 && runs.iter().any(|run| run.id == id && filter.matches(run))
}

pub(super) enum DetailBody {
    Issue(IssueDetail),
    PullRequest(PullRequestDetail),
    Run(RunDetail),
}

pub(super) enum DetailState {
    Loading { item: Item },
    Ready { item: Item, body: Box<DetailBody> },
    Failed { item: Item, error: String },
}

impl DetailState {
    pub(super) fn item(&self) -> Item {
        match self {
            Self::Loading { item } | Self::Ready { item, .. } | Self::Failed { item, .. } => *item,
        }
    }
}

pub struct GithubView {
    folder: Folder,
    focus: FocusHandle,
    repo: Option<RepoSlug>,
    filter: Filter,
    run_filter: RunFilter,
    selected: Option<Item>,
    detail: Option<DetailState>,
    issues: Vec<Issue>,
    pull_requests: Vec<PullRequest>,
    runs: Vec<WorkflowRun>,
    loading: bool,
    error: Option<String>,
    load_seq: u64,
    detail_seq: u64,
    session_listeners: Vec<(EntityId, Subscription)>,
    #[cfg(test)]
    loads: usize,
    #[cfg(test)]
    refresh_requests: usize,
    #[cfg(test)]
    paused: bool,
    _load: Task<()>,
    _detail: Task<()>,
}

impl Focusable for GithubView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl GithubView {
    pub fn new_docked(folder: Folder, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let mut this = Self {
            folder,
            focus,
            repo: None,
            filter: Filter::Open,
            run_filter: RunFilter::Run,
            selected: None,
            detail: None,
            issues: Vec::new(),
            pull_requests: Vec::new(),
            runs: Vec::new(),
            loading: false,
            error: None,
            load_seq: 0,
            detail_seq: 0,
            session_listeners: Vec::new(),
            #[cfg(test)]
            loads: 0,
            #[cfg(test)]
            refresh_requests: 0,
            #[cfg(test)]
            paused: false,
            _load: Task::ready(()),
            _detail: Task::ready(()),
        };
        this.reload(cx);
        this
    }

    /// Give the docked panel the keyboard so Enter and Escape reach it.
    pub fn focus_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Read for `folder` from now on, starting again when it changed.
    pub fn read_for(&mut self, folder: Folder, cx: &mut Context<Self>) {
        if self.folder == folder {
            return;
        }
        self.folder = folder;
        self.repo = None;
        self.run_filter = RunFilter::Run;
        self.selected = None;
        self.detail = None;
        self.detail_seq = self.detail_seq.wrapping_add(1);
        self._detail = Task::ready(());
        self.issues.clear();
        self.pull_requests.clear();
        self.runs.clear();
        self.error = None;
        self.reload(cx);
    }

    /// Reload the lists for the current open/closed and CI filters after an
    /// agent command touched GitHub. An open detail closes to the list so it
    /// is never left stale.
    pub fn request_refresh(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.refresh_requests += 1;
        }
        if self.detail.is_some() {
            self.detail = None;
            self.detail_seq = self.detail_seq.wrapping_add(1);
            self._detail = Task::ready(());
        }
        self.reload(cx);
    }

    /// Follow the workspace's sessions: when one finishes a `git push` or a
    /// `gh` subcommand, refresh this panel. Subscriptions are kept across
    /// dock switches and folder changes.
    pub(crate) fn follow_sessions(
        &mut self,
        sessions: Vec<Entity<SessionView>>,
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<EntityId> = sessions.iter().map(Entity::entity_id).collect();
        self.session_listeners.retain(|(id, _)| ids.contains(id));
        for session in sessions {
            let id = session.entity_id();
            if self.session_listeners.iter().any(|(seen, _)| *seen == id) {
                continue;
            }
            let subscription = cx.subscribe(&session, |this, _, _: &GithubCommand, cx| {
                this.request_refresh(cx);
            });
            self.session_listeners.push((id, subscription));
        }
    }

    #[cfg(test)]
    pub(crate) fn loads(&self) -> usize {
        self.loads
    }

    #[cfg(test)]
    pub(crate) fn refresh_requests(&self) -> usize {
        self.refresh_requests
    }

    /// Test hook: drop in-flight work and make later loads count only.
    #[cfg(test)]
    pub(crate) fn pause_fetch(&mut self) {
        self.paused = true;
        self.loading = false;
        self._load = Task::ready(());
        self._detail = Task::ready(());
    }

    fn words(cx: &App) -> fetch::Words {
        fetch::Words {
            not_github: language::text(cx, "github.error.not_github"),
            gh_missing: language::text(cx, "github.error.gh_missing"),
            gh_not_logged_in: language::text(cx, "github.error.gh_not_logged_in"),
            fetch_failed: language::text(cx, "github.error.fetch"),
        }
    }

    pub(super) fn set_run_filter(&mut self, filter: RunFilter, cx: &mut Context<Self>) {
        if self.run_filter == filter {
            return;
        }
        self.run_filter = filter;
        if self
            .selected
            .is_some_and(|item| !self.selection_exists(item))
        {
            self.selected = None;
        }
        if self
            .detail
            .as_ref()
            .is_some_and(|state| !self.selection_exists(state.item()))
        {
            self.detail_seq = self.detail_seq.wrapping_add(1);
            self._detail = Task::ready(());
            self.detail = None;
        }
        cx.notify();
    }

    pub(super) fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.selected = None;
        self.detail = None;
        self.detail_seq = self.detail_seq.wrapping_add(1);
        self._detail = Task::ready(());
        self.issues.clear();
        self.pull_requests.clear();
        self.error = None;
        self.load(false, cx);
    }

    /// Fetch all three sections again for the current filter.
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        self.load(true, cx);
    }

    fn load(&mut self, with_runs: bool, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        let filter = self.filter;
        let words = Self::words(cx);
        self.load_seq = self.load_seq.wrapping_add(1);
        let seq = self.load_seq;
        self.loading = true;
        self.error = None;
        #[cfg(test)]
        {
            self.loads += 1;
            if self.paused {
                self.loading = false;
                cx.notify();
                return;
            }
        }
        self._load = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { fetch::load(&folder, filter, with_runs, &words) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.load_seq != seq {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(snapshot) => {
                        this.repo = Some(snapshot.repo);
                        this.issues = snapshot.issues;
                        this.pull_requests = snapshot.pull_requests;
                        if let Some(runs) = snapshot.runs {
                            this.runs = runs;
                        }
                        if this
                            .selected
                            .is_some_and(|selected| !this.selection_exists(selected))
                        {
                            this.selected = None;
                        }
                        this.error = None;
                    }
                    Err(error) => {
                        this.repo = None;
                        this.issues.clear();
                        this.pull_requests.clear();
                        if with_runs {
                            this.runs.clear();
                        }
                        this.selected = None;
                        this.error = Some(error);
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    fn selection_exists(&self, item: Item) -> bool {
        match item {
            Item::Issue(number) => self.issues.iter().any(|issue| issue.number == number),
            Item::PullRequest(number) => {
                self.pull_requests.iter().any(|pull| pull.number == number)
            }
            Item::Run(id) => run_openable(id, &self.runs, self.run_filter),
        }
    }

    pub(super) fn open_detail(&mut self, item: Item, cx: &mut Context<Self>) {
        if !self.selection_exists(item) {
            return;
        }
        self.selected = Some(item);
        self.detail_seq = self.detail_seq.wrapping_add(1);
        let seq = self.detail_seq;
        let folder = self.folder.clone();
        let words = Self::words(cx);
        self.detail = Some(DetailState::Loading { item });
        self._detail = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match item {
                        Item::Issue(number) => {
                            fetch::issue_detail(&folder, number, &words).map(DetailBody::Issue)
                        }
                        Item::PullRequest(number) => {
                            fetch::pull_request_detail(&folder, number, &words)
                                .map(DetailBody::PullRequest)
                        }
                        Item::Run(id) => {
                            fetch::run_detail(&folder, id, &words).map(DetailBody::Run)
                        }
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.detail_seq != seq {
                    return;
                }
                this.detail = Some(match result {
                    Ok(body) => DetailState::Ready {
                        item,
                        body: Box::new(body),
                    },
                    Err(error) => DetailState::Failed { item, error },
                });
                cx.notify();
            });
        });
        cx.notify();
    }

    pub(super) fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.detail_seq = self.detail_seq.wrapping_add(1);
        self._detail = Task::ready(());
        self.detail = None;
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" if self.detail.is_none() => {
                if let Some(item) = self.selected
                    && self.selection_exists(item)
                {
                    self.open_detail(item, cx);
                    cx.stop_propagation();
                }
            }
            "escape" if self.detail.is_some() => {
                self.close_detail(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use gentle_core::git::github::{RunFilter, WorkflowRun};
    use gentle_core::locale::Catalog;

    use super::{Filter, run_openable};

    const KEYS: [&str; 50] = [
        "github.title",
        "github.loading",
        "github.refresh",
        "github.retry",
        "github.filter.label",
        "github.filter.open",
        "github.filter.closed",
        "github.ci.filter.label",
        "github.ci.filter.run",
        "github.ci.filter.success",
        "github.ci.filter.failed",
        "github.state.open",
        "github.state.closed",
        "github.state.merged",
        "github.section.issues",
        "github.section.pull_requests",
        "github.section.ci",
        "github.empty.issues",
        "github.empty.closed_issues",
        "github.empty.pull_requests",
        "github.empty.closed_pull_requests",
        "github.empty.runs.run",
        "github.empty.runs.success",
        "github.empty.runs.failed",
        "github.error.not_github",
        "github.error.gh_missing",
        "github.error.gh_not_logged_in",
        "github.error.fetch",
        "github.pr.draft",
        "github.checks.passing",
        "github.checks.failing",
        "github.checks.pending",
        "github.detail.back",
        "github.detail.loading",
        "github.detail.body",
        "github.detail.empty_body",
        "github.detail.labels",
        "github.detail.comments",
        "github.detail.empty_comments",
        "github.detail.created",
        "github.detail.updated",
        "github.detail.branches",
        "github.detail.run.event",
        "github.detail.run.branch",
        "github.detail.run.jobs",
        "github.detail.run.steps",
        "github.detail.run.empty_jobs",
        "github.detail.review",
        "github.detail.checks",
        "settings.appearance.layout.tool.github",
    ];

    #[test]
    fn github_filter_maps_to_the_gh_state_argument() {
        assert_eq!(Filter::ALL, [Filter::Open, Filter::Closed]);
        assert_eq!(Filter::Open.argument(), "open");
        assert_eq!(Filter::Closed.argument(), "closed");
        assert_eq!(Filter::from_index(0), Filter::Open);
        assert_eq!(Filter::from_index(1), Filter::Closed);
        assert_eq!(Filter::from_index(9), Filter::Open);
    }

    fn run(id: u64, status: &str) -> WorkflowRun {
        WorkflowRun {
            id,
            workflow: "CI".to_string(),
            title: "Build".to_string(),
            branch: "main".to_string(),
            status: status.to_string(),
            conclusion: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn github_run_selection_requires_an_id_and_visible_run() {
        let mut finished = run(8, "completed");
        finished.conclusion = "success".to_string();
        let runs = vec![run(0, "in_progress"), run(7, "in_progress"), finished];
        assert!(!run_openable(0, &runs, RunFilter::Run));
        assert!(run_openable(7, &runs, RunFilter::Run));
        assert!(!run_openable(8, &runs, RunFilter::Run));
        assert!(run_openable(8, &runs, RunFilter::Success));
        assert!(!run_openable(8, &runs, RunFilter::Failed));
        assert!(!run_openable(99, &runs, RunFilter::Run));
    }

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
