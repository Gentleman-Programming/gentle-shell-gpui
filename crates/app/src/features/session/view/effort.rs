//! The effort (thinking level) control and its slider card.

use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::SessionView;
use crate::shared::ui;

pub(crate) fn shared_effort_button(current: &str, tiny: bool, enabled: bool) -> Button {
    Button::new("thinking").ghost().xsmall()
        .text_color(if enabled { ui::muted() } else { ui::faint() })
        .icon(Icon::new(effort_icon(current)))
        .tooltip(if enabled { format!("Effort: {current}. How long the model thinks") } else { "Reasoning effort unavailable on original agent".to_owned() })
        .when(!tiny, |b| b.label(current.to_owned()))
        .disabled(!enabled)
}

impl SessionView {
    /// Open the same effort card as the composer's thinking button.
    pub(crate) fn open_effort_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.models.current.as_ref().is_some_and(|m| m.reasoning)
            || self.models.thinking_levels.is_empty()
        {
            self.note(
                "The current model does not offer reasoning effort levels.".into(),
                cx,
            );
            return;
        }
        self.set_model_picker(false, window, cx);
        self.focus_composer(window, cx);
        self.usage.context_details_open = false;
        self.usage.session_details_expanded = false;
        self.live.effort_picker = true;
        cx.notify();
    }

    /// The effort (thinking level) control: the level's icon and name in
    /// the composer bar (the name drops only in a tiny pane, where the
    /// tooltip still says it). It opens a card with a slider in Gentle
    /// Shell's rose gradient, one stop per level the model accepts; click,
    /// drag or pick a label below it; or ←/→ (↓/↑) a level at a time, and
    /// Enter or Esc to close it.
    pub(super) fn render_effort_picker(
        &self,
        tiny: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let levels = self.models.thinking_levels.clone();
        let current = self.models.thinking.clone();
        let fraction = effort_fraction(&levels, &current);
        // Glide only right after a change: the card's elements are rebuilt
        // each time it opens, and a finished glide must not replay then.
        let from = match self.live.effort_moved_at {
            Some(at) if at.elapsed() < EFFORT_MOTION => self.live.effort_from,
            _ => fraction,
        };
        let moves = self.live.effort_moves;
        let weak = cx.entity().downgrade();
        let trigger = shared_effort_button(&current, tiny, true);
        let toggle = weak.clone();
        Popover::new("effort-popover")
            .anchor(Anchor::BottomLeft)
            .trigger(trigger)
            .open(self.live.effort_picker)
            .on_open_change(move |open, _, cx| {
                let _ = toggle.update(cx, |this, cx| {
                    this.live.effort_picker = *open;
                    if *open {
                        this.live.model_picker = false;
                        this.usage.context_details_open = false;
                        this.usage.session_details_expanded = false;
                    } else {
                        this.live.escape_closed = Some(Instant::now());
                    }
                    cx.notify();
                });
            })
            .w(rems(EFFORT_W / 16.))
            .appearance(false)
            .content(move |_, window, cx| {
                let weak = weak.clone();
                shared_effort_content(&levels, &current, from, moves, std::rc::Rc::new(move |level, _, cx| { let _ = weak.update(cx, |this,cx| this.set_thinking(level,cx)); }), window,cx)

            })
    }

    /// Set the thinking level from the effort card; the knob springs from
    /// where it was. Goes back if the backend refuses the level.
    fn set_thinking(&mut self, level: String, cx: &mut Context<Self>) {
        if self.models.thinking == level {
            return;
        }
        self.live.effort_from =
            effort_fraction(&self.models.thinking_levels, &self.models.thinking);
        self.live.effort_moved_at = Some(Instant::now());
        self.live.effort_moves += 1;
        let previous = std::mem::replace(&mut self.models.thinking, level.clone());
        cx.notify();
        self.request(
            serde_json::json!({"type": "set_thinking_level", "level": level}),
            cx,
            move |this, result, cx| {
                if this.report(result).is_none() {
                    this.models.thinking = previous;
                    cx.notify();
                } else {
                    cx.emit(crate::features::session::SessionEvent::Effort(
                        this.models.thinking.clone(),
                    ));
                }
            },
        );
    }
}

pub(crate) type EffortChoose = std::rc::Rc<dyn Fn(String, &mut Window, &mut App)>;

