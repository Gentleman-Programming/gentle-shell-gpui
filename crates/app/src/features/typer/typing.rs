//! The typing view: the round's text around the cursor, the quote's source,
//! the live score over the progress bar, the key hints and the round buttons.

use std::ops::Range;
use std::time::{Duration, Instant};

use gentle_core::typer::{Lang, Mark, line_window, mark_runs, wrap_lines};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::parts::{action_button, key_hint, on_accent, pill, pt, stat_cell};
use super::{Place, TyperEvent, TyperView, now};
use crate::shared::{language, ui};

/// The typed text's size, in points.
const TEXT_SIZE: f32 = 23.;
/// The card's padding, in points.
const PADDING: f32 = 28.;
/// How long the caret and the progress fill take to reach a new place.
const SLIDE: Duration = Duration::from_millis(80);

impl TyperView {
    pub(super) fn render_typing(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let round = self.session.round();
        let (target, typed) = (round.target(), round.typed());

        // The text is wrapped by hand, to draw only the lines around the cursor: count the characters of the
        // user's mono font that fit the column as it is on screen.
        let size = ui::code_rems(TEXT_SIZE).to_pixels(window.rem_size());
        let text_system = window.text_system();
        let advance = text_system
            .em_advance(text_system.resolve_font(&font(ui::mono())), size)
            .unwrap_or(size * 0.6);
        let column = self.content_width(PADDING, window);
        let per_line = (((column - px(2.)) / advance).floor() as usize).max(10);
        let lines = wrap_lines(target, per_line);
        let shown = line_window(&lines, typed.len(), 3);

        let progress = if target.is_empty() {
            0.
        } else {
            typed.len() as f32 / target.len() as f32
        };
        let line = lines
            .iter()
            .rposition(|line| line.start <= typed.len())
            .unwrap_or(0);
        let place = Place {
            line,
            column: typed.len() - lines.get(line).map_or(0, |line| line.start),
            progress,
        };
        if place != self.place {
            self.from = self.place;
            self.place = place;
            self.moved = Instant::now();
            self.moves += 1;
        }
        // A slide in progress asks for its own frames; a later draw of a finished one shows it where it ended.
        let sliding = !cx.reduce_motion() && self.moved.elapsed() < SLIDE;
        let from = if sliding { self.from } else { place };
        let slide = (sliding, self.moves);
        let smooth = self.session.smooth_caret;

        let text_line = |index: usize, dimmed: bool| {
            let caret = (smooth && !dimmed && index == place.line).then(|| {
                // A caret that changed line jumps: each line draws its own.
                let start = if from.line == place.line {
                    from.column
                } else {
                    place.column
                };
                slid(
                    "typer-caret",
                    slide,
                    start as f32,
                    place.column as f32,
                    move |caret, column| caret.left(advance * column),
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(advance)
                        .rounded(px(3.))
                        .bg(ui::accent()),
                )
            });
            let runs = mark_runs(target, typed, lines[index].clone());
            h_flex()
                .relative()
                .flex_none()
                .font_family(ui::mono())
                .text_size(ui::code_rems(TEXT_SIZE))
                .line_height(relative(1.3))
                .whitespace_nowrap()
                // GPUI has no blur: the lines out of focus are only dimmed.
                .when(dimmed, |line| line.opacity(0.45))
                .when(index == place.line, |line| {
                    line.debug_selector(|| "typer-line".into())
                })
                .children(caret)
                .children(
                    runs.into_iter()
                        .map(|(range, mark)| run(target, range, mark, !smooth, advance)),
                )
        };

        let live = round.live(now());
        let ghost = self.session.ghost(now());
        let source = round.source().map(|source| format!("— {source}"));
        let lang = self.session.lang();
        let collection = format!("{} ▾", self.session.collection().name);

        div()
            .debug_selector(|| "typer-typing".into())
            .flex()
            .flex_col()
            .gap(pt(20.))
            .p(pt(PADDING))
            .child(
                h_flex()
                    .justify_end()
                    .gap(pt(10.))
                    .child(
                        pill("typer-collection", collection, true)
                            .debug_selector(|| "typer-collection".into())
                            .on_click(cx.listener(|this, _, _, cx| this.open_picker(cx))),
                    )
                    .children([Lang::Es, Lang::En].map(|option| {
                        let id = if option == Lang::Es {
                            "typer-lang-es"
                        } else {
                            "typer-lang-en"
                        };
                        pill(id, option.label().into(), option == lang)
                            .flex_none()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                // The selected language is where you already are.
                                if this.session.lang() != option {
                                    this.toggle_language(cx);
                                }
                            }))
                    }))
                    .child({
                        let tooltip = format!(
                            "{} ({})",
                            language::text(cx, "typer.stats.open"),
                            ui::shortcut(",")
                        );
                        div()
                            .id("typer-gear")
                            .debug_selector(|| "typer-gear".into())
                            .flex_none()
                            .cursor_pointer()
                            .text_color(ui::muted())
                            .hover(|style| style.text_color(ui::accent()))
                            .child(Icon::new(IconName::Settings).size(pt(14.)))
                            .tooltip(move |window, cx| {
                                ui::tooltip(tooltip.clone()).build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.open_stats(cx)))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(pt(8.))
                    .overflow_hidden()
                    .children(shown.before.map(|index| text_line(index, true)))
                    .children(shown.focus.clone().map(|index| text_line(index, false)))
                    .children(shown.after.map(|index| text_line(index, true))),
            )
            .children(source.map(|source| {
                div()
                    .text_size(pt(12.))
                    .text_color(ui::muted())
                    .child(source)
            }))
            .child(
                h_flex()
                    .items_end()
                    .gap(pt(28.))
                    .child(stat_cell(
                        live.map_or("—".into(), |(wpm, _)| format!("{}", wpm.round() as i64)),
                        language::text(cx, "typer.wpm"),
                        ui::accent(),
                        28.,
                    ))
                    .child(stat_cell(
                        live.map_or("—".into(), |(_, accuracy)| {
                            format!("{}%", (accuracy * 100.).round() as i64)
                        }),
                        language::text(cx, "typer.accuracy"),
                        ui::accent(),
                        28.,
                    )),
            )
            .child(
                div()
                    .debug_selector(|| "typer-progress".into())
                    .relative()
                    .h(px(4.))
                    .rounded_full()
                    .bg(ui::border())
                    .child(slid(
                        "typer-fill",
                        slide,
                        from.progress,
                        progress,
                        |fill, progress| fill.w(relative(progress)),
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .rounded_full()
                            .bg(linear_gradient(
                                90.,
                                linear_color_stop(ui::accent(), 0.),
                                linear_color_stop(ui::danger(), 1.),
                            ))
                            // An empty fill has nothing to glow.
                            .when(progress > 0., |fill| {
                                fill.shadow(vec![BoxShadow {
                                    color: ui::danger().opacity(0.8),
                                    offset: point(px(0.), px(0.)),
                                    blur_radius: px(6.),
                                    spread_radius: px(0.),
                                    inset: false,
                                }])
                            }),
                    ))
                    // The ghost steps on the 2 Hz tick: a slide would redraw at frame rate for the whole round.
                    .children(ghost.map(|ghost| {
                        div()
                            .absolute()
                            .left(relative(ghost as f32))
                            .top(px(-4.))
                            .w(px(2.))
                            .h(px(12.))
                            .ml(px(-2. * ghost as f32))
                            .rounded(px(1.))
                            .bg(ui::fg().opacity(0.5))
                    })),
            )
            .child(
                h_flex()
                    .gap(pt(10.))
                    .child(
                        // Hints yield before the buttons: the ones that do not fit wrap out of sight, whole.
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .h(pt(20.))
                            .flex_wrap()
                            .overflow_hidden()
                            .gap_x(pt(16.))
                            .child(key_hint("Tab", language::text(cx, "typer.hint.language")))
                            .child(key_hint(
                                "Shift+Tab",
                                language::text(cx, "typer.hint.collection"),
                            )),
                    )
                    .child(self.round_actions(cx)),
            )
    }

    /// The mouse's Enter and Esc; each button shows its key. Too narrow for both in a row, they stack: neither
    /// is ever cut.
    pub(super) fn round_actions(&self, cx: &Context<Self>) -> Div {
        h_flex()
            .max_w_full()
            .flex_wrap()
            .justify_end()
            .gap(pt(10.))
            .child(
                action_button(
                    "typer-again",
                    language::text(cx, "typer.another_round"),
                    Some("Enter"),
                    true,
                )
                .debug_selector(|| "typer-again".into())
                .on_click(cx.listener(|this, _, _, cx| this.new_round(cx))),
            )
            .child(
                action_button(
                    "typer-close",
                    language::text(cx, "typer.close"),
                    Some("Esc"),
                    false,
                )
                .debug_selector(|| "typer-close".into())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(TyperEvent::Hide))),
            )
    }
}

