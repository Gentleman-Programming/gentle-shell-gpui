//! The results' drawings: the history bars, the round's speed curve and the
//! record's particle burst. Paint only; the bars take a click when asked to.

use std::f32::consts::TAU;
use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::parts::pt;
use crate::shared::ui;

/// What a click on a bar does with its index.
pub(super) type SelectBar = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// One bar per round, oldest first, `height` points tall, the `selected` one (the last when None) highlighted.
/// With `on_select` every column takes a click, the whole of it and not only its bar.
pub(super) fn wpm_bars(
    wpms: &[f64],
    height: f32,
    selected: Option<usize>,
    on_select: Option<SelectBar>,
) -> Div {
    let top = wpms.iter().copied().fold(0., f64::max);
    let low = wpms.iter().copied().fold(f64::INFINITY, f64::min) * 0.7;
    let highlighted = selected.unwrap_or(wpms.len().saturating_sub(1));
    h_flex()
        .items_end()
        .gap(px(5.))
        .h(pt(height))
        .children(wpms.iter().enumerate().map(|(index, wpm)| {
            let tall = if top > low {
                6. + (height - 6.) * ((wpm - low) / (top - low)) as f32
            } else {
                height
            };
            let group = SharedString::from(format!("typer-bar-{index}"));
            let bar = div().h(pt(tall)).rounded_t(px(3.)).map(|bar| {
                if index == highlighted {
                    bar.bg(linear_gradient(
                        180.,
                        linear_color_stop(ui::accent(), 0.),
                        linear_color_stop(ui::danger(), 1.),
                    ))
                } else {
                    bar.bg(ui::accent().opacity(0.3))
                        .group_hover(group.clone(), |style| style.bg(ui::accent().opacity(0.65)))
                }
            });
            let column = div()
                .id(("typer-bar", index))
                .flex()
                .flex_col()
                .justify_end()
                .flex_1()
                .max_w(pt(22.))
                .h_full()
                .child(bar);
            match on_select.clone() {
                Some(on_select) => column
                    .group(group)
                    .debug_selector(move || format!("typer-bar-{index}"))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| on_select(index, window, cx)),
                None => column,
            }
        }))
}

