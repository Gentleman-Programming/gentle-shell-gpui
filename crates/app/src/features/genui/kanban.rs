//! The kanban panel: columns of cards laid out here (not by flex), so a
//! card moved between columns and the drop of a dragged one glide. The
//! columns share the board's width; where they would get too narrow they
//! stack, so none is ever out of view at a side. Click a card for its
//! details (edit, ask, delete); double-click to edit; Alt-arrows move the
//! selected card. A
//! card moved into a `starts` column goes to the agent at once, which
//! dispatches a subagent for it; a card with an `agentId` shows that
//! subagent's live status, and its details can stop it.

use crate::shared::button::ActionButton;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gentle_core::genui::edits::{Editable as _, Edits};
use gentle_core::genui::kanban::{Board, Card, CardPatch, Change, drop_index};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::diagram::DiagramEvent;
use super::live::AgentStatus;
use super::panel::{Body, CHROME, MAX_HEIGHT, PanelView};
use crate::shared::ui::ScrollArea as _;
use crate::shared::{language, ui};

/// Board geometry, px at 100 %.
const PAD: f32 = 12.;
/// A column's width until the board is measured.
const COL_W: f32 = 236.;
/// Columns that would be narrower than this are stacked.
const COL_MIN: f32 = 200.;
/// Side by side, a column fits about 50 characters of a title: wider ones
/// only take a card's assignee away from its title.
const COL_MAX: f32 = 360.;
/// From a column's edge to its cards.
const CARD_INSET: f32 = 8.;
const COL_GAP: f32 = 12.;
const HEAD_H: f32 = 34.;
const CARD_GAP: f32 = 8.;
const ADD_H: f32 = 30.;
const CARD_PAD: f32 = 10.;
/// A press that moves less than this (px) is a click, not a drag.
const DRAG_SLOP: f32 = 4.;

fn card_height(card: &Card) -> f32 {
    let mut h = CARD_PAD * 2. + 18.;
    if card.description.is_some() {
        h += 20.;
    }
    if !card.tags.is_empty() || card.assignee.is_some() || card.code_ref.is_some() {
        h += 26.;
    }
    if card.agent.is_some() || card.agent_id.is_some() {
        h += 20.;
    }
    h
}

/// A subagent's status color: working, finished, or stopped short.
fn agent_color(status: &AgentStatus) -> Hsla {
    match status.status.as_str() {
        _ if status.active => ui::accent(),
        "completed" | "done" | "succeeded" => ui::success(),
        "failed" | "error" | "cancelled" | "canceled" | "timed_out" | "interrupted" => ui::danger(),
        _ => ui::muted(),
    }
}

/// A column's box, and the bottom of its cards.
struct ColumnBox {
    x: f32,
    y: f32,
    height: f32,
    bottom: f32,
}

/// Where everything sits on the board (px at 100 %, from its top-left).
struct Layout {
    columns: Vec<ColumnBox>,
    /// Every column's width.
    column_w: f32,
    /// Each card's top-left and height.
    cards: HashMap<String, (f32, f32, f32)>,
    height: f32,
}

impl Layout {
    fn card_w(&self) -> f32 {
        self.column_w - CARD_INSET * 2.
    }
}

/// `board` in a `width` (px at 100 %; `None` before it is measured): its
/// columns side by side, or one under the other when they don't fit. The
/// card held (`without`) isn't placed; stacked, its column keeps its room,
/// or the next ones would rise under the pointer that holds it.
fn layout(board: &Board, without: Option<&str>, width: Option<f32>) -> Layout {
    let n = board.columns.len().max(1) as f32;
    let share = width.map_or(COL_W, |w| (w - PAD * 2. - (n - 1.) * COL_GAP) / n);
    let (stacked, column_w) = match width {
        Some(width) if share < COL_MIN => (true, (width - PAD * 2.).max(CARD_INSET * 2.)),
        _ => (false, share.min(COL_MAX)),
    };
    let mut columns: Vec<ColumnBox> = Vec::new();
    let mut cards = HashMap::new();
    let (mut x, mut top) = (PAD, PAD);
    for column in &board.columns {
        let mut y = top + HEAD_H;
        let mut room = 0.;
        for card in board.cards.iter().filter(|c| c.column == column.id) {
            let h = card_height(card);
            if Some(card.id.as_str()) == without {
                if stacked {
                    room = h + CARD_GAP;
                }
                continue;
            }
            cards.insert(card.id.clone(), (x + CARD_INSET, y, h));
            y += h + CARD_GAP;
        }
        let height = y + room + ADD_H - top;
        columns.push(ColumnBox {
            x,
            y: top,
            height,
            bottom: y,
        });
        if stacked {
            top += height + COL_GAP;
        } else {
            x += column_w + COL_GAP;
        }
    }
    let end = columns.iter().map(|c| c.y + c.height).fold(PAD, f32::max);
    if !stacked {
        for column in &mut columns {
            column.height = end - PAD;
        }
    }
    Layout {
        columns,
        column_w,
        cards,
        height: end + PAD,
    }
}

