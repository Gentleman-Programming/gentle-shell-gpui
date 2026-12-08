//! Configuration › Dictation's pure rules: how a model's size, word error
//! rate, languages and a download's progress read, which sentence says how
//! the engine stands, the CPU threads stepper's bounds, and which actions
//! each state allows. The settings and the state themselves are the
//! server's (`pi_rpc::remote::dictation`); the app mirrors the state here as
//! [`Phase`] so these rules stay free of the protocol.

use crate::attachments::human_size;

/// Whether the model is in memory, as the server says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Unloaded,
    Loading,
    Loaded,
    Failed,
}

/// The sentence that says how the engine stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateLabel {
    Unloaded,
    Loading,
    /// Loaded on the device asked for.
    Loaded,
    /// Loaded, but on the CPU instead of the GPU asked for (with why).
    LoadedFallback,
    /// The last load or run failed (with why).
    Failed,
}

/// Which sentence says how the engine stands; `fallback` is whether the
/// server named a reason it runs on the CPU instead.
pub fn state_label(phase: Phase, fallback: bool) -> StateLabel {
    match phase {
        Phase::Unloaded => StateLabel::Unloaded,
        Phase::Loading => StateLabel::Loading,
        Phase::Loaded if fallback => StateLabel::LoadedFallback,
        Phase::Loaded => StateLabel::Loaded,
        Phase::Failed => StateLabel::Failed,
    }
}

/// A model's download size, as the catalog shows it ("548.2 MB").
pub fn model_size(bytes: u64) -> String {
    human_size(bytes)
}

/// A word error rate given in hundredths of a percent, as a percent with
/// two decimals: 519 is "5.19%", 1200 is "12.00%".
pub fn wer_percent(wer_centi: u32) -> String {
    format!("{}.{:02}%", wer_centi / 100, wer_centi % 100)
}

/// The first `shown` language codes, then how many more there are:
/// "en, es, fr +96". No codes reads as an empty text.
pub fn languages(codes: &[String], shown: usize) -> String {
    let mut text = codes
        .iter()
        .take(shown)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let more = codes.len().saturating_sub(shown);
    if more > 0 {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&format!("+{more}"));
    }
    text
}

/// How far a download is, from 0 to 1; `None` while its size is unknown.
pub fn download_fraction(done: u64, total: u64) -> Option<f32> {
    (total > 0).then(|| (done as f64 / total as f64).clamp(0.0, 1.0) as f32)
}

/// A download's progress as text: "12.0 MB / 548.2 MB · 2%", or only what
/// arrived while its size is unknown. The percent rounds down, so it reads
/// 100% only once every byte is there.
pub fn download_progress(done: u64, total: u64) -> String {
    if total == 0 {
        return human_size(done);
    }
    let percent = (u128::from(done.min(total)) * 100 / u128::from(total)) as u64;
    format!("{} / {} · {percent}%", human_size(done), human_size(total))
}

/// The most threads the stepper offers: the cores this machine has, kept
/// within 1 and `max` (the most a setting may ask for).
pub fn max_threads(cores: u16, max: u16) -> u16 {
    cores.clamp(1, max.max(1))
}

/// The threads one step `up` (or down) from `current` gives, within 1 and
/// [`max_threads`]; `None` when the step would leave those bounds. No
/// thread count yet (the engine's default) steps from the most offered;
/// one above it (set on a larger machine) steps from the most offered too.
pub fn step_threads(current: Option<u16>, up: bool, cores: u16, max: u16) -> Option<u16> {
    let top = max_threads(cores, max);
    let from = current.unwrap_or(top).clamp(1, top);
    let next = if up {
        from.checked_add(1).filter(|next| *next <= top)
    } else {
        from.checked_sub(1).filter(|next| *next >= 1)
    };
    // From the default, the first step down lands below the most offered
    // and the first step up on it, so both buttons do something.
    match (current, up) {
        (None, true) => Some(top),
        _ => next,
    }
}

/// What the engine's buttons may do now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineActions {
    /// Load now: the engine is there, a downloaded model is chosen, and
    /// nothing is loaded or loading.
    pub load: bool,
    /// Unload: something is loaded or loading.
    pub unload: bool,
}

/// What Load now and Unload may do: `available` is whether the engine
/// chosen exists yet, `model_ready` whether the chosen model is
/// downloaded, `connected` whether this machine's server answers.
pub fn engine_actions(
    phase: Option<Phase>,
    available: bool,
    model_ready: bool,
    connected: bool,
) -> EngineActions {
    let Some(phase) = phase.filter(|_| connected) else {
        return EngineActions {
            load: false,
            unload: false,
        };
    };
    EngineActions {
        load: available && model_ready && matches!(phase, Phase::Unloaded | Phase::Failed),
        unload: matches!(phase, Phase::Loading | Phase::Loaded),
    }
}

