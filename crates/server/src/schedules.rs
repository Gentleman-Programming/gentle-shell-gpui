//! A private bot's schedules (`bot-<id>-schedules.json`) and the pass that
//! queues what they make due. The daily rule (`activations.rs`) is apart
//! and unchanged.
//!
//! Each schedule keeps a checkpoint, the moment up to which it was handled:
//! "now" when it is created or its rule changes, so it never runs at once.
//! A pass queues the occurrences after it oldest first, with the catch-up
//! policy of [`schedule::due`], and moves it past each one after saving.
//! An occurrence whose schedule's previous run still works is skipped and
//! recorded instead.

use std::path::Path;

use pi_rpc::remote::relay::BotAssignment;
use pi_rpc::remote::schedule::{self, BotSchedule};
use serde_json::{Map, Value, json};

use crate::{activations, assignments, paths::Paths, saved};

/// How many skipped occurrences each schedule remembers.
pub const SKIPPED_LIMIT: usize = 20;

#[cfg_attr(not(test), expect(dead_code, reason = "the relay API comes next"))]
pub const NOT_FOUND: &str = "private bot schedule not found";
const READ_ERROR: &str = "could not read private bot schedules";
const INVALID: &str = "private bot schedule storage is invalid";
const SAVE_ERROR: &str = "could not save private bot schedules";
/// Eight schedules whose text escapes to 6 bytes per byte, and their skips.
const BYTES_LIMIT: usize = 512 * 1024;

/// An occurrence that didn't run, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Skip {
    pub id: String,
    pub at: i64,
    pub reason: String,
}

impl Skip {
    fn to_value(&self) -> Value {
        json!({"id": self.id, "at": self.at, "reason": self.reason})
    }

    fn parse(skip: &Value) -> Option<Self> {
        let fields = skip.as_object().filter(|fields| fields.len() == 3)?;
        let text = |field: &str, limit: usize| {
            fields
                .get(field)?
                .as_str()
                .filter(|text| !text.is_empty() && text.len() <= limit)
                .map(str::to_string)
        };
        Some(Self {
            id: text("id", 64)?,
            at: fields.get("at")?.as_i64()?,
            reason: text("reason", 256)?,
        })
    }
}

/// A schedule and its state.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub schedule: BotSchedule,
    pub checkpoint: i64,
    pub skipped: Vec<Skip>,
}

impl Entry {
    /// What a client reads: the schedule, its next 3 runs and its recent skips.
    #[cfg_attr(not(test), expect(dead_code, reason = "the relay API comes next"))]
    pub fn wire(&self, bot_id: &str, now: i64, offset_at: &dyn Fn(i64) -> i64) -> Value {
        let BotSchedule { key, rule, .. } = &self.schedule;
        // Nothing at or before the checkpoint runs, should the clock go back.
        let next: Vec<Value> = schedule::upcoming(
            rule,
            &schedule::seed(bot_id, key),
            now.max(self.checkpoint),
            3,
            offset_at,
        )
        .into_iter()
        .map(|occurrence| json!({"at": occurrence.at, "id": occurrence.id}))
        .collect();
        let mut shown = self.schedule.to_value();
        shown["next"] = next.into();
        shown["skipped"] = self.skipped.iter().map(Skip::to_value).collect();
        shown
    }
}

/// The saved list: `{"schedules": [...], "state": {key: {checkpoint, skipped}}}`.
fn read(path: &Path) -> Result<Vec<Entry>, String> {
    let Some(bytes) = assignments::read_history(path, BYTES_LIMIT, READ_ERROR, INVALID)? else {
        return Ok(Vec::new());
    };
    let record: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    let fields = record
        .as_object()
        .filter(|fields| fields.len() == 2)
        .ok_or(INVALID)?;
    let schedules =
        BotSchedule::parse_list(fields.get("schedules").ok_or(INVALID)?).map_err(|_| INVALID)?;
    let state = fields
        .get("state")
        .and_then(Value::as_object)
        .filter(|state| state.len() == schedules.len())
        .ok_or(INVALID)?;
    schedules
        .into_iter()
        .map(|schedule| {
            let saved = state
                .get(&schedule.key)
                .and_then(Value::as_object)
                .filter(|saved| saved.len() == 2)
                .ok_or(INVALID)?;
            let skipped = saved
                .get("skipped")
                .and_then(Value::as_array)
                .filter(|skipped| skipped.len() <= SKIPPED_LIMIT)
                .and_then(|skipped| skipped.iter().map(Skip::parse).collect::<Option<Vec<_>>>())
                .ok_or(INVALID)?;
            let checkpoint = saved
                .get("checkpoint")
                .and_then(Value::as_i64)
                .ok_or(INVALID)?;
            Ok(Entry {
                schedule,
                checkpoint,
                skipped,
            })
        })
        .collect()
}

