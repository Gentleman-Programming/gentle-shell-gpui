//! The screen's render: the field to talk, and under it the map with the panel
//! beside it, or in one column with the panel first when both don't fit
//! (`gentle_core::command_center::panel_beside`).

use gentle_core::command_center::{
    OWN_WORDS, PANEL_WIDTH, SessionEntry, SessionState, one_line, panel_beside, totals, waited,
    without_marks,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{IndentInline, OutdentInline, Textarea};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pi_rpc::UiAnswer;

use super::map::{count_words, state_words};
use super::{
    Chosen, CommandCenter, CommandCenterEvent, Note, Place, Standing, Talk, asks_for_words,
};
use crate::features::session::command_center::{
    QuestionKind, SessionQuestion, SessionSubagent, SubagentState,
};
use crate::features::session::{SessionView, now_ms, prose};
use crate::features::workspace::SessionKey;
use crate::shared::button::ActionButton;
use crate::shared::ui::ScrollArea as _;
use crate::shared::{language, ui};

/// The lines shown at first of what a session last said, and the most letters
/// drawn and read out, more than they hold: the rest shows when asked for.
const SAID_LINES: usize = 12;
const SAID_MOST: usize = 2000;

/// The most lines shown of why a session failed: its tab has it all.
const FAILURE_LINES: usize = 6;

/// How many sessions that failed, or finished, the panel lists at first.
const NEWS_MOST: usize = 3;

/// The room on the panel's right for its scrollbar, px at 100 %.
const PANEL_RIGHT: f32 = 14.;

/// The line under the field, px at 100 %: as high as its buttons.
const LINE: f32 = 24.;

/// The most letters drawn and read out of a text that takes one line or two.
pub(super) const LINE_MOST: usize = 400;

/// The field's width at most while it is alone, px at 100 %. Over the panel
/// it is as wide as what is under it.
const TALK_MAX_WIDTH: f32 = 760.;

/// The height of an answer's field with one line, and of its button: the
/// line, px at 100 %, and the padding and borders, which don't scale.
const ANSWER_LINE: f32 = 20.;
const ANSWER_EDGES: f32 = 18.;

/// Around the screen's parts and between them, px at 100 %.
const GAP: f32 = 16.;

/// The height at most of the menu of sessions, px at 100 %.
const MENU_MAX_HEIGHT: f32 = 360.;

/// How many sessions wait for the user, in words.
pub fn needs_you_text(count: usize, cx: &App) -> String {
    match count {
        0 => language::text(cx, "command_center.needs_you.none"),
        1 => language::text(cx, "command_center.needs_you.one"),
        _ => language::text(cx, "command_center.needs_you.many").replace("{}", &count.to_string()),
    }
}

/// A text a screen reader finds as `role`.
pub(super) fn text(
    id: impl Into<ElementId>,
    role: Role,
    text: impl Into<SharedString>,
) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .role(role)
        .aria_label(text.clone())
        .min_w_0()
        .child(text)
}

fn heading(id: &'static str, words: impl Into<SharedString>) -> Stateful<Div> {
    text(id, Role::Heading, words)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::fg())
}

pub(super) fn quiet(id: &'static str, words: impl Into<SharedString>) -> Stateful<Div> {
    text(id, Role::Paragraph, words)
        .text_xs()
        .text_color(ui::muted())
}

/// The machine and the workspace a session runs in.
fn place(entry: &SessionEntry<SessionKey>) -> String {
    match &entry.machine {
        Some(machine) => format!("{} · {}", machine.name, entry.workspace.name),
        None => entry.workspace.name.clone(),
    }
}

/// How long the session of `entry` waits for an answer, when that is known.
pub(super) fn waits(entry: &SessionEntry<SessionKey>, cx: &App) -> Option<String> {
    let (count, unit) = waited(now_ms(), entry.since?)?;
    Some(language::text(cx, unit).replace("{}", &count.to_string()))
}

pub(super) fn button(id: &'static str, label: String) -> ActionButton {
    ui::tab_stop(ActionButton::new(id).small())
        .debug_selector(move || id.into())
        .label(label)
}

