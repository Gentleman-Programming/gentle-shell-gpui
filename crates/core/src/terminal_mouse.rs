//! Xterm mouse report encoding.

/// Left and Right: the pair macOS's Ctrl+click renaming swaps the names
/// of. The middle button is never renamed.
const RENAMED_PAIR: u8 = 1 | 4;

/// Buttons whose press was actually delivered to the terminal program, and
/// the presses the pane kept for itself (a Shift gesture) — so a release
/// can be told apart from the gesture it ends.
#[derive(Default)]
pub struct ReportedButtons {
    reported: u8,
    local: u8,
    /// The presses the window delivered outside the pane, per button:
    /// another pane's or the window's own gesture, whose press this
    /// pane's listeners never saw. Their releases, even over this pane,
    /// are that gesture's end, never a misnamed one of this pane's.
    outside: u8,
    /// Whether the platform delivers a release under another button's
    /// name — macOS swaps Left and Right while Ctrl is held — so only
    /// such a platform's release over the pane reconciles a misnamed
    /// one; elsewhere a name the pane never saw lets go of nothing.
    renamed: bool,
}

/// What a release let go of: the buttons the program must hear as
/// released, and whether it ended the pane's own Left gesture.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Release {
    /// The buttons whose press the program received, in button order.
    pub reported: Vec<u8>,
    /// The pane's own Left gesture (a Shift selection) ended, under its
    /// own name or the one the renaming gave its release.
    pub local_left: bool,
}

impl ReportedButtons {
    /// `renamed` tells whether the platform renames Left and Right into
    /// each other (macOS's Ctrl+click), which the pane sets from its
    /// platform; `Default` is a platform that never renames.
    pub fn new(renamed: bool) -> Self {
        Self {
            renamed,
            ..Self::default()
        }
    }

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

    /// A press the window delivered outside the pane — another pane's,
    /// or the window's own chrome — a gesture this pane's press listener
    /// never saw, recorded per button so its release, wherever it lands,
    /// is known as that gesture's end: it must not be reconciled as the
    /// misnamed release of a drag this pane holds (macOS swaps Left and
    /// Right once Ctrl is added, and a foreign Right released over the
    /// pane would otherwise end this pane's Left drag mid-gesture). The
    /// record ends with that button's release.
    pub fn press_out(&mut self, button: u8) {
        if button < 3 {
            self.outside |= 1 << button;
        }
    }

    /// A release over the pane: `button` when its press was reported
    /// lets go of itself, none when its press was the pane's own (a
    /// Shift gesture ends as itself), and otherwise the misnamed
    /// release — where the platform renames Left and Right into each
    /// other (macOS's Ctrl+click, `new`'s flag: a Ctrl+click press
    /// arrives as the right button, and its release, once Ctrl is let
    /// go of first, as the left one, or the other way round), a button
    /// the program holds must not stay stuck waiting for a release its
    /// name never delivers: the renaming's pair decides, and its
    /// stale local bits end with the gesture. A press the window
    /// delivered outside the pane is excluded: its release is that
    /// foreign gesture's, whatever name it lands under. Where nothing
    /// renames, the misnamed release is a foreign gesture's — its
    /// press this pane never saw — and lets go of nothing. The middle
    /// button is never renamed: a middle release lets go of middle
    /// alone, and nothing but a middle release lets go of a held
    /// middle press.
    pub fn release(&mut self, button: u8) -> Release {
        self.release_button(button, self.renamed)
    }

    /// A release outside the pane, which the window delivers anyway: it
    /// may end this pane's own drag, but it may as well belong to
    /// another pane's gesture, whose press this pane never saw. Only a
    /// name the pane knows lets go of what it holds: no renaming is
    /// guessed on another pane's word, or this pane's own held drag
    /// would end mid-gesture.
    pub fn release_out(&mut self, button: u8) -> Release {
        self.release_button(button, false)
    }

