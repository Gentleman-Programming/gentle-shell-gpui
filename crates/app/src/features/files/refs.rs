//! The sidebar's Branches tab, after Tern: a filter over the repository's
//! branches, remotes, tags, stashes, other worktrees and submodules, with
//! HEAD's branch, upstream and ahead/behind counts pinned at the bottom.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::git::{self, GitCommandTarget as _, RefEntry, RefsSnapshot, RepositoryTarget, StashAction, Worktree};
use crate::features::workspace::Workspace;
use crate::shared::ui;

const POLL: Duration = Duration::from_secs(5);
const ROW_HEIGHT: f32 = 26.;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefsEvent {
    /// HEAD or the refs changed (checkout, stash pop, …).
    Changed,
    /// Open an agent tab in this worktree's folder.
    OpenAgent(PathBuf),
    /// Show this repository's Git pane.
    OpenHistory(PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Section {
    Branches,
    Remotes,
    Tags,
    Stashes,
    Worktrees,
    Submodules,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Self::Branches => "Branches",
            Self::Remotes => "Remotes",
            Self::Tags => "Tags",
            Self::Stashes => "Stashes",
            Self::Worktrees => "Worktrees",
            Self::Submodules => "Submodules",
        }
    }
}

#[derive(Clone, PartialEq)]
struct Repo {
    toplevel: RepositoryTarget,
    refs: RefsSnapshot,
}

/// One row of the virtualized list, [`ROW_HEIGHT`] tall: a section header,
/// a ref by its index in the snapshot's list for that section, or the offer
/// to start a worktree on the branch the filter names.
#[derive(Clone, Copy)]
enum Line {
    Header {
        section: Section,
        count: usize,
        collapsed: bool,
    },
    Ref(Section, usize),
    NewWorktree,
}

/// Indices of the `items` that pass `hit`.
fn matching<T>(items: &[T], hit: impl Fn(&T) -> bool) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| hit(item))
        .map(|(i, _)| i)
        .collect()
}

pub struct RefsView {
    root: RepositoryTarget,
    external: bool,
    /// `None` until the first read, `Some(None)` outside a git work tree.
    repo: Option<Option<Repo>>,
    filter: Entity<InputState>,
    collapsed: HashSet<Section>,
    /// The list's rows, rebuilt when the refs, filter or collapsed sections change.
    lines: Rc<Vec<Line>>,
    /// [`Self::show_stashes`] asked: scroll to the Stashes header once listed.
    reveal_stashes: bool,
    scroll: UniformListScrollHandle,
    busy: bool,
    error: Option<String>,
    visible: bool,
    /// The window's workspace, for the tabs working in a worktree about to
    /// be removed ([`Self::set_workspace`]).
    workspace: Option<WeakEntity<Workspace>>,
    _poll: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RefsEvent> for RefsView {}

impl RefsView {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new_target(RepositoryTarget::Local(root), window, cx);
        view.external = false;
        view
    }