impl Render for CommandCenter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.take_back(window, cx);
        self.note_keyboard(window, cx);
        self.follow_time(cx);
        self.drawn = self.on_screen();
        let available = self.available(window);
        let beside = panel_beside(available.width) && !self.sessions.is_empty();
        let talk = self.render_talk(window, cx);
        let screen = v_flex()
            .id("command-center")
            .debug_selector(|| "command-center".into())
            .role(Role::Group)
            .aria_label(language::text(cx, "command_center.name"))
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .capture_any_mouse_down(cx.listener(|this, event, _, _| this.on_mouse_press(event)))
            .capture_key_down(
                cx.listener(|this, event, window, cx| this.on_key_press(event, window, cx)),
            )
            .on_key_down(cx.listener(Self::on_key))
            // Tab indents in a field of several lines: here it goes on.
            .capture_action(cx.listener(|_, _: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|_, _: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            }))
            .child(self.measure(cx));
        if self.bare() {
            let talk = talk.max_w(rems(TALK_MAX_WIDTH / 16.)).mx_auto();
            return screen.child(v_flex().size_full().justify_center().p_4().child(talk));
        }
        let panel = self.render_panel(window, cx);
        if beside {
            let width = available.width - PANEL_WIDTH - 3. * GAP;
            let map = self.render_map(width, None, window, cx);
            return screen.gap_4().p_4().child(talk).child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .gap_4()
                    .child(map)
                    .child(
                        v_flex()
                            .flex_none()
                            .w(rems(PANEL_WIDTH / 16.))
                            .min_h_0()
                            .child(
                                v_flex()
                                    .size_full()
                                    .scroll_y()
                                    .child(panel.pr(rems(PANEL_RIGHT / 16.))),
                            ),
                    ),
            );
        }
        let width = available.width - 2. * GAP;
        let map = (!self.sessions.is_empty()).then(|| {
            let map = self.render_map(width, Some(available.height), window, cx);
            map.relative().child(self.hold_map(window, cx))
        });
        screen.child(
            div()
                .relative()
                .size_full()
                .child(
                    div()
                        .id("command-center-page")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.page)
                        .child(
                            v_flex()
                                .w_full()
                                .gap_4()
                                .p_4()
                                .child(talk)
                                .child(panel)
                                .children(map),
                        ),
                )
                .vertical_scrollbar(&self.page),
        )
    }
}

impl CommandCenter {
    /// The screen's size in px at 100 %: as measured last frame, or the
    /// window's on the first one.
    fn available(&self, window: &Window) -> Size<f32> {
        match self.size.get() {
            measured if measured.width > 0. => measured,
            _ => at_100(window.viewport_size(), window),
        }
    }

