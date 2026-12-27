//! The prompt history panel of `/history`: the store the Gentle Shell
//! terminal app shares, listed as its selector lists it
//! (`design/history-picker/01-composer-card.html`): the title line with
//! its counts and its scope, the filter hint, the search, the list with
//! the age of each prompt, the preview of the selected prompt (as tall as
//! the list), the key legend, and the delete action of each row behind the
//! confirmation of the app.

use std::cell::Cell;
use std::io;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use gentle_core::prompt_history::selector::{Scope, Selector, Way};

use crate::features::prompt_history::{self, Deleted, Loaded};
use crate::features::session::SessionView;
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui;

/// The height of the panel.
const PANEL_HEIGHT: f32 = 560.;
/// The height of one row of its list.
const ROW_HEIGHT: f32 = 32.;
/// The padding of the preview well.
const WELL_PADDING: f32 = 10.;
/// One line of the preview's text.
const LINE: f32 = 20.;
/// The panel's padding on every side (`p_2`), at 100 %.
const PANEL_PADDING: f32 = 8.;

/// A size in pixels at 100 %, as the interface size shows it.
fn scaled(rem_size: Pixels, px_at_100: f32) -> Pixels {
    rems(px_at_100 / 16.).to_pixels(rem_size)
}

/// An open panel: what it lists and where it scrolled.
pub(in crate::features::session) struct HistoryPanel {
    selector: Selector,
    /// The scope asked for last; the list follows once its drain answers.
    wanted: Scope,
    list_scroll: ScrollHandle,
    preview_scroll: ScrollHandle,
    /// The row under the pointer: it shows its delete action, as the
    /// selected row does.
    hovered: Cell<Option<usize>>,
    /// Whether a drain filled it yet; until then a load that finds nothing
    /// puts it away.
    filled: bool,
}

impl HistoryPanel {
    /// The scope its list holds.
    pub(super) fn scope(&self) -> Scope {
        self.selector.scope()
    }

    fn new(scope: Scope) -> Self {
        Self {
            selector: Selector::new(Vec::new(), scope),
            wanted: scope,
            list_scroll: ScrollHandle::new(),
            preview_scroll: ScrollHandle::new(),
            hovered: Cell::new(None),
            filled: false,
        }
    }
}

/// What a key of the panel asks for.
enum Action {
    Close,
    Moved,
    Page(Way),
    Switch(Scope),
    Pick(Option<String>),
    Preview(Way),
    Delete(String),
}

/// The locale key saying what a delete of `scope` does: every copy for
/// the global scope, this project's copies alone for the other.
fn delete_why_key(scope: Scope) -> &'static str {
    match scope {
        Scope::Global => "session.history_panel.delete_why",
        Scope::Project => "session.history_panel.delete_why_project",
    }
}

/// What the transcript says of `file`, a hide list nobody can trust.
pub(super) fn history_blocked_notice(file: &std::path::Path, cx: &App) -> String {
    language::text(cx, "session.history_panel.blocked").replace("{file}", &file.to_string_lossy())
}