    pub(crate) fn new_target(root: RepositoryTarget, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter refs"));
        let subscriptions = vec![cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.relayout(cx);
                cx.notify();
            }
        })];
        let mut this = Self {
            root,
            external: true,
            repo: None,
            filter,
            collapsed: HashSet::new(),
            lines: Rc::new(Vec::new()),
            reveal_stashes: false,
            scroll: UniformListScrollHandle::new(),
            busy: false,
            error: None,
            visible: true,
            workspace: None,
            _poll: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this._poll = cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(due) = this.update_in(cx, |this, window, _| {
                    (this.visible && window.is_window_active()).then(|| this.refs_job())
                }) else {
                    break;
                };
                if let Some(job) = due {
                    let repo = cx.background_executor().spawn(job).await;
                    if this.update(cx, |this, cx| this.observe(repo, cx)).is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(POLL).await;
                crate::shared::diagnostics::tick();
            }
        });
        this
    }

    /// Pause polling while hidden; showing the tab re-reads the refs.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        let shown = visible && !self.visible;
        self.visible = visible;
        if shown {
            self.refresh(cx);
        }
    }

    fn snapshot(&self) -> Option<&Repo> {
        self.repo.as_ref()?.as_ref()
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        let job = self.refs_job();
        cx.spawn(async move |this, cx| {
            let repo = cx.background_executor().spawn(job).await;
            let _ = this.update(cx, |this, cx| this.observe(repo, cx));
        })
        .detach();
    }

    fn refs_job(&self) -> impl Future<Output = Option<Repo>> + Send + 'static + use<> {
        let root = self.root.clone();
        let known = self.snapshot().map(|repo| repo.toplevel.clone());
        let external = self.external;
        async move {
            let toplevel = known.or_else(|| root.resolve())?;
            let mut refs = read_refs(&toplevel)?;
            if external { refs.worktrees.clear(); }
            Some(Repo { toplevel, refs })
        }
    }

    /// Refs re-read outside an operation (the poll, showing the tab): when
    /// they moved, the last operation's error describes a state that is gone.
    /// Unchanged refs keep it, so a real failure does not vanish on its own.
    fn observe(&mut self, repo: Option<Repo>, cx: &mut Context<Self>) {
        if self.apply(repo, cx) {
            self.error = None;
        }
    }

    /// Adopt a snapshot; whether it differed from the one shown.
    fn apply(&mut self, repo: Option<Repo>, cx: &mut Context<Self>) -> bool {
        if self.repo.as_ref() == Some(&repo) {
            return false;
        }
        let first = self.repo.is_none();
        self.repo = Some(repo);
        self.relayout(cx);
        if !first {
            cx.emit(RefsEvent::Changed);
        }
        cx.notify();
        true
    }

    /// Rebuild the flat row model: each section with a match gets a header
    /// (with its match count) and, unless collapsed, its matching refs;
    /// Stashes keeps its header with no stashes and no filter. A filter that
    /// could be a new branch's name first offers a worktree on it.
    fn relayout(&mut self, cx: &App) {
        let mut lines = Vec::new();
        if let Some(repo) = self.snapshot() {
            let typed = self.filter.read(cx).value();
            let typed = typed.trim();
            let query = typed.to_lowercase();
            let hit = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);
            let refs = &repo.refs;
            if !self.external && could_be_branch(typed) && !refs.branches.iter().any(|b| b.name == typed) {
                lines.push(Line::NewWorktree);
            }
            let sections = [
                (
                    Section::Branches,
                    matching(&refs.branches, |b| hit(&b.name)),
                ),
                (Section::Remotes, matching(&refs.remotes, |r| hit(&r.name))),
                (Section::Tags, matching(&refs.tags, |t| hit(&t.name))),
                (
                    Section::Stashes,
                    matching(&refs.stashes, |s| hit(&s.message) || hit(&s.name)),
                ),
                (
                    Section::Worktrees,
                    matching(&refs.worktrees, |w| {
                        hit(&w.path.to_string_lossy()) || w.branch.as_deref().is_some_and(hit)
                    }),
                ),
                (
                    Section::Submodules,
                    matching(&refs.submodules, |s| hit(&s.path)),
                ),
            ];
            for (section, items) in sections {
                // Stashes stays with its zero while nothing is filtered, so
                // it doesn't vanish after the last pop or drop.
                let keep_empty = section == Section::Stashes && query.is_empty();
                if items.is_empty() && !keep_empty {
                    continue;
                }
                let collapsed = self.collapsed.contains(&section);
                lines.push(Line::Header {
                    section,
                    count: items.len(),
                    collapsed,
                });
                if !collapsed {
                    lines.extend(items.into_iter().map(|ix| Line::Ref(section, ix)));
                }
            }
        }
        if self.reveal_stashes && self.snapshot().is_some() {
            self.reveal_stashes = false;
            let header = lines.iter().position(|line| {
                matches!(
                    line,
                    Line::Header {
                        section: Section::Stashes,
                        ..
                    }
                )
            });
            if let Some(ix) = header {
                self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
            }
        }
        self.lines = Rc::new(lines);
    }

    /// Show every stash: clear a filter that would hide some, unfold the
    /// Stashes section and scroll to it (once the refs are read).
    pub fn show_stashes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.filter.read(cx).value().trim().is_empty() {
            self.filter
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.collapsed.remove(&Section::Stashes);
        self.reveal_stashes = true;
        self.relayout(cx);
        cx.notify();
    }

    /// Run a git operation in the background, then re-read the refs.
    fn git_op(
        &mut self,
        job: impl FnOnce(&RepositoryTarget) -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.git_op_then_open(move |top| job(top).map(|()| None), cx);
    }

    /// [`Self::git_op`] for an operation that may yield a folder (a new
    /// worktree) to open an agent tab in once it succeeds.
    fn git_op_then_open(
        &mut self,
        job: impl FnOnce(&RepositoryTarget) -> Result<Option<PathBuf>, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let external = self.external;
        let Some(toplevel) = self.snapshot().map(|repo| repo.toplevel.clone()) else {
            return;
        };
        if self.busy { return; }
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (result, repo) = cx
                .background_executor()
                .spawn(async move {
                    let result = job(&toplevel);
                    let repo = read_refs(&toplevel).map(|mut refs| { if external { refs.worktrees.clear(); } Repo { toplevel, refs } });
                    (result, repo)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(open) => {
                        if let Some(folder) = open {
                            cx.emit(RefsEvent::OpenAgent(folder));
                        }
                    }
                    Err(error) => this.error = Some(error),
                }
                this.apply(repo, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// A worktree for `branch`, then an agent tab in it; `new` creates the
    /// branch from HEAD. Clears the filter that named a new branch.
    fn new_worktree(
        &mut self,
        branch: String,
        new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if new {
            self.filter
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        self.git_op_then_open(
            move |top| git::add_worktree(top.local_path().ok_or("Worktrees require a local repository")?, &branch, new).map(Some),
            cx,
        );
    }

    /// An agent tab in a worktree's folder; a folder that is gone opens
    /// nothing and says so instead.
    fn open_worktree(&mut self, tree: &Worktree, cx: &mut Context<Self>) {
        if !tree.missing {
            cx.emit(RefsEvent::OpenAgent(tree.path.clone()));
            return;
        }
        let next = if tree.locked.is_some() {
            "Bring the folder back, or unlock and forget the worktree from its menu."
        } else {
            "Bring the folder back, or forget the worktree from its menu."
        };
        self.error = Some(format!(
            "No agent tab: the worktree's folder {} is missing. {next}",
            tree.path.display()
        ));
        cx.notify();
    }

    /// The workspace whose tabs a removed worktree's folder takes along.
    pub fn set_workspace(&mut self, workspace: WeakEntity<Workspace>) {
        self.workspace = Some(workspace);
    }

    /// Ask before removing the worktree at `path`, saying what its folder
    /// holds (what makes git refuse, the ignored files that go with it) and
    /// which open tabs work in it. On Remove those tabs close first, asking
    /// as any close does about agents at work; cancelling that keeps the
    /// worktree.
    fn confirm_remove_worktree(
        &mut self,
        path: PathBuf,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let folder = path.clone();
            let contents = cx
                .background_executor()
                .spawn(async move { git::folder_contents(&folder) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                cx.notify();
                let note = contents.map_or_else(
                    || {
                        "Its ignored files, such as .env, go with it. git refuses while it \
                         has modified or untracked files."
                            .to_string()
                    },
                    |contents| contents.removal_note(),
                );
                let workspace = this.workspace.clone();
                let tabs = workspace
                    .as_ref()
                    .and_then(WeakEntity::upgrade)
                    .map(|workspace| workspace.read(cx).tab_titles_in_folder(&path, cx))
                    .unwrap_or_default();
                let names = tabs
                    .iter()
                    .map(|t| format!("\u{201c}{t}\u{201d}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let tabs_note = match tabs.len() {
                    0 => String::new(),
                    1 => format!(" The tab working in it, {names}, closes first."),
                    n => format!(" The {n} tabs working in it close first: {names}."),
                };
                let description = format!(
                    "Its folder {} is deleted; the branch stays. {note}{tabs_note}",
                    path.display()
                );
                let this = cx.entity().downgrade();
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let (this, path, workspace) = (this.clone(), path.clone(), workspace.clone());
                    alert
                        .title(format!("Remove the \u{201c}{title}\u{201d} worktree?"))
                        .description(description.clone())
                        .ok_text("Remove")
                        .ok_variant(ButtonVariant::Danger)
                        .show_cancel(true)
                        .on_ok(move |_, window, cx| {
                            let remove = {
                                let (this, path) = (this.clone(), path.clone());
                                move |_: &mut Window, cx: &mut App| {
                                    let _ = this.update(cx, |this, cx| {
                                        this.git_op(move |top| git::remove_worktree(top.local_path().ok_or("Worktrees require a local repository")?, &path), cx)
                                    });
                                }
                            };
                            match workspace.as_ref().and_then(WeakEntity::upgrade) {
                                // After this dialog closes: closing a busy
                                // agent asks in a dialog of its own.
                                Some(workspace) => {
                                    let path = path.clone();
                                    window.defer(cx, move |window, cx| {
                                        workspace.update(cx, |workspace, cx| {
                                            workspace.close_tabs_in_folder_then(
                                                &path, remove, window, cx,
                                            )
                                        });
                                    });
                                }
                                None => remove(window, cx),
                            }
                            true
                        })
                });
            });
        })
        .detach();
    }

    fn checkout(&mut self, branch: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.snapshot() else {
            return;
        };
        if repo.refs.head.branch.as_deref() == Some(branch.as_str()) {
            return;
        }
        if !repo.refs.head.dirty {
            self.git_op(
                move |top| match top.local_path() {
                                Some(path) => crate::features::palette::switch_branch(path, &branch),
                                None => git::ops::switch(top, &branch),
                            },
                cx,
            );
            return;
        }
        let title = format!("Switch to \u{201c}{branch}\u{201d}?");
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, branch) = (this.clone(), branch.clone());
            alert
                .title(title.clone())
                .description(
                    "You have uncommitted changes. They come along to the other branch; \
                     git refuses the switch if they conflict.",
                )
                .ok_text("Switch")
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let branch = branch.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.git_op(
                            move |top| match top.local_path() {
                                Some(path) => crate::features::palette::switch_branch(path, &branch),
                                None => git::ops::switch(top, &branch),
                            },
                            cx,
                        )
                    });
                    true
                })
        });
    }

    fn confirm_drop(
        &mut self,
        name: String,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, name) = (this.clone(), name.clone());
            alert
                .title(format!("Drop {name}?"))
                .description(format!(
                    "\u{201c}{message}\u{201d} is deleted. This can't be undone."
                ))
                .ok_text("Drop")
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let name = name.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.git_op(move |top| git::stash(top, StashAction::Drop, &name), cx)
                    });
                    true
                })
        });
    }

    // ── Rendering ───────────────────────────────────────────────────────────

    fn render_section_header(
        &self,
        section: Section,
        count: usize,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        h_flex()
            .id(SharedString::from(format!("refs-section-{section:?}")))
            .h(rems(ROW_HEIGHT / 16.))
            .w_full()
            .px_1p5()
            .gap_1p5()
            .rounded_md()
            .cursor_pointer()
            .hover(|s| s.bg(ui::surface_hover()))
            .child(
                Icon::new(if collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .xsmall()
                .text_color(ui::faint()),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(rems(12.5 / 16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::muted())
                    .child(section.label()),
            )
            .child(
                div()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(10.5))
                    .text_color(ui::faint())
                    .child(count.to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed.remove(&section) {
                    this.collapsed.insert(section);
                }
                this.relayout(cx);
                cx.notify();
            }))
            .into_any_element()
    }

    /// A list item is laid out as its own root, so a row only gets the
    /// list's width (and its text only gives way) when it asks for it: the
    /// wrapper takes the full width, the row fills it inside the inset.
    fn render_line(&self, line: Line, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .px_1p5()
            .child(self.render_item(line, cx))
            .into_any_element()
    }

    fn render_item(&self, line: Line, cx: &mut Context<Self>) -> AnyElement {
        let (section, ix) = match line {
            Line::Header {
                section,
                count,
                collapsed,
            } => return self.render_section_header(section, count, collapsed, cx),
            Line::Ref(section, ix) => (section, ix),
            Line::NewWorktree => return self.render_new_worktree(cx),
        };
        let rendered = self.snapshot().and_then(|repo| {
            let refs = &repo.refs;
            Some(match section {
                Section::Branches => self.render_branch(refs.branches.get(ix)?, cx),
                Section::Remotes => self.render_remote(&refs.remotes.get(ix)?.name, cx),
                Section::Tags => {
                    let t = refs.tags.get(ix)?;
                    row(
                        SharedString::from(format!("refs-tag-{}", t.name)),
                        IconName::Tag,
                        ui::muted(),
                        t.name.clone(),
                        ui::fg(),
                        Some(detail(t.subject.clone())),
                    )
                    .into_any_element()
                }
                Section::Stashes => {
                    let s = refs.stashes.get(ix)?;
                    self.render_stash(&s.name, &s.message, cx)
                }
                Section::Worktrees => self.render_worktree(refs.worktrees.get(ix)?, cx),
                Section::Submodules => {
                    let s = refs.submodules.get(ix)?;
                    let state = match s.state {
                        '-' => Some(ui::chip("not initialized", ui::muted())),
                        '+' => Some(ui::chip("moved", ui::warning())),
                        'U' => Some(ui::chip("conflict", ui::danger())),
                        _ => None,
                    };
                    row(
                        SharedString::from(format!("refs-submodule-{}", s.path)),
                        IconName::Package,
                        ui::muted(),
                        s.path.clone(),
                        ui::fg(),
                        state.map(IntoElement::into_any_element),
                    )
                    .into_any_element()
                }
            })
        });
        rendered.unwrap_or_else(|| div().h(rems(ROW_HEIGHT / 16.)).into_any_element())
    }

    fn render_remote(&self, remote: &str, cx: &mut Context<Self>) -> AnyElement {
        let name = remote.to_string();
        let weak = cx.entity().downgrade();
        row(
            SharedString::from(format!("refs-remote-{remote}")),
            IconName::Cloud,
            ui::muted(),
            remote.to_string(),
            ui::fg(),
            None,
        )
        .context_menu(move |menu, _, _| {
            let (weak, name) = (weak.clone(), name.clone());
            menu.item(
                PopupMenuItem::new("Check out as local branch")
                    .icon(Icon::new(IconName::GitBranch))
                    .on_click(move |_, _, cx| {
                        let name = name.clone();
                        let _ = weak.update(cx, |this, cx| {
                            this.git_op(move |top| git::checkout_remote(top, &name), cx)
                        });
                    }),
            )
        })
        .into_any_element()
    }

    fn render_stash(&self, stash: &str, stash_message: &str, cx: &mut Context<Self>) -> AnyElement {
        let (name, message) = (stash.to_string(), stash_message.to_string());
        let weak = cx.entity().downgrade();
        row(
            SharedString::from(format!("refs-stash-{stash}")),
            IconName::Archive,
            ui::muted(),
            stash_message.to_string(),
            ui::fg(),
            Some(
                div()
                    .flex_none()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(10.5))
                    .text_color(ui::faint())
                    .child(stash.trim_start_matches("stash").to_string())
                    .into_any_element(),
            ),
        )
        .context_menu(move |menu, _, _| {
            let action = |label: &'static str, icon: IconName, action: StashAction| {
                let (weak, name) = (weak.clone(), name.clone());
                PopupMenuItem::new(label)
                    .icon(Icon::new(icon))
                    .on_click(move |_, _, cx| {
                        let name = name.clone();
                        let _ = weak.update(cx, |this, cx| {
                            this.git_op(move |top| git::stash(top, action, &name), cx)
                        });
                    })
            };
            let drop = {
                let (weak, name, message) = (weak.clone(), name.clone(), message.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let (name, message) = (name.clone(), message.clone());
                    let _ =
                        weak.update(cx, |this, cx| this.confirm_drop(name, message, window, cx));
                }
            };
            menu.item(action("Apply", IconName::Check, StashAction::Apply))
                .item(action("Pop", IconName::ArrowUp, StashAction::Pop))
                .separator()
                .item(
                    PopupMenuItem::new("Drop…")
                        .icon(Icon::new(IconName::Trash))
                        .on_click(drop),
                )
        })
        .into_any_element()
    }

    /// Another worktree, the main one included: a click opens an agent tab
    /// in it (or says why not, once its folder is gone). Its menu removes
    /// it, or only forgets it when its folder is gone; a locked one shows
    /// why and is unlocked first.
    fn render_worktree(&self, w: &Worktree, cx: &mut Context<Self>) -> AnyElement {
        let title = match (&w.branch, &w.head) {
            (Some(branch), _) => branch.clone(),
            // The commit first: it survives the title's truncation.
            (None, Some(head)) => format!("{} (detached)", &head[..head.len().min(7)]),
            (None, None) => "bare".to_string(),
        };
        let mut chips: Vec<AnyElement> = Vec::new();
        if w.main {
            chips.push(ui::chip("main worktree", ui::muted()).into_any_element());
        }
        if w.missing {
            chips.push(ui::chip("missing", ui::warning()).into_any_element());
        } else if w.prunable {
            chips.push(ui::chip("prunable", ui::warning()).into_any_element());
        }
        if w.locked.is_some() {
            chips.push(ui::chip("locked", ui::muted()).into_any_element());
        }
        let mut tip = w.path.display().to_string();
        if w.missing {
            tip.push_str("\nThe folder is missing.");
        }
        if let Some(reason) = &w.locked {
            tip.push('\n');
            tip.push_str(&lock_label(reason));
        }
        let tree = w.clone();
        let weak = cx.entity().downgrade();
        path_row(
            SharedString::from(format!("refs-worktree-{}", w.path.display())),
            IconName::FolderGit,
            title.clone(),
            if w.missing { ui::muted() } else { ui::fg() },
            &w.path,
            chips,
            tip,
        )
        .cursor_pointer()
        .on_click(cx.listener({
            let tree = tree.clone();
            move |this, _, _, cx| this.open_worktree(&tree, cx)
        }))
        .context_menu(move |menu, _, _| {
            let open = {
                let (weak, tree) = (weak.clone(), tree.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = weak.update(cx, |this, cx| this.open_worktree(&tree, cx));
                }
            };
            let path_op = |op: fn(&Path, &Path) -> Result<(), String>| {
                let (weak, path) = (weak.clone(), tree.path.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let path = path.clone();
                    let _ = weak.update(cx, |this, cx| this.git_op(move |top| op(top.local_path().ok_or("Worktrees require a local repository")?, &path), cx));
                }
            };
            let remove = {
                let (weak, path, title) = (weak.clone(), tree.path.clone(), title.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let (path, title) = (path.clone(), title.clone());
                    let _ = weak.update(cx, |this, cx| {
                        this.confirm_remove_worktree(path, title, window, cx)
                    });
                }
            };
            let locked = tree.locked.is_some();
            let menu = match &tree.locked {
                Some(reason) => menu
                    .label(lock_label(reason))
                    .item(
                        PopupMenuItem::new("Unlock")
                            .icon(Icon::new(IconName::LockOpen))
                            .on_click(path_op(git::unlock_worktree)),
                    )
                    .separator(),
                None => menu,
            };
            // A folder that is gone: git forgets just this worktree.
            if tree.missing {
                return menu.item(
                    PopupMenuItem::new("Forget worktree")
                        .icon(Icon::new(IconName::Trash))
                        .disabled(locked)
                        .on_click(path_op(git::remove_worktree)),
                );
            }
            let menu = menu.item(
                PopupMenuItem::new("Open in agent tab")
                    .icon(Icon::new(IconName::Bot))
                    .on_click(open),
            );
            if tree.main {
                return menu;
            }
            menu.separator().item(
                PopupMenuItem::new("Remove worktree…")
                    .icon(Icon::new(IconName::Trash))
                    .disabled(locked)
                    .on_click(remove),
            )
        })
        .into_any_element()
    }

    /// "New worktree “name” from HEAD", for a filter no branch matches. In a
    /// narrow sidebar "from HEAD" gives way first, then the typed name;
    /// hovering shows it all.
    fn render_new_worktree(&self, cx: &mut Context<Self>) -> AnyElement {
        let name = self.filter.read(cx).value().trim().to_string();
        let branch = name.clone();
        let tip = format!("New worktree on branch \u{201c}{name}\u{201d}, from HEAD");
        h_flex()
            .id("refs-new-worktree")
            .w_full()
            .h(rems(ROW_HEIGHT / 16.))
            .pl(rems(24. / 16.))
            .pr_1p5()
            .gap_2()
            .rounded_md()
            .hover(|s| s.bg(ui::surface_hover()))
            .text_size(rems(13. / 16.))
            .text_color(ui::fg())
            .child(Icon::new(IconName::Plus).xsmall().text_color(ui::accent()))
            .child(div().flex_none().child("New worktree"))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("\u{201c}{name}\u{201d}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(11.5 / 16.))
                    .text_color(ui::faint())
                    .child("from HEAD"),
            )
            .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.new_worktree(branch.clone(), true, window, cx)
            }))
            .into_any_element()
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.repo {
            None => return note("Reading refs…").into_any_element(),
            Some(None) => return note(if self.root.is_remote() { "Remote Git unavailable or not a repository" } else { "Not a git repository" }).into_any_element(),
            Some(Some(_)) => {}
        }
        // Unfiltered, Stashes always has a header: only a filter empties the list.
        if self.lines.is_empty() {
            let value = self.filter.read(cx).value();
            return note(format!("No refs match \u{201c}{}\u{201d}", value.trim()))
                .into_any_element();
        }
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "refs-list",
                    self.lines.len(),
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        let lines = this.lines.clone();
                        lines[range]
                            .iter()
                            .map(|line| this.render_line(*line, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .size_full()
                .py_1()
                .track_scroll(&self.scroll),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    /// A local branch: a click checks it out. One checked out in another
    /// worktree (git keeps a branch in one at a time) names that folder
    /// instead, and a click opens an agent tab there.
    fn render_branch(&self, branch: &RefEntry, cx: &mut Context<Self>) -> AnyElement {
        let trailing = if branch.gone {
            Some(ui::chip("gone", ui::warning()).into_any_element())
        } else if branch.ahead > 0 || branch.behind > 0 {
            Some(ahead_behind(branch.ahead, branch.behind).into_any_element())
        } else if branch.current {
            Some(
                Icon::new(IconName::Check)
                    .xsmall()
                    .text_color(ui::accent())
                    .into_any_element(),
            )
        } else {
            None
        };
        let elsewhere = self.snapshot().and_then(|repo| {
            repo.refs
                .worktrees
                .iter()
                .find(|w| w.branch.as_deref() == Some(branch.name.as_str()))
        });
        if let Some(tree) = elsewhere {
            return self.render_branch_in_worktree(branch, tree, trailing, cx);
        }
        let name = branch.name.clone();
        let menu_name = branch.name.clone();
        let current = branch.current;
        let remote = self.external;
        let weak = cx.entity().downgrade();
        row(
            SharedString::from(format!("refs-branch-{}", branch.name)),
            IconName::GitBranch,
            if current { ui::accent() } else { ui::muted() },
            branch.name.clone(),
            if current {
                ui::fg()
            } else {
                ui::fg().opacity(0.85)
            },
            trailing,
        )
        .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
        .when(!current, |d| d.cursor_pointer())
        .on_click(cx.listener(move |this, _, window, cx| this.checkout(name.clone(), window, cx)))
        .context_menu(move |menu, _, _| {
            let checkout = {
                let (weak, name) = (weak.clone(), menu_name.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let name = name.clone();
                    let _ = weak.update(cx, |this, cx| this.checkout(name, window, cx));
                }
            };
            let worktree = {
                let (weak, name) = (weak.clone(), menu_name.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let name = name.clone();
                    let _ = weak.update(cx, |this, cx| this.new_worktree(name, false, window, cx));
                }
            };
            menu.item(
                PopupMenuItem::new("Check out")
                    .icon(Icon::new(IconName::GitBranch))
                    .disabled(current)
                    .on_click(checkout),
            )
            .item(
                PopupMenuItem::new("New worktree")
                    .icon(Icon::new(IconName::FolderPlus))
                    .disabled(current || remote)
                    .on_click(worktree),
            )
        })
        .into_any_element()
    }

    fn render_branch_in_worktree(
        &self,
        branch: &RefEntry,
        tree: &Worktree,
        trailing: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut chips: Vec<AnyElement> = Vec::new();
        if tree.missing {
            chips.push(ui::chip("missing", ui::warning()).into_any_element());
        }
        chips.extend(trailing);
        let tip = if tree.missing {
            format!(
                "Checked out in the worktree at {}, whose folder is missing.",
                tree.path.display()
            )
        } else {
            format!(
                "Checked out in the worktree at {}: click to open an agent tab there.",
                tree.path.display()
            )
        };
        let tree = tree.clone();
        let weak = cx.entity().downgrade();
        path_row(
            SharedString::from(format!("refs-branch-{}", branch.name)),
            IconName::FolderGit,
            branch.name.clone(),
            ui::fg().opacity(0.85),
            &tree.path,
            chips,
            tip,
        )
        .cursor_pointer()
        .on_click(cx.listener({
            let tree = tree.clone();
            move |this, _, _, cx| this.open_worktree(&tree, cx)
        }))
        .context_menu(move |menu, _, _| {
            let (weak, tree) = (weak.clone(), tree.clone());
            menu.item(
                PopupMenuItem::new("Open its worktree in agent tab")
                    .icon(Icon::new(IconName::Bot))
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| this.open_worktree(&tree, cx));
                    }),
            )
            .item(
                PopupMenuItem::new("New worktree")
                    .icon(Icon::new(IconName::FolderPlus))
                    .disabled(true),
            )
        })
        .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> Option<Div> {
        let repo = self.snapshot()?;
        let head = &repo.refs.head;
        let toplevel = repo.toplevel.local_path().map(Path::to_path_buf);
        let title = match (&head.branch, &head.sha) {
            (Some(branch), _) => branch.clone(),
            (None, Some(sha)) => format!("Detached at {sha}"),
            (None, None) => "No commits yet".to_string(),
        };
        let upstream = head
            .upstream
            .clone()
            .unwrap_or_else(|| "No upstream".into());
        let commits = format!(
            "{} {}",
            head.commits,
            if head.commits == 1 {
                "commit"
            } else {
                "commits"
            }
        );
        Some(
            v_flex()
                .flex_none()
                .px_3()
                .py_2p5()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Icon::new(IconName::GitBranch)
                                .small()
                                .text_color(ui::muted()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(13.5 / 16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ui::fg())
                                .child(title),
                        )
                        .child(ahead_behind(head.ahead, head.behind))
                        .child(
                            Button::new("refs-history")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::GitGraph))
                                .disabled(toplevel.is_none())
                                .tooltip("Open in the Git pane")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    if let Some(path) = &toplevel { cx.emit(RefsEvent::OpenHistory(path.clone())); }
                                })),
                        ),
                )
                .child(
                    div()
                        .pl(rems(22. / 16.))
                        .truncate()
                        .text_size(rems(12. / 16.))
                        .text_color(ui::muted())
                        .child(format!("{upstream} \u{b7} {commits}")),
                ),
        )
    }
}

