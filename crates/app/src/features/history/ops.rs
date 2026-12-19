//! The Git pane's actions: running one off the UI thread, the inline prompt
//! for a name or a message, and the confirmations before what can't be
//! undone.

use gentle_core::git::ops::{InProgress, PullMode, ResetMode, explain_prompt, replace_subject};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::*;

use super::{HistoryView, Outcome};
use crate::features::git;
use crate::shared::language;
use crate::shared::pane::{AskAgent, OpenCommitDiff, OpenTerminalAt};

/// What the inline prompt asks for.
#[derive(Clone)]
pub(super) enum Ask {
    /// A new branch at `at` (a hash, or `HEAD`), switched to when `checkout`.
    Branch { at: String, label: String },
    /// A new tag at `at`, annotated when the second field has a message.
    Tag { at: String, label: String },
    /// A stash of every change, with an optional message.
    Stash,
    /// A new remote: name and URL.
    Remote,
    /// HEAD's new message.
    Reword,
}

impl Ask {
    pub(super) fn title(&self, cx: &App) -> String {
        match self {
            Ask::Branch { label, .. } => format!(
                "{} {label}",
                language::text(cx, "history.prompt.new_branch_prefix")
            ),
            Ask::Tag { label, .. } => format!(
                "{} {label}",
                language::text(cx, "history.prompt.new_tag_prefix")
            ),
            Ask::Stash => language::text(cx, "history.prompt.stash"),
            Ask::Remote => language::text(cx, "history.prompt.remote"),
            Ask::Reword => language::text(cx, "history.prompt.reword"),
        }
    }

    /// The text key of the button that submits it.
    pub(super) fn confirm_key(&self) -> &'static str {
        match self {
            Ask::Branch { .. } | Ask::Tag { .. } => "history.prompt.create",
            Ask::Stash => "history.prompt.stash_ok",
            Ask::Remote => "history.prompt.add",
            Ask::Reword => "history.prompt.save",
        }
    }
}

/// The inline prompt under the toolbar: one or two fields.
pub(super) struct Prompt {
    pub ask: Ask,
    pub first: Entity<InputState>,
    pub second: Option<Entity<InputState>>,
    _subscriptions: Vec<Subscription>,
}

