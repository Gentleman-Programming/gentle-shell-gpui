//! Xterm mouse report encoding.

/// Buttons whose press was actually delivered to the terminal program.
#[derive(Default)]
pub struct ReportedButtons(u8);

impl ReportedButtons {
    pub fn press(&mut self, button: u8) {
        if button < 3 {
            self.0 |= 1 << button;
        }
    }

    pub fn release(&mut self, button: u8) -> bool {
        if button >= 3 {
            return false;
        }
        let mask = 1 << button;
        let reported = self.0 & mask != 0;
        self.0 &= !mask;
        reported
    }

    pub fn motion_code(&self, button: Option<u8>) -> u8 {
        match button {
            Some(button) if button < 3 && self.0 & (1 << button) != 0 => button | 32,
            _ => 35,
        }
    }
}

/// Whether a press belongs to the application rather than local selection.
pub fn report_press(enabled: bool, shift: bool) -> bool {
    enabled && !shift
}

/// What a mouse press means for the pane's own state.
#[derive(Debug, PartialEq, Eq)]
pub struct PressAction {
    /// Whether the pane should take focus: a left press always does, and a
    /// middle or right press only when the program actually receives it, so
    /// a click on a program that doesn't use the mouse leaves focus where it
    /// was.
    pub focus: bool,
    /// Whether the local selection is cleared: a press the program receives
    /// belongs to it, and its highlight must not stay on screen.
    pub clear_selection: bool,
}

/// Decide [`PressAction`] for a press: a left press always focuses (and
/// clears the selection only when reported), a reported press always both,
/// and a middle or right press nothing when the program doesn't receive it.
pub fn press_action(button: u8, reported: bool) -> PressAction {
    PressAction {
        focus: button == 0 || reported,
        clear_selection: reported,
    }
}

/// Decide whether a changed cell is eligible for motion reporting.
pub fn report_motion(drag: bool, motion: bool, pressed: bool, shift: bool, changed: bool) -> bool {
    !shift && changed && (motion || (drag && pressed))
}

/// Encode a zero-based cell in SGR, UTF-8, or legacy X10 format.
pub fn encode(
    sgr: bool,
    utf8: bool,
    button: u8,
    col: usize,
    row: usize,
    release: bool,
) -> Option<Vec<u8>> {
    if sgr {
        return Some(
            format!(
                "\x1b[<{};{};{}{}",
                button,
                col.checked_add(1)?,
                row.checked_add(1)?,
                if release { 'm' } else { 'M' }
            )
            .into_bytes(),
        );
    }
    // A release must reach the application even if the pointer left the
    // encodable area after a valid press. Clamp only releases to its edge.
    let limit = if utf8 { 2047 - 33 } else { 255 - 33 };
    let (col, row) = if release {
        (col.min(limit), row.min(limit))
    } else {
        (col, row)
    };
    let col = col.checked_add(33)?;
    let row = row.checked_add(33)?;
    let button = if release { (button & !3) | 3 } else { button };
    let mut result = vec![27, b'[', b'M', button.checked_add(32)?];
    if utf8 {
        for coordinate in [col, row] {
            if coordinate > 2047 {
                return None;
            }
            let c = char::from_u32(coordinate as u32)?;
            let mut buf = [0; 4];
            result.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    } else {
        result.push(u8::try_from(col).ok()?);
        result.push(u8::try_from(row).ok()?);
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_drag_releases_at_the_encodable_edge() {
        assert!(encode(false, false, 0, 222, 0, false).is_some());
        assert_eq!(
            encode(false, false, 0, 223, 0, true),
            Some(vec![27, 91, 77, 35, 255, 33])
        );
    }

    #[test]
    fn independent_reported_buttons_and_motion() {
        let mut buttons = ReportedButtons::default();
        buttons.press(0);
        buttons.press(2);
        assert!(buttons.release(0));
        assert!(buttons.release(2));
        assert!(!buttons.release(0));
        assert_eq!(buttons.motion_code(Some(2)), 35);
        buttons.press(0);
        assert_eq!(buttons.motion_code(Some(0)), 32);
        assert_eq!(buttons.motion_code(Some(2)), 35);
        assert!(buttons.release(0));
    }

    #[test]
    fn shift_right_does_not_create_drag_after_shift_is_released() {
        let mut buttons = ReportedButtons::default();
        if report_press(true, true) {
            buttons.press(2);
        }
        assert_eq!(buttons.motion_code(Some(2)), 35);
        assert!(report_motion(false, true, false, false, true));
        assert!(!report_motion(true, false, false, false, true));
        assert!(!buttons.release(2));
    }

    #[test]
    fn press_action_focus_and_selection_clearing() {
        // A left press always focuses; only a press the program receives
        // also clears the local selection.
        let left = press_action(0, false);
        assert!(left.focus);
        assert!(!left.clear_selection);
        let left_reported = press_action(0, true);
        assert!(left_reported.focus);
        assert!(left_reported.clear_selection);
        // A middle or right press the program doesn't receive does nothing:
        // no focus steal, no selection clear, as if the terminal weren't
        // mouse-aware.
        for button in [1, 2] {
            let unreported = press_action(button, false);
            assert!(!unreported.focus);
            assert!(!unreported.clear_selection);
            let reported = press_action(button, true);
            assert!(reported.focus);
            assert!(reported.clear_selection);
        }
    }

    #[test]
    fn selection_and_motion_decisions() {
        assert!(!report_press(false, false));
        assert!(!report_press(true, true));
        assert!(report_press(true, false));
        assert!(!report_motion(false, false, false, false, true));
        assert!(!report_motion(true, false, false, false, true));
        assert!(report_motion(true, false, true, false, true));
        assert!(report_motion(false, true, false, false, true));
        assert!(!report_motion(false, true, false, true, true));
        assert!(!report_motion(false, true, false, false, false));
    }

    #[test]
    fn encoding_boundaries_and_utf8() {
        assert_eq!(encode(false, false, 0, 222, 0, false).unwrap()[4], 255);
        assert!(encode(false, false, 0, 223, 0, false).is_none());
        assert_eq!(
            encode(false, true, 0, 95, 0, false).unwrap(),
            b"\x1b[M \xc2\x80!".to_vec()
        );
        assert!(encode(false, true, 0, 2014, 0, false).is_some());
        assert!(encode(false, true, 0, 2015, 0, false).is_none());
        assert!(encode(true, false, 0, usize::MAX, 0, false).is_none());
    }

    #[test]
    fn reports_sgr_and_legacy_with_modifiers_and_release() {
        assert_eq!(
            encode(true, false, 0, 2, 3, false),
            Some(b"\x1b[<0;3;4M".to_vec())
        );
        assert_eq!(
            encode(true, false, 16, 2, 3, true),
            Some(b"\x1b[<16;3;4m".to_vec())
        );
        assert_eq!(
            encode(false, false, 0, 2, 3, false),
            Some(b"\x1b[M #$".to_vec())
        );
        assert_eq!(
            encode(false, false, 16, 2, 3, true),
            Some(b"\x1b[M3#$".to_vec())
        );
    }
}