fn save(path: &Path, entries: &[Entry]) -> Result<(), String> {
    let state: Map<String, Value> = entries
        .iter()
        .map(|entry| {
            let skipped: Vec<Value> = entry.skipped.iter().map(Skip::to_value).collect();
            (
                entry.schedule.key.clone(),
                json!({"checkpoint": entry.checkpoint, "skipped": skipped}),
            )
        })
        .collect();
    let schedules: Vec<&BotSchedule> = entries.iter().map(|entry| &entry.schedule).collect();
    let json = json!({"schedules": schedules, "state": state});
    saved::write_private(path, &json.to_string())
        .and_then(|()| saved::sync_parent(path))
        .map_err(|_| SAVE_ERROR.into())
}

// The host holds the assignment lock for the entry points below.
#[cfg_attr(not(test), expect(dead_code, reason = "the relay API comes next"))]
pub fn list(paths: &Paths, bot_id: &str) -> Result<Vec<Entry>, String> {
    assignments::definition(paths, bot_id)?;
    read(&paths.bot_schedules(bot_id))
}

/// Add a schedule, or replace the one with its key. A new schedule or a new
/// rule starts at `now`, so a time already past never runs at once; a new
/// text alone keeps the checkpoint and the runs it still owes.
#[cfg_attr(not(test), expect(dead_code, reason = "the relay API comes next"))]
pub fn set(paths: &Paths, bot_id: &str, schedule: BotSchedule, now: i64) -> Result<Entry, String> {
    assignments::definition(paths, bot_id)?;
    let path = paths.bot_schedules(bot_id);
    let mut entries = read(&path)?;
    let position = match entries
        .iter()
        .position(|entry| entry.schedule.key == schedule.key)
    {
        Some(position) => {
            let entry = &mut entries[position];
            if entry.schedule.rule != schedule.rule {
                entry.checkpoint = now;
            }
            entry.schedule = schedule;
            position
        }
        None => {
            entries.push(Entry {
                schedule,
                checkpoint: now,
                skipped: Vec::new(),
            });
            entries.len() - 1
        }
    };
    // The list's own rules: at most eight, each key once.
    let schedules: Vec<Value> = entries
        .iter()
        .map(|entry| entry.schedule.to_value())
        .collect();
    BotSchedule::parse_list(&Value::from(schedules))?;
    save(&path, &entries)?;
    Ok(entries.swap_remove(position))
}

#[cfg_attr(not(test), expect(dead_code, reason = "the relay API comes next"))]
pub fn remove(paths: &Paths, bot_id: &str, key: &str) -> Result<(), String> {
    assignments::definition(paths, bot_id)?;
    let path = paths.bot_schedules(bot_id);
    let mut entries = read(&path)?;
    let position = entries
        .iter()
        .position(|entry| entry.schedule.key == key)
        .ok_or(NOT_FOUND)?;
    entries.remove(position);
    save(&path, &entries)
}

