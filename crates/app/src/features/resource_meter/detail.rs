//! The detail: both figures with their last minutes, and who takes them.

use gentle_core::resource_meter as model;
use gpui_kit::assets::IconName;
use gpui_kit::component::popover::PopoverState;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::bar::{Figures, Shown, tone};
use super::{NamedRow, ResourceMeter, Whose, set, set_open, setting, window};
use crate::shared::button::ActionButton;
use crate::shared::ui::ScrollArea as _;
use crate::shared::{language, ui};

/// The rows show this tall at most under the bar, and scroll (px at 100 %).
const ROWS: f32 = 300.;
/// How wide a row's figures are (px at 100 %).
const CPU: f32 = 46.;
const MEMORY: f32 = 58.;
/// The lines' height (px at 100 %), and the least share the top of the CPU's
/// is, so an idle app draws a low line and not a mountain.
const LINE: f32 = 26.;
const LEAST_TOP: f32 = 10.;

pub(super) struct Detail {
    meter: Entity<ResourceMeter>,
    /// The popover it is in; none in its own window.
    pub popover: Option<WeakEntity<PopoverState>>,
    _follow: Subscription,
}

impl Detail {
    pub fn new(meter: &Entity<ResourceMeter>, cx: &mut Context<Self>) -> Self {
        Self {
            meter: meter.clone(),
            popover: None,
            _follow: cx.observe(meter, |_, _, cx| cx.notify()),
        }
    }

    /// Close the popover it is in, which gives the keyboard back.
    fn close(&self, window: &mut Window, cx: &mut App) {
        if let Some(popover) = &self.popover {
            let _ = popover.update(cx, |popover, cx| popover.dismiss(window, cx));
            set_open(false, window, cx);
        }
    }

    fn figure(
        &self,
        selector: &'static str,
        name: String,
        shown: Option<Shown>,
        of: String,
        line: Vec<(f32, f32)>,
    ) -> impl IntoElement {
        let (text, color) = shown.map_or(("–".into(), None), |shown| {
            (shown.text, tone(shown.level))
        });
        v_flex()
            .debug_selector(move || selector.into())
            .flex_1()
            .min_w_0()
            .px(rems(11. / 16.))
            .py(rems(9. / 16.))
            .rounded_lg()
            .bg(ui::well())
            .child(quiet(name))
            .child(
                div()
                    .text_size(rems(20. / 16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color.unwrap_or_else(ui::fg))
                    .truncate()
                    .child(text),
            )
            .child(quiet(of))
            .child(
                div()
                    .mt(rems(5. / 16.))
                    .h(rems(LINE / 16.))
                    .child(last_minutes(line)),
            )
    }

    fn row(&self, at: usize, row: &NamedRow, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (name, about) = row.whose.names(cx);
        let point = language::text(cx, "meter.decimal");
        let cpu = model::percent_of_row(row.cpu, &language::text(cx, "meter.percent"), &point);
        let memory = model::memory(row.memory, &point);
        let says = language::text(cx, "meter.says.row")
            .replace("{name}", &format!("{name} · {about}"))
            .replace("{cpu}", &cpu)
            .replace("{memory}", &memory);
        let label = format!("{name} · {about}");
        let quiet = HighlightStyle {
            color: Some(ui::muted()),
            ..Default::default()
        };
        let label =
            StyledText::new(label.clone()).with_highlights([(name.len()..label.len(), quiet)]);
        let key = match &row.whose {
            Whose::Place(place) => Some(place.key.clone()),
            _ => None,
        };
        // The heaviest one's figures stand out.
        let color = if at == 0 { ui::fg() } else { ui::muted() };
        let figure = |width: f32, text: String| {
            div()
                .w(rems(width / 16.))
                .flex_none()
                .text_right()
                .whitespace_nowrap()
                .font_family(ui::mono())
                .text_size(ui::code_rems(12.))
                .text_color(color)
                .child(text)
        };
        let tip = says.clone();
        h_flex()
            .id(("resource-meter-row", at))
            .debug_selector(move || format!("resource-meter-row-{at}"))
            .aria_label(says)
            .w_full()
            .min_w_0()
            .gap_2()
            .px_2()
            .py(rems(5. / 16.))
            .rounded_lg()
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .text_size(rems(13. / 16.))
            .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(figure(CPU, cpu))
            .child(figure(MEMORY, memory))
            .when_some(key, |row, key| {
                row.role(Role::Button)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|row| row.border_color(ui::petal()))
                    .cursor_pointer()
                    .hover(|row| row.bg(ui::surface_hover()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close(window, cx);
                        let meter = this.meter.clone();
                        meter.update(cx, |meter, cx| meter.go_to(key.clone(), window, cx));
                    }))
            })
            .test_support()
    }
}