impl SessionView {
    /// `/history` (and Ctrl+Shift+R): list the prompt history store the terminal app
    /// shares. With capture off it opens nothing and says why, as the TUI's
    /// extension does: the preference is read off the UI thread first, and
    /// the panel follows only when capture is on.
    pub(crate) fn open_history_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pasted.is_empty() || !self.attachments.is_empty() {
            self.note(language::text(cx, "session.history.blocked"), cx);
            return;
        }
        let setting = cx.background_executor().spawn(async {
            prompt_history::capture_notice_key(&prompt_history::panel_setting())
                .map(|key| (key, prompt_history::preference_file()))
        });
        cx.spawn_in(window, async move |this, cx| {
            let notice = setting.await;
            this.update_in(cx, |this, window, cx| {
                this.history_capture_resolved(notice, window, cx)
            })
        })
        .detach();
    }

    /// What the preference decided: off (`notice`, its key and the file it
    /// names) keeps the history closed and says why; on opens the panel.
    fn history_capture_resolved(
        &mut self,
        notice: Option<(&'static str, PathBuf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((key, file)) = notice {
            let notice = language::text(cx, key).replace("{file}", &file.to_string_lossy());
            self.note(notice, cx);
            return;
        }
        self.show_history_panel(window, cx);
    }

    /// The panel, its search focused and its first drain asked.
    fn show_history_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_model_picker(false, window, cx);
        self.live.effort_picker = false;
        self.live.permission_picker = false;
        self.live.review_picker = false;
        self.live.history_picker = false;
        self.usage.context_details_open = false;
        self.usage.session_details_expanded = false;
        // The panel opens at once and fills when the store answers, so a slow
        // first read never takes the focus back from wherever the user went.
        self.history_panel = Some(HistoryPanel::new(Scope::Project));
        self.history_panel_search.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.focus(window, cx);
        });
        self.ask_history_panel(Scope::Project, window, cx);
    }

    /// Drain `scope` off the UI thread; the panel follows the answer.
    fn ask_history_panel(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        self.history_panel_request = self.history_panel_request.wrapping_add(1);
        let request = self.history_panel_request;
        if let Some(panel) = self.history_panel.as_mut() {
            panel.wanted = scope;
        }
        let cwd = self.cwd.clone();
        let task = cx
            .background_executor()
            .spawn(async move { prompt_history::drain(scope, &cwd) });
        cx.spawn_in(window, async move |this, cx| {
            let loaded = task.await;
            this.update_in(cx, |this, window, cx| {
                this.history_panel_answered(request, scope, loaded, window, cx)
            })
        })
        .detach();
        cx.notify();
    }

    fn history_panel_answered(
        &mut self,
        request: u64,
        scope: Scope,
        loaded: Loaded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if request != self.history_panel_request {
            return;
        }
        let untrusted = match &loaded {
            Loaded::Blocked { file } => Some(file.clone()),
            Loaded::Prompts(_) => None,
        };
        let blocked = untrusted.is_some();
        let empty = matches!(&loaded, Loaded::Prompts(records) if records.is_empty());
        // A first load that finds nothing in every scope, or a hide list it
        // cannot trust, puts the panel away: the notice says why, once, and
        // the confirmation offers to move an untrusted list aside. An
        // empty project keeps the panel, empty, with its scope control: the
        // other scope may hold prompts. A scope asked for while the panel
        // lists another stays as it was when blocked.
        let first = self
            .history_panel
            .as_ref()
            .is_some_and(|panel| !panel.filled);
        if first && (blocked || (empty && scope == Scope::Global)) {
            self.history_panel = None;
            self.focus_composer(window, cx);
            if let Some(file) = untrusted {
                self.history_blocked(file, cx);
            } else {
                self.note(language::text(cx, "session.history_panel.empty"), cx);
            }
            return;
        }
        if untrusted.is_none() {
            self.history_untrusted = None;
        }
        if let Some(panel) = self.history_panel.as_mut() {
            match loaded {
                Loaded::Blocked { .. } => panel.wanted = panel.selector.scope(),
                Loaded::Prompts(records) if !panel.filled => {
                    panel.selector = Selector::new(records, scope);
                    panel.filled = true;
                }
                Loaded::Prompts(records) => panel.selector.switch_scope(scope, records),
            }
            // What was typed while it loaded still filters it, and the list
            // and the preview show their first row and line.
            let query = self.history_panel_search.read(cx).value().to_string();
            panel.selector.set_query(query);
            panel.list_scroll.scroll_to_item(0);
            panel.preview_scroll.set_offset(point(px(0.), px(0.)));
        }
        if let Some(file) = untrusted {
            self.history_blocked(file, cx);
        }
        cx.notify();
    }

    /// A hide list nobody can trust, for either cause (permissions,
    /// corrupted data): one warning card, remembered for the Fix of it and
    /// said once in a row. Opening the history again while the file stays
    /// broken adds no copy.
    fn history_blocked(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        let notice = history_blocked_notice(&file, cx);
        let repeated = matches!(
            self.transcript.items.last(),
            Some(gentle_core::transcript::Item::Notice { text, .. }) if *text == notice
        );
        self.history_untrusted = Some(file);
        if !repeated {
            self.transcript
                .notice(gentle_core::transcript::NoticeLevel::Warning, notice);
            cx.notify();
        }
    }

    /// The confirmation of the app for a hide list nobody can trust: which
    /// file, how to repair it, and what moving it aside costs; its button is
    /// the last resort. The notice's Fix opens it.
    pub(super) fn ask_discard_hide_list(
        &mut self,
        file: PathBuf,
        scope: Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let with_file =
            |key: &'static str| language::text(cx, key).replace("{file}", &file.to_string_lossy());
        let heading = with_file("session.history_panel.discard_title");
        let why = with_file("session.history_panel.discard_why");
        let ok = language::text(cx, "session.history_panel.discard_ok");
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, file, ok) = (this.clone(), file.clone(), ok.clone());
            alert
                .title(heading.clone())
                .description(why.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.discard_hide_list(file.clone(), scope, window, cx)
                    });
                    true
                })
        });
    }

    /// Move `file` aside off the UI thread; the panel hears what it did.
    fn discard_hide_list(
        &mut self,
        file: PathBuf,
        scope: Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = cx.background_executor().spawn({
            let file = file.clone();
            async move { prompt_history::discard_hide_list(&file) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let moved = moved.await;
            this.update_in(cx, |this, window, cx| {
                this.history_panel_discarded(moved, file, scope, window, cx)
            })
        })
        .detach();
    }

    /// What moving the hide list did: the store is read again over a list
    /// that is trusted now (none, so empty), opening the panel when the
    /// blocked load had put it away; a failure is said with the file.
    fn history_panel_discarded(
        &mut self,
        moved: io::Result<PathBuf>,
        file: PathBuf,
        scope: Scope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match moved {
            Ok(_) => {
                self.history_untrusted = None;
                if self.history_panel.is_some() {
                    self.ask_history_panel(scope, window, cx);
                } else {
                    self.open_history_panel(window, cx);
                }
            }
            Err(error) => {
                let notice = language::text(cx, "session.history_panel.discard_failed")
                    .replace("{error}", &error.to_string())
                    .replace("{file}", &file.to_string_lossy());
                self.note(notice, cx);
                cx.notify();
            }
        }
    }

    /// Typed or erased in the search well.
    pub(in crate::features::session) fn history_panel_typed(&mut self, cx: &mut Context<Self>) {
        let query = self.history_panel_search.read(cx).value().to_string();
        if let Some(panel) = self.history_panel.as_mut() {
            panel.selector.set_query(query);
            panel.list_scroll.scroll_to_item(0);
        }
        cx.notify();
    }

    /// The keys of the panel; a key it does not take goes on to the
    /// search well.
    pub(in crate::features::session) fn history_panel_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.history_panel.is_none() {
            return false;
        }
        // A dialog of the app is modal: its keys are its own.
        if window.has_active_dialog(cx) {
            return false;
        }
        // The keys are the panel's only while this view holds the focus: a
        // pane beside it keeps its own.
        if !self.focus_handle.contains_focused(window, cx) {
            return false;
        }
        // The keys are the panel's while it is open, unless the composer
        // itself has the focus.
        if self.composer().focus_handle(cx).is_focused(window) {
            return false;
        }
        let command = key.modifiers.platform || key.modifiers.control;
        if key.modifiers.alt {
            return false;
        }
        // Ctrl+U and Ctrl+K edit the query as they edit the composer (the
        // input has no binding for them): to the start and to the end of
        // the caret's line.
        if command
            && !key.modifiers.shift
            && matches!(key.key.as_str(), "u" | "k")
            && self.history_search_edit(key.key.as_str(), window, cx)
        {
            return true;
        }
        let action = {
            let Some(panel) = self.history_panel.as_mut() else {
                return false;
            };
            let empty_query = panel.selector.query().is_empty();
            match key.key.as_str() {
                "up" | "down" if command && key.modifiers.shift => {
                    Action::Preview(if key.key == "up" { Way::Up } else { Way::Down })
                }
                // Any other chord, and shift alone, go to the search well.
                _ if command || key.modifiers.shift => return false,
                "escape" => Action::Close,
                "up" => {
                    panel.selector.move_selection(Way::Up);
                    Action::Moved
                }
                "down" => {
                    panel.selector.move_selection(Way::Down);
                    Action::Moved
                }
                "pageup" => Action::Page(Way::Up),
                "pagedown" => Action::Page(Way::Down),
                "delete" if empty_query => Action::Delete(
                    panel
                        .selector
                        .selected()
                        .map(|record| record.text.clone())
                        .unwrap_or_default(),
                ),
                "tab" => Action::Switch(panel.selector.other_scope()),
                "enter" => {
                    Action::Pick(panel.selector.selected().map(|record| record.text.clone()))
                }
                "home" if empty_query => {
                    panel.selector.first();
                    Action::Moved
                }
                "end" if empty_query => {
                    panel.selector.last();
                    Action::Moved
                }
                _ => return false,
            }
        };
        match action {
            Action::Close => self.close_history_panel(window, cx),
            Action::Moved => self.history_panel_moved(cx),
            Action::Page(way) => self.page_history_panel(way, cx),
            Action::Switch(scope) => self.ask_history_panel(scope, window, cx),
            Action::Pick(Some(text)) => self.pick_history_panel(text, window, cx),
            Action::Pick(None) => {}
            Action::Preview(way) => self.page_history_preview(way, cx),
            Action::Delete(text) if !text.is_empty() => {
                self.confirm_delete_history_prompt(text, window, cx)
            }
            Action::Delete(_) => {}
        }
        true
    }

    /// Cut the history search's query with an editing chord: `"u"` to the
    /// start of the caret's line, `"k"` to its end. The chord is always the
    /// panel's, also with nothing to cut.
    fn history_search_edit(
        &mut self,
        chord: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (text, caret) = {
            let input = self.history_panel_search.read(cx);
            let text = input.value().to_string();
            let caret = input.cursor().min(text.len());
            (text, caret)
        };
        let (from, to, caret) = match chord {
            "u" => {
                let start = text[..caret].rfind('\n').map_or(0, |at| at + 1);
                (start, caret, start)
            }
            _ => {
                let end = text[caret..].find('\n').map_or(text.len(), |at| caret + at);
                (caret, end, caret)
            }
        };
        if from != to {
            let kept = format!("{}{}", &text[..from], &text[to..]);
            self.history_panel_search.update(cx, |input, cx| {
                input.set_value(kept, window, cx);
                input.set_selected_range(caret..caret, cx);
            });
            // A value set here emits no change event, so the list and the
            // preview follow as they do when the query is typed.
            self.history_panel_typed(cx);
        }
        true
    }

    /// A pageful through the list, as the pageup and pagedown keys and the
    /// legend's caps do it.
    fn page_history_panel(&mut self, way: Way, cx: &mut Context<Self>) {
        if let Some(panel) = self.history_panel.as_mut() {
            panel.selector.page(way);
        }
        self.history_panel_moved(cx);
    }

    /// After the selection moved: the row it is on comes into view and the
    /// preview goes back to its first line.
    fn history_panel_moved(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = self.history_panel.as_ref() {
            let row = panel.selector.counts().position.saturating_sub(1);
            panel.list_scroll.scroll_to_item(row);
            panel.preview_scroll.set_offset(point(px(0.), px(0.)));
        }
        cx.notify();
    }

    /// Page by the rendered viewport, from wherever the wheel left it.
    fn page_history_preview(&mut self, way: Way, cx: &mut Context<Self>) {
        if let Some(panel) = self.history_panel.as_ref() {
            let scroll = &panel.preview_scroll;
            let page = scroll.bounds().size.height;
            let delta = if way == Way::Up { page } else { -page };
            let mut offset = scroll.offset();
            offset.y = (offset.y + delta).clamp(-scroll.max_offset().y, px(0.));
            scroll.set_offset(offset);
        }
        cx.notify();
    }

    /// The selected prompt's text, when one is selected.
    fn history_panel_selected_prompt(&self) -> Option<String> {
        self.history_panel
            .as_ref()
            .and_then(|panel| panel.selector.selected())
            .map(|record| record.text.clone())
    }

    /// A click took the focus from the search: back to it, so the typing
    /// keeps landing in the search well.
    fn refocus_history_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history_panel_search
            .update(cx, |state, cx| state.focus(window, cx));
    }
    fn close_history_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history_panel = None;
        self.history_panel_request = self.history_panel_request.wrapping_add(1);
        self.live.escape_closed = Some(Instant::now());
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// A press outside the panel puts it away and lets the press land.
    /// The pointer is over row `index`, or left the list: a row shows its
    /// delete action while it is hovered or selected.
    fn history_panel_hover(&mut self, hovered: Option<usize>, cx: &mut Context<Self>) {
        if let Some(panel) = self.history_panel.as_ref()
            && panel.hovered.replace(hovered) != hovered
        {
            cx.notify();
        }
    }

    /// A row's delete action: the confirmation of the app, then the delete
    /// off the UI thread. The panel hears what it did.
    fn confirm_delete_history_prompt(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.history_panel.as_ref() else {
            return;
        };
        // The scope is the one the rows hold; while another is asked for,
        // the delete waits for it, so the two never disagree.
        if panel.wanted != panel.selector.scope() {
            return;
        }
        let scope = panel.selector.scope();
        let request = self.history_panel_request;
        let heading = language::text(cx, "session.history_panel.delete_title");
        let why = language::text(cx, delete_why_key(scope));
        let ok = language::text(cx, "session.history_panel.delete_ok");
        let cwd = self.cwd.clone();
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, cwd, text) = (this.clone(), cwd.clone(), text.clone());
            alert
                .title(heading.clone())
                .description(why.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let (cwd, text) = (cwd.clone(), text.clone());
                    let this = this.clone();
                    let confirmed = text.clone();
                    let task = cx
                        .background_executor()
                        .spawn(async move { prompt_history::delete(scope, &cwd, &text) });
                    cx.spawn(async move |cx| {
                        let deleted = task.await;
                        let _ = this.update(cx, |this, cx| {
                            this.history_panel_deleted(request, scope, &confirmed, deleted, cx)
                        });
                    })
                    .detach();
                    true
                })
        });
    }

    /// What the delete of `text` did: one notice when something failed, as
    /// the selector of the extension does. The row leaves the list whenever
    /// the sweep ran, even when some file kept a copy: the tombstone hides
    /// it, and the notice says so.
    fn history_panel_deleted(
        &mut self,
        request: u64,
        scope: Scope,
        text: &str,
        deleted: Deleted,
        cx: &mut Context<Self>,
    ) {
        let notice = match deleted {
            Deleted::Absent => None,
            Deleted::Removed { failed, hidden } => match (failed, hidden) {
                (0, true) => None,
                (0, false) => Some("session.history_panel.delete_hide_failed"),
                (_, true) => Some("session.history_panel.delete_partial"),
                (_, false) => Some("session.history_panel.delete_partial_unhidden"),
            },
        };
        if let Some(key) = notice {
            self.note(language::text(cx, key), cx);
        }
        let removed = matches!(deleted, Deleted::Removed { .. });
        if removed
            && request == self.history_panel_request
            && let Some(panel) = self.history_panel.as_mut()
            && panel.selector.scope() == scope
        {
            // The prompt the confirmation named, which may not be the
            // selected row.
            panel.selector.remove_text(text);
            panel.hovered.set(None);
        }
        cx.notify();
    }

    fn dismiss_history_panel(&mut self, cx: &mut Context<Self>) {
        self.history_panel = None;
        self.history_panel_request = self.history_panel_request.wrapping_add(1);
        cx.notify();
    }

    /// The picked prompt goes into the composer, never sent, and the
    /// panel closes.
    fn pick_history_panel(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.history_panel = None;
        self.history_panel_request = self.history_panel_request.wrapping_add(1);
        self.pasted.clear();
        let end = text.len();
        self.set_composer_text(text, end, window, cx);
        self.focus_composer(window, cx);
        cx.notify();
    }

    pub(super) fn render_history_panel(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel = self.history_panel.as_ref()?;
        let rem = window.rem_size();
        let counts = panel.selector.counts();
        let scope = panel.wanted;
        let labels = [
            language::text(cx, "session.history_panel.scope_project"),
            language::text(cx, "session.history_panel.scope_global"),
        ];
        let counts_text = language::text(cx, "session.history_panel.counts")
            .replace("{position}", &counts.position.to_string())
            .replace("{matched}", &counts.matched.to_string())
            .replace("{loaded}", &counts.loaded.to_string())
            .replace("{total}", &counts.total.to_string());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as i64);
        let hovered = panel.hovered.get();
        // A scope asked for and not loaded yet: its label shows it, while
        // the rows are still the other scope's, so nothing can be deleted.
        let pending = panel.wanted != panel.selector.scope();
        let rows = panel
            .selector
            .rows()
            .map(|row| {
                let index = row.index;
                let picked = row.record.text.clone();
                let deletes = picked.clone();
                let text: SharedString = summary(&picked).into();
                let age = row
                    .record
                    .ts
                    .map(|ts| {
                        gentle_core::sessions::relative_time(now, ts as i64, &|key| {
                            language::text(cx, key)
                        })
                    })
                    .unwrap_or_default();
                let color = if row.selected { ui::accent() } else { ui::fg() };
                h_flex()
                    .id(("history-panel-row", index))
                    .debug_selector(move || format!("history-panel-row-{index}"))
                    .relative()
                    .w_full()
                    // Rows keep their height when the list scrolls.
                    .flex_shrink_0()
                    .h(scaled(rem, ROW_HEIGHT))
                    .items_center()
                    .gap_2()
                    .pl(scaled(rem, 12.))
                    .pr(scaled(rem, 6.))
                    .rounded_md()
                    .when(row.selected, |row| {
                        row.bg(ui::surface_hover()).child(ui::accent_bar())
                    })
                    .hover(|style| style.bg(ui::surface_hover()))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        this.history_panel_hover(Some(index), cx);
                        cx.stop_propagation();
                    }))
                    .child(
                        h_flex()
                            .id(("history-panel-pick", index))
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick_history_panel(picked.to_string(), window, cx);
                            }))
                            .child(
                                div()
                                    .debug_selector(move || format!("history-panel-title-{index}"))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(color)
                                    .child(text),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(rems(12. / 16.))
                                    .text_color(color)
                                    .child(age),
                            ),
                    )
                    .when(row.selected || hovered == Some(index), |row| {
                        row.child(
                            ActionButton::new(("history-panel-delete", index))
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Trash))
                                .debug_selector(move || format!("history-panel-row-delete-{index}"))
                                .disabled(pending)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm_delete_history_prompt(deletes.clone(), window, cx);
                                })),
                        )
                    })
            })
            .collect::<Vec<_>>();
        let preview_lines: Vec<String> = panel
            .selector
            .selected()
            .map(|record| record.text.lines().map(String::from).collect())
            .unwrap_or_default();
        Some(
            v_flex()
                .id("prompt-history-panel")
                .debug_selector(|| "prompt-history-panel".into())
                .w_full()
                .h(scaled(rem, PANEL_HEIGHT))
                .gap_2()
                .p(scaled(rem, PANEL_PADDING))
                .rounded_xl()
                .border_1()
                .border_color(ui::border_strong())
                .bg(ui::surface())
                .shadow_lg()
                .font_family(cx.theme().font_family.clone())
                .text_size(rems(13. / 16.))
                .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                    // A dialog of the app is modal: its clicks are its own.
                    if !window.has_active_dialog(cx) {
                        this.dismiss_history_panel(cx);
                    }
                }))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::accent())
                                .child(language::text(cx, "session.history_panel.title")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(12. / 16.))
                                .text_color(ui::muted())
                                .child(counts_text),
                        )
                        .child(ui::segmented(
                            "history-panel-scope",
                            language::text(cx, "session.history_panel.legend_scope"),
                            &labels,
                            Some(usize::from(scope == Scope::Global)),
                            cx.listener(|this, index: &usize, window, cx| {
                                let scope = if *index == 0 {
                                    Scope::Project
                                } else {
                                    Scope::Global
                                };
                                this.ask_history_panel(scope, window, cx);
                                this.refocus_history_search(window, cx);
                            }),
                        )),
                )
                .child(
                    div()
                        .text_size(rems(12. / 16.))
                        .text_color(ui::muted())
                        .child(language::text(cx, "session.history_panel.hint")),
                )
                .child(ui::search_well(&self.history_panel_search))
                .child(
                    div()
                        .id("history-panel-well")
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .rounded_lg()
                        .bg(ui::well())
                        .border_1()
                        .border_color(ui::border())
                        .p(scaled(rem, 4.))
                        .child(
                            v_flex()
                                .id("history-panel-list")
                                .w_full()
                                .h_full()
                                .min_h_0()
                                .overflow_y_scroll()
                                .track_scroll(&panel.list_scroll)
                                .children(rows),
                        )
                        .on_mouse_move(cx.listener(|this, _, _, cx| {
                            this.history_panel_hover(None, cx);
                        }))
                        .vertical_scrollbar(&panel.list_scroll),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .gap_1()
                        .child(
                            div()
                                .text_size(rems(13. / 16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ui::accent())
                                .child(language::text(cx, "session.history_panel.preview")),
                        )
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .rounded_lg()
                                .bg(ui::well())
                                .border_1()
                                .border_color(ui::border())
                                .px(scaled(rem, 12.))
                                .py(scaled(rem, WELL_PADDING))
                                .child(
                                    v_flex()
                                        .id("history-panel-preview")
                                        .debug_selector(|| "history-panel-preview".into())
                                        .w_full()
                                        .h_full()
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .track_scroll(&panel.preview_scroll)
                                        .text_color(ui::fg())
                                        .children(preview_lines.into_iter().map(|line| {
                                            div()
                                                .min_h(scaled(rem, LINE))
                                                .flex_shrink_0()
                                                .child(line)
                                        })),
                                )
                                .vertical_scrollbar(&panel.preview_scroll),
                        ),
                )
                .child(
                    // Distribute the hints across the row, the space before
                    // the first and after the last equal to the space between
                    // them: an empty hint at each end takes a share of it.
                    h_flex()
                        .id("history-panel-legend")
                        .debug_selector(|| "history-panel-legend".into())
                        .w_full()
                        .min_h(rems(20. / 16.))
                        .flex_wrap()
                        .justify_between()
                        .gap_x(rems(12. / 16.))
                        .gap_y(rems(4. / 16.))
                        .child(div().flex_none())
                        .children([
                            ui::hint(
                                [
                                    ui::key_button(
                                        "history-panel-page-up",
                                        language::text(cx, "session.history_panel.key_page_up"),
                                    )
                                    .debug_selector(|| "history-panel-page-up".into())
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.page_history_panel(Way::Up, cx);
                                            this.refocus_history_search(window, cx);
                                        },
                                    )),
                                    ui::key_button(
                                        "history-panel-page-down",
                                        language::text(cx, "session.history_panel.key_page_down"),
                                    )
                                    .debug_selector(|| "history-panel-page-down".into())
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.page_history_panel(Way::Down, cx);
                                            this.refocus_history_search(window, cx);
                                        },
                                    )),
                                ],
                                language::text(cx, "session.history_panel.legend_page"),
                            )
                            .debug_selector(|| "history-panel-hint-page".into()),
                            ui::hint(
                                [ui::key_button(
                                    "history-panel-scope",
                                    language::text(cx, "session.history_panel.key_tab"),
                                )
                                .debug_selector(|| "history-panel-scope".into())
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        if let Some(panel) = this.history_panel.as_ref() {
                                            let scope = panel.selector.other_scope();
                                            this.ask_history_panel(scope, window, cx);
                                            this.refocus_history_search(window, cx);
                                        }
                                    },
                                ))],
                                language::text(cx, "session.history_panel.legend_scope"),
                            )
                            .debug_selector(|| "history-panel-hint-scope".into()),
                            ui::hint(
                                [ui::key_button("history-panel-enter", "↵")
                                    .debug_selector(|| "history-panel-enter".into())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(text) = this.history_panel_selected_prompt() {
                                            this.pick_history_panel(text, window, cx);
                                        }
                                    }))],
                                language::text(cx, "session.history_panel.legend_select"),
                            )
                            .debug_selector(|| "history-panel-hint-select".into()),
                            ui::hint(
                                [
                                    // The chord the arrows stand for; its arrows
                                    // act, as the whole combination.
                                    ui::kbd(language::text(cx, "session.history_panel.key_ctrl"))
                                        .into_any_element(),
                                    ui::kbd(language::text(cx, "session.history_panel.key_shift"))
                                        .into_any_element(),
                                    ui::key_button("history-panel-preview-up", "↑")
                                        .debug_selector(|| "history-panel-preview-up".into())
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.page_history_preview(Way::Up, cx);
                                            this.refocus_history_search(window, cx);
                                        }))
                                        .into_any_element(),
                                    ui::key_button("history-panel-preview-down", "↓")
                                        .debug_selector(|| "history-panel-preview-down".into())
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.page_history_preview(Way::Down, cx);
                                            this.refocus_history_search(window, cx);
                                        }))
                                        .into_any_element(),
                                ],
                                language::text(cx, "session.history_panel.legend_preview"),
                            )
                            .debug_selector(|| "history-panel-hint-preview".into()),
                            ui::hint(
                                [ui::key_button(
                                    "history-panel-delete",
                                    language::text(cx, "session.history_panel.key_delete"),
                                )
                                .debug_selector(|| "history-panel-delete".into())
                                .when(!pending, |cap| {
                                    cap.on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(text) = this.history_panel_selected_prompt() {
                                            this.confirm_delete_history_prompt(text, window, cx);
                                        }
                                    }))
                                })],
                                language::text(cx, "session.history_panel.legend_delete"),
                            )
                            .debug_selector(|| "history-panel-hint-delete".into()),
                        ])
                        .child(div().flex_none()),
                )
                .into_any_element(),
        )
    }
}

