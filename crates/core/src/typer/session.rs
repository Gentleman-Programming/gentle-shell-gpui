//! The state the panel drives (`Session.swift`): the language, the collection
//! and its picker, the round in play and what the finished one earned.
//!
//! The app owns the files: it passes their contents in, and after a change
//! writes what [`Session::settings_json`] and [`Saved`] hold.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    ACHIEVEMENTS, Achievement, Arg, Collection, DayOf, History, HistoryFile, KeyStats, Lang,
    Message, Problem, Round, RoundResult, chars_for, contains, earned, ghost_fraction, pick_quotes,
    record,
};

/// What to write after the keystroke that completed a round.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    /// The new text of `history.json`; None when the history is read-only (the note says so).
    pub history: Option<String>,
    /// The new text of `stats.json`.
    pub stats: String,
}

pub struct Session {
    lang: Lang,
    collection: Collection,
    collections: Vec<Collection>,
    problems: Vec<Problem>,
    favorites: BTreeSet<String>,
    /// The saved collection id: kept while its file is gone, so it comes back with it.
    pack: Option<String>,
    round: Round,
    pace: Option<f64>,
    /// The ghost switch, saved as `ghost`; on unless turned off.
    pub shows_ghost: bool,
    /// The sliding caret switch, saved as `smoothCaret`; on unless turned off.
    pub smooth_caret: bool,
    result: Option<RoundResult>,
    average_before: Option<f64>,
    is_record: bool,
    new_achievements: Vec<Achievement>,
    note: Option<Message>,
    progress: Option<Message>,
    round_number: usize,
    history: History,
    stats: KeyStats,
    picking: bool,
    filter: String,
    selection: usize,
    random: Box<dyn FnMut() -> f64>,
}

