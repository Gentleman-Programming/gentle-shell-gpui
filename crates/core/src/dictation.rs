//! Configuration › Dictation's pure rules: how a model's size, word error
//! rate, languages and a download's progress read, which sentence says how
//! the engine stands, the CPU threads stepper's bounds, and which actions
//! each state allows; and the Language page's: a language code's name in
//! the interface language ([`language_name`]), the list it offers
//! ([`language_choices`]) and whether the chosen model's languages are
//! known yet ([`model_languages`]). The settings and the
//! state themselves are the server's (`pi_rpc::remote::dictation`); the app
//! mirrors the state here as [`Phase`] so these rules stay free of the
//! protocol.
//!
//! Then the microphone's (the composer's mic and the page's Test): what it
//! hears turned into what the server takes ([`downmix`], [`Resampler`],
//! [`to_pcm16`]), how loud it is ([`LevelMeter`], [`loudness`]) and the
//! voice wave that shows it ([`wave_bars`], [`wave_heights`], each
//! preset's drawing [`wave_shape`]), the recording's clock ([`clock`]),
//! and a take's steps ([`Takes`]: recording, transcribing, back to idle;
//! [`mic_press`]).
//!
//! Last, how the composer's voice toggle records from its keys
//! ([`ShortcutMode`], Toggle or Hold, saved in the app's `settings.json`
//! under [`KEY_MODE_SETTINGS_KEY`]; an older app's [`DictationShortcut`]
//! still gives its mode) and what a press or a release does
//! ([`ShortcutKeys`], with [`HOLD_TAP`]); and the recording
//! bubble's look ([`BubbleStyle`]: wave style, color, size, shape, what it
//! shows), also the app's, with the preview's sample voice
//! ([`preview_levels`]).

use std::collections::VecDeque;

use serde_json::{Value, json};

use crate::attachments::human_size;
use crate::keymap::{DefaultKey, same_keys, validate_keys};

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

/// Each language code the catalog's models use, with its name in English
/// and in Spanish (the interface's languages).
const LANGUAGE_NAMES: &[(&str, &str, &str)] = &[
    ("af", "Afrikaans", "Afrikáans"),
    ("am", "Amharic", "Amárico"),
    ("ar", "Arabic", "Árabe"),
    ("as", "Assamese", "Asamés"),
    ("az", "Azerbaijani", "Azerbaiyano"),
    ("ba", "Bashkir", "Baskir"),
    ("be", "Belarusian", "Bielorruso"),
    ("bg", "Bulgarian", "Búlgaro"),
    ("bn", "Bengali", "Bengalí"),
    ("bo", "Tibetan", "Tibetano"),
    ("br", "Breton", "Bretón"),
    ("bs", "Bosnian", "Bosnio"),
    ("ca", "Catalan", "Catalán"),
    ("cs", "Czech", "Checo"),
    ("cy", "Welsh", "Galés"),
    ("da", "Danish", "Danés"),
    ("de", "German", "Alemán"),
    ("el", "Greek", "Griego"),
    ("en", "English", "Inglés"),
    ("es", "Spanish", "Español"),
    ("et", "Estonian", "Estonio"),
    ("eu", "Basque", "Euskera"),
    ("fa", "Persian", "Persa"),
    ("fi", "Finnish", "Finés"),
    ("fil", "Filipino", "Filipino"),
    ("fo", "Faroese", "Feroés"),
    ("fr", "French", "Francés"),
    ("gl", "Galician", "Gallego"),
    ("gu", "Gujarati", "Guyaratí"),
    ("ha", "Hausa", "Hausa"),
    ("haw", "Hawaiian", "Hawaiano"),
    ("he", "Hebrew", "Hebreo"),
    ("hi", "Hindi", "Hindi"),
    ("hr", "Croatian", "Croata"),
    ("ht", "Haitian Creole", "Criollo haitiano"),
    ("hu", "Hungarian", "Húngaro"),
    ("hy", "Armenian", "Armenio"),
    ("id", "Indonesian", "Indonesio"),
    ("is", "Icelandic", "Islandés"),
    ("it", "Italian", "Italiano"),
    ("ja", "Japanese", "Japonés"),
    // Whisper's code for Javanese (ISO 639-1 says `jv`).
    ("jw", "Javanese", "Javanés"),
    ("ka", "Georgian", "Georgiano"),
    ("kk", "Kazakh", "Kazajo"),
    ("km", "Khmer", "Jemer"),
    ("kn", "Kannada", "Canarés"),
    ("ko", "Korean", "Coreano"),
    ("la", "Latin", "Latín"),
    ("lb", "Luxembourgish", "Luxemburgués"),
    ("ln", "Lingala", "Lingala"),
    ("lo", "Lao", "Lao"),
    ("lt", "Lithuanian", "Lituano"),
    ("lv", "Latvian", "Letón"),
    ("mg", "Malagasy", "Malgache"),
    ("mi", "Maori", "Maorí"),
    ("mk", "Macedonian", "Macedonio"),
    ("ml", "Malayalam", "Malayalam"),
    ("mn", "Mongolian", "Mongol"),
    ("mr", "Marathi", "Maratí"),
    ("ms", "Malay", "Malayo"),
    ("mt", "Maltese", "Maltés"),
    ("my", "Burmese", "Birmano"),
    ("ne", "Nepali", "Nepalí"),
    ("nl", "Dutch", "Neerlandés"),
    ("nn", "Norwegian Nynorsk", "Noruego nynorsk"),
    ("no", "Norwegian", "Noruego"),
    ("oc", "Occitan", "Occitano"),
    ("pa", "Punjabi", "Panyabí"),
    ("pl", "Polish", "Polaco"),
    ("ps", "Pashto", "Pastún"),
    ("pt", "Portuguese", "Portugués"),
    ("ro", "Romanian", "Rumano"),
    ("ru", "Russian", "Ruso"),
    ("sa", "Sanskrit", "Sánscrito"),
    ("sd", "Sindhi", "Sindi"),
    ("si", "Sinhala", "Cingalés"),
    ("sk", "Slovak", "Eslovaco"),
    ("sl", "Slovenian", "Esloveno"),
    ("sn", "Shona", "Shona"),
    ("so", "Somali", "Somalí"),
    ("sq", "Albanian", "Albanés"),
    ("sr", "Serbian", "Serbio"),
    ("su", "Sundanese", "Sundanés"),
    ("sv", "Swedish", "Sueco"),
    ("sw", "Swahili", "Suajili"),
    ("ta", "Tamil", "Tamil"),
    ("te", "Telugu", "Telugu"),
    ("tg", "Tajik", "Tayiko"),
    ("th", "Thai", "Tailandés"),
    ("tk", "Turkmen", "Turcomano"),
    ("tl", "Tagalog", "Tagalo"),
    ("tr", "Turkish", "Turco"),
    ("tt", "Tatar", "Tártaro"),
    ("uk", "Ukrainian", "Ucraniano"),
    ("ur", "Urdu", "Urdu"),
    ("uz", "Uzbek", "Uzbeko"),
    ("vi", "Vietnamese", "Vietnamita"),
    ("yi", "Yiddish", "Yidis"),
    ("yo", "Yoruba", "Yoruba"),
    ("yue", "Cantonese", "Cantonés"),
    ("zh", "Chinese", "Chino"),
];

/// The name of the language `code` (`es`, `en-US`) in the interface
/// language `ui`: "Spanish", "English (US)" in English; "Español",
/// "Inglés (US)" in Spanish. Any other interface language reads English;
/// a code the table doesn't know reads as itself.
pub fn language_name(code: &str, ui: &str) -> String {
    let (base, region) = match code.split_once('-') {
        Some((base, region)) => (base, Some(region)),
        None => (code, None),
    };
    let Some(&(_, english, spanish)) = LANGUAGE_NAMES
        .iter()
        .find(|(known, _, _)| known.eq_ignore_ascii_case(base))
    else {
        return code.to_string();
    };
    let name = if ui == "es" { spanish } else { english };
    match region {
        Some(region) => format!("{name} ({})", region.to_ascii_uppercase()),
        None => name.to_string(),
    }
}

/// A name as it sorts: lowercase, an accented letter as its letter.
fn sort_key(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

/// One entry of a language list: the code saved, the name shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageChoice {
    pub code: String,
    pub name: String,
}

/// The languages a list offers: each of `codes` (the model's) and of
/// `keep` (chosen earlier, though the model may not list them), once,
/// named in `ui` and in the order of their names.
pub fn language_choices(codes: &[String], keep: &[String], ui: &str) -> Vec<LanguageChoice> {
    let mut choices: Vec<LanguageChoice> = Vec::new();
    for code in codes.iter().chain(keep) {
        if !choices.iter().any(|choice| &choice.code == code) {
            choices.push(LanguageChoice {
                code: code.clone(),
                name: language_name(code, ui),
            });
        }
    }
    choices.sort_by_cached_key(|choice| (sort_key(&choice.name), choice.code.clone()));
    choices
}

