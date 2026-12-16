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

actions!(note_editor, [NextKind, PreviousKind]);

const CONTEXT: &str = "NoteEditor";

/// Bind Tab / Shift+Tab to the kind actions. The text input and the window
/// root bind Tab themselves (indent, focus traversal) and a binding is
/// matched before any key handler, so the editor needs bindings of its own
/// in its key context. Called from the app's key setup, which runs again
/// whenever the keymap reloads.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NextKind, Some(CONTEXT)),
        KeyBinding::new("shift-tab", PreviousKind, Some(CONTEXT)),
    ]);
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
    /// Asks only for a follow-up text (reopening a note): no kind chips.
    follow_up: bool,
    input: Entity<TextareaState>,
    /// The caret goes to the input when it first renders: the host that
    /// opened the editor (a click on "+") may take the focus back before.
    focus_pending: bool,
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
            follow_up: false,
            input,
            focus_pending: true,
            _input: events,
            texts: EditorTexts {
                save: language::text(cx, "review_notes.editor.save"),
                cancel: language::text(cx, "review_notes.editor.cancel"),
                hint: language::text(cx, "review_notes.editor.hint").replace("{key}", key),
            },
        }
    }

    /// An editor that asks for the follow-up of a note being reopened: a text
    /// only, saved with an empty kind.
    pub fn follow_up(text: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut editor = Self::new(
            vec![NoteKind {
                name: String::new(),
                color: "muted".into(),
            }],
            None,
            text,
            window,
            cx,
        );
        editor.follow_up = true;
        let placeholder = language::text(cx, "review_notes.followup.placeholder");
        editor.input.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        editor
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_pending) {
            self.input.update(cx, |state, cx| state.focus(window, cx));
        }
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
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &NextKind, _, cx| this.cycle_kind(false, cx)))
            .on_action(cx.listener(|this, _: &PreviousKind, _, cx| this.cycle_kind(true, cx)))
            .capture_key_down(cx.listener(Self::on_key))
            .when(!self.follow_up, |d| {
                d.child(h_flex().flex_wrap().gap_1().children(chips))
            })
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
        Status::Outdated { .. } => ("review_notes.status.outdated", ui::faint()),
    };
    let mut text = language::text(cx, key);
    if let Status::Sent { batch } = status {
        text = text.replace("{batch}", &batch.to_string());
    }
    ui::chip(text, color)
}

type Callback = Box<dyn Fn(&mut Window, &mut App)>;

/// What a card shows beyond edit and delete: the note's file (in lists that
/// mix files) and the lifecycle buttons the note's status allows.
#[derive(Default)]
pub struct CardExtras {
    pub path: Option<String>,
    pub on_resolve: Option<Callback>,
    pub on_reopen: Option<Callback>,
}

/// A saved note: kind chip, its lines, status, text, and edit / delete.
pub fn note_card(
    note: &Note,
    color: Hsla,
    cx: &App,
    on_edit: impl Fn(&mut Window, &mut App) + 'static,
    on_delete: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    note_card_with(note, color, cx, on_edit, on_delete, CardExtras::default())
}

/// [`note_card`] with its [`CardExtras`]. A reopened note shows its follow-up.
pub fn note_card_with(
    note: &Note,
    color: Hsla,
    cx: &App,
    on_edit: impl Fn(&mut Window, &mut App) + 'static,
    on_delete: impl Fn(&mut Window, &mut App) + 'static,
    extras: CardExtras,
) -> AnyElement {
    let id = note.id.clone();
    let CardExtras {
        path,
        on_resolve,
        on_reopen,
    } = extras;
    let follow_up = (note.status == Status::Reopened)
        .then(|| note.follow_up.clone())
        .flatten();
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
                .children(path.map(|p| {
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(ui::mono())
                        .text_color(ui::muted())
                        .child(p)
                }))
                .children(lines_label(note, cx).map(|l| {
                    div()
                        .flex_none()
                        .font_family(ui::mono())
                        .text_color(ui::muted())
                        .child(l)
                }))
                .child(status_chip(note.status, cx))
                .child(div().flex_1())
                .children(on_resolve.map(|on_resolve| {
                    ActionButton::new(SharedString::from(format!("note-resolve-{id}")))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Check))
                        .tooltip(language::text(cx, "review_notes.card.resolve"))
                        .on_click(move |_, window, cx| on_resolve(window, cx))
                }))
                .children(on_reopen.map(|on_reopen| {
                    ActionButton::new(SharedString::from(format!("note-reopen-{id}")))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Undo2))
                        .tooltip(language::text(cx, "review_notes.card.reopen"))
                        .on_click(move |_, window, cx| on_reopen(window, cx))
                }))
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
        .children(follow_up.map(|text| {
            div()
                .min_w_0()
                .whitespace_normal()
                .text_color(ui::muted())
                .child(format!(
                    "{} {text}",
                    language::text(cx, "review_notes.followup.label")
                ))
        }))
        .into_any_element()
}

