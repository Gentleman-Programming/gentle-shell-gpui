//! The prompt history panel of `/history2`: the store the Gentle Shell
//! terminal app shares, listed as its selector lists it
//! (`design/history-picker/01-composer-card.html`): the title line with
//! its counts and its scope, the filter hint, the search, the list with
//! the age of each prompt, the preview of the selected prompt (as tall as
//! the list), the key legend, and the delete action of each row behind the
//! confirmation of the app. With capture off it opens
//! nothing and
//! says why, once, as the selector of the extension does.

use std::cell::Cell;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use gentle_core::prompt_history::{
    policy::{Policy, Resolution},
    selector::{Scope, Selector, Way},
};

use crate::features::prompt_history::{self, Deleted, Loaded};
use crate::features::session::SessionView;
use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui;

/// The height of the panel.
const PANEL_HEIGHT: f32 = 560.;
/// The height of one row of its list.
const ROW_HEIGHT: f32 = 32.;
/// The padding of the panel and of its wells.
const PANEL_PADDING: f32 = 8.;
const WELL_PADDING: f32 = 10.;
/// What the title line, the hint, the search, the legend and the gaps take
/// of the panel; the list and the preview share the rest.
const CHROME: f32 = 154.;
/// One line of the preview's text.
const LINE: f32 = 20.;

/// The height of the list and of the preview: they are the same.
fn block_height() -> f32 {
    ((PANEL_HEIGHT - 2. * PANEL_PADDING - CHROME) / 2.).max(LINE)
}

/// The height of the preview's text, inside its well.
fn preview_height() -> f32 {
    (block_height() - LINE - 4. - 2. * WELL_PADDING).max(LINE)
}

/// The rows of the preview's text shown at once.
fn preview_rows() -> usize {
    (preview_height() / LINE).floor() as usize
}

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
    Switch(Scope),
    Pick(Option<String>),
    Preview(Way),
    Delete(String),
}

/// Why capture is off, naming what decides it, as the selector of the
/// extension does; where it names the path to Customize in the terminal
/// app, this names the setting of this app.
fn capture_off_notice(resolution: &Resolution, cx: &App) -> String {
    if resolution.environment_override == Some(Policy::Off) {
        return language::text(cx, "session.history_panel.off_environment");
    }
    if resolution.malformed {
        let file = prompt_history::preference_file().display().to_string();
        return language::text(cx, "session.history_panel.off_file").replace("{file}", &file);
    }
    language::text(cx, "session.history_panel.off")
}