fn quiet(text: String) -> Div {
    div()
        .text_size(rems(12. / 16.))
        .text_color(ui::muted())
        .truncate()
        .child(text)
}

/// The line of the last minutes: each point's place (0 to 1, the last one at
/// the right) and its height (0 to 1). Only drawing: the figure over it says
/// where it ends.
fn last_minutes(line: Vec<(f32, f32)>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let at = |(x, y): (f32, f32)| {
                bounds.origin
                    + point(
                        bounds.size.width * x,
                        bounds.size.height * (1. - y.clamp(0., 1.)),
                    )
            };
            let Some((first, rest)) = line.split_first().filter(|(_, rest)| !rest.is_empty())
            else {
                return;
            };
            let mut stroke = PathBuilder::stroke(px(1.5));
            stroke.move_to(at(*first));
            for next in rest {
                stroke.line_to(at(*next));
            }
            if let Ok(stroke) = stroke.build() {
                window.paint_path(stroke, ui::accent());
            }
        },
    )
    .size_full()
}

/// Heights from 0 to 1 for `points`, the highest near the top.
fn heights(points: impl Iterator<Item = (f32, f32)> + Clone, least: f32) -> Vec<(f32, f32)> {
    let top = points.clone().map(|(_, y)| y).fold(least, f32::max) * 1.15;
    points.map(|(x, y)| (x, y / top.max(1.))).collect()
}

impl Render for Detail {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let meter = self.meter.read(cx);
        let own_window = self.popover.is_none();
        let figures = Figures::whole(meter, cx);
        let computer = meter.now.as_ref().map(|now| now.computer);
        let cores = computer.map_or(String::new(), |computer| {
            language::text(cx, "meter.of_cores").replace("{}", &computer.cores.to_string())
        });
        let of_memory = computer.map_or(String::new(), |computer| {
            let whole = model::memory_whole(computer.memory, &language::text(cx, "meter.decimal"));
            language::text(cx, "meter.of_memory").replace("{}", &whole)
        });
        let cpu: Vec<_> = meter.history.cpu().collect();
        // In MB: a figure an f32 keeps whole.
        let memory: Vec<_> = meter
            .history
            .memory()
            .map(|(x, memory)| (x, (memory >> 20) as f32))
            .collect();
        let rows: Vec<_> = (meter.now.iter())
            .flat_map(|now| &now.rows)
            .enumerate()
            .map(|(at, row)| self.row(at, row, cx))
            .collect();
        let measuring = meter.now.is_none();
        let shown = setting(cx).show;
        v_flex()
            .w_full()
            .when(own_window, |detail| detail.size_full().min_h_0())
            .child(
                div()
                    .text_size(rems(13. / 16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::champagne())
                    .truncate()
                    .child(language::text(cx, "meter.title")),
            )
            .child(
                h_flex()
                    .items_stretch()
                    .gap(rems(12. / 16.))
                    .py(rems(10. / 16.))
                    .child(self.figure(
                        "resource-meter-detail-cpu",
                        language::text(cx, "meter.cpu"),
                        figures.cpu,
                        cores,
                        heights(cpu.into_iter(), LEAST_TOP),
                    ))
                    .child(self.figure(
                        "resource-meter-detail-memory",
                        language::text(cx, "meter.memory"),
                        figures.memory,
                        of_memory,
                        heights(memory.into_iter(), 0.),
                    )),
            )
            .when(measuring, |detail| {
                detail.child(quiet(language::text(cx, "meter.measuring")))
            })
            .child(
                v_flex()
                    .id("resource-meter-rows")
                    .w_full()
                    .map(|rows| match own_window {
                        true => rows.flex_1().min_h_0(),
                        false => rows.max_h(rems(ROWS / 16.)),
                    })
                    .children(rows)
                    .scroll_y(),
            )
            .child(
                h_flex()
                    .flex_none()
                    .flex_wrap()
                    .gap_2()
                    .mt(rems(10. / 16.))
                    .pt(rems(10. / 16.))
                    .border_t_1()
                    .border_color(ui::border())
                    .when(!own_window, |foot| {
                        foot.child(
                            ActionButton::new("resource-meter-window")
                                .debug_selector(|| "resource-meter-window".into())
                                .small()
                                .icon(Icon::new(IconName::PictureInPicture2))
                                .label(language::text(cx, "meter.open_window"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close(window, cx);
                                    window::open(&this.meter, window, cx);
                                })),
                        )
                    })
                    .when(shown, |foot| {
                        foot.child(
                            ActionButton::new("resource-meter-hide")
                                .debug_selector(|| "resource-meter-hide".into())
                                .small()
                                .label(language::text(cx, "meter.hide"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close(window, cx);
                                    set(setting(cx).turned(false), cx);
                                })),
                        )
                    }),
            )
    }
}