/// How one catalog model stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelState {
    /// Downloaded whole.
    pub installed: bool,
    /// The model the settings choose.
    pub active: bool,
    /// The engine holds it, loaded or loading.
    pub in_use: bool,
    /// Its bytes are arriving now.
    pub downloading: bool,
    /// Asked for, and waiting its turn (behind the engine or another model).
    pub waiting: bool,
    /// This machine's server answers.
    pub connected: bool,
}

/// What a catalog model's row offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelActions {
    pub download: bool,
    /// Delete may be pressed.
    pub delete: bool,
    /// Delete is on the row, pressable or not (shown refused, with why,
    /// while the engine holds the model).
    pub show_delete: bool,
    /// Make it the active model.
    pub choose: bool,
}

/// What a catalog model's row offers in `state`: Download while it is
/// neither there nor coming; Delete once it is there and not coming,
/// refused while the engine holds it (the server refuses that: unload
/// first); and Use once it is there and not already the active one. A
/// model coming offers nothing on its row: the section's single Cancel
/// downloads ([`cancel_downloads`]) stops it, as the server cancels every
/// download at once.
pub fn model_actions(state: ModelState) -> ModelActions {
    if !state.connected {
        return ModelActions::default();
    }
    let coming = state.downloading || state.waiting;
    let show_delete = state.installed && !coming;
    ModelActions {
        download: !state.installed && !coming,
        delete: show_delete && !state.in_use,
        show_delete,
        choose: state.installed && !coming && !state.active,
    }
}