    /// Records the screen's size and redraws when it changes, so a resize,
    /// the sidebars or the interface size reach the layout.
    fn measure(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let size = self.size.clone();
        let view = cx.entity().downgrade();
        canvas(
            move |bounds, window, cx| {
                let (measured, was) = (at_100(bounds.size, window), size.get());
                let changed = |a: f32, b: f32| (a - b).abs() >= 0.5;
                if changed(measured.width, was.width) || changed(measured.height, was.height) {
                    size.set(measured);
                    let _ = view.update(cx, |_, cx| cx.notify());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// In the only column, keeps the map under the pointer, or with the
    /// keyboard, where it is when what is over it takes more room, or less.
    fn hold_map(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (page, was) = (self.page.clone(), self.map_at.clone());
        let focus = self.map.focus.clone();
        let rests = self.map.pointer_rests(window);
        let view = cx.entity().downgrade();
        canvas(
            move |bounds, window, cx| {
                // In the column, whatever it is scrolled to.
                let scrolled = page.offset().y;
                let at = Bounds::new(bounds.origin - point(px(0.), scrolled), bounds.size);
                let Some(was) = was.replace(Some(at)) else {
                    return;
                };
                let pointer = window.mouse_position() - point(px(0.), scrolled);
                let moved = at.top() - was.top();
                let looked_at = (was.contains(&pointer) && !rests) || focus.is_focused(window);
                if moved.abs() >= px(0.5) && looked_at {
                    page.set_offset(point(px(0.), scrolled - moved));
                    let _ = view.update(cx, |_, cx| cx.notify());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// The field and who gets what is written, under the question of the day
    /// when there is nothing else to look at. The line under them has always
    /// its room: it says what was sent, else what the sessions do.
    fn render_talk(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let input = self.message(window, cx);
        let question = language::text(cx, "command_center.question");
        v_flex()
            .debug_selector(|| "command-center-talk".into())
            .flex_none()
            .w_full()
            .min_w_0()
            .gap_2()
            .when(self.bare(), |talk| {
                talk.child(heading("command-center-question", question.clone()).text_xl())
            })
            .child(
                ui::card()
                    .min_w_0()
                    .p_2()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "command-center-message".into())
                            .min_w_0()
                            .child(Textarea::new(&input).appearance(false).aria_label(question)),
                    )
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_2()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(self.render_target(window, cx)),
                            )
                            .child(
                                button(
                                    "command-center-send",
                                    language::text(cx, "command_center.send"),
                                )
                                .primary()
                                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                            ),
                    ),
            )
            .child(self.render_line(cx))
    }

    fn render_line(&self, cx: &mut Context<Self>) -> Div {
        // An answer that wasn't taken says so under the answers.
        let listed = self.chosen.is_none();
        let answered = self.answered.as_ref();
        let answered = answered.filter(|note| listed || !note.refused);
        let line = v_flex()
            .flex_none()
            .min_w_0()
            .min_h(rems(LINE / 16.))
            .justify_center();
        if let Some(note) = answered {
            return line.child(self.render_note("command-center-answered", "", note, cx));
        }
        if let Some(note) = &self.sent {
            let open = "command-center-sent-open";
            return line.child(self.render_note("command-center-sent", open, note, cx));
        }
        let (mut says, mut counts) = (String::new(), Vec::new());
        for (state, count) in totals(&self.sessions) {
            if !says.is_empty() {
                says.push_str(" · ");
            }
            let from = says.len();
            says.push_str(&count_words(count, state, cx).0);
            let strong = HighlightStyle {
                color: Some(ui::fg()),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            };
            counts.push((from..from + count.to_string().len(), strong));
        }
        line.child(
            div()
                .id("command-center-totals")
                .role(Role::Paragraph)
                .aria_label(says.clone())
                .min_w_0()
                .truncate()
                .text_sm()
                .text_color(ui::muted())
                .child(StyledText::new(says).with_highlights(counts)),
        )
    }

    /// Who gets the message: a new session, or any of the open ones. What was
    /// written for the ones that are gone is there too.
    fn render_target(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let new = match &self.workspace {
            Some(name) => language::text(cx, "command_center.new_session_in").replace("{}", name),
            None => language::text(cx, "command_center.new_session"),
        };
        let current = self.target();
        let shown = match &self.chosen {
            Some(chosen) => self.title(&chosen.talk),
            None => new.clone(),
        };
        let mut choices = vec![(None, new, "command-center-target-new".to_string())];
        let sessions = self.sessions.iter().enumerate();
        choices.extend(sessions.map(|(ix, entry)| {
            let name = format!("{} · {}", entry.title, place(entry));
            let talk = self.talk(&entry.key, cx);
            (Some(talk), name, format!("command-center-target-{ix}"))
        }));
        let left = self.left(cx).into_iter().enumerate();
        choices.extend(left.map(|(ix, (talk, place))| {
            let place = match place {
                Place::Moved => "command_center.target.moved",
                Place::Away => "command_center.target.away",
                Place::Here | Place::Closed => "command_center.target.closed",
            };
            let name = format!("{} · {}", self.title(&talk), language::text(cx, place));
            (
                Some(talk),
                name,
                format!("command-center-target-draft-{ix}"),
            )
        }));
        let view = cx.entity().downgrade();
        let height = rems(MENU_MAX_HEIGHT / 16.).to_pixels(window.rem_size());
        let who = language::text(cx, "command_center.target");
        ui::tab_stop(ActionButton::new("command-center-target").small())
            .debug_selector(|| "command-center-target".into())
            .aria_description(who)
            .max_w_full()
            .min_w_0()
            .overflow_hidden()
            .dropdown_caret(true)
            .label(shown)
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.scrollable(true).max_h(height);
                choices.iter().fold(menu, |menu, (talk, name, selector)| {
                    let (view, chosen, name) = (view.clone(), talk.clone(), name.clone());
                    let selector = selector.clone();
                    menu.item(
                        PopupMenuItem::element({
                            let name = name.clone();
                            move |_, _| {
                                let selector = selector.clone();
                                div().debug_selector(move || selector).child(name.clone())
                            }
                        })
                        .accessibility_label(name)
                        .checked(*talk == current)
                        .on_click(move |_, window, cx| {
                            let _ = view
                                .update(cx, |this, cx| this.talk_to(chosen.clone(), window, cx));
                        }),
                    )
                })
            })
    }

    fn render_note(
        &self,
        id: &'static str,
        open_id: &'static str,
        note: &Note,
        cx: &mut Context<Self>,
    ) -> Div {
        let color = if note.refused {
            ui::warning()
        } else {
            ui::success()
        };
        // As long as it does: it may be answered while the note is there.
        let to = note.to.as_ref().and_then(|key| self.entry(key));
        let asks = to.is_some_and(|entry| entry.state == SessionState::NeedsYou);
        let said = text(id, Role::Status, note.text.clone()).text_color(color);
        h_flex()
            .min_w_0()
            .gap_2()
            .text_xs()
            // Why it wasn't sent is read whole; that it was moves nothing.
            .map(|row| match note.refused {
                true => row.flex_wrap().child(said),
                false => row.child(said.truncate()),
            })
            .children(
                note.open
                    .clone()
                    .map(|key| self.open_button(open_id, key, cx).xsmall()),
            )
            .when(asks, |row| {
                let waits = language::text(cx, "command_center.still_waits");
                let answer = language::text(cx, "command_center.answer");
                row.child(status("command-center-sent-waits", waits)).child(
                    button("command-center-sent-answer", answer)
                        .xsmall()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.go_to_question(window, cx)),
                        ),
                )
            })
    }