/// The extras the status allows: Sent notes can be resolved or reopened,
/// Outdated ones resolved; `on_*` run with the note's id.
pub fn lifecycle_extras(
    note: &Note,
    path: bool,
    on_resolve: impl Fn(&mut Window, &mut App) + 'static,
    on_reopen: impl Fn(&mut Window, &mut App) + 'static,
) -> CardExtras {
    let (resolve, reopen) = match note.status {
        Status::Sent { .. } => (true, true),
        Status::Outdated { .. } => (true, false),
        _ => (false, false),
    };
    CardExtras {
        path: path.then(|| note.path.clone()).flatten(),
        on_resolve: resolve.then(|| Box::new(on_resolve) as Callback),
        on_reopen: reopen.then(|| Box::new(on_reopen) as Callback),
    }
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

    /// The editor as the UI opens it: app keys bound, nothing focused by hand.
    fn open_like_ui(cx: &mut TestAppContext) -> (Entity<NoteEditor>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::app::bind_keys_from(Default::default(), cx);
        });
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| NoteEditor::new(kinds(), None, "", window, cx));
            built = Some(editor.clone());
            gpui_kit::base::Root::new(editor, window, cx)
        });
        (built.expect("the editor was built"), cx)
    }

    #[gpui::test]
    fn opening_the_editor_puts_the_caret_in_the_input(cx: &mut TestAppContext) {
        let (editor, cx) = open_like_ui(cx);
        cx.simulate_keystrokes("a b c");
        assert_eq!(editor.read_with(cx, |e, cx| e.text(cx)), "abc");
    }

    #[gpui::test]
    fn tab_and_shift_tab_cycle_the_kind_with_the_apps_real_key_bindings(cx: &mut TestAppContext) {
        let (editor, cx) = open_like_ui(cx);
        let kind = |cx: &mut VisualTestContext| editor.read_with(cx, |e, _| e.kind().to_string());
        cx.simulate_keystrokes("x tab");
        assert_eq!(kind(cx), "Suggestion");
        cx.simulate_keystrokes("shift-tab shift-tab");
        assert_eq!(kind(cx), "Nit");
        assert_eq!(
            editor.read_with(cx, |e, cx| e.text(cx)),
            "x",
            "Tab types nothing"
        );
    }

    #[gpui::test]
    fn tab_still_cycles_after_the_keymap_is_applied_again(cx: &mut TestAppContext) {
        let (editor, cx) = open_like_ui(cx);
        cx.update(|_, cx| {
            crate::app::bind_keys_from(Default::default(), cx);
        });
        cx.simulate_keystrokes("tab");
        assert_eq!(
            editor.read_with(cx, |e, _| e.kind().to_string()),
            "Suggestion"
        );
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(editor.read_with(cx, |e, _| e.kind().to_string()), "Problem");
    }

    /// A host that opens the editor on a click and keeps the focus, as the
    /// diff does when "+" is pressed.
    struct Host {
        focus: gpui_kit::FocusHandle,
        editor: Option<Entity<NoteEditor>>,
    }

    impl gpui_kit::Render for Host {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            use gpui_kit::{InteractiveElement as _, ParentElement as _};
            gpui_kit::div()
                .track_focus(&self.focus)
                .children(self.editor.clone())
        }
    }

    #[gpui::test]
    fn the_input_has_the_caret_even_when_the_host_takes_the_focus_back(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (host, cx) = cx.add_window_view(|_, cx| Host {
            focus: cx.focus_handle(),
            editor: None,
        });
        cx.update(|window, cx| {
            let focus = host.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.update(|window, cx| {
            host.update(cx, |host, cx| {
                host.editor = Some(cx.new(|cx| NoteEditor::new(kinds(), None, "", window, cx)));
                let focus = host.focus.clone();
                window.focus(&focus, cx);
                cx.notify();
            });
        });
        cx.simulate_keystrokes("a b");
        let editor = host.read_with(cx, |h, _| h.editor.clone().unwrap());
        assert_eq!(editor.read_with(cx, |e, cx| e.text(cx)), "ab");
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
    fn the_follow_up_editor_saves_only_a_text(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (editor, cx) =
            cx.add_window_view(|window, cx| NoteEditor::follow_up("again", window, cx));
        let seen: Seen = Rc::default();
        let log = seen.clone();
        cx.update(|_, cx| {
            cx.subscribe(&editor, move |_, event: &NoteEditorEvent, _| {
                log.borrow_mut().push(event.clone())
            })
            .detach();
        });
        editor.update(cx, |e, cx| e.save(cx));
        assert_eq!(
            *seen.borrow(),
            [NoteEditorEvent::Save {
                kind: String::new(),
                text: "again".into()
            }]
        );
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
