//! Typing practice (AiberTyper's rules, `gentle_core::typer`) as a floating
//! panel: the typing view, the collection picker, the results and the stats
//! screen. The workspace shows and hides it (`workspace/floating_typer.rs`).
//!
//! The view is its own entity, so a keystroke notifies it and not the
//! workspace, and it asks for frames only while something moves: the 2 Hz
//! tick of a started round, the 80 ms slides, the results' one-shot show.

mod charts;
mod parts;
mod picker;
mod results;
mod stats;
mod store;
mod typing;

#[cfg(test)]
mod tests;

use std::ops::Range;
use std::time::{Duration, Instant};

use gentle_core::typer::{PanelKey, PanelModifiers, Session};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::language;
use store::{ImportError, Store};

/// The panel's key context: Tab and Shift+Tab are its own here, not the Root's focus traversal.
const CONTEXT: &str = "Typer";

/// How often the live stats and the ghost move while a round runs.
const TICK: Duration = Duration::from_millis(500);

/// Unbinds the Root's Tab and Shift+Tab and the app's Configuration key inside the panel, so they reach its
/// key handler.
pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys(
        ["tab", "shift-tab", "cmd-,", "ctrl-,"]
            .map(|keys| KeyBinding::new(keys, NoAction, Some(CONTEXT))),
    );
}

pub(crate) enum TyperEvent {
    /// Esc or Close: the workspace hides the panel.
    Hide,
}

/// Where the caret and the progress fill are drawn.
#[derive(Clone, Copy, PartialEq, Default)]
struct Place {
    line: usize,
    column: usize,
    progress: f32,
}

pub(crate) struct TyperView {
    session: Session,
    store: Store,
    focus: FocusHandle,
    /// The round's text as typed so far; starts over with each round.
    typed: String,
    round_number: usize,
    /// Text an input method is still composing: shown nowhere, never part of the round.
    marked: Option<String>,
    visible: bool,
    /// The 2 Hz timer; None whenever nothing on the panel moves with time.
    tick: Option<Task<()>>,
    /// The card's width as last drawn; 0 before the first draw.
    width: Pixels,
    /// The caret and the fill slide from `from` to `place`, starting at `moved`.
    from: Place,
    place: Place,
    moved: Instant,
    moves: usize,
    /// When the results appeared: their animations play once from here.
    finished: Option<Instant>,
    /// Why the last import failed, shown in the picker and in the collections list.
    import_note: Option<String>,
    /// The stats screen, while it is open in place of the round.
    stats: Option<stats::Stats>,
}

impl EventEmitter<TyperEvent> for TyperView {}

impl Focusable for TyperView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Unix seconds.
fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0., |since| since.as_secs_f64())
}

/// The user's calendar day of a Unix time, for streaks and the daily goal.
fn day_of(secs: i64) -> i64 {
    gentle_core::git::activity::local_day(secs, crate::features::usage::local_offset_secs())
}

/// Draws in 0..1 from a xorshift seeded by the clock.
fn random() -> Box<dyn FnMut() -> f64> {
    let mut state = (now() * 1e6) as u64 | 1;
    Box::new(move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f64 / (1u64 << 53) as f64
    })
}