/// Whether the active model's languages can be listed yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelLanguages {
    /// No model chosen, or the catalog doesn't list it.
    NoModel,
    /// A model is chosen and the catalog hasn't come yet: its languages
    /// are on their way (a neutral wait, never "choose a model").
    Loading,
    /// The catalog lists the chosen model.
    Known,
}

/// Whether the chosen model's languages can be listed: `model_chosen`,
/// `catalog_known` (the server's catalog came) and `in_catalog` (it lists
/// the chosen model).
pub fn model_languages(
    model_chosen: bool,
    catalog_known: bool,
    in_catalog: bool,
) -> ModelLanguages {
    if !model_chosen {
        ModelLanguages::NoModel
    } else if !catalog_known {
        ModelLanguages::Loading
    } else if in_catalog {
        ModelLanguages::Known
    } else {
        ModelLanguages::NoModel
    }
}

/// Interleaved frames of `channels` channels averaged into one, added to
/// `out`: what the microphone hears, in mono. A partial frame at the end
/// is dropped; one channel is copied as it is.
pub fn downmix(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
    let channels = channels.max(1);
    out.extend(
        interleaved
            .chunks_exact(channels)
            .map(|frame| frame.iter().sum::<f32>() / channels as f32),
    );
}

/// Mono audio from one sample rate to another as it arrives, a block at a
/// time, the blocks' boundaries never showing in what comes out. Each
/// output sample is the average of the input it spans (a box filter, so
/// 48 kHz speech folds into 16 kHz without its highs aliasing back much);
/// from a lower rate each input sample is held for the outputs it spans.
#[derive(Clone, Debug)]
pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// How much input the output sample being made has taken so far.
    filled: f64,
    /// The input it took, weighted by how much of each.
    sum: f64,
}

impl Resampler {
    /// From `from` Hz to `to` Hz (a zero rate counts as 1 Hz).
    pub fn new(from: u32, to: u32) -> Self {
        Self {
            step: f64::from(from.max(1)) / f64::from(to.max(1)),
            filled: 0.,
            sum: 0.,
        }
    }

    /// Take `mono` and add the output samples it completes to `out`.
    pub fn push(&mut self, mono: &[f32], out: &mut Vec<f32>) {
        /// Less input than this left over is rounding, not signal.
        const EPSILON: f64 = 1e-9;
        for &sample in mono {
            let mut left = 1.0_f64;
            while left > EPSILON {
                let take = left.min(self.step - self.filled);
                self.sum += f64::from(sample) * take;
                self.filled += take;
                left -= take;
                if self.filled >= self.step - EPSILON {
                    out.push((self.sum / self.step) as f32);
                    self.sum = 0.;
                    self.filled = 0.;
                }
            }
        }
    }
}

/// Samples from -1.0 to 1.0 as 16-bit, clipped: what a transcription
/// carries.
pub fn to_pcm16(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|sample| {
            let sample = if sample.is_finite() { *sample } else { 0. };
            (sample.clamp(-1., 1.) * f32::from(i16::MAX)).round() as i16
        })
        .collect()
}

/// At or below this the wave lies flat: a quiet room.
const QUIET_DB: f32 = -50.;
/// At or above this the wave stands full: speaking up close.
const LOUD_DB: f32 = -10.;

/// How loud a window whose RMS is `rms` (full scale 1.0) looks, from 0
/// (at or below -50 dBFS) to 1 (at or above -10 dBFS), even steps of
/// decibels between.
pub fn loudness(rms: f32) -> f32 {
    if rms.is_nan() || rms <= 0. {
        return 0.;
    }
    if rms.is_infinite() {
        return 1.;
    }
    ((20. * rms.log10() - QUIET_DB) / (LOUD_DB - QUIET_DB)).clamp(0., 1.)
}

/// How fast the level rises toward a louder window, and falls toward a
/// quieter one (the share of the gap it closes per window).
const ATTACK: f32 = 0.7;
const RELEASE: f32 = 0.2;

/// The microphone's level, a window of samples at a time: the RMS of each
/// window as [`loudness`], smoothed (quick to rise, slower to fall, so
/// the wave doesn't flicker), the last few kept, oldest first.
#[derive(Clone, Debug)]
pub struct LevelMeter {
    /// Samples per window.
    window: usize,
    /// Levels kept.
    keep: usize,
    sum_squares: f64,
    count: usize,
    level: f32,
    levels: VecDeque<f32>,
}

impl LevelMeter {
    /// Windows of `window` samples (at least one), the last `keep` levels
    /// kept.
    pub fn new(window: usize, keep: usize) -> Self {
        Self {
            window: window.max(1),
            keep,
            sum_squares: 0.,
            count: 0,
            level: 0.,
            levels: VecDeque::with_capacity(keep),
        }
    }

    /// Take `samples`; every window they complete adds a level.
    pub fn push(&mut self, samples: &[f32]) {
        for &sample in samples {
            let sample = if sample.is_finite() { sample } else { 0. };
            self.sum_squares += f64::from(sample) * f64::from(sample);
            self.count += 1;
            if self.count < self.window {
                continue;
            }
            let rms = (self.sum_squares / self.window as f64).sqrt() as f32;
            let target = loudness(rms);
            let rate = if target > self.level { ATTACK } else { RELEASE };
            self.level += (target - self.level) * rate;
            self.levels.push_back(self.level);
            while self.levels.len() > self.keep {
                self.levels.pop_front();
            }
            self.sum_squares = 0.;
            self.count = 0;
        }
    }

    /// The levels kept, oldest first, each from 0 to 1.
    pub fn levels(&self) -> Vec<f32> {
        self.levels.iter().copied().collect()
    }
}

/// The lowest a voice wave's bar goes: silence still shows the wave.
pub const BAR_FLOOR: f32 = 0.12;

/// The voice wave's bar heights, `bars` of them from [`BAR_FLOOR`] to 1,
/// mirrored round the middle one (give an odd count): the middle bar is
/// the newest level and each step out one window older, tapered toward
/// the ends, so the wave spreads from the centre as the voice goes on.
/// Windows not heard yet are silence.
pub fn wave_bars(levels: &[f32], bars: usize) -> Vec<f32> {
    let half = bars / 2;
    (0..bars)
        .map(|bar| {
            let away = bar.abs_diff(half);
            let level = levels
                .len()
                .checked_sub(1 + away)
                .map_or(0., |ix| levels[ix])
                .clamp(0., 1.);
            let reach = away as f32 / half.max(1) as f32;
            let taper = 1. - 0.45 * reach * reach;
            BAR_FLOOR + (1. - BAR_FLOOR) * level * taper
        })
        .collect()
}

/// The level every bar of the resting wave stands at (reduced motion).
const STILL_LEVEL: f32 = 0.4;

/// The voice wave's `bars` heights for the microphone's `levels` now
/// ([`wave_bars`]); `still` (reduced motion), a resting shape that doesn't
/// follow them, so a redraw (the clock's, each second) never steps it.
pub fn wave_heights(levels: &[f32], bars: usize, still: bool) -> Vec<f32> {
    if still {
        return wave_bars(&vec![STILL_LEVEL; bars / 2 + 1], bars);
    }
    wave_bars(levels, bars)
}

/// How much of a mirrored bar its reflection under the line repeats.
const REFLECTION: f32 = 0.5;
/// How far the wave line swings from the middle at full height (of half
/// the box), so its stroke stays inside.
const LINE_SWING: f32 = 0.9;
/// The smallest and largest dot, as a share of the box's height.
pub const DOT_MIN: f32 = 0.18;
pub const DOT_MAX: f32 = 0.4;
/// The ring's radius in silence and at full voice, and its still core's,
/// as a share of the box's height (half of it reaches the edge).
const RING_MIN: f32 = 0.22;
const RING_MAX: f32 = 0.46;
const RING_CORE: f32 = 0.12;

/// A bar's height (from [`BAR_FLOOR`] to 1) as a level from 0 to 1.
fn bar_level(height: f32) -> f32 {
    ((height - BAR_FLOOR) / (1. - BAR_FLOOR)).clamp(0., 1.)
}

/// What a voice wave draws, in shares of its box, for one preset.
#[derive(Clone, Debug, PartialEq)]
pub enum WaveShape {
    /// A bar per height, centred on the middle line (today's wave).
    Bars(Vec<f32>),
    /// A bar per height rising from the middle line (its share of the
    /// upper half) over its reflection (its share of the lower half).
    Mirrored(Vec<(f32, f32)>),
    /// A line through these points, `x` and `y` from 0 to 1 (0.5 is the
    /// middle line), left to right, flat at both ends.
    Line(Vec<(f32, f32)>),
    /// A dot per other bar, each as wide as this share of the box's
    /// height.
    Dots(Vec<f32>),
    /// A ring whose radius follows the newest level round a still core,
    /// both as a share of the box's height.
    Ring { ring: f32, core: f32 },
}

