//! A private bot's schedules (`bot-<id>-schedules.json`) and the pass that
//! queues what they make due. The daily rule (`activations.rs`) is apart
//! and unchanged.
//!
//! Each schedule keeps a checkpoint, the moment up to which it was handled:
//! "now" when it is created or its rule changes, so it never runs at once.
//! A pass queues the occurrences after it oldest first, with the catch-up
//! policy of [`schedule::due`], and moves it past each one after saving.
//! An occurrence whose schedule's previous run still works is skipped and
//! recorded instead. What stops a schedule's pass is recorded too, until a
//! pass goes through or its rule changes; when that record can't be saved,
//! the server keeps it in memory ([`Halts`]) instead.

use std::collections::HashMap;
use std::path::Path;

use pi_rpc::remote::relay::BotAssignment;
use pi_rpc::remote::schedule::{self, BotSchedule, Rule};
use serde_json::{Map, Value, json};

use crate::{activations, assignments, paths::Paths, saved};

/// How many skipped occurrences each schedule remembers.
pub const SKIPPED_LIMIT: usize = 20;

pub const NOT_FOUND: &str = "private bot schedule not found";
const READ_ERROR: &str = "could not read private bot schedules";
const INVALID: &str = "private bot schedule storage is invalid";
const SAVE_ERROR: &str = "could not save private bot schedules";
/// Eight schedules whose text escapes to 6 bytes per byte, and their skips.
const BYTES_LIMIT: usize = 512 * 1024;
/// The longest skip reason or error message a schedule keeps.
const MESSAGE_LIMIT: usize = 256;

fn message(field: Option<&Value>) -> Option<String> {
    field?
        .as_str()
        .filter(|text| !text.is_empty() && text.len() <= MESSAGE_LIMIT)
        .map(str::to_string)
}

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
        Some(Self {
            id: fields
                .get("id")?
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 64)?
                .to_string(),
            at: fields.get("at")?.as_i64()?,
            reason: message(fields.get("reason"))?,
        })
    }
}

/// What stopped a schedule's pass, and since when.
#[derive(Debug, Clone, PartialEq)]
pub struct Halt {
    pub at: i64,
    pub message: String,
}

impl Halt {
    fn to_value(&self) -> Value {
        json!({"at": self.at, "message": self.message})
    }

    fn parse(halt: &Value) -> Option<Self> {
        let fields = halt.as_object().filter(|fields| fields.len() == 2)?;
        Some(Self {
            at: fields.get("at")?.as_i64()?,
            message: message(fields.get("message"))?,
        })
    }
}

/// A schedule and its state.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub schedule: BotSchedule,
    pub checkpoint: i64,
    pub skipped: Vec<Skip>,
    /// Set while what went wrong stops its pass.
    pub error: Option<Halt>,
}

impl Entry {
    /// What a client reads: the schedule, its next 3 runs (each with the
    /// clock's UTC offset at that run, in minutes east, so a run past a
    /// daylight saving change reads right), its recent skips and what stops
    /// it, if anything does.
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
        .map(|occurrence| {
            let offset = offset_at(occurrence.at) / 60;
            json!({"at": occurrence.at, "id": occurrence.id, "offset": offset})
        })
        .collect();
        let mut shown = self.schedule.to_value();
        shown["next"] = next.into();
        shown["skipped"] = self.skipped.iter().map(Skip::to_value).collect();
        shown["error"] = self.error.as_ref().map_or(Value::Null, Halt::to_value);
        shown
    }
}

/// What stops each schedule as the pass last knew it, where saving that
/// failed, by bot and key, with the rule it stopped. It stands for the
/// saved state until a save goes through, so a schedule its own storage
/// can't record never looks healthy. It lasts until a pass saves that
/// schedule's state ([`Self::settle`]), the schedule starts over (a new
/// rule) or is removed ([`Self::forget`]), or its bot is deleted
/// ([`Self::forget_bot`]).
#[derive(Debug, Default)]
pub struct Halts(HashMap<(String, String), (Rule, Option<Halt>)>);