impl SessionView {
    /// `/history2`: list the prompt history store the terminal app
    /// shares. With capture off, one notice and nothing else: no registry
    /// entry, no store read and no panel.
    pub(crate) fn open_history_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pasted.is_empty() || !self.attachments.is_empty() {
            self.note(language::text(cx, "session.history.blocked"), cx);
            return;
        }
        let resolution = prompt_history::setting();
        if !resolution.enabled {
            self.note(capture_off_notice(&resolution, cx), cx);
            return;
        }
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
        let blocked = matches!(loaded, Loaded::Blocked);
        let empty = matches!(&loaded, Loaded::Prompts(records) if records.is_empty());
        // A first load that finds nothing, or a hide list it cannot trust,
        // puts the panel away: the notice says why, once. A scope asked for
        // while the panel lists another stays as it was when blocked.
        let first = self
            .history_panel
            .as_ref()
            .is_some_and(|panel| !panel.filled);
        if first && (empty || blocked) {
            self.history_panel = None;
            self.focus_composer(window, cx);
            let key = if empty {
                "session.history_panel.empty"
            } else {
                "session.history_panel.blocked"
            };
            self.note(language::text(cx, key), cx);
            return;
        }
        if let Some(panel) = self.history_panel.as_mut() {
            match loaded {
                Loaded::Blocked => panel.wanted = panel.selector.scope(),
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
        if blocked {
            self.note(language::text(cx, "session.history_panel.blocked"), cx);
        }
        cx.notify();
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
        // The keys are the panel's while it is open, unless the composer
        // itself has the focus.
        if self.composer().focus_handle(cx).is_focused(window) {
            return false;
        }
        let command = key.modifiers.platform || key.modifiers.control;
        if key.modifiers.alt {
            return false;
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
                "pageup" => {
                    panel.selector.page(Way::Up);
                    Action::Moved
                }
                "pagedown" => {
                    panel.selector.page(Way::Down);
                    Action::Moved
                }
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
            Action::Moved => {
                if let Some(panel) = self.history_panel.as_ref() {
                    let row = panel.selector.counts().position.saturating_sub(1);
                    panel.list_scroll.scroll_to_item(row);
                    panel.preview_scroll.set_offset(point(px(0.), px(0.)));
                }
                cx.notify();
            }
            Action::Switch(scope) => self.ask_history_panel(scope, window, cx),
            Action::Pick(Some(text)) => self.pick_history_panel(text, window, cx),
            Action::Pick(None) => {}
            Action::Preview(way) => self.page_history_preview(way, window, cx),
            Action::Delete(text) if !text.is_empty() => {
                self.confirm_delete_history_prompt(text, window, cx)
            }
            Action::Delete(_) => {}
        }
        true
    }

    /// Page the preview by its visible rows, from wherever the wheel left it.
    fn page_history_preview(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.history_panel.as_mut() {
            let total = panel
                .selector
                .selected()
                .map_or(0, |record| record.text.lines().count());
            let rows = preview_rows();
            let line = scaled(window.rem_size(), LINE);
            let shown = ((panel.preview_scroll.offset().y / line).max(0.) as usize).min(total);
            let offset = panel.selector.preview_offset();
            // The wheel moved the text without the selector: catch up first.
            panel
                .selector
                .scroll_preview(shown as isize - offset as isize, total, rows);
            let step = if way == Way::Up {
                -(rows as isize)
            } else {
                rows as isize
            };
            panel.selector.scroll_preview(step, total, rows);
            let top = line * panel.selector.preview_offset() as f32;
            panel.preview_scroll.set_offset(point(px(0.), top));
        }
        cx.notify();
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
        let scope = panel.selector.scope();
        let request = self.history_panel_request;
        let heading = language::text(cx, "session.history_panel.delete_title");
        let why = language::text(cx, "session.history_panel.delete_why");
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
                    let task = cx
                        .background_executor()
                        .spawn(async move { prompt_history::delete(scope, &cwd, &text) });
                    cx.spawn(async move |cx| {
                        let deleted = task.await;
                        let _ = this.update(cx, |this, cx| {
                            this.history_panel_deleted(request, scope, deleted, cx)
                        });
                    })
                    .detach();
                    true
                })
        });
    }

    /// What the delete did: one notice when something failed, as the
    /// selector of the extension does, and the row leaves the list.
    fn history_panel_deleted(
        &mut self,
        request: u64,
        scope: Scope,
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
            panel.selector.remove_selected();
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
        let rows = panel
            .selector
            .rows()
            .map(|row| {
                let index = row.index;
                let text: SharedString = row.record.text.clone().into();
                let age = row
                    .record
                    .ts
                    .map(|ts| {
                        gentle_core::sessions::relative_time(now, ts as i64, &|key| {
                            language::text(cx, key)
                        })
                    })
                    .unwrap_or_default();
                let picked = text.to_string();
                let deletes = text.to_string();
                let color = if row.selected { ui::accent() } else { ui::fg() };
                h_flex()
                    .id(("history-panel-row", index))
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
                .p_2()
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
                            &labels,
                            Some(usize::from(scope == Scope::Global)),
                            cx.listener(|this, index: &usize, window, cx| {
                                let scope = if *index == 0 {
                                    Scope::Project
                                } else {
                                    Scope::Global
                                };
                                this.ask_history_panel(scope, window, cx);
                                // The click took the focus from the search: back to it.
                                this.history_panel_search
                                    .update(cx, |state, cx| state.focus(window, cx));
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
                        .h(scaled(rem, block_height()))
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
                        .h(scaled(rem, block_height()))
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
                                .h(scaled(rem, block_height() - LINE - 4.))
                                .rounded_lg()
                                .bg(ui::well())
                                .border_1()
                                .border_color(ui::border())
                                .px(scaled(rem, 12.))
                                .py(scaled(rem, WELL_PADDING))
                                .child(
                                    v_flex()
                                        .id("history-panel-preview")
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
                .child(h_flex().w_full().justify_center().child(ui::hint_row([
                    ui::hint(
                        [
                            ui::kbd(ui::shortcut("pageup")),
                            ui::kbd(ui::shortcut("pagedown")),
                        ],
                        language::text(cx, "session.history_panel.legend_page"),
                    ),
                    ui::hint(
                        [ui::kbd(ui::shortcut("tab"))],
                        language::text(cx, "session.history_panel.legend_scope"),
                    ),
                    ui::hint(
                        [ui::kbd(ui::shortcut("enter"))],
                        language::text(cx, "session.history_panel.legend_select"),
                    ),
                    ui::hint(
                        [
                            ui::kbd(ui::shortcut("ctrl-shift-up")),
                            ui::kbd(ui::shortcut("ctrl-shift-down")),
                        ],
                        language::text(cx, "session.history_panel.legend_preview"),
                    ),
                    ui::hint(
                        [ui::kbd(ui::shortcut("delete"))],
                        language::text(cx, "session.history_panel.legend_delete"),
                    ),
                ])))
                .into_any_element(),
        )
    }
}
