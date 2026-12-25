//! The map: every session under its workspace and machine, each with its
//! subagents, joined by lines. In a big group the quiet ones, idle or not
//! opened yet, fold in a line per workspace
//! (`gentle_core::command_center::Folds`). Choosing a card is choosing its
//! session ([`CommandCenter::choose`]); the map itself sends nothing.
//!
//! The height of a row is known without drawing it, so only the ones in sight
//! are drawn, and a row that something moves can be kept in its place.

use std::collections::HashSet;

use gentle_core::command_center::{
    CARD_GAP, CARD_HEAD, CARD_TEXT, FOLDED_ROW, Folds, GroupId, Holds, MACHINE_ROW, Row, SUBAGENT,
    SUBAGENTS_BESIDE, SessionEntry, SessionState, Site, Spot, WORKSPACE_ROW, card_height,
    keep_in_place, one_line, rows_in, session_height, subagent_lines, subagents_shown,
    without_marks,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::CommandCenter;
use super::view::{LINE_MOST, button, cut, quiet, subagent_words, text, waits};
use crate::features::session::SessionView;
use crate::features::session::command_center::SubagentState;
use crate::features::workspace::SessionKey;
use crate::shared::{language, ui};

/// Where the lines go down from a machine and from a workspace, and where the
/// workspaces and the cards start, px at 100 %.
const MACHINE_LINE: f32 = 8.;
const WORKSPACE_LEFT: f32 = 22.;
const WORKSPACE_LINE: f32 = 30.;
const CARD_LEFT: f32 = 46.;
/// Between a card and the subagents beside it, with their line halfway.
const BRANCH: f32 = 28.;
/// The room on the right for the scrollbar.
const RIGHT: f32 = 14.;

/// The map's height at most in one column, over the screen's, and at least,
/// px at 100 %.
const COLUMN_HEIGHT: f32 = 0.7;
const COLUMN_MIN_HEIGHT: f32 = 240.;

/// The search and its line over the rows, px at 100 %.
const TOOLS: f32 = 44.;

pub(super) struct Map {
    pub(super) search: Entity<InputState>,
    _searched: Subscription,
    pub(super) focus: FocusHandle,
    folds: Folds<SessionKey>,
    /// The row the arrows are on, and which line of its subagents: they go
    /// through them while the card shows them all.
    cursor: Option<RowLine>,
    /// The subagent on that line when it was last drawn, by its id: none on
    /// the line that folds them.
    on_agent: Option<String>,
    /// Whether it had the keyboard on the last frame.
    pub(super) had_focus: bool,
    /// Where the pointer was when it left the window, which goes on saying it
    /// is there, or when the screen came back.
    left_at: Option<Point<Pixels>>,
    scroll: ScrollHandle,
    /// Blank room over the rows, so the one under the pointer can stay there.
    /// It goes when the pointer does, or the wheel turns.
    lead: f32,
    wheeled: bool,
    /// The height of it all.
    room: f32,
    /// The rows as last drawn.
    drawn: Vec<Drawn>,
    /// The row to scroll to, or that line of its subagents.
    reveal: Option<RowLine>,
}

/// A row, and a line of its subagents when it is that one.
type RowLine = (Spot<SessionKey>, Option<usize>);

struct Drawn {
    spot: Spot<SessionKey>,
    top: f32,
    /// How many lines of subagents the arrows go through in it.
    lines: usize,
}

impl Map {
    pub(super) fn new(window: &mut Window, cx: &mut Context<CommandCenter>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "command_center.find"))
        });
        let searched = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                // Other rows: from the top.
                this.map.drawn.clear();
                this.map.scroll.set_offset(Point::default());
                cx.notify();
            }
        });
        Self {
            search,
            _searched: searched,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            folds: Folds::default(),
            cursor: None,
            on_agent: None,
            had_focus: false,
            left_at: None,
            scroll: ScrollHandle::new(),
            lead: 0.,
            wheeled: false,
            room: 0.,
            drawn: Vec::new(),
            reveal: None,
        }
    }

    /// The screen comes back: from the first row, whatever the pointer rests
    /// on.
    pub(super) fn back_to_top(&mut self, window: &Window) {
        self.had_focus = false;
        self.left_at = Some(window.mouse_position());
        self.scroll.set_offset(Point::default());
        self.lead = 0.;
        self.drawn.clear();
        self.reveal = None;
    }

    /// Whether the pointer hasn't moved since it left, or since the screen
    /// came back under it.
    pub(super) fn pointer_rests(&self, window: &Window) -> bool {
        self.left_at == Some(window.mouse_position())
    }

    /// Scroll to the card of `key` the next time the map is drawn.
    pub(super) fn reveal(&mut self, key: &SessionKey) {
        self.reveal = Some((Spot::Session(key.clone()), None));
    }

    /// The row under the pointer.
    fn pointed(&self, window: &Window) -> Option<&Spot<SessionKey>> {
        let view = self.scroll.bounds();
        let pointer = window.mouse_position();
        if !view.contains(&pointer) || self.pointer_rests(window) {
            return None;
        }
        let height = self.room - view.size.height / unit(window);
        let scrolled = (-self.scroll.offset().y / unit(window)).min(height).max(0.);
        let at = (pointer.y - view.top()) / unit(window) + scrolled - self.lead;
        let next = self.drawn.partition_point(|row| row.top <= at);
        self.drawn.get(next.checked_sub(1)?).map(|row| &row.spot)
    }

    /// The row the arrows start from, and the line in it: where they were,
    /// else the chosen session, else the first one that does something.
    fn at_cursor(&self, chosen: Option<&SessionKey>) -> Option<(usize, Option<usize>)> {
        let at = |spot: &Spot<SessionKey>| self.drawn.iter().position(|row| row.spot == *spot);
        let cursor = self.cursor.as_ref().and_then(|(spot, line)| {
            let ix = at(spot)?;
            let last = self.drawn[ix].lines.checked_sub(1);
            Some((ix, last.and_then(|last| line.map(|line| line.min(last)))))
        });
        let row = || {
            let chosen = chosen.and_then(|key| at(&Spot::Session(key.clone())));
            chosen.or_else(|| self.drawn.iter().position(|row| acts(&row.spot)))
        };
        cursor.or_else(|| Some((row()?, None)))
    }
}

