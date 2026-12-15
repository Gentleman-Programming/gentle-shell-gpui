//! When finishing a mouse press copies a selection (copy on select): only a
//! selection gesture does, never a plain click, and never blank text; and
//! where and for how long the "Copied" chip by the pointer is shown.

use std::time::Duration;

/// How far (in logical pixels, on either axis) the pointer must move between
/// the button going down and up for the press to count as a drag.
pub const DRAG_THRESHOLD: f32 = 4.0;

/// A left-button press, as the window saw it go down and come up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Press {
    /// Where the button went down.
    pub down: (f32, f32),
    /// Where it came up.
    pub up: (f32, f32),
    /// Consecutive clicks counted by the platform on release (2: a word,
    /// 3: a line).
    pub click_count: usize,
    /// Shift was held on release (extends a selection).
    pub shift: bool,
}

impl Press {
    /// Whether the press made or extended a selection: a drag, a double or
    /// triple click, or a Shift-click.
    pub fn is_selection_gesture(&self) -> bool {
        let dx = (self.up.0 - self.down.0).abs();
        let dy = (self.up.1 - self.down.1).abs();
        dx > DRAG_THRESHOLD || dy > DRAG_THRESHOLD || self.click_count >= 2 || self.shift
    }
}

/// Whether `text` is worth putting on the clipboard: not empty, not only
/// whitespace.
pub fn is_copyable_text(text: &str) -> bool {
    !text.trim().is_empty()
}

/// The decision: the setting is on, the press was a selection gesture and the
/// selected text is not blank.
pub fn should_copy(enabled: bool, press: &Press, text: &str) -> bool {
    enabled && press.is_selection_gesture() && is_copyable_text(text)
}

/// How long the "Copied" chip stays fully visible after a copy.
pub const CHIP_VISIBLE: Duration = Duration::from_millis(800);

/// How long it takes to fade out after that (none with reduced motion).
pub const CHIP_FADE: Duration = Duration::from_millis(160);

/// Time from a copy until the chip is gone: it shows for [`CHIP_VISIBLE`],
/// then fades for [`CHIP_FADE`]; with reduced motion it just disappears.
pub fn chip_lifetime(reduce_motion: bool) -> Duration {
    if reduce_motion {
        CHIP_VISIBLE
    } else {
        CHIP_VISIBLE + CHIP_FADE
    }
}

/// The chip's approximate size (logical pixels), used to keep it inside the
/// window before it has been laid out.
pub const CHIP_SIZE: (f32, f32) = (84., 22.);

/// Gap between the release point and the chip's nearest corner.
pub const CHIP_GAP: f32 = 10.;

/// Least distance the chip keeps from the window's edges.
pub const CHIP_MARGIN: f32 = 4.;

/// Where the chip's top-left corner goes for a release at `at`: up and to the
/// right of the pointer (down and to the right when there is no room above),
/// kept inside a window of `window` size (a window smaller than the chip pins
/// it to the top-left margin).
pub fn chip_origin(at: (f32, f32), window: (f32, f32)) -> (f32, f32) {
    let clamp = |wanted: f32, size: f32, extent: f32| {
        wanted.min(extent - size - CHIP_MARGIN).max(CHIP_MARGIN)
    };
    let above = at.1 - CHIP_GAP - CHIP_SIZE.1;
    let y = if above >= CHIP_MARGIN {
        above
    } else {
        at.1 + CHIP_GAP
    };
    (
        clamp(at.0 + CHIP_GAP, CHIP_SIZE.0, window.0),
        clamp(y, CHIP_SIZE.1, window.1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(dx: f32, dy: f32, click_count: usize, shift: bool) -> Press {
        Press {
            down: (100., 100.),
            up: (100. + dx, 100. + dy),
            click_count,
            shift,
        }
    }

    #[test]
    fn plain_click_is_not_a_gesture() {
        assert!(!press(0., 0., 1, false).is_selection_gesture());
        assert!(!press(DRAG_THRESHOLD, -DRAG_THRESHOLD, 1, false).is_selection_gesture());
    }

    #[test]
    fn drag_past_the_threshold_is_a_gesture_in_any_direction() {
        assert!(press(DRAG_THRESHOLD + 0.5, 0., 1, false).is_selection_gesture());
        assert!(press(-20., 0., 1, false).is_selection_gesture());
        assert!(press(0., DRAG_THRESHOLD + 0.5, 1, false).is_selection_gesture());
        assert!(press(0., -20., 1, false).is_selection_gesture());
    }

    #[test]
    fn double_and_triple_click_are_gestures() {
        assert!(press(0., 0., 2, false).is_selection_gesture());
        assert!(press(0., 0., 3, false).is_selection_gesture());
    }

    #[test]
    fn shift_click_is_a_gesture() {
        assert!(press(0., 0., 1, true).is_selection_gesture());
    }

    #[test]
    fn blank_text_never_copies() {
        let drag = press(30., 0., 1, false);
        assert!(!should_copy(true, &drag, ""));
        assert!(!should_copy(true, &drag, "  \t\n "));
        assert!(should_copy(true, &drag, " word "));
    }

    #[test]
    fn setting_off_never_copies() {
        assert!(!should_copy(false, &press(30., 0., 1, false), "word"));
        assert!(!should_copy(false, &press(0., 0., 2, false), "word"));
    }

    #[test]
    fn plain_click_never_copies_even_with_text() {
        assert!(!should_copy(true, &press(0., 0., 1, false), "word"));
    }

    const WINDOW: (f32, f32) = (800., 600.);

    #[test]
    fn the_chip_sits_up_and_right_of_the_pointer() {
        let (x, y) = chip_origin((300., 300.), WINDOW);
        assert!(x > 300. && x - 300. <= CHIP_GAP + 0.01, "{x}");
        assert!(y < 300. && y + CHIP_SIZE.1 <= 300., "{y}");
    }

    #[test]
    fn the_chip_is_kept_inside_the_window() {
        // Right edge: moves left so it fits, with the margin.
        let (x, _) = chip_origin((799., 300.), WINDOW);
        assert_eq!(x, WINDOW.0 - CHIP_SIZE.0 - CHIP_MARGIN);
        // Top edge: no room above, so it goes below the pointer.
        let (_, y) = chip_origin((300., 2.), WINDOW);
        assert_eq!(y, 2. + CHIP_GAP);
        // Bottom edge: below is clamped inside the window.
        let (_, y) = chip_origin((300., 598.), WINDOW);
        assert_eq!(y, 598. - CHIP_GAP - CHIP_SIZE.1);
        // Left edge (a pointer left of the window).
        let (x, _) = chip_origin((-50., 300.), WINDOW);
        assert_eq!(x, CHIP_MARGIN);
        // A tiny window pins the chip to the margin.
        assert_eq!(
            chip_origin((10., 10.), (50., 10.)),
            (CHIP_MARGIN, CHIP_MARGIN)
        );
    }

    #[test]
    fn the_chip_lives_its_visible_window_plus_the_fade() {
        assert_eq!(chip_lifetime(false), CHIP_VISIBLE + CHIP_FADE);
        assert!(CHIP_VISIBLE >= Duration::from_millis(700));
    }

    #[test]
    fn reduced_motion_hides_without_a_fade() {
        assert_eq!(chip_lifetime(true), CHIP_VISIBLE);
    }
}
