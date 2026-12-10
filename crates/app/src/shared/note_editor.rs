//! The review notes' shared pieces: the inline editor (kind chips, a
//! multi-line text, ⌘↵ saves, Esc cancels, Tab / Shift+Tab change the kind),
//! the saved-note card, and the 💬 annotate toggle. Used by the Review
//! overlay's diffs and rail and, next, by the agent's review surface; it
//! knows nothing of either, only of [`gentle_core::review_notes`].

use gentle_core::review_notes::{Note, NoteKind, Status};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

/// A kind's colour: its palette name (`NoteKind::color`) as the theme's token.
pub fn kind_color(color: &str) -> Hsla {
    match color {
        "danger" => ui::danger(),
        "warning" => ui::warning(),
        "info" => ui::info(),
        "success" => ui::success(),
        "muted" => ui::muted(),
        _ => ui::accent(),
    }
}

/// The colour of the kind named `name` in `kinds`; a kind that was removed
/// since the note was written keeps its name, in the muted colour.
pub fn color_of(kinds: &[NoteKind], name: &str) -> Hsla {
    kinds
        .iter()
        .find(|k| k.name == name)
        .map_or_else(ui::muted, |k| kind_color(&k.color))
}

/// What the editor tells its host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteEditorEvent {
    Save { kind: String, text: String },
    Cancel,
}

pub struct NoteEditor {
    kinds: Vec<NoteKind>,
    kind: usize,
    input: Entity<TextareaState>,
    texts: EditorTexts,
    _input: Subscription,
}

struct EditorTexts {
    save: String,
    cancel: String,
    hint: String,
}

impl EventEmitter<NoteEditorEvent> for NoteEditor {}

impl Focusable for NoteEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl NoteEditor {
    /// An editor over `kinds` starting on the kind named `kind` (the first
    /// when `None`) with `text`. A `kind` no longer configured stays
    /// selectable under its stored name.
    pub fn new(
        mut kinds: Vec<NoteKind>,
        kind: Option<&str>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let at = match kind {
            Some(name) => kinds
                .iter()
                .position(|k| k.name == name)
                .unwrap_or_else(|| {
                    kinds.push(NoteKind {
                        name: name.to_string(),
                        color: "muted".into(),
                    });
                    kinds.len() - 1
                }),
            None => 0,
        };
        let placeholder = language::text(cx, "review_notes.editor.placeholder");
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder(placeholder)
                .default_value(text.to_string())
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        // ⌘↵ (Ctrl+Enter) arrives as the field's own "secondary" Enter.
        let events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter {
                secondary: true, ..
            } = event
            {
                this.save(cx);
            }
        });
        let key = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        Self {
            kinds,
            kind: at,
            input,
            _input: events,
            texts: EditorTexts {
                save: language::text(cx, "review_notes.editor.save"),
                cancel: language::text(cx, "review_notes.editor.cancel"),
                hint: language::text(cx, "review_notes.editor.hint").replace("{key}", key),
            },
        }
    }

    /// The selected kind's name.
    pub fn kind(&self) -> &str {
        &self.kinds[self.kind].name
    }

    /// The text typed so far.
    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    #[cfg(test)]
    pub(crate) fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx)
        });
    }

    /// Tab: the next kind; Shift+Tab (`back`): the previous, wrapping.
    pub fn cycle_kind(&mut self, back: bool, cx: &mut Context<Self>) {
        let n = self.kinds.len();
        self.kind = if back {
            (self.kind + n - 1) % n
        } else {
            (self.kind + 1) % n
        };
        cx.notify();
    }

    /// Ask the host to save; an empty text saves nothing.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx).trim().to_string();
        if !text.is_empty() {
            cx.emit(NoteEditorEvent::Save {
                kind: self.kind().to_string(),
                text,
            });
        }
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(NoteEditorEvent::Cancel);
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        if key == "tab" && !mods.control && !mods.alt && !mods.platform {
            self.cycle_kind(mods.shift, cx);
        } else if key == "escape" {
            self.cancel(cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }
}

