//! Local stats input: parent and subagent session files, streamed once and
//! cached by mtime and length, and the local UTC offset.

use std::collections::HashMap;
use std::fs::{DirEntry, FileType};
use std::io::{BufRead as _, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gentle_core::usage::stats::{SessionRecord, UNKNOWN, text_or, usage_record};
use gentle_core::usage::time::parse_iso_ms;
use pi_rpc::file_cache::{FileCache, Stamp};
use serde_json::Value;

/// Session files above this size are skipped rather than streamed.
pub(super) const MAX_SESSION_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct StatsData {
    pub sessions: Vec<SessionRecord>,
    pub files: usize,
    pub skipped_large: Vec<(PathBuf, u64)>,
    pub unreadable: usize,
}

/// Streams one session file: the header line, then only lines that mention
/// `"assistant"`. `None` for a file without a session header.
fn read_session_file(
    path: &Path,
    dir: &str,
    has_parent_file: bool,
) -> std::io::Result<Option<SessionRecord>> {
    let mut reader = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut line = Vec::new();
    let mut record: Option<SessionRecord> = None;
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let Some(session) = record.as_mut() else {
            if text.trim().is_empty() {
                continue;
            }
            let header: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if header.get("type").and_then(Value::as_str) != Some("session") {
                return Ok(None);
            }
            record = Some(SessionRecord {
                id: text_or(header.get("id"), UNKNOWN),
                cwd: text_or(header.get("cwd"), ""),
                dir: dir.to_string(),
                has_parent_file,
                started_at: header
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(parse_iso_ms),
                messages: Vec::new(),
            });
            continue;
        };
        if !text.contains("\"assistant\"") {
            continue;
        }
        if let Some(usage) = serde_json::from_str::<Value>(&text)
            .ok()
            .as_ref()
            .and_then(usage_record)
        {
            session.messages.push(usage);
        }
    }
    if let Some(record) = record.as_mut()
        && record.started_at.is_none()
    {
        record.started_at = record.messages.first().map(|m| m.timestamp);
    }
    Ok(record)
}

fn usage_rank(record: &SessionRecord) -> (usize, i64) {
    let latest = record
        .messages
        .iter()
        .map(|m| m.timestamp)
        .max()
        .unwrap_or(i64::MIN);
    (record.messages.len(), latest)
}

/// Parsed session files, so refreshing Stats only reads new or changed ones.
/// Freed when the Usage screen closes ([`forget_sessions`]).
static SESSION_RECORDS: FileCache<Option<SessionRecord>> = FileCache::new(16_384);

/// Parent sessions live at `sessions/<dir>/*.jsonl`. Pi writes subagent
/// files directly into Gentle Agents' `gentle-agents/sessions` directory.
/// Keep the richest copy per id, while preserving parent-store membership and project.
pub fn load_sessions(agent_home: &Path, max_bytes: u64) -> StatsData {
    load_sessions_in(&SESSION_RECORDS, agent_home, max_bytes)
}

/// Drop the parsed sessions: nothing reads them until Stats opens again.
pub fn forget_sessions() {
    SESSION_RECORDS.clear();
}

fn directory_entries<'a>(
    path: &Path,
    optional: bool,
    unreadable: &'a mut usize,
) -> impl Iterator<Item = (DirEntry, FileType)> + use<'a> {
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => Some(entries),
        Err(err) => {
            // Only absence is allowed, not an existing path that fails enumeration.
            let absent = optional
                && err.kind() == ErrorKind::NotFound
                && path
                    .symlink_metadata()
                    .is_err_and(|err| err.kind() == ErrorKind::NotFound);
            if !absent {
                *unreadable += 1;
            }
            None
        }
    };
    entries.into_iter().flatten().filter_map(move |entry| {
        match entry.and_then(|entry| entry.file_type().map(|kind| (entry, kind))) {
            Ok(typed) => Some(typed),
            Err(_) => {
                *unreadable += 1;
                None
            }
        }
    })
}