fn places(layout: &Layout) -> HashMap<String, (f32, f32)> {
    layout
        .cards
        .iter()
        .map(|(id, &(x, y, _))| (id.clone(), (x, y)))
        .collect()
}

pub(super) struct CardDrag {
    pub card: String,
    pub from: Point<Pixels>,
    pub now: Point<Pixels>,
    pub moved: bool,
    /// The pointer inside the card (px at 100 %).
    pub grab: (f32, f32),
    /// Where it would land: a column and an index among its other cards.
    pub target: Option<(String, usize)>,
}

pub(super) struct CardEditor {
    pub card: String,
    pub title: Entity<InputState>,
    pub description: Entity<InputState>,
    pub tags: Entity<InputState>,
    pub assignee: Entity<InputState>,
}

pub(super) struct AddCard {
    pub column: String,
    pub input: Entity<InputState>,
    _subscription: Subscription,
}

pub(super) struct KanbanState {
    pub edits: Edits<Board>,
    pub selected: Option<String>,
    /// The selected card's details show: a click opens them, a drag doesn't.
    details: bool,
    pub drag: Option<CardDrag>,
    pub editor: Option<CardEditor>,
    pub adding: Option<AddCard>,
    /// The board's bounds last frame (they move with its scroll).
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Its width last frame, px at 100 %.
    width: Rc<Cell<Option<f32>>>,
}

impl KanbanState {
    pub fn new(board: Board) -> Self {
        Self {
            edits: Edits::new(board),
            selected: None,
            details: false,
            drag: None,
            editor: None,
            adding: None,
            bounds: Rc::new(Cell::new(Bounds::default())),
            width: Rc::default(),
        }
    }

    pub fn rebase(&mut self, board: Board) {
        self.edits.rebase(board);
        let working = self.edits.working();
        if self
            .selected
            .as_ref()
            .is_some_and(|id| working.card(id).is_none())
        {
            self.selected = None;
            self.editor = None;
        }
        if self
            .adding
            .as_ref()
            .is_some_and(|a| working.column(&a.column).is_none())
        {
            self.adding = None;
        }
    }

    pub fn height(&self) -> f32 {
        self.layout(self.edits.working(), None)
            .height
            .clamp(200., MAX_HEIGHT - CHROME)
    }

    fn layout(&self, board: &Board, without: Option<&str>) -> Layout {
        layout(board, without, self.width.get())
    }

    /// Point the held card at the column under `at` (the nearest one in a
    /// gap; px at 100 %) and the index among its other cards whose middle is
    /// below `at`.
    fn aim(&mut self, (bx, by): (f32, f32)) {
        let Some(drag) = &self.drag else { return };
        let board = self.edits.working();
        let base = self.layout(board, Some(&drag.card));
        let card_w = base.card_w();
        let target = board
            .columns
            .iter()
            .zip(&base.columns)
            .min_by(|(_, a), (_, b)| {
                let off = |at: f32, from: f32, size: f32| (from - at).max(at - from - size).max(0.);
                let d = |c: &ColumnBox| off(bx, c.x, base.column_w).hypot(off(by, c.y, c.height));
                d(a).total_cmp(&d(b))
            })
            .map(|(column, _)| {
                let slots: Vec<(f32, f32)> = board
                    .ids(&column.id)
                    .iter()
                    .filter(|c| **c != drag.card)
                    .filter_map(|c| base.cards.get(c).map(|&(_, y, h)| (y, h)))
                    .collect();
                (column.id.clone(), drop_index(by, &slots))
            });
        if let Some(drag) = &mut self.drag {
            drag.target = target;
            // Cards got narrower since it was pressed: hold it by its middle.
            if drag.grab.0 > card_w {
                drag.grab.0 = card_w / 2.;
            }
        }
    }