impl Halts {
    /// What stops `entry` now: the unsaved halt for its rule, or its saved one.
    fn known(&self, bot_id: &str, entry: &Entry) -> Option<Halt> {
        match self.0.get(&(bot_id.into(), entry.schedule.key.clone())) {
            Some((rule, halt)) if *rule == entry.schedule.rule => halt.clone(),
            _ => entry.error.clone(),
        }
    }

    /// `entry` as clients see it.
    pub fn show(&self, bot_id: &str, entry: &mut Entry) {
        entry.error = self.known(bot_id, entry);
    }

    /// What stops a schedule, its save having failed, for `rule`.
    fn keep(&mut self, bot_id: &str, key: &str, rule: Rule, halt: Option<Halt>) {
        self.0.insert((bot_id.into(), key.into()), (rule, halt));
    }

    /// A schedule whose saved state is what the pass knows.
    fn settle(&mut self, bot_id: &str, key: &str) {
        self.0.remove(&(bot_id.into(), key.into()));
    }

    /// A schedule removed, or set with a new rule: it starts over.
    pub fn forget(&mut self, bot_id: &str, key: &str) {
        self.0.remove(&(bot_id.into(), key.into()));
    }

    /// A deleted bot's schedules.
    pub fn forget_bot(&mut self, bot_id: &str) {
        self.0.retain(|(bot, _), _| bot != bot_id);
    }

    #[cfg(all(test, unix))]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The saved list: `{"schedules": [...], "state": {key: {checkpoint,
/// skipped, error?}}}`.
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
                .filter(|saved| saved.len() == 2 + usize::from(saved.contains_key("error")))
                .ok_or(INVALID)?;
            let error = saved
                .get("error")
                .map(|error| Halt::parse(error).ok_or(INVALID))
                .transpose()?;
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
                error,
            })
        })
        .collect()
}

fn save(path: &Path, entries: &[Entry]) -> Result<(), String> {
    let state: Map<String, Value> = entries
        .iter()
        .map(|entry| {
            let skipped: Vec<Value> = entry.skipped.iter().map(Skip::to_value).collect();
            let mut state = json!({"checkpoint": entry.checkpoint, "skipped": skipped});
            if let Some(error) = &entry.error {
                state["error"] = error.to_value();
            }
            (entry.schedule.key.clone(), state)
        })
        .collect();
    let schedules: Vec<&BotSchedule> = entries.iter().map(|entry| &entry.schedule).collect();
    let json = json!({"schedules": schedules, "state": state});
    saved::write_private(path, &json.to_string())
        .and_then(|()| saved::sync_parent(path))
        .map_err(|_| SAVE_ERROR.into())
}

// The host holds the assignment lock for the entry points below.
pub fn list(paths: &Paths, bot_id: &str) -> Result<Vec<Entry>, String> {
    assignments::definition(paths, bot_id)?;
    read(&paths.bot_schedules(bot_id))
}