    /// The release of `button`: `renamed` tells whether the Left↔Right
    /// renaming is reconciled, which only a release over the pane —
    /// where the gesture is this pane's own to interpret — may do.
    fn release_button(&mut self, button: u8, renamed: bool) -> Release {
        let mut released = Release::default();
        // A button beyond the three a mouse has lets go of nothing:
        // back before the shift its number would overflow.
        if button >= 3 {
            return released;
        }
        let bit = 1 << button;
        // This button's press was delivered outside the pane, so its
        // release — wherever it landed — is that foreign gesture's
        // end, never a misnamed one of this pane's; the record ends
        // with the release.
        let outside = self.outside & bit != 0;
        self.outside &= !bit;
        let own = self.reported & bit;
        let local = self.local & bit;
        self.local &= !bit;
        released.local_left = button == 0 && local != 0;
        let mask = if own != 0 {
            own
        } else if local != 0 || button == 1 || !renamed || outside {
            0
        } else {
            // The misnamed release ends the renaming pair's open
            // gestures: the press the program holds, and a stale local
            // bit of an earlier one whose release came under this name.
            released.local_left |= self.local & 1 != 0;
            self.local &= !RENAMED_PAIR;
            self.reported & RENAMED_PAIR
        };
        self.reported &= !mask;
        released.reported = (0..3).filter(|bit| mask & (1 << bit) != 0).collect();
        released
    }

    /// A move with no button down while presses are still held: their
    /// releases never reached the pane — let go outside it under a name
    /// it couldn't reconcile, or while it wasn't rendered — so the
    /// program must hear them released, at the cell the pointer is at
    /// now, in button order. The presses end with the call, so the move
    /// that found them is the hover it is; the pane's own gestures are
    /// not the program's presses, and stay.
    pub fn missed_releases(&mut self) -> Vec<u8> {
        let held = self.reported;
        self.reported = 0;
        (0..3).filter(|bit| held & (1 << bit) != 0).collect()
    }

    /// A move with no button down where the platform reliably reports no
    /// button when none is held: the pane's own gestures are over — their
    /// releases may never arrive under a name the pane could reconcile
    /// (macOS delivers a Left release as the right button's once Ctrl was
    /// added, and outside the pane no renaming is guessed), so the stale
    /// local bits end with the move, never waiting for a release that
    /// never comes — and so is every press the window delivered outside
    /// the pane: no button is held, so those gestures are over too, and
    /// a stale outside record must not swallow the renamed release of a
    /// later press over the pane. The program's presses are not the
    /// pane's, and stay.
    pub fn end_local_gestures(&mut self) {
        self.local = 0;
        self.outside = 0;
    }

    /// The program stopped taking mouse reports: the session's held
    /// buttons end with it, so a later session never hears their
    /// releases as phantoms of presses it never saw. The pane's own
    /// gestures — its local presses — are the pane's, not the
    /// program's, and survive the session: the release that ends one
    /// still does, under whichever name it arrives.
    pub fn end_session(&mut self) {
        self.reported = 0;
    }