/// Queue a bot's due occurrences into `queued`, schedule by schedule, oldest
/// first, saving each schedule's checkpoint after each one. An occurrence
/// that comes while the schedule's latest run is `busy` (the host says why)
/// is recorded as skipped instead. What goes wrong stops only that
/// schedule, at its first unfinished occurrence, and is returned.
pub fn reconcile(
    paths: &Paths,
    bot_id: &str,
    now: i64,
    offset_at: &dyn Fn(i64) -> i64,
    queued: &mut Vec<BotAssignment>,
    running: &dyn Fn(&str, Option<&str>) -> bool,
    busy: &dyn Fn(&str, Option<&str>) -> Option<&'static str>,
) -> Vec<String> {
    // A bot deleted since the pass began has no work to queue, whatever is
    // left of its schedules.
    if assignments::definition(paths, bot_id).is_err_and(|error| error == crate::bots::NOT_FOUND) {
        return Vec::new();
    }
    let path = paths.bot_schedules(bot_id);
    let mut entries = match read(&path) {
        Ok(entries) => entries,
        Err(error) => return vec![error],
    };
    let pass = Pass {
        path: &path,
        history: &paths.bot_assignments(bot_id),
        bot_id,
        running,
        busy,
    };
    let mut errors = Vec::new();
    for index in 0..entries.len() {
        if let Err(error) = pass.run(&mut entries, index, now, offset_at, queued) {
            errors.push(format!("schedule {}: {error}", entries[index].schedule.key));
        }
    }
    errors
}

struct Pass<'a> {
    path: &'a Path,
    history: &'a Path,
    bot_id: &'a str,
    running: &'a dyn Fn(&str, Option<&str>) -> bool,
    busy: &'a dyn Fn(&str, Option<&str>) -> Option<&'static str>,
}