/// Whether the arrows are on a row, and it shows: as any focus does, only
/// while the keyboard is what the user is using.
#[derive(Clone, Copy)]
struct Cursor {
    here: bool,
    /// The line of its subagents it is on, instead of its card.
    line: Option<usize>,
    seen: bool,
}

/// Whether a row does something: the ones the arrows stop at.
fn acts(row: &Spot<SessionKey>) -> bool {
    matches!(row, Spot::Session(_) | Spot::Folded(_))
}

/// A px at 100 % now.
fn unit(window: &Window) -> Pixels {
    window.rem_size() / 16.
}

/// A state in words, of a session with that many subagents `running`, and its
/// color.
pub(super) fn state_words(state: SessionState, running: usize, cx: &App) -> (String, Hsla) {
    let (key, color) = match state {
        SessionState::SubagentsWork if running == 1 => {
            ("command_center.state.subagent", ui::accent())
        }
        SessionState::SubagentsWork => ("command_center.state.subagents", ui::accent()),
        SessionState::Starting => ("bots.state.starting", ui::accent()),
        SessionState::NeedsYou => ("command_center.state.needs_you", ui::warning()),
        SessionState::Failed => ("command_center.state.failed", ui::danger()),
        SessionState::Working => ("command_center.state.working", ui::accent()),
        SessionState::DoneUnseen => ("command_center.state.done", ui::success()),
        SessionState::Idle => ("command_center.state.idle", ui::muted()),
        SessionState::Unopened => ("command_center.state.unopened", ui::faint()),
        SessionState::Asleep => ("command_center.state.asleep", ui::faint()),
    };
    let words = language::text(cx, key).replace("{}", &running.to_string());
    (words, color)
}

/// How many sessions are in a state.
pub(super) fn count_words(count: usize, state: SessionState, cx: &App) -> (String, Hsla) {
    let (words, color) = state_words(state, count, cx);
    let words = match state {
        SessionState::NeedsYou if count > 1 => language::text(cx, "command_center.state.need_you"),
        _ => words,
    };
    (format!("{count} {words}"), color)
}

/// Whether something goes on in a session in this state.
fn works(state: SessionState) -> bool {
    use SessionState::{Starting, SubagentsWork, Working};
    matches!(state, Working | SubagentsWork | Starting)
}

fn sessions_text(count: usize, cx: &App) -> String {
    match count {
        1 => language::text(cx, "command_center.map.session"),
        _ => language::text(cx, "command_center.map.sessions").replace("{}", &count.to_string()),
    }
}

/// A dot before what is in this state; it breathes while it `works`.
fn dot(color: Hsla, works: bool, cx: &App) -> Div {
    let dot = div()
        .flex_none()
        .size(rems(7. / 16.))
        .rounded_full()
        .bg(color);
    if works && !cx.reduce_motion() {
        ui::pulse(dot)
    } else {
        dot
    }
}

/// The lines that say who belongs to whom, from their place in a row, px at
/// 100 %.
fn down(x: f32, from: f32, to: f32) -> Div {
    line()
        .left(rems(x / 16.))
        .top(rems(from / 16.))
        .w(px(1.))
        .h(rems((to - from) / 16.))
}

fn across(from: f32, to: f32, y: f32) -> Div {
    line()
        .left(rems(from / 16.))
        .top(rems(y / 16.))
        .w(rems((to - from) / 16.))
        .h(px(1.))
}

fn line() -> Div {
    div().absolute().bg(ui::border_strong())
}

/// How many lines of text the card of `agent`'s session has. Two, for its
/// question may take one and what it last said fills the other; a question
/// with nothing said before takes one, and neither changes with the text.
fn card_lines(agent: &SessionView) -> usize {
    match (agent.question().is_some(), agent.last_said().is_some()) {
        (_, true) => 2,
        (true, false) => 1,
        (false, false) => 0,
    }
}