fn summary(text: &str) -> String {
    text.lines().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::{
        Deleted, HistoryPanel, Loaded, PANEL_PADDING, Scope, Selector, SessionView, delete_why_key,
        summary,
    };
    use gentle_core::chat_width::ChatWidth;
    use gentle_core::prompt_history::picker::PromptRecord;

    use crate::features::prompt_history;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::h_flex;
    use gpui_kit::{
        AppContext as _, Bounds, Context, Entity, IntoElement, Keystroke, Modifiers,
        ParentElement as _, Pixels, Render, Styled as _, TestAppContext, VisualTestContext, Window,
        px, size,
    };

    /// Two session views side by side, as two panes of a workspace.
    struct Beside(Entity<SessionView>, Entity<SessionView>);

    impl Render for Beside {
        fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            h_flex()
                .w_full()
                .h_full()
                .children([self.0.clone(), self.1.clone()])
        }
    }

    fn panel<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
    ) -> (Entity<SessionView>, &'a mut VisualTestContext) {
        panel_records(cx, vec![PromptRecord::new(text), PromptRecord::new("next")])
    }

    /// A session view in a headless window, as `setup` leaves it, with the
    /// search well focused.
    fn session_with(
        cx: &mut TestAppContext,
        setup: impl FnOnce(&mut SessionView, &mut Window, &mut Context<SessionView>),
    ) -> (Entity<SessionView>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let mut session = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
                view.backend.started = true;
                view.usage.context_test_ready = true;
                view.usage.context_stats_received = true;
                setup(&mut view, window, cx);
                view
            });
            session = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = session.unwrap();
        view.update_in(cx, |view, window, cx| {
            view.history_panel_search
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        });
        cx.run_until_parked();
        (view, cx)
    }

    /// Capture on in the isolated homes, as the Configuration switch
    /// saves it: the open needs it, so every test that opens the panel
    /// calls this once it runs in the isolated child.
    fn capture_on() {
        prompt_history::set_enabled(true).expect("the preference is saved");
    }

    /// The same panel over the records given, for the tests that need
    /// more than `panel`'s two.
    fn panel_records(
        cx: &mut TestAppContext,
        records: Vec<PromptRecord>,
    ) -> (Entity<SessionView>, &mut VisualTestContext) {
        session_with(cx, |view, _, _| {
            let mut panel = HistoryPanel::new(Scope::Project);
            panel.selector = Selector::new(records, Scope::Project);
            panel.filled = true;
            view.history_panel = Some(panel);
        })
    }

    #[::gpui::test]
    fn history_panel_opens(cx: &mut TestAppContext) {
        if crate::features::workspace::isolate_test_homes(
            "features::session::view::history_panel::tests::history_panel_opens",
        ) {
            return;
        }
        capture_on();
        let (view, cx) = session_with(cx, |_, _, _| {});
        view.update_in(cx, |view, window, cx| {
            view.open_history_panel(window, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.history_panel.is_some()));
    }

    /// The last line the transcript says, when it is a notice.
    fn last_notice(view: &SessionView) -> Option<String> {
        match view.transcript.items.last() {
            Some(gentle_core::transcript::Item::Notice { text, .. }) => Some(text.clone()),
            _ => None,
        }
    }

    /// With no preference saved (off by default), `/history` opens nothing
    /// and says once where to turn capture on.
    #[::gpui::test]
    fn history_stays_closed_with_capture_off(cx: &mut TestAppContext) {
        if crate::features::workspace::isolate_test_homes(
            "features::session::view::history_panel::tests::history_stays_closed_with_capture_off",
        ) {
            return;
        }
        let (view, cx) = session_with(cx, |_, _, _| {});
        view.update_in(cx, |view, window, cx| view.open_history_panel(window, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.history_panel.is_none(), "the panel opened");
            let notice = last_notice(view).expect("a notice says why");
            assert!(
                notice.contains("Configuration") && notice.contains("History capture"),
                "{notice}"
            );
        });
    }

    /// A preference file nobody can use keeps the history closed, and the
    /// notice names the file to fix or remove.
    #[::gpui::test]
    fn history_stays_closed_with_a_malformed_preference(cx: &mut TestAppContext) {
        if crate::features::workspace::isolate_test_homes(
            "features::session::view::history_panel::tests::history_stays_closed_with_a_malformed_preference",
        ) {
            return;
        }
        let file = prompt_history::preference_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{not the preference").unwrap();
        let (view, cx) = session_with(cx, |_, _, _| {});
        view.update_in(cx, |view, window, cx| view.open_history_panel(window, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.history_panel.is_none(), "the panel opened");
            let notice = last_notice(view).expect("a notice says why");
            assert!(
                notice.contains(file.to_string_lossy().as_ref())
                    && notice.contains("GENTLE_PI_HISTORY_CAPTURE=1"),
                "{notice}"
            );
        });
        std::fs::remove_file(&file).unwrap();
    }

    /// A hide list nobody can trust closes the panel and offers to move it
    /// aside; moved, the history opens again over a trusted (empty) list.
    #[::gpui::test]
    fn a_blocked_history_reopens_once_the_hide_list_is_moved_aside(cx: &mut TestAppContext) {
        if crate::features::workspace::isolate_test_homes(
            "features::session::view::history_panel::tests::a_blocked_history_reopens_once_the_hide_list_is_moved_aside",
        ) {
            return;
        }
        capture_on();
        let (view, cx) = session_with(cx, |_, _, _| {});
        let dir = std::env::temp_dir().join(format!("gs-history-blocked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hidden.json");
        std::fs::write(&file, "{}").unwrap();
        let notices = |view: &SessionView| {
            view.transcript
                .items
                .iter()
                .filter(|item| {
                    matches!(item, gentle_core::transcript::Item::Notice { text, .. } if text.contains("hidden.json"))
                })
                .count()
        };
        // The open asks the preference in the background before the panel
        // exists, so each open is parked before its answer is played; the
        // parked drain found an empty project, and the blocked answer stands
        // for the first load it is.
        view.update_in(cx, |view, window, cx| view.open_history_panel(window, cx));
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            view.history_panel.as_mut().expect("the panel opens").filled = false;
            let request = view.history_panel_request;
            view.history_panel_answered(
                request,
                Scope::Project,
                Loaded::Blocked { file: file.clone() },
                window,
                cx,
            );
            assert!(
                view.history_panel.is_none(),
                "nothing is listed over a hide list nobody can trust"
            );
            assert_eq!(notices(view), 1, "said once");
            // The real drain of the open is stale from here on.
            view.dismiss_history_panel(cx);
        });
        // Opened again while the file is still broken: no second copy.
        view.update_in(cx, |view, window, cx| view.open_history_panel(window, cx));
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            view.history_panel.as_mut().expect("the panel opens").filled = false;
            let request = view.history_panel_request;
            view.history_panel_answered(
                request,
                Scope::Project,
                Loaded::Blocked { file: file.clone() },
                window,
                cx,
            );
            assert_eq!(notices(view), 1, "the notice is not repeated");
            view.dismiss_history_panel(cx);
        });
        cx.run_until_parked();

        // The notice carries the Fix that opens the confirmation.
        let last = view.read_with(cx, |view, _| view.transcript.items.len()) - 1;
        let fix_id: &'static str = format!("history-hide-list-fix-{last}").leak();
        let fix = cx.debug_bounds(fix_id).expect("the notice has a Fix");
        cx.simulate_click(fix.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(file.exists(), "Fix asks first; nothing moved on its own");

        view.update_in(cx, |view, window, cx| {
            view.discard_hide_list(file.clone(), Scope::Project, window, cx);
        });
        cx.run_until_parked();

        assert!(!file.exists(), "the hide list left its place");
        assert!(
            view.read_with(cx, |view, _| view.history_panel.is_some()),
            "the history opens again"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[::gpui::test]
    fn history_search_edit_chords_cut_the_query(cx: &mut TestAppContext) {
        let (view, cx) = panel(cx, "prompt");
        let set = |cx: &mut VisualTestContext, text: &str, caret: usize| {
            view.update_in(cx, |view, window, cx| {
                view.history_panel_search.update(cx, |input, cx| {
                    input.set_value(text, window, cx);
                    input.set_selected_range(caret..caret, cx);
                });
            });
            cx.run_until_parked();
        };
        let query = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, cx| {
                let input = view.history_panel_search.read(cx);
                (input.value().to_string(), input.cursor())
            })
        };
        let selector_query = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.history_panel
                    .as_ref()
                    .expect("the panel is open")
                    .selector
                    .query()
                    .to_string()
            })
        };
        let press = |cx: &mut VisualTestContext, key: &str| {
            let keystroke = cx
                .update(|_, cx| Keystroke::parse_with_os(key, cx.platform_info().os))
                .expect("a keystroke");
            cx.update(|window, cx| window.dispatch_keystroke(keystroke, cx));
            cx.run_until_parked();
        };

        // The search is one line, so Ctrl+U cuts everything before the caret.
        set(cx, "one two three", 8);
        press(cx, "ctrl-u");
        assert_eq!(query(cx), ("three".to_string(), 0));
        // What filters the list follows the well, as it does when typing.
        assert_eq!(selector_query(cx), "three");

        // Ctrl+K cuts everything after it.
        set(cx, "one two three", 3);
        press(cx, "ctrl-k");
        assert_eq!(query(cx), ("one".to_string(), 3));
        assert_eq!(selector_query(cx), "one");

        // Nothing before the caret: the chord is consumed, the query kept.
        set(cx, "kept", 0);
        press(cx, "ctrl-u");
        assert_eq!(query(cx).0, "kept");

        // The panel stays open and the typed text still filters.
        assert!(view.read_with(cx, |view, _| view.history_panel.is_some()));
    }

    #[::gpui::test]
    fn history_layout_row_and_pick(cx: &mut TestAppContext) {
        let prompt = "first line\nsecond line\nthird line";
        let (view, cx) = panel(cx, prompt);
        let row = cx.debug_bounds("history-panel-row-0").unwrap();
        let title = cx.debug_bounds("history-panel-title-0").unwrap();
        assert!(
            title.top() >= row.top() && title.bottom() <= row.bottom(),
            "{title:?} outside {row:?}"
        );
        cx.simulate_click(title.center(), Modifiers::none());
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(view.composer.read(cx).value().to_string(), prompt)
        });
    }

    #[::gpui::test]
    fn history_layout_footer_geometry(cx: &mut TestAppContext) {
        let (view, cx) = panel(cx, "prompt");
        let hints = [
            "history-panel-hint-page",
            "history-panel-hint-scope",
            "history-panel-hint-select",
            "history-panel-hint-preview",
            "history-panel-hint-delete",
        ];
        cx.simulate_resize(size(px(1200.), px(900.)));
        cx.run_until_parked();
        let wide = hints.map(|id| cx.debug_bounds(id).unwrap());
        // The caps make the row wider than the panel now, so the legend
        // may wrap; hints that share a row still sit between equal gaps.
        let mut rows: Vec<Vec<Bounds<Pixels>>> = Vec::new();
        for hint in wide.iter() {
            match rows
                .iter_mut()
                .find(|row| (row[0].top() - hint.top()).abs() <= px(1.))
            {
                Some(row) => row.push(*hint),
                None => rows.push(vec![*hint]),
            }
        }
        for row in &rows {
            let gaps = (0..row.len().saturating_sub(1))
                .map(|i| row[i + 1].left() - row[i].right())
                .collect::<Vec<_>>();
            for gap in &gaps {
                assert!(
                    (*gap - gaps[0]).abs() <= px(1.),
                    "unequal gaps {gaps:?} in {row:?}"
                );
            }
        }
        cx.simulate_resize(size(px(420.), px(900.)));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let legend = cx.debug_bounds("history-panel-legend").unwrap();
        let preview = cx.debug_bounds("history-panel-preview").unwrap();
        let narrow = hints.map(|id| cx.debug_bounds(id).unwrap());
        assert!(
            narrow.iter().any(|hint| hint.top() > narrow[0].top()),
            "did not wrap {narrow:?}"
        );
        for hint in narrow {
            assert!(
                hint.left() >= legend.left()
                    && hint.right() <= legend.right()
                    && hint.top() >= legend.top()
                    && hint.bottom() <= legend.bottom()
                    && hint.top() >= preview.bottom(),
                "hint {hint:?} legend {legend:?} preview {preview:?}"
            );
        }
    }

    /// On one row, the legend spreads its hints with as much space before
    /// the first and after the last as between them: the conversation as
    /// wide as the pane lets the row fit.
    #[::gpui::test]
    fn history_layout_footer_spreads_space_equally(cx: &mut TestAppContext) {
        cx.update(|cx| crate::features::session::chat_width::set_width(ChatWidth::Full, cx));
        let (_view, cx) = panel(cx, "prompt");
        let hints = [
            "history-panel-hint-page",
            "history-panel-hint-scope",
            "history-panel-hint-select",
            "history-panel-hint-preview",
            "history-panel-hint-delete",
        ];
        cx.simulate_resize(size(px(1600.), px(900.)));
        cx.run_until_parked();
        let row = hints.map(|id| cx.debug_bounds(id).unwrap());
        assert!(
            row.iter()
                .all(|hint| (hint.top() - row[0].top()).abs() <= px(1.)),
            "the hints did not fit one row: {row:?}"
        );
        let panel = cx.debug_bounds("prompt-history-panel").unwrap();
        // The panel's own padding frames the row; inside it, the row's
        // space before the first hint and after the last equals the space
        // between the hints.
        let (before, after) = (
            row[0].left() - panel.left() - px(PANEL_PADDING),
            panel.right() - row[4].right() - px(PANEL_PADDING),
        );
        let between = row
            .windows(2)
            .map(|w| w[1].left() - w[0].right())
            .collect::<Vec<_>>();
        for gap in between.iter().chain([&before, &after]) {
            assert!(
                (*gap - between[0]).abs() <= px(1.5),
                "unequal space: before {before:?} between {between:?} after {after:?}"
            );
        }
    }

    #[::gpui::test]
    fn history_preview_keys_move_scroll_offset(cx: &mut TestAppContext) {
        let text = (0..80)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (view, cx) = panel(cx, &text);
        let scroll = view.read_with(cx, |view, _| {
            view.history_panel.as_ref().unwrap().preview_scroll.clone()
        });
        assert_eq!(scroll.offset().y, px(0.));
        cx.simulate_keystrokes("ctrl-shift-down");
        cx.run_until_parked();
        let down = scroll.offset().y;
        assert!(down < px(0.), "down did not scroll: {down:?}");
        cx.simulate_keystrokes("ctrl-shift-up");
        cx.run_until_parked();
        assert!(
            scroll.offset().y > down,
            "up did not scroll back: {:?}",
            scroll.offset()
        );
    }

    #[test]
    fn multiline_prompt_summary_keeps_full_record() {
        let prompt = "first line\nsecond line\r\nthird";
        let record = gentle_core::prompt_history::picker::PromptRecord::new(prompt);
        assert_eq!(summary(&record.text), "first line second line third");
        assert_eq!(record.text, prompt);
        assert_eq!(summary("single line"), "single line");
    }

    /// The page caps of the legend page the list as the pageup and
    /// pagedown keys do: the row moves a pageful, the preview goes back to
    /// its first line, and the click leaves the typing in the search well.
    #[::gpui::test]
    fn history_legend_page_caps_page_the_list_like_the_keys(cx: &mut TestAppContext) {
        let tall: String = (0..30)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut records = vec![PromptRecord::new(tall)];
        records.extend((0..11).map(|n| PromptRecord::new(format!("prompt {n}"))));
        let (view, cx) = panel_records(cx, records);
        let scroll = view.read_with(cx, |view, _| {
            view.history_panel.as_ref().unwrap().preview_scroll.clone()
        });
        // The preview starts scrolled, as the chord leaves it.
        cx.simulate_keystrokes("ctrl-shift-down");
        cx.run_until_parked();
        assert!(
            scroll.offset().y < px(0.),
            "the preview did not scroll: {:?}",
            scroll.offset()
        );
        let page_down = cx.debug_bounds("history-panel-page-down").unwrap();
        cx.simulate_click(page_down.center(), Modifiers::none());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let panel = view.history_panel.as_ref().unwrap();
            assert_eq!(
                panel.selector.counts().position,
                11,
                "the page down cap did not page"
            );
            assert_eq!(
                scroll.offset().y,
                px(0.),
                "the page down cap did not reset the preview"
            );
        });
        // The pageup key still pages back, through the same path.
        cx.simulate_keystrokes("pageup");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let position = view
                .history_panel
                .as_ref()
                .unwrap()
                .selector
                .counts()
                .position;
            assert_eq!(position, 1, "the pageup key did not page back");
        });
        // The cap's click kept the search well the typing's.
        cx.simulate_keystrokes("x");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(
                view.history_panel_search.read(cx).value().to_string(),
                "x",
                "a click on a cap took the typing from the search well"
            );
        });
    }

    /// The enter cap picks the selected prompt: it lands in the composer
    /// and the panel closes, as the enter key does.
    #[::gpui::test]
    fn history_legend_enter_cap_picks_the_selected_prompt(cx: &mut TestAppContext) {
        let (view, cx) = panel(cx, "first line\nsecond line");
        let enter = cx.debug_bounds("history-panel-enter").unwrap();
        cx.simulate_click(enter.center(), Modifiers::none());
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(
                view.composer.read(cx).value().to_string(),
                "first line\nsecond line"
            );
            assert!(view.history_panel.is_none(), "the panel stayed open");
        });
    }

    /// The preview caps page the preview a viewport at a time, each one
    /// the full ctrl+shift+up and ctrl+shift+down chord it stands for.
    #[::gpui::test]
    fn history_legend_preview_caps_page_the_preview(cx: &mut TestAppContext) {
        let text = (0..80)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (view, cx) = panel(cx, &text);
        let scroll = view.read_with(cx, |view, _| {
            view.history_panel.as_ref().unwrap().preview_scroll.clone()
        });
        let down = cx.debug_bounds("history-panel-preview-down").unwrap();
        cx.simulate_click(down.center(), Modifiers::none());
        cx.run_until_parked();
        let after_down = scroll.offset().y;
        assert!(
            after_down < px(0.),
            "the down cap did not scroll: {after_down:?}"
        );
        let up = cx.debug_bounds("history-panel-preview-up").unwrap();
        cx.simulate_click(up.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(
            scroll.offset().y > after_down,
            "the up cap did not scroll back: {:?}",
            scroll.offset()
        );
    }

    /// The delete cap asks first, as the delete key does: the dialog is
    /// the app's, and the panel stays until it is answered.
    #[::gpui::test]
    fn history_legend_delete_cap_asks_first(cx: &mut TestAppContext) {
        let (view, cx) = panel(cx, "prompt");
        let del = cx.debug_bounds("history-panel-delete").unwrap();
        cx.simulate_click(del.center(), Modifiers::none());
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            assert!(window.has_active_dialog(cx), "the delete cap did not ask");
            assert!(
                view.history_panel.is_some(),
                "the panel closed before the dialog was answered"
            );
        });
    }

    /// A delete that could not rewrite every file still removes its row,
    /// with the notice saying copies remain.
    #[::gpui::test]
    fn history_delete_that_left_copies_removes_the_row_and_says_so(cx: &mut TestAppContext) {
        let (view, cx) = panel(cx, "prompt");
        let before = view.read_with(cx, |view, _| {
            view.history_panel.as_ref().unwrap().selector.counts().total
        });
        view.update_in(cx, |view, _, cx| {
            let request = view.history_panel_request;
            let scope = view.history_panel.as_ref().unwrap().selector.scope();
            view.history_panel_deleted(
                request,
                scope,
                "prompt",
                Deleted::Removed {
                    failed: 1,
                    hidden: true,
                },
                cx,
            );
        });
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.history_panel.as_ref().unwrap().selector.counts().total,
                before - 1,
                "a row whose copies remain stayed listed"
            );
            assert!(matches!(
                view.transcript.items.last(),
                Some(gentle_core::transcript::Item::Notice { text, .. })
                    if text == "Some history files could not be checked or rewritten; the prompt is hidden, but copies may remain on disk."
            ));
        });
    }

    /// The prompt the confirmation named leaves the list, not the selected
    /// row: A selected, B hovered and deleted, A stays.
    #[::gpui::test]
    fn history_deleted_removes_the_confirmed_prompt_not_the_selected_row(cx: &mut TestAppContext) {
        let (view, cx) = panel(cx, "A");
        view.update_in(cx, |view, _, cx| {
            view.history_panel_hover(Some(1), cx);
            let request = view.history_panel_request;
            let scope = view.history_panel.as_ref().unwrap().selector.scope();
            view.history_panel_deleted(
                request,
                scope,
                "next",
                Deleted::Removed {
                    failed: 0,
                    hidden: true,
                },
                cx,
            );
        });
        view.read_with(cx, |view, _| {
            let selector = &view.history_panel.as_ref().unwrap().selector;
            let listed: Vec<String> = selector.rows().map(|row| row.record.text.clone()).collect();
            assert_eq!(listed, ["A"], "the wrong prompt left the list");
            assert_eq!(
                selector.selected().map(|record| record.text.as_str()),
                Some("A")
            );
        });
    }

    /// While a scope asked for is still loading, the label shows it and the
    /// rows are the other scope's: no delete can be asked until they agree.
    #[::gpui::test]
    fn history_delete_waits_until_the_rows_match_the_scope_label(cx: &mut TestAppContext) {
        let (view, cx) = panel(cx, "prompt");
        view.update(cx, |view, cx| {
            view.history_panel.as_mut().unwrap().wanted = Scope::Global;
            cx.notify();
        });
        cx.run_until_parked();

        let del = cx.debug_bounds("history-panel-delete").unwrap();
        cx.simulate_click(del.center(), Modifiers::none());
        cx.run_until_parked();
        let trash = cx.debug_bounds("history-panel-row-delete-0").unwrap();
        cx.simulate_click(trash.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(
            !cx.update(|window, cx| window.has_active_dialog(cx)),
            "a delete was asked under a scope the rows do not hold"
        );

        // The trash was hit where it sits: with the scopes agreeing it asks.
        view.update(cx, |view, cx| {
            view.history_panel.as_mut().unwrap().wanted = Scope::Project;
            cx.notify();
        });
        cx.run_until_parked();
        let trash = cx.debug_bounds("history-panel-row-delete-0").unwrap();
        cx.simulate_click(trash.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(
            cx.update(|window, cx| window.has_active_dialog(cx)),
            "the trash did not ask once the scope settled"
        );
    }

    /// A first load that finds nothing in the project keeps the panel,
    /// empty, with its scope control: the other scope may hold prompts. Only
    /// an empty global scope puts it away.
    #[::gpui::test]
    fn history_first_empty_project_keeps_the_panel_and_an_empty_global_closes_it(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = session_with(cx, |view, _, _| {
            view.history_panel = Some(HistoryPanel::new(Scope::Project));
        });
        view.update_in(cx, |view, window, cx| {
            let request = view.history_panel_request;
            view.history_panel_answered(
                request,
                Scope::Project,
                Loaded::Prompts(Vec::new()),
                window,
                cx,
            );
        });
        cx.run_until_parked();
        assert!(
            view.read_with(cx, |view, _| view.history_panel.is_some()),
            "the empty project put the panel away"
        );
        assert!(
            cx.debug_bounds("history-panel-scope").is_some(),
            "the scope control was not drawn"
        );

        view.update_in(cx, |view, window, cx| {
            view.history_panel = Some(HistoryPanel::new(Scope::Global));
            let request = view.history_panel_request;
            view.history_panel_answered(
                request,
                Scope::Global,
                Loaded::Prompts(Vec::new()),
                window,
                cx,
            );
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(
                view.history_panel.is_none(),
                "the empty global kept the panel"
            );
            assert!(matches!(
                view.transcript.items.last(),
                Some(gentle_core::transcript::Item::Notice { text, .. })
                    if text == "No prompt history available."
            ));
        });
    }

    /// The keys are the panel's only while its view holds the focus: with
    /// the focus in the pane beside it, Enter leaves this composer alone.
    #[::gpui::test]
    fn history_keys_need_the_focus_in_their_view(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let mut new = |cx: &mut Context<SessionView>, panel: bool| {
                let mut view = SessionView::new(std::env::temp_dir(), None, window, cx, false);
                view.backend.started = true;
                view.usage.context_test_ready = true;
                view.usage.context_stats_received = true;
                if panel {
                    view.history_panel = Some(HistoryPanel::new(Scope::Project));
                }
                view
            };
            let left = cx.new(|cx| new(cx, true));
            let right = cx.new(|cx| new(cx, false));
            built = Some((left.clone(), right.clone()));
            gpui_kit::base::Root::new(cx.new(|_| Beside(left, right)), window, cx)
        });
        let (left, right) = built.unwrap();
        left.update_in(cx, |view, window, cx| {
            view.history_panel.as_mut().unwrap().selector =
                Selector::new(vec![PromptRecord::new("chosen")], Scope::Project);
            view.history_panel.as_mut().unwrap().filled = true;
            view.history_panel_search
                .update(cx, |input, cx| input.focus(window, cx));
        });
        right.update_in(cx, |view, window, cx| view.focus_composer(window, cx));
        cx.run_until_parked();

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        left.read_with(cx, |view, cx| {
            assert_eq!(
                view.composer.read(cx).value().to_string(),
                "",
                "the pane without the focus took the key"
            );
            assert!(view.history_panel.is_some(), "the panel closed from afar");
        });
        // With the focus back in its search well, the same key picks.
        left.update_in(cx, |view, window, cx| {
            view.refocus_history_search(window, cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        left.read_with(cx, |view, cx| {
            assert_eq!(view.composer.read(cx).value().to_string(), "chosen");
            assert!(view.history_panel.is_none());
        });
    }

    /// The confirmation says what a delete of its scope does: every copy
    /// for the global scope, this project's copies for the other.
    #[test]
    fn delete_why_follows_the_scope() {
        assert_eq!(
            delete_why_key(Scope::Global),
            "session.history_panel.delete_why"
        );
        assert_eq!(
            delete_why_key(Scope::Project),
            "session.history_panel.delete_why_project"
        );
    }
}