impl Session {
    /// A session from what the app read: the settings JSON and `stats.json` (None when missing or unreadable),
    /// `history.json`, and the collections folder as [`Collection::load`] returns it. `name` gives the text of a
    /// catalog key (the built-in collections' names); `random` draws in 0..1. It starts with a round ready.
    pub fn new(
        settings: Option<&str>,
        history: HistoryFile,
        stats: Option<&str>,
        loaded: (Vec<Collection>, Vec<Problem>),
        name: &dyn Fn(&'static str) -> String,
        random: Box<dyn FnMut() -> f64>,
    ) -> Session {
        let settings: serde_json::Value = settings
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default();
        let favorites = settings["favorites"].as_array().into_iter().flatten();
        let mut session = Session {
            lang: if settings["lang"] == "en" {
                Lang::En
            } else {
                Lang::Es
            },
            collection: Collection::built_in(name).swap_remove(0),
            collections: Vec::new(),
            problems: Vec::new(),
            favorites: favorites
                .filter_map(|id| id.as_str())
                .map(String::from)
                .collect(),
            pack: settings["pack"].as_str().map(String::from),
            round: Round::default(),
            pace: None,
            shows_ghost: settings["ghost"].as_bool().unwrap_or(true),
            smooth_caret: settings["smoothCaret"].as_bool().unwrap_or(true),
            result: None,
            average_before: None,
            is_record: false,
            new_achievements: Vec::new(),
            note: None,
            progress: None,
            round_number: 0,
            history: History::read(history),
            stats: stats.map(KeyStats::from_json).unwrap_or_default(),
            picking: false,
            filter: String::new(),
            selection: 0,
            random,
        };
        session.set_collections(loaded, name); // switches to the saved collection when it loads
        if session.round_number == 0 {
            session.new_round();
        }
        session
    }

    /// The settings to save after `toggle_language`, `choose`, a pick, a favorite or a switch changed them.
    pub fn settings_json(&self) -> String {
        let mut settings = serde_json::json!({
            "lang": self.lang,
            "favorites": self.favorites,
            "ghost": self.shows_ghost,
            "smoothCaret": self.smooth_caret,
        });
        if let Some(pack) = &self.pack {
            settings["pack"] = pack.as_str().into();
        }
        settings.to_string()
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    pub fn collection(&self) -> &Collection {
        &self.collection
    }

    /// Built-in collections, then the ones of the folder.
    pub fn collections(&self) -> &[Collection] {
        &self.collections
    }

    /// Files of the folder that could not be used, or only in part.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn is_favorite(&self, id: &str) -> bool {
        self.favorites.contains(id)
    }

    pub fn round(&self) -> &Round {
        &self.round
    }

    /// The ghost's reference pace: the recent WPM before the round started, fixed for the round; None with an empty history.
    pub fn pace(&self) -> Option<f64> {
        self.pace
    }

    /// The finished round; None while one is in play.
    pub fn result(&self) -> Option<RoundResult> {
        self.result
    }

    /// The recent WPM before the finished round.
    pub fn average_before(&self) -> Option<f64> {
        self.average_before
    }

    /// The finished round beats every saved round of its language (never true on the first one of a language).
    pub fn is_record(&self) -> bool {
        self.is_record
    }

    /// The achievements the finished round earned, in the order of [`ACHIEVEMENTS`].
    pub fn new_achievements(&self) -> &[Achievement] {
        &self.new_achievements
    }

    /// Why the finished round was not saved.
    pub fn note(&self) -> Option<&Message> {
        self.note.as_ref()
    }

    /// The finished round took a weak key or pair off the list; None when it did not.
    pub fn progress(&self) -> Option<&Message> {
        self.progress.as_ref()
    }

    /// Counts rounds started: a change means the typed text starts over.
    pub fn round_number(&self) -> usize {
        self.round_number
    }

    pub fn stats(&self) -> &KeyStats {
        &self.stats
    }

    /// False when `history.json` is there and cannot be read: rounds are not saved.
    pub fn history_writable(&self) -> bool {
        self.history.writable()
    }

    pub fn new_round(&mut self) {
        self.pace = self.history.recent_wpm();
        // First run has no history: assume an average typist (40 wpm).
        let wpm = self.pace.unwrap_or(40.0);
        let seconds = 30.0 + 30.0 * (self.random)();
        let weight = self.stats.weight();
        self.round = Round::new(pick_quotes(
            self.collection.quotes(self.lang),
            chars_for(wpm, seconds),
            chars_for(wpm, 90.0),
            Some(&weight),
            &mut *self.random,
        ));
        self.result = None;
        self.is_record = false;
        self.new_achievements.clear();
        self.note = None;
        self.round_number += 1;
    }

    pub fn toggle_language(&mut self) {
        self.lang = self.lang.toggled();
        self.new_round();
    }

    pub fn choose(&mut self, collection: Collection) {
        self.pack = Some(collection.id.clone());
        self.collection = collection;
        self.picking = false;
        self.new_round();
    }

    /// Takes the collections folder as just read (`reloadCollections`): call it before opening the picker or the
    /// collections list, after an import, and when the interface language changes. A chosen collection whose file is
    /// gone falls back to General in memory only: the saved one is kept and comes back once its file loads again.
    pub fn set_collections(
        &mut self,
        loaded: (Vec<Collection>, Vec<Problem>),
        name: &dyn Fn(&'static str) -> String,
    ) {
        self.collections = Collection::built_in(name);
        self.collections.extend(loaded.0);
        self.problems = loaded.1;
        let find = |id: &str| self.collections.iter().find(|c| c.id == id).cloned();
        let saved = self
            .pack
            .as_deref()
            .filter(|pack| *pack != self.collection.id)
            .and_then(find);
        if let Some(wanted) = saved {
            self.collection = wanted;
            self.new_round();
        } else if let Some(fresh) = find(&self.collection.id) {
            self.collection = fresh;
        } else {
            self.collection = self.collections[0].clone();
            self.new_round();
        }
    }

    /// Favorites first, each group in its original order.
    pub fn sorted_collections(&self) -> Vec<&Collection> {
        let (favorites, rest): (Vec<_>, Vec<_>) = self
            .collections
            .iter()
            .partition(|c| self.is_favorite(&c.id));
        [favorites, rest].concat()
    }

    /// The picker is open: every key goes to it.
    pub fn picking(&self) -> bool {
        self.picking
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// The selected row of `matches`.
    pub fn selection(&self) -> usize {
        self.selection
    }

    /// The picker's rows: the collections whose name holds the filter, favorites first.
    pub fn matches(&self) -> Vec<&Collection> {
        let mut matches = self.sorted_collections();
        matches.retain(|c| contains(&c.name, &self.filter));
        matches
    }

    fn select(&mut self, id: &str) {
        self.selection = self.matches().iter().position(|c| c.id == id).unwrap_or(0);
    }

    /// Opens the picker on the current collection. Refresh the folder first (`set_collections`).
    pub fn open_picker(&mut self) {
        self.filter.clear();
        self.select(&self.collection.id.clone());
        self.picking = true;
    }

    pub fn close_picker(&mut self) {
        self.picking = false;
    }

    pub fn move_picker(&mut self, step: i32) {
        let last = self.matches().len().saturating_sub(1);
        self.selection = self
            .selection
            .saturating_add_signed(step as isize)
            .min(last);
    }

    /// Adds printable characters to the filter; newlines, control and private-use characters (arrow keys) are dropped.
    pub fn type_in_picker(&mut self, chars: &str) {
        let before = self.filter.len();
        self.filter.extend(chars.chars().filter(|c| {
            let private = matches!(*c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFF);
            !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}') && !private
        }));
        if self.filter.len() != before {
            self.selection = 0;
        }
    }

    pub fn delete_in_picker(&mut self) {
        if self.filter.pop().is_some() {
            self.selection = 0;
        }
    }

    /// Stars or unstars the selected collection, keeping it selected as it moves.
    pub fn toggle_favorite_picked(&mut self) {
        let Some(id) = self.matches().get(self.selection).map(|c| c.id.clone()) else {
            return;
        };
        self.toggle_favorite(&id);
        self.select(&id);
    }

    pub fn toggle_favorite(&mut self, id: &str) {
        if !self.favorites.remove(id) {
            self.favorites.insert(id.to_string());
        }
    }

    pub fn choose_picked(&mut self) {
        self.choose_match(self.selection);
    }

    /// Chooses the row at `index`, as a click on it does; nothing to choose keeps the picker open.
    pub fn choose_match(&mut self, index: usize) {
        if let Some(collection) = self.matches().get(index).map(|c| (*c).clone()) {
            self.choose(collection);
        }
    }

    /// Types the whole text into the round at `now` (Unix seconds). On the keystroke that completes it, saves the
    /// result to the history and learns the key stats: `read_history` reads `history.json` again (it runs only
    /// then), and what comes back is to be written. If writing the history fails, call [`Session::save_failed`].
    pub fn type_text(
        &mut self,
        text: &str,
        now: f64,
        read_history: impl FnOnce() -> HistoryFile,
        day_of: DayOf,
    ) -> Option<Saved> {
        let score = self.round.type_text(text, now)?;
        let result = RoundResult {
            date: now.floor() as i64,
            lang: self.lang,
            // A file with more is one the history refuses to read (two keystrokes a millisecond apart get there).
            wpm: score.wpm.min(10_000.0),
            accuracy: score.accuracy,
            seconds: score.seconds.min(86_400.0),
        };
        self.average_before = self.history.recent_wpm();
        self.is_record =
            record(self.history.rounds(), result.lang).is_some_and(|best| result.wpm > best);
        self.new_achievements.clear();
        let history = match self.history.add(result, read_history) {
            Ok(text) => {
                // Both sides come from the history `add` just re-read, not the one this session loaded: another
                // instance may have saved rounds, and the achievements they earned, since. Its last round is this one.
                let rounds = self.history.rounds();
                let before = earned(&rounds[..rounds.len() - 1], day_of);
                let after = earned(rounds, day_of)
                    .into_iter()
                    .map(|(achievement, _)| achievement);
                self.new_achievements = after
                    .filter(|a| !before.iter().any(|(earlier, _)| earlier == a))
                    .collect();
                Some(text)
            }
            Err(why) => {
                // A round the history could not keep earns nothing.
                self.note = Some(Message::with(
                    "typer.note.not_saved",
                    vec![Arg::Key(why.key)],
                ));
                None
            }
        };
        let before = self.stats.clone();
        self.stats.learn(self.round.strokes());
        self.progress = self.stats.progress(&before);
        // shortcut: the last instance to finish a round wins, re-read and merge like the history if two instances ever matter.
        let stats = self.stats.to_json();
        self.result = Some(result);
        Some(Saved { history, stats })
    }

    /// The app could not write the history `type_text` returned (`why`: the system's words): the round earns nothing.
    pub fn save_failed(&mut self, why: &str) {
        self.note = Some(Message::with(
            "typer.note.not_saved",
            vec![Arg::Text(why.to_string())],
        ));
        self.new_achievements.clear();
    }

    /// The ghost's fraction of the progress bar at `now`; None with the switch off, no pace or before the first keystroke.
    pub fn ghost(&self, now: f64) -> Option<f64> {
        let seconds = self.round.elapsed(now).filter(|_| self.shows_ghost)?;
        ghost_fraction(self.pace, seconds, self.round.target().len())
    }

    /// WPM of the last 20 saved rounds, oldest first; after a round it ends with that round.
    pub fn recent_wpms(&self) -> Vec<f64> {
        let rounds = self.rounds();
        rounds[rounds.len().saturating_sub(20)..]
            .iter()
            .map(|round| round.wpm)
            .collect()
    }

    /// Every saved round, oldest first.
    pub fn rounds(&self) -> &[RoundResult] {
        self.history.rounds()
    }

    /// Days in a row with a round, in the user's calendar (see [`super::streak`]).
    pub fn streak(&self, day_of: DayOf, now: i64) -> usize {
        super::streak(self.rounds(), day_of, now)
    }

    pub fn best_streak(&self, day_of: DayOf) -> usize {
        super::best_streak(self.rounds(), day_of)
    }

    pub fn rounds_today(&self, day_of: DayOf, now: i64) -> usize {
        super::rounds_today(self.rounds(), day_of, now)
    }

    /// Rounds per day, keyed by the day number `day_of` gives.
    pub fn rounds_per_day(&self, day_of: DayOf) -> BTreeMap<i64, usize> {
        super::rounds_per_day(self.rounds(), day_of)
    }

    /// Every achievement, in the order of [`ACHIEVEMENTS`], with the date of the round that earned it; None while
    /// it is not earned yet.
    pub fn achievements(&self, day_of: DayOf) -> Vec<(Achievement, Option<i64>)> {
        let dated = earned(self.rounds(), day_of);
        let date = |a: &Achievement| {
            dated
                .iter()
                .find(|(earned, _)| earned == a)
                .map(|(_, date)| *date)
        };
        ACHIEVEMENTS.iter().map(|a| (*a, date(a))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{es, es_text, random};
    use super::super::{FileContent, Quote, Stroke};
    use super::*;

    const DAY_OF: DayOf = &|secs| secs.div_euclid(86_400);
    const T0: f64 = 1_800_000_000.0;

    /// A session and the `history.json` it writes, as the app keeps them.
    struct App {
        session: Session,
        history: HistoryFile,
        stats: Option<String>,
    }

    impl App {
        fn new(history: HistoryFile) -> App {
            App::with(None, history, None, Vec::new())
        }

        fn with(
            settings: Option<&str>,
            history: HistoryFile,
            stats: Option<String>,
            files: Vec<(String, FileContent)>,
        ) -> App {
            let loaded = Collection::load(files);
            let session = Session::new(
                settings,
                history.clone(),
                stats.as_deref(),
                loaded,
                &es_text,
                random(),
            );
            App {
                session,
                history,
                stats,
            }
        }

        /// Starts a round whose text is exactly `text`: a one-quote collection always yields that quote.
        fn practice(&mut self, text: &str) {
            let quotes: std::sync::Arc<[Quote]> = vec![Quote::new(text)].into();
            self.session.choose(Collection {
                id: "test".into(),
                name: "Test".into(),
                es: quotes.clone(),
                en: quotes,
            });
        }

        fn type_text(&mut self, text: &str, now: f64) {
            let file = self.history.clone();
            if let Some(saved) = self.session.type_text(text, now, || file, DAY_OF) {
                if let Some(history) = saved.history {
                    self.history = HistoryFile::Text(history);
                }
                self.stats = Some(saved.stats);
            }
        }

        /// A round of "ab" over `seconds`: two correct characters.
        fn round_of_ab(mut self, seconds: f64) -> App {
            self.practice("ab");
            self.type_text("a", T0);
            self.type_text("ab", T0 + seconds);
            self
        }
    }

    /// The text of a history holding one perfect 30 s round at T0 per (lang, wpm) of `seed`.
    fn seeded(seed: &[(Lang, f64)]) -> HistoryFile {
        let mut history = History::read(HistoryFile::Missing);
        let mut text = String::from("[]");
        for (lang, wpm) in seed {
            let round = RoundResult {
                date: T0 as i64,
                lang: *lang,
                wpm: *wpm,
                accuracy: 1.0,
                seconds: 30.0,
            };
            text = history.add(round, || HistoryFile::Missing).unwrap();
        }
        HistoryFile::Text(text)
    }

    fn names(achievements: &[Achievement]) -> Vec<String> {
        achievements.iter().map(|a| es_text(a.name)).collect()
    }

    fn ids<'a>(collections: impl IntoIterator<Item = &'a &'a Collection>) -> Vec<&'a str> {
        collections.into_iter().map(|c| c.id.as_str()).collect()
    }

    const BUILT_IN: [&str; 6] = [
        "general",
        "stoic",
        "programming",
        "art-of-war",
        "cinema",
        "books",
    ];

    #[test]
    fn the_finished_round_is_saved_with_its_language() {
        let mut app = App::new(HistoryFile::Missing);
        app.practice("añ");
        app.type_text("a", T0);
        assert!(app.session.result().is_none() && app.history == HistoryFile::Missing);
        app.type_text("añ", T0 + 1.0);
        let result = app.session.result().unwrap();
        assert_eq!(
            (result.wpm, result.lang, result.date),
            (24.0, app.session.lang(), T0 as i64 + 1)
        );
        assert_eq!(History::read(app.history.clone()).rounds(), [result]);
        let now = T0 as i64 + 1;
        let s = &app.session;
        assert_eq!(
            (
                s.streak(DAY_OF, now),
                s.best_streak(DAY_OF),
                s.rounds_today(DAY_OF, now)
            ),
            (1, 1, 1)
        );
        assert_eq!(s.rounds_per_day(DAY_OF), BTreeMap::from([(DAY_OF(now), 1)]));
        assert!(!s.is_record(), "no record on the very first round");
        assert_eq!(s.average_before(), None);
        // Typing after the end changes nothing.
        app.type_text("añ", T0 + 5.0);
        assert_eq!(app.session.rounds().len(), 1);
    }

    #[test]
    fn a_round_is_a_record_only_when_it_beats_every_saved_round_of_its_language() {
        let record = |seed: &[(Lang, f64)], lang: Lang| {
            let mut app = App::new(seeded(seed));
            if app.session.lang() != lang {
                app.session.toggle_language();
            }
            app.round_of_ab(0.5).session // 48 wpm
        };
        let before = [(Lang::Es, 60.0), (Lang::Es, 72.0), (Lang::En, 40.0)];
        assert!(
            record(&before, Lang::En).is_record(),
            "beats the 40 of English, whatever the Spanish rounds say"
        );
        assert!(
            !record(&before, Lang::Es).is_record(),
            "48 does not beat 72 in Spanish"
        );
        assert!(
            record(&[(Lang::Es, 24.0)], Lang::Es).is_record(),
            "48 beats 24"
        );
        assert!(
            !record(&before[..2], Lang::En).is_record(),
            "the first round in English is no record"
        );
        assert!(
            !record(&[(Lang::Es, 48.0)], Lang::Es).is_record(),
            "48 does not beat itself: it must be greater"
        );
        assert_eq!(
            record(&before, Lang::Es).average_before(),
            Some((60.0 + 72.0 + 40.0) / 3.0)
        );
    }

    #[test]
    fn the_finished_round_shows_only_the_achievements_it_earned() {
        let first = App::new(HistoryFile::Missing).round_of_ab(0.5); // 48 wpm
        assert_eq!(
            names(first.session.new_achievements()),
            ["Primera ronda", "Sin errores"]
        );
        let mut second = App::new(first.history.clone()).round_of_ab(0.4); // 60 wpm
        assert_eq!(
            names(second.session.new_achievements()),
            ["50 ppm", "60 ppm"]
        );
        second.session.new_round();
        assert!(
            second.session.new_achievements().is_empty(),
            "a new round resets the tag"
        );
        // The list: every achievement in order, each with the date of the round that earned it.
        let listed = App::new(seeded(&[(Lang::Es, 48.0)]))
            .session
            .achievements(DAY_OF);
        assert_eq!(
            listed.iter().map(|(a, _)| *a).collect::<Vec<_>>(),
            ACHIEVEMENTS
        );
        let dated: Vec<Achievement> = listed
            .iter()
            .filter(|(_, date)| *date == Some(T0 as i64))
            .map(|(a, _)| *a)
            .collect();
        assert_eq!(names(&dated), ["Primera ronda", "Sin errores"]);
        assert_eq!(listed.iter().filter(|(_, date)| date.is_some()).count(), 2);
        let empty = App::new(HistoryFile::Missing).session.achievements(DAY_OF);
        assert!(empty.len() == 12 && empty.iter().all(|(_, date)| date.is_none()));
    }

    #[test]
    fn a_round_the_history_could_not_keep_earns_nothing_and_sets_the_note() {
        let unsaved = App::new(HistoryFile::Text("not json".into())).round_of_ab(0.5);
        let s = &unsaved.session;
        assert!(!s.history_writable() && s.new_achievements().is_empty() && s.result().is_some());
        assert_eq!(
            s.note().map(es).as_deref(),
            Some(
                "No se pudo guardar el historial: no se pudo leer history.json, así que no se sobrescribe"
            )
        );
        assert_eq!(
            unsaved.history,
            HistoryFile::Text("not json".into()),
            "unsaved history kept in place"
        );
        assert!(unsaved.stats.is_some(), "the key stats are still learned");
        // A history the app could not write earns nothing either; the next round clears the note.
        let mut failed = App::new(HistoryFile::Missing).round_of_ab(0.5);
        failed.session.save_failed("disk full");
        assert_eq!(
            failed.session.note().map(es).as_deref(),
            Some("No se pudo guardar el historial: disk full")
        );
        assert!(failed.session.new_achievements().is_empty());
        failed.session.new_round();
        assert!(failed.session.note().is_none());
    }

    #[test]
    fn another_instances_rounds_are_kept_and_earn_nothing_here() {
        let slow = [(Lang::Es, 20.0); 4];
        let mut stale = App::new(seeded(&slow));
        // The perfect round of the other instance, saved while this one runs.
        let mut other = History::read(stale.history.clone());
        let perfect = RoundResult {
            date: T0 as i64,
            lang: Lang::Es,
            wpm: 100.0,
            accuracy: 1.0,
            seconds: 30.0,
        };
        stale.history = HistoryFile::Text(other.add(perfect, || HistoryFile::Missing).unwrap());
        stale.practice("ab");
        stale.type_text("a", T0);
        stale.type_text("ax", T0 + 3.0); // 4 wpm, one error: nothing of its own
        assert!(
            stale.session.new_achievements().is_empty(),
            "{:?}",
            names(stale.session.new_achievements())
        );
        assert!(!stale.session.is_record());
        assert_eq!(
            History::read(stale.history.clone()).rounds().len(),
            6,
            "both instances' rounds kept"
        );
    }

    #[test]
    fn recent_wpms_are_the_last_twenty_rounds_ending_with_this_one() {
        let seed: Vec<(Lang, f64)> = (0..25).map(|i| (Lang::Es, i as f64)).collect();
        let chart = App::new(seeded(&seed)).round_of_ab(6.0).session;
        let wpms = chart.recent_wpms();
        assert_eq!(
            (wpms.len(), wpms[0], wpms.last().copied()),
            (20, 6.0, chart.result().map(|r| r.wpm))
        );
        assert!(chart.rounds().len() == 26 && chart.rounds().last() == chart.result().as_ref());
    }

    #[test]
    fn a_time_too_short_to_be_true_never_makes_the_history_unreadable() {
        let mut app = App::new(HistoryFile::Missing);
        app.practice(&"a".repeat(60));
        app.type_text("a", T0);
        app.type_text(&"a".repeat(60), T0 + 0.000_01);
        assert_eq!(app.session.result().map(|r| r.wpm), Some(10_000.0));
        assert!(History::read(app.history).writable());
    }

    #[test]
    fn toggle_language_flips_the_language_and_starts_a_fresh_round() {
        let mut app = App::new(HistoryFile::Missing);
        let (lang, number) = (app.session.lang(), app.session.round_number());
        assert_eq!((lang, number), (Lang::Es, 1));
        app.type_text("x", T0);
        app.session.toggle_language();
        let s = &app.session;
        assert!(s.lang() == Lang::En && s.round_number() == 2 && s.round().typed().is_empty());
        assert!(s.collection().en.contains(&s.round().quotes()[0]));
    }

    #[test]
    fn the_settings_round_trip_and_default_to_on() {
        let mut app = App::new(HistoryFile::Missing);
        let s = &mut app.session;
        assert!(
            s.shows_ghost
                && s.smooth_caret
                && s.lang() == Lang::Es
                && s.collection().id == "general"
        );
        assert_eq!(
            s.settings_json(),
            r#"{"lang":"es","favorites":[],"ghost":true,"smoothCaret":true}"#
        );
        s.toggle_language();
        s.toggle_favorite("cinema");
        s.toggle_favorite("books");
        s.shows_ghost = false;
        s.smooth_caret = false;
        let stoic = s.collections()[1].clone();
        s.choose(stoic);
        let saved = s.settings_json();
        assert_eq!(
            saved,
            r#"{"lang":"en","favorites":["books","cinema"],"ghost":false,"smoothCaret":false,"pack":"stoic"}"#
        );
        let again = App::with(Some(&saved), HistoryFile::Missing, None, Vec::new()).session;
        assert!(
            again.lang() == Lang::En
                && again.collection().id == "stoic"
                && again.round_number() == 1
        );
        assert!(
            !again.shows_ghost
                && !again.smooth_caret
                && again.is_favorite("cinema")
                && !again.is_favorite("general")
        );
        assert_eq!(again.settings_json(), saved);
        assert_eq!(ids(&again.sorted_collections()[..2]), ["cinema", "books"]);
        // Settings that cannot be read, or one value of the wrong kind, fall back to the defaults.
        let odd = App::with(
            Some(r#"{"lang": 5, "ghost": "no", "favorites": [1, "stoic"]}"#),
            HistoryFile::Missing,
            None,
            Vec::new(),
        );
        assert!(
            odd.session.lang() == Lang::Es
                && odd.session.shows_ghost
                && odd.session.is_favorite("stoic")
        );
        assert_eq!(
            App::with(Some("nope"), HistoryFile::Missing, None, Vec::new())
                .session
                .lang(),
            Lang::Es
        );
    }

    #[test]
    fn a_favorite_toggles() {
        let mut app = App::new(HistoryFile::Missing);
        app.session.toggle_favorite("cinema");
        assert!(
            app.session.is_favorite("cinema") && app.session.sorted_collections()[0].id == "cinema"
        );
        app.session.toggle_favorite("cinema");
        assert!(
            !app.session.is_favorite("cinema")
                && app.session.sorted_collections()[0].id == "general"
        );
    }

    #[test]
    fn a_round_never_passes_ninety_seconds_at_the_recent_wpm() {
        let mut slow = App::new(seeded(&[(Lang::Es, 20.0)])).session;
        assert_eq!(slow.pace(), Some(20.0));
        for collection in slow.collections().to_vec() {
            slow.choose(collection);
            for _ in 0..20 {
                slow.new_round();
                let length = slow.round().target().len();
                assert!(
                    (1..=chars_for(20.0, 90.0)).contains(&length),
                    "{} {length}",
                    slow.collection().id
                );
            }
        }
    }

    #[test]
    fn the_picker_filters_moves_and_chooses() {
        let mut app = App::new(HistoryFile::Missing);
        let picker = &mut app.session;
        picker.open_picker();
        assert!(picker.picking() && picker.selection() == 0);
        picker.move_picker(-1);
        assert_eq!(picker.selection(), 0, "stops at the top");
        for _ in 0..BUILT_IN.len() + 1 {
            picker.move_picker(1);
        }
        assert_eq!(
            picker.selection(),
            BUILT_IN.len() - 1,
            "stops at the bottom"
        );
        picker.type_in_picker("j");
        assert!(
            picker.filter() == "j" && picker.selection() == 0,
            "j types into the filter"
        );
        picker.delete_in_picker();
        for letter in ["E", "s", "t"] {
            picker.type_in_picker(letter);
        }
        assert!(ids(&picker.matches()) == ["stoic"] && picker.selection() == 0);
        picker.type_in_picker("k");
        assert!(
            picker.filter() == "Estk" && picker.matches().is_empty(),
            "k types into the filter"
        );
        picker.move_picker(1);
        assert_eq!(picker.selection(), 0, "nothing to move to");
        picker.choose_picked();
        assert!(
            picker.picking() && picker.collection().id == "general",
            "nothing to choose keeps the picker open"
        );
        picker.delete_in_picker();
        picker.choose_picked();
        assert!(!picker.picking() && picker.collection().id == "stoic");
        assert!(picker.round().quotes().iter().all(|q| q.source.is_some()));
        picker.open_picker();
        assert_eq!(picker.selection(), 1, "opens on the current collection");
        picker.delete_in_picker();
        assert_eq!(
            picker.selection(),
            1,
            "delete on an empty filter keeps the selection"
        );
        picker.type_in_picker("\u{F700}\n\t");
        assert!(
            picker.filter().is_empty() && picker.selection() == 1,
            "arrow characters are ignored"
        );
        picker.type_in_picker("node.js");
        assert_eq!(picker.filter(), "node.js", "the filter keeps punctuation");
        for _ in 0..7 {
            picker.delete_in_picker();
        }
        picker.type_in_picker("programacion");
        assert_eq!(
            ids(&picker.matches()),
            ["programming"],
            "accents do not matter"
        );
        picker.close_picker();
        assert!(
            !picker.picking() && picker.collection().id == "stoic",
            "closing keeps the collection"
        );
        // Clicking a row chooses that collection and closes the picker.
        picker.open_picker();
        picker.choose_match(4);
        assert!(!picker.picking() && picker.collection().id == "cinema");
    }

    fn prog() -> (String, FileContent) {
        let valid = r#"{"name": "Prog", "quotes": [{"text": "Talk is cheap.", "source": "Linus Torvalds"}, {"text": "Sin fuente."}]}"#;
        ("prog.json".into(), FileContent::Bytes(valid.into()))
    }

    #[test]
    fn file_collections_come_after_the_built_ins_and_favorites_first() {
        let files = vec![
            prog(),
            ("bad.json".into(), FileContent::Bytes(b"not json".to_vec())),
        ];
        let mut app = App::with(None, HistoryFile::Missing, None, files);
        let user = &mut app.session;
        assert_eq!(
            ids(&user.collections().iter().collect::<Vec<_>>()),
            [&BUILT_IN[..], &["file:prog.json"][..]].concat()
        );
        assert_eq!(user.problems().len(), 1);
        let file = user.collections().last().unwrap().clone();
        user.choose(file.clone());
        assert!(
            !user.round().quotes().is_empty()
                && user.round().quotes().iter().all(|q| file.es.contains(q))
        );
        // ⌃F keeps the same collection selected as it moves.
        user.open_picker();
        assert_eq!(user.selection(), BUILT_IN.len());
        user.toggle_favorite_picked();
        assert!(ids(&user.matches())[0] == "file:prog.json" && user.selection() == 0);
        user.toggle_favorite_picked();
        assert!(ids(&user.matches())[6] == "file:prog.json" && user.selection() == BUILT_IN.len());
    }

    #[test]
    fn a_chosen_collection_whose_file_is_gone_falls_back_to_general_in_memory_only() {
        let mut app = App::with(None, HistoryFile::Missing, None, vec![prog()]);
        let user = &mut app.session;
        user.choose(user.collections().last().unwrap().clone());
        let number = user.round_number();
        user.set_collections(Collection::load(vec![prog()]), &es_text);
        assert!(
            user.collection().id == "file:prog.json" && user.round_number() == number,
            "a reload keeps the round"
        );
        user.set_collections(Collection::load(Vec::new()), &es_text);
        assert!(user.collection().id == "general" && user.collections().len() == BUILT_IN.len());
        assert!(
            user.round_number() == number + 1
                && user.settings_json().contains(r#""pack":"file:prog.json""#)
        );
        // The saved collection comes back with its file, also after a relaunch.
        user.set_collections(Collection::load(vec![prog()]), &es_text);
        assert_eq!(user.collection().id, "file:prog.json");
        let saved = user.settings_json();
        let relaunched = App::with(Some(&saved), HistoryFile::Missing, None, vec![prog()]);
        assert_eq!(relaunched.session.collection().id, "file:prog.json");
        // The built-in names follow the interface language.
        let mut english = relaunched.session;
        english.set_collections(Collection::load(Vec::new()), &|key| key.to_string());
        assert_eq!(english.collections()[1].name, "typer.collection.stoic");
    }

    #[test]
    fn the_session_learns_from_each_finished_round() {
        let mut coached = App::new(HistoryFile::Missing);
        coached.practice("abc");
        for text in ["a", "ax", "a", "ab"] {
            coached.type_text(text, T0);
        }
        assert!(
            coached.session.stats() == &KeyStats::default() && coached.stats.is_none(),
            "nothing is learned before the round ends"
        );
        coached.type_text("abc", T0 + 1.0);
        assert!(coached.session.stats() != &KeyStats::default());
        let again = App::with(
            None,
            HistoryFile::Missing,
            coached.stats.clone(),
            Vec::new(),
        );
        assert_eq!(
            again.session.stats(),
            coached.session.stats(),
            "stats saved and read back"
        );
    }

    #[test]
    fn new_round_puts_the_quote_full_of_the_weak_key_first() {
        let pinned = r#"{"keys":{"a":{"hits":200,"misses":0},"p":{"hits":15,"misses":15}},"pairs":{},"slips":{"p":{"o":15}}}"#;
        let mut app = App::with(None, HistoryFile::Missing, Some(pinned.into()), Vec::new());
        // Each round holds exactly one quote: two would pass the 300-character cap.
        let drills: std::sync::Arc<[Quote]> =
            ["p", "a"].map(|key| Quote::new(&key.repeat(150))).into();
        let drill = Collection {
            id: "drill".into(),
            name: "Drill".into(),
            es: drills.clone(),
            en: drills,
        };
        let weak_first = (0..40)
            .filter(|_| {
                app.session.choose(drill.clone());
                app.session.round().target()[0] == 'p'
            })
            .count();
        // 31 of 32 rounds, not half of them.
        assert!(
            weak_first >= 30,
            "weak quote first in {weak_first} of 40 rounds"
        );
    }

    #[test]
    fn the_graduation_shows_on_the_round_that_earns_it_and_not_on_the_next() {
        let miss = |typed| Stroke {
            expected: 'p',
            typed,
            previous: None,
            next: None,
            time: None,
        };
        let hit = Stroke {
            expected: 'a',
            typed: 'a',
            previous: None,
            next: None,
            time: None,
        };
        let mut weak_p = KeyStats::default();
        weak_p.learn(
            &[
                vec![hit; 180],
                vec![Stroke { typed: 's', ..hit }; 20],
                vec![miss('o'); 10],
                vec![miss('p'); 10],
            ]
            .concat(),
        );
        let mut app = App::with(
            None,
            HistoryFile::Missing,
            Some(weak_p.to_json()),
            Vec::new(),
        );
        for round in 0..2 {
            app.practice(&"p".repeat(60));
            for n in 1..=60 {
                app.type_text(&"p".repeat(n), T0 + n as f64);
            }
            let progress = app.session.progress().map(es);
            assert_eq!(
                progress.as_deref(),
                (round == 0).then_some("«P» ya no es una tecla débil."),
                "round {round}"
            );
        }
    }

    #[test]
    fn the_ghost_runs_at_the_pace_before_the_round() {
        let mut no_pace = App::new(HistoryFile::Missing);
        no_pace.type_text("a", T0);
        assert_eq!(
            no_pace.session.ghost(T0 + 10.0),
            None,
            "an empty history has no ghost"
        );
        let mut paced = App::new(seeded(&[(Lang::Es, 60.0)]));
        paced.practice(&"a".repeat(300));
        assert_eq!(
            paced.session.ghost(T0),
            None,
            "no ghost before the first keystroke"
        );
        paced.type_text("a", T0);
        assert_eq!(
            paced.session.ghost(T0 + 10.0),
            Some(50.0 / 300.0),
            "one sixth of the bar"
        );
        paced.session.shows_ghost = false;
        assert_eq!(
            paced.session.ghost(T0 + 10.0),
            None,
            "the switch off hides the ghost"
        );
    }
}