fn load_sessions_in(
    cache: &FileCache<Option<SessionRecord>>,
    agent_home: &Path,
    max_bytes: u64,
) -> StatsData {
    let mut data = StatsData::default();
    let mut dirs: Vec<_> =
        directory_entries(&agent_home.join("sessions"), false, &mut data.unreadable)
            .filter(|(_, kind)| kind.is_dir())
            .map(|(entry, _)| {
                (
                    entry.path(),
                    entry.file_name().to_string_lossy().into_owned(),
                    true,
                )
            })
            .collect();
    dirs.push((
        agent_home.join("gentle-agents").join("sessions"),
        "gentle-agents".into(),
        false,
    ));
    let mut files = Vec::new();
    for (path, dir, has_parent_file) in dirs {
        for (child, kind) in directory_entries(&path, !has_parent_file, &mut data.unreadable) {
            let path = child.path();
            if kind.is_file() && path.extension().is_some_and(|e| e == "jsonl") {
                files.push((path, dir.clone(), has_parent_file));
            }
        }
    }
    files.sort();
    data.files = files.len();
    // The parent project's rank can differ from the retained transcript's.
    let mut by_id: HashMap<_, (usize, Option<(usize, i64)>)> = HashMap::new();
    for (path, dir, has_parent_file) in files {
        let meta = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(_) => {
                data.unreadable += 1;
                continue;
            }
        };
        let size = meta.len();
        if size > max_bytes {
            data.skipped_large.push((path, size));
            continue;
        }
        let stamp = Stamp::from_metadata(&meta);
        let read = match cache.get(&path, stamp) {
            Some(cached) => Ok(cached),
            // Read errors are not cached; the next load tries again.
            None => read_session_file(&path, &dir, has_parent_file)
                .inspect(|record| cache.insert(&path, stamp, record.clone())),
        };
        let record = match read {
            Ok(Some(record)) => record,
            Ok(None) => continue,
            Err(_) => {
                data.unreadable += 1;
                continue;
            }
        };
        if record.id == UNKNOWN {
            data.sessions.push(record);
            continue;
        }
        match by_id.get_mut(&record.id) {
            Some((index, parent_rank)) => {
                let kept = &mut data.sessions[*index];
                let rank = usage_rank(&record);
                let replace_usage = rank > usage_rank(kept);
                let replace_parent = record.has_parent_file && Some(rank) > *parent_rank;
                if replace_parent {
                    *parent_rank = Some(rank);
                }
                if replace_parent || (parent_rank.is_none() && replace_usage) {
                    kept.cwd = record.cwd;
                    kept.dir = record.dir;
                    kept.has_parent_file = record.has_parent_file;
                }
                if replace_usage {
                    kept.messages = record.messages;
                    kept.started_at = record.started_at;
                }
            }
            None => {
                let parent_rank = record.has_parent_file.then(|| usage_rank(&record));
                by_id.insert(record.id.clone(), (data.sessions.len(), parent_rank));
                data.sessions.push(record);
            }
        }
    }
    data
}

/// The local UTC offset in seconds right now (DST drift across a 30-day
/// chart is ignored). Falls back to UTC when it cannot be determined.
/// Render paths call this, so the probe runs at most once per
/// [`OFFSET_REFRESH`] process-wide instead of spawning on every frame.
pub(crate) fn local_offset_secs() -> i64 {
    static CACHE: Mutex<Option<(Instant, i64)>> = Mutex::new(None);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cached_offset(&mut cache, Instant::now(), probe_offset_secs)
}

/// How long a probed offset is reused before asking again, so a DST change
/// still lands within a minute.
const OFFSET_REFRESH: Duration = Duration::from_secs(60);

/// The offset in `cache` while it is younger than [`OFFSET_REFRESH`] at
/// `now`; otherwise `probe`s again. A failed probe keeps the previous
/// offset (UTC when there is none) until the next refresh.
fn cached_offset(
    cache: &mut Option<(Instant, i64)>,
    now: Instant,
    probe: impl FnOnce() -> Option<i64>,
) -> i64 {
    if let Some((at, offset)) = *cache
        && now.saturating_duration_since(at) < OFFSET_REFRESH
    {
        return offset;
    }
    let offset = probe().unwrap_or_else(|| cache.map_or(0, |(_, offset)| offset));
    *cache = Some((now, offset));
    offset
}