fn read_refs(top: &RepositoryTarget) -> Option<RefsSnapshot> {
    match top.local_path() {
        Some(path) => git::refs_snapshot(path),
        None => git::refs_snapshot_target(top),
    }
}

impl Render for RefsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                div().flex_none().mx_2().mt_1().mb_1().child(
                    ui::field()
                        .h(rems(30. / 16.))
                        .child(Icon::new(IconName::Funnel).small().text_color(ui::faint()))
                        .child(Input::new(&self.filter).appearance(false).small())
                        .when(self.busy, |d| {
                            d.child(Spinner::new().xsmall().color(ui::accent()))
                        }),
                ),
            )
            .child(self.render_body(cx))
            .when_some(self.error.clone(), |d, error| {
                d.child(
                    div()
                        .id("refs-error")
                        .flex_none()
                        .max_h(rems(96. / 16.))
                        .overflow_y_scroll()
                        .mx_3()
                        .mb_1()
                        .text_size(rems(11.5 / 16.))
                        .text_color(ui::danger())
                        .child(error),
                )
            })
            .children(self.render_footer(cx))
    }
}

/// One ref: icon, name, and an optional trailing detail. The name gives way
/// first; the row fills the list's width ([`RefsView::render_line`]).
fn row(
    id: SharedString,
    icon: IconName,
    icon_color: Hsla,
    title: String,
    title_color: Hsla,
    trailing: Option<AnyElement>,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .w_full()
        .h(rems(ROW_HEIGHT / 16.))
        .pl(rems(24. / 16.))
        .pr_1p5()
        .gap_2()
        .rounded_md()
        .hover(|s| s.bg(ui::surface_hover()))
        .child(Icon::new(icon).xsmall().text_color(icon_color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(rems(13. / 16.))
                .text_color(title_color)
                .child(title),
        )
        .children(trailing)
}

/// A row for a folder (a worktree, or a branch checked out in one): the
/// title, at most half the row; the folder's path, shortened from its start
/// so its end, the part that tells worktrees apart, stays; `chips`, always
/// whole. Hovering shows `tip`.
fn path_row(
    id: SharedString,
    icon: IconName,
    title: String,
    title_color: Hsla,
    path: &Path,
    chips: Vec<AnyElement>,
    tip: String,
) -> Stateful<Div> {
    let (prefix, leaf) = ui::split_path(path);
    h_flex()
        .id(id)
        .w_full()
        .h(rems(ROW_HEIGHT / 16.))
        .pl(rems(24. / 16.))
        .pr_1p5()
        .gap_2()
        .rounded_md()
        .hover(|s| s.bg(ui::surface_hover()))
        .child(Icon::new(icon).xsmall().text_color(ui::muted()))
        .child(
            div()
                .min_w_0()
                .max_w(relative(0.5))
                .truncate()
                .text_size(rems(13. / 16.))
                .text_color(title_color)
                .child(title),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_start()
                .text_size(rems(11.5 / 16.))
                .text_color(ui::faint())
                .child(format!("{prefix}{leaf}")),
        )
        .children(chips.into_iter().map(|chip| div().flex_none().child(chip)))
        .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
}

/// A locked worktree's reason, as its menu and tooltip say it.
fn lock_label(reason: &str) -> String {
    if reason.is_empty() {
        "Locked".to_string()
    } else {
        format!("Locked: {reason}")
    }
}

fn detail(text: String) -> AnyElement {
    div()
        .min_w_0()
        .max_w(rems(160. / 16.))
        .truncate()
        .text_size(rems(11.5 / 16.))
        .text_color(ui::faint())
        .child(text)
        .into_any_element()
}

/// A filter worth offering as a new branch: one word. git judges the rest
/// (`git check-ref-format`) and its refusal shows like any other error.
fn could_be_branch(text: &str) -> bool {
    !text.is_empty() && !text.contains(char::is_whitespace)
}

/// `↑2 ↓0`, as in the footer and on branches that track an upstream.
fn ahead_behind(ahead: u32, behind: u32) -> Div {
    h_flex()
        .flex_none()
        .gap_1p5()
        .font_family(ui::mono())
        .text_size(ui::code_rems(11.))
        .child(
            div()
                .text_color(if ahead > 0 { ui::fg() } else { ui::muted() })
                .child(format!("\u{2191}{ahead}")),
        )
        .child(
            div()
                .text_color(if behind > 0 { ui::fg() } else { ui::muted() })
                .child(format!("\u{2193}{behind}")),
        )
}

/// Tern's empty and status text: plain, under the filter. Fills the body
/// so the footer stays at the bottom.
fn note(text: impl Into<SharedString>) -> Div {
    div().flex_1().min_h_0().child(
        div()
            .px_4()
            .py_2()
            .text_size(rems(12.5 / 16.))
            .text_color(ui::faint())
            .child(text.into()),
    )
}