    /// The board drawn: the working one, or the drop preview while a card
    /// is dragged.
    fn shown(&self) -> Board {
        let working = self.edits.working();
        match &self.drag {
            Some(CardDrag {
                card,
                moved: true,
                target: Some((column, index)),
                ..
            }) => {
                let mut preview = working.clone();
                let order = working.dropped(card, column, *index);
                let _ = preview.apply(&Change::Order {
                    column: column.clone(),
                    cards: order,
                });
                preview
            }
            _ => working.clone(),
        }
    }
}

fn state(this: &mut PanelView) -> Option<&mut KanbanState> {
    match &mut this.body {
        Some(Body::Kanban(s)) => Some(s),
        _ => None,
    }
}

fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

impl PanelView {
    fn kanban(&self) -> Option<&KanbanState> {
        match &self.body {
            Some(Body::Kanban(s)) => Some(s),
            _ => None,
        }
    }

    /// Apply `change`; cards that end up elsewhere glide there.
    fn kanban_edit(&mut self, change: Change, cx: &mut Context<Self>) -> bool {
        let before = self
            .kanban()
            .map(|s| places(&s.layout(s.edits.working(), None)));
        let applied = self.edit_with(cx, |body| match body {
            Body::Kanban(s) => Some(s.edits.edit(&change)),
            _ => None,
        });
        let after = self
            .kanban()
            .map(|s| places(&s.layout(s.edits.working(), None)));
        if applied && let (Some(before), Some(after)) = (before, after) {
            self.glides.shift_all(&before, &after);
        }
        applied
    }

    fn select_card(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if let Some(s) = state(self) {
            if s.selected != id {
                s.editor = None;
            }
            s.details = id.is_some();
            s.selected = id;
        }
        cx.notify();
    }

    fn remove_card(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.kanban_edit(
            Change::RemoveCard {
                card: id.to_string(),
            },
            cx,
        ) {
            self.select_card(None, cx);
        }
    }

    /// Alt-←/→: to the end of the column beside; Alt-↑/↓: one place.
    fn nudge_card(&mut self, id: &str, columns: isize, places_by: isize, cx: &mut Context<Self>) {
        let Some(s) = self.kanban() else { return };
        let board = s.edits.working();
        let Some(card) = board.card(id) else { return };
        let Some(ci) = board.columns.iter().position(|c| c.id == card.column) else {
            return;
        };
        let Some(target) = ci
            .checked_add_signed(columns)
            .and_then(|i| board.columns.get(i))
        else {
            return;
        };
        let others = board
            .ids(&target.id)
            .into_iter()
            .filter(|c| c != id)
            .count();
        let index = if columns != 0 {
            others
        } else {
            let at = board
                .ids(&card.column)
                .iter()
                .position(|c| c == id)
                .unwrap_or(0);
            match at.checked_add_signed(places_by) {
                Some(i) if i <= others => i,
                _ => return,
            }
        };
        let order = board.dropped(id, &target.id, index);
        let column = target.id.clone();
        self.kanban_edit(
            Change::Order {
                column,
                cards: order,
            },
            cx,
        );
        self.dispatch_started(cx);
    }

    /// Cards just moved into a `starts` column go to the agent at once
    /// (with the other pending edits): it dispatches a subagent for each.
    fn dispatch_started(&mut self, cx: &mut Context<Self>) {
        let started = self
            .kanban()
            .is_some_and(|s| !Board::dispatches(s.edits.base(), s.edits.working()).is_empty());
        if started {
            self.send(cx);
        }
    }