impl Render for NoteEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chips = self.kinds.iter().enumerate().map(|(ix, kind)| {
            let color = kind_color(&kind.color);
            let selected = ix == self.kind;
            div()
                .id(SharedString::from(format!("note-kind-{ix}")))
                .cursor_pointer()
                .opacity(if selected { 1. } else { 0.55 })
                .child(ui::chip(kind.name.clone(), color))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.kind = ix;
                    cx.notify();
                }))
        });
        v_flex()
            .w_full()
            .gap_1p5()
            .px_3()
            .py_2()
            .bg(ui::surface())
            .border_t_1()
            .border_b_1()
            .border_color(ui::border())
            .text_size(rems(12. / 16.))
            .capture_key_down(cx.listener(Self::on_key))
            .child(h_flex().flex_wrap().gap_1().children(chips))
            .child(
                div()
                    .w_full()
                    .px_2()
                    .py_1()
                    .rounded_lg()
                    .bg(ui::well())
                    .border_1()
                    .border_color(ui::accent().opacity(0.6))
                    .child(Textarea::new(&self.input).appearance(false).small()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(ui::faint())
                            .child(self.texts.hint.clone()),
                    )
                    .child(
                        ActionButton::new("note-editor-cancel")
                            .ghost()
                            .xsmall()
                            .label(self.texts.cancel.clone())
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    )
                    .child(
                        ActionButton::new("note-editor-save")
                            .primary()
                            .xsmall()
                            .label(self.texts.save.clone())
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}

/// `Lx` or `Lx–y` for a note's lines; `None` for file and review notes.
fn lines_label(note: &Note, cx: &App) -> Option<String> {
    let r = note.lines?;
    Some(if r.start == r.end {
        language::text(cx, "review_notes.line").replace("{n}", &r.start.to_string())
    } else {
        language::text(cx, "review_notes.lines")
            .replace("{start}", &r.start.to_string())
            .replace("{end}", &r.end.to_string())
    })
}

fn status_chip(status: Status, cx: &App) -> Div {
    let (key, color) = match status {
        Status::Draft => ("review_notes.status.draft", ui::muted()),
        Status::Sent { .. } => ("review_notes.status.sent", ui::info()),
        Status::Resolved => ("review_notes.status.resolved", ui::success()),
        Status::Reopened => ("review_notes.status.reopened", ui::warning()),
        Status::Outdated => ("review_notes.status.outdated", ui::faint()),
    };
    let mut text = language::text(cx, key);
    if let Status::Sent { batch } = status {
        text = text.replace("{batch}", &batch.to_string());
    }
    ui::chip(text, color)
}

/// A saved note: kind chip, its lines, status, text, and edit / delete.
pub fn note_card(
    note: &Note,
    color: Hsla,
    cx: &App,
    on_edit: impl Fn(&mut Window, &mut App) + 'static,
    on_delete: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = note.id.clone();
    v_flex()
        .debug_selector({
            let id = id.clone();
            move || format!("note-card-{id}")
        })
        .w_full()
        .gap_1()
        .px_3()
        .py_1p5()
        .bg(color.opacity(0.06))
        .border_t_1()
        .border_b_1()
        .border_color(ui::border())
        .text_size(rems(12. / 16.))
        .child(
            h_flex()
                .gap_1p5()
                .child(ui::chip(note.kind.clone(), color))
                .children(lines_label(note, cx).map(|l| {
                    div()
                        .font_family(ui::mono())
                        .text_color(ui::muted())
                        .child(l)
                }))
                .child(status_chip(note.status, cx))
                .child(div().flex_1())
                .child(
                    ActionButton::new(SharedString::from(format!("note-edit-{id}")))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Pencil))
                        .tooltip(language::text(cx, "review_notes.card.edit"))
                        .on_click(move |_, window, cx| on_edit(window, cx)),
                )
                .child(
                    ActionButton::new(SharedString::from(format!("note-delete-{id}")))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Trash))
                        .tooltip(language::text(cx, "review_notes.card.delete"))
                        .on_click(move |_, window, cx| on_delete(window, cx)),
                ),
        )
        .child(
            div()
                .min_w_0()
                .whitespace_normal()
                .text_color(ui::fg())
                .child(note.text.clone()),
        )
        .into_any_element()
}