    pub fn motion_code(&self, button: Option<u8>) -> u8 {
        match button {
            Some(button) if button < 3 && self.reported & (1 << button) != 0 => button | 32,
            // The gesture the program holds decides, not the name the
            // move arrived under: macOS renames a Ctrl+drag's press to
            // the right button and its moves to the left one, so a held
            // reported button — the lowest one — moves the drag, a
            // release's rule followed by its motion.
            _ if self.reported != 0 => (self.reported.trailing_zeros() | 32) as u8,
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
        assert_eq!(buttons.release(0).reported, [0]);
        assert_eq!(buttons.release(2).reported, [2]);
        assert!(buttons.release(0).reported.is_empty());
        assert_eq!(buttons.motion_code(Some(2)), 35);
        buttons.press(0);
        assert_eq!(buttons.motion_code(Some(0)), 32);
        // The held left drag moves even under the right button's name.
        assert_eq!(buttons.motion_code(Some(2)), 32);
        assert_eq!(buttons.release(0).reported, [0]);
    }

    #[test]
    fn a_renamed_drag_moves_as_the_button_the_program_holds() {
        // macOS renames a Ctrl+drag's buttons: the press arrives as the
        // right one, its moves as the left one — a name the press never
        // had. The gesture the program holds decides, as its release
        // does, so the motion it hears carries the held reported
        // button, whatever name the move arrived under.
        let mut buttons = ReportedButtons::default();
        buttons.press(2);
        assert_eq!(buttons.motion_code(Some(0)), 34);
        assert_eq!(buttons.motion_code(None), 34);
        // A button named and held moves it; another held one does too.
        buttons.press(0);
        assert_eq!(buttons.motion_code(Some(0)), 32);
        assert_eq!(buttons.motion_code(Some(2)), 34);
        // Nothing held: the move is the hover it is.
        assert_eq!(buttons.release(0).reported, [0]);
        assert_eq!(buttons.release(2).reported, [2]);
        assert_eq!(buttons.motion_code(Some(0)), 35);
    }

    #[test]
    fn a_release_under_another_name_lets_go_of_what_is_held() {
        // Left held, Ctrl added: its release arrives as the right button.
        let mut buttons = ReportedButtons::new(true);
        buttons.press(0);
        assert_eq!(buttons.release(2).reported, [0]);
        assert!(buttons.release(0).reported.is_empty());
        // macOS Ctrl+click: the press arrives as the right button, and its
        // release — once Ctrl is let go before the button — as the left
        // one, a name the press never had. The gesture decides, not the
        // name: the reported right button must not stay held.
        buttons.press(2);
        assert_eq!(buttons.release(0).reported, [2]);
        assert!(buttons.release(0).reported.is_empty());
        // A Shift gesture over a held reported press ends as itself: its
        // left press was the pane's own, so the release doesn't let go of
        // the reported right button, still dragging as 34.
        buttons.press(2);
        buttons.local_press(0);
        assert!(buttons.release(0).reported.is_empty());
        assert_eq!(buttons.motion_code(Some(2)), 34);
        assert_eq!(buttons.release(2).reported, [2]);
        // The mirror chord: a Shift+right press the program never received
        // doesn't let go of its held left drag either — still 32.
        buttons.press(0);
        buttons.local_press(2);
        assert!(buttons.release(2).reported.is_empty());
        assert_eq!(buttons.motion_code(Some(0)), 32);
        assert_eq!(buttons.release(0).reported, [0]);
        // A release that names a held button lets go of that one only.
        buttons.press(0);
        buttons.press(2);
        assert_eq!(buttons.release(0).reported, [0]);
        assert_eq!(buttons.release(2).reported, [2]);
    }

    #[test]
    fn a_renamed_release_ends_the_local_left_gesture() {
        // A Shift+Left selection — the pane's own gesture — whose
        // release arrives under the right button's name, because Ctrl
        // was added before the button was let go of: still the end of
        // the Left gesture, not of one the program holds.
        let mut buttons = ReportedButtons::new(true);
        buttons.local_press(0);
        let released = buttons.release(2);
        assert!(released.reported.is_empty());
        assert!(released.local_left);
        // Its own name ends it too, and a Right gesture of the pane's
        // own never counts as the Left one.
        buttons.local_press(0);
        assert!(buttons.release(0).local_left);
        buttons.local_press(2);
        assert!(!buttons.release(2).local_left);
    }

    #[test]
    fn a_release_outside_the_pane_lets_go_only_of_names_it_knows() {
        // A left drag the program holds keeps its press when a middle
        // or right click elsewhere in the window is released — this
        // pane never saw that press — and still lets go of it, and of
        // its own local Left gesture, under the names it knows.
        let mut buttons = ReportedButtons::default();
        buttons.press(0);
        assert!(buttons.release_out(1).reported.is_empty());
        assert!(buttons.release_out(2).reported.is_empty());
        assert_eq!(buttons.motion_code(Some(0)), 32);
        assert_eq!(buttons.release_out(0).reported, [0]);
        buttons.local_press(0);
        assert!(buttons.release_out(0).local_left);
    }

    #[test]
    fn a_foreign_press_released_over_the_pane_holds_its_drag() {
        // The pane holds a left drag the program received, and the window
        // delivers a right press elsewhere — another pane's gesture, whose
        // press this pane never saw, only the window's down-out listener
        // recording it. Its release, once the pointer comes back over this
        // pane, arrives where a misnamed release reconciles the renaming's
        // pair (macOS swaps Left and Right once Ctrl is added): it must
        // not pass as the left drag's, or the program's drag ends
        // mid-gesture, waiting on a release that never comes.
        let mut buttons = ReportedButtons::new(true);
        buttons.press(0);
        buttons.press_out(2);
        let released = buttons.release(2);
        assert!(released.reported.is_empty());
        assert!(!released.local_left);
        // The drag the program holds keeps moving under the right
        // button's name, and its own release still lets go of it.
        assert_eq!(buttons.motion_code(Some(2)), 32);
        assert_eq!(buttons.release(0).reported, [0]);
    }

    #[test]
    fn a_foreign_presses_record_ends_with_its_release() {
        // The record of an outside press lasts until that button's
        // release, wherever it lands: after it, a release over the pane
        // under a name the pane never saw reconciles again — the
        // misnamed release of the drag this pane holds, not another
        // pane's gesture.
        let mut buttons = ReportedButtons::new(true);
        buttons.press(0);
        buttons.press_out(2);
        assert!(buttons.release_out(2).reported.is_empty());
        assert_eq!(buttons.release(2).reported, [0]);
        assert_eq!(buttons.motion_code(Some(0)), 35);
    }

    #[test]
    fn a_buttonless_move_ends_the_panes_own_stale_gestures() {
        // The release that ends a local gesture may never arrive — let
        // go outside the pane under the name the platform renames the
        // pair into, which no outside release reconciles — so a move
        // with no button down ends it: the stale local bits go with the
        // gesture, never waiting for their release. The program's
        // presses are not the pane's, and stay held.
        let mut buttons = ReportedButtons::new(true);
        buttons.local_press(0);
        buttons.local_press(2);
        buttons.end_local_gestures();
        assert!(!buttons.release(0).local_left);
        assert!(buttons.release(2).reported.is_empty());
        buttons.press(0);
        buttons.end_local_gestures();
        assert_eq!(buttons.motion_code(Some(0)), 32);
        assert_eq!(buttons.release(0).reported, [0]);
    }

    #[test]
    fn a_buttonless_move_clears_a_stale_outside_press() {
        // A Ctrl+click outside the pane: the window delivers the right
        // button, recorded as another gesture's press — its release,
        // wherever it lands, is that gesture's end. But once the
        // platform reliably reports no button held, that gesture is
        // over, and its stale record goes with the move: a later press
        // over the pane — Ctrl added before its release, so the release
        // arrives renamed — must let go of what the program holds,
        // not stay pressed waiting for a name the record swallows.
        let mut buttons = ReportedButtons::new(true);
        buttons.press_out(2);
        buttons.end_local_gestures();
        buttons.press(0);
        assert_eq!(buttons.release(2).reported, [0]);
        assert!(buttons.release(0).reported.is_empty());
    }

    #[test]
    fn held_buttons_do_not_survive_a_reporting_session() {
        let mut buttons = ReportedButtons::default();
        buttons.press(0);
        buttons.local_press(2);
        buttons.end_session();
        assert!(buttons.release(0).reported.is_empty());
        assert_eq!(buttons.motion_code(Some(0)), 35);
        assert!(buttons.release(2).reported.is_empty());
    }

    #[test]
    fn ending_a_session_keeps_the_panes_own_gestures() {
        // The session that ends is the program's; the pane's own gestures
        // — a Shift selection — are the pane's, and survive it: the
        // release that ends one still does, under its own name or the
        // renamed one, or the pane would stay selecting forever, waiting
        // for a release its cleared bit could no longer match.
        let mut buttons = ReportedButtons::new(true);
        buttons.press(0);
        buttons.local_press(0);
        buttons.end_session();
        assert_eq!(buttons.motion_code(Some(0)), 35);
        assert!(buttons.release(0).local_left);
        buttons.local_press(0);
        let released = buttons.release(2);
        assert!(released.reported.is_empty());
        assert!(released.local_left);
    }

    #[test]
    fn where_nothing_renames_a_foreign_release_holds_nothing() {
        // GPUI renames Left and Right into each other only on macOS's
        // Ctrl+click: elsewhere a release over the pane under a name it
        // never saw — another pane's gesture, whose press this pane never
        // received — must not end this pane's held drag.
        let mut buttons = ReportedButtons::new(false);
        buttons.press(0);
        assert!(buttons.release(2).reported.is_empty());
        assert!(!buttons.release(2).local_left);
        assert_eq!(buttons.motion_code(Some(0)), 32);
        assert_eq!(buttons.release(0).reported, [0]);
    }

    #[test]
    fn a_buttonless_move_releases_the_presses_whose_releases_were_missed() {
        // Nothing is down while presses are still held: their releases
        // never reached the pane, so the program hears them released —
        // in button order — and the move goes on as the hover it is.
        // The pane's own gestures are not the program's presses: a
        // buttonless move never releases them.
        let mut buttons = ReportedButtons::new(true);
        buttons.press(2);
        buttons.press(0);
        assert_eq!(buttons.missed_releases(), [0, 2]);
        assert!(buttons.missed_releases().is_empty());
        assert_eq!(buttons.motion_code(None), 35);
        buttons.local_press(0);
        assert!(buttons.missed_releases().is_empty());
        assert!(buttons.release(0).local_left);
    }

    #[test]
    fn a_button_no_mouse_has_releases_nothing() {
        // A button beyond the three a mouse has lets go of nothing — the
        // guard must keep its shift in range, not evaluate the overflow
        // first — and the buttons held stay held.
        let mut buttons = ReportedButtons::default();
        buttons.press(0);
        assert!(buttons.release(8).reported.is_empty());
        assert!(buttons.release_out(8).reported.is_empty());
        assert_eq!(buttons.release(0).reported, [0]);
    }

    #[test]
    fn the_middle_button_is_released_by_nothing_but_itself() {
        // A middle press the program holds is not let go of by any other
        // button's release: the renaming GPUI does on macOS never touches
        // the middle button.
        let mut buttons = ReportedButtons::default();
        buttons.press(1);
        assert!(buttons.release(0).reported.is_empty());
        assert!(buttons.release(2).reported.is_empty());
        assert_eq!(buttons.motion_code(Some(1)), 33);
        // A middle release lets go of middle alone — the press it
        // holds — and a left drag held alongside it keeps its press.
        buttons.press(0);
        assert_eq!(buttons.release(1).reported, [1]);
        assert_eq!(buttons.motion_code(Some(0)), 32);
        assert_eq!(buttons.release(0).reported, [0]);
    }

    #[test]
    fn a_misnamed_release_clears_the_stale_local_bit_it_swallowed() {
        // Ctrl+click with reporting off: the pane keeps the press as its
        // own under the right button's name, and its release — Ctrl let
        // go of first — arrives as the left one, clearing nothing. That
        // stale local bit must not swallow the next misnamed release.
        let mut buttons = ReportedButtons::new(true);
        buttons.local_press(2);
        assert!(buttons.release(0).reported.is_empty());
        buttons.press(0);
        assert_eq!(buttons.release(2).reported, [0]);
        assert!(buttons.release(0).reported.is_empty());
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