    fn open_button(
        &self,
        id: &'static str,
        key: SessionKey,
        cx: &mut Context<Self>,
    ) -> ActionButton {
        button(id, language::text(cx, "command_center.open"))
            .icon(Icon::new(IconName::ExternalLink))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.pressed() {
                    cx.emit(CommandCenterEvent::Open(key.clone()));
                }
            }))
    }

    /// What needs the user, or what the chosen session is at.
    fn render_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let body = match &self.chosen {
            Some(_) => self.render_context(window, cx),
            None => self.render_list(cx),
        };
        v_flex()
            .id("command-center-panel")
            .debug_selector(|| "command-center-panel".into())
            .role(Role::Group)
            .aria_label(language::text(cx, "command_center.context"))
            .track_focus(&self.panel_focus)
            .w_full()
            .min_w_0()
            .gap_3()
            .child(body)
    }

    /// Why the last answer wasn't taken.
    fn render_refused(&self, cx: &mut Context<Self>) -> Option<Div> {
        let note = self.answered.as_ref().filter(|note| note.refused)?;
        Some(self.render_note("command-center-answered", "", note, cx))
    }

    /// The sessions that need the user, numbered, oldest first.
    fn render_list(&self, cx: &mut Context<Self>) -> Div {
        let waiting: Vec<SessionKey> = self.for_you.keys().cloned().collect();
        let count = waiting.len();
        let rows = waiting.into_iter().enumerate().filter_map(|(ix, key)| {
            let entry = self.entry(&key)?;
            let asks = self.asks(&key, cx);
            let asks = asks.map(|question| one_line(&question.title, LINE_MOST));
            let from = format!("{} · {}", entry.title, place(entry));
            let (first, second) = match asks {
                Some(asks) => (asks, from),
                None => (entry.title.clone(), place(entry)),
            };
            let number = ix + 1;
            let waits = waits(entry, cx);
            let mut label = format!("{number}. {first}, {second}");
            if let Some(waits) = &waits {
                label = format!("{label}, {waits}");
            }
            Some(
                choice(("command-center-row", ix), label)
                    .debug_selector(move || format!("command-center-row-{number}"))
                    .child(ui::kbd(number.to_string()).flex_none())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().line_clamp(2).text_ellipsis().child(first))
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap_2()
                                    .text_xs()
                                    .text_color(ui::muted())
                                    .child(div().flex_1().min_w_0().truncate().child(second))
                                    .children(waits.map(|waits| div().flex_none().child(waits))),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.pressed() {
                            this.choose(Some(key.clone()), window, cx)
                        }
                    }))
                    .test_support(),
            )
        });
        let rows: Vec<_> = rows.collect();
        let hint = if count > 0 {
            "command_center.list.hint"
        } else {
            "command_center.list.hint_none"
        };
        // What those need isn't known: nobody says that they need nothing.
        let states = self.sessions.iter().map(|entry| entry.state);
        let unopened = states.filter(|state| *state == SessionState::Unopened);
        let unopened = unopened.count();
        let title = match (count, unopened) {
            (0, 1..) => language::text(cx, "command_center.needs_you.none_open"),
            _ => needs_you_text(count, cx),
        };
        v_flex()
            .min_w_0()
            .gap_2()
            .child(heading("command-center-needs-you", title))
            .child(v_flex().children(rows))
            .when(unopened > 0, |list| {
                let say = match unopened {
                    1 => language::text(cx, "command_center.unopened.one"),
                    _ => language::text(cx, "command_center.unopened.many")
                        .replace("{}", &unopened.to_string()),
                };
                list.child(quiet("command-center-not-opened", say))
            })
            .children(self.render_news(cx))
            .child(quiet("command-center-hint", language::text(cx, hint)))
    }

    /// The sessions that failed, with why, and the ones that finished and
    /// weren't seen yet: the first ones of each, until the user asks for all.
    fn render_news(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let mut drawn = 0;
        let kinds = [
            (
                SessionState::Failed,
                "command-center-failed",
                "command-center-more-failed",
            ),
            (
                SessionState::DoneUnseen,
                "command-center-finished",
                "command-center-more-finished",
            ),
        ];
        let mut lists = Vec::new();
        for (state, id, more) in kinds {
            let found = self.sessions.iter().filter(|entry| entry.state == state);
            let found: Vec<_> = found.collect();
            if found.is_empty() {
                continue;
            }
            let title = count_words(found.len(), state, cx).0;
            let shown = match self.all_news.contains(&state) {
                true => found.len(),
                false => found.len().min(NEWS_MOST),
            };
            let rows = found[..shown].iter().enumerate().map(|(ix, entry)| {
                let ix = drawn + ix;
                let from = format!("{} · {}", entry.title, place(entry));
                let why = entry.failure.as_ref().map(|why| one_line(why, LINE_MOST));
                let mut label = format!("{from}, {}", state_words(state, 0, cx).0);
                if let Some(why) = &why {
                    label = format!("{label}, {why}");
                }
                let key = entry.key.clone();
                choice(("command-center-news", ix), label)
                    .debug_selector(move || format!("command-center-news-{ix}"))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(from))
                            .children(why.map(|why| {
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(ui::muted())
                                    .child(why)
                            })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.pressed() {
                            this.choose(Some(key.clone()), window, cx)
                        }
                    }))
                    .test_support()
            });
            let rows: Vec<_> = rows.collect();
            let hidden = found.len() - shown;
            drawn += shown;
            let head = div()
                .id(id)
                .role(Role::Heading)
                .aria_label(title.clone())
                .child(ui::section_label(title));
            let list = v_flex().min_w_0().mt_2().child(head).children(rows);
            lists.push(list.when(hidden > 0, |list| {
                let say = language::text(cx, "command_center.news.more");
                let more = button(more, say.replace("{}", &hidden.to_string()));
                list.child(h_flex().child(more.xsmall().ghost().on_click(cx.listener(
                    move |this, _, _, cx| {
                        if this.pressed() {
                            this.all_news.push(state);
                            cx.notify();
                        }
                    },
                ))))
            }));
        }
        lists
    }

    /// What the chosen session is at, and the ways to answer it.
    fn render_context(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let Some(Chosen { talk, reading }) = &self.chosen else {
            return div();
        };
        let (talk, reading) = (talk.clone(), reading.clone());
        let (key, title) = (talk.key.clone(), self.title(&talk));
        let gone = match self.place(&talk, cx) {
            Place::Here => None,
            Place::Moved => Some("command_center.moved"),
            Place::Away => Some("command_center.away"),
            Place::Closed => Some("command_center.closed"),
        };
        let entry = self.entry(&key).cloned();
        let agent = self.agent(&key);
        let count = self.for_you.keys().count();
        let number = self.for_you.number(&key).filter(|_| gone.is_none());
        let place = entry.as_ref().map(place).unwrap_or_default();
        let failure = entry.as_ref().filter(|_| gone.is_none());
        let failure = failure.and_then(|entry| entry.failure.as_deref());
        let failure = failure.map(|why| {
            let why = cut(why.trim());
            text("command-center-failure", Role::Paragraph, why)
                .text_xs()
                .line_clamp(FAILURE_LINES)
                .text_ellipsis()
        });
        // Its question already says that it needs the user.
        let state = entry
            .as_ref()
            .filter(|entry| gone.is_none() && entry.state != SessionState::NeedsYou)
            .map(|entry| state_words(entry.state, entry.running_subagents, cx));
        let mut position = match number {
            Some(number) => language::text(cx, "command_center.position")
                .replacen("{}", &number.to_string(), 1)
                .replacen("{}", &count.to_string(), 1),
            None => language::text(cx, "command_center.context"),
        };
        let waiting = entry.as_ref().filter(|_| number.is_some());
        if let Some(waits) = waiting.and_then(|entry| waits(entry, cx)) {
            position = format!("{position} · {waits}");
        }
        let back = if count > 1 {
            language::text(cx, "command_center.see_all").replace("{}", &count.to_string())
        } else {
            language::text(cx, "command_center.close")
        };
        let (head, sub) = match &reading {
            Some(question) => (question.title.clone(), format!("{title} · {place}")),
            None => (title, place),
        };
        let panel = v_flex()
            .min_w_0()
            .gap_3()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .child(quiet("command-center-position", position).flex_1())
                    .child(
                        ui::header_actions().child(
                            button("command-center-see-all", back)
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.pressed() {
                                        this.choose(None, window, cx)
                                    }
                                })),
                        ),
                    ),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(heading("command-center-title", head))
                    .child(quiet("command-center-where", sub))
                    .children(state.map(|(words, color)| {
                        quiet("command-center-state", words).text_color(color)
                    }))
                    .children(failure),
            );
        if let Some(gone) = gone {
            // What was written for it is still the user's.
            let kept = self
                .wrote_answer(&talk, cx)
                .then(|| self.render_answers(&talk, reading, false, window, cx));
            return panel
                .child(status("command-center-closed", language::text(cx, gone)))
                .children(kept.flatten())
                .children(self.render_refused(cx))
                .when(self.written(&talk, cx), |panel| {
                    let discard = language::text(cx, "command_center.discard");
                    let discard = button("command-center-discard", discard);
                    panel.child(
                        h_flex().child(
                            discard.on_click(
                                cx.listener(|this, _, window, cx| this.discard(window, cx)),
                            ),
                        ),
                    )
                });
        }
        let Some(agent) = agent else {
            let unopened = language::text(cx, "command_center.unopened");
            return panel
                .child(status("command-center-unopened", unopened))
                .child(h_flex().child(self.open_button("command-center-open", key, cx)));
        };
        let answers = self.render_answers(&talk, reading, true, window, cx);
        let said = self.render_said(&talk, &agent, cx);
        let restart = agent.read(cx).restart_label();
        let actions = h_flex()
            .flex_wrap()
            .gap_2()
            .children(restart.map(|label| {
                let agent = agent.clone();
                button("command-center-restart", language::text(cx, label))
                    .icon(Icon::new(IconName::RotateCw))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.pressed() {
                            agent.update(cx, |agent, cx| agent.start_again(window, cx));
                        }
                    }))
            }))
            .child(self.open_button("command-center-open", key, cx))
            .when(number.is_some(), |row| {
                let later = language::text(cx, "command_center.later");
                row.child(
                    button("command-center-later", later)
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.pressed() {
                                this.later(window, cx)
                            }
                        })),
                )
            });
        panel
            .children(answers)
            .children(self.render_refused(cx))
            .child(actions)
            .child(render_state(&agent, said, cx))
    }

    /// What `agent`, of `talk`, last said: its first lines, or all of it.
    fn render_said(
        &mut self,
        talk: &Talk,
        agent: &Entity<SessionView>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let said = agent.read(cx).last_said()?.trim();
        let said = match self.all_said {
            true => said.to_string(),
            false => cut(said),
        };
        let drawn = self.drawn_said(talk, &said, cx);
        let more = self.all_said || drawn.read(cx).is_clamped();
        let markdown = prose(agent.downgrade(), &drawn);
        let markdown = match self.all_said {
            true => markdown,
            false => markdown.max_lines(SAID_LINES),
        };
        Some(
            v_flex()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .id("command-center-said")
                        .debug_selector(|| "command-center-said".into())
                        .role(Role::Paragraph)
                        .aria_label(one_line(&without_marks(&said), SAID_MOST))
                        .min_w_0()
                        .child(markdown),
                )
                .children(agent.read(cx).render_link_menu())
                .when(more, |said| {
                    let label = match self.all_said {
                        true => "command_center.said.less",
                        false => "command_center.said.more",
                    };
                    let more = button("command-center-said-more", language::text(cx, label));
                    said.child(h_flex().child(more.xsmall().ghost().on_click(cx.listener(
                        |this, _, _, cx| {
                            if this.pressed() {
                                this.all_said = !this.all_said;
                                cx.notify();
                            }
                        },
                    ))))
                }),
        )
    }

    /// The question being read: its message, and the options, the buttons or
    /// the field that answer it. When its conversation isn't `here` any more,
    /// only what was written.
    fn render_answers(
        &mut self,
        talk: &Talk,
        reading: Option<SessionQuestion>,
        here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let standing = self.standing(cx);
        let asks = self.asks_in(talk, cx);
        let asks_more = asks.is_some();
        let on = |say: &'static str, go: &'static str, cx: &mut Context<Self>| {
            v_flex()
                .gap_2()
                .child(status("command-center-standing", language::text(cx, say)))
                .child(
                    h_flex().child(
                        button("command-center-see-question", language::text(cx, go))
                            .on_click(cx.listener(|this, _, window, cx| this.read_on(window, cx))),
                    ),
                )
        };
        let Some(question) = reading else {
            return (standing == Standing::New).then(|| {
                on(
                    "command_center.new_question",
                    "command_center.see_question",
                    cx,
                )
            });
        };
        let area = v_flex().min_w_0().gap_1();
        let live = standing == Standing::Current;
        let writes = self.answer_shown(talk, &question, cx);
        let mut area = match &question.kind {
            QuestionKind::Choose(options) if live => {
                let options = options.iter().enumerate();
                area.children(options.filter(|(_, option)| *option != OWN_WORDS).map(
                    |(ix, option)| {
                        let value = option.clone();
                        choice(("command-center-option", ix), option.clone())
                            .debug_selector(move || format!("command-center-option-{ix}"))
                            .bg(ui::raised())
                            .child(div().flex_1().min_w_0().child(option.clone()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let answer = UiAnswer::Value(value.clone());
                                this.answer(answer, &value, window, cx)
                            }))
                            .test_support()
                    },
                ))
            }
            QuestionKind::Confirm { message } => area
                .when(!message.is_empty(), |area| {
                    area.child(text(
                        "command-center-confirm",
                        Role::Paragraph,
                        message.clone(),
                    ))
                })
                .when(live, |area| {
                    let give = |id, key, yes: bool| {
                        let label = language::text(cx, key);
                        let words = label.clone();
                        button(id, label).on_click(cx.listener(move |this, _, window, cx| {
                            this.answer(UiAnswer::Confirmed(yes), &words, window, cx)
                        }))
                    };
                    area.child(
                        h_flex()
                            .gap_2()
                            .child(
                                give("command-center-yes", "session.dialogs.yes", true).primary(),
                            )
                            .child(give("command-center-no", "session.dialogs.no", false)),
                    )
                }),
            QuestionKind::OpenSession if live => {
                let say = language::text(cx, "command_center.needs_tab");
                area.child(status("command-center-needs-tab", say))
            }
            _ => area,
        };
        if writes {
            let input = self.answer_field(talk, &question, window, cx);
            let line = rems(ANSWER_LINE / 16.).to_pixels(window.rem_size());
            let height = line + px(ANSWER_EDGES);
            let label = match &question.kind {
                QuestionKind::Write { .. } => question.title.clone(),
                _ => language::text(cx, "command_center.own_words"),
            };
            area = area.child(
                h_flex()
                    .mt_1()
                    .min_w_0()
                    .items_end()
                    .gap_2()
                    .child(
                        ui::field()
                            .debug_selector(|| "command-center-answer-field".into())
                            .h_auto()
                            .flex_1()
                            .min_w_0()
                            .child(
                                Textarea::new(&input)
                                    .appearance(false)
                                    .readonly(standing == Standing::Passing)
                                    .aria_label(label),
                            ),
                    )
                    .when(live, |row| {
                        let answer = language::text(cx, "command_center.answer");
                        row.child(
                            button("command-center-answer", answer)
                                .flex_none()
                                .h(height)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.answer_written(window, cx)
                                })),
                        )
                    }),
            );
        }
        Some(match standing {
            Standing::Passing => {
                let say = language::text(cx, "command_center.own_words_passing");
                let cancel = language::text(cx, "command_center.own_words_cancel");
                let cancel = button("command-center-cancel-words", cancel)
                    .on_click(cx.listener(|this, _, window, cx| this.keep_own_words(window, cx)));
                area.child(status("command-center-standing", say))
                    .child(h_flex().child(cancel))
            }
            Standing::Gone if here => {
                let say = if asks_more {
                    "command_center.changed"
                } else {
                    "command_center.gone"
                };
                let takes = asks.is_some_and(|asks| asks_for_words(&question, &asks));
                let go = match (writes && !takes, asks_more) {
                    (true, _) => "command_center.discard",
                    (false, true) => "command_center.see_question",
                    (false, false) => "command_center.go_on",
                };
                area.child(on(say, go, cx))
            }
            _ => area,
        })
    }
}