/// The 💬 annotate toggle of a diff header. `count` (notes of the file) is
/// shown beside the icon only when `show_count` (the header has room), and
/// always in the tooltip.
pub fn annotate_toggle(
    id: impl Into<ElementId>,
    on: bool,
    count: usize,
    show_count: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> ActionButton {
    let mut tip = language::text(
        cx,
        if on {
            "review_notes.annotate.on"
        } else {
            "review_notes.annotate.off"
        },
    );
    if count > 0 {
        tip = format!(
            "{tip} · {}",
            language::text(cx, "review_notes.annotate.count").replace("{n}", &count.to_string())
        );
    }
    ActionButton::new(id)
        .ghost()
        .xsmall()
        .selected(on)
        .when(on, |b| b.text_color(ui::accent()))
        .icon(Icon::new(IconName::MessageSquare))
        .when(show_count && count > 0, |b| b.label(count.to_string()))
        .tooltip(tip)
        .on_click(move |_, window, cx| on_click(window, cx))
}

#[cfg(test)]
mod tests {
    use super::{NoteEditor, NoteEditorEvent, color_of, ui};
    use gentle_core::review_notes::NoteKind;
    use gpui_kit::{AppContext as _, Focusable as _};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn kinds() -> Vec<NoteKind> {
        ["Problem", "Suggestion", "Nit"]
            .iter()
            .map(|n| NoteKind {
                name: n.to_string(),
                color: "info".into(),
            })
            .collect()
    }

    type Seen = Rc<RefCell<Vec<NoteEditorEvent>>>;

    fn open<'a>(
        cx: &'a mut TestAppContext,
        text: &'static str,
    ) -> (Entity<NoteEditor>, Seen, &'a mut VisualTestContext) {
        cx.update(gpui_kit::init);
        let (editor, cx) =
            cx.add_window_view(move |window, cx| NoteEditor::new(kinds(), None, text, window, cx));
        let seen: Seen = Rc::default();
        let log = seen.clone();
        cx.update(|window, cx| {
            window.focus(&editor.focus_handle(cx), cx);
            cx.subscribe(&editor, move |_, event: &NoteEditorEvent, _| {
                log.borrow_mut().push(event.clone())
            })
            .detach();
        });
        (editor, seen, cx)
    }

    #[gpui::test]
    fn tab_and_shift_tab_cycle_the_kinds_and_wrap(cx: &mut TestAppContext) {
        let (editor, seen, cx) = open(cx, "keep");
        let kind = |cx: &mut VisualTestContext| editor.read_with(cx, |e, _| e.kind().to_string());
        assert_eq!(kind(cx), "Problem");
        cx.simulate_keystrokes("tab");
        assert_eq!(kind(cx), "Suggestion");
        cx.simulate_keystrokes("tab tab");
        assert_eq!(kind(cx), "Problem", "wraps after the last");
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(kind(cx), "Nit", "Shift+Tab goes back, wrapping");
        assert_eq!(
            editor.read_with(cx, |e, cx| e.text(cx)),
            "keep",
            "Tab types nothing"
        );
        assert!(seen.borrow().is_empty());
    }

    #[gpui::test]
    fn escape_cancels_and_the_save_chord_saves_the_kind_and_text(cx: &mut TestAppContext) {
        let (editor, seen, cx) = open(cx, "fix this");
        cx.simulate_keystrokes("escape");
        assert_eq!(*seen.borrow(), [NoteEditorEvent::Cancel]);
        seen.borrow_mut().clear();
        cx.simulate_keystrokes("tab");
        let chord = if cfg!(target_os = "macos") {
            "cmd-enter"
        } else {
            "ctrl-enter"
        };
        cx.simulate_keystrokes(chord);
        assert_eq!(
            *seen.borrow(),
            [NoteEditorEvent::Save {
                kind: "Suggestion".into(),
                text: "fix this".into()
            }]
        );
        drop(editor);
    }

    #[gpui::test]
    fn an_empty_note_saves_nothing_and_a_removed_kind_stays_selectable(cx: &mut TestAppContext) {
        let (editor, seen, cx) = open(cx, "  ");
        editor.update(cx, |e, cx| e.save(cx));
        assert!(seen.borrow().is_empty());
        cx.update(|window, cx| {
            let old = cx.new(|cx| NoteEditor::new(kinds(), Some("Gone"), "x", window, cx));
            assert_eq!(old.read(cx).kind(), "Gone");
            assert_eq!(color_of(&kinds(), "Gone"), ui::muted());
        });
    }
}