/// What preset `style` draws for the bars' `heights` ([`wave_heights`]):
/// every preset reads the same heights, so each follows the voice and
/// each rests with reduced motion.
pub fn wave_shape(style: WaveStyle, heights: &[f32]) -> WaveShape {
    match style {
        WaveStyle::Bars => WaveShape::Bars(heights.to_vec()),
        WaveStyle::Mirrored => WaveShape::Mirrored(
            heights
                .iter()
                .map(|height| (*height, height * REFLECTION))
                .collect(),
        ),
        WaveStyle::Line => {
            let count = heights.len().max(1) as f32;
            let mut points = Vec::with_capacity(heights.len() + 2);
            points.push((0., 0.5));
            points.extend(heights.iter().enumerate().map(|(ix, height)| {
                let x = (ix as f32 + 0.5) / count;
                let swing = height.clamp(0., 1.) * LINE_SWING * 0.5;
                let y = if ix % 2 == 0 {
                    0.5 - swing
                } else {
                    0.5 + swing
                };
                (x, y)
            }));
            points.push((1., 0.5));
            WaveShape::Line(points)
        }
        WaveStyle::Dots => WaveShape::Dots(
            heights
                .iter()
                .step_by(2)
                .map(|height| DOT_MIN + (DOT_MAX - DOT_MIN) * bar_level(*height))
                .collect(),
        ),
        WaveStyle::Ring => {
            let newest = heights.get(heights.len() / 2).copied().unwrap_or(BAR_FLOOR);
            WaveShape::Ring {
                ring: RING_MIN + (RING_MAX - RING_MIN) * bar_level(newest),
                core: RING_CORE,
            }
        }
    }
}

/// The levels of a sample voice at `seconds`, `keep` of them a level
/// window (40 ms) apart, oldest first, each from 0 to 1: syllables inside
/// phrases, for the bubble's preview where no microphone listens.
pub fn preview_levels(seconds: f32, keep: usize) -> Vec<f32> {
    use std::f32::consts::TAU;
    (0..keep)
        .rev()
        .map(|back| {
            let t = seconds - back as f32 * 0.04;
            let syllable = (TAU * 2.3 * t).sin().abs();
            let phrase = 0.55 + 0.45 * (TAU * 0.31 * t).sin();
            (0.08 + 0.85 * syllable * phrase).clamp(0., 1.)
        })
        .collect()
}

/// How long a recording has run, as its clock shows it: "0:07", "4:59",
/// "12:00" (whole seconds, rounded down).
pub fn clock(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// A length of audio or time in seconds with one decimal: "4.1 s".
pub fn seconds(ms: u64) -> String {
    format!("{}.{} s", ms / 1000, (ms % 1000) / 100)
}

/// Where a take of the microphone is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Take {
    /// Nothing recorded or waited for.
    #[default]
    Idle,
    /// The microphone is on.
    Recording,
    /// What it heard was sent; the text with this number is awaited.
    Transcribing(u64),
}

/// A take's steps, numbering each take as it starts (its load and its
/// transcription carry that number), so an answer that comes after its
/// take was cancelled (or replaced) is told apart and dropped.
#[derive(Clone, Debug, Default)]
pub struct Takes {
    take: Take,
    /// The number of the last take started.
    last: u64,
}

impl Takes {
    pub fn now(&self) -> Take {
        self.take
    }

    /// Turn the microphone on, only from idle: the new take's number, or
    /// `None` when one is under way.
    pub fn start(&mut self) -> Option<u64> {
        if self.take != Take::Idle {
            return None;
        }
        self.last += 1;
        self.take = Take::Recording;
        Some(self.last)
    }

    /// Stop recording and wait for its text: the take's number, which its
    /// transcription carries, or `None` when nothing was recording.
    pub fn stop(&mut self) -> Option<u64> {
        if self.take != Take::Recording {
            return None;
        }
        self.take = Take::Transcribing(self.last);
        Some(self.last)
    }

    /// The load take `id` asked for as it started was refused: whether that
    /// ends the take. Only its own take, and only while it records: one
    /// that is transcribing waits for its transcription's own answer.
    pub fn load_refused(&mut self, id: u64) -> bool {
        let ends = self.take == Take::Recording && self.last == id;
        if ends {
            self.take = Take::Idle;
        }
        ends
    }

    /// Drop the take, recording or awaited: whether there was one. A text
    /// that comes for it later is not taken ([`Self::heard`]).
    pub fn cancel(&mut self) -> bool {
        let had = self.take != Take::Idle;
        self.take = Take::Idle;
        had
    }

    /// The answer to transcription `id` came (its text or its refusal):
    /// whether it is the one awaited; then the take is over.
    pub fn heard(&mut self, id: u64) -> bool {
        let awaited = self.take == Take::Transcribing(id);
        if awaited {
            self.take = Take::Idle;
        }
        awaited
    }
}

/// What pressing the microphone (or Enter, for Stop) does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicPress {
    /// Turn it on.
    Start,
    /// Stop and transcribe what it heard.
    Stop,
    /// Nothing: the text is on its way.
    Wait,
}

/// What a press does while the take is at `take`.
pub fn mic_press(take: Take) -> MicPress {
    match take {
        Take::Idle => MicPress::Start,
        Take::Recording => MicPress::Stop,
        Take::Transcribing(_) => MicPress::Wait,
    }
}

/// Key of the app's `settings.json` that holds the composer's dictation
/// shortcut: `{"keys": "ctrl-shift-space", "mode": "toggle"}`.
pub const SHORTCUT_SETTINGS_KEY: &str = "dictationShortcut";

/// The shortcut's keys until the user records others: Ctrl+Shift+Space
/// (⌃⇧Space on a Mac). Space is the push-to-talk key people expect, and
/// with Ctrl+Shift it is free everywhere the app looks: the app binds
/// Ctrl+Space as its leader and gpui-kit's fields bind Shift+Space, but
/// nothing binds Ctrl+Shift+Space, and neither macOS (⌃Space and ⌃⌥Space
/// switch input sources, ⌘Space is Spotlight, ⌃⌘Space the character
/// viewer), Windows (Win+Space and Ctrl+Space switch the keyboard or the
/// IME) nor GNOME or KDE Plasma (Super+Space) keep it by default.
pub const DEFAULT_SHORTCUT_KEYS: &str = "ctrl-shift-space";

/// How the shortcut records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShortcutMode {
    /// The first press starts a take, the next stops and transcribes it.
    #[default]
    Toggle,
    /// Push to talk: the take records while the keys are held down.
    Hold,
}

impl ShortcutMode {
    pub const ALL: [ShortcutMode; 2] = [ShortcutMode::Toggle, ShortcutMode::Hold];

    /// Its name in `settings.json`.
    pub fn as_str(self) -> &'static str {
        match self {
            ShortcutMode::Toggle => "toggle",
            ShortcutMode::Hold => "hold",
        }
    }

    pub fn to_json(self) -> Value {
        Value::from(self.as_str())
    }

    /// The voice toggle's saved mode: `mode` (what
    /// [`KEY_MODE_SETTINGS_KEY`] holds, `"toggle"` or `"hold"`); without
    /// one, the mode of the shortcut an older app saved (`legacy`, what
    /// [`SHORTCUT_SETTINGS_KEY`] holds; its keys are ignored, the toggle's
    /// are the keymap's); else Toggle.
    pub fn saved(mode: Option<&Value>, legacy: Option<&Value>) -> Self {
        fn read(value: &Value) -> Option<ShortcutMode> {
            match value.as_str()? {
                "toggle" => Some(ShortcutMode::Toggle),
                "hold" => Some(ShortcutMode::Hold),
                _ => None,
            }
        }
        mode.and_then(read)
            .or_else(|| legacy.and_then(|legacy| read(&legacy["mode"])))
            .unwrap_or_default()
    }
}

/// Key of the app's `settings.json` that holds how the composer's voice
/// toggle records from its keys ([`ShortcutMode`]): `"toggle"` or
/// `"hold"`. Its keys are the keymap's (`ToggleVoice`).
pub const KEY_MODE_SETTINGS_KEY: &str = "dictationKeyMode";

/// How long the keys must stay down in Hold for their release to stop the
/// recording: a shorter tap leaves it recording, as Toggle would, and the
/// next press stops it.
pub const HOLD_TAP: std::time::Duration = std::time::Duration::from_millis(300);

/// The composer's dictation shortcut: one chord, as a keymap spells it
/// (`ctrl-shift-space`, `cmd-` for ⌘ or Super), and how it records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictationShortcut {
    pub keys: String,
    pub mode: ShortcutMode,
}

