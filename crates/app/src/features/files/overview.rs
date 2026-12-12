//! The diff's overview stripe: a thin map of the file along the right edge of
//! the diff body, one mark per change (see `gentle_core::diff_changes::marks`).
//! A click on a mark goes to that change; hovering names its lines.

use gentle_core::diff_changes::{Change, Kind, Mark};
use gpui_kit::*;

use crate::shared::language;
use crate::shared::ui;

/// The stripe's width at 100 % interface size.
const WIDTH: f32 = 10.;
/// A mark never gets thinner than this (px at 100 %), so a one-line change
/// stays visible and clickable.
pub const MIN_MARK: f32 = 4.;
/// The same floor as a share of the stripe, for the placement.
pub const MIN_FRACTION: f32 = 0.004;

/// The mark's color: the same ones the diff paints its changes with.
fn color(kind: Kind) -> Hsla {
    match kind {
        Kind::Added => ui::success(),
        Kind::Removed => ui::danger(),
        Kind::Modified => ui::info(),
    }
}

/// What hovering a change says: its kind and its Local lines (a deletion
/// names the line it happened before).
pub fn tip(cx: &App, change: &Change, kind: Kind) -> String {
    let label = language::text(
        cx,
        match kind {
            Kind::Added => "files.viewer.stripe_added",
            Kind::Removed => "files.viewer.stripe_removed",
            Kind::Modified => "files.viewer.stripe_modified",
        },
    );
    let (start, len) = (change.local_start.max(1), change.local_len);
    let lines = match len {
        0 => format!(
            "{} {start}",
            language::text(cx, "files.viewer.stripe_before")
        ),
        1 => format!("{} {start}", language::text(cx, "files.viewer.line_one")),
        _ => format!(
            "{} {start}–{}",
            language::text(cx, "files.viewer.line_other"),
            start + len - 1
        ),
    };
    format!("{label}: {lines}")
}

/// The stripe for `marks` (with each one's tooltip text); `on_pick` receives
/// the index of the clicked change. Sized to the diff body's height.
pub fn stripe(
    marks: &[Mark],
    tips: Vec<String>,
    on_pick: impl Fn(usize, &mut Window, &mut App) + Clone + 'static,
) -> impl IntoElement {
    div()
        .id("file-view-stripe")
        .relative()
        .flex_none()
        .w(rems(WIDTH / 16.))
        .h_full()
        .bg(ui::surface())
        .children(marks.iter().zip(tips).enumerate().map(|(i, (mark, tip))| {
            let on_pick = on_pick.clone();
            div()
                .id(("file-view-stripe-mark", i))
                .absolute()
                .left_0()
                .right_0()
                .top(relative(mark.top))
                .h(relative(mark.height))
                .min_h(rems(MIN_MARK / 16.))
                .cursor_pointer()
                .child(
                    div()
                        .size_full()
                        .mx(rems(1.5 / 16.))
                        .rounded(rems(1. / 16.))
                        .bg(color(mark.kind).opacity(0.85)),
                )
                .hover(|d| d.bg(ui::surface_hover()))
                .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
                .on_click(move |_, window, cx| on_pick(i, window, cx))
        }))
}