impl TyperView {
    /// Reads the typer's files: called on the first open, never before.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::with_store(Store::new(), cx)
    }

    fn with_store(store: Store, cx: &mut Context<Self>) -> Self {
        let session = store.session(&|key| language::text(cx, key), random());
        Self {
            round_number: session.round_number(),
            session,
            store,
            focus: cx.focus_handle(),
            typed: String::new(),
            marked: None,
            visible: false,
            tick: None,
            width: px(0.),
            from: Place::default(),
            place: Place::default(),
            moved: Instant::now(),
            moves: 0,
            finished: None,
            import_note: None,
            stats: None,
        }
    }

    #[cfg(test)]
    fn at(root: std::path::PathBuf, cx: &mut Context<Self>) -> Self {
        Self::with_store(Store::at(root), cx)
    }

    #[cfg(test)]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Whether the 2 Hz timer is alive.
    #[cfg(test)]
    pub fn ticking(&self) -> bool {
        self.tick.is_some()
    }

    /// The workspace shows or hides the panel; hidden, nothing runs.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.visible = visible;
        self.marked = None;
        if visible && self.stats.is_some() {
            // Shown again, maybe on another day.
            self.refresh_stats();
        }
        self.changed(cx);
    }

    /// After anything changed: starts the typed text over on a new round, keeps the timer only while a started
    /// round is on screen, and draws.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if self.round_number != self.session.round_number() {
            self.round_number = self.session.round_number();
            self.typed.clear();
            self.marked = None;
            self.finished = None;
            // A new text: the caret jumps to its start.
            self.place = Place::default();
            self.from = self.place;
        }
        let moving = self.visible
            && self.stats.is_none()
            && !self.session.picking()
            && self.session.result().is_none()
            && self.session.round().elapsed(now()).is_some();
        if !moving {
            self.tick = None;
        } else if self.tick.is_none() {
            self.tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }

    fn name(cx: &App) -> impl Fn(&'static str) -> String + '_ {
        |key| language::text(cx, key)
    }

    /// Confirmed text from the keyboard or an input method.
    fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.marked = None;
        if self.stats.is_some() {
            return;
        }
        if self.session.picking() {
            self.session.type_in_picker(text);
        } else if self.session.result().is_none() {
            self.typed.extend(text.chars().filter(|c| !c.is_control()));
            self.type_text(cx);
        }
        self.changed(cx);
    }

    fn type_text(&mut self, cx: &mut Context<Self>) {
        if self
            .store
            .type_text(&mut self.session, &self.typed, now(), &day_of)
        {
            self.finished = Some(Instant::now());
        }
        // The round keeps at most its own length.
        self.typed = self.session.round().typed().iter().collect();
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = PanelModifiers {
            control: keystroke.modifiers.control,
            shift: keystroke.modifiers.shift,
            platform: keystroke.modifiers.platform,
        };
        let key = PanelKey::new(
            &keystroke.key,
            keystroke.key_char.as_deref(),
            modifiers,
            self.session.picking(),
        );
        if self.stats.is_some() {
            // The stats screen takes no text: Esc and its own key leave it, the rest does nothing.
            cx.stop_propagation();
            if matches!(key, PanelKey::Hide | PanelKey::Settings) {
                self.close_stats(cx);
            }
            return;
        }
        // Text, composed or not, arrives through the input handler; these keys go on to it.
        let text = match &key {
            PanelKey::Pass => keystroke.key != "backspace",
            PanelKey::Filter(_) => true,
            // A dead key in the picker types nothing by itself.
            PanelKey::Ignore => {
                self.session.picking()
                    && keystroke.key_char.is_none()
                    && !modifiers.control
                    && !modifiers.platform
            }
            _ => false,
        };
        if text {
            return;
        }
        cx.stop_propagation();
        self.marked = None;
        match key {
            PanelKey::Pass => {
                // Backspace.
                if self.session.result().is_none() && self.typed.pop().is_some() {
                    self.type_text(cx);
                }
            }
            PanelKey::Ignore | PanelKey::Filter(_) => {}
            PanelKey::Settings => self.open_stats(cx),
            PanelKey::Hide => cx.emit(TyperEvent::Hide),
            PanelKey::OpenPicker => self.open_picker(cx),
            PanelKey::ToggleLanguage => self.toggle_language(cx),
            PanelKey::NewRound => self.session.new_round(),
            PanelKey::ClosePicker => self.session.close_picker(),
            PanelKey::Choose => self.choose(None, cx),
            PanelKey::Delete => self.session.delete_in_picker(),
            PanelKey::Favorite => {
                self.session.toggle_favorite_picked();
                self.store.save_settings(&self.session);
            }
            PanelKey::ImportCollections => self.import(window, cx),
            PanelKey::Move(step) => self.session.move_picker(step),
        }
        self.changed(cx);
    }

    fn open_picker(&mut self, cx: &mut Context<Self>) {
        self.import_note = None;
        self.store
            .reload_collections(&mut self.session, &Self::name(cx));
        self.session.open_picker();
        self.changed(cx);
    }

    fn toggle_language(&mut self, cx: &mut Context<Self>) {
        self.session.toggle_language();
        self.store.save_settings(&self.session);
        self.changed(cx);
    }

    fn new_round(&mut self, cx: &mut Context<Self>) {
        self.session.new_round();
        self.changed(cx);
    }

    /// Chooses the picker's row `index`, or the selected one.
    fn choose(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        self.session
            .choose_match(index.unwrap_or(self.session.selection()));
        self.store.save_settings(&self.session);
        self.changed(cx);
    }

    /// Asks for collection files, copies the valid ones in and switches to the last one imported.
    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(language::text(cx, "typer.picker.import_prompt").into()),
        });
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let results = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| (store.import(&path), path))
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.after_import(results, window, cx)
            });
        })
        .detach();
    }

    /// What follows the file dialog: the imported collections, and the keyboard back.
    fn after_import(
        &mut self,
        results: Vec<(Result<String, ImportError>, std::path::PathBuf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.imported(results, cx);
        // The system's file dialog took the keyboard; a panel hidden meanwhile must not take it back.
        if self.visible {
            self.focus.focus(window, cx);
        }
    }

    fn imported(
        &mut self,
        results: Vec<(Result<String, ImportError>, std::path::PathBuf)>,
        cx: &mut Context<Self>,
    ) {
        let name = Self::name(cx);
        let mut last = None;
        self.import_note = None;
        for (result, path) in results {
            let why = match result {
                Ok(id) => {
                    last = Some(id);
                    continue;
                }
                Err(ImportError::Invalid(message)) => message.render(&name),
                Err(ImportError::System(why)) => why,
            };
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            self.import_note = Some(
                name("typer.picker.import_failed")
                    .replacen("{}", &file, 1)
                    .replacen("{}", &why, 1),
            );
        }
        self.store.reload_collections(&mut self.session, &name);
        let imported = last.and_then(|id| {
            self.session
                .collections()
                .iter()
                .find(|collection| collection.id == id)
                .cloned()
        });
        if let Some(collection) = imported {
            self.session.choose(collection);
            self.store.save_settings(&self.session);
        }
        drop(name);
        self.changed(cx);
    }

    /// The width of the card's content with `padding` (px at 100 %) on each side.
    fn content_width(&self, padding: f32, window: &Window) -> Pixels {
        let rem = window.rem_size();
        // Before the first draw measures it: the card is 40 rem, or the window when that is narrower.
        let card = if self.width > px(0.) {
            self.width
        } else {
            window.viewport_size().width.min(rems(40.).to_pixels(rem))
        };
        (card - rems(2. * padding / 16.).to_pixels(rem)).max(px(0.))
    }

    /// Records the card's real width, which the hand-wrapped text and the narrow layouts follow.
    fn measure(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity().downgrade();
        let known = self.width;
        canvas(
            move |bounds, _, cx| {
                let width = bounds.size.width;
                if width != known {
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.width = width;
                            cx.notify();
                        });
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

impl EntityInputHandler for TyperView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.as_ref().map_or(0, |m| m.encode_utf16().count());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert(text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        // A composition draws nothing here, so there is nothing to redraw.
        self.marked = (!new_text.is_empty()).then(|| new_text.to_string());
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // shortcut: an input method's candidate window opens at the card, not at the caret; place it there if CJK input ever matters.
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for TyperView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stats = self.stats.is_some();
        let screen = if stats {
            self.render_stats(window, cx).into_any_element()
        } else if self.session.picking() {
            self.render_picker(cx).into_any_element()
        } else if let Some(result) = self.session.result() {
            self.render_results(result, window, cx).into_any_element()
        } else {
            self.render_typing(window, cx).into_any_element()
        };
        let focus = self.focus.clone();
        let entity = cx.entity();
        div()
            .id("typer")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .relative()
            .w_full()
            .min_h_0()
            .overflow_y_scroll()
            // The stats screen has the reference window's height, less in a shorter window: its tab scrolls.
            .when(stats, |card| card.flex().flex_col().h(parts::pt(560.)))
            .text_color(crate::shared::ui::fg())
            .child(self.measure(cx))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(screen)
    }
}