impl Default for DictationShortcut {
    fn default() -> Self {
        Self {
            keys: DEFAULT_SHORTCUT_KEYS.to_string(),
            mode: ShortcutMode::Toggle,
        }
    }
}

impl DictationShortcut {
    /// The saved value: keys that aren't one chord read as the default
    /// keys, a mode other than `hold` as Toggle.
    pub fn from_json(value: &Value) -> Self {
        let keys = value["keys"]
            .as_str()
            .filter(|keys| chord(keys).is_some())
            .unwrap_or(DEFAULT_SHORTCUT_KEYS);
        let mode = match value["mode"].as_str() {
            Some("hold") => ShortcutMode::Hold,
            _ => ShortcutMode::Toggle,
        };
        Self {
            keys: keys.to_string(),
            mode,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"keys": self.keys, "mode": self.mode.as_str()})
    }

    /// Whether its keys are the default ones (Reset has nothing to do).
    pub fn default_keys(&self) -> bool {
        same_keys(&self.keys, DEFAULT_SHORTCUT_KEYS)
    }

    /// Whether a key going down as `stroke` (a keymap's spelling, `cmd-`
    /// for the platform key) presses these keys, whatever order the
    /// modifiers come in.
    pub fn pressed_by(&self, stroke: &str) -> bool {
        chord(stroke).is_some() && same_keys(&self.keys, stroke)
    }

    /// Whether `key` coming up (its name alone: `space`) is this chord's
    /// key; its modifiers may already be up.
    pub fn released_by(&self, key: &str) -> bool {
        chord(&self.keys).is_some_and(|(_, own)| own.eq_ignore_ascii_case(key))
    }
}

/// Why keys can't be the dictation shortcut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutRefusal {
    /// Not one chord: nothing, a sequence, or not modifiers and a key.
    NotOneChord,
    /// It would type or edit in the composer: it needs Ctrl, Alt or ⌘
    /// (Super), unless its key is a function key (F1…F24).
    NeedsModifier,
    /// It is the leader key, which starts the app's leader sequences.
    Leader,
    /// The app runs these on those keys now (or on sequences starting
    /// with them), each action and context once.
    Taken(Vec<DefaultKey>),
}

/// Why `keys` can't be the shortcut, given every binding the keymap runs
/// now (`bound`, in any context: the shortcut is taken ahead of them in
/// the composer, and would only puzzle elsewhere) and the `leader`; `None`
/// when they can.
pub fn shortcut_refusal(
    keys: &str,
    bound: &[DefaultKey],
    leader: Option<&str>,
) -> Option<ShortcutRefusal> {
    let Some((modifiers, key)) = chord(keys) else {
        return Some(ShortcutRefusal::NotOneChord);
    };
    let commands = modifiers
        .iter()
        .any(|m| !matches!(*m, "shift" | "fn" | "function"));
    if !commands && !function_key(key) {
        return Some(ShortcutRefusal::NeedsModifier);
    }
    if leader.is_some_and(|leader| same_keys(leader, keys)) {
        return Some(ShortcutRefusal::Leader);
    }
    let mut taken: Vec<DefaultKey> = Vec::new();
    for binding in bound {
        let first = binding.keys.split_whitespace().next().unwrap_or_default();
        let known = taken
            .iter()
            .any(|t| t.action == binding.action && t.context == binding.context);
        if same_keys(first, keys) && !known {
            taken.push(binding.clone());
        }
    }
    (!taken.is_empty()).then_some(ShortcutRefusal::Taken(taken))
}

/// `keys` as one chord: its modifiers and its key; `None` when it is not
/// one valid keystroke.
fn chord(keys: &str) -> Option<(Vec<&str>, &str)> {
    let mut strokes = keys.split_whitespace();
    let stroke = strokes.next()?;
    if strokes.next().is_some() || validate_keys(stroke).is_err() {
        return None;
    }
    let mut modifiers = Vec::new();
    let mut rest = stroke;
    while let Some((head, tail)) = rest.split_once('-') {
        if tail.is_empty() {
            break;
        }
        modifiers.push(head);
        rest = tail;
    }
    Some((modifiers, rest))
}

/// F1…F24: keys that type nothing, so they may stand alone.
fn function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n))
}

/// Key of the app's `settings.json` that holds the recording bubble's
/// look ([`BubbleStyle`]).
pub const BUBBLE_SETTINGS_KEY: &str = "dictationBubble";

/// How the bubble draws the voice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WaveStyle {
    /// Bars centred on a line (the bubble's first wave).
    #[default]
    Bars,
    /// Bars rising from a line over their reflection.
    Mirrored,
    /// A line swinging with the voice.
    Line,
    /// Dots swelling with the voice.
    Dots,
    /// A ring widening with the voice.
    Ring,
}

/// What color the voice wave takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BubbleColor {
    /// The theme's accent (`petal`), following the theme.
    #[default]
    Accent,
    /// The color the user picked ([`BubbleStyle::custom_color`]).
    Custom,
}

/// How big the bubble is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BubbleSize {
    Compact,
    #[default]
    Normal,
    Large,
}

/// The bubble's corners and buttons.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BubbleShape {
    /// The floating cards' rounded corners and the buttons' own.
    #[default]
    Rounded,
    /// Fully round ends, round buttons too.
    Pill,
}

/// Names saved for each choice, in its order; reading takes the first
/// whose name matches, and anything else is the default.
macro_rules! named {
    ($kind:ty, [$($value:path => $name:literal),+ $(,)?]) => {
        impl $kind {
            pub const ALL: [$kind; [$($name),+].len()] = [$($value),+];

            /// Its name in `settings.json`.
            pub fn as_str(self) -> &'static str {
                match self {
                    $($value => $name),+
                }
            }

            fn parse(value: &Value) -> Self {
                let name = value.as_str().unwrap_or_default();
                Self::ALL
                    .into_iter()
                    .find(|each| each.as_str() == name)
                    .unwrap_or_default()
            }
        }
    };
}

named!(WaveStyle, [
    WaveStyle::Bars => "bars",
    WaveStyle::Mirrored => "mirrored",
    WaveStyle::Line => "line",
    WaveStyle::Dots => "dots",
    WaveStyle::Ring => "ring",
]);
named!(BubbleColor, [BubbleColor::Accent => "accent", BubbleColor::Custom => "custom"]);
named!(BubbleSize, [
    BubbleSize::Compact => "compact",
    BubbleSize::Normal => "normal",
    BubbleSize::Large => "large",
]);
named!(BubbleShape, [BubbleShape::Rounded => "rounded", BubbleShape::Pill => "pill"]);

/// The voice wave's box at 100 % interface size, in px: how tall it is,
/// how wide each bar is and how far apart they stand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaveBox {
    pub height: f32,
    pub bar: f32,
    pub gap: f32,
}

impl WaveBox {
    /// How wide `bars` bars stand side by side: every preset takes this
    /// width, so changing it never moves the rest of the bubble.
    pub fn width(self, bars: usize) -> f32 {
        let bars = bars as f32;
        bars * self.bar + (bars - 1.).max(0.) * self.gap
    }
}

impl BubbleSize {
    /// Its wave's box; Normal is the bubble's first wave.
    pub fn wave_box(self) -> WaveBox {
        match self {
            BubbleSize::Compact => WaveBox {
                height: 15.,
                bar: 2.5,
                gap: 1.5,
            },
            BubbleSize::Normal => WaveBox {
                height: 20.,
                bar: 3.,
                gap: 2.,
            },
            BubbleSize::Large => WaveBox {
                height: 28.,
                bar: 4.,
                gap: 2.5,
            },
        }
    }
}

/// The recording bubble's look, saved in the app's `settings.json`
/// ([`BUBBLE_SETTINGS_KEY`]); the default is the bubble as it first came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BubbleStyle {
    pub wave: WaveStyle,
    pub color: BubbleColor,
    /// The custom color, `0xRRGGBB`, once one was picked; kept while the
    /// accent is used, so choosing Custom again brings it back.
    pub custom_color: Option<u32>,
    pub size: BubbleSize,
    pub shape: BubbleShape,
    /// The recording's clock (and how the shortcut stops it, beside it).
    pub show_time: bool,
    /// Stop and Cancel; without them the shortcut, the mic, Enter and Esc
    /// still stop or cancel.
    pub show_buttons: bool,
}

impl Default for BubbleStyle {
    fn default() -> Self {
        Self {
            wave: WaveStyle::default(),
            color: BubbleColor::default(),
            custom_color: None,
            size: BubbleSize::default(),
            shape: BubbleShape::default(),
            show_time: true,
            show_buttons: true,
        }
    }
}