pub(crate) fn shared_effort_content(levels: &[String], current: &str, from: f32, moves: u64, choose: EffortChoose, window: &mut Window, cx: &mut Context<gpui_kit::component::popover::PopoverState>) -> AnyElement {
    let index = effort_index(levels,current);
    let fraction = effort_fraction(levels,current);
                let keys = ui::PopoverKeys::new("effort-keys", 0, window, cx);
                let step = {
                    let (levels, current, choose) = (levels.to_vec(), current.to_owned(), choose.clone());
                    move |up: bool, window: &mut Window, cx: &mut App| {
                        if let Some(level) = effort_step(&levels, &current, up) {
                            let level = level.to_string();
                            choose(level, window, cx);
                        }
                    }
                };
                let (title, detail) = effort_copy(current);
                let card = v_flex()
                    .p(rems(EFFORT_PAD / 16.))
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Icon::new(effort_icon(current))
                                    .small()
                                    .text_color(ui::petal()),
                            )
                            .child(ui::section_label("Effort"))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .font_family(ui::mono())
                                    .text_size(ui::code_rems(11.))
                                    .text_color(ui::muted())
                                    .child(current.to_owned()),
                            ),
                    )
                    .child(
                        v_flex()
                            .items_center()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(rems(17. / 16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ui::petal())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(rems(12. / 16.))
                                    .text_color(ui::muted())
                                    .child(detail),
                            ),
                    )
                    .child(effort_slider(
                        levels, current, fraction, from, moves, &choose,
                    ))
                    .child(effort_labels(levels, index, &choose));
                let card = keys.slider(card, step);
                ui::island(cx)
                    .w_full()
                    .child(ui::popover_in(ElementId::Name("effort-in".into()), card))
                    .into_any_element()
}
pub(crate) fn effort_motion_fraction(levels: &[String], current: &str) -> f32 { effort_fraction(levels,current) }
pub(crate) fn effort_motion_duration() -> Duration { EFFORT_MOTION }
pub(crate) fn effort_picker_width() -> f32 { EFFORT_W }

/// The effort card's width and padding.
const EFFORT_W: f32 = 320.;
const EFFORT_PAD: f32 = 16.;
/// The slider fills the card inside its padding and 1 px border.
const EFFORT_TRACK_W: f32 = EFFORT_W - 2. * EFFORT_PAD - 2.;
const EFFORT_TRACK_H: f32 = 40.;
/// Gap between the track's edge and the knob.
const EFFORT_INSET: f32 = 3.;
const EFFORT_KNOB: f32 = EFFORT_TRACK_H - 2. * EFFORT_INSET;
/// How far the knob's left edge travels from the lowest to the highest stop.
const EFFORT_SPAN: f32 = EFFORT_TRACK_W - 2. * EFFORT_INSET - EFFORT_KNOB;
/// Knob glide after a change.
const EFFORT_MOTION: Duration = Duration::from_millis(420);
/// Pixel sparkles in the slider's fill, after the rose's pixel art: x along
/// the track (0..=1), y and size in px, and a twinkle phase. The fill clips
/// them, so more show the higher the effort.
const EFFORT_SPARKLES: [(f32, f32, f32, f32); 16] = [
    (0.07, 13., 2., 0.10),
    (0.12, 25., 3., 0.55),
    (0.18, 9., 2., 0.80),
    (0.24, 21., 2., 0.30),
    (0.30, 14., 3., 0.65),
    (0.37, 27., 2., 0.05),
    (0.43, 8., 2., 0.45),
    (0.49, 18., 3., 0.90),
    (0.55, 28., 2., 0.20),
    (0.61, 11., 2., 0.70),
    (0.67, 22., 3., 0.35),
    (0.72, 7., 2., 0.85),
    (0.78, 16., 2., 0.15),
    (0.84, 26., 3., 0.60),
    (0.90, 12., 2., 0.40),
    (0.95, 20., 2., 0.95),
];

fn effort_index(levels: &[String], level: &str) -> usize {
    levels.iter().position(|l| l == level).unwrap_or(0)
}

/// The level an arrow moves to from `level`: one stop up or down, staying
/// at the ends. `None` when the model has no levels.
fn effort_step<'a>(levels: &'a [String], level: &str, up: bool) -> Option<&'a str> {
    let stops = vec![true; levels.len()];
    let at = Some(effort_index(levels, level));
    let to = if up {
        gentle_core::list_nav::next(at, &stops)
    } else {
        gentle_core::list_nav::prev(at, &stops)
    }?;
    levels.get(to).map(String::as_str)
}

/// Where `level` sits along the slider: 0 at the lowest stop, 1 at the
/// highest. Unknown levels sit at the start.
fn effort_fraction(levels: &[String], level: &str) -> f32 {
    if levels.len() < 2 {
        return 0.;
    }
    effort_index(levels, level) as f32 / (levels.len() - 1) as f32
}