/// The round's speed per window: the line over its area, the dashed mean, the slowest window's dot and label
/// (`dip_label` has a `{}` for its second and one for its speed), and the round's ends (`seconds_label`, one `{}`).
pub(super) fn round_curve(
    speeds: Vec<f64>,
    seconds: f64,
    dip_label: String,
    seconds_label: String,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            if speeds.len() < 2 {
                return;
            }
            let rem = window.rem_size();
            let low = speeds.iter().copied().fold(f64::INFINITY, f64::min);
            let high = speeds.iter().copied().fold(0., f64::max);
            let mean = speeds.iter().sum::<f64>() / speeds.len() as f64;
            let dip = speeds.iter().position(|speed| *speed == low).unwrap_or(0);
            let last = (speeds.len() - 1) as f32;
            // The bottom 16 pt hold the labels; the plot spans the slowest to the fastest window.
            let (width, height) = (bounds.size.width, bounds.size.height);
            let plot = height - pt(16.).to_pixels(rem);
            let x = |index: usize| bounds.origin.x + width * (index as f32 / last);
            let y = |speed: f64| {
                let share = if high > low {
                    1. - ((speed - low) / (high - low)) as f32
                } else {
                    0.5
                };
                bounds.origin.y + px(2.) + (plot - px(2.)) * share
            };
            let floor = bounds.origin.y + plot;
            let points: Vec<Point<Pixels>> = speeds
                .iter()
                .enumerate()
                .map(|(index, speed)| point(x(index), y(*speed)))
                .collect();

            let mut area = PathBuilder::fill();
            let mut outline = points.clone();
            outline.push(point(bounds.origin.x + width, floor));
            outline.push(point(bounds.origin.x, floor));
            area.add_polygon(&outline, true);
            if let Ok(area) = area.build() {
                window.paint_path(
                    area,
                    linear_gradient(
                        180.,
                        linear_color_stop(ui::accent().opacity(0.32), 0.),
                        linear_color_stop(ui::accent().opacity(0.), 1.),
                    ),
                );
            }
            let mut dashes = PathBuilder::stroke(px(1.)).dash_array(&[px(3.), px(4.)]);
            dashes.move_to(point(bounds.origin.x, y(mean)));
            dashes.line_to(point(bounds.origin.x + width, y(mean)));
            if let Ok(dashes) = dashes.build() {
                window.paint_path(dashes, ui::border_strong());
            }
            let mut line = PathBuilder::stroke(px(2.));
            line.move_to(points[0]);
            for point in &points[1..] {
                line.line_to(*point);
            }
            if let Ok(line) = line.build() {
                window.paint_path(line, ui::accent());
            }
            let dot = points[dip];
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(dot.x - px(3.5), dot.y - px(3.5)),
                        size(px(7.), px(7.)),
                    ),
                    ui::danger(),
                )
                .corner_radii(px(3.5)),
            );

            let text_size = ui::code_rems(10.).to_pixels(rem);
            let line_height = text_size * 1.3;
            let text_system = window.text_system().clone();
            let shape = |text: String, color: Hsla| {
                let run = TextRun {
                    len: text.len(),
                    font: Font {
                        weight: FontWeight::MEDIUM,
                        ..font(ui::mono())
                    },
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                text_system.shape_line(text.into(), text_size, &[run], None)
            };
            // Points span the round, so a point's second is its share of the round's time.
            let dip_second = (dip as f64 / last as f64 * seconds).round() as i64;
            let dip_label = dip_label
                .replacen("{}", &dip_second.to_string(), 1)
                .replacen("{}", &(low.round() as i64).to_string(), 1);
            let seconds_label = |second: i64| seconds_label.replace("{}", &second.to_string());
            let dip_text = shape(dip_label, ui::danger());
            let first = shape(seconds_label(0), ui::muted());
            let end = shape(seconds_label(seconds.round() as i64), ui::muted());
            // The dip label stays inside the chart and hides an end label it would cover.
            let half = dip_text.width / 2.;
            let center = if width > dip_text.width {
                (dot.x - bounds.origin.x).clamp(half, width - half)
            } else {
                half
            };
            let top = bounds.origin.y + height - line_height;
            let mut draw = |line: &ShapedLine, left: Pixels| {
                let origin = point(bounds.origin.x + left, top);
                let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
            };
            draw(&dip_text, center - half);
            if center - half > first.width + px(6.) {
                draw(&first, px(0.));
            }
            if center + half < width - end.width - px(6.) {
                draw(&end, width - end.width);
            }
        },
    )
    .w_full()
    .h(pt(62.))
}

/// One burst of particles in the theme's accent, danger and warning: `t` goes from 0 to 1 once, and nothing is
/// drawn outside that run.
pub(super) fn paint_burst(bounds: Bounds<Pixels>, t: f32, window: &mut Window) {
    if t <= 0. || t >= 1. {
        return;
    }
    let colors = [ui::accent(), ui::danger(), ui::warning()];
    let center = bounds.center();
    for i in 0..36 {
        // Fixed pseudo-random angle and speed per particle, so every burst looks the same.
        let n = i as f32;
        let angle = n / 36. * TAU + (n * 12.9898).sin() * 0.3;
        let distance = (60. + 50. * (n * 78.233).sin().abs()) * t;
        let radius = px(2. + (i % 3) as f32);
        let origin = point(
            center.x + px(angle.cos() * distance) - radius,
            center.y + px(angle.sin() * distance + 30. * t * t) - radius,
        );
        window.paint_quad(
            fill(
                Bounds::new(origin, size(radius * 2., radius * 2.)),
                colors[i % 3].opacity(1. - t),
            )
            .corner_radii(radius),
        );
    }
}