impl BubbleStyle {
    /// The saved value: each field read on its own, anything missing or
    /// unknown its default.
    pub fn from_json(value: &Value) -> Self {
        let flag = |key: &str| value[key].as_bool().unwrap_or(true);
        Self {
            wave: WaveStyle::parse(&value["wave"]),
            color: BubbleColor::parse(&value["color"]),
            custom_color: crate::panel_borders::color_from_json(Some(&value["customColor"])),
            size: BubbleSize::parse(&value["size"]),
            shape: BubbleShape::parse(&value["shape"]),
            show_time: flag("showTime"),
            show_buttons: flag("showButtons"),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "wave": self.wave.as_str(),
            "color": self.color.as_str(),
            "size": self.size.as_str(),
            "shape": self.shape.as_str(),
            "showTime": self.show_time,
            "showButtons": self.show_buttons,
        });
        if let Some(rgb) = self.custom_color {
            value["customColor"] = crate::panel_borders::color_to_json(rgb);
        }
        value
    }
}

/// What a press or a release of the voice toggle's keys does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutAct {
    Start,
    Stop,
    Nothing,
}

/// The voice toggle's keys as a composer sees them go down and up: when
/// they went down (until they come up, every press is the system
/// repeating them), and whether the recording under way was started by
/// holding them (Hold), so letting go stops it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShortcutKeys {
    holding: bool,
    pressed: Option<std::time::Instant>,
}

impl ShortcutKeys {
    /// Whether the recording under way records while the keys are held.
    pub fn holding(&self) -> bool {
        self.holding
    }

    /// Whether the keys are down (their release not seen yet).
    pub fn pressed(&self) -> bool {
        self.pressed.is_some()
    }

    /// The keys went down at `now` in `mode` while the mic is at `phase`.
    /// Until they come up, another press is a repeat and does nothing.
    pub fn down(
        &mut self,
        mode: ShortcutMode,
        phase: crate::voice::VoicePhase,
        now: std::time::Instant,
    ) -> ShortcutAct {
        use crate::voice::VoicePhase;
        if self.pressed.is_some() {
            return ShortcutAct::Nothing;
        }
        self.pressed = Some(now);
        match phase {
            VoicePhase::Idle => {
                self.holding = mode == ShortcutMode::Hold;
                ShortcutAct::Start
            }
            // In Hold, a recording the mic button started (or one a tap
            // left running) stops on the next press.
            VoicePhase::Starting | VoicePhase::Recording => {
                self.holding = false;
                ShortcutAct::Stop
            }
            VoicePhase::Transcribing => {
                self.holding = false;
                ShortcutAct::Nothing
            }
        }
    }

    /// The keys came up at `now`: Stop when they started the recording in
    /// Hold and stayed down at least [`HOLD_TAP`]; a shorter tap leaves it
    /// recording. Whether there is still something to stop is the
    /// caller's to know.
    pub fn up(&mut self, now: std::time::Instant) -> ShortcutAct {
        let held = self
            .pressed
            .take()
            .map(|at| now.saturating_duration_since(at));
        if std::mem::take(&mut self.holding) && held.is_some_and(|held| held >= HOLD_TAP) {
            ShortcutAct::Stop
        } else {
            ShortcutAct::Nothing
        }
    }