/// Whether the catalog offers Cancel downloads: a download is under way
/// (`downloading`, any target, the engine's included) or one this page
/// asked for waits its turn (`waiting`), and the server answers.
pub fn cancel_downloads(downloading: bool, waiting: bool, connected: bool) -> bool {
    connected && (downloading || waiting)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_sentence_follows_the_phase_and_names_a_cpu_fallback() {
        assert_eq!(state_label(Phase::Unloaded, false), StateLabel::Unloaded);
        assert_eq!(state_label(Phase::Unloaded, true), StateLabel::Unloaded);
        assert_eq!(state_label(Phase::Loading, true), StateLabel::Loading);
        assert_eq!(state_label(Phase::Loaded, false), StateLabel::Loaded);
        assert_eq!(state_label(Phase::Loaded, true), StateLabel::LoadedFallback);
        assert_eq!(state_label(Phase::Failed, false), StateLabel::Failed);
    }

    #[test]
    fn sizes_and_word_error_rates_read_as_the_catalog_shows_them() {
        assert_eq!(model_size(63_786_048), "60.8 MB");
        assert_eq!(model_size(1_610_612_736), "1.5 GB");
        assert_eq!(model_size(0), "0 B");
        assert_eq!(wer_percent(519), "5.19%");
        assert_eq!(wer_percent(1200), "12.00%");
        assert_eq!(wer_percent(7), "0.07%");
        assert_eq!(wer_percent(0), "0.00%");
    }

    #[test]
    fn long_language_lists_show_the_first_codes_and_how_many_more() {
        let codes = |list: &[&str]| list.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        assert_eq!(languages(&codes(&["en"]), 3), "en");
        assert_eq!(languages(&codes(&["en", "es", "fr"]), 3), "en, es, fr");
        assert_eq!(
            languages(&codes(&["en", "es", "fr", "de", "it"]), 3),
            "en, es, fr +2"
        );
        assert_eq!(languages(&codes(&["en", "es"]), 0), "+2");
        assert_eq!(languages(&[], 3), "");
    }

    #[test]
    fn a_download_s_progress_rounds_down_and_never_passes_its_size() {
        assert_eq!(download_fraction(0, 0), None);
        assert_eq!(download_fraction(5, 0), None);
        assert_eq!(download_fraction(50, 200), Some(0.25));
        assert_eq!(download_fraction(300, 200), Some(1.0));
        assert_eq!(download_progress(1024 * 1024, 0), "1.0 MB");
        assert_eq!(
            download_progress(12 * 1024 * 1024, 600 * 1024 * 1024),
            "12.0 MB / 600.0 MB · 2%"
        );
        // One byte short is still 99%.
        assert_eq!(download_progress(999, 1000), "999 B / 1000 B · 99%");
        assert_eq!(download_progress(1000, 1000), "1000 B / 1000 B · 100%");
        assert_eq!(download_progress(2000, 1000), "2.0 KB / 1000 B · 100%");
        assert!(download_progress(u64::MAX, u64::MAX).ends_with("· 100%"));
    }

    #[test]
    fn the_threads_stepper_stays_within_one_and_the_cores_offered() {
        // Eight cores, at most 256 allowed.
        assert_eq!(max_threads(8, 256), 8);
        assert_eq!(max_threads(0, 256), 1);
        assert_eq!(max_threads(512, 256), 256);
        assert_eq!(step_threads(Some(4), true, 8, 256), Some(5));
        assert_eq!(step_threads(Some(4), false, 8, 256), Some(3));
        assert_eq!(step_threads(Some(8), true, 8, 256), None);
        assert_eq!(step_threads(Some(1), false, 8, 256), None);
        // The engine's default steps from the most offered.
        assert_eq!(step_threads(None, false, 8, 256), Some(7));
        assert_eq!(step_threads(None, true, 8, 256), Some(8));
        // A count above this machine's cores comes back within them.
        assert_eq!(step_threads(Some(32), false, 8, 256), Some(7));
        assert_eq!(step_threads(Some(32), true, 8, 256), None);
        // One core: nothing below it.
        assert_eq!(step_threads(None, false, 1, 256), None);
        assert_eq!(step_threads(None, true, 1, 256), Some(1));
    }

    #[test]
    fn load_now_needs_a_downloaded_model_and_nothing_loaded() {
        let actions = |phase, available, ready, connected| {
            let EngineActions { load, unload } =
                engine_actions(Some(phase), available, ready, connected);
            (load, unload)
        };
        assert_eq!(actions(Phase::Unloaded, true, true, true), (true, false));
        assert_eq!(actions(Phase::Failed, true, true, true), (true, false));
        assert_eq!(actions(Phase::Loading, true, true, true), (false, true));
        assert_eq!(actions(Phase::Loaded, true, true, true), (false, true));
        // No downloaded model, or an engine that isn't there yet.
        assert_eq!(actions(Phase::Unloaded, true, false, true), (false, false));
        assert_eq!(actions(Phase::Unloaded, false, true, true), (false, false));
        // A loaded engine can still be unloaded after its model went.
        assert_eq!(actions(Phase::Loaded, false, false, true), (false, true));
        // The server gone, or not answered yet: nothing.
        assert_eq!(actions(Phase::Loaded, true, true, false), (false, false));
        assert_eq!(
            engine_actions(None, true, true, true),
            EngineActions {
                load: false,
                unload: false
            }
        );
    }

    #[test]
    fn cancel_downloads_shows_while_anything_is_coming_and_the_server_answers() {
        assert!(cancel_downloads(true, false, true));
        assert!(cancel_downloads(false, true, true));
        assert!(cancel_downloads(true, true, true));
        assert!(!cancel_downloads(false, false, true));
        assert!(!cancel_downloads(true, true, false));
    }

    #[test]
    fn each_model_row_offers_what_its_state_allows() {
        let base = ModelState {
            connected: true,
            ..ModelState::default()
        };
        // Not there: Download.
        assert_eq!(
            model_actions(base),
            ModelActions {
                download: true,
                ..ModelActions::default()
            }
        );
        // Coming (arriving or waiting): nothing on its row (the section's
        // Cancel downloads stops it), not even a Delete.
        for coming in [
            ModelState {
                downloading: true,
                ..base
            },
            ModelState {
                waiting: true,
                ..base
            },
        ] {
            assert_eq!(model_actions(coming), ModelActions::default());
            // Downloaded once and coming again (being replaced): no Delete.
            assert_eq!(
                model_actions(ModelState {
                    installed: true,
                    ..coming
                }),
                ModelActions::default()
            );
        }
        // There: Use and Delete.
        let installed = ModelState {
            installed: true,
            ..base
        };
        assert_eq!(
            model_actions(installed),
            ModelActions {
                delete: true,
                show_delete: true,
                choose: true,
                ..ModelActions::default()
            }
        );
        // The active one isn't offered again.
        let active = ModelState {
            active: true,
            ..installed
        };
        assert_eq!(
            model_actions(active),
            ModelActions {
                delete: true,
                show_delete: true,
                ..ModelActions::default()
            }
        );
        // Held by the engine: Delete shown but refused (unload first).
        assert_eq!(
            model_actions(ModelState {
                in_use: true,
                ..active
            }),
            ModelActions {
                show_delete: true,
                ..ModelActions::default()
            }
        );
        // The server gone: nothing.
        assert_eq!(
            model_actions(ModelState {
                connected: false,
                ..installed
            }),
            ModelActions::default()
        );
    }
}