impl CommandCenter {
    /// The map, `width` wide; in one column with the rest when `column` gives
    /// the screen's height. Px at 100 %.
    pub(super) fn render_map(
        &mut self,
        width: f32,
        column: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let unit = unit(window);
        let beside = width >= SUBAGENTS_BESIDE;
        let query = self.map.search.read(cx).value().to_string();
        let chosen = self.target().map(|talk| talk.key);
        let focused = self.map.focus.is_focused(window);
        let keys = focused && window.last_input_was_keyboard();
        let came = keys && !self.map.had_focus;
        self.map.had_focus = focused;

        // What stays where it is, whatever changed: the row under the pointer,
        // the one the keyboard is on, the chosen one, or the first in sight.
        // Only the first may leave blank room over the map for it.
        let view = self.map.scroll.bounds().size.height / unit;
        let offset = -self.map.scroll.offset().y / unit;
        // Not yet held to what there is to scroll.
        let scrolled = offset.min(self.map.room - view).max(0.);
        let on_screen = |top: f32| top + self.map.lead - scrolled;
        let pointed = self.map.pointed(window).cloned();
        let mut held: Vec<SessionKey> = chosen.iter().cloned().collect();
        if let Some(Spot::Session(key)) = &pointed {
            held.push(key.clone());
        }
        let drawn = &self.map.drawn;
        let cursor = self.map.at_cursor(chosen.as_ref()).filter(|_| focused);
        if let Some((ix, line)) = cursor {
            let spot = &drawn[ix].spot;
            if let Spot::Session(key) = spot {
                held.push(key.clone());
            }
            if came && self.map.reveal.is_none() {
                self.map.reveal = Some((spot.clone(), line));
            }
        }
        let was = self.map.at_cursor(chosen.as_ref()).filter(|(ix, _)| {
            let remembered = self.map.cursor.as_ref();
            focused || remembered.is_some_and(|(spot, _)| *spot == drawn[*ix].spot)
        });
        let at = |spot: &Spot<SessionKey>| drawn.iter().position(|row| row.spot == *spot);
        let first = drawn.partition_point(|row| on_screen(row.top) < 0.);
        let in_sight = |ix: &usize| (0. ..view).contains(&on_screen(drawn[*ix].top));
        let chosen_at = chosen.clone().and_then(|key| at(&Spot::Session(key)));
        let cursor = cursor.map(|(ix, _)| ix);
        let mut stay: Vec<usize> = cursor.into_iter().chain(chosen_at).collect();
        stay.retain(in_sight);
        stay.splice(0..0, pointed.as_ref().and_then(at));
        let stay_of = |rows: &[usize]| -> Vec<(Spot<SessionKey>, f32)> {
            let rows = rows.iter().map(|ix| &drawn[*ix]);
            rows.map(|row| (row.spot.clone(), on_screen(row.top)))
                .collect()
        };
        let stay = stay_of(&stay);
        // The one cut at the top when it takes all there is to see.
        let next = (first..drawn.len()).take(8).chain(first.checked_sub(1));
        let others = stay_of(&next.collect::<Vec<_>>());

        let mut folds = std::mem::take(&mut self.map.folds);
        let rows = folds.rows(&self.sessions, &query, &held);
        let (mut tops, mut heights, mut total) = (Vec::new(), Vec::new(), 0.);
        // Where the first of its subagents is, from its own top.
        let mut first_lines = Vec::new();
        let mut drawn = Vec::new();
        for row in &rows {
            let (mut first_line, mut stops) = (0., 0);
            let height = match (&row.holds, &row.spot) {
                (Holds::Session(entry), _) => {
                    let every = folds.every_subagent(&entry.key);
                    let lines = subagent_lines(entry.subagents, every);
                    if lines > entry.subagents {
                        stops = lines;
                    }
                    let agent = self.agent(&entry.key);
                    let text = agent.map_or(0, |agent| card_lines(agent.read(cx)));
                    if !beside {
                        first_line = card_height(text);
                    }
                    session_height(text, lines, beside)
                }
                (Holds::Folded { .. }, _) => FOLDED_ROW,
                (Holds::Parent { .. }, Spot::Machine(_)) => MACHINE_ROW,
                (Holds::Parent { .. }, _) => WORKSPACE_ROW,
            };
            drawn.push(Drawn {
                spot: row.spot.clone(),
                top: total,
                lines: stops,
            });
            tops.push(total);
            heights.push(height);
            first_lines.push(first_line);
            total += height;
        }
        if let Some((ix, line)) = was {
            let was = (self.map.drawn[ix].spot.clone(), line);
            if let Some((to, on_agent)) = self.follow_cursor(ix, line, &drawn, cx) {
                if keys && to != was {
                    self.map.reveal = Some(to.clone());
                }
                self.map.cursor = Some(to);
                self.map.on_agent = on_agent;
            }
        }
        // In a column the rows get the room they take, up to a part of the
        // screen.
        let least = if rows.is_empty() { TOOLS } else { total };
        let most = |height: f32| (height * COLUMN_HEIGHT).max(COLUMN_MIN_HEIGHT) - TOOLS;
        let column = column.map(|height| least.min(most(height)));
        let map = &mut self.map;
        let place = |spot: &Spot<SessionKey>| rows.iter().position(|row| row.spot == *spot);
        let mut top = scrolled;
        if view > 0. {
            let find = |rows: &[(Spot<SessionKey>, f32)]| {
                let mut rows = rows.iter();
                rows.find_map(|(spot, at)| Some(keep_in_place(*at, tops[place(spot)?])))
            };
            let wheeled = std::mem::take(&mut map.wheeled);
            let under = pointed.as_ref().and_then(place).filter(|_| !wheeled);
            let most = (total - column.unwrap_or(view)).max(0.);
            (map.lead, top) = match find(&stay).or_else(|| find(&others)) {
                Some(stays) if under.is_some() => stays,
                Some((_, top)) => (0., top.min(most)),
                None => (0., 0.),
            };
            let reveal = map.reveal.take();
            let reveal = reveal.and_then(|(spot, line)| Some((place(&spot)?, line)));
            if let Some((ix, line)) = reveal {
                let from = map.lead + tops[ix];
                let (from, to) = match line {
                    Some(line) => {
                        let from = from + first_lines[ix] + line as f32 * SUBAGENT;
                        (from, from + SUBAGENT)
                    }
                    None => (from, from + heights[ix]),
                };
                top = top.max(to - view).min(from);
                // The only column has to show that part of the map too.
                if let Some(map_at) = self.map_at.get().filter(|_| column.is_some() && keys) {
                    let place = |y: f32| map_at.top() + (TOOLS + y - top) * unit;
                    let (page, at) = (self.page.bounds(), self.page.offset());
                    let y =
                        at.y.min(page.bottom() - place(to))
                            .max(page.top() - place(from));
                    self.page.set_offset(point(at.x, y.min(px(0.))));
                }
            }
            if (top - offset).abs() > 0.01 {
                map.scroll.set_offset(point(px(0.), -top * unit));
            }
        }
        // Room under the rows too, for the one that stays.
        let room = (map.lead + total).max(top + column.unwrap_or(view));
        map.room = room;
        map.drawn = drawn;
        let cursor = map.at_cursor(chosen.as_ref()).filter(|_| focused);
        // The height it had on the last frame isn't this one's yet.
        let tall = self.size.get().height.max(view);
        let from = top - self.map.lead;
        let sight = rows_in(&tops, from - CARD_TEXT, from + tall);
        let drawn: Vec<_> = sight
            .map(|ix| {
                let row = &rows[ix];
                let here = cursor.filter(|(row, _)| *row == ix);
                let on = Cursor {
                    here: here.is_some(),
                    line: here.and_then(|(_, line)| line),
                    seen: keys && here.is_some(),
                };
                let body = match (&row.holds, &row.spot) {
                    (Holds::Session(entry), _) => {
                        let every = folds.every_subagent(&entry.key);
                        self.render_session(entry, every, on, beside, cx)
                    }
                    (Holds::Folded { counts, expanded }, Spot::Folded(group)) => {
                        let counts = counts.iter();
                        let counts = counts.map(|(state, count)| count_words(*count, *state, cx));
                        let name = self.group_name(group);
                        render_fold(group, name, counts.collect(), *expanded, on, cx)
                    }
                    (Holds::Parent { site, sessions }, spot) => {
                        let machine = matches!(spot, Spot::Machine(_));
                        render_parent(ix, *site, machine, *sessions, cx)
                    }
                    _ => div(),
                };
                body.absolute()
                    .left_0()
                    .right_0()
                    .top(rems((self.map.lead + tops[ix]) / 16.))
                    .h(rems(heights[ix] / 16.))
                    .children(lines(row, heights[ix]))
            })
            .collect();
        let none = rows.is_empty();
        // Both of all the sessions, whatever the search finds.
        let mut summary = sessions_text(self.sessions.len(), cx);
        let machines = self.sessions.iter().map(|session| &session.machine);
        let machines: HashSet<_> = machines.map(|m| m.as_ref().map(|m| &m.id)).collect();
        let machines = machines.len();
        if machines > 1 {
            let on = language::text(cx, "command_center.map.machines");
            summary = format!("{summary} · {}", on.replace("{}", &machines.to_string()));
        }
        drop(rows);
        self.map.folds = folds;

        let area = div()
            .id("command-center-map-rows")
            .debug_selector(|| "command-center-map-rows".into())
            .role(Role::Tree)
            .aria_label(language::text(cx, "command_center.map"))
            .track_focus(&self.map.focus)
            .on_key_down(cx.listener(Self::on_map_key))
            // What the pointer held in its place is free once it leaves.
            .on_hover(cx.listener(|_, over: &bool, _, cx| {
                if !over {
                    cx.notify();
                }
            }))
            .on_mouse_exit(cx.listener(|this, _, window, cx| {
                this.map.left_at = Some(window.mouse_position());
                cx.notify();
            }))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.map.scroll)
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                if this.map.lead > 0. {
                    this.map.wheeled = true;
                    cx.notify();
                }
                // At its end the wheel is the column's.
                let up = event.delta.pixel_delta(unit * 20.).y > px(0.);
                let more = if up {
                    scrolled > 0.5
                } else {
                    scrolled + view + 0.5 < room
                };
                if more {
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(rems(room / 16.))
                    .children(drawn),
            );
        v_flex()
            .debug_selector(|| "command-center-map".into())
            .min_w_0()
            .min_h_0()
            .gap_2()
            .map(|map| match column {
                Some(rows) => map.flex_none().w_full().h(rems((TOOLS + rows) / 16.)),
                None => map.flex_1(),
            })
            .child(self.render_find(summary, cx))
            .child(if none {
                self.render_nothing_found(&query, cx).into_any_element()
            } else {
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(area)
                    .vertical_scrollbar(&self.map.scroll)
                    .into_any_element()
            })
    }

    /// The arrows were on the row `ix` of the last frame, and on that `line`
    /// of it: they stay on it, or go to what takes its place in `rows`. Where
    /// that is, and the subagent there; none when nothing changes.
    fn follow_cursor(
        &self,
        ix: usize,
        line: Option<usize>,
        rows: &[Drawn],
        cx: &App,
    ) -> Option<(RowLine, Option<String>)> {
        let place = |spot: &Spot<SessionKey>| rows.iter().position(|row| row.spot == *spot);
        let old = &self.map.drawn[ix];
        match (place(&old.spot), line) {
            (Some(at), Some(line)) => {
                let Spot::Session(key) = &old.spot else {
                    return None;
                };
                let agents = self.agent(key).map(|agent| agent.read(cx).subagents());
                let agents = agents.unwrap_or_default();
                let folds = line + 1 == old.lines;
                let line = rows[at].lines.checked_sub(1).map(|last| {
                    let on = self.map.on_agent.as_ref().filter(|_| !folds);
                    let now = on.and_then(|on| agents.iter().position(|agent| agent.id == *on));
                    match folds {
                        true => last,
                        false => now.unwrap_or(line.min(last.saturating_sub(1))),
                    }
                });
                let on = line.and_then(|line| agents.into_iter().nth(line));
                Some(((old.spot.clone(), line), on.map(|agent| agent.id)))
            }
            (Some(_), None) => None,
            (None, _) => {
                // After what is still there of the ones over it.
                let mut over = self.map.drawn[..ix].iter().rev();
                let from = over.find_map(|row| place(&row.spot));
                let (over, under) = rows.split_at(from.map_or(0, |at| at + 1));
                let mut next = under.iter().chain(over.iter().rev());
                let row = next.find(|row| acts(&row.spot))?;
                Some(((row.spot.clone(), None), None))
            }
        }
    }

    /// What the machine and the workspace of `group` are called.
    fn group_name(&self, group: &GroupId) -> String {
        let of = |site: &Option<Site>| site.as_ref().map(|site| site.id.clone());
        let mut entries = self.sessions.iter();
        let entry =
            entries.find(|entry| entry.workspace.id == group.1 && of(&entry.machine) == group.0);
        entry.map_or_else(String::new, |entry| match &entry.machine {
            Some(machine) => format!("{}-{}", machine.name, entry.workspace.name),
            None => entry.workspace.name.clone(),
        })
    }

    /// The search over the rows, with how many sessions there are.
    fn render_find(&self, summary: String, cx: &App) -> Div {
        h_flex()
            .flex_none()
            .h(rems(36. / 16.))
            .min_w_0()
            .gap_3()
            .child(
                quiet("command-center-map-count", summary)
                    .flex_1()
                    .truncate(),
            )
            .child(
                ui::field()
                    .debug_selector(|| "command-center-find".into())
                    .flex_1()
                    .max_w(rems(240. / 16.))
                    .min_w(rems(120. / 16.))
                    .child(
                        Input::new(&self.map.search)
                            .appearance(false)
                            .small()
                            .cleanable(true)
                            .prefix(Icon::new(IconName::Search).xsmall().text_color(ui::faint()))
                            .aria_label(language::text(cx, "command_center.find")),
                    ),
            )
    }

    fn render_nothing_found(&self, query: &str, cx: &mut Context<Self>) -> Div {
        let none = language::text(cx, "command_center.find.none").replace("{}", query.trim());
        h_flex()
            .flex_wrap()
            .min_w_0()
            .gap_2()
            .child(
                text("command-center-find-none", Role::Status, none)
                    .text_sm()
                    .text_color(ui::muted()),
            )
            .child(
                button(
                    "command-center-find-clear",
                    language::text(cx, "command_center.find.clear"),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.map.search.update(cx, |search, cx| {
                        search.set_value("", window, cx);
                        search.focus(window, cx);
                    });
                    this.map.drawn.clear();
                    cx.notify();
                })),
            )
    }

    /// A session's card with its subagents.
    fn render_session(
        &self,
        entry: &SessionEntry<SessionKey>,
        every: bool,
        on: Cursor,
        beside: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = entry.key.clone();
        let ix = self.sessions.iter().position(|other| other.key == key);
        let ix = ix.unwrap_or_default();
        let selected = self.chosen.as_ref().is_some_and(|c| c.talk.key == key);
        let number = self.for_you.number(&key).map(|number| number.to_string());
        let (mut state, color) = state_words(entry.state, entry.running_subagents, cx);
        if let Some(waits) = waits(entry, cx) {
            state = format!("{state} · {waits}");
        }
        let agent = self.agent(&key);
        let (mut asks, mut said, mut text_lines) = (None, None, 0);
        if let Some(agent) = &agent {
            let agent = agent.read(cx);
            text_lines = card_lines(agent);
            asks = agent
                .question()
                .map(|asks| one_line(&asks.title, LINE_MOST));
            said = agent
                .last_said()
                .map(|said| one_line(&without_marks(&cut(said)), LINE_MOST));
        }
        // What it said only fills the line its question leaves.
        let asks_lines = if said.is_some() { 2 } else { 1 };
        let said_lines = if asks.is_some() { 1 } else { 2 };
        let tasks = agent.as_ref().and_then(|agent| {
            let brief = agent.read(cx).todo_brief(cx)?;
            let tasks = language::text(cx, "command_center.map.tasks");
            Some(tasks.replace("{}", &brief.progress.label()))
        });
        let mut heard = match &number {
            Some(number) => format!("{number}. {}, {state}", entry.title),
            None => format!("{}, {state}", entry.title),
        };
        for more in tasks.iter().chain(&asks).chain(&said) {
            heard = format!("{heard}, {more}");
        }
        let on_card = on.here && on.line.is_none();
        let words = |text: String, lines: usize| {
            div()
                .flex_none()
                .text_xs()
                .line_height(rems(1.))
                .text_color(ui::muted())
                // A clamp to one line cuts with no "…".
                .map(|words| match lines {
                    1 => words.truncate(),
                    _ => words.line_clamp(lines).text_ellipsis(),
                })
                .child(text)
        };
        let card = v_flex()
            .id(SharedString::from(format!("command-center-card-{key:?}")))
            .debug_selector(move || format!("command-center-card-{ix}"))
            .role(Role::TreeItem)
            .aria_level(3)
            .aria_label(heard)
            .aria_selected(selected)
            .when(on_card, |card| card.aria_active_descendant())
            .relative()
            .flex_none()
            .h(rems(card_height(text_lines) / 16.))
            .min_w_0()
            .overflow_hidden()
            .px_3()
            .pt(rems(8. / 16.))
            .rounded_lg()
            .border_1()
            .border_color(if on.seen && on_card {
                ui::petal()
            } else {
                ui::border()
            })
            .bg(if selected {
                ui::raised()
            } else {
                ui::surface()
            })
            .cursor_pointer()
            .hover(|card| card.bg(ui::surface_hover()))
            .when(selected, |card| card.child(ui::accent_bar()))
            .child(
                h_flex()
                    .flex_none()
                    .h(rems(20. / 16.))
                    .min_w_0()
                    .gap_2()
                    .children(number.map(|number| ui::kbd(number).flex_none()))
                    .child(dot(color, works(entry.state), cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui::fg())
                            .child(entry.title.clone()),
                    )
                    .children(tasks.map(|tasks| {
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(tasks)
                    }))
                    .child(div().flex_none().text_xs().text_color(color).child(state)),
            )
            .when(text_lines > 0, |card| {
                card.child(
                    v_flex()
                        .flex_none()
                        .mt(rems(2. / 16.))
                        .h(rems(text_lines as f32))
                        .overflow_hidden()
                        .children(asks.map(|asks| words(asks, asks_lines)))
                        .children(said.map(|said| words(said, said_lines))),
                )
            })
            .on_click(cx.listener({
                let key = key.clone();
                move |this, _, window, cx| this.choose_card(&key, window, cx)
            }))
            .test_support();

        let subagents = agent.map(|agent| agent.read(cx).subagents());
        let subagents = subagents.unwrap_or_default();
        // As many as the row has room for.
        let running: Vec<bool> = subagents
            .iter()
            .map(|subagent| subagent.state == SubagentState::Running)
            .collect();
        let shown = subagents_shown(&running, every);
        let lines = subagent_lines(subagents.len(), every);
        let more = lines > shown.len() || subagents.len() > shown.len();
        let hidden = subagents.len() - shown.len();
        let mut rows: Vec<AnyElement> = Vec::new();
        let on_line = |line: usize, row: Stateful<Div>| {
            let here = on.line == Some(line);
            let seen = here && on.seen;
            row.when(here, |row| row.aria_active_descendant())
                .h(rems(SUBAGENT / 16.))
                .rounded_md()
                .when(seen, |row| row.border_1().border_color(ui::petal()))
        };
        for (line, at) in shown.into_iter().enumerate() {
            let subagent = &subagents[at];
            let words = subagent_words(subagent, cx);
            // One text: what doesn't fit goes from its end, the agent first.
            let mut says = words.task;
            let task = says.len();
            if let Some(more) = &words.more {
                says = format!("{says} · {more}");
            }
            let muted = HighlightStyle {
                color: Some(ui::muted()),
                ..Default::default()
            };
            let more = (task < says.len()).then_some((task..says.len(), muted));
            let id = format!("command-center-map-agent-{key:?}-{}", subagent.id);
            rows.push(
                on_line(line, h_flex().id(SharedString::from(id)))
                    .debug_selector(move || format!("command-center-agent-{ix}-{line}"))
                    .role(Role::TreeItem)
                    .aria_level(4)
                    .aria_label(words.heard)
                    .min_w_0()
                    .gap_2()
                    .text_xs()
                    .child(dot(words.color, running[at], cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(ui::fg())
                            .child(StyledText::new(says).with_highlights(more)),
                    )
                    .child(div().flex_none().text_color(words.color).child(words.state))
                    .into_any_element(),
            );
        }
        if more {
            let label = match hidden {
                0 => language::text(cx, "command_center.map.fewer"),
                _ => {
                    language::text(cx, "command_center.map.more").replace("{}", &hidden.to_string())
                }
            };
            let key = key.clone();
            let id = format!("command-center-agents-more-{key:?}");
            rows.push(
                on_line(rows.len(), h_flex().id(SharedString::from(id)))
                    .debug_selector(move || format!("command-center-agents-more-{ix}"))
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .aria_expanded(every)
                    .text_xs()
                    .text_color(ui::muted())
                    .cursor_pointer()
                    .hover(|more| more.text_color(ui::fg()))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.pressed() {
                            this.map.folds.toggle_subagents(&key);
                            cx.notify();
                        }
                    }))
                    .test_support()
                    .into_any_element(),
            );
        }
        let count = rows.len();
        let center = |line: usize| (line as f32 + 0.5) * SUBAGENT;
        // Their line, from the card to each one.
        let trunk = match beside {
            true => BRANCH / 2.,
            false => BRANCH / 2. - 2.,
        };
        let joins = (0..count).map(move |line| {
            across(trunk, BRANCH, center(line))
                .debug_selector(move || format!("command-center-line-agent-{ix}-{line}"))
        });
        let (from, to) = match beside {
            true => {
                let out = CARD_HEAD / 2.;
                (center(0).min(out), center(count.max(1) - 1).max(out))
            }
            false => (0., center(count.max(1) - 1)),
        };
        let branch = (count > 0).then(|| {
            div()
                .relative()
                .min_w_0()
                .when(beside, |branch| {
                    branch.flex_1().child(
                        across(0., trunk, CARD_HEAD / 2.)
                            .debug_selector(move || format!("command-center-line-stub-{ix}")),
                    )
                })
                .pl(rems(BRANCH / 16.))
                .child(
                    down(trunk, from, to)
                        .debug_selector(move || format!("command-center-line-agents-{ix}")),
                )
                .children(joins)
                .children(rows)
        });
        div()
            .child(
                across(WORKSPACE_LINE, CARD_LEFT, CARD_HEAD / 2.)
                    .debug_selector(move || format!("command-center-line-card-{ix}")),
            )
            .child(
                div()
                    .absolute()
                    .left(rems(CARD_LEFT / 16.))
                    .right(rems(RIGHT / 16.))
                    .top_0()
                    .flex()
                    .map(|row| match beside {
                        // The same share for every card, so they line up.
                        true => row.items_start().child(card.w(relative(0.56))),
                        false => row.flex_col().child(card.w_full()),
                    })
                    .children(branch),
            )
    }

    /// Choose the session of a card, by a click or a key: once for each.
    fn choose_card(&mut self, key: &SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.pressed() {
            self.map.cursor = Some((Spot::Session(key.clone()), None));
            self.choose(Some(key.clone()), window, cx);
            // It is where the user pressed.
            self.map.reveal = None;
        }
    }

    fn toggle_fold(&mut self, group: &GroupId, cx: &mut Context<Self>) {
        if self.pressed() {
            self.map.folds.toggle(group);
            self.map.cursor = Some((Spot::Folded(group.clone()), None));
            cx.notify();
        }
    }

    /// The arrows go through the rows, and through the subagents of a card
    /// that shows them all. Enter and Space choose a session or unfold a line;
    /// right and left show and hide what is under them.
    fn on_map_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let chosen = self.target().map(|talk| talk.key);
        let Some((at, line)) = self.map.at_cursor(chosen.as_ref()) else {
            return;
        };
        let Drawn { spot, lines, .. } = &self.map.drawn[at];
        let (spot, lines) = (spot.clone(), *lines);
        // The first card or folded line from there on; or the last one up to
        // there, with the last of its lines.
        let rows = || self.map.drawn.iter().enumerate();
        let on = |from: usize| {
            let mut found = rows().filter(|(ix, row)| *ix >= from && acts(&row.spot));
            found.next().map(|(_, row)| (row.spot.clone(), None))
        };
        let back = |to: usize| {
            let mut found = rows().filter(|(ix, row)| *ix < to && acts(&row.spot));
            let (_, row) = found.next_back()?;
            Some((row.spot.clone(), row.lines.checked_sub(1)))
        };
        let inside = |line: usize| Some((spot.clone(), Some(line)));
        let to = match event.keystroke.key.as_str() {
            "down" => match line.map_or(0, |line| line + 1) {
                next if next < lines => inside(next),
                _ => on(at + 1),
            },
            "up" => match line {
                Some(0) => Some((spot.clone(), None)),
                Some(line) => inside(line - 1),
                None => back(at),
            },
            "home" => on(0),
            "end" => back(self.map.drawn.len()),
            key @ ("enter" | "space" | "right" | "left") => {
                // The last line folds them again.
                let goes = matches!(key, "enter" | "space");
                let last = line.is_some_and(|line| line + 1 == lines);
                let folds = key == "left" || (goes && last);
                match &spot {
                    Spot::Session(session) if goes && !folds => {
                        self.choose_card(session, window, cx)
                    }
                    Spot::Session(session) => {
                        // Held, the key does nothing to what comes next.
                        let acts = !goes || self.pressed();
                        let mut entries = self.sessions.iter();
                        let entry = entries.find(|entry| entry.key == *session);
                        let more = entry.is_some_and(|entry| {
                            subagent_lines(entry.subagents, false) < entry.subagents
                        });
                        if acts
                            && (folds || more)
                            && self.map.folds.every_subagent(session) == folds
                        {
                            self.map.folds.toggle_subagents(session);
                            self.map.cursor = Some((spot.clone(), None));
                            self.map.reveal = self.map.cursor.clone();
                        }
                    }
                    Spot::Folded(group) => {
                        let shows = self.map.folds.expanded(group);
                        if goes || shows != (key == "right") {
                            self.toggle_fold(group, cx);
                        }
                    }
                    Spot::Machine(_) | Spot::Workspace(_) => {}
                }
                None
            }
            _ => return,
        };
        if to.is_some() {
            self.map.cursor = to.clone();
            self.map.on_agent = None;
            self.map.reveal = to;
        }
        cx.stop_propagation();
        cx.notify();
    }
}