    /// Forget the keys: their release went where the composer can't see
    /// it (it lost the focus), so the next press counts as one.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(list: &[&str]) -> Vec<String> {
        list.iter().map(|code| code.to_string()).collect()
    }

    /// S13: a language reads by its name in the interface language, a
    /// region after it; any other interface language reads English, and a
    /// code nobody named reads as itself.
    #[test]
    fn a_language_reads_by_its_name_in_the_interface_language() {
        assert_eq!(language_name("es", "en"), "Spanish");
        assert_eq!(language_name("es", "es"), "Español");
        assert_eq!(language_name("en", "es"), "Inglés");
        assert_eq!(language_name("de", "fr"), "German");
        assert_eq!(language_name("yue", "en"), "Cantonese");
        assert_eq!(language_name("fil", "es"), "Filipino");
        assert_eq!(language_name("en-US", "en"), "English (US)");
        assert_eq!(language_name("pt-br", "es"), "Portugués (BR)");
        assert_eq!(language_name("ES", "en"), "Spanish");
        assert_eq!(language_name("xx", "en"), "xx");
        assert_eq!(language_name("xx-YY", "es"), "xx-YY");
    }

    /// Every code the catalog's models use has a name in both languages,
    /// and the table names each code once.
    #[test]
    fn every_catalog_language_has_a_name() {
        let catalog = "af am ar as az ba be bg bn bo br bs ca cs cy da de el en es et eu fa fi \
            fil fo fr gl gu ha haw he hi hr ht hu hy id is it ja jw ka kk km kn ko la lb ln lo \
            lt lv mg mi mk ml mn mr ms mt my ne nl nn no oc pa pl ps pt ro ru sa sd si sk sl sn \
            so sq sr su sv sw ta te tg th tk tl tr tt uk ur uz vi yi yo yue zh";
        for code in catalog.split_whitespace() {
            for ui in ["en", "es"] {
                assert_ne!(language_name(code, ui), code, "{code} in {ui}");
            }
        }
        let mut seen = std::collections::HashSet::new();
        for (code, _, _) in LANGUAGE_NAMES {
            assert!(seen.insert(*code), "{code} named twice");
        }
    }

    /// S13: the list holds each of the model's languages and the ones kept
    /// (a fixed language the model doesn't list), once, in the order of
    /// their names in the interface language, accents read as their
    /// letters ("Árabe" before "Búlgaro").
    #[test]
    fn the_language_list_is_ordered_by_name_and_keeps_the_chosen_one() {
        let model = codes(&["en", "es", "ar", "bg", "es"]);
        let names = |list: Vec<LanguageChoice>| {
            list.into_iter()
                .map(|choice| format!("{}={}", choice.code, choice.name))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(language_choices(&model, &[], "en")),
            ["ar=Arabic", "bg=Bulgarian", "en=English", "es=Spanish"]
        );
        assert_eq!(
            names(language_choices(&model, &codes(&["en-US"]), "es")),
            [
                "ar=Árabe",
                "bg=Búlgaro",
                "es=Español",
                "en=Inglés",
                "en-US=Inglés (US)"
            ]
        );
        assert_eq!(
            names(language_choices(&model, &codes(&["es"]), "en")).len(),
            4,
            "a kept language the model lists shows once"
        );
        assert!(language_choices(&[], &[], "en").is_empty());
    }

    fn bound(keys: &str, action: &str, context: Option<&str>) -> DefaultKey {
        DefaultKey {
            keys: keys.into(),
            action: action.into(),
            context: context.map(Into::into),
        }
    }

    /// S12: the saved shortcut reads back as it was written; anything
    /// else reads as Ctrl+Shift+Space in Toggle, the default.
    #[test]
    fn the_shortcut_round_trips_and_falls_back_to_the_default() {
        let hold = DictationShortcut {
            keys: "alt-f9".into(),
            mode: ShortcutMode::Hold,
        };
        assert_eq!(hold.to_json(), json!({"keys": "alt-f9", "mode": "hold"}));
        assert_eq!(DictationShortcut::from_json(&hold.to_json()), hold);
        let default = DictationShortcut::default();
        assert_eq!(default.keys, "ctrl-shift-space");
        assert_eq!(default.mode, ShortcutMode::Toggle);
        assert!(default.default_keys());
        assert!(!hold.default_keys());
        assert_eq!(
            default.to_json(),
            json!({"keys": "ctrl-shift-space", "mode": "toggle"})
        );
        for broken in [
            Value::Null,
            json!("ctrl-d"),
            json!({}),
            json!({"keys": 3, "mode": "sometimes"}),
            json!({"keys": "ctrl-a b"}),
            json!({"keys": "ctrl-"}),
        ] {
            assert_eq!(DictationShortcut::from_json(&broken), default, "{broken}");
        }
        // Each half falls back on its own.
        assert_eq!(
            DictationShortcut::from_json(&json!({"keys": "ctrl-alt-d", "mode": 1})),
            DictationShortcut {
                keys: "ctrl-alt-d".into(),
                mode: ShortcutMode::Toggle,
            }
        );
        assert_eq!(
            DictationShortcut::from_json(&json!({"mode": "hold"})).mode,
            ShortcutMode::Hold
        );
        assert_eq!(ShortcutMode::Toggle.as_str(), "toggle");
        assert_eq!(ShortcutMode::Hold.as_str(), "hold");
    }

    /// The chord matches a key going down with its modifiers in any order,
    /// and its key coming up with or without them.
    #[test]
    fn a_press_matches_the_whole_chord_and_a_release_its_key() {
        let shortcut = DictationShortcut::default();
        assert!(shortcut.pressed_by("ctrl-shift-space"));
        assert!(shortcut.pressed_by("shift-ctrl-space"));
        assert!(!shortcut.pressed_by("ctrl-space"));
        assert!(!shortcut.pressed_by("ctrl-shift-alt-space"));
        assert!(!shortcut.pressed_by("ctrl-shift-d"));
        assert!(shortcut.released_by("space"));
        assert!(!shortcut.released_by("shift"));
        assert!(!shortcut.released_by("d"));
        let f9 = DictationShortcut {
            keys: "f9".into(),
            mode: ShortcutMode::Hold,
        };
        assert!(f9.pressed_by("f9"));
        assert!(!f9.pressed_by("shift-f9"));
        assert!(f9.released_by("f9"));
        // A chord on `-` itself.
        let minus = DictationShortcut {
            keys: "cmd--".into(),
            mode: ShortcutMode::Toggle,
        };
        assert!(minus.pressed_by("cmd--"));
        assert!(minus.released_by("-"));
    }

    /// S12: keys another binding runs (or starts a sequence with), the
    /// leader, keys that would type in the composer and anything that
    /// isn't one chord are refused; free chords and function keys pass.
    #[test]
    fn the_shortcut_refuses_taken_typing_and_leader_keys() {
        let keymap = [
            bound("ctrl-t", "gentle::NewTab", None),
            bound("ctrl-a", "input::SelectAll", Some("Input")),
            bound("ctrl-a", "input::SelectAll", Some("Input")),
            bound("ctrl-alt-w j", "gentle::FocusDown", Some("GentleWorkspace")),
            bound("ctrl-space h", "gentle::FocusLeft", None),
        ];
        let leader = Some("ctrl-space");
        let refusal = |keys: &str| shortcut_refusal(keys, &keymap, leader);
        assert_eq!(refusal("ctrl-shift-space"), None);
        assert_eq!(refusal("f9"), None);
        assert_eq!(refusal("alt-f9"), None);
        assert_eq!(refusal("cmd-shift-d"), None);
        assert_eq!(
            refusal("ctrl-t"),
            Some(ShortcutRefusal::Taken(vec![keymap[0].clone()]))
        );
        // Modifiers in another order are the same keys; each action once.
        assert_eq!(
            refusal("ctrl-a"),
            Some(ShortcutRefusal::Taken(vec![keymap[1].clone()]))
        );
        // The first keys of a sequence are taken too.
        assert_eq!(
            refusal("alt-ctrl-w"),
            Some(ShortcutRefusal::Taken(vec![keymap[3].clone()]))
        );
        assert_eq!(refusal("ctrl-space"), Some(ShortcutRefusal::Leader));
        // With the leader off, its old keys are free unless bound.
        assert_eq!(shortcut_refusal("ctrl-space", &keymap[..4], None), None);
        for typing in [
            "d",
            "shift-d",
            "space",
            "shift-space",
            "enter",
            "escape",
            "fn-a",
        ] {
            assert_eq!(
                refusal(typing),
                Some(ShortcutRefusal::NeedsModifier),
                "{typing}"
            );
        }
        for broken in ["", "ctrl-a b", "ctrl-", "ctrl-shift", "hyper-x"] {
            assert_eq!(
                refusal(broken),
                Some(ShortcutRefusal::NotOneChord),
                "{broken:?}"
            );
        }
    }

    /// S4 (voice-gpu): the voice toggle's mode is saved on its own key;
    /// without it, the mode of the shortcut an older app saved is kept
    /// (its keys are ignored: the toggle's keys are the keymap's); else
    /// Toggle.
    #[test]
    fn the_key_mode_reads_its_own_key_then_the_old_shortcut_s_mode() {
        let hold = json!("hold");
        let toggle = json!("toggle");
        let old_hold = json!({"keys": "f9", "mode": "hold"});
        assert_eq!(KEY_MODE_SETTINGS_KEY, "dictationKeyMode");
        assert_eq!(ShortcutMode::saved(None, None), ShortcutMode::Toggle);
        assert_eq!(ShortcutMode::saved(Some(&hold), None), ShortcutMode::Hold);
        assert_eq!(
            ShortcutMode::saved(Some(&toggle), Some(&old_hold)),
            ShortcutMode::Toggle,
            "the new key wins"
        );
        assert_eq!(
            ShortcutMode::saved(None, Some(&old_hold)),
            ShortcutMode::Hold
        );
        assert_eq!(
            ShortcutMode::saved(None, Some(&json!({"keys": "ctrl-shift-space"}))),
            ShortcutMode::Toggle
        );
        for broken in [json!(null), json!(1), json!("sometimes"), json!({})] {
            assert_eq!(
                ShortcutMode::saved(Some(&broken), Some(&old_hold)),
                ShortcutMode::Hold,
                "{broken} falls back to the old mode"
            );
            assert_eq!(
                ShortcutMode::saved(Some(&broken), Some(&broken)),
                ShortcutMode::Toggle,
                "{broken}"
            );
        }
        assert_eq!(ShortcutMode::Hold.to_json(), hold);
        assert_eq!(ShortcutMode::Toggle.to_json(), toggle);
    }

    /// S4 Hold: a press starts, its release stops once held past the tap
    /// threshold; repeats while the keys are down do nothing; a quick tap
    /// keeps it recording, so the next press stops it; a press while a
    /// clicked recording runs stops it and its release does nothing;
    /// nothing while the text is on its way.
    #[test]
    fn hold_records_while_the_keys_are_down() {
        use crate::voice::VoicePhase;
        use std::time::{Duration, Instant};

        let hold = ShortcutMode::Hold;
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        assert_eq!(HOLD_TAP, Duration::from_millis(300));

        let mut keys = ShortcutKeys::default();
        assert!(!keys.pressed());
        assert_eq!(keys.down(hold, VoicePhase::Idle, at(0)), ShortcutAct::Start);
        assert!(keys.holding() && keys.pressed());
        // The system repeating the held keys.
        assert_eq!(
            keys.down(hold, VoicePhase::Recording, at(40)),
            ShortcutAct::Nothing
        );
        assert!(keys.holding());
        assert_eq!(keys.up(at(300)), ShortcutAct::Stop);
        assert!(!keys.holding() && !keys.pressed());
        assert_eq!(keys.up(at(400)), ShortcutAct::Nothing, "one release");

        // A tap: it keeps recording, and the next press stops it.
        let mut keys = ShortcutKeys::default();
        assert_eq!(keys.down(hold, VoicePhase::Idle, at(0)), ShortcutAct::Start);
        assert_eq!(keys.up(at(299)), ShortcutAct::Nothing);
        assert!(!keys.holding());
        assert_eq!(
            keys.down(hold, VoicePhase::Recording, at(900)),
            ShortcutAct::Stop
        );
        assert!(!keys.holding());
        assert_eq!(keys.up(at(2_000)), ShortcutAct::Nothing);

        // A recording the mic started (or the Shell still opening it): a
        // press stops it.
        let mut keys = ShortcutKeys::default();
        assert_eq!(
            keys.down(hold, VoicePhase::Starting, at(0)),
            ShortcutAct::Stop
        );
        assert_eq!(keys.up(at(1_000)), ShortcutAct::Nothing);

        // Nothing while its text is on its way; its release neither.
        let mut keys = ShortcutKeys::default();
        assert_eq!(
            keys.down(hold, VoicePhase::Transcribing, at(0)),
            ShortcutAct::Nothing
        );
        assert!(!keys.holding());
        assert_eq!(keys.up(at(1_000)), ShortcutAct::Nothing);

        // The keys went up where the composer couldn't see (it lost the
        // focus): forgotten, so the next press counts.
        let mut keys = ShortcutKeys::default();
        assert_eq!(keys.down(hold, VoicePhase::Idle, at(0)), ShortcutAct::Start);
        keys.reset();
        assert!(!keys.holding() && !keys.pressed());
        assert_eq!(
            keys.down(hold, VoicePhase::Recording, at(5_000)),
            ShortcutAct::Stop
        );
    }

    /// Toggle: every press starts or stops; its release does nothing.
    #[test]
    fn toggle_keys_never_stop_on_release() {
        use crate::voice::VoicePhase;
        use std::time::{Duration, Instant};

        let toggle = ShortcutMode::Toggle;
        let t0 = Instant::now();
        let mut keys = ShortcutKeys::default();
        assert_eq!(keys.down(toggle, VoicePhase::Idle, t0), ShortcutAct::Start);
        assert!(!keys.holding());
        assert_eq!(keys.up(t0 + Duration::from_secs(2)), ShortcutAct::Nothing);
        assert_eq!(
            keys.down(toggle, VoicePhase::Recording, t0 + Duration::from_secs(3)),
            ShortcutAct::Stop
        );
    }

    #[test]
    fn stereo_and_wider_frames_average_into_one_channel() {
        let mut out = Vec::new();
        downmix(&[1., 0., 0.5, 0.5, -1., 1., 0.25], 2, &mut out);
        // The odd sample at the end is half a frame: dropped.
        assert_eq!(out, [0.5, 0.5, 0.]);
        let mut out = vec![9.];
        downmix(&[0.3, 0.3, 0.3, 0.6, 0., 0.], 3, &mut out);
        // Added after what `out` held.
        assert_eq!(out.len(), 3);
        assert!((out[1] - 0.3).abs() < 1e-6 && (out[2] - 0.2).abs() < 1e-6);
        let mut out = Vec::new();
        downmix(&[0.1, -0.2], 1, &mut out);
        assert_eq!(out, [0.1, -0.2]);
        // No channels counts as one.
        let mut out = Vec::new();
        downmix(&[0.4], 0, &mut out);
        assert_eq!(out, [0.4]);
    }

    #[test]
    fn from_48_khz_each_output_averages_the_three_inputs_it_spans() {
        let mut resampler = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        resampler.push(&[1., 1., 1., 0., 0., 0., 3., 0., 0.], &mut out);
        assert_eq!(out, [1., 0., 1.]);
        // Fed in odd blocks it gives the same as fed whole.
        let input: Vec<f32> = (0..999).map(|i| ((i * 7) % 13) as f32 / 13.).collect();
        let mut whole = Vec::new();
        Resampler::new(48_000, 16_000).push(&input, &mut whole);
        let mut blocks = Vec::new();
        let mut resampler = Resampler::new(48_000, 16_000);
        for block in input.chunks(37) {
            resampler.push(block, &mut blocks);
        }
        assert_eq!(whole.len(), 333);
        assert_eq!(whole, blocks);
    }

    #[test]
    fn odd_rates_keep_the_length_and_a_steady_level() {
        // One second at 44.1 kHz is one second at 16 kHz.
        let mut out = Vec::new();
        let mut resampler = Resampler::new(44_100, 16_000);
        for _ in 0..10 {
            resampler.push(&[0.5; 4_410], &mut out);
        }
        assert!((15_999..=16_000).contains(&out.len()), "{}", out.len());
        assert!(out.iter().all(|s| (s - 0.5).abs() < 1e-5));
        // From 8 kHz each input is held for the two outputs it spans.
        let mut out = Vec::new();
        Resampler::new(8_000, 16_000).push(&[0.5, -0.5], &mut out);
        assert_eq!(out, [0.5, 0.5, -0.5, -0.5]);
        // The same rate is the same audio.
        let mut out = Vec::new();
        Resampler::new(16_000, 16_000).push(&[0.1, 0.2, 0.3], &mut out);
        assert_eq!(out, [0.1, 0.2, 0.3]);
    }

    #[test]
    fn pcm16_clips_and_rounds() {
        assert_eq!(
            to_pcm16(&[0., 1., -1., 2., -2., 0.5, f32::NAN]),
            [0, 32_767, -32_767, 32_767, -32_767, 16_384, 0]
        );
    }

    #[test]
    fn loudness_maps_minus_50_to_minus_10_dbfs_onto_the_wave() {
        assert_eq!(loudness(0.), 0.);
        assert_eq!(loudness(-0.5), 0.);
        assert_eq!(loudness(f32::NAN), 0.);
        // -60 dBFS: below the quiet floor.
        assert_eq!(loudness(0.001), 0.);
        // -40 dBFS: a quarter of the way.
        assert!((loudness(0.01) - 0.25).abs() < 1e-4);
        // -20 dBFS: three quarters.
        assert!((loudness(0.1) - 0.75).abs() < 1e-4);
        assert_eq!(loudness(1.), 1.);
        assert_eq!(loudness(4.), 1.);
    }

    #[test]
    fn the_meter_gives_one_smoothed_level_per_window_and_keeps_the_last() {
        // Windows of 4 samples, 3 levels kept.
        let mut meter = LevelMeter::new(4, 3);
        meter.push(&[0.; 3]);
        assert!(meter.levels().is_empty(), "no window complete yet");
        // Completing the window with a loud sample... is still the RMS of
        // the whole window.
        meter.push(&[1.]);
        let first = meter.levels();
        assert_eq!(first.len(), 1);
        // RMS 0.5 is about -6 dBFS: full, reached at the attack's share.
        assert!((first[0] - ATTACK).abs() < 1e-4, "{first:?}");
        // Loud windows rise quickly toward full.
        meter.push(&[0.5; 4]);
        let rising = meter.levels();
        assert!(rising[1] > rising[0] && rising[1] <= 1.);
        // Silence falls slowly, never at once.
        meter.push(&[0.; 4]);
        let falling = meter.levels();
        assert_eq!(falling.len(), 3);
        assert!(falling[2] < falling[1] && falling[2] > 0.5, "{falling:?}");
        // Only the last three are kept, oldest first.
        meter.push(&[0.; 8]);
        let kept = meter.levels();
        assert_eq!(kept.len(), 3);
        assert!(kept[0] > kept[1] && kept[1] > kept[2]);
    }

    #[test]
    fn the_wave_mirrors_the_newest_level_from_its_middle_bar() {
        // Silence, or nothing heard yet: every bar at the floor.
        assert_eq!(wave_bars(&[], 5), [BAR_FLOOR; 5]);
        assert_eq!(wave_bars(&[0.; 9], 5), [BAR_FLOOR; 5]);
        // The middle bar is the newest level, full height at full level.
        let bars = wave_bars(&[0., 0., 1.], 7);
        assert_eq!(bars.len(), 7);
        assert_eq!(bars[3], 1.);
        // Each side is the same, older windows further out.
        for i in 0..3 {
            assert_eq!(bars[i], bars[6 - i]);
        }
        assert_eq!(bars[2], BAR_FLOOR, "the window before was silent");
        let bars = wave_bars(&[1., 1., 1., 1.], 7);
        // Full everywhere, tapered toward the ends but above the floor.
        assert!(bars[3] > bars[2] && bars[2] > bars[1] && bars[1] > bars[0]);
        assert!(bars[0] > BAR_FLOOR);
        // Levels out of range stay within the floor and full.
        let bars = wave_bars(&[5., -3.], 3);
        let outer = BAR_FLOOR + (1. - BAR_FLOOR) * (1. - 0.45);
        assert_eq!(bars, [outer, BAR_FLOOR, outer]);
        // One bar is the newest level.
        assert_eq!(wave_bars(&[0.5, 1.], 1), [1.]);
    }

    #[test]
    fn the_clock_counts_whole_minutes_and_seconds() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(7_999), "0:07");
        assert_eq!(clock(299_999), "4:59");
        assert_eq!(clock(300_000), "5:00");
        assert_eq!(clock(720_000), "12:00");
        assert_eq!(seconds(4_060), "4.0 s");
        assert_eq!(seconds(4_160), "4.1 s");
        assert_eq!(seconds(38), "0.0 s");
        assert_eq!(seconds(61_900), "61.9 s");
    }

    #[test]
    fn a_take_records_then_awaits_its_own_text_once() {
        let mut takes = Takes::default();
        assert_eq!(takes.now(), Take::Idle);
        assert_eq!(mic_press(takes.now()), MicPress::Start);
        // Nothing to stop or hear while idle.
        assert_eq!(takes.stop(), None);
        assert!(!takes.heard(1));
        assert_eq!(takes.start(), Some(1));
        assert_eq!(takes.start(), None, "already recording");
        assert_eq!(mic_press(takes.now()), MicPress::Stop);
        let first = takes.stop().unwrap();
        assert_eq!(takes.now(), Take::Transcribing(first));
        assert_eq!(first, 1, "the take's own number");
        assert_eq!(mic_press(takes.now()), MicPress::Wait);
        assert_eq!(takes.start(), None, "its text is on its way");
        assert_eq!(takes.stop(), None);
        // Another transcription's reply is not this one's.
        assert!(!takes.heard(first + 1));
        assert!(takes.heard(first));
        assert_eq!(takes.now(), Take::Idle);
        // Heard once only.
        assert!(!takes.heard(first));
    }

    #[test]
    fn a_cancelled_take_drops_its_late_text_and_numbers_the_next_anew() {
        let mut takes = Takes::default();
        assert!(!takes.cancel(), "nothing to cancel");
        // Cancel while recording: nothing is sent.
        takes.start();
        assert!(takes.cancel());
        assert_eq!(takes.now(), Take::Idle);
        // Cancel while transcribing: its text, when it comes, is dropped.
        takes.start();
        let first = takes.stop().unwrap();
        assert!(takes.cancel());
        assert!(!takes.heard(first));
        // The next take waits for its own number, not the cancelled one's.
        takes.start();
        let second = takes.stop().unwrap();
        assert_ne!(first, second);
        assert!(!takes.heard(first));
        assert_eq!(takes.now(), Take::Transcribing(second));
        assert!(takes.heard(second));
    }

    #[test]
    fn a_refused_load_ends_only_its_own_take_while_it_records() {
        let mut takes = Takes::default();
        assert!(!takes.load_refused(1), "nothing under way");
        let first = takes.start().unwrap();
        takes.cancel();
        let second = takes.start().unwrap();
        assert_ne!(first, second);
        // A cancelled take's refusal leaves the next take recording.
        assert!(!takes.load_refused(first));
        assert_eq!(takes.now(), Take::Recording);
        // Transcribing, the take waits for its transcription's answer.
        assert_eq!(takes.stop(), Some(second));
        assert!(!takes.load_refused(second));
        assert_eq!(takes.now(), Take::Transcribing(second));
        assert!(takes.heard(second));
        // Its own refusal while it records ends it.
        let third = takes.start().unwrap();
        assert!(takes.load_refused(third));
        assert_eq!(takes.now(), Take::Idle);
        assert_eq!(takes.stop(), None);
    }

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

    /// T9b follow-up: with a model chosen, its languages are loading
    /// until the catalog comes (never "choose a model"); a catalog that
    /// doesn't list it, or no model, is no model.
    #[test]
    fn a_chosen_model_s_languages_load_before_the_catalog_comes() {
        use ModelLanguages::*;
        assert_eq!(model_languages(true, false, false), Loading);
        assert_eq!(model_languages(true, true, true), Known);
        assert_eq!(model_languages(true, true, false), NoModel);
        assert_eq!(model_languages(false, false, false), NoModel);
        assert_eq!(model_languages(false, true, false), NoModel);
    }

    /// S15: a file that never saved the bubble's look, or saved nonsense,
    /// reads as today's bubble: bars in the theme's accent, normal size,
    /// rounded, with the time and the buttons.
    #[test]
    fn the_bubble_s_look_defaults_to_today_s_bubble() {
        let today = BubbleStyle {
            wave: WaveStyle::Bars,
            color: BubbleColor::Accent,
            custom_color: None,
            size: BubbleSize::Normal,
            shape: BubbleShape::Rounded,
            show_time: true,
            show_buttons: true,
        };
        assert_eq!(BubbleStyle::default(), today);
        assert_eq!(BubbleStyle::from_json(&Value::Null), today);
        assert_eq!(BubbleStyle::from_json(&json!("pill")), today);
        assert_eq!(
            BubbleStyle::from_json(&json!({
                "wave": "spiral",
                "color": 3,
                "customColor": "red",
                "size": "huge",
                "shape": "",
                "showTime": "no",
                "showButtons": null
            })),
            today,
            "each unknown value reads as its default"
        );
        assert_eq!(BUBBLE_SETTINGS_KEY, "dictationBubble");
    }

    /// S15: every choice is saved by name and read back as it was; the
    /// custom color is kept as "#rrggbb" even while the accent is used.
    #[test]
    fn the_bubble_s_look_is_saved_and_read_back() {
        assert_eq!(
            BubbleStyle::default().to_json(),
            json!({
                "wave": "bars",
                "color": "accent",
                "size": "normal",
                "shape": "rounded",
                "showTime": true,
                "showButtons": true
            })
        );
        for wave in WaveStyle::ALL {
            for size in BubbleSize::ALL {
                for shape in BubbleShape::ALL {
                    let style = BubbleStyle {
                        wave,
                        color: BubbleColor::Custom,
                        custom_color: Some(0x12_ab_ef),
                        size,
                        shape,
                        show_time: false,
                        show_buttons: false,
                    };
                    assert_eq!(BubbleStyle::from_json(&style.to_json()), style);
                }
            }
        }
        let kept = BubbleStyle {
            custom_color: Some(0xff_00_80),
            ..BubbleStyle::default()
        };
        assert_eq!(kept.to_json()["customColor"], "#ff0080");
        assert_eq!(BubbleStyle::from_json(&kept.to_json()), kept);
        assert_eq!(
            [
                WaveStyle::Bars,
                WaveStyle::Mirrored,
                WaveStyle::Line,
                WaveStyle::Dots,
                WaveStyle::Ring
            ]
            .map(WaveStyle::as_str),
            ["bars", "mirrored", "line", "dots", "ring"]
        );
    }

    /// S15: the normal size is today's wave box (20 px tall, 3 px bars
    /// 2 px apart, nine bars 43 px wide); compact is smaller and large
    /// larger in every measure.
    #[test]
    fn the_normal_wave_box_is_today_s() {
        let normal = BubbleSize::Normal.wave_box();
        assert_eq!(
            normal,
            WaveBox {
                height: 20.,
                bar: 3.,
                gap: 2.
            }
        );
        assert_eq!(normal.width(9), 43.);
        let compact = BubbleSize::Compact.wave_box();
        let large = BubbleSize::Large.wave_box();
        for (small, big) in [(compact, normal), (normal, large)] {
            assert!(small.height < big.height);
            assert!(small.bar < big.bar);
            assert!(small.gap <= big.gap);
            assert!(small.width(9) < big.width(9));
        }
    }

    /// S15: each preset's drawing follows the bars' heights: bars as they
    /// are; mirrored bars over a shorter reflection; a line that swings
    /// up and down by each height, flat at its ends; dots that swell; a
    /// ring that widens with the newest level. Everything stays inside the
    /// wave's box.
    #[test]
    fn each_wave_style_follows_the_bars_heights() {
        let quiet = wave_bars(&[0.; 5], 9);
        let loud = wave_bars(&[1.; 5], 9);
        assert_eq!(
            wave_shape(WaveStyle::Bars, &loud),
            WaveShape::Bars(loud.clone())
        );

        let WaveShape::Mirrored(pairs) = wave_shape(WaveStyle::Mirrored, &loud) else {
            panic!("mirrored")
        };
        assert_eq!(pairs.len(), 9);
        for ((up, down), height) in pairs.iter().zip(&loud) {
            assert_eq!(up, height);
            assert!(*down < *up && *down > 0., "{down} under {up}");
        }

        let swing = |heights: &[f32]| {
            let WaveShape::Line(points) = wave_shape(WaveStyle::Line, heights) else {
                panic!("line")
            };
            points
        };
        let (soft, strong) = (swing(&quiet), swing(&loud));
        assert_eq!(strong.len(), 9 + 2, "a point per bar, and both ends");
        assert_eq!(strong.first(), Some(&(0., 0.5)));
        assert_eq!(strong.last(), Some(&(1., 0.5)));
        assert!(strong.windows(2).all(|w| w[0].0 < w[1].0), "left to right");
        for (ix, (&(_, a), &(_, b))) in soft.iter().zip(&strong).enumerate().skip(1).take(9) {
            assert!(
                (b - 0.5).abs() > (a - 0.5).abs(),
                "louder swings wider at {ix}"
            );
            assert!((0. ..=1.).contains(&b), "{b}");
            let up = ix % 2 == 1;
            assert_eq!(b < 0.5, up, "alternates up and down at {ix}");
        }

        let dots = |heights: &[f32]| {
            let WaveShape::Dots(sizes) = wave_shape(WaveStyle::Dots, heights) else {
                panic!("dots")
            };
            sizes
        };
        let (small, big) = (dots(&quiet), dots(&loud));
        assert_eq!(big.len(), 5, "every other bar");
        for (a, b) in small.iter().zip(&big) {
            assert!(a < b && *a > 0. && *b <= DOT_MAX, "{a} {b}");
        }

        let ring = |heights: &[f32]| match wave_shape(WaveStyle::Ring, heights) {
            WaveShape::Ring { ring, core } => (ring, core),
            other => panic!("{other:?}"),
        };
        let ((calm, core), (wide, _)) = (ring(&quiet), ring(&loud));
        assert!(
            core < calm && calm < wide && wide <= 0.5,
            "{core} {calm} {wide}"
        );
    }

    /// S15: with reduced motion every preset rests in one shape, whatever
    /// the microphone hears; otherwise it follows the voice.
    #[test]
    fn every_wave_style_holds_still_with_reduced_motion() {
        let quiet = [0.; 5];
        let loud = [0.9, 0.2, 0.7, 1.0, 0.4];
        for style in WaveStyle::ALL {
            assert_ne!(
                wave_shape(style, &wave_heights(&quiet, 9, false)),
                wave_shape(style, &wave_heights(&loud, 9, false)),
                "{style:?} follows the voice"
            );
            assert_eq!(
                wave_shape(style, &wave_heights(&quiet, 9, true)),
                wave_shape(style, &wave_heights(&loud, 9, true)),
                "{style:?} holds still"
            );
        }
    }

    /// S15: the preview's sample voice gives as many levels as asked, each
    /// from 0 to 1, and moves as time goes on.
    #[test]
    fn the_preview_s_sample_voice_moves_within_its_range() {
        let now = preview_levels(1.25, 5);
        assert_eq!(now.len(), 5);
        assert!(
            now.iter().all(|level| (0. ..=1.).contains(level)),
            "{now:?}"
        );
        assert_ne!(now, preview_levels(1.6, 5));
        assert_eq!(
            now,
            preview_levels(1.25, 5),
            "the same moment, the same voice"
        );
    }
}