/// `size` in px at 100 %.
fn at_100(size: Size<Pixels>, window: &Window) -> Size<f32> {
    size.map(|side| side.as_f32() * 16. / window.rem_size().as_f32())
}

/// What a row says of a subagent.
pub(super) struct SubagentWords {
    /// What it does: its task, else its step, else the agent it is.
    pub(super) task: String,
    /// The rest of it, the agent it is at the end: what yields first.
    pub(super) more: Option<String>,
    pub(super) state: String,
    pub(super) color: Hsla,
    pub(super) heard: String,
}

pub(super) fn subagent_words(subagent: &SessionSubagent, cx: &App) -> SubagentWords {
    let (key, color) = match subagent.state {
        SubagentState::Running => ("command_center.subagent.running", ui::petal()),
        SubagentState::Waiting => ("command_center.subagent.waiting", ui::info()),
        SubagentState::Finished => ("command_center.subagent.finished", ui::success()),
        SubagentState::Failed => ("command_center.subagent.failed", ui::danger()),
        SubagentState::Stopped => ("command_center.subagent.stopped", ui::muted()),
    };
    let state = language::text(cx, key);
    let says = [&subagent.label, &subagent.doing].into_iter().flatten();
    let says = says.map(|text| one_line(text, LINE_MOST));
    let mut says = says.filter(|text| !text.is_empty()).collect::<Vec<_>>();
    says.push(subagent.agent.clone());
    let task = says.remove(0);
    let more = (!says.is_empty()).then(|| says.join(" · "));
    let heard = match &more {
        Some(more) => format!("{task}, {state}, {more}"),
        None => format!("{task}, {state}"),
    };
    SubagentWords {
        task,
        more,
        state,
        color,
        heard,
    }
}