impl HistoryView {
    /// Run `job` in the repository off the UI thread, saying `doing` in the
    /// footer meanwhile and `done` after, then read the history again.
    /// `doing` is a text key; the footer translates it.
    pub(super) fn run_op(
        &mut self,
        doing: &'static str,
        done: impl Into<String>,
        job: impl FnOnce(&git::Folder) -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let top = self.toplevel.clone();
        let done = done.into();
        self.busy = Some(doing);
        self.outcome = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { job(&top) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                this.outcome = Some(match result {
                    Ok(()) => Outcome::Done(done),
                    Err(error) => Outcome::Failed(error),
                });
                this.reload(cx);
            });
        })
        .detach();
    }

    pub(super) fn fetch(&mut self, cx: &mut Context<Self>) {
        self.run_op(
            "history.op.fetching",
            language::text(cx, "history.op.fetched"),
            git::ops::fetch_all,
            cx,
        );
    }

    pub(super) fn pull(&mut self, cx: &mut Context<Self>) {
        let mode = self.pull_mode;
        self.run_op(
            "history.op.pulling",
            language::text(cx, "history.op.pulled"),
            move |top| git::ops::pull(top, mode),
            cx,
        );
    }

    pub(super) fn set_pull_mode(&mut self, mode: PullMode, cx: &mut Context<Self>) {
        self.pull_mode = mode;
        cx.notify();
    }

    pub(super) fn push(&mut self, cx: &mut Context<Self>) {
        self.run_op(
            "history.op.pushing",
            language::text(cx, "history.op.pushed"),
            git::push,
            cx,
        );
    }

    pub(super) fn switch(&mut self, branch: String, cx: &mut Context<Self>) {
        let done = format!(
            "{} {branch}",
            language::text(cx, "history.op.switched_prefix")
        );
        self.run_op(
            "history.op.switching",
            done,
            move |top| git::ops::switch(top, &branch),
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn delete_branch(
        &mut self,
        checked_top: git::Folder,
        branch: String,
        expected: gentle_core::git::ops::BranchRefIdentity,
        force: bool,
        require_merged_head: bool,
        reprompt_on_change: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() || self.toplevel != checked_top {
            return;
        }
        let ran = checked_top.clone();
        let done = format!(
            "{} {branch}",
            language::text(cx, "history.op.deleted_branch_prefix")
        );
        self.busy = Some("history.op.deleting_branch");
        self.outcome = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let delete_branch = branch.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    git::ops::delete_branch(
                        &checked_top,
                        &delete_branch,
                        &expected,
                        force,
                        require_merged_head,
                    )
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                let still_here = this.toplevel == ran;
                match result {
                    Ok(()) => {
                        if still_here {
                            this.outcome = Some(Outcome::Done(done));
                            this.reload(cx);
                        } else {
                            cx.notify();
                        }
                    }
                    Err(git::ops::DeleteBranchError::Changed) => {
                        if still_here {
                            this.reload(cx);
                            if reprompt_on_change {
                                this.confirm_delete_branch(branch, None, window, cx);
                            }
                        } else {
                            cx.notify();
                        }
                    }
                    Err(git::ops::DeleteBranchError::Failed(error)) => {
                        if still_here {
                            this.outcome = Some(Outcome::Failed(error));
                            this.reload(cx);
                        } else {
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn confirm_delete_branch(
        &mut self,
        branch: String,
        expected_commit: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let top = self.toplevel.clone();
        let checked_top = top.clone();
        self.busy = Some("history.op.checking_branch");
        self.outcome = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let check_branch = branch.clone();
            let check = cx
                .background_executor()
                .spawn(async move { git::ops::branch_delete_check(&top, &check_branch) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                if this.toplevel != checked_top {
                    cx.notify();
                    return;
                }
                let check = match check {
                    Ok(check) => check,
                    Err(error) => {
                        this.outcome = Some(Outcome::Failed(error));
                        cx.notify();
                        return;
                    }
                };
                if expected_commit
                    .as_deref()
                    .is_some_and(|commit| check.identity.tip != commit)
                {
                    this.reload(cx);
                    return;
                }
                cx.notify();
                let prompt = check.prompt(&branch, &|key| language::text(cx, key));
                let require_merged_head = check.requires_merged_head();
                let reprompt_on_change = expected_commit.is_none();
                let expected = check.identity;
                let this = cx.entity().downgrade();
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let (this, branch, expected, checked_top) = (
                        this.clone(),
                        branch.clone(),
                        expected.clone(),
                        checked_top.clone(),
                    );
                    alert
                        .title(prompt.title.clone())
                        .description(prompt.description.clone())
                        .ok_text(prompt.ok.clone())
                        .ok_variant(ButtonVariant::Danger)
                        .show_cancel(true)
                        .on_ok(move |_, window, cx| {
                            let (branch, expected, checked_top) =
                                (branch.clone(), expected.clone(), checked_top.clone());
                            let _ = this.update(cx, |this, cx| {
                                this.delete_branch(
                                    checked_top,
                                    branch,
                                    expected,
                                    prompt.force,
                                    require_merged_head,
                                    reprompt_on_change,
                                    window,
                                    cx,
                                )
                            });
                            true
                        })
                });
            });
        })
        .detach();
    }

    pub(super) fn checkout_detached(&mut self, hash: String, cx: &mut Context<Self>) {
        let done = format!(
            "{} {}",
            language::text(cx, "history.op.checked_out_prefix"),
            short(&hash)
        );
        self.run_op(
            "history.op.checking_out",
            done,
            move |top| git::ops::checkout_detached(top, &hash),
            cx,
        );
    }

    pub(super) fn cherry_pick(&mut self, hash: String, merge: bool, cx: &mut Context<Self>) {
        let done = format!(
            "{} {}",
            language::text(cx, "history.op.cherry_picked_prefix"),
            short(&hash)
        );
        self.run_op(
            "history.op.cherry_picking",
            done,
            move |top| git::ops::cherry_pick(top, &hash, merge),
            cx,
        );
    }

    pub(super) fn revert(&mut self, hash: String, merge: bool, cx: &mut Context<Self>) {
        let done = format!(
            "{} {}",
            language::text(cx, "history.op.reverted_prefix"),
            short(&hash)
        );
        self.run_op(
            "history.op.reverting",
            done,
            move |top| git::ops::revert(top, &hash, merge),
            cx,
        );
    }

    pub(super) fn reset(&mut self, hash: String, mode: ResetMode, cx: &mut Context<Self>) {
        let done = format!(
            "{} {}",
            language::text(cx, "history.op.reset_to_prefix"),
            short(&hash)
        );
        self.run_op(
            "history.op.resetting",
            done,
            move |top| git::ops::reset(top, &hash, mode),
            cx,
        );
    }

    /// Reset that drops uncommitted work asks first.
    pub(super) fn confirm_reset_discard(
        &mut self,
        hash: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let branch = self
            .read()
            .and_then(|h| h.current.clone())
            .unwrap_or_else(|| "HEAD".into());
        let this = cx.entity().downgrade();
        let title = format!(
            "{} {branch} {} {}?",
            language::text(cx, "history.confirm.reset_title_prefix"),
            language::text(cx, "history.confirm.reset_title_mid"),
            short(&hash)
        );
        let why = language::text(cx, "history.confirm.reset_why");
        let ok = language::text(cx, "history.confirm.reset_ok");
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, hash) = (this.clone(), hash.clone());
            alert
                .title(title.clone())
                .description(why.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let hash = hash.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.reset(hash, ResetMode::DiscardChanges, cx)
                    });
                    true
                })
        });
    }

    pub(super) fn delete_tag(&mut self, tag: String, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let title = format!(
            "{} {tag}?",
            language::text(cx, "history.confirm.delete_tag_title_prefix")
        );
        let why = language::text(cx, "history.confirm.delete_tag_why");
        let ok = language::text(cx, "history.confirm.delete_tag_ok");
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, tag) = (this.clone(), tag.clone());
            alert
                .title(title.clone())
                .description(why.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let tag = tag.clone();
                    let _ = this.update(cx, |this, cx| {
                        let done = format!(
                            "{} {tag}",
                            language::text(cx, "history.op.deleted_tag_prefix")
                        );
                        this.run_op(
                            "history.op.deleting_tag",
                            done,
                            move |top| git::ops::delete_tag(top, &tag),
                            cx,
                        )
                    });
                    true
                })
        });
    }

    pub(super) fn push_tag(&mut self, tag: String, cx: &mut Context<Self>) {
        let Some(remote) = self.default_remote() else {
            let failed = language::text(cx, "history.op.no_remote");
            self.outcome = Some(Outcome::Failed(failed));
            cx.notify();
            return;
        };
        let done = format!(
            "{} {tag} {} {remote}",
            language::text(cx, "history.op.pushed_tag_prefix"),
            language::text(cx, "history.op.to_prefix")
        );
        self.run_op(
            "history.op.pushing_tag",
            done,
            move |top| git::ops::push_tag(top, &remote, &tag),
            cx,
        );
    }

    pub(super) fn lfs(&mut self, op: git::ops::Lfs, cx: &mut Context<Self>) {
        let remote = self.default_remote();
        let done = format!(
            "{} {}",
            language::text(cx, op.label_key()),
            language::text(cx, "history.op.lfs_done")
        );
        self.run_op(
            "history.op.lfs",
            done,
            move |top| git::ops::lfs(top, op, remote.as_deref()),
            cx,
        );
    }

    /// `origin` when there is one, else the first remote.
    pub(super) fn default_remote(&self) -> Option<String> {
        let remotes = &self.read()?.remotes;
        remotes
            .iter()
            .find(|r| *r == "origin")
            .or(remotes.first())
            .cloned()
    }

    pub(super) fn finish(&mut self, op: InProgress, abort: bool, cx: &mut Context<Self>) {
        if abort {
            let done = format!(
                "{} {}",
                language::text(cx, op.label_key()),
                language::text(cx, "history.op.aborted")
            );
            self.run_op(
                "history.op.aborting",
                done,
                move |top| git::ops::abort_in_progress(top, op),
                cx,
            );
        } else {
            let done = format!(
                "{} {}",
                language::text(cx, op.label_key()),
                language::text(cx, "history.op.finished")
            );
            self.run_op(
                "history.op.continuing",
                done,
                move |top| git::ops::continue_in_progress(top, op),
                cx,
            );
        }
    }

    pub(super) fn confirm_abort(
        &mut self,
        op: InProgress,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let title = format!(
            "{} {}?",
            language::text(cx, "history.confirm.abort_title_prefix"),
            language::text(cx, op.label_key()).to_lowercase()
        );
        let why = language::text(cx, "history.confirm.abort_why");
        let ok = language::text(cx, "history.confirm.abort_ok");
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title(title.clone())
                .description(why.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.finish(op, true, cx));
                    true
                })
        });
    }

    pub(super) fn copy_hash(&self, hash: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(hash.to_string()));
    }

    /// The full message, read off the UI thread, then copied.
    pub(super) fn copy_message(&self, hash: String, cx: &mut Context<Self>) {
        let top = self.toplevel.clone();
        cx.spawn(async move |_, cx| {
            let message = cx
                .background_executor()
                .spawn(async move { git::ops::message(&top, &hash) })
                .await;
            if let Some(message) = message {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(message)));
            }
        })
        .detach();
    }

    /// Say, in a notification, why what would open on this computer (an
    /// agent, an editor) doesn't for another machine's repository; whether
    /// it is one.
    pub(super) fn say_why_not_here(&self, window: &mut Window, cx: &mut App) -> bool {
        let Some(machine) = self.toplevel.machine() else {
            return false;
        };
        let reason = crate::features::remote::opens_later(machine.name(), cx);
        window.push_notification(Notification::info(reason), cx);
        true
    }

    pub(super) fn explain(&self, short: &str, subject: &str, window: &mut Window, cx: &mut App) {
        // An agent here can't read another machine's repository.
        if self.say_why_not_here(window, cx) {
            return;
        }
        window.dispatch_action(
            Box::new(AskAgent {
                cwd: self.toplevel.to_path_buf(),
                prompt: explain_prompt(short, subject),
            }),
            cx,
        );
    }

    /// A terminal in the repository's folder, on the machine it is on.
    pub(super) fn open_terminal(&self, window: &mut Window, cx: &mut App) {
        if let Some(machine) = self.toplevel.machine() {
            let action = crate::features::remote::OpenTerminal {
                machine: machine.fingerprint().to_owned(),
                name: machine.name().to_owned(),
                cwd: self.toplevel.path().to_string_lossy().into_owned(),
            };
            window.dispatch_action(Box::new(action), cx);
            return;
        }
        window.dispatch_action(
            Box::new(OpenTerminalAt {
                cwd: self.toplevel.to_path_buf(),
            }),
            cx,
        );
    }

    pub(super) fn open_file_diff(&self, path: String, window: &mut Window, cx: &mut App) {
        let Some(commit) = self.selected_commit() else {
            return;
        };
        // Another machine's repository: its diff is read there.
        if self.toplevel.is_remote() {
            let open = crate::features::remote::OpenDiff {
                root: self.toplevel.clone(),
                path,
                commit: Some((commit.hash.clone(), commit.parents.first().cloned())),
            };
            window.dispatch_action(Box::new(open), cx);
            return;
        }
        window.dispatch_action(
            Box::new(OpenCommitDiff {
                root: self.toplevel.to_path_buf(),
                path: path.into(),
                commit: commit.hash.clone(),
                parent: commit.parents.first().cloned(),
            }),
            cx,
        );
    }

    // ── The inline prompt ───────────────────────────────────────────────────

    /// Ask for a name or a message under the toolbar; `initial` fills the
    /// first field.
    pub(super) fn ask(
        &mut self,
        ask: Ask,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (first_hint, second_hint) = match &ask {
            Ask::Branch { .. } => ("history.prompt.branch_name", None),
            Ask::Tag { .. } => (
                "history.prompt.tag_name",
                Some("history.prompt.tag_message"),
            ),
            Ask::Stash => ("history.prompt.message", None),
            Ask::Remote => ("history.prompt.name", Some("history.prompt.url")),
            Ask::Reword => ("history.prompt.summary", None),
        };
        let first = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(language::text(cx, first_hint))
                .default_value(initial)
        });
        let second = second_hint.map(|hint| {
            cx.new(|cx| InputState::new(window, cx).placeholder(language::text(cx, hint)))
        });
        let mut subscriptions = Vec::new();
        for input in std::iter::once(&first).chain(second.as_ref()) {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit_prompt(window, cx);
                    }
                },
            ));
        }
        first.update(cx, |state, cx| state.focus(window, cx));
        self.prompt = Some(Prompt {
            ask,
            first,
            second,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    pub(super) fn cancel_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn submit_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        let first = prompt.first.read(cx).value().to_string();
        let second = prompt
            .second
            .as_ref()
            .map(|s| s.read(cx).value().to_string())
            .unwrap_or_default();
        window.focus(&self.focus, cx);
        match prompt.ask {
            Ask::Branch { at, .. } => {
                let done = format!(
                    "{} {}",
                    language::text(cx, "history.op.created_switched_prefix"),
                    first.trim()
                );
                self.run_op(
                    "history.op.creating_branch",
                    done,
                    move |top| git::ops::create_branch(top, &first, &at, true),
                    cx,
                )
            }
            Ask::Tag { at, .. } => {
                let done = format!(
                    "{} {}",
                    language::text(cx, "history.op.created_tag_prefix"),
                    first.trim()
                );
                self.run_op(
                    "history.op.creating_tag",
                    done,
                    move |top| git::ops::create_tag(top, &first, &at, &second),
                    cx,
                )
            }
            Ask::Stash => {
                let done = language::text(cx, "history.op.stashed");
                self.run_op(
                    "history.op.stashing",
                    done,
                    move |top| git::stash_push(top, &first),
                    cx,
                )
            }
            Ask::Remote => {
                let done = format!(
                    "{} {}",
                    language::text(cx, "history.op.added_remote_prefix"),
                    first.trim()
                );
                self.run_op(
                    "history.op.adding_remote",
                    done,
                    move |top| git::ops::add_remote(top, &first, &second),
                    cx,
                )
            }
            Ask::Reword => {
                let done = language::text(cx, "history.op.message_saved");
                self.run_op(
                    "history.op.saving_message",
                    done,
                    move |top| {
                        let old = git::ops::message(top, "HEAD").unwrap_or_default();
                        git::ops::reword_head(top, &replace_subject(&old, &first))
                    },
                    cx,
                )
            }
        }
    }

    /// Reword HEAD's summary; its body stays as it is.
    pub(super) fn reword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(subject) = self
            .commits
            .iter()
            .find(|c| c.head)
            .map(|c| c.subject.clone())
        else {
            return;
        };
        self.ask(Ask::Reword, subject, window, cx);
    }
}

fn short(hash: &str) -> &str {
    hash.get(..7).unwrap_or(hash)
}