/// `element` placed by `place(element, value)`: at `to`, sliding there from `from` when `slide` says one is running
/// (its counter restarts the slide on each move).
fn slid(
    id: &'static str,
    (sliding, moves): (bool, usize),
    from: f32,
    to: f32,
    place: impl Fn(Div, f32) -> Div + 'static,
    element: Div,
) -> AnyElement {
    if !sliding || from == to {
        return place(element, to).into_any_element();
    }
    element
        .with_animation(
            ElementId::NamedInteger(id.into(), moves as u64),
            Animation::new(SLIDE).with_easing(ease_out_quint()),
            move |element, t| place(element, from + (to - from) * t),
        )
        .into_any_element()
}

/// Characters of the round drawn alike, exactly as wide as their cells so the caret lines up with them.
fn run(
    target: &[char],
    range: Range<usize>,
    mark: Mark,
    block_cursor: bool,
    advance: Pixels,
) -> Div {
    let text: String = target[range.clone()].iter().collect();
    div()
        .flex_none()
        .w(advance * range.len() as f32)
        .map(|run| match mark {
            Mark::Correct => run.text_color(ui::fg()),
            Mark::Wrong => run.text_color(ui::danger()).bg(ui::danger().opacity(0.2)),
            Mark::Cursor => run
                .text_color(on_accent())
                .when(block_cursor, |run| run.rounded(px(3.)).bg(ui::accent())),
            Mark::Pending => run.text_color(ui::muted().opacity(0.5)),
        })
        .child(text)
}