/// The lines of a `row` that go on to the ones under it, and to it from the
/// one it belongs to.
fn lines(row: &Row<SessionKey>, height: f32) -> Vec<Div> {
    let mut lines = Vec::new();
    let mut ends = |x: f32, goes_on: bool, at: f32| {
        lines.push(down(x, 0., if goes_on { height } else { at }));
    };
    match (&row.spot, &row.holds) {
        (Spot::Machine(_), _) => lines.push(down(MACHINE_LINE, 24., height)),
        (Spot::Workspace(_), _) => {
            let middle = WORKSPACE_ROW / 2.;
            ends(MACHINE_LINE, row.machine_goes_on, middle);
            lines.push(across(MACHINE_LINE, WORKSPACE_LEFT, middle));
            lines.push(down(WORKSPACE_LINE, middle + 8., height));
        }
        (_, holds) => {
            let middle = match holds {
                Holds::Folded { .. } => (FOLDED_ROW - CARD_GAP) / 2.,
                _ => CARD_HEAD / 2.,
            };
            if row.machine_goes_on {
                ends(MACHINE_LINE, true, 0.);
            }
            ends(WORKSPACE_LINE, row.group_goes_on, middle);
        }
    }
    lines
}

/// A `machine` (none is this computer) or a workspace, with how many sessions
/// it has.
fn render_parent(ix: usize, site: Option<&Site>, machine: bool, sessions: usize, cx: &App) -> Div {
    let (name, icon, left, level) = match site {
        Some(site) if machine => (site.name.clone(), IconName::Server, 0., 1),
        Some(site) => (site.name.clone(), IconName::Folder, WORKSPACE_LEFT, 2),
        None => {
            let here = language::text(cx, "command_center.map.this_computer");
            (here, IconName::Monitor, 0., 1)
        }
    };
    let count = sessions_text(sessions, cx);
    let height = if level == 1 { 24. } else { WORKSPACE_ROW };
    div().child(
        h_flex()
            .id(("command-center-map-parent", ix))
            .role(Role::TreeItem)
            .aria_level(level)
            .aria_label(format!("{name}, {count}"))
            .absolute()
            .left(rems(left / 16.))
            .right(rems(RIGHT / 16.))
            .top_0()
            .h(rems(height / 16.))
            .gap_2()
            .child(
                h_flex()
                    .flex_none()
                    .size(rems(1.))
                    .justify_center()
                    .child(Icon::new(icon).xsmall().text_color(ui::muted())),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .when(level == 1, |name| name.font_weight(FontWeight::SEMIBOLD))
                    .text_color(ui::fg())
                    .child(name),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(count),
            ),
    )
}

