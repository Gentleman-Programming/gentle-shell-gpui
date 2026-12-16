//! The find bar a view opens with the find chord: a query field, the match
//! count and previous / next / close buttons. The view owns the matching;
//! the bar reports what the person asks for as [`FindEvent`]s and shows the
//! count the view gives back with [`FindBar::set_count`].

use gentle_core::find::Cursor;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::*;

use crate::shared::button::ActionButton;
use crate::shared::language;
use crate::shared::ui;

/// The bar's key context: Escape closes it.
pub const CONTEXT: &str = "FindBar";

actions!(
    find_bar,
    [
        /// Open the focused view's find bar (bound per view in `app`).
        FindInView,
        CloseFind
    ]
);

/// Escape closes the bar while its field has focus.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CloseFind, Some(CONTEXT))]);
}

/// What the person asked for in the bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindEvent {
    /// The query changed: find it again and go to the first match.
    Query(String),
    Next,
    Previous,
    Close,
}

pub struct FindBar {
    input: Entity<InputState>,
    /// The query last reported as [`FindEvent::Query`].
    query: String,
    cursor: Cursor,
    _input: Subscription,
}

impl EventEmitter<FindEvent> for FindBar {}

impl FindBar {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "find.placeholder"))
        });
        let subscription = cx.subscribe(&input, |this, input, event, cx| match event {
            // Enter also reaches the field as a newline it drops, which
            // reports a change with the same text: only a new query counts.
            InputEvent::Change => {
                let query = input.read(cx).value().to_string();
                if query != this.query {
                    this.query = query.clone();
                    cx.emit(FindEvent::Query(query));
                }
            }
            InputEvent::PressEnter { shift: true, .. } => this.previous(cx),
            InputEvent::PressEnter { .. } => this.next(cx),
            _ => {}
        });
        Self {
            input,
            query: String::new(),
            cursor: Cursor::default(),
            _input: subscription,
        }
    }

    /// Focus the field with its query selected, so typing replaces it.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    pub fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Show where the view's current match is among its matches.
    pub fn set_count(&mut self, cursor: Cursor, cx: &mut Context<Self>) {
        self.cursor = cursor;
        cx.notify();
    }

    fn next(&mut self, cx: &mut Context<Self>) {
        cx.emit(FindEvent::Next);
    }

    fn previous(&mut self, cx: &mut Context<Self>) {
        cx.emit(FindEvent::Previous);
    }

    fn count_text(&self, cx: &App) -> Option<String> {
        if self.query(cx).is_empty() {
            return None;
        }
        Some(match self.cursor.index() {
            Some(index) => language::text(cx, "find.count")
                .replacen("{}", &(index + 1).to_string(), 1)
                .replacen("{}", &self.cursor.count.to_string(), 1),
            None => language::text(cx, "find.no_results"),
        })
    }
}

impl Render for FindBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_matches = self.cursor.count > 0;
        let button = |id: &'static str, icon: IconName, tip: String| {
            ActionButton::new(id)
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .tooltip(tip)
        };
        h_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(|_, _: &CloseFind, _, cx| cx.emit(FindEvent::Close)))
            .debug_selector(|| "find-bar".into())
            .gap_1()
            .child(
                ui::field()
                    .flex_1()
                    .min_w_0()
                    .child(Icon::new(IconName::Search).xsmall().text_color(ui::faint()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.input).appearance(false).small()),
                    )
                    .children(self.count_text(cx).map(|text| {
                        div()
                            .debug_selector(|| "find-count".into())
                            .flex_none()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(ui::faint())
                            .child(text)
                    })),
            )
            .child(
                button(
                    "find-previous",
                    IconName::ChevronUp,
                    language::text(cx, "find.previous"),
                )
                .debug_selector(|| "find-previous".into())
                .disabled(!has_matches)
                .on_click(cx.listener(|this, _, _, cx| this.previous(cx))),
            )
            .child(
                button(
                    "find-next",
                    IconName::ChevronDown,
                    language::text(cx, "find.next"),
                )
                .debug_selector(|| "find-next".into())
                .disabled(!has_matches)
                .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
            )
            .child(
                button(
                    "find-close",
                    IconName::Close,
                    language::text(cx, "find.close"),
                )
                .debug_selector(|| "find-close".into())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(FindEvent::Close))),
            )
    }
}
