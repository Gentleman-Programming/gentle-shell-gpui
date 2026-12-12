//! What a key pressed in the panel does (`Keys.swift`). The app performs it;
//! the footer hints list these keys.

/// What a key pressed in the panel does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelKey {
    /// Typing view: the text input gets the key (Backspace included).
    Pass,
    /// Swallowed: reaches neither the text input nor the picker.
    Ignore,
    Hide,
    OpenPicker,
    ToggleLanguage,
    NewRound,
    /// `Cmd+,` or `Ctrl+,` in both views.
    Settings,
    // Picker: every key lands here, never in the text input.
    ClosePicker,
    Choose,
    Delete,
    Favorite,
    ImportCollections,
    Move(i32),
    Filter(String),
}

/// The modifiers held with a key; `platform` is Cmd on a Mac and the Windows or Super key elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PanelModifiers {
    pub control: bool,
    pub shift: bool,
    pub platform: bool,
}

impl PanelKey {
    /// `key` is the key's name as GPUI gives it (`escape`, `tab`, `enter`, `backspace`, `up`, `a`, `,`) and
    /// `typed` the text the press types, if any (`A` for Shift+a); `picking` says the picker is open.
    pub fn new(
        key: &str,
        typed: Option<&str>,
        modifiers: PanelModifiers,
        picking: bool,
    ) -> PanelKey {
        let PanelModifiers {
            control,
            shift,
            platform,
        } = modifiers;
        if key == "," && (platform || control) {
            return PanelKey::Settings;
        }
        if !picking {
            return match key {
                "escape" => PanelKey::Hide,
                "tab" if shift => PanelKey::OpenPicker,
                "tab" => PanelKey::ToggleLanguage,
                "enter" => PanelKey::NewRound,
                // The caret stays at the end of the typed text, where the cursor is drawn: keys that would move it do nothing.
                "left" | "right" | "up" | "down" | "home" | "end" | "pageup" | "pagedown"
                | "delete" => PanelKey::Ignore,
                _ => PanelKey::Pass,
            };
        }
        // Plain letters, j and k included, always filter; only Ctrl+J/Ctrl+K and the arrows move.
        match key {
            "escape" | "tab" => PanelKey::ClosePicker,
            "enter" => PanelKey::Choose,
            "down" => PanelKey::Move(1),
            "up" => PanelKey::Move(-1),
            "backspace" => PanelKey::Delete,
            "j" if control => PanelKey::Move(1),
            "k" if control => PanelKey::Move(-1),
            "f" if control => PanelKey::Favorite,
            "i" if control => PanelKey::ImportCollections,
            _ => match typed {
                Some(typed) if !control && !platform => PanelKey::Filter(typed.to_string()),
                _ => PanelKey::Ignore,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: PanelModifiers = PanelModifiers {
        control: false,
        shift: false,
        platform: false,
    };
    const SHIFT: PanelModifiers = PanelModifiers {
        shift: true,
        ..PLAIN
    };
    const CONTROL: PanelModifiers = PanelModifiers {
        control: true,
        ..PLAIN
    };
    const PLATFORM: PanelModifiers = PanelModifiers {
        platform: true,
        ..PLAIN
    };

    fn typing(key: &str, modifiers: PanelModifiers) -> PanelKey {
        PanelKey::new(
            key,
            (key.chars().count() == 1).then_some(key),
            modifiers,
            false,
        )
    }

    fn picker(key: &str, modifiers: PanelModifiers) -> PanelKey {
        PanelKey::new(
            key,
            (key.chars().count() == 1).then_some(key),
            modifiers,
            true,
        )
    }

    #[test]
    fn typing_escape_hides() {
        assert_eq!(typing("escape", PLAIN), PanelKey::Hide);
    }

    #[test]
    fn typing_tab_toggles_the_language() {
        assert_eq!(typing("tab", PLAIN), PanelKey::ToggleLanguage);
    }

    #[test]
    fn typing_shift_tab_opens_the_picker() {
        assert_eq!(typing("tab", SHIFT), PanelKey::OpenPicker);
    }

    #[test]
    fn typing_enter_starts_a_new_round() {
        assert_eq!(typing("enter", PLAIN), PanelKey::NewRound);
    }

    #[test]
    fn typing_keys_that_would_move_the_caret_do_nothing() {
        for key in [
            "left", "right", "up", "down", "home", "end", "pageup", "pagedown", "delete",
        ] {
            assert_eq!(typing(key, PLAIN), PanelKey::Ignore, "{key}");
        }
    }

    #[test]
    fn typing_every_other_key_reaches_the_text_input() {
        for key in ["j", "a", ",", "backspace", "space"] {
            assert_eq!(typing(key, PLAIN), PanelKey::Pass, "{key}");
        }
        assert_eq!(typing("a", SHIFT), PanelKey::Pass);
        // An app shortcut is not the panel's to swallow.
        assert_eq!(typing("q", PLATFORM), PanelKey::Pass);
    }

    #[test]
    fn picker_every_plain_letter_filters_j_and_k_included() {
        assert_eq!(picker("j", PLAIN), PanelKey::Filter("j".into()));
        assert_eq!(picker("k", PLAIN), PanelKey::Filter("k".into()));
        assert_eq!(
            PanelKey::new("k", Some("K"), SHIFT, true),
            PanelKey::Filter("K".into())
        );
        assert_eq!(
            PanelKey::new("space", Some(" "), PLAIN, true),
            PanelKey::Filter(" ".into())
        );
        assert_eq!(picker(",", PLAIN), PanelKey::Filter(",".into()));
    }

    #[test]
    fn picker_control_j_and_k_and_the_arrows_move() {
        assert_eq!(
            (picker("j", CONTROL), picker("k", CONTROL)),
            (PanelKey::Move(1), PanelKey::Move(-1))
        );
        assert_eq!(
            (picker("down", PLAIN), picker("up", PLAIN)),
            (PanelKey::Move(1), PanelKey::Move(-1))
        );
    }

    #[test]
    fn picker_control_f_stars_the_collection() {
        assert_eq!(picker("f", CONTROL), PanelKey::Favorite);
    }

    #[test]
    fn picker_control_i_imports() {
        assert_eq!(picker("i", CONTROL), PanelKey::ImportCollections);
    }

    #[test]
    fn picker_enter_chooses() {
        assert_eq!(picker("enter", PLAIN), PanelKey::Choose);
    }

    #[test]
    fn picker_escape_and_tab_close_it() {
        for (key, modifiers) in [("escape", PLAIN), ("tab", PLAIN), ("tab", SHIFT)] {
            assert_eq!(picker(key, modifiers), PanelKey::ClosePicker, "{key}");
        }
    }

    #[test]
    fn picker_backspace_deletes() {
        assert_eq!(picker("backspace", PLAIN), PanelKey::Delete);
    }

    #[test]
    fn picker_swallows_what_types_nothing_and_other_shortcuts() {
        assert_eq!(picker("a", PLATFORM), PanelKey::Ignore);
        assert_eq!(picker("x", CONTROL), PanelKey::Ignore);
        assert_eq!(picker("left", PLAIN), PanelKey::Ignore);
    }

    #[test]
    fn the_settings_shortcut_works_in_both_views() {
        for modifiers in [PLATFORM, CONTROL] {
            assert_eq!(
                (typing(",", modifiers), picker(",", modifiers)),
                (PanelKey::Settings, PanelKey::Settings)
            );
        }
    }
}