    pub(super) fn start_add_card(
        &mut self,
        column: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(column) = column.or_else(|| {
            self.kanban()
                .and_then(|s| s.edits.working().columns.first())
                .map(|c| c.id.clone())
        }) else {
            return;
        };
        let placeholder = language::text(cx, "genui.kanban.card_title_placeholder");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.finish_add_card(true, window, cx),
                InputEvent::Blur => this.finish_add_card(false, window, cx),
                _ => {}
            },
        );
        input.update(cx, |state, cx| state.focus(window, cx));
        if let Some(s) = state(self) {
            s.adding = Some(AddCard {
                column,
                input,
                _subscription: subscription,
            });
        }
        cx.notify();
    }

    /// Enter adds the card and keeps the field open for the next one.
    fn finish_add_card(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.kanban() else { return };
        let Some(adding) = &s.adding else { return };
        let title = adding.input.read(cx).value().trim().to_string();
        let (column, input) = (adding.column.clone(), adding.input.clone());
        if !keep || title.is_empty() {
            if let Some(s) = state(self) {
                s.adding = None;
            }
            cx.notify();
            return;
        }
        let id = s.edits.working().fresh_id(&title);
        let card = Card {
            id: id.clone(),
            title,
            column,
            description: None,
            tags: Vec::new(),
            assignee: None,
            code_ref: None,
            agent: None,
            agent_id: None,
        };
        if self.kanban_edit(Change::AddCard { card }, cx) {
            self.glides.appear(&id);
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    pub(super) fn start_edit_card(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = self
            .kanban()
            .and_then(|s| s.edits.working().card(id))
            .cloned()
        else {
            return;
        };
        let field =
            |text: String, placeholder: String, window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(text)
                })
            };
        let title = field(
            card.title.clone(),
            language::text(cx, "genui.kanban.field.title"),
            window,
            cx,
        );
        let description = field(
            card.description.clone().unwrap_or_default(),
            language::text(cx, "genui.kanban.field.description"),
            window,
            cx,
        );
        let tags = field(
            card.tags.join(", "),
            language::text(cx, "genui.kanban.field.tags"),
            window,
            cx,
        );
        let assignee = field(
            card.assignee.clone().unwrap_or_default(),
            language::text(cx, "genui.kanban.field.assignee"),
            window,
            cx,
        );
        title.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        if let Some(s) = state(self) {
            s.selected = Some(id.to_string());
            s.details = true;
            s.editor = Some(CardEditor {
                card: id.to_string(),
                title,
                description,
                tags,
                assignee,
            });
        }
        cx.notify();
    }

    fn save_card(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = state(self).and_then(|s| s.editor.take()) else {
            return;
        };
        cx.notify();
        let Some(card) = self
            .kanban()
            .and_then(|s| s.edits.working().card(&editor.card))
            .cloned()
        else {
            return;
        };
        let read = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let optional = |text: String| (!text.is_empty()).then_some(text);
        let title = read(&editor.title);
        let description = optional(read(&editor.description));
        let tags: Vec<String> = read(&editor.tags)
            .split(',')
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        let assignee = optional(read(&editor.assignee));
        let patch = CardPatch {
            title: (!title.is_empty() && title != card.title).then_some(title),
            description: (description != card.description).then_some(description),
            tags: (tags != card.tags).then_some(tags),
            assignee: (assignee != card.assignee).then_some(assignee),
        };
        if patch != CardPatch::default() {
            self.kanban_edit(
                Change::UpdateCard {
                    card: card.id,
                    patch,
                },
                cx,
            );
        }
    }

    pub(super) fn kanban_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(s) = self.kanban() else {
            return false;
        };
        if keystroke.key == "escape" && (s.editor.is_some() || s.adding.is_some()) {
            if let Some(s) = state(self) {
                s.editor = None;
                s.adding = None;
            }
            window.focus(&self.focus, cx);
            cx.notify();
            return true;
        }
        if keystroke.key == "enter" && s.editor.is_some() {
            self.save_card(cx);
            window.focus(&self.focus, cx);
            return true;
        }
        if self.typing(window, cx) {
            return false;
        }
        let Some(id) = s.selected.clone() else {
            return false;
        };
        let alt = keystroke.modifiers.alt;
        match keystroke.key.as_str() {
            "backspace" | "delete" => self.remove_card(&id, cx),
            "enter" => self.start_edit_card(&id, window, cx),
            "left" if alt => self.nudge_card(&id, -1, 0, cx),
            "right" if alt => self.nudge_card(&id, 1, 0, cx),
            "up" if alt => self.nudge_card(&id, 0, -1, cx),
            "down" if alt => self.nudge_card(&id, 0, 1, cx),
            "escape" => self.select_card(None, cx),
            _ => return false,
        }
        true
    }

    // ── Dragging ───────────────────────────────────────────────────────────

    /// The pointer on the board, px at 100 %.
    fn board_point(&self, position: Point<Pixels>, window: &Window) -> (f32, f32) {
        let rem = f32::from(window.rem_size()) / 16.;
        let origin = self
            .kanban()
            .map_or(Point::default(), |s| s.bounds.get().origin);
        (
            f32::from(position.x - origin.x) / rem,
            f32::from(position.y - origin.y) / rem,
        )
    }

    fn press_card(
        &mut self,
        id: &str,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        window.focus(&self.focus, cx);
        let (px_, py) = self.board_point(event.position, window);
        let Some(s) = state(self) else { return };
        let Some(&(x, y, _)) = s.layout(s.edits.working(), None).cards.get(id) else {
            return;
        };
        s.drag = Some(CardDrag {
            card: id.to_string(),
            from: event.position,
            now: event.position,
            moved: false,
            grab: (px_ - x, py - y),
            target: None,
        });
        cx.notify();
    }

    fn drag_card(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.board_point(event.position, window);
        let Some(s) = state(self) else { return };
        let Some(drag) = &s.drag else { return };
        let moved = drag.moved || {
            let d = event.position - drag.from;
            f32::from(d.x).hypot(f32::from(d.y)) >= DRAG_SLOP
        };
        s.aim(at);
        if let Some(drag) = &mut s.drag {
            drag.now = event.position;
            drag.moved = moved;
        }
        cx.notify();
    }

    fn drop_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = state(self).and_then(|s| s.drag.take()) else {
            return;
        };
        cx.notify();
        if !drag.moved {
            self.select_card(Some(drag.card), cx);
            return;
        }
        let (bx, by) = self.board_point(drag.now, window);
        let held = (bx - drag.grab.0, by - drag.grab.1);
        let Some((column, index)) = drag.target else {
            return;
        };
        let Some(order) = self
            .kanban()
            .map(|s| s.edits.working().dropped(&drag.card, &column, index))
        else {
            return;
        };
        let unchanged = self
            .kanban()
            .is_some_and(|s| s.edits.working().ids(&column) == order);
        if !unchanged {
            self.kanban_edit(
                Change::Order {
                    column,
                    cards: order,
                },
                cx,
            );
        }
        // It lands from where it was let go.
        if let Some(to) = self.kanban().and_then(|s| {
            places(&s.layout(s.edits.working(), None))
                .get(&drag.card)
                .copied()
        }) {
            self.glides.forget(&drag.card);
            self.glides.shift(&drag.card, held, to);
        }
        if let Some(s) = state(self) {
            // An edit of it under way stays in sight.
            s.details = s.editor.as_ref().is_some_and(|e| e.card == drag.card);
            s.selected = Some(drag.card);
        }
        self.dispatch_started(cx);
    }

    // ── Drawing ────────────────────────────────────────────────────────────

    pub(super) fn render_kanban(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The board may have scrolled or been resized under a card held still.
        if let Some(at) = self
            .kanban()
            .and_then(|s| s.drag.as_ref())
            .map(|d| self.board_point(d.now, window))
            && let Some(s) = state(self)
        {
            s.aim(at);
        }
        let Some(s) = self.kanban() else {
            return div().into_any_element();
        };
        let shown = s.shown();
        let dragged = s.drag.as_ref().filter(|d| d.moved).map(|d| d.card.clone());
        // Where `aim` measures the held card against: its own column keeps
        // its room until it is dropped.
        let geometry = s.layout(s.edits.working(), dragged.as_deref());
        let r = |v: f32| rems(v / 16.);
        let mut board = div().relative().w_full().h(r(geometry.height));
        let (cell, width, held) = (s.bounds.clone(), s.width.clone(), s.drag.is_some());
        board = board.child(
            canvas(
                move |bounds, window, _| {
                    let moved = cell.replace(bounds).origin != bounds.origin;
                    let now = f32::from(bounds.size.width) * 16. / f32::from(window.rem_size());
                    // The columns were laid out for the last width, and a held
                    // card for the last scroll: draw them for this one on the
                    // next frame. However small the change, it may cross the
                    // limit; the width never depends on the layout.
                    if width.replace(Some(now)) != Some(now) || (held && moved) {
                        ui::request_animation_frame(window);
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        );
        let starts_tip = language::text(cx, "genui.kanban.starts_tip");
        let add_card_label = language::text(cx, "genui.kanban.add_card");
        let add_card_to = language::text(cx, "genui.kanban.add_card_to");
        for (column, place) in shown.columns.iter().zip(&geometry.columns) {
            let count = shown.ids(&column.id).len();
            let over = column.limit.is_some_and(|l| count > l as usize);
            let count_text = match column.limit {
                Some(limit) => format!("{count}/{limit}"),
                None => count.to_string(),
            };
            let column_id = column.id.clone();
            let selector = format!("genui-column-{}", column.id);
            board = board.child(
                v_flex()
                    .debug_selector(move || selector)
                    .absolute()
                    .left(r(place.x))
                    .top(r(place.y))
                    .w(r(geometry.column_w))
                    .h(r(place.height))
                    .rounded_xl()
                    .bg(ui::well())
                    .border_1()
                    .border_color(if over {
                        ui::warning().opacity(0.5)
                    } else {
                        ui::border()
                    })
                    .child(
                        h_flex()
                            .h(r(HEAD_H))
                            .px_3()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rems(12.5 / 16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ui::fg())
                                    .child(column.label.clone()),
                            )
                            .when(column.starts, |d| {
                                let tip = starts_tip.clone();
                                d.child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "genui-column-starts-{}",
                                            column.id
                                        )))
                                        .text_color(ui::accent_icon())
                                        .child(Icon::new(IconName::Bot).xsmall())
                                        .tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                                .build(window, cx)
                                        }),
                                )
                            })
                            .child(ui::chip(
                                count_text,
                                if over { ui::warning() } else { ui::muted() },
                            )),
                    )
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("genui-add-card-{}", column.id)))
                            .h(r(ADD_H))
                            .px_3()
                            .gap_1p5()
                            .cursor_pointer()
                            .text_size(rems(12. / 16.))
                            .text_color(ui::faint())
                            .hover(|d| d.text_color(ui::muted()))
                            .child(Icon::new(IconName::Plus).xsmall())
                            .role(Role::Button)
                            .aria_label(add_card_to.replace("{}", &column.label))
                            .child(add_card_label.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.start_add_card(Some(column_id.clone()), window, cx)
                            }))
                            .test_support(),
                    ),
            );
        }
        if let Some(adding) = &s.adding
            && let Some(ci) = shown.columns.iter().position(|c| c.id == adding.column)
        {
            let place = &geometry.columns[ci];
            board = board.child(
                div()
                    .absolute()
                    .left(r(place.x + CARD_INSET))
                    .top(r(place.bottom))
                    .w(r(geometry.card_w()))
                    .child(
                        ui::field()
                            .h(r(28.))
                            .bg(ui::surface())
                            .child(Input::new(&adding.input).appearance(false).xsmall()),
                    ),
            );
        }
        for card in &shown.cards {
            if Some(&card.id) == dragged.as_ref() {
                continue;
            }
            let Some(&(x, y, h)) = geometry.cards.get(&card.id) else {
                continue;
            };
            let (dx, dy, opacity) = self.glides.at(&card.id);
            let element = self
                .render_card(card, (geometry.card_w(), h), false, cx)
                .absolute()
                .left(r(x + dx))
                .top(r(y + dy))
                .opacity(opacity);
            board = board.child(element);
        }
        // The dragged card follows the pointer, lifted above the others.
        if let Some(drag) = s.drag.as_ref().filter(|d| d.moved)
            && let Some(card) = shown.card(&drag.card)
        {
            let (bx, by) = self.board_point(drag.now, window);
            board = board.child(
                self.render_card(card, (geometry.card_w(), card_height(card)), true, cx)
                    .absolute()
                    .left(r(bx - drag.grab.0))
                    .top(r(by - drag.grab.1)),
            );
        }
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("genui-board")
                    .size_full()
                    .scroll_y()
                    .on_mouse_move(cx.listener(Self::drag_card))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.drop_card(window, cx)),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.drop_card(window, cx)),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.select_card(None, cx)),
                    )
                    .child(board),
            )
            .children(self.render_card_details(cx))
            .into_any_element()
    }

    fn render_card(
        &self,
        card: &Card,
        (width, height): (f32, f32),
        lifted: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = self
            .kanban()
            .is_some_and(|s| s.selected.as_deref() == Some(card.id.as_str()));
        let (press_id, edit_id) = (card.id.clone(), card.id.clone());
        let selector = format!("genui-card-{}", card.id);
        v_flex()
            .id(SharedString::from(format!("genui-card-{}", card.id)))
            .debug_selector(move || selector)
            .w(rems(width / 16.))
            .h(rems(height / 16.))
            .p(rems(CARD_PAD / 16.))
            .gap(rems(4. / 16.))
            .overflow_hidden()
            .rounded_lg()
            .bg(ui::surface())
            .border_1()
            .border_color(if selected || lifted {
                ui::accent().opacity(0.7)
            } else {
                ui::border()
            })
            .cursor(if lifted {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::PointingHand
            })
            .when(lifted, |d| d.shadow_lg().bg(ui::raised()))
            .when(!lifted, |d| {
                d.hover(|d| d.border_color(ui::border_strong()))
            })
            .child(
                div()
                    .truncate()
                    .text_size(rems(12.5 / 16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui::fg())
                    .child(card.title.clone()),
            )
            .children(card.description.clone().map(|d| {
                div()
                    .truncate()
                    .text_size(rems(11.5 / 16.))
                    .text_color(ui::muted())
                    .child(d)
            }))
            .when(
                !card.tags.is_empty() || card.assignee.is_some() || card.code_ref.is_some(),
                |d| {
                    d.child(
                        h_flex()
                            .mt(rems(2. / 16.))
                            .w_full()
                            .gap_1()
                            .min_w_0()
                            .overflow_hidden()
                            // The tags yield first: the ref keeps its line.
                            .child(
                                h_flex()
                                    .flex_grow(1.)
                                    .min_w_0()
                                    .gap_1()
                                    .overflow_hidden()
                                    .children(card.tags.iter().take(3).enumerate().map(|(i, t)| {
                                        let selector = format!("genui-card-tag-{}-{i}", card.id);
                                        ui::chip(t.clone(), ui::provider_color(t))
                                            .debug_selector(move || selector)
                                            .min_w_0()
                                            .truncate()
                                    }))
                                    .when(card.tags.len() > 3, |d| {
                                        d.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(rems(10.5 / 16.))
                                                .text_color(ui::faint())
                                                .child(format!("+{}", card.tags.len() - 3)),
                                        )
                                    }),
                            )
                            .children(card.code_ref.as_ref().map(|code_ref| {
                                super::refs::chip(
                                    format!("genui-card-ref-{}", card.id),
                                    code_ref,
                                    &self.env,
                                    cx,
                                )
                            }))
                            .children(card.assignee.clone().map(|who| {
                                div()
                                    .flex_shrink_0()
                                    .size(rems(20. / 16.))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(ui::champagne().opacity(0.18))
                                    .text_size(rems(9.5 / 16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ui::champagne())
                                    .child(initials(&who))
                            })),
                    )
                },
            )
            .when(card.agent.is_some() || card.agent_id.is_some(), |d| {
                d.child(self.agent_row(card, cx))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    if event.click_count >= 2 {
                        cx.stop_propagation();
                        this.start_edit_card(&edit_id, window, cx);
                    } else {
                        this.press_card(&press_id, event, window, cx);
                    }
                }),
            )
    }

    /// "🤖 worker · running · writing · $0.12": the card's subagent, live
    /// once the agent reported its id.
    fn agent_row(&self, card: &Card, cx: &App) -> Stateful<Div> {
        let status = card
            .agent_id
            .as_ref()
            .and_then(|id| self.agents.iter().find(|a| &a.id == id));
        let name = status
            .map(|s| s.agent.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| card.agent.as_ref()?.name.clone())
            .unwrap_or_else(|| language::text(cx, "genui.kanban.subagent"));
        let (text, color) = match (status, &card.agent_id) {
            (Some(s), _) => {
                let mut parts = vec![s.status.clone()];
                parts.extend(s.step.clone().filter(|step| *step != s.status));
                parts.extend(s.cost.filter(|c| *c > 0.).map(|c| format!("${c:.2}")));
                (parts.join(" · "), agent_color(s))
            }
            (None, Some(_)) => (language::text(cx, "genui.kanban.dispatched"), ui::info()),
            (None, None) => (language::text(cx, "genui.kanban.not_started"), ui::faint()),
        };
        let selector = format!("genui-card-agent-{}", card.id);
        let name_selector = format!("genui-card-agent-name-{}", card.id);
        h_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .gap_1()
            .min_w_0()
            .text_size(rems(11. / 16.))
            .text_color(color)
            .child(Icon::new(IconName::Bot).xsmall())
            .child(
                div()
                    .debug_selector(move || name_selector)
                    .min_w_0()
                    .truncate()
                    .text_color(ui::muted())
                    .child(name),
            )
            .child(div().min_w_0().truncate().child(text))
    }

    /// The selected card's details (or its editor), over the board's
    /// top-right corner.
    fn render_card_details(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.kanban()?;
        if !s.details || s.drag.as_ref().is_some_and(|d| d.moved) {
            return None;
        }
        let board = s.edits.working();
        let card = board.card(s.selected.as_ref()?)?;
        let column = board
            .column(&card.column)
            .map_or(card.column.clone(), |c| c.label.clone());
        let panel = ui::island(cx)
            .debug_selector(|| "genui-card-details".into())
            .absolute()
            .top_2()
            .right_2()
            .w(rems(264. / 16.))
            .p_3()
            .gap_2()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let button = |id: &'static str, icon: IconName, label: String| {
            ActionButton::new(id)
                .secondary()
                .xsmall()
                .icon(Icon::new(icon))
                .label(label)
        };
        if let Some(editor) = s.editor.as_ref().filter(|e| e.card == card.id) {
            let field = |input: &Entity<InputState>| {
                ui::field()
                    .h(rems(28. / 16.))
                    .child(Input::new(input).appearance(false).xsmall())
            };
            return Some(
                panel
                    .child(ui::section_label(language::text(
                        cx,
                        "genui.kanban.edit_card",
                    )))
                    .child(field(&editor.title))
                    .child(field(&editor.description))
                    .child(field(&editor.tags))
                    .child(field(&editor.assignee))
                    .child(
                        h_flex()
                            .gap_1()
                            .child(div().flex_1())
                            .child(
                                button(
                                    "genui-card-cancel",
                                    IconName::Close,
                                    language::text(cx, "genui.kanban.cancel"),
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if let Some(s) = state(this) {
                                            s.editor = None;
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                div().debug_selector(|| "genui-card-save".into()).child(
                                    ActionButton::new("genui-card-save")
                                        .primary()
                                        .xsmall()
                                        .label(language::text(cx, "genui.kanban.save"))
                                        .on_click(cx.listener(|this, _, _, cx| this.save_card(cx))),
                                ),
                            ),
                    )
                    .into_any_element(),
            );
        }
        let (edit_id, ask_id, remove_id) = (card.id.clone(), card.id.clone(), card.id.clone());
        let title = card.title.clone();
        Some(
            panel
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ui::fg())
                        .whitespace_normal()
                        .child(card.title.clone()),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .child(ui::chip(column, ui::info()))
                        .children(
                            card.tags
                                .iter()
                                .map(|t| ui::chip(t.clone(), ui::provider_color(t))),
                        )
                        .children(
                            card.assignee
                                .clone()
                                .map(|who| ui::chip(format!("@{who}"), ui::champagne())),
                        ),
                )
                .children(card.description.clone().map(|d| {
                    div()
                        .text_size(rems(12. / 16.))
                        .text_color(ui::muted())
                        .whitespace_normal()
                        .child(d)
                }))
                .children(card.code_ref.as_ref().map(|code_ref| {
                    super::refs::chip(
                        format!("genui-card-details-ref-{}", card.id),
                        code_ref,
                        &self.env,
                        cx,
                    )
                }))
                .child(
                    div()
                        .font_family(ui::mono())
                        .text_size(ui::code_rems(10.5))
                        .text_color(ui::faint())
                        .child(card.id.clone()),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .child(
                            button(
                                "genui-card-edit",
                                IconName::Pencil,
                                language::text(cx, "genui.kanban.edit"),
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.start_edit_card(&edit_id, window, cx)
                                },
                            )),
                        )
                        .child(
                            button(
                                "genui-card-ask",
                                IconName::MessageSquare,
                                language::text(cx, "genui.kanban.ask_card"),
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.ask(&format!("the card “{title}” ({ask_id})"), cx)
                                },
                            )),
                        )
                        .child(
                            button(
                                "genui-card-delete",
                                IconName::Trash,
                                language::text(cx, "genui.kanban.delete"),
                            )
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_card(&remove_id, cx)),
                            ),
                        )
                        .when_some(
                            card.agent_id
                                .as_ref()
                                .filter(|id| self.agents.iter().any(|a| &a.id == *id && a.active))
                                .cloned(),
                            |d, id| {
                                d.child(
                                    div().debug_selector(|| "genui-card-stop".into()).child(
                                        button(
                                            "genui-card-stop",
                                            IconName::Square,
                                            language::text(cx, "genui.kanban.stop_subagent"),
                                        )
                                        .on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                cx.emit(DiagramEvent::CancelSubagent(id.clone()))
                                            }),
                                        ),
                                    ),
                                )
                            },
                        ),
                )
                .into_any_element(),
        )
    }
}