/// Add a schedule, or replace the one with its key. A new schedule or a new
/// rule starts over at `now`, so a time already past never runs at once,
/// and with no error; a new text alone keeps the checkpoint, the runs it
/// still owes and what stops it. Also whether it started over, so that the
/// caller forgets what it [`Halts`] for it.
pub fn set(
    paths: &Paths,
    bot_id: &str,
    schedule: BotSchedule,
    now: i64,
) -> Result<(Entry, bool), String> {
    assignments::definition(paths, bot_id)?;
    let path = paths.bot_schedules(bot_id);
    let mut entries = read(&path)?;
    let (position, restarted) = match entries
        .iter()
        .position(|entry| entry.schedule.key == schedule.key)
    {
        Some(position) => {
            let entry = &mut entries[position];
            let restarted = entry.schedule.rule != schedule.rule;
            if restarted {
                entry.checkpoint = now;
                entry.error = None;
            }
            entry.schedule = schedule;
            (position, restarted)
        }
        None => {
            entries.push(Entry {
                schedule,
                checkpoint: now,
                skipped: Vec::new(),
                error: None,
            });
            (entries.len() - 1, true)
        }
    };
    // The list's own rules: at most eight, each key once.
    let schedules: Vec<Value> = entries
        .iter()
        .map(|entry| entry.schedule.to_value())
        .collect();
    BotSchedule::parse_list(&Value::from(schedules))?;
    save(&path, &entries)?;
    Ok((entries.swap_remove(position), restarted))
}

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
/// schedule, at its first unfinished occurrence, and is returned; a halt
/// that can't be saved is kept in the host's [`Halts`].
pub fn reconcile(
    paths: &Paths,
    bot_id: &str,
    now: i64,
    offset_at: &dyn Fn(i64) -> i64,
    queued: &mut Vec<BotAssignment>,
    host: Host,
) -> Vec<String> {
    let Host {
        running,
        busy,
        halts,
    } = host;
    // A bot deleted since the pass began has no work to queue, whatever is
    // left of its schedules, and nothing that stops them.
    if assignments::definition(paths, bot_id).is_err_and(|error| error == crate::bots::NOT_FOUND) {
        halts.forget_bot(bot_id);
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
        let outcome = pass.run(&mut entries, index, now, offset_at, queued);
        let entry = &mut entries[index];
        let (key, rule) = (entry.schedule.key.clone(), entry.schedule.rule.clone());
        // What stops it is saved once, with when it first did; a pass that
        // goes through clears it. Neither save matters to the work itself.
        let known = halts.known(bot_id, entry);
        let halt = match &outcome {
            Ok(()) => None,
            Err(error) => {
                let message = clip(error);
                let same = known.clone().filter(|halt| halt.message == message);
                Some(same.unwrap_or(Halt { at: now, message }))
            }
        };
        let changed = halt != known;
        if let Err(error) = outcome {
            errors.push(format!("schedule {key}: {error}"));
        }
        if entry.error == halt {
            halts.settle(bot_id, &key);
            continue;
        }
        entry.error = halt.clone();
        match save(&path, &entries) {
            Ok(()) => halts.settle(bot_id, &key),
            // Kept in memory instead, and said once, not on each pass.
            Err(error) => {
                halts.keep(bot_id, &key, rule, halt);
                if changed {
                    errors.push(format!("schedule {key}: {error}"));
                }
            }
        }
    }
    errors
}

/// What the host lends a pass: whether an assignment must stay in its
/// history (`running`), why a schedule's latest run holds the next one back
/// (`busy`), and what stops schedules where saving it failed (`halts`).
pub struct Host<'a> {
    pub running: &'a dyn Fn(&str, Option<&str>) -> bool,
    pub busy: &'a dyn Fn(&str, Option<&str>) -> Option<&'static str>,
    pub halts: &'a mut Halts,
}