impl Pass<'_> {
    fn run(
        &self,
        entries: &mut [Entry],
        index: usize,
        now: i64,
        offset_at: &dyn Fn(i64) -> i64,
        queued: &mut Vec<BotAssignment>,
    ) -> Result<(), String> {
        let BotSchedule { key, text, rule } = entries[index].schedule.clone();
        let seed = schedule::seed(self.bot_id, &key);
        for occurrence in schedule::due(&rule, &seed, entries[index].checkpoint, now, offset_at) {
            match self.overlap(&key, &occurrence.id)? {
                Some(reason) => {
                    let skipped = &mut entries[index].skipped;
                    skipped.push(Skip {
                        id: occurrence.id,
                        at: occurrence.at,
                        reason: reason.into(),
                    });
                    let excess = skipped.len().saturating_sub(SKIPPED_LIMIT);
                    skipped.drain(..excess);
                }
                // The same submission key as the daily rule and events use.
                None => queued.push(activations::queue(
                    self.history,
                    self.bot_id,
                    &key,
                    &occurrence.id,
                    text.clone(),
                    self.running,
                )?),
            }
            entries[index].checkpoint = occurrence.at;
            save(self.path, entries)?;
        }
        Ok(())
    }

    /// Why the schedule's latest run holds `occurrence` back, if it does. The
    /// occurrence's own work, queued before a crash, is a replay instead.
    fn overlap(&self, key: &str, occurrence: &str) -> Result<Option<&'static str>, String> {
        let prefix = format!("activation:{key}:");
        let latest = assignments::list(self.history, self.bot_id)?
            .into_iter()
            .rev()
            .find(|assignment| assignment.submission_id.starts_with(&prefix));
        let Some(latest) =
            latest.filter(|latest| latest.submission_id[prefix.len()..] != *occurrence)
        else {
            return Ok(None);
        };
        let run = assignments::run(self.history, &latest.id)?;
        Ok((self.busy)(
            &latest.id,
            run.as_ref().and_then(|run| run.session_id.as_deref()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assignments::{self, Outcome, Run};
    use pi_rpc::remote::relay::{BotSpec, minute_of_day};

    /// A bot in a fresh state folder, removed when dropped.
    struct Bot(Paths, String);

    impl Bot {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("gss-schedules-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let paths = Paths::in_dir(&dir);
            paths.create().unwrap();
            let spec = BotSpec {
                name: "Notes".into(),
                instructions: "Summarize notes.".into(),
                cwd: dir.to_str().unwrap().into(),
            };
            let id = crate::bots::create(&paths.bots(), spec).unwrap().id;
            Self(paths, id)
        }

        fn schedule(key: &str, text: &str, rule: Value) -> BotSchedule {
            BotSchedule::parse(&json!({"key": key, "text": text, "rule": rule})).unwrap()
        }

        fn set(&self, key: &str, text: &str, rule: Value, now: i64) -> Result<Entry, String> {
            set(&self.0, &self.1, Self::schedule(key, text, rule), now)
        }

        /// What a pass at `now` queues, and what went wrong.
        fn pass_with(
            &self,
            now: i64,
            offset_at: &dyn Fn(i64) -> i64,
            busy: &dyn Fn(&str, Option<&str>) -> Option<&'static str>,
        ) -> (Vec<BotAssignment>, Vec<String>) {
            let mut queued = Vec::new();
            let errors = reconcile(
                &self.0,
                &self.1,
                now,
                offset_at,
                &mut queued,
                &|_, _| false,
                busy,
            );
            (queued, errors)
        }

        /// The submissions a pass at `now`, on UTC, queues.
        fn pass(&self, now: i64) -> Vec<String> {
            let (queued, errors) = self.pass_with(now, &utc, &|_, _| None);
            assert_eq!(errors, Vec::<String>::new());
            submissions(&queued)
        }

        fn file(&self) -> std::path::PathBuf {
            self.0.bot_schedules(&self.1)
        }
    }

    impl Drop for Bot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.dir);
        }
    }

    fn utc(_: i64) -> i64 {
        0
    }

    fn submissions(queued: &[BotAssignment]) -> Vec<String> {
        queued.iter().map(|a| a.submission_id.clone()).collect()
    }

    // Day 20003 since 1970-01-01 is Monday 2024-10-07.
    const MONDAY: i64 = 20_003;

    /// Unix seconds of `hh:mm` UTC, `day` days after [`MONDAY`].
    fn at(day: i64, time: &str) -> i64 {
        (MONDAY + day) * 86_400 + i64::from(minute_of_day(time).unwrap()) * 60
    }

    fn ran(key: &str, ats: &[i64]) -> Vec<String> {
        ats.iter()
            .map(|at| format!("activation:{key}:at-{}", at / 60))
            .collect()
    }

    fn every(minutes: u32) -> Value {
        json!({"kind": "interval", "every": minutes})
    }

    fn times(times: &[&str]) -> Value {
        json!({"kind": "times", "times": times})
    }

    #[test]
    fn a_new_schedule_never_runs_at_once_and_an_interval_runs_at_its_times() {
        let bot = Bot::new("interval");
        // Saved right on one of its times: that one already passed.
        bot.set("often", "Check.", every(5), at(0, "12:05"))
            .unwrap();
        assert!(bot.pass(at(0, "12:05")).is_empty());
        assert!(bot.pass(at(0, "12:09")).is_empty());
        assert_eq!(bot.pass(at(0, "12:10")), ran("often", &[at(0, "12:10")]));
        assert!(bot.pass(at(0, "12:10")).is_empty());
        assert_eq!(bot.pass(at(0, "12:15")), ran("often", &[at(0, "12:15")]));
        // A schedule's times are the machine's: 09:00 at UTC+2 is 07:00 UTC.
        let local = Bot::new("local");
        local
            .set("morning", "Notes.", times(&["09:00"]), at(0, "06:00"))
            .unwrap();
        let plus_two = |_: i64| 7200;
        let (queued, _) = local.pass_with(at(0, "06:59"), &plus_two, &|_, _| None);
        assert!(queued.is_empty());
        let (queued, _) = local.pass_with(at(0, "07:00"), &plus_two, &|_, _| None);
        assert_eq!(submissions(&queued), ran("morning", &[at(0, "07:00")]));
        assert_eq!(queued[0].text, "Notes.");
    }

    #[test]
    fn a_text_edit_keeps_the_checkpoint_and_a_rule_edit_resets_it() {
        let bot = Bot::new("edits");
        let created = bot
            .set("notes", "Notes.", times(&["09:00"]), at(0, "08:00"))
            .unwrap();
        assert_eq!(created.checkpoint, at(0, "08:00"));
        // Down past 09:00, then only the text changes: the run still owed
        // happens, with the new text.
        let edited = bot
            .set("notes", "New notes.", times(&["09:00"]), at(0, "10:00"))
            .unwrap();
        assert_eq!(edited.checkpoint, at(0, "08:00"));
        let (queued, _) = bot.pass_with(at(0, "10:00"), &utc, &|_, _| None);
        assert_eq!(submissions(&queued), ran("notes", &[at(0, "09:00")]));
        assert_eq!(queued[0].text, "New notes.");
        // A new rule starts now: neither the old rule's 09:00 nor the new
        // 09:30, both past, run at once.
        let moved = bot
            .set("notes", "New notes.", times(&["09:30"]), at(1, "10:00"))
            .unwrap();
        assert_eq!(moved.checkpoint, at(1, "10:00"));
        assert!(bot.pass(at(1, "10:00")).is_empty());
        assert_eq!(bot.pass(at(2, "09:30")), ran("notes", &[at(2, "09:30")]));
    }

    #[test]
    fn a_long_outage_catches_up_the_latest_sub_day_run_or_up_to_seven_days() {
        let bot = Bot::new("catch-up");
        bot.set("often", "Check.", every(5), at(0, "08:00"))
            .unwrap();
        bot.set(
            "twice",
            "Twice.",
            times(&["08:00", "20:00"]),
            at(0, "08:00"),
        )
        .unwrap();
        bot.set("daily", "Notes.", times(&["09:00"]), at(0, "08:00"))
            .unwrap();
        let week: Vec<i64> = (4..=10).map(|day| at(day, "09:00")).collect();
        let mut expected = ran("often", &[at(10, "12:00")]);
        expected.extend(ran("twice", &[at(10, "08:00")]));
        expected.extend(ran("daily", &week));
        assert_eq!(bot.pass(at(10, "12:02")), expected);
        assert!(bot.pass(at(10, "12:02")).is_empty());
    }

    #[test]
    fn an_occurrence_while_the_previous_run_works_is_skipped_recorded_and_passed() {
        let bot = Bot::new("overlap");
        let start = at(0, "12:00");
        bot.set("often", "Check.", every(5), start).unwrap();
        bot.set("other", "Other.", every(5), start).unwrap();
        let (queued, _) = bot.pass_with(start + 300, &utc, &|_, _| None);
        let first = queued[0].id.clone();
        let working = "the previous run was still working";
        let busy = |id: &str, _: Option<&str>| (id == first).then_some(working);
        // 25 occurrences while it works: none runs, the last 20 are kept,
        // and the other schedule runs on.
        for k in 2..=26 {
            let (queued, errors) = bot.pass_with(start + k * 300, &utc, &busy);
            assert!(errors.is_empty(), "{errors:?}");
            assert_eq!(submissions(&queued), ran("other", &[start + k * 300]));
        }
        let entries = list(&bot.0, &bot.1).unwrap();
        let skipped: Vec<Skip> = (7..=26)
            .map(|k| Skip {
                id: format!("at-{}", (start + k * 300) / 60),
                at: start + k * 300,
                reason: working.into(),
            })
            .collect();
        assert_eq!(entries[0].skipped, skipped);
        assert!(entries[1].skipped.is_empty());
        assert_eq!(entries[0].checkpoint, start + 26 * 300);
        let shown = entries[0].wire(&bot.1, start + 26 * 300, &utc);
        assert_eq!(shown["skipped"].as_array().unwrap().len(), SKIPPED_LIMIT);
        assert_eq!(
            shown["skipped"][0],
            json!({"id": skipped[0].id, "at": skipped[0].at, "reason": working})
        );
        // Once it rests, the next occurrence runs.
        let (queued, _) = bot.pass_with(start + 27 * 300, &utc, &|_, _| None);
        assert_eq!(
            submissions(&queued),
            [
                ran("often", &[start + 27 * 300]),
                ran("other", &[start + 27 * 300])
            ]
            .concat()
        );
    }

    #[test]
    fn a_refusal_stops_only_that_schedule_until_it_can_go_on() {
        let bot = Bot::new("refusal");
        bot.set("a", "A.", times(&["09:00"]), at(0, "08:00"))
            .unwrap();
        bot.set("b", "B.", times(&["09:00"]), at(0, "08:00"))
            .unwrap();
        let (queued, _) = bot.pass_with(at(0, "09:00"), &utc, &|_, _| None);
        assert_eq!(
            submissions(&queued),
            [ran("a", &[at(0, "09:00")]), ran("b", &[at(0, "09:00")])].concat()
        );
        // `a`'s last run can't be read: its pass stops, `b`'s goes on.
        let history = bot.0.bot_assignments(&bot.1);
        let run = history.with_extension(format!("{}.run.json", queued[0].id));
        std::fs::write(&run, "{}").unwrap();
        let (queued_now, errors) = bot.pass_with(at(1, "09:00"), &utc, &|_, _| None);
        assert_eq!(submissions(&queued_now), ran("b", &[at(1, "09:00")]));
        assert_eq!(
            errors,
            ["schedule a: private bot run storage is invalid".to_string()]
        );
        // Readable again: `a` catches up the day it owes, once.
        let refused = Run {
            session_id: None,
            outcome: Outcome::NotDelivered("refused".into()),
        };
        assignments::save_run(&history, &queued[0].id, &refused).unwrap();
        assert_eq!(bot.pass(at(1, "09:01")), ran("a", &[at(1, "09:00")]));
        assert!(bot.pass(at(1, "09:02")).is_empty());
    }

    #[test]
    fn schedules_are_stored_per_bot_up_to_eight_and_removed_by_key() {
        let bot = Bot::new("storage");
        assert_eq!(list(&bot.0, &bot.1), Ok(Vec::new()));
        for i in 0..8 {
            bot.set(&format!("s{i}"), "Do it.", every(60), at(0, "08:00"))
                .unwrap();
        }
        let saved = std::fs::read(bot.file()).unwrap();
        assert_eq!(
            bot.set("s8", "Do it.", every(60), at(0, "09:00")),
            Err("schedules must be a list of up to 8, each with its own key".into())
        );
        assert_eq!(std::fs::read(bot.file()).unwrap(), saved);
        // Replacing one of the eight is fine.
        bot.set("s0", "Done.", every(60), at(0, "09:00")).unwrap();
        assert_eq!(list(&bot.0, &bot.1).unwrap()[0].schedule.text, "Done.");
        assert_eq!(remove(&bot.0, &bot.1, "s9"), Err(NOT_FOUND.into()));
        remove(&bot.0, &bot.1, "s0").unwrap();
        let keys: Vec<String> = list(&bot.0, &bot.1)
            .unwrap()
            .into_iter()
            .map(|entry| entry.schedule.key)
            .collect();
        assert_eq!(keys, (1..8).map(|i| format!("s{i}")).collect::<Vec<_>>());
        assert!(bot.0.bot_files(&bot.1).unwrap().contains(&bot.file()));
        // Another bot's or a missing one's.
        let missing = "ffffffffffffffff";
        assert_eq!(list(&bot.0, missing), Err("private bot not found".into()));
        assert_eq!(
            set(&bot.0, missing, Bot::schedule("a", "A.", every(5)), 0),
            Err("private bot not found".into())
        );
        // What isn't a schedule list is refused, never replaced.
        for broken in ["{}".to_string(), " ".repeat(600 * 1024)] {
            std::fs::write(bot.file(), &broken).unwrap();
            assert_eq!(
                list(&bot.0, &bot.1),
                Err("private bot schedule storage is invalid".into())
            );
            assert!(bot.set("a", "A.", every(5), 0).is_err());
            assert_eq!(std::fs::read_to_string(bot.file()).unwrap(), broken);
        }
    }

    #[test]
    fn a_deleted_bot_queues_nothing_even_with_its_schedules_left_behind() {
        let bot = Bot::new("deleted");
        bot.set("often", "Check.", every(5), at(0, "08:00"))
            .unwrap();
        crate::bots::remove(&bot.0.bots(), &bot.1).unwrap();
        assert!(bot.pass(at(3, "08:00")).is_empty());
        assert!(!bot.0.bot_assignments(&bot.1).exists());
    }
}