/// The x of stop `index`'s center, where the knob's center rests.
fn effort_stop_x(index: usize, count: usize) -> f32 {
    let fraction = if count < 2 {
        0.
    } else {
        index as f32 / (count - 1) as f32
    };
    EFFORT_INSET + EFFORT_KNOB / 2. + EFFORT_SPAN * fraction
}

/// The fill reaches just past the knob at `fraction`.
fn effort_fill_w(fraction: f32) -> f32 {
    2. * EFFORT_INSET + EFFORT_KNOB + EFFORT_SPAN * fraction
}

/// The card's headline and what the level costs.
fn effort_copy(level: &str) -> (&'static str, &'static str) {
    match level {
        "off" => (
            "No thinking",
            "Answers right away: fastest, lightest on limits",
        ),
        "minimal" => ("A quick glance", "Barely thinks before answering"),
        "low" => ("Light thinking", "Quick reasoning for simple tasks"),
        "medium" => ("Balanced", "Thinks it through without dragging"),
        "high" => (
            "Deep thinking",
            "Better on hard problems; uses limits faster",
        ),
        "xhigh" => ("Extra deep", "Long reasoning; consumes usage limits faster"),
        "max" => (
            "All in",
            "Thinks as long as it takes; slowest and costliest",
        ),
        _ => ("Thinking", "How long the model reasons before answering"),
    }
}

fn effort_short(level: &str) -> &str {
    match level {
        "minimal" => "min",
        "medium" => "med",
        other => other,
    }
}

/// The wine the rose's pixels fade into: the start of the slider's gradient.
fn effort_deep() -> Hsla {
    let petal = ui::petal();
    hsla(petal.h, petal.s * 0.7, petal.l * 0.32, 1.)
}

/// Each level's mark, from resting to all-out. No brain: that is Engram's
/// memory mark, right next to this chip.
fn effort_icon(level: &str) -> IconName {
    match level {
        "off" => IconName::Moon,
        "minimal" => IconName::Feather,
        "low" => IconName::Leaf,
        "high" => IconName::Atom,
        "xhigh" => IconName::Zap,
        "max" => IconName::Flame,
        _ => IconName::Lightbulb,
    }
}

/// The slider: a pill whose rose fill glides with the knob, twinkling pixel
/// sparkles inside it, and one hit zone per stop (click or drag across).
fn effort_slider(
    levels: &[String],
    current: &str,
    fraction: f32,
    from: f32,
    moves: u64,
    choose: &EffortChoose,
) -> Div {
    let count = levels.len();
    let sparkle = {
        let petal = ui::petal();
        hsla(petal.h, 0.9, 0.93, 1.)
    };
    let glide = move |t: f32| from + (fraction - from) * ui::spring(t);
    let fill = div()
        .absolute()
        .left_0()
        .top_0()
        .bottom_0()
        .rounded_full()
        .overflow_hidden()
        .bg(linear_gradient(
            90.,
            linear_color_stop(effort_deep(), 0.),
            linear_color_stop(ui::petal(), 1.),
        ))
        .children(
            EFFORT_SPARKLES
                .iter()
                .enumerate()
                .map(|(i, &(x, y, size, phase))| {
                    div()
                        .absolute()
                        .left(rems((x * EFFORT_TRACK_W) / 16.))
                        .top(rems(y / 16.))
                        .size(px(size))
                        .bg(sparkle)
                        .with_animation(
                            ElementId::NamedInteger("effort-sparkle".into(), i as u64),
                            Animation::new(Duration::from_millis(1400 + (i as u64 % 5) * 260))
                                .repeat(),
                            move |el, t| {
                                let wave = 0.5 + 0.5 * (std::f32::consts::TAU * (t + phase)).sin();
                                el.opacity(0.15 + 0.85 * wave)
                            },
                        )
                }),
        )
        .with_animation(
            ElementId::NamedInteger("effort-fill".into(), moves),
            Animation::new(EFFORT_MOTION),
            move |el, t| el.w(rems(effort_fill_w(glide(t)) / 16.)),
        );
    let knob = div()
        .absolute()
        .top(rems(EFFORT_INSET / 16.))
        .size(rems(EFFORT_KNOB / 16.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(ui::fg())
        .shadow(vec![
            BoxShadow {
                color: ui::backdrop().opacity(0.4),
                offset: point(px(0.), px(2.)),
                blur_radius: px(6.),
                spread_radius: px(0.),
                inset: false,
            },
            BoxShadow {
                color: ui::petal().opacity(0.2 + 0.4 * fraction),
                offset: point(px(0.), px(0.)),
                blur_radius: px(18.),
                spread_radius: px(1.),
                inset: false,
            },
        ])
        .child(
            Icon::new(effort_icon(current))
                .xsmall()
                .text_color(effort_deep()),
        )
        .with_animation(
            ElementId::NamedInteger("effort-knob".into(), moves),
            Animation::new(EFFORT_MOTION),
            move |el, t| el.left(rems((EFFORT_INSET + EFFORT_SPAN * glide(t)) / 16.)),
        );
    let zones = levels.iter().enumerate().map(|(i, level)| {
        let left = if i == 0 {
            0.
        } else {
            (effort_stop_x(i - 1, count) + effort_stop_x(i, count)) / 2.
        };
        let right = if i + 1 == count {
            EFFORT_TRACK_W
        } else {
            (effort_stop_x(i, count) + effort_stop_x(i + 1, count)) / 2.
        };
        let (down, drag) = (choose.clone(), choose.clone());
        let (pick, over) = (level.clone(), level.clone());
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(rems(left / 16.))
            .w(rems((right - left) / 16.))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                down(pick.clone(), window, cx);
            })
            .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    drag(over.clone(), window, cx);
                }
            })
    });
    div()
        .relative()
        .w(rems(EFFORT_TRACK_W / 16.))
        .h(rems(EFFORT_TRACK_H / 16.))
        .rounded_full()
        .bg(ui::well())
        .child(fill)
        .child(knob)
        .children(zones)
}

