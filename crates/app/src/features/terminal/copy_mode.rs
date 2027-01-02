//! Keyboard navigation over rio's live scrollback, independent of the PTY cursor.

use super::{
    Column, Context, Crosswords, KeyDownEvent, Line, Listener, Pos, Scroll, Selection,
    SelectionType, Side, TerminalView, Wide, Window, keys,
};

/// A buffer row stays put when more output scrolls into history.
#[derive(Clone, Copy)]
struct Cell {
    row: i64,
    col: usize,
}

fn origin(term: &Crosswords<Listener>) -> i64 {
    term.lines_evicted() as i64 + term.history_size() as i64
}

impl Cell {
    fn at(term: &Crosswords<Listener>, pos: Pos) -> Self {
        Self {
            row: origin(term) + i64::from(pos.row.0),
            col: pos.col.0,
        }
    }

    fn position(self, term: &Crosswords<Listener>) -> Pos {
        let first = -(term.history_size() as i64);
        let last = term.screen_lines() as i64 - 1;
        let row = (self.row - origin(term)).clamp(first, last);
        Pos::new(Line(row as i32), Column(self.col.min(term.columns() - 1)))
    }
}

#[derive(Clone, Copy)]
pub(super) struct CopyMode {
    cursor: Cell,
    anchor: Option<(Cell, bool)>,
    pending_g: bool,
}

impl CopyMode {
    pub(super) fn expired(self, term: &Crosswords<Listener>) -> bool {
        self.anchor.is_some_and(|(anchor, _)| {
            anchor.row.min(self.cursor.row) < term.lines_evicted() as i64
        })
    }

    /// Only the retained grid bounds the selection, never the viewport. When
    /// output scrolls the cursor into history, move the viewport instead.
    fn reveal_cursor(self, term: &mut Crosswords<Listener>) -> Pos {
        let mut pos = self.cursor.position(term);
        let top = -(term.display_offset() as i32);
        let bottom = top + term.screen_lines() as i32 - 1;
        let delta = pos.row.0.clamp(top, bottom) - pos.row.0;
        if delta != 0 {
            term.scroll_display(Scroll::Delta(delta));
        }
        if matches!(term.grid[pos.row].inner[pos.col.0].wide(), Wide::Spacer) {
            pos.col.0 = pos.col.0.saturating_sub(1);
        }
        pos
    }

    pub(super) fn refresh(self, term: &mut Crosswords<Listener>) -> Pos {
        // Clamping an evicted cursor is safe; copying its replacement row is not.
        let expired = self.expired(term);
        let pos = self.reveal_cursor(term);
        if expired {
            term.selection = None;
            return pos;
        }
        term.selection = self.anchor.map(|(anchor, lines)| {
            let anchor = anchor.position(term);
            let (start, end) = if (anchor.row.0, anchor.col.0) <= (pos.row.0, pos.col.0) {
                (anchor, pos)
            } else {
                (pos, anchor)
            };
            let kind = if lines {
                SelectionType::Lines
            } else {
                SelectionType::Simple
            };
            let mut selection = Selection::new(kind, start, Side::Left);
            selection.update(end, Side::Right);
            selection
        });
        pos
    }

    fn navigate(&mut self, term: &mut Crosswords<Listener>, event: &KeyDownEvent) {
        let ks = &event.keystroke;
        let mods = &ks.modifiers;
        let pending = std::mem::take(&mut self.pending_g);
        if mods.alt || mods.platform || mods.function {
            return;
        }
        if self.expired(term) {
            self.anchor = None;
            term.selection = None;
        }
        let mut pos = self.reveal_cursor(term);
        let page = term.screen_lines() as i32;
        let half = (page / 2).max(1);
        let delta = match (ks.key.as_str(), mods.shift, mods.control) {
            ("k" | "up", false, false) => 1,
            ("j" | "down", false, false) => -1,
            ("pageup", _, false) | ("b", false, true) => page,
            ("pagedown", _, false) | ("f", false, true) => -page,
            ("u", false, true) => half,
            ("d", false, true) => -half,
            ("g", false, false) if pending => {
                term.scroll_display(Scroll::Delta(term.history_size() as i32));
                pos.row = Line(-(term.display_offset() as i32));
                0
            }
            ("g", false, false) => {
                self.pending_g = true;
                return;
            }
            ("g", true, false) | ("G", _, false) => {
                term.scroll_display(Scroll::Bottom);
                pos.row = Line(page - 1);
                0
            }
            ("h" | "left", false, false) => {
                pos.col.0 = pos.col.0.saturating_sub(1);
                0
            }
            ("l" | "right", false, false) => {
                let wide = matches!(term.grid[pos.row].inner[pos.col.0].wide(), Wide::Wide);
                pos.col.0 += if wide { 2 } else { 1 };
                0
            }
            ("v" | "V", _, false) => {
                let lines = mods.shift || ks.key == "V";
                self.anchor = match self.anchor {
                    Some((_, previous)) if previous == lines => None,
                    Some((anchor, _)) => Some((anchor, lines)),
                    None => Some((Cell::at(term, pos), lines)),
                };
                0
            }
            _ => return,
        };
        if delta != 0 {
            term.scroll_display(Scroll::Delta(delta));
            pos.row.0 -= delta;
        }
        self.cursor = Cell::at(term, pos);
        let visible = self.refresh(term);
        self.cursor = Cell::at(term, visible);
    }
}

impl TerminalView {
    pub(super) fn toggle_copy_mode(
        &mut self,
        _: &keys::ToggleCopyMode,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_first_interrupt(cx);
        self.marked = None;
        let mut term = self.term.lock();
        term.selection = None;
        if self.copy_mode.take().is_some() {
            term.scroll_display(Scroll::Bottom);
        } else {
            self.copy_mode = Some(CopyMode {
                cursor: Cell::at(&term, term.cursor().pos),
                anchor: None,
                pending_g: false,
            });
        }
        cx.notify();
    }

    pub(super) fn copy_mode_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let ks = &event.keystroke;
        if ks.key == "escape" {
            self.toggle_copy_mode(&keys::ToggleCopyMode, window, cx);
        } else if let Some(mode) = &mut self.copy_mode {
            if ks.key == "y" && ks.modifiers == gpui_kit::Modifiers::none() && mode.anchor.is_some()
            {
                self.copy(&keys::Copy, window, cx);
            } else {
                mode.navigate(&mut self.term.lock(), event);
                cx.notify();
            }
        }
    }
}
