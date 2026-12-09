//! When finishing a mouse press copies a selection (copy on select): only a
//! selection gesture does, never a plain click, and never blank text.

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
}