/// Level names under their stops; the current one in the brand color.
fn effort_labels(levels: &[String], index: usize, choose: &EffortChoose) -> Div {
    let count = levels.len();
    div()
        .relative()
        .w(rems(EFFORT_TRACK_W / 16.))
        .h(rems(1.))
        .children(levels.iter().enumerate().map(|(i, level)| {
            let choose = choose.clone();
            let pick = level.clone();
            div()
                .id(("effort-label", i))
                .absolute()
                .top_0()
                .left(rems((effort_stop_x(i, count) - 22.) / 16.))
                .w(rems(44. / 16.))
                .flex()
                .justify_center()
                .font_family(ui::mono())
                .text_size(ui::code_rems(10.5))
                .cursor_pointer()
                .text_color(if i == index { ui::petal() } else { ui::faint() })
                .hover(|s| s.text_color(ui::fg()))
                .on_click(move |_, window, cx| {
                    choose(pick.clone(), window, cx);
                })
                .child(effort_short(level).to_string())
        }))
}

#[cfg(test)]
mod tests {
    use super::{
        EFFORT_INSET, EFFORT_KNOB, EFFORT_TRACK_W, effort_fill_w, effort_fraction, effort_step,
        effort_stop_x,
    };

    #[test]
    fn arrows_step_one_level_and_stop_at_the_ends() {
        let levels: Vec<String> = ["off", "low", "medium", "high"].map(String::from).to_vec();
        assert_eq!(effort_step(&levels, "low", true), Some("medium"));
        assert_eq!(effort_step(&levels, "low", false), Some("off"));
        // A slider doesn't wrap: the ends stay where they are.
        assert_eq!(effort_step(&levels, "high", true), Some("high"));
        assert_eq!(effort_step(&levels, "off", false), Some("off"));
        // A model without levels has nothing to step through.
        assert_eq!(effort_step(&[], "off", true), None);
    }

    #[test]
    fn effort_stops_span_the_track_and_unknown_levels_sit_at_the_start() {
        let levels: Vec<String> = ["off", "low", "medium", "high", "xhigh"]
            .map(String::from)
            .to_vec();
        assert_eq!(effort_fraction(&levels, "off"), 0.);
        assert_eq!(effort_fraction(&levels, "medium"), 0.5);
        assert_eq!(effort_fraction(&levels, "xhigh"), 1.);
        // A level the model doesn't list (e.g. after a model switch).
        assert_eq!(effort_fraction(&levels, "max"), 0.);
        // A model with one level has nowhere to slide.
        assert_eq!(effort_fraction(&levels[..1], "off"), 0.);
        // The knob's center rests inside the track at both ends.
        assert_eq!(effort_stop_x(0, 5), EFFORT_INSET + EFFORT_KNOB / 2.);
        assert_eq!(
            effort_stop_x(4, 5),
            EFFORT_TRACK_W - EFFORT_INSET - EFFORT_KNOB / 2.
        );
        // At the top the fill reaches the track's end, never past it.
        assert_eq!(effort_fill_w(1.), EFFORT_TRACK_W);
    }
}