/// A row to choose or answer with, which Tab reaches.
fn choice(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let row = ui::option_row(id, false)
        .role(Role::Button)
        .aria_label(label)
        .py_1()
        .border_1()
        .border_color(transparent_black());
    ui::tab_stop(row)
}

/// At most [`SAID_MOST`] letters of `text`.
pub(super) fn cut(text: &str) -> String {
    match text.char_indices().nth(SAID_MOST) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

fn status(id: &'static str, words: String) -> Stateful<Div> {
    text(id, Role::Status, words)
        .text_xs()
        .text_color(ui::warning())
}

/// What `agent`'s session is at: what it last `said`, its tasks and its
/// subagents.
fn render_state(agent: &Entity<SessionView>, said: Option<Div>, cx: &App) -> Div {
    let agent = agent.read(cx);
    // Its first line says how many are done, as its tab puts it.
    let tasks = agent.todo_brief(cx).map(|brief| {
        let done = language::text(cx, "command_center.map.tasks");
        let done = done.replace("{}", &brief.progress.label());
        let (_, each) = brief.lines.split_once('\n').unwrap_or_default();
        format!("{done}\n{each}")
    });
    let subagents = agent.subagents();
    let quiet_now = said.is_none() && tasks.is_none() && subagents.is_empty();
    let section = |id: &'static str, title: &'static str| {
        let title = language::text(cx, title);
        let label = ui::section_label(title.clone());
        v_flex().min_w_0().gap_1().child(
            div()
                .id(id)
                .role(Role::Heading)
                .aria_label(title)
                .child(label),
        )
    };
    v_flex()
        .min_w_0()
        .gap_3()
        .text_sm()
        .children(said.map(|said| {
            section("command-center-said-title", "command_center.last_said").child(said)
        }))
        .children(tasks.map(|lines| text("command-center-tasks", Role::Paragraph, lines)))
        .when(!subagents.is_empty(), |state| {
            let rows = subagents.into_iter().enumerate().map(|(ix, subagent)| {
                let words = subagent_words(&subagent, cx);
                h_flex()
                    .id(("command-center-subagent", ix))
                    .role(Role::ListItem)
                    .aria_label(words.heard)
                    .min_w_0()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(words.task))
                            .children(words.more.map(|more| {
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(ui::muted())
                                    .child(more)
                            })),
                    )
                    .child(ui::chip(words.state, words.color).flex_none())
            });
            state.child(
                section("command-center-subagents", "command_center.subagents")
                    .children(rows.collect::<Vec<_>>()),
            )
        })
        .when(quiet_now, |state| {
            let nothing = language::text(cx, "command_center.nothing_yet");
            state.child(quiet("command-center-nothing", nothing))
        })
}
