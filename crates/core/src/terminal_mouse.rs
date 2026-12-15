//! Xterm mouse report encoding.

/// Buttons whose press was actually delivered to the terminal program, and
/// the presses the pane kept for itself (a Shift gesture) — so a release
/// can be told apart from the gesture it ends.
#[derive(Default)]
pub struct ReportedButtons {
    reported: u8,
    local: u8,
}

impl ReportedButtons {
    /// A press the program received.
    pub fn press(&mut self, button: u8) {
        if button < 3 {
            self.reported |= 1 << button;
        }
    }

    /// A press the program didn't receive (Shift held, or nothing left to
    /// receive it): a gesture of the pane's own, whose release ends that
    /// gesture, not one the program holds.
    pub fn local_press(&mut self, button: u8) {
        if button < 3 {
            self.local |= 1 << button;
        }
    }

    /// The reported buttons a release of `button` lets go of: `button`
    /// when its press was reported, none when its press was the pane's own
    /// (a Shift gesture ends as itself), and otherwise every one still
    /// held. That last case is the misnamed release — GPUI may deliver one
    /// release per press under another button's name (macOS turns
    /// Ctrl+click into a right click, and its release, once Ctrl is let go
    /// first, into a left one), and a button the program holds must not
    /// stay stuck. The gesture decides, not the button's name.
    pub fn release(&mut self, button: u8) -> Vec<u8> {
        let bit = if button < 3 { 1 << button } else { 0 };
        let own = self.reported & bit;
        let local = self.local & bit;
        self.local &= !bit;
        let mask = if own != 0 {
            own
        } else if local != 0 {
            0
        } else {
            self.reported
        };
        self.reported &= !mask;
        (0..3).filter(|bit| mask & (1 << bit) != 0).collect()
    }

    pub fn motion_code(&self, button: Option<u8>) -> u8 {
        match button {
            Some(button) if button < 3 && self.reported & (1 << button) != 0 => button | 32,
            _ => 35,
        }
    }
}

/// Decide whether a changed cell is eligible for motion reporting.
pub fn report_motion(drag: bool, motion: bool, pressed: bool, changed: bool) -> bool {
    changed && (motion || (drag && pressed))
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
        assert_eq!(buttons.release(0), [0]);
        assert_eq!(buttons.release(2), [2]);
        assert!(buttons.release(0).is_empty());
        assert_eq!(buttons.motion_code(Some(2)), 35);
        buttons.press(0);
        assert_eq!(buttons.motion_code(Some(0)), 32);
        assert_eq!(buttons.motion_code(Some(2)), 35);
        assert_eq!(buttons.release(0), [0]);
    }

    #[test]
    fn a_release_under_another_name_lets_go_of_what_is_held() {
        // Left held, Ctrl added: its release arrives as the right button.
        let mut buttons = ReportedButtons::default();
        buttons.press(0);
        assert_eq!(buttons.release(2), [0]);
        assert!(buttons.release(0).is_empty());
        // macOS Ctrl+click: the press arrives as the right button, and its
        // release — once Ctrl is let go before the button — as the left
        // one, a name the press never had. The gesture decides, not the
        // name: the reported right button must not stay held.
        buttons.press(2);
        assert_eq!(buttons.release(0), [2]);
        assert!(buttons.release(0).is_empty());
        // A Shift gesture over a held reported press ends as itself: its
        // left press was the pane's own, so the release doesn't let go of
        // the reported right button, still dragging as 34.
        buttons.press(2);
        buttons.local_press(0);
        assert!(buttons.release(0).is_empty());
        assert_eq!(buttons.motion_code(Some(2)), 34);
        assert_eq!(buttons.release(2), [2]);
        // The mirror chord: a Shift+right press the program never received
        // doesn't let go of its held left drag either — still 32.
        buttons.press(0);
        buttons.local_press(2);
        assert!(buttons.release(2).is_empty());
        assert_eq!(buttons.motion_code(Some(0)), 32);
        assert_eq!(buttons.release(0), [0]);
        // A release that names a held button lets go of that one only.
        buttons.press(0);
        buttons.press(2);
        assert_eq!(buttons.release(0), [0]);
        assert_eq!(buttons.release(2), [2]);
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