/// A message a schedule's state can keep: not empty, and not too long.
fn clip(text: &str) -> String {
    let mut end = text.len().min(MESSAGE_LIMIT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    match &text[..end] {
        "" => "unknown error".into(),
        clipped => clipped.into(),
    }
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

    /// Why the schedule's latest run holds `occurrence` back, if it does.
    /// Only its own runs (`at-…` occurrences) count, not daily or event work
    /// sharing its key; and the occurrence's own work, queued before a crash,
    /// is a replay instead.
    fn overlap(&self, key: &str, occurrence: &str) -> Result<Option<&'static str>, String> {
        let prefix = format!("activation:{key}:at-");
        let own = format!("activation:{key}:{occurrence}");
        let latest = assignments::list(self.history, self.bot_id)?
            .into_iter()
            .rev()
            .find(|assignment| assignment.submission_id.starts_with(&prefix));
        let Some(latest) = latest.filter(|latest| latest.submission_id != own) else {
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

    /// A bot in a fresh state folder, removed when dropped, and the halts
    /// its passes couldn't save.
    struct Bot(Paths, String, std::cell::RefCell<Halts>);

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
            Self(paths, id, Default::default())
        }

        fn schedule(key: &str, text: &str, rule: Value) -> BotSchedule {
            BotSchedule::parse(&json!({"key": key, "text": text, "rule": rule})).unwrap()
        }

        fn set(&self, key: &str, text: &str, rule: Value, now: i64) -> Result<Entry, String> {
            let (entry, restarted) = set(&self.0, &self.1, Self::schedule(key, text, rule), now)?;
            // As the host does.
            if restarted {
                self.2.borrow_mut().forget(&self.1, key);
            }
            Ok(entry)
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
                Host {
                    running: &|_, _| false,
                    busy,
                    halts: &mut self.2.borrow_mut(),
                },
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

        fn history(&self) -> std::path::PathBuf {
            self.0.bot_assignments(&self.1)
        }

        fn entry(&self, key: &str) -> Entry {
            list(&self.0, &self.1)
                .unwrap()
                .into_iter()
                .find(|entry| entry.schedule.key == key)
                .unwrap()
        }

        /// A schedule as a client reads it: with what stops it, saved or not.
        #[cfg(unix)]
        fn shown(&self, key: &str) -> Entry {
            let mut entry = self.entry(key);
            self.2.borrow().show(&self.1, &mut entry);
            entry
        }
    }

    impl Drop for Bot {
        fn drop(&mut self) {
            // Writable again, should a test that locks it fail.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let writable = std::fs::Permissions::from_mode(0o700);
                let _ = std::fs::set_permissions(&self.0.dir, writable);
            }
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
    fn each_listed_run_carries_the_clocks_offset_at_that_run() {
        let bot = Bot::new("offsets");
        let now = at(0, "00:00");
        // UTC-5 until Tuesday 12:00 UTC, then UTC-4: 09:00 local moves an
        // hour earlier in UTC, and each run says which offset it is on.
        let switch = at(1, "12:00");
        let shifting = move |instant: i64| {
            if instant < switch {
                -5 * 3600
            } else {
                -4 * 3600
            }
        };
        let entry = bot
            .set("morning", "Review.", times(&["09:00"]), now)
            .unwrap();
        let shown = entry.wire(&bot.1, now, &shifting);
        let runs: Vec<(i64, i64)> = (shown["next"].as_array().unwrap().iter())
            .map(|run| (run["at"].as_i64().unwrap(), run["offset"].as_i64().unwrap()))
            .collect();
        assert_eq!(
            runs,
            [
                (at(0, "14:00"), -300),
                (at(1, "13:00"), -240),
                (at(2, "13:00"), -240)
            ]
        );
        assert_eq!(
            shown["next"][0],
            json!({"at": at(0, "14:00"), "id": format!("at-{}", at(0, "14:00") / 60),
                "offset": -300})
        );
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

    #[test]
    fn a_schedule_stopped_by_an_error_says_so_until_it_goes_on_or_its_rule_changes() {
        let bot = Bot::new("halted");
        bot.set("a", "A.", times(&["09:00"]), at(0, "08:00"))
            .unwrap();
        bot.set("b", "B.", times(&["09:00"]), at(0, "08:00"))
            .unwrap();
        let (queued, _) = bot.pass_with(at(0, "09:00"), &utc, &|_, _| None);
        let run = bot
            .history()
            .with_extension(format!("{}.run.json", queued[0].id));
        std::fs::write(&run, "{}").unwrap();
        let invalid = "private bot run storage is invalid";
        let halted = Some(Halt {
            at: at(1, "09:00"),
            message: invalid.into(),
        });
        let (_, errors) = bot.pass_with(at(1, "09:00"), &utc, &|_, _| None);
        assert_eq!(errors, [format!("schedule a: {invalid}")]);
        assert_eq!(bot.entry("a").error, halted);
        assert_eq!(bot.entry("b").error, None);
        let shown = bot.entry("a").wire(&bot.1, at(1, "09:00"), &utc);
        assert_eq!(
            shown["error"],
            json!({"at": at(1, "09:00"), "message": invalid})
        );
        assert_eq!(bot.entry("b").wire(&bot.1, 0, &utc)["error"], Value::Null);
        // Still stopped by the same error: it says since when, and the file
        // isn't written again each pass.
        let saved = std::fs::read(bot.file()).unwrap();
        let (_, errors) = bot.pass_with(at(1, "09:05"), &utc, &|_, _| None);
        assert_eq!(errors.len(), 1);
        assert_eq!(std::fs::read(bot.file()).unwrap(), saved);
        // A new text doesn't clear it; a pass that goes through does.
        bot.set("a", "New A.", times(&["09:00"]), at(1, "09:06"))
            .unwrap();
        assert_eq!(bot.entry("a").error, halted);
        let refused = Run {
            session_id: None,
            outcome: Outcome::NotDelivered("refused".into()),
        };
        assignments::save_run(&bot.history(), &queued[0].id, &refused).unwrap();
        let (again, errors) = bot.pass_with(at(1, "09:10"), &utc, &|_, _| None);
        assert_eq!(errors, Vec::<String>::new());
        assert_eq!(submissions(&again), ran("a", &[at(1, "09:00")]));
        assert_eq!(bot.entry("a").error, None);
        // Stopped again, then a new rule: it starts over, with no error.
        let latest = bot
            .history()
            .with_extension(format!("{}.run.json", again[0].id));
        std::fs::write(&latest, "{}").unwrap();
        let (_, errors) = bot.pass_with(at(2, "09:00"), &utc, &|_, _| None);
        assert_eq!(errors.len(), 1);
        assert!(bot.entry("a").error.is_some());
        bot.set("a", "New A.", times(&["10:00"]), at(2, "09:30"))
            .unwrap();
        assert_eq!(bot.entry("a").error, None);
        assert_eq!(bot.entry("a").checkpoint, at(2, "09:30"));
    }

    #[test]
    fn only_a_schedules_own_runs_hold_it_back_not_daily_or_event_work_with_its_key() {
        let bot = Bot::new("shared-key");
        let start = at(0, "12:00");
        bot.set("notes", "Check.", every(5), start).unwrap();
        let queue = |occurrence: &str| {
            activations::queue(
                &bot.history(),
                &bot.1,
                "notes",
                occurrence,
                "Daily.".into(),
                &|_, _| false,
            )
            .unwrap()
        };
        let daily = queue(&format!("utc-{MONDAY}"));
        let event = queue("revision-42");
        let working = |id: &str, _: Option<&str>| {
            (id == daily.id || id == event.id).then_some("the previous run was still working")
        };
        let (queued, errors) = bot.pass_with(start + 300, &utc, &working);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(submissions(&queued), ran("notes", &[start + 300]));
        assert!(bot.entry("notes").skipped.is_empty());
    }

    #[test]
    fn a_replay_after_a_crash_is_neither_a_duplicate_nor_an_overlap() {
        let bot = Bot::new("replay");
        let start = at(0, "12:00");
        bot.set("often", "Check.", every(5), start).unwrap();
        // Queued before a crash, its checkpoint never saved.
        let first = activations::queue(
            &bot.history(),
            &bot.1,
            "often",
            &format!("at-{}", (start + 300) / 60),
            "Check.".into(),
            &|_, _| false,
        )
        .unwrap();
        let working = |_: &str, _: Option<&str>| Some("the previous run was still working");
        let (queued, errors) = bot.pass_with(start + 300, &utc, &working);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].id, first.id);
        assert_eq!(assignments::list(&bot.history(), &bot.1).unwrap().len(), 1);
        let entry = bot.entry("often");
        assert!(entry.skipped.is_empty());
        assert_eq!(entry.checkpoint, start + 300);
    }

    #[test]
    fn each_kind_catches_up_by_how_often_it_runs_in_a_day() {
        let cases = [
            (
                json!({"kind":"every_days","every":1,"from":"2024-01-01","times":["09:00"]}),
                10,
                7,
            ),
            (
                json!({"kind":"every_days","every":1,"from":"2024-01-01","times":["09:00","21:00"]}),
                10,
                1,
            ),
            (
                json!({"kind":"weekly","every":1,"from":"2024-01-01","days":[1],"times":["09:00"]}),
                70,
                7,
            ),
            (
                json!({"kind":"weekly","every":1,"from":"2024-01-01","days":[1],"times":["09:00","10:00"]}),
                70,
                1,
            ),
            (
                json!({"kind":"monthly","on":{"day":1},"times":["09:00"]}),
                300,
                7,
            ),
            (
                json!({"kind":"monthly","on":"last","times":["09:00","10:00"]}),
                300,
                1,
            ),
            (
                json!({"kind":"times","times":["09:00"],"days":[1,3]}),
                30,
                7,
            ),
            (
                json!({"kind":"random","window":{"from":"09:00","to":"10:00"},"count":1}),
                10,
                7,
            ),
            (
                json!({"kind":"random","window":{"from":"09:00","to":"10:00"},"count":2}),
                10,
                1,
            ),
            (json!({"kind":"interval","every":1440}), 10, 7),
            (json!({"kind":"interval","every":5}), 10, 1),
        ];
        for (i, (rule, days, want)) in cases.into_iter().enumerate() {
            let bot = Bot::new(&format!("kind-{i}"));
            bot.set("k", "Go.", rule.clone(), at(0, "08:00")).unwrap();
            let ran = bot.pass(at(days, "23:59"));
            assert_eq!(ran.len(), want, "{rule} {ran:?}");
            assert!(bot.pass(at(days, "23:59")).is_empty());
            let minute = |s: &String| s.rsplit('-').next().unwrap().parse::<i64>().unwrap();
            assert!(
                ran.windows(2)
                    .all(|pair| minute(&pair[0]) < minute(&pair[1]))
            );
        }
    }

    #[test]
    fn a_local_time_the_clock_skips_or_repeats_runs_once_in_the_pass() {
        // Berlin-like: UTC+1 to UTC+2 at 01:00 UTC on day 1, back on day 3.
        let spring = (MONDAY + 1) * 86_400 + 3600;
        let fall = (MONDAY + 3) * 86_400 + 3600;
        let berlin = move |t: i64| {
            if (spring..fall).contains(&t) {
                7200
            } else {
                3600
            }
        };
        let bot = Bot::new("dst");
        bot.set("k", "Go.", times(&["02:30"]), at(0, "12:00"))
            .unwrap();
        let mut passes = Vec::new();
        let mut now = at(0, "12:00");
        while now <= at(4, "12:00") {
            let (queued, errors) = bot.pass_with(now, &berlin, &|_, _| None);
            assert!(errors.is_empty());
            passes.extend(queued.into_iter().map(|a| (now, a.submission_id)));
            now += 60;
        }
        // Day 1's 02:30 never shows: it runs at the jump. Day 3's shows
        // twice: it runs the first time.
        let expected: Vec<(i64, String)> = [spring, at(2, "00:30"), at(3, "00:30"), at(4, "01:30")]
            .into_iter()
            .map(|t| (t, ran("k", &[t]).remove(0)))
            .collect();
        assert_eq!(passes, expected);
    }

    #[test]
    fn invalid_files_are_left_untouched_by_the_pass_and_requests() {
        let bot = Bot::new("invalid");
        bot.set("a", "A.", every(5), at(0, "08:00")).unwrap();
        let good: Value = serde_json::from_slice(&std::fs::read(bot.file()).unwrap()).unwrap();
        let rule = good["schedules"][0]["rule"].clone();
        let one = json!([{"key":"a","text":"A.","rule":rule}]);
        let state = |state: Value| json!({"schedules": one, "state": {"a": state}}).to_string();
        let skip = json!({"id":"at-1","at":60,"reason":"r"});
        let cases = vec![
            json!({"schedules":[{"key":"a","text":"A.","rule":rule},{"key":"a","text":"B.","rule":rule}],
                "state":{"a":{"checkpoint":0,"skipped":[]}}})
            .to_string(),
            json!({"schedules": one, "state":{"b":{"checkpoint":0,"skipped":[]}}}).to_string(),
            state(json!({"checkpoint":"0","skipped":[]})),
            state(json!({"checkpoint":1.5,"skipped":[]})),
            state(json!({"checkpoint":0,"skipped":vec![skip.clone(); 21]})),
            state(json!({"checkpoint":0,"skipped":[],"error":{"at":0,"message":""}})),
            state(json!({"checkpoint":0,"skipped":[],"error":null})),
            state(json!({"checkpoint":0,"skipped":[],"later":1})),
            json!({"schedules": one, "state":{"a":{"checkpoint":0,"skipped":[]}},"x":1}).to_string(),
            json!({"schedules":[{"key":"a","text":"A.","rule":{"kind":"interval","every":4}}],
                "state":{"a":{"checkpoint":0,"skipped":[]}}})
            .to_string(),
            format!("{good} x"),
        ];
        for broken in cases {
            std::fs::write(bot.file(), &broken).unwrap();
            let (queued, errors) = bot.pass_with(at(5, "08:00"), &utc, &|_, _| None);
            assert!(queued.is_empty());
            assert_eq!(errors, vec![INVALID.to_string()], "{broken}");
            assert!(bot.set("b", "B.", every(5), 0).is_err());
            assert_eq!(remove(&bot.0, &bot.1, "a"), Err(INVALID.into()));
            assert_eq!(std::fs::read_to_string(bot.file()).unwrap(), broken);
        }
        assert!(!bot.history().exists());
    }

    #[test]
    fn the_largest_file_a_bot_can_reach_fits_the_cap() {
        let bot = Bot::new("size");
        // Each text byte escapes to six.
        let text: String = "\u{1}".repeat(8192);
        for i in 0..8 {
            let key = format!("{}{i}", "k".repeat(63));
            bot.set(&key, &text, every(5), at(0, "08:00")).unwrap();
        }
        // Every schedule's skips and error as long as they get.
        let path = bot.file();
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for (_, state) in record["state"].as_object_mut().unwrap() {
            state["skipped"] = (0..20)
                .map(|k| {
                    json!({"id": format!("at-{}", i64::MAX / 60 - k), "at": i64::MAX - k,
                        "reason": "r".repeat(MESSAGE_LIMIT)})
                })
                .collect();
            state["checkpoint"] = json!(i64::MIN);
            state["error"] = json!({"at": i64::MIN, "message": "m".repeat(MESSAGE_LIMIT)});
        }
        std::fs::write(&path, record.to_string()).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() < BYTES_LIMIT as u64);
        assert_eq!(list(&bot.0, &bot.1).unwrap().len(), 8);
    }

    /// A halt whose own save fails is still shown, since when it first
    /// stopped the schedule, and said once, until a pass goes through or
    /// the rule changes.
    #[cfg(unix)]
    #[test]
    fn a_halt_that_cannot_be_saved_still_shows_until_a_pass_goes_through_or_the_rule_changes() {
        use std::os::unix::fs::PermissionsExt as _;
        if root() {
            return;
        }
        let bot = Bot::new("unsaved");
        bot.set("a", "A.", times(&["09:00"]), at(0, "08:00"))
            .unwrap();
        let writable = |yes: bool| {
            let mode = if yes { 0o700 } else { 0o500 };
            std::fs::set_permissions(&bot.0.dir, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let failed = "could not save private bot assignment";
        writable(false);
        let (queued, errors) = bot.pass_with(at(0, "09:00"), &utc, &|_, _| None);
        assert!(queued.is_empty());
        assert_eq!(
            errors,
            [
                format!("schedule a: {failed}"),
                format!("schedule a: {SAVE_ERROR}")
            ]
        );
        let halted = Some(Halt {
            at: at(0, "09:00"),
            message: failed.into(),
        });
        assert_eq!(bot.shown("a").error, halted);
        // The same error again: once a pass, and the halt as it was.
        let (_, errors) = bot.pass_with(at(0, "09:05"), &utc, &|_, _| None);
        assert_eq!(errors, [format!("schedule a: {failed}")]);
        assert_eq!(bot.shown("a").error, halted);
        writable(true);
        assert_eq!(bot.pass(at(0, "09:10")), ran("a", &[at(0, "09:00")]));
        assert_eq!(bot.shown("a").error, None);
        // Stopped again, then a new rule: no error.
        writable(false);
        let (_, errors) = bot.pass_with(at(1, "09:00"), &utc, &|_, _| None);
        assert_eq!(errors.len(), 2);
        assert!(bot.shown("a").error.is_some());
        writable(true);
        bot.set("a", "A.", times(&["10:00"]), at(1, "09:30"))
            .unwrap();
        assert_eq!(bot.shown("a").error, None);
        assert!(bot.pass(at(1, "09:31")).is_empty());
        assert_eq!(bot.shown("a").error, None);
        assert!(bot.2.borrow().0.is_empty());
    }

    /// Whether a read-only folder can't make a save fail here: root writes
    /// to it anyway. Tests that need a failing save skip then.
    #[cfg(unix)]
    fn root() -> bool {
        // SAFETY: `geteuid` only reads the process's credentials.
        let root = unsafe { libc::geteuid() } == 0;
        if root {
            eprintln!("skipped: root writes to a read-only folder");
        }
        root
    }

    #[cfg(unix)]
    #[test]
    fn a_pass_for_a_deleted_bot_forgets_what_stopped_its_schedules() {
        use std::os::unix::fs::PermissionsExt as _;
        if root() {
            return;
        }
        let bot = Bot::new("gone");
        bot.set("a", "A.", times(&["09:00"]), at(0, "08:00"))
            .unwrap();
        let mode = |mode| std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&bot.0.dir, mode(0o500)).unwrap();
        let (_, errors) = bot.pass_with(at(0, "09:00"), &utc, &|_, _| None);
        std::fs::set_permissions(&bot.0.dir, mode(0o700)).unwrap();
        assert_eq!(errors.len(), 2);
        assert!(!bot.2.borrow().is_empty());
        crate::bots::remove(&bot.0.bots(), &bot.1).unwrap();
        assert!(bot.pass(at(0, "09:05")).is_empty());
        assert!(bot.2.borrow().is_empty());
    }

    #[test]
    fn clip_keeps_a_message_within_the_limit_at_a_char_boundary_and_names_an_empty_one() {
        assert_eq!(clip(""), "unknown error");
        assert_eq!(clip("short"), "short");
        let full = "a".repeat(MESSAGE_LIMIT);
        assert_eq!(clip(&format!("{full}b")), full);
        // A two-byte letter across the limit is left out whole.
        let across = format!("{}é and more", "a".repeat(MESSAGE_LIMIT - 1));
        assert_eq!(clip(&across), "a".repeat(MESSAGE_LIMIT - 1));
        let wide = clip(&"€".repeat(100));
        assert_eq!(wide, "€".repeat(MESSAGE_LIMIT / 3));
        for message in [full, clip(&across), wide, clip("")] {
            let halt = Halt { at: 7, message };
            assert_eq!(Halt::parse(&halt.to_value()), Some(halt));
        }
    }

    #[test]
    fn removing_and_adding_again_starts_over_and_an_unchanged_set_keeps_the_checkpoint() {
        let bot = Bot::new("readd");
        let rule = times(&["09:00"]);
        bot.set("a", "A.", rule.clone(), at(0, "08:00")).unwrap();
        let kept = bot.set("a", "A.", rule.clone(), at(0, "10:00")).unwrap();
        assert_eq!(kept.checkpoint, at(0, "08:00"));
        remove(&bot.0, &bot.1, "a").unwrap();
        let again = bot.set("a", "A.", rule.clone(), at(0, "10:00")).unwrap();
        assert_eq!(again.checkpoint, at(0, "10:00"));
        assert!(bot.pass(at(0, "10:00")).is_empty());
        // The clock back before the checkpoint: nothing, and nothing written.
        let before = std::fs::read(bot.file()).unwrap();
        assert!(bot.pass(at(-3, "10:00")).is_empty());
        assert_eq!(std::fs::read(bot.file()).unwrap(), before);
    }
}