/// The line of what a group, called `name`, folds: how many are in each state.
fn render_fold(
    group: &GroupId,
    name: String,
    counts: Vec<(String, Hsla)>,
    expanded: bool,
    on: Cursor,
    cx: &mut Context<CommandCenter>,
) -> Div {
    let (icon, go) = match expanded {
        true => (IconName::ChevronDown, "command_center.map.fold"),
        false => (IconName::ChevronRight, "command_center.map.show"),
    };
    let go = language::text(cx, go);
    let words: Vec<_> = counts.iter().map(|(words, _)| words.as_str()).collect();
    let heard = format!("{go} {}", words.join(" · "));
    let id = SharedString::from(format!("command-center-fold-{group:?}"));
    let group = group.clone();
    div()
        .child(across(
            WORKSPACE_LINE,
            CARD_LEFT,
            (FOLDED_ROW - CARD_GAP) / 2.,
        ))
        .child(
            h_flex()
                .id(id)
                .debug_selector(move || format!("command-center-fold-{name}"))
                .role(Role::TreeItem)
                .aria_level(3)
                .aria_label(heard)
                .aria_expanded(expanded)
                .when(on.here, |fold| fold.aria_active_descendant())
                .absolute()
                .left(rems(CARD_LEFT / 16.))
                .top_0()
                .max_w(relative(0.8))
                .h(rems((FOLDED_ROW - CARD_GAP) / 16.))
                .px_2()
                .gap_2()
                .overflow_hidden()
                .rounded_md()
                .border_1()
                .border_color(if on.seen {
                    ui::petal()
                } else {
                    transparent_black()
                })
                .text_xs()
                .text_color(ui::muted())
                .cursor_pointer()
                .hover(|fold| fold.bg(ui::surface_hover()))
                .child(Icon::new(icon).xsmall().text_color(ui::muted()))
                .children(counts.into_iter().map(|(words, color)| {
                    h_flex()
                        .flex_none()
                        .gap_1()
                        .child(dot(color, false, cx))
                        .child(words)
                }))
                .child(div().flex_none().text_color(ui::fg()).child(go))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_fold(&group, cx)))
                .test_support(),
        )
}