/// Asks the system for the local UTC offset; `None` when it cannot tell.
fn probe_offset_secs() -> Option<i64> {
    #[cfg(not(windows))]
    {
        let output = pi_rpc::command("date").arg("+%z").output();
        if let Ok(output) = output {
            let text = String::from_utf8_lossy(&output.stdout);
            let t = text.trim().as_bytes();
            if t.len() == 5 && matches!(t[0], b'+' | b'-') && t[1..].iter().all(u8::is_ascii_digit)
            {
                let n = |i: usize| (t[i] - b'0') as i64;
                let secs = ((n(1) * 10 + n(2)) * 60 + n(3) * 10 + n(4)) * 60;
                return Some(if t[0] == b'-' { -secs } else { secs });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{MAX_SESSION_BYTES, OFFSET_REFRESH, cached_offset, load_sessions};
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    #[test]
    fn the_local_offset_is_probed_at_most_once_a_minute() {
        let probes = Cell::new(0);
        let probe = |answer: Option<i64>| {
            let probes = &probes;
            move || {
                probes.set(probes.get() + 1);
                answer
            }
        };
        let start = Instant::now();
        let mut cache = None;

        assert_eq!(
            cached_offset(&mut cache, start, probe(Some(-10_800))),
            -10_800
        );
        assert_eq!(probes.get(), 1);

        // Within the minute: no probe, the cached offset.
        let soon = start + OFFSET_REFRESH - Duration::from_secs(1);
        assert_eq!(cached_offset(&mut cache, soon, probe(Some(3_600))), -10_800);
        assert_eq!(probes.get(), 1);

        // After the minute: probed again, so a DST change lands.
        let later = start + OFFSET_REFRESH;
        assert_eq!(
            cached_offset(&mut cache, later, probe(Some(-7_200))),
            -7_200
        );
        assert_eq!(probes.get(), 2);

        // A failed probe keeps the previous offset.
        let after = later + OFFSET_REFRESH;
        assert_eq!(cached_offset(&mut cache, after, probe(None)), -7_200);
        assert_eq!(probes.get(), 3);

        // With nothing cached, a failed probe falls back to UTC.
        let mut empty = None;
        assert_eq!(cached_offset(&mut empty, start, probe(None)), 0);
        assert_eq!(probes.get(), 4);
    }
    use crate::features::usage::now_ms;
    use gentle_core::usage::stats::{StatsRange, aggregate_stats};
    use gentle_core::usage::time::{DAY, civil_from_days};
    use serde_json::json;

    const NOW: i64 = 1_762_400_000_000;

    fn iso(ms: i64) -> String {
        let days = ms.div_euclid(DAY * 1000);
        let rem = ms.rem_euclid(DAY * 1000) / 1000;
        let (y, m, d) = civil_from_days(days);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z",
            rem / 3600,
            (rem % 3600) / 60,
            rem % 60
        )
    }

    fn assistant(
        ms: i64,
        provider: &str,
        model: &str,
        input: u64,
        output: u64,
        cost: f64,
    ) -> String {
        json!({
            "type": "message",
            "timestamp": iso(ms),
            "message": { "role": "assistant", "provider": provider, "model": model,
                         "usage": { "input": input, "output": output, "cacheRead": 10, "cacheWrite": 0, "cost": { "total": cost } } }
        })
        .to_string()
    }

    #[test]
    fn missing_parent_store_is_counted_without_losing_subagent_sessions() {
        let home = std::env::temp_dir().join(format!(
            "gentle-usage-missing-parent-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let children = home.join("gentle-agents/sessions");
        std::fs::create_dir_all(&children).unwrap();
        std::fs::write(
            children.join("child.jsonl"),
            r#"{"type":"session","id":"child"}"#,
        )
        .unwrap();

        let data = load_sessions(&home, MAX_SESSION_BYTES);
        std::fs::remove_dir_all(&home).unwrap();

        assert_eq!(data.unreadable, 1);
        assert_eq!((data.files, data.sessions.len()), (1, 1));
        assert_eq!(data.sessions[0].id, "child");
        assert!(!data.sessions[0].has_parent_file);
        assert!(data.skipped_large.is_empty());
    }

    #[test]
    fn invalid_optional_store_is_counted_without_losing_parent_sessions() {
        let home = std::env::temp_dir().join(format!(
            "gentle-usage-invalid-subagents-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let parents = home.join("sessions/--project--");
        std::fs::create_dir_all(&parents).unwrap();
        std::fs::write(
            parents.join("parent.jsonl"),
            r#"{"type":"session","id":"parent"}"#,
        )
        .unwrap();
        let agents = home.join("gentle-agents");
        std::fs::create_dir(&agents).unwrap();
        std::fs::write(agents.join("sessions"), "not a directory").unwrap();

        let data = load_sessions(&home, MAX_SESSION_BYTES);
        std::fs::remove_dir_all(&home).unwrap();

        assert_eq!(data.unreadable, 1);
        assert_eq!((data.files, data.sessions.len()), (1, 1));
        assert_eq!(data.sessions[0].id, "parent");
        assert!(data.sessions[0].has_parent_file);
        assert!(data.skipped_large.is_empty());
    }

    #[test]
    fn stats_aggregate_over_synthetic_session_dir() {
        let root = std::env::temp_dir().join(format!(
            "gentle-usage-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let day = DAY * 1000;
        let write = |dir: &str, name: &str, lines: &[String]| {
            let path = root.join("sessions").join(dir);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join(name), lines.join("\n")).unwrap();
        };
        let header = |id: &str, cwd: &str, ms: i64| {
            json!({ "type": "session", "id": id, "cwd": cwd, "timestamp": iso(ms) }).to_string()
        };
        write(
            "--Users-me-alpha--",
            "a.jsonl",
            &[
                header("s1", "/Users/me/alpha", NOW - 2 * day),
                json!({ "type": "message", "timestamp": iso(NOW - 2 * day), "message": { "role": "user", "content": "hi" } }).to_string(),
                assistant(NOW - 2 * day, "anthropic", "claude", 100, 50, 0.5),
                assistant(NOW - day, "openai-codex", "gpt", 200, 100, 0.25),
                "{ not json \"assistant\"".into(),
            ],
        );
        // A second copy of s1 with fewer records loses.
        write(
            "--Users-me-alpha--",
            "b.jsonl",
            &[
                header("s1", "/Users/me/alpha", NOW - 2 * day),
                assistant(NOW, "x", "x", 1, 1, 9.0),
            ],
        );
        write(
            "--Users-me-beta--",
            "c.jsonl",
            &[
                header("s2", "", NOW - 40 * day),
                assistant(NOW - 40 * day, "anthropic", "claude", 1000, 0, 1.0),
                assistant(NOW, "anthropic", "claude", 10, 0, 0.0),
            ],
        );
        write("--Users-me-beta--", "notes.txt", &["ignored".into()]);
        write(
            "--Users-me-beta--",
            "no-header.jsonl",
            &[assistant(NOW, "anthropic", "claude", 1, 1, 1.0)],
        );
        write(
            "--Users-me-beta--/nested",
            "sub.jsonl",
            &[
                header("s3", "", NOW),
                assistant(NOW, "a", "nested", 5, 5, 5.0),
            ],
        );

        let data = load_sessions(&root, MAX_SESSION_BYTES);
        assert_eq!(data.files, 4, "only sessions/<dir>/*.jsonl");
        assert_eq!(data.unreadable, 0, "the optional subagent store is absent");
        assert_eq!(data.sessions.len(), 2);
        assert!(data.skipped_large.is_empty());

        let all = aggregate_stats(&data.sessions, StatsRange::All, NOW, 0);
        assert_eq!(all.sessions, 2);
        assert_eq!(all.messages, 4);
        assert_eq!(all.totals.input, 1310);
        assert_eq!(all.totals.output, 150);
        assert_eq!(all.totals.cache_read, 40);
        assert_eq!(all.totals.total, 1310 + 150 + 40);
        assert!((all.totals.cost - 1.75).abs() < 1e-9);
        assert_eq!(all.models[0].model, "claude");
        assert_eq!(all.models[0].messages, 3);
        assert_eq!(all.models[0].tokens, 160 + 1010 + 20);
        assert_eq!(all.models[1].model, "gpt");
        assert_eq!(all.projects.len(), 2);
        assert_eq!(
            all.projects[0].project, "--Users-me-beta--",
            "a header without cwd falls back to the session dir"
        );
        assert_eq!(all.projects[0].sessions, 1);
        assert_eq!(all.projects[1].project, "/Users/me/alpha");
        assert_eq!(all.projects[1].messages, 2);
        assert_eq!(all.daily.len(), 30);
        assert_eq!(all.daily.last().unwrap().tokens, 20);
        assert_eq!(all.daily[29 - 2].tokens, 160);
        assert!((all.daily[29 - 1].cost - 0.25).abs() < 1e-9);
        assert_eq!(all.active_days, 4);

        let week = aggregate_stats(&data.sessions, StatsRange::Week, NOW, 0);
        assert_eq!(week.messages, 3, "the 40-day-old message is outside 7d");
        assert_eq!(week.sessions, 2);
        assert_eq!(week.daily, all.daily, "the chart ignores the range");

        let capped = load_sessions(&root, 10);
        assert_eq!(capped.skipped_large.len(), 4);
        assert!(capped.sessions.is_empty());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn keeps_richer_subagent_usage_and_parent_membership() {
        let home = std::env::temp_dir().join(format!(
            "gentle-usage-subagents-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let parents = home.join("sessions/--project--");
        let children = home.join("gentle-agents/sessions");
        let day = DAY * 1000;
        let write = |dir: &std::path::Path, id: &str, cwd: &str, ms, model, tokens, cost| {
            std::fs::create_dir_all(dir).unwrap();
            let header = json!({ "type": "session", "id": id, "cwd": cwd, "timestamp": iso(ms) });
            let usage = assistant(ms, "provider", model, tokens, 0, cost);
            std::fs::write(
                dir.join(format!("{id}.jsonl")),
                format!("{header}\n{usage}"),
            )
            .unwrap();
        };
        write(
            &parents,
            "parent",
            "/project",
            NOW,
            "parent-model",
            100,
            0.5,
        );
        write(
            &parents,
            "older",
            "/other",
            NOW - 8 * day,
            "parent-model",
            10,
            0.25,
        );
        write(
            &children,
            "child",
            "/other",
            NOW - day,
            "child-model",
            30,
            0.125,
        );
        write(
            &children,
            "older-child",
            "/other",
            NOW - 8 * day,
            "child-model",
            20,
            0.25,
        );

        // The parent store has a stale copy of this transcript. The child
        // store has the same history plus a new model response.
        let stale = std::fs::read_to_string(parents.join("older.jsonl")).unwrap();
        let response = assistant(NOW, "provider", "child-model", 40, 0, 0.125);
        std::fs::write(children.join("older.jsonl"), format!("{stale}\n{response}")).unwrap();

        let data = load_sessions(&home, MAX_SESSION_BYTES);
        let all = aggregate_stats(&data.sessions, StatsRange::All, NOW, 0);
        let week = aggregate_stats(&data.sessions, StatsRange::Week, NOW, 0);
        std::fs::remove_dir_all(&home).unwrap();

        assert_eq!(data.files, 5);
        assert_eq!(
            (all.messages, all.totals.total, all.totals.cost),
            (5, 250, 1.25)
        );
        assert_eq!((all.sessions, week.sessions), (2, 2));
        assert_eq!(
            (week.messages, week.totals.total, week.totals.cost),
            (3, 200, 0.75)
        );
        assert_eq!((week.daily[29].tokens, week.daily[29].cost), (160, 0.625));
        assert_eq!((week.daily[28].tokens, week.daily[28].cost), (40, 0.125));
        assert_eq!((week.daily[21].tokens, week.daily[21].cost), (50, 0.5));
        assert_eq!(week.active_days, 2);
        assert_eq!(week.models.len(), 2);
        let child = &week.models[1];
        assert_eq!(child.model, "child-model");
        assert_eq!(child.provider, "provider");
        assert_eq!((child.messages, child.tokens, child.cost), (2, 90, 0.25));
        let other = &week.projects[1];
        assert_eq!(other.project, "/other");
        assert_eq!(
            (other.sessions, other.messages, other.tokens, other.cost),
            (1, 2, 90, 0.25)
        );
    }

    #[test]
    fn duplicate_sessions_without_cwd_keep_the_parent_project() {
        let home = std::env::temp_dir().join(format!(
            "gentle-usage-parent-project-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let parents = home.join("sessions/--checkout--");
        let children = home.join("gentle-agents/sessions");
        std::fs::create_dir_all(&parents).unwrap();
        std::fs::create_dir_all(&children).unwrap();
        let response = assistant(NOW, "provider", "model", 10, 0, 0.125);
        for (id, richer_store) in [
            ("identical", None),
            ("parent", Some(&parents)),
            ("child", Some(&children)),
        ] {
            let header = json!({ "type": "session", "id": id, "timestamp": iso(NOW) });
            let base = format!("{header}\n{response}");
            for store in [&parents, &children] {
                let transcript = if richer_store == Some(store) {
                    format!("{base}\n{response}")
                } else {
                    base.clone()
                };
                std::fs::write(store.join(format!("{id}.jsonl")), transcript).unwrap();
            }
        }

        let data = load_sessions(&home, MAX_SESSION_BYTES);
        let all = aggregate_stats(&data.sessions, StatsRange::All, NOW, 0);
        std::fs::remove_dir_all(&home).unwrap();

        assert_eq!((data.files, data.sessions.len()), (6, 3));
        assert_eq!((all.sessions, all.messages, all.totals.total), (3, 5, 100));
        let projects: Vec<_> = all
            .projects
            .iter()
            .map(|p| (p.project.as_str(), p.sessions, p.messages, p.tokens, p.cost))
            .collect();
        assert_eq!(projects, [("--checkout--", 3, 5, 100, 0.625)]);
    }

    #[test]
    fn duplicate_sessions_keep_the_richest_parent_project_independently_of_usage() {
        let home = std::env::temp_dir().join(format!(
            "gentle-usage-richest-parent-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let mut projects = Vec::new();
        for (id, a, z, child, expected) in [
            ("dir", ("", 1, NOW), ("", 2, NOW - 1000), 3, "--z--"),
            ("cwd", ("/a", 1, NOW), ("/z", 2, NOW - 1000), 3, "/z"),
            ("recent", ("/a", 2, NOW - 1000), ("/z", 2, NOW), 3, "/z"),
            ("tie", ("/a", 2, NOW), ("/z", 2, NOW), 2, "/a"),
        ] {
            let root = home.join(id);
            for (store, (cwd, count, time), model, tokens) in [
                ("sessions/--a--", a, "parent", 1),
                ("sessions/--z--", z, "parent", 1),
                (
                    "gentle-agents/sessions",
                    ("/child", child, NOW),
                    "child",
                    10,
                ),
            ] {
                let dir = root.join(store);
                std::fs::create_dir_all(&dir).unwrap();
                let header =
                    json!({ "type": "session", "id": id, "cwd": cwd, "timestamp": iso(time) });
                let response =
                    format!("\n{}", assistant(time, "provider", model, tokens, 0, 0.125));
                let transcript = format!("{header}{}", response.repeat(count));
                std::fs::write(dir.join("session.jsonl"), transcript).unwrap();
            }

            let data = load_sessions(&root, MAX_SESSION_BYTES);
            let all = aggregate_stats(&data.sessions, StatsRange::All, NOW, 0);
            std::fs::remove_dir_all(&root).unwrap();

            let tokens = child as u64 * 20;
            let cost = child as f64 * 0.125;
            assert_eq!((data.files, data.sessions.len(), all.sessions), (3, 1, 1));
            assert_eq!(
                (all.messages, all.totals.total, all.totals.cost),
                (child, tokens, cost)
            );
            assert_eq!(
                (all.models.len(), all.models[0].model.as_str()),
                (1, "child")
            );
            assert_eq!(all.projects.len(), 1);
            let project = &all.projects[0];
            assert_eq!(
                (
                    project.sessions,
                    project.messages,
                    project.tokens,
                    project.cost
                ),
                (1, child, tokens, cost)
            );
            projects.push((id, project.project.clone(), expected));
        }
        std::fs::remove_dir(&home).unwrap();

        let mismatches: Vec<_> = projects
            .iter()
            .filter(|(_, actual, expected)| actual != expected)
            .collect();
        assert!(
            mismatches.is_empty(),
            "(fixture, actual, expected): {mismatches:?}"
        );
    }

    #[test]
    fn session_records_are_cached_by_mtime_and_len() {
        use pi_rpc::file_cache::FileCache;
        use std::time::{Duration, UNIX_EPOCH};
        let root = std::env::temp_dir().join(format!(
            "gentle-usage-cache-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let dir = root.join("sessions").join("--w--");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.jsonl");
        let write = |cost: f64| {
            let lines = [
                json!({ "type": "session", "id": "s1", "cwd": "/w", "timestamp": iso(NOW) })
                    .to_string(),
                assistant(NOW, "anthropic", "claude", 100, 50, cost),
            ];
            std::fs::write(&path, lines.join("\n")).unwrap();
        };
        let set_mtime = |secs: u64| {
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
                .unwrap();
        };
        let cost = |data: &super::StatsData| data.sessions[0].messages[0].cost;
        let cache = FileCache::new(8);

        write(0.5);
        set_mtime(7_000_000);
        let first = super::load_sessions_in(&cache, &root, MAX_SESSION_BYTES);
        assert_eq!(cost(&first), 0.5);

        // Same mtime and length: the cached record, not the new cost.
        write(0.7);
        set_mtime(7_000_000);
        let cached = super::load_sessions_in(&cache, &root, MAX_SESSION_BYTES);
        assert_eq!(cached.sessions, first.sessions);

        set_mtime(7_000_001);
        let fresh = super::load_sessions_in(&cache, &root, MAX_SESSION_BYTES);
        assert_eq!(cost(&fresh), 0.7);
        assert_eq!(
            fresh.sessions,
            load_sessions(&root, MAX_SESSION_BYTES).sessions
        );

        std::fs::remove_dir_all(&root).unwrap();
    }
}
