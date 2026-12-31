//! Session file fixtures: summarizing, caching and listing real JSONL files
//! in a temp directory; who lists and opens sessions; renaming and the guard
//! on deleting them; and the screen drawn from Gentle Shell's listing in a
//! headless window.

// Not `super::*`: that re-exports `gpui_kit::*`, whose `test` attribute
// shadows the built-in one and recurses.
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::sessions::manage::DeleteBlocker;
use gentle_core::sessions::{SessionSummary, session_dir_name};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render,
    Styled as _, Subscription, TestAppContext, Window, div,
};
use pi_rpc::desktop_rpc::{DesktopErrorCode, SessionEntry, SessionsScope};
use pi_rpc::file_cache::FileCache;

#[cfg(unix)]
use super::OpenTab;
use super::discovery::{
    SessionStore, find_session, find_session_in, find_session_in_listed, list_project_sessions,
    list_sessions,
};
use super::manage::{
    ConfirmedFile, DeleteError, RenameError, SessionHome, append_name, blocked, changed_refusal,
    confirmed_file, delete_blocker, locate_with, tabs_showing, trash_session,
};
use super::render::first_message_line;
use super::summary::{cached_summary_in, summarize};
use super::view::{
    Row, Target, choose_source, current_rows, opens_elsewhere, session_path_for_tab, switch_scope,
};
use super::{Scope, SessionsEvent, SessionsView, Source};
use super::{
    newest_unopened, other_backend_refusal, project_sessions, resolved_open_paths, tab_file_on_host,
};
#[cfg(unix)]
use crate::features::session::SessionView;
use crate::features::session::{ReadFailure, ReadSupport};
#[cfg(unix)]
use gpui_kit::VisualTestContext;

/// `agent` as the home the app reads, this computer's own.
fn local(agent: &Path) -> (PathBuf, gentle_core::backend::Backend) {
    (agent.to_path_buf(), gentle_core::backend::Backend::Local)
}

/// `agent` as a WSL distro's agent home.
fn on_wsl(agent: &Path) -> (PathBuf, gentle_core::backend::Backend) {
    let wsl = gentle_core::backend::Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    (agent.to_path_buf(), wsl)
}

/// What [`list_sessions`] gives: the sessions and their store's home.
type Listed = (
    Vec<SessionSummary>,
    (PathBuf, gentle_core::backend::Backend),
);

/// `home` as a listed row carries it, whatever backend is saved then, with
/// the app reading that same home.
fn guarded(home: (PathBuf, gentle_core::backend::Backend)) -> SessionHome {
    SessionHome::new(home.clone(), &home)
}

/// This computer as the saved backend when a delete is checked.
const HERE: gentle_core::backend::Backend = gentle_core::backend::Backend::Local;

fn read_summary(path: &Path) -> Option<SessionSummary> {
    summarize(std::fs::File::open(path).ok()?, path)
        .ok()
        .flatten()
}

/// T9: a row's subtitle is the message's first line, trimmed as it always
/// was: leading blanks and a leading empty line never reach the row.
#[test]
fn a_row_subtitle_trims_the_message_it_shows() {
    assert_eq!(first_message_line("  leading"), "leading");
    assert_eq!(first_message_line("\nfirst\nsecond"), "first …");
    assert_eq!(first_message_line("plain"), "plain");
    // S9: the sent block never shows; a prompt of files reads as their names.
    assert_eq!(first_message_line("hi\n\nAttached files:\n- a.pdf"), "hi");
    assert_eq!(first_message_line("Attached files:\n- a.pdf"), "a.pdf");
    assert_eq!(first_message_line(""), "");
}

#[test]
fn summaries_are_cached_by_mtime_and_len() {
    use std::time::Duration;
    let tmp = TempDir::new("cache");
    let set_mtime = |path: &Path, secs: u64| {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    };
    let cache = FileCache::new(8);
    let head = header("abc", "/w", "2024-12-03T14:00:00.000Z");
    let path = write_session(&tmp.0, "a.jsonl", &[head.clone(), user("u1", "aaaa", 1)]);
    set_mtime(&path, 6_000_000);
    let first = cached_summary_in(&cache, &path).unwrap();
    assert_eq!(first.first_message.as_deref(), Some("aaaa"));

    // Same mtime and length: the cached summary, not the new text.
    write_session(&tmp.0, "a.jsonl", &[head.clone(), user("u1", "bbbb", 1)]);
    set_mtime(&path, 6_000_000);
    assert_eq!(cached_summary_in(&cache, &path), Some(first));

    set_mtime(&path, 6_000_001);
    let second = cached_summary_in(&cache, &path).unwrap();
    assert_eq!(second.first_message.as_deref(), Some("bbbb"));
    assert_eq!(Some(second), read_summary(&path));

    // An appended turn changes the length.
    write_session(
        &tmp.0,
        "a.jsonl",
        &[head, user("u1", "bbbb", 1), user("u2", "c", 2)],
    );
    set_mtime(&path, 6_000_001);
    assert_eq!(cached_summary_in(&cache, &path).unwrap().message_count, 2);

    // Non-session files are cached as such.
    let other = write_session(&tmp.0, "b.jsonl", &[user("u1", "hi", 1)]);
    assert_eq!(cached_summary_in(&cache, &other), None);
    assert_eq!(
        cached_summary_in(&cache, &tmp.0.join("missing.jsonl")),
        None
    );
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("gs-sessions-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn header(id: &str, cwd: &str, ts: &str) -> String {
    format!(r#"{{"type":"session","version":3,"id":"{id}","timestamp":"{ts}","cwd":"{cwd}"}}"#)
}

fn user(id: &str, text: &str, ts_ms: i64) -> String {
    format!(
        r#"{{"type":"message","id":"{id}","parentId":null,"timestamp":"2024-12-03T14:00:01.000Z","message":{{"role":"user","content":[{{"type":"text","text":"{text}"}},{{"type":"image","data":"AAAA","mimeType":"image/png"}}],"timestamp":{ts_ms}}}}}"#
    )
}

fn write_session(dir: &Path, file: &str, lines: &[String]) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(file);
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    path
}

#[test]
fn parses_synthetic_session() {
    let tmp = TempDir::new("parse");
    let lines = vec![
        header("abc-123", "/work/proj", "2024-12-03T14:00:00.000Z"),
        r#"{"type":"message","id":"s1","parentId":null,"timestamp":"2024-12-03T14:00:00.500Z","message":{"role":"system","content":"","sections":{"preamble":"x"},"timestamp":1733234400500}}"#.to_string(),
        "not json at all".to_string(),
        String::new(),
        // JSON-escaped newline: the stored text is "Fix the login bug\nplease".
        user("u1", "Fix the login bug\\nplease", 1_733_234_401_000),
        r#"{"type":"message","id":"a1","parentId":"u1","timestamp":"2024-12-03T14:00:02.000Z","message":{"role":"assistant","content":[{"type":"toolCall","id":"c","name":"bash","arguments":{"model":"decoy"}}],"api":"anthropic-messages","provider":"anthropic","model":"claude-sonnet-4-5","stopReason":"stop","timestamp":1733234402000}}"#.to_string(),
        r#"{"type":"message","id":"t1","parentId":"a1","timestamp":"2024-12-03T14:00:03.000Z","message":{"role":"toolResult","toolCallId":"c","toolName":"bash","content":[{"type":"text","text":"ok"}],"isError":false,"timestamp":1733234499000}}"#.to_string(),
        r#"{"type":"session_info","id":"i1","parentId":"t1","timestamp":"2024-12-03T14:01:00.000Z","name":"  Auth fixes  "}"#.to_string(),
        user("u2", "second question", 1_733_234_410_000),
    ];
    let path = write_session(&tmp.0, "2024-12-03T14-00-00-000Z_abc-123.jsonl", &lines);
    let s = read_summary(&path).expect("session parses");
    assert_eq!(s.id, "abc-123");
    assert_eq!(s.cwd, PathBuf::from("/work/proj"));
    assert_eq!(s.name.as_deref(), Some("Auth fixes"));
    assert_eq!(
        s.first_message.as_deref(),
        Some("Fix the login bug\nplease")
    );
    assert_eq!(s.message_count, 5);
    assert_eq!(s.model.as_deref(), Some("claude-sonnet-4-5"));
    // Tool results do not count as activity; the last user message does.
    assert_eq!(s.modified_ms, 1_733_234_410_000);
    assert!(!s.truncated);
    assert_eq!(s.title(), "Auth fixes");
    assert!(s.matches("login"));
    assert!(s.matches("auth"));
    assert!(s.matches("work/proj"));
    assert!(!s.matches("kubernetes"));
}

#[test]
fn later_empty_name_clears_and_model_change_counts() {
    let tmp = TempDir::new("clear");
    let lines = vec![
        header("x", "/p", "2024-12-03T14:00:00.000Z"),
        r#"{"type":"session_info","id":"i1","parentId":null,"timestamp":"2024-12-03T14:01:00.000Z","name":"Old"}"#.to_string(),
        r#"{"type":"session_info","id":"i2","parentId":"i1","timestamp":"2024-12-03T14:02:00.000Z","name":""}"#.to_string(),
        r#"{"type":"model_change","id":"m1","parentId":"i2","timestamp":"2024-12-03T14:05:00.000Z","provider":"openai","modelId":"gpt-4o"}"#.to_string(),
    ];
    let s = read_summary(&write_session(&tmp.0, "a.jsonl", &lines)).unwrap();
    assert_eq!(s.name, None);
    assert_eq!(s.first_message, None);
    assert_eq!(s.model.as_deref(), Some("gpt-4o"));
    assert_eq!(s.message_count, 0);
    // No activity: falls back to the header timestamp.
    assert_eq!(s.modified_ms, 1_733_234_400_000);
    assert_eq!(s.title(), "(no messages)");
}

#[test]
fn rejects_files_without_header() {
    let tmp = TempDir::new("noheader");
    let path = write_session(&tmp.0, "b.jsonl", &[user("u1", "hi", 1)]);
    assert_eq!(read_summary(&path), None);
    let empty = write_session(&tmp.0, "c.jsonl", &[]);
    assert_eq!(read_summary(&empty), None);
}

#[test]
fn lists_project_and_all_sorted_newest_first() {
    let tmp = TempDir::new("list");
    let agent = tmp.0.join("agent");
    let cwd = PathBuf::from("/work/proj");
    let project = agent.join("sessions").join(session_dir_name(&cwd));
    let other = agent.join("sessions").join("--work-other--");
    write_session(
        &project,
        "old.jsonl",
        &[
            header("old", "/work/proj", "2024-01-01T00:00:00Z"),
            user("u", "older", 1_000_000),
        ],
    );
    write_session(
        &project,
        "new.jsonl",
        &[
            header("new", "/work/proj", "2024-01-01T00:00:00Z"),
            user("u", "newer", 3_000_000),
        ],
    );
    write_session(&project, "notes.txt", &["ignored".to_string()]);
    write_session(
        &project,
        "junk.jsonl",
        &["{\"type\":\"message\"}".to_string()],
    );
    write_session(
        &other,
        "x.jsonl",
        &[
            header("other", "/work/other", "2024-01-01T00:00:00Z"),
            user("u", "elsewhere", 2_000_000),
        ],
    );

    let ids = |(v, _): Listed| v.into_iter().map(|s| s.id).collect::<Vec<_>>();
    assert_eq!(
        ids(list_sessions(&local(&agent), &cwd, Scope::Project)),
        ["new", "old"]
    );
    assert_eq!(
        ids(list_sessions(&local(&agent), &cwd, Scope::All)),
        ["new", "other", "old"]
    );
    assert!(
        list_sessions(&local(&agent), Path::new("/nowhere"), Scope::Project)
            .0
            .is_empty()
    );
}

#[test]
fn custom_session_dir_filters_by_header_cwd() {
    let tmp = TempDir::new("custom");
    let agent = tmp.0.join("agent");
    let flat = tmp.0.join("flat");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(
        agent.join("settings.json"),
        format!(
            "{{\"sessionDir\": {}}}",
            serde_json::to_string(&flat.to_string_lossy()).unwrap()
        ),
    )
    .unwrap();
    write_session(
        &flat,
        "a.jsonl",
        &[header("mine", "/work/proj", "2024-01-01T00:00:00Z")],
    );
    write_session(
        &flat,
        "b.jsonl",
        &[header("theirs", "/work/other", "2024-01-02T00:00:00Z")],
    );
    let cwd = Path::new("/work/proj");
    let ids = |(v, _): Listed| v.into_iter().map(|s| s.id).collect::<Vec<_>>();
    assert_eq!(
        ids(list_sessions(&local(&agent), cwd, Scope::Project)),
        ["mine"]
    );
    assert_eq!(
        ids(list_sessions(&local(&agent), cwd, Scope::All)),
        ["theirs", "mine"]
    );
}

/// A workspace under `\\wsl.localhost` lists the sessions its distro's Pi
/// wrote, named and headed with the Linux path (and, with `sessionDir`, kept
/// flat and matched by that header), and reads them back as the host folder
/// the app opens tabs in. Sessions of another folder stay out.
#[test]
fn a_wsl_project_lists_the_sessions_its_distro_wrote() {
    use gentle_core::backend::Backend;
    use gentle_core::sessions::ProjectCwds;

    let tmp = TempDir::new("wsl");
    let agent = tmp.0.join("agent");
    let host = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\me\proj");
    let project_backend = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let project = ProjectCwds::new(&host, &project_backend);
    let pi = agent.join("sessions").join("--home-me-proj--");
    write_session(
        &pi,
        "a.jsonl",
        &[header("mine", "/home/me/proj", "2024-01-01T00:00:00Z")],
    );
    write_session(
        &agent.join("sessions").join("--home-me-other--"),
        "b.jsonl",
        &[header("theirs", "/home/me/other", "2024-01-02T00:00:00Z")],
    );
    let store = SessionStore::read(agent.clone(), &project_backend, || None);
    let listed = list_project_sessions(&store, &project, Scope::Project);
    assert_eq!(
        listed.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        ["mine"]
    );
    assert_eq!(listed[0].cwd, host);

    // With a flat `sessionDir`, the header's Linux path matches too.
    let flat = tmp.0.join("flat");
    std::fs::write(
        agent.join("settings.json"),
        format!(
            "{{\"sessionDir\": {}}}",
            serde_json::to_string(&flat.to_string_lossy()).unwrap()
        ),
    )
    .unwrap();
    write_session(
        &flat,
        "c.jsonl",
        &[header("flat-mine", "/home/me/proj", "2024-01-03T00:00:00Z")],
    );
    write_session(
        &flat,
        "d.jsonl",
        &[header(
            "flat-theirs",
            "/home/me/other",
            "2024-01-04T00:00:00Z",
        )],
    );
    // The flat folder as this computer reads it (the distro's share can't be
    // made here; reading `sessionDir` through it is tested on its own).
    let store = SessionStore::read(agent.clone(), &Backend::Local, || None);
    let listed = list_project_sessions(&store, &project, Scope::Project);
    assert_eq!(
        listed.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        ["flat-mine"]
    );
    assert_eq!(listed[0].cwd, host);
}

/// A WSL folder's `sessionDir` is read from its distro's agent home, as Pi
/// there reads it: a Linux path through the distro's share, `~` with the
/// distro user's home. This computer's own reads as it always did, `~` being
/// this computer's home.
#[test]
fn a_session_dir_is_read_as_its_backend_reads_it() {
    use gentle_core::backend::Backend;

    let tmp = TempDir::new("store");
    let agent = tmp.0.join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let set = |dir: &str| {
        std::fs::write(
            agent.join("settings.json"),
            format!(
                "{{\"sessionDir\": {}}}",
                serde_json::to_string(dir).unwrap()
            ),
        )
        .unwrap();
    };
    let wsl_sessions = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\me\sessions");
    set("/home/me/sessions");
    let store = SessionStore::read(agent.clone(), &wsl, || panic!("asked"));
    assert_eq!(store.session_dir(), Some(wsl_sessions.as_path()));
    set("~/sessions");
    let store = SessionStore::read(agent.clone(), &wsl, || Some("/home/me".into()));
    assert_eq!(store.session_dir(), Some(wsl_sessions.as_path()));
    let store = SessionStore::read(agent.clone(), &Backend::Local, || panic!("asked"));
    assert_eq!(
        store.session_dir(),
        dirs::home_dir()
            .map(|home| home.join("sessions"))
            .as_deref()
    );
    std::fs::remove_file(agent.join("settings.json")).unwrap();
    let store = SessionStore::read(agent.clone(), &wsl, || panic!("asked"));
    assert_eq!(store.session_dir(), None);
}

/// A custom `sessionDir` that can't be placed (`~/…` while the distro
/// user's home didn't answer) is not the default store: nothing is listed
/// from `<agent>/sessions` as if no setting were there, in either scope.
#[test]
fn an_unresolved_session_dir_lists_nothing_from_the_default_store() {
    use gentle_core::backend::Backend;
    use gentle_core::sessions::ProjectCwds;

    let tmp = TempDir::new("unresolved");
    let agent = tmp.0.join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(
        agent.join("settings.json"),
        r#"{"sessionDir": "~/sessions"}"#,
    )
    .unwrap();
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let project = ProjectCwds::new(Path::new("/home/me/w"), &wsl);
    for name in project.dir_names() {
        write_session(
            &agent.join("sessions").join(name),
            "2024-12-03T14-00-00-000Z_abc.jsonl",
            &[header("abc", "/home/me/w", "2024-12-03T14:00:00.000Z")],
        );
    }
    let store = SessionStore::read(agent.clone(), &wsl, || None);
    assert_eq!(store.session_dir(), None);
    assert!(store.files().is_empty());
    for scope in [Scope::Project, Scope::All] {
        assert!(list_project_sessions(&store, &project, scope).is_empty());
    }
    // No setting at all still reads the default store.
    std::fs::remove_file(agent.join("settings.json")).unwrap();
    let store = SessionStore::read(agent, &wsl, || panic!("asked"));
    assert_eq!(store.files().len(), project.dir_names().len());
}

/// A relative `sessionDir` in a WSL distro's home is relative to where
/// Pi runs there, which this computer doesn't know: unresolved like a `~`
/// that couldn't be placed, so nothing is listed from it nor from the
/// default store.
#[test]
fn a_relative_wsl_session_dir_lists_nothing() {
    use gentle_core::backend::Backend;
    use gentle_core::sessions::ProjectCwds;

    let tmp = TempDir::new("relative");
    let agent = tmp.0.join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(agent.join("settings.json"), r#"{"sessionDir": "sessions"}"#).unwrap();
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let project = ProjectCwds::new(Path::new("/home/me/w"), &wsl);
    for name in project.dir_names() {
        write_session(
            &agent.join("sessions").join(name),
            "2024-12-03T14-00-00-000Z_abc.jsonl",
            &[header("abc", "/home/me/w", "2024-12-03T14:00:00.000Z")],
        );
    }
    let store = SessionStore::read(agent, &wsl, || panic!("asked"));
    assert_eq!(store.session_dir(), None);
    assert!(store.files().is_empty());
    for scope in [Scope::Project, Scope::All] {
        assert!(list_project_sessions(&store, &project, scope).is_empty());
    }
}

/// A WSL folder whose distro's own home couldn't be found (no
/// `gentle-shell` there, an older one, no answer) lists from the home the
/// app reads, so its `sessionDir` reads as that home's backend reads it:
/// here this computer, `~` being this computer's home, the distro never
/// asked.
#[test]
fn a_wsl_folder_without_its_own_home_reads_the_apps_session_dir_as_before() {
    use crate::features::backend::sessions_owner;
    use gentle_core::backend::Backend;

    let tmp = TempDir::new("fallback");
    let agent = tmp.0.join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(
        agent.join("settings.json"),
        r#"{"sessionDir": "~/sessions"}"#,
    )
    .unwrap();
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let owner = sessions_owner(&wsl, false, None);
    let store = SessionStore::read(agent, &owner, || panic!("asked the distro"));
    assert_eq!(
        store.session_dir(),
        dirs::home_dir()
            .map(|home| home.join("sessions"))
            .as_deref()
    );
}

/// A session Gentle Shell listed (by id) for a WSL folder is found in that
/// distro's own store, then in the app's, and its folder reads as this
/// computer reaches it, whichever project it is.
#[test]
fn a_session_listed_by_id_is_found_in_the_folders_store_first() {
    use gentle_core::backend::Backend;

    let tmp = TempDir::new("find-wsl");
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let distro = tmp.0.join("distro");
    write_session(
        &distro.join("sessions").join("--home-me-other--"),
        "2024-12-03T14-00-00-000Z_abc-1.jsonl",
        &[header(
            "abc-1",
            "/home/me/other",
            "2024-12-03T14:00:00.000Z",
        )],
    );
    let app = tmp.0.join("app");
    write_session(
        &app.join("sessions").join("--w--"),
        "2024-12-03T14-00-00-000Z_abc-2.jsonl",
        &[header("abc-2", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let stores = [
        SessionStore::read(distro, &wsl, || None),
        SessionStore::read(app, &Backend::Local, || None),
    ];
    let (found, _) = find_session_in(&stores, "abc-1").unwrap();
    assert_eq!(
        found.cwd,
        Path::new(r"\\wsl.localhost\Ubuntu\home\me\other")
    );
    assert_eq!(
        find_session_in(&stores, "abc-2").unwrap().0.cwd,
        Path::new("/w")
    );
    assert!(find_session_in(&stores, "missing").is_none());
}

/// Each store is searched whole, by file name then by header, before the
/// next: a session id the folder's store (the one Gentle Shell listed the row
/// from) keeps only under another file name is found there, with that
/// store's home, even when the app's store names a copy with the same id,
/// so a rename or delete acts on the row's own copy. A file named by no id
/// is still found by its header.
#[test]
fn a_session_id_is_resolved_in_the_folders_store_before_the_next() {
    use gentle_core::backend::Backend;

    let tmp = TempDir::new("find-named-first");
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let distro = tmp.0.join("distro");
    write_session(
        &distro.join("sessions").join("--home-me-x--"),
        "renamed.jsonl",
        &[header("abc-2", "/home/me/x", "2024-12-03T14:00:00.000Z")],
    );
    write_session(
        &distro.join("sessions").join("--home-me-y--"),
        "also-renamed.jsonl",
        &[header("abc-3", "/home/me/y", "2024-12-03T14:00:00.000Z")],
    );
    let app = tmp.0.join("app");
    write_session(
        &app.join("sessions").join("--w--"),
        "2024-12-03T14-00-00-000Z_abc-2.jsonl",
        &[header("abc-2", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let stores = [
        SessionStore::read(distro, &wsl, || None),
        SessionStore::read(app, &Backend::Local, || None),
    ];
    let (found, store) = find_session_in(&stores, "abc-2").unwrap();
    assert_eq!(found.cwd, Path::new(r"\\wsl.localhost\Ubuntu\home\me\x"));
    assert!(found.path.ends_with("renamed.jsonl"));
    assert_eq!(store.home(), (tmp.0.join("distro"), wsl.clone()));
    assert_eq!(
        find_session_in(&stores, "abc-3").unwrap().0.cwd,
        Path::new(r"\\wsl.localhost\Ubuntu\home\me\y")
    );
}

/// A store is only listed when the stores before it didn't name the id, and
/// each is listed once even when no name matches and headers are read.
#[test]
fn a_store_is_listed_only_when_the_ones_before_it_dont_name_the_id() {
    use gentle_core::backend::Backend;

    let tmp = TempDir::new("find-lazy");
    let first = tmp.0.join("first");
    write_session(
        &first.join("sessions").join("--w--"),
        "2024-12-03T14-00-00-000Z_abc-1.jsonl",
        &[header("abc-1", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let second = tmp.0.join("second");
    write_session(
        &second.join("sessions").join("--v--"),
        "renamed.jsonl",
        &[header("abc-2", "/v", "2024-12-03T14:00:00.000Z")],
    );
    let stores = [
        SessionStore::read(first, &Backend::Local, || None),
        SessionStore::read(second, &Backend::Local, || None),
    ];
    let listings = |id: &str| {
        let listed = std::cell::Cell::new(0);
        let found = find_session_in_listed(&stores, id, |store| {
            listed.set(listed.get() + 1);
            store.files()
        });
        (found.map(|(s, _)| s.id), listed.get())
    };
    assert_eq!(listings("abc-1"), (Some("abc-1".to_string()), 1));
    assert_eq!(listings("abc-2"), (Some("abc-2".to_string()), 2));
    assert_eq!(listings("missing"), (None, 2));
}

/// "All" in a WSL folder lists its distro's other projects too, each
/// reading back as the folder this computer opens it at.
#[test]
fn every_wsl_project_reads_back_as_this_computer_reaches_it() {
    use gentle_core::backend::Backend;
    use gentle_core::sessions::ProjectCwds;

    let tmp = TempDir::new("all-wsl");
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let agent = tmp.0.join("agent");
    write_session(
        &agent.join("sessions").join("--home-me-other--"),
        "a.jsonl",
        &[header("other", "/home/me/other", "2024-01-01T00:00:00Z")],
    );
    let host = PathBuf::from(r"\\wsl.localhost\Ubuntu\home\me\proj");
    let store = SessionStore::read(agent, &wsl, || None);
    let listed = list_project_sessions(&store, &ProjectCwds::new(&host, &wsl), Scope::All);
    assert_eq!(
        listed[0].cwd,
        Path::new(r"\\wsl.localhost\Ubuntu\home\me\other")
    );
}

/// A WSL tab names its open conversation with the Linux path its Pi
/// reports, while the listing names it from this computer: Continue last
/// session still counts it as open, whether the tab was there when the
/// listing began (resolved in the background) or opened since (compared by
/// spelling only, nothing read on the UI thread).
#[test]
fn continue_last_session_sees_a_wsl_tab_through_its_linux_path() {
    use gentle_core::backend::Backend;

    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let summary = |path: &str, id: &str| SessionSummary {
        path: PathBuf::from(path),
        id: id.into(),
        cwd: PathBuf::from(r"\\wsl.localhost\Ubuntu\home\me\proj"),
        name: None,
        first_message: Some(id.into()),
        modified_ms: 0,
        message_count: 1,
        truncated: false,
        model: None,
    };
    let sessions = vec![
        summary(r"\\wsl.localhost\Ubuntu\home\me\s\new.jsonl", "new"),
        summary(r"\\wsl.localhost\Ubuntu\home\me\s\old.jsonl", "old"),
    ];
    let open = vec![PathBuf::from("/home/me/s/new.jsonl")];
    let resolved = resolved_open_paths(&open, &wsl);
    assert_eq!(
        newest_unopened(&sessions, &open, &resolved, &wsl).map(|s| s.id),
        Some("old".to_string())
    );
    assert_eq!(
        newest_unopened(&sessions, &open, &Default::default(), &wsl).map(|s| s.id),
        Some("old".to_string())
    );
    // A tab opened from the listing names its file as this computer does
    // until its Pi reports the Linux path: that spelling counts as open too,
    // with either separator, never mapped again.
    for host in [
        r"\\wsl.localhost\Ubuntu\home\me\s\new.jsonl",
        "//wsl.localhost/Ubuntu/home/me/s/new.jsonl",
    ] {
        let open = vec![PathBuf::from(host)];
        let resolved = resolved_open_paths(&open, &wsl);
        assert_eq!(
            newest_unopened(&sessions, &open, &resolved, &wsl).map(|s| s.id),
            Some("old".to_string()),
            "{host}"
        );
        assert_eq!(
            newest_unopened(&sessions, &open, &Default::default(), &wsl).map(|s| s.id),
            Some("old".to_string()),
            "{host}"
        );
    }
    // On this computer a Linux-looking path is just a path: nothing maps it.
    assert_eq!(
        newest_unopened(&sessions, &open, &Default::default(), &Backend::Local).map(|s| s.id),
        Some("new".to_string())
    );
}

#[test]
fn continue_last_session_skips_sessions_open_by_another_spelling() {
    use gentle_core::backend::Backend;

    let tmp = TempDir::new("continue");
    let agent = tmp.0.join("agent");
    let cwd = tmp.0.join("project");
    let dir = agent.join("sessions").join(session_dir_name(&cwd));
    let old = write_session(
        &dir,
        "2024-01-01T00-00-00-000Z_old.jsonl",
        &[
            header("old", "/work/proj", "2024-01-01T00:00:00Z"),
            user("u", "older", 1_000_000),
        ],
    );
    let new = write_session(
        &dir,
        "2024-01-02T00-00-00-000Z_new.jsonl",
        &[
            header("new", "/work/proj", "2024-01-02T00:00:00Z"),
            user("u", "newer", 2_000_000),
        ],
    );
    let (sessions, _, _) = project_sessions(&local(&agent), &cwd);
    assert_eq!(
        sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        ["new", "old"]
    );
    let first = newest_unopened(&sessions, &[], &Default::default(), &Backend::Local).unwrap();
    assert_eq!(first.id, "new");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let spelled = dir.join("sub").join("..").join(new.file_name().unwrap());
    let old_path = dunce::canonicalize(&old).unwrap();
    let snapshot = vec![spelled.clone()];
    let resolved = resolved_open_paths(&snapshot, &Backend::Local);
    assert_eq!(resolved.get(&spelled), Some(&first.path));
    assert_eq!(
        newest_unopened(&sessions, &snapshot, &resolved, &Backend::Local).map(|s| s.path),
        Some(old_path.clone())
    );
    // A tab added after the background snapshot is absent from the map: the
    // pure lexical identity still matches the same file, with no disk call.
    let late = first
        .path
        .parent()
        .unwrap()
        .join("sub")
        .join("..")
        .join(first.path.file_name().unwrap());
    assert_eq!(
        newest_unopened(&sessions, &[late], &resolved, &Backend::Local).map(|s| s.id),
        Some("old".to_string())
    );
    // Re-applying the rule to the same candidates after the first request
    // finishes skips what it opened instead of selecting it again.
    let first_open = std::slice::from_ref(&first.path);
    let first_resolved = resolved_open_paths(first_open, &Backend::Local);
    assert_eq!(
        newest_unopened(&sessions, first_open, &first_resolved, &Backend::Local).map(|s| s.id),
        Some("old".to_string())
    );
    let both = [first.path, old_path];
    let both_resolved = resolved_open_paths(&both, &Backend::Local);
    assert_eq!(
        newest_unopened(&sessions, &both, &both_resolved, &Backend::Local),
        None
    );
}

#[test]
fn a_session_is_found_by_id_in_any_project() {
    let tmp = TempDir::new("find");
    let agent = tmp.0.join("agent");
    let other = Path::new("/elsewhere/proj");
    let dir = agent.join("sessions").join(session_dir_name(other));
    write_session(
        &dir,
        "2024-12-03T14-00-00-000Z_abc-1.jsonl",
        &[header(
            "abc-1",
            "/elsewhere/proj",
            "2024-12-03T14:00:00.000Z",
        )],
    );
    // A file named otherwise is still found by its header.
    write_session(
        &dir,
        "renamed.jsonl",
        &[header(
            "abc-2",
            "/elsewhere/proj",
            "2024-12-03T14:00:00.000Z",
        )],
    );
    let found = find_session(&local(&agent), Path::new("/elsewhere/proj"), "abc-1")
        .unwrap()
        .0;
    assert_eq!(found.cwd, other);
    assert!(found.path.ends_with("2024-12-03T14-00-00-000Z_abc-1.jsonl"));
    assert_eq!(
        find_session(&local(&agent), Path::new("/elsewhere/proj"), "abc-2")
            .unwrap()
            .0
            .id,
        "abc-2"
    );
    assert!(find_session(&local(&agent), Path::new("/elsewhere/proj"), "missing").is_none());
}

#[test]
fn the_shell_lists_only_its_own_folder_and_when_it_offers_both_methods() {
    let cwd = Path::new("/w/proj");
    let rpc = [ReadSupport::Rpc, ReadSupport::Rpc];
    assert_eq!(choose_source(Some(cwd), cwd, rpc, false), Source::Shell);
    assert_eq!(
        choose_source(Some(Path::new("/w/other")), cwd, rpc, false),
        Source::Files,
        "another folder's tab would list another project"
    );
    assert_eq!(choose_source(None, cwd, rpc, false), Source::Files);
    assert_eq!(
        choose_source(
            Some(cwd),
            cwd,
            [ReadSupport::Rpc, ReadSupport::Legacy],
            false
        ),
        Source::Files,
        "listing without switching by id is the files' job"
    );
    assert_eq!(
        choose_source(
            Some(cwd),
            cwd,
            [ReadSupport::NotReady, ReadSupport::Rpc],
            false
        ),
        Source::Undecided
    );
}

/// A tab of another machine lists that machine's sessions through its
/// Shell, whose folder there is not the tab's own (this computer's): never
/// this computer's files, also when its Shell can't list or switch.
#[test]
fn a_remote_tab_never_lists_this_computers_files() {
    let here = Path::new("/Users/me/workspace");
    let there = Path::new("/srv/gentle-shell");
    let rpc = [ReadSupport::Rpc, ReadSupport::Rpc];
    assert_eq!(choose_source(Some(here), there, rpc, true), Source::Shell);
    for support in [
        [ReadSupport::Rpc, ReadSupport::Legacy],
        [ReadSupport::Legacy, ReadSupport::Rpc],
        [ReadSupport::Legacy, ReadSupport::Legacy],
    ] {
        assert_eq!(
            choose_source(Some(here), there, support, true),
            Source::Unserved
        );
    }
    assert_eq!(
        choose_source(
            Some(here),
            there,
            [ReadSupport::NotReady, ReadSupport::Rpc],
            true
        ),
        Source::Undecided
    );
}

fn entry(id: &str, project: &str, current: bool) -> SessionEntry {
    SessionEntry {
        id: id.into(),
        name: None,
        modified: 1_793_577_600_000,
        message_count: Some(3),
        first_message: format!("Question in {project}"),
        project: project.into(),
        current,
    }
}

#[test]
fn other_projects_open_in_a_new_tab() {
    let cwd = Path::new("/w/gentle-shell");
    let here = entry("a", "gentle-shell", false);
    let there = entry("b", "other", false);
    assert_eq!(switch_scope(Scope::Project, &here, cwd), Some(None));
    assert_eq!(
        switch_scope(Scope::All, &here, cwd),
        Some(Some(SessionsScope::Project)),
        "a same-named folder is tried here first"
    );
    assert_eq!(switch_scope(Scope::All, &there, cwd), None);

    let not_found = ReadFailure::Refused {
        code: Some(DesktopErrorCode::NotFound),
        message: "No session with that id in the requested scope".into(),
    };
    assert!(opens_elsewhere(&not_found, Some(SessionsScope::Project)));
    assert!(
        !opens_elsewhere(&not_found, None),
        "not found in its own project is gone, not elsewhere"
    );
    assert!(opens_elsewhere(&ReadFailure::Unsupported, None));
    let refused = ReadFailure::Refused {
        code: Some(DesktopErrorCode::SessionsUnavailable),
        message: "x".into(),
    };
    assert!(!opens_elsewhere(&refused, Some(SessionsScope::Project)));
    assert!(!opens_elsewhere(
        &ReadFailure::Timeout,
        Some(SessionsScope::Project)
    ));
}

struct Host {
    view: Entity<SessionsView>,
    closed: usize,
    _subscription: Subscription,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.view.clone())
    }
}

#[gpui::test]
fn a_shell_listing_renders_and_its_current_session_closes(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let (host, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| {
            let mut view =
                SessionsView::empty(PathBuf::from("/w/gentle-shell"), None, None, window, cx);
            view.source = Source::Shell;
            view.scope = Scope::All;
            view.entries = vec![entry("a", "gentle-shell", true), entry("b", "other", false)];
            view.next_cursor = Some("next".into());
            view
        });
        let subscription = cx.subscribe(&view, |host: &mut Host, _, event: &SessionsEvent, _| {
            if matches!(event, SessionsEvent::Close) {
                host.closed += 1;
            }
        });
        Host {
            view,
            closed: 0,
            _subscription: subscription,
        }
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("session-row-0").is_some());
    assert!(cx.debug_bounds("session-row-1").is_some());
    assert!(cx.debug_bounds("session-row-2").is_none());
    assert!(
        cx.debug_bounds("sessions-more").is_some(),
        "a cursor offers older sessions"
    );
    let count = cx.update(|_, cx| host.read(cx).view.read(cx).count());
    assert_eq!(count, 2);

    // The current session is already open: clicking it just closes.
    let at = cx.debug_bounds("session-row-0").unwrap().center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| host.read(cx).closed), 1);
}

/// The files view of `current` with `listed` loaded, the way a load leaves it.
fn listed_view<'a>(
    current: &Path,
    listed: Vec<SessionSummary>,
    cx: &'a mut TestAppContext,
) -> (Entity<SessionsView>, &'a mut gpui_kit::VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let current = current.to_path_buf();
    cx.add_window_view(|window, cx| {
        let mut view = SessionsView::empty(PathBuf::from("/w"), Some(current), None, window, cx);
        view.current_rows = current_rows(view.current.as_deref(), &listed);
        view.sessions = listed;
        view
    })
}

/// A summary of `file` listed under the spelling `listed`.
fn listed_as(file: &Path, listed: PathBuf) -> SessionSummary {
    let mut summary = read_summary(file).unwrap();
    summary.path = listed;
    summary
}

/// Recorded `Open` events as `(path, cwd)`.
type Opens = Rc<RefCell<Vec<(PathBuf, PathBuf)>>>;
/// Recorded `Close` events.
type Closes = Rc<RefCell<usize>>;

/// The opens and closes `view` emits, recorded until the subscription drops.
fn watch_open(
    view: &Entity<SessionsView>,
    cx: &mut gpui_kit::VisualTestContext,
) -> (Opens, Closes, Subscription) {
    let opens = Rc::new(RefCell::new(Vec::new()));
    let closes = Rc::new(RefCell::new(0));
    let seen_opens = opens.clone();
    let seen_closes = closes.clone();
    let subscription = cx.update(|_, cx| {
        cx.subscribe(view, move |_, event: &SessionsEvent, _| match event {
            SessionsEvent::Open { path, cwd, .. } => {
                seen_opens.borrow_mut().push((path.clone(), cwd.clone()))
            }
            SessionsEvent::Close => *seen_closes.borrow_mut() += 1,
            _ => {}
        })
    });
    (opens, closes, subscription)
}

/// A file row found in a WSL distro's own store, with the home of that
/// store.
fn wsl_file_row(
    tmp: &TempDir,
    distro: &str,
    recorded_cwd: &str,
) -> (SessionSummary, (PathBuf, gentle_core::backend::Backend)) {
    use gentle_core::backend::Backend;

    let owner = Backend::Wsl {
        distro: distro.into(),
    };
    let agent = tmp.0.join("distro-store");
    let dir = agent
        .join("sessions")
        .join(session_dir_name(Path::new(recorded_cwd)));
    write_session(
        &dir,
        "2024-12-03T14-00-00-000Z_abc.jsonl",
        &[header("abc", recorded_cwd, "2024-12-03T14:00:00.000Z")],
    );
    let stores = [SessionStore::read(agent, &owner, || None)];
    let (session, store) = find_session_in(&stores, "abc").unwrap();
    (session, store.home())
}

/// The message for a refused open, built from the backend `cwd` opens on
/// right now (another test may change the saved backend).
fn other_backend_error(
    owner: &gentle_core::backend::Backend,
    cwd: &Path,
    cx: &gpui_kit::App,
) -> String {
    let label = |key: &'static str| crate::shared::language::text(cx, key);
    crate::shared::language::text(cx, "sessions.error.other_backend")
        .replace("{owner}", &owner.label_text(&label))
        .replace(
            "{backend}",
            &crate::features::backend::for_tab(cwd).label_text(&label),
        )
}

/// Open one file row through `open_target`: the opens and closes it emitted
/// and the error it left on screen.
fn open_file_row(
    cx: &mut TestAppContext,
    session: SessionSummary,
    home: Option<SessionHome>,
) -> (Vec<(PathBuf, PathBuf)>, usize, Option<String>) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = SessionsView::empty(PathBuf::from("/w"), None, None, window, cx);
        view.sessions = vec![session];
        view.files_home = home;
        view
    });
    let (opens, closes, _subscription) = watch_open(&view, cx);
    cx.run_until_parked();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let target = view.target(Row::File(&view.sessions[0]));
            view.open_target(&target, cx);
        });
    });
    cx.run_until_parked();
    let error = cx.update(|_, cx| view.read(cx).error_text().map(str::to_string));
    (opens.borrow().clone(), *closes.borrow(), error)
}

/// Which listed rows are drawn as the current session.
fn marked(view: &Entity<SessionsView>, cx: &mut gpui_kit::VisualTestContext) -> Vec<bool> {
    cx.update(|_, cx| {
        let view = view.read(cx);
        view.sessions
            .iter()
            .map(|s| view.is_current(Row::File(s)))
            .collect()
    })
}

#[gpui::test]
fn drawing_a_row_does_not_resolve_its_path_again(cx: &mut TestAppContext) {
    let tmp = TempDir::new("current-resolved");
    std::fs::create_dir_all(tmp.0.join("sub")).unwrap();
    let head = [header("c", "/w", "2024-01-01T00:00:00Z")];
    let current = write_session(&tmp.0, "current.jsonl", &head);
    let other = write_session(&tmp.0, "other.jsonl", &head);
    let listed = vec![
        listed_as(&current, tmp.0.join("sub").join("..").join("current.jsonl")),
        listed_as(&other, other.clone()),
    ];
    let (view, cx) = listed_view(&current, listed, cx);
    // Gone from disk, the files cannot be resolved: a row answers from what
    // was resolved when the list loaded.
    std::fs::remove_dir_all(&tmp.0).unwrap();
    assert_eq!(marked(&view, cx), [true, false]);
}

#[gpui::test]
fn a_row_spelled_differently_is_still_the_current_session(cx: &mut TestAppContext) {
    let tmp = TempDir::new("current-spelling");
    std::fs::create_dir_all(tmp.0.join("real").join("sub")).unwrap();
    let head = [header("c", "/w", "2024-01-01T00:00:00Z")];
    let real = tmp.0.join("real");
    let current = write_session(&real, "current.jsonl", &head);
    let other = write_session(&real, "other.jsonl", &head);
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut listed = vec![
        listed_as(&current, current.clone()),
        listed_as(&current, real.join("sub").join("..").join("current.jsonl")),
        listed_as(&other, real.join("sub").join("..").join("other.jsonl")),
    ];
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut expected = vec![true, true, false];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&real, tmp.0.join("link")).unwrap();
        listed.push(listed_as(
            &current,
            tmp.0.join("link").join("current.jsonl"),
        ));
        listed.push(listed_as(&other, tmp.0.join("link").join("other.jsonl")));
        expected.extend([true, false]);
    }
    let (view, cx) = listed_view(&current, listed, cx);
    assert_eq!(marked(&view, cx), expected);
}

/// A restored tab reads its session file's conversation before the
/// backend is up: the active branch's messages, nothing for a file it
/// can't use, and nothing past the size every session read stops at.
#[test]
fn a_resumed_session_file_reads_as_its_conversation() {
    let tmp = TempDir::new("resume");
    let path = write_session(
        &tmp.0,
        "a.jsonl",
        &[
            header("abc", "/w", "2024-12-03T14:00:00.000Z"),
            user("u1", "hello", 1),
        ],
    );
    let messages = super::resumed_messages(&path).expect("a session");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["content"][0]["text"], "hello");

    assert_eq!(super::resumed_messages(&tmp.0.join("gone.jsonl")), None);
    let notes = write_session(&tmp.0, "notes.jsonl", &["just text".to_string()]);
    assert_eq!(super::resumed_messages(&notes), None);

    let huge = tmp.0.join("huge.jsonl");
    std::fs::copy(&path, &huge).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&huge)
        .unwrap()
        .set_len(gentle_core::sessions::MAX_SCAN_BYTES + 1)
        .unwrap();
    assert_eq!(super::resumed_messages(&huge), None);
}

fn reply(id: &str, parent: &str) -> String {
    format!(
        r#"{{"type":"message","id":"{id}","parentId":"{parent}","timestamp":"2024-12-03T14:00:02.000Z","message":{{"role":"assistant","content":[{{"type":"text","text":"done"}}],"timestamp":1733234402000}}}}"#
    )
}

fn last_entry(path: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(path).unwrap();
    serde_json::from_str(text.lines().last().unwrap()).unwrap()
}

/// A rename appends Pi's own `session_info` entry: the listing (here and in
/// the terminal's `/resume`) shows the name, and the conversation the file
/// resumes to is the same one.
#[test]
fn a_rename_names_the_file_and_keeps_its_conversation() {
    let tmp = TempDir::new("rename");
    let path = write_session(
        &tmp.0,
        "a.jsonl",
        &[
            header("abc", "/w", "2024-12-03T14:00:00.000Z"),
            user("u1", "fix the login", 1_733_234_401_000),
            reply("a1", "u1"),
        ],
    );
    let before = super::resumed_messages(&path).unwrap();

    append_name(&path, "abc", "Login fixes").unwrap();
    let first = last_entry(&path);
    assert_eq!(first["type"], "session_info");
    assert_eq!(first["parentId"], "a1");
    assert_eq!(first["name"], "Login fixes");
    let id = first["id"].as_str().unwrap();
    assert!(id.len() == 8 && id.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(gentle_core::usage::time::parse_iso_ms(first["timestamp"].as_str().unwrap()).is_some());
    let summary = read_summary(&path).unwrap();
    assert_eq!(summary.name.as_deref(), Some("Login fixes"));
    assert_eq!(summary.message_count, 2);
    assert_eq!(super::resumed_messages(&path).unwrap(), before);

    // A second name goes under the first, and wins.
    append_name(&path, "abc", "Auth").unwrap();
    assert_eq!(last_entry(&path)["parentId"], first["id"]);
    assert_eq!(read_summary(&path).unwrap().name.as_deref(), Some("Auth"));
    assert_eq!(super::resumed_messages(&path).unwrap(), before);
}

/// A rename never makes a file up: not for one that is gone, not over one
/// that is not a session, and never glued onto an unterminated last line.
#[test]
fn a_rename_never_creates_or_corrupts_a_file() {
    let tmp = TempDir::new("rename-safe");
    let gone = tmp.0.join("gone.jsonl");
    assert!(matches!(
        append_name(&gone, "x", "x"),
        Err(RenameError::Io(_))
    ));
    assert!(!gone.exists());

    let notes = write_session(&tmp.0, "notes.jsonl", &[user("u1", "hi", 1)]);
    let text = std::fs::read_to_string(&notes).unwrap();
    assert!(matches!(
        append_name(&notes, "x", "x"),
        Err(RenameError::NotASession)
    ));
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), text);

    let open = tmp.0.join("open.jsonl");
    std::fs::write(
        &open,
        [
            header("o", "/w", "2024-12-03T14:00:00.000Z"),
            user("u1", "hi", 1),
        ]
        .join("\n"),
    )
    .unwrap();
    append_name(&open, "o", "Named").unwrap();
    let text = std::fs::read_to_string(&open).unwrap();
    assert!(text.ends_with('\n'));
    for line in text.lines() {
        serde_json::from_str::<serde_json::Value>(line).expect("every line is one entry");
    }
    assert_eq!(read_summary(&open).unwrap().name.as_deref(), Some("Named"));
}

/// A pid nothing runs, on any system: above the highest Linux and macOS give,
/// and not a multiple of four, as every Windows one is. The pid of a process
/// that just exited may still be listed, or be another's already, while the
/// other tests start theirs.
fn unused_pid() -> u32 {
    i32::MAX as u32
}

/// A session is deleted only once no tab of the window shows it and no
/// Gentle Shell publishes a live desktop snapshot for it.
#[test]
fn a_delete_waits_for_every_tab_and_gentle_shell_running_the_session() {
    let tmp = TempDir::new("delete-guard");
    let agent = tmp.0.join("agent");
    let dir = agent.join("sessions").join("--w--");
    let path = write_session(
        &dir,
        "2024-12-03T14-00-00-000Z_abc.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let session = read_summary(&path).unwrap();
    assert_eq!(
        delete_blocker(&session, &[], &guarded(local(&agent)), &HERE),
        None
    );

    // A tab that shows it, under another spelling of the same file.
    let spelled = dir.join(".").join(path.file_name().unwrap());
    assert_eq!(
        delete_blocker(
            &session,
            &[tmp.0.join("other.jsonl"), spelled],
            &guarded(local(&agent)),
            &HERE
        ),
        Some(DeleteBlocker::OpenInTab)
    );

    let feeds = agent.join("desktop").join("sessions");
    std::fs::create_dir_all(&feeds).unwrap();
    let snapshot = |id: &str, pid: u32| {
        format!(
            r#"{{"schema":"gentle-shell.desktop-feed/v1","identity":{{"sessionId":"{id}","pid":{pid},"mode":"interactive"}}}}"#
        )
    };
    std::fs::write(
        feeds.join("other.json"),
        snapshot("other", std::process::id()),
    )
    .unwrap();
    assert_eq!(
        delete_blocker(&session, &[], &guarded(local(&agent)), &HERE),
        None
    );

    // A crashed Gentle Shell's snapshot: gone, provably, only on this computer.
    std::fs::write(feeds.join("abc.json"), snapshot("abc", unused_pid())).unwrap();
    assert_eq!(
        delete_blocker(&session, &[], &guarded(local(&agent)), &HERE),
        None
    );
    assert_eq!(
        delete_blocker(&session, &[], &guarded(on_wsl(&agent)), &HERE),
        Some(DeleteBlocker::Running)
    );
    // This computer's home, read while a WSL distro is saved (its own home
    // wasn't found): that distro's Gentle Shells may publish here.
    let (_, wsl) = on_wsl(&agent);
    assert_eq!(
        delete_blocker(&session, &[], &guarded(local(&agent)), &wsl),
        Some(DeleteBlocker::Running)
    );
    assert!(matches!(
        trash_session(&session, &[], &guarded(local(&agent)), None, &wsl),
        Err(DeleteError::Blocked(DeleteBlocker::Running))
    ));

    // A live one (this test process stands for it) keeps the file.
    std::fs::write(feeds.join("abc.json"), snapshot("abc", std::process::id())).unwrap();
    assert_eq!(
        delete_blocker(&session, &[], &guarded(local(&agent)), &HERE),
        Some(DeleteBlocker::Running)
    );
    assert!(matches!(
        trash_session(&session, &[], &guarded(local(&agent)), None, &HERE),
        Err(DeleteError::Blocked(DeleteBlocker::Running))
    ));
    assert!(path.exists());
}

/// A snapshot in this computer's home, of a Gentle Shell whose pid isn't
/// running here.
fn crashed_here(id: &str) -> (TempDir, SessionSummary) {
    let tmp = TempDir::new("delete-saved-now");
    let agent = tmp.0.join("agent");
    let path = write_session(
        &agent.join("sessions").join("--w--"),
        &format!("2024-12-03T14-00-00-000Z_{id}.jsonl"),
        &[header(id, "/w", "2024-12-03T14:00:00.000Z")],
    );
    let feeds = agent.join("desktop").join("sessions");
    std::fs::create_dir_all(&feeds).unwrap();
    std::fs::write(
        feeds.join(format!("{id}.json")),
        format!(
            r#"{{"schema":"gentle-shell.desktop-feed/v1","identity":{{"sessionId":"{id}","pid":{},"mode":"interactive"}}}}"#,
            unused_pid()
        ),
    )
    .unwrap();
    let session = read_summary(&path).unwrap();
    (tmp, session)
}

/// Whether a snapshot's pid is compared with this computer's processes is
/// decided by the backend saved when the delete is checked, not when the
/// row was listed: a row listed from this computer's home while this
/// computer was saved, deleted once a WSL distro (whose home wasn't found)
/// is saved, keeps a snapshot whose pid isn't running here blocking.
#[test]
fn a_delete_compares_pids_with_the_backend_saved_when_it_is_checked() {
    let (tmp, session) = crashed_here("abc");
    let agent = tmp.0.join("agent");
    let listed = guarded(local(&agent));
    let (_, wsl) = on_wsl(&agent);
    assert_eq!(
        delete_blocker(&session, &[], &listed, &wsl),
        Some(DeleteBlocker::Running)
    );
    assert!(matches!(
        trash_session(&session, &[], &listed, None, &wsl),
        Err(DeleteError::Blocked(DeleteBlocker::Running))
    ));
    assert!(session.path.exists());
    // This computer still saved: its gone pid proves the snapshot stale.
    assert_eq!(delete_blocker(&session, &[], &listed, &HERE), None);
}

/// A file row that carries no home (none was listed with it) is located in
/// the home its folder's listing reads, so its delete is still guarded: a
/// Gentle Shell running it there blocks the delete.
#[test]
fn a_file_row_without_a_home_is_guarded_in_its_listings_home() {
    let (tmp, session) = crashed_here("abc");
    let agent = tmp.0.join("agent");
    let target = Target::File(Box::new(session.clone()), None);
    let (located, home) = locate_with(
        target,
        |_| panic!("looked a file row up by id"),
        || guarded(on_wsl(&agent)),
    )
    .expect("a file row without a home is located");
    assert_eq!(located.path, session.path);
    assert_eq!(
        delete_blocker(&located, &[], &home, &HERE),
        Some(DeleteBlocker::Running)
    );
    assert!(matches!(
        trash_session(&located, &[], &home, None, &HERE),
        Err(DeleteError::Blocked(DeleteBlocker::Running))
    ));
    assert!(session.path.exists());
}

/// A publisher check that can't complete blocks the delete: a snapshot
/// that can't be read (not UTF-8) or parsed (half written) may be the
/// session's own Gentle Shell; with no snapshot folder at all nothing runs it.
#[test]
fn an_unreadable_snapshot_blocks_the_delete() {
    let tmp = TempDir::new("delete-unreadable");
    let agent = tmp.0.join("agent");
    let path = write_session(
        &agent.join("sessions").join("--w--"),
        "2024-12-03T14-00-00-000Z_abc.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let session = read_summary(&path).unwrap();
    let home = guarded(local(&agent));
    assert_eq!(delete_blocker(&session, &[], &home, &HERE), None);
    let feeds = agent.join("desktop").join("sessions");
    std::fs::create_dir_all(&feeds).unwrap();
    let half = r#"{"schema":"gentle-shell.desktop-feed/v1","identity":{"sessionId":"abc","pid"#;
    for (name, bytes) in [
        ("abc.json", half.as_bytes().to_vec()),
        ("abc.json", vec![0xff, 0xfe, b'{']),
    ] {
        std::fs::write(feeds.join(name), bytes).unwrap();
        assert_eq!(
            delete_blocker(&session, &[], &home, &HERE),
            Some(DeleteBlocker::Unverified)
        );
        assert!(matches!(
            trash_session(&session, &[], &home, None, &HERE),
            Err(DeleteError::Blocked(DeleteBlocker::Unverified))
        ));
    }
    // A snapshot folder that can't be listed (a file stands there).
    std::fs::remove_dir_all(&feeds).unwrap();
    std::fs::write(&feeds, "not a folder").unwrap();
    assert_eq!(
        delete_blocker(&session, &[], &home, &HERE),
        Some(DeleteBlocker::Unverified)
    );
    assert!(path.exists());
}

/// A snapshot is named after its session (`<sessionId>.json`): one that
/// can't be read or parsed under another session's name is that session's,
/// and doesn't block deleting this one.
#[test]
fn another_sessions_unreadable_snapshot_does_not_block_the_delete() {
    let tmp = TempDir::new("delete-unreadable-other");
    let agent = tmp.0.join("agent");
    let path = write_session(
        &agent.join("sessions").join("--w--"),
        "2024-12-03T14-00-00-000Z_abc.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let session = read_summary(&path).unwrap();
    let home = guarded(local(&agent));
    let feeds = agent.join("desktop").join("sessions");
    std::fs::create_dir_all(&feeds).unwrap();
    let half =
        r#"{"schema":"gentle-shell.desktop-feed/v1","identity":{"sessionId":"01a281c8","pid"#;
    for bytes in [half.as_bytes().to_vec(), vec![0xff, 0xfe, b'{']] {
        std::fs::write(feeds.join("01a281c8.json"), bytes).unwrap();
        assert_eq!(delete_blocker(&session, &[], &home, &HERE), None);
    }
    assert!(path.exists());
}

/// A snapshot too large to read (over Gentle Shell's 2 MiB bound) that
/// may be the session's own (`<id>.json`) can't prove its publisher gone,
/// so it blocks the delete as unchecked; another plain id's is skipped.
#[test]
fn an_oversized_snapshot_that_may_be_the_sessions_own_blocks_the_delete() {
    let tmp = TempDir::new("delete-oversized");
    let agent = tmp.0.join("agent");
    let path = write_session(
        &agent.join("sessions").join("--w--"),
        "2024-12-03T14-00-00-000Z_abc.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let session = read_summary(&path).unwrap();
    let home = guarded(local(&agent));
    let feeds = agent.join("desktop").join("sessions");
    std::fs::create_dir_all(&feeds).unwrap();
    let oversized = vec![b' '; 2 * 1024 * 1024 + 1];
    std::fs::write(feeds.join("other.json"), &oversized).unwrap();
    assert_eq!(delete_blocker(&session, &[], &home, &HERE), None);
    std::fs::write(feeds.join("abc.json"), &oversized).unwrap();
    assert_eq!(
        delete_blocker(&session, &[], &home, &HERE),
        Some(DeleteBlocker::Unverified)
    );
    assert!(matches!(
        trash_session(&session, &[], &home, None, &HERE),
        Err(DeleteError::Blocked(DeleteBlocker::Unverified))
    ));
    assert!(path.exists());
}

/// A delete stopped because the publisher check couldn't complete
/// says so, in its own words, not that the session is running.
#[gpui::test]
fn an_unchecked_publisher_says_the_check_failed(cx: &mut TestAppContext) {
    use crate::shared::language;
    cx.update(|cx| {
        gpui_kit::init(cx);
        let unverified = language::text_or(cx, "sessions.delete.unverified", "");
        let running = language::text(cx, "sessions.delete.running");
        assert!(!unverified.is_empty());
        assert_ne!(unverified, running);
        assert_eq!(
            blocked(DeleteBlocker::Unverified, "Fix", cx),
            format!("\u{201c}Fix\u{201d} {unverified}")
        );
        assert_eq!(
            blocked(DeleteBlocker::Running, "Fix", cx),
            format!("\u{201c}Fix\u{201d} {running}")
        );
    });
}

/// A file row from a WSL distro's share opened in the agent tab of its
/// folder, which runs in that distro wherever its folder is, is sent as the distro reads it
/// (`/home/…`); any other path (this computer's, another distro's share, a
/// tab on this computer) is sent as it is.
#[test]
fn a_distro_session_opened_in_its_folders_tab_is_sent_as_the_distro_reads_it() {
    let tab = gentle_core::backend::Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let file = r"\\wsl.localhost\Ubuntu\home\me\.gentle-shell\agent\sessions\--home-me-w--\a.jsonl";
    assert_eq!(
        session_path_for_tab(Path::new(file), &tab),
        PathBuf::from("/home/me/.gentle-shell/agent/sessions/--home-me-w--/a.jsonl")
    );
    assert_eq!(
        session_path_for_tab(Path::new(r"\\wsl$\Ubuntu\home\me\s\a.jsonl"), &tab),
        PathBuf::from("/home/me/s/a.jsonl")
    );
    for native in [
        r"C:\Users\me\.gentle-shell\agent\sessions\a.jsonl",
        r"\\wsl.localhost\Debian\home\me\s\a.jsonl",
    ] {
        assert_eq!(
            session_path_for_tab(Path::new(native), &tab),
            PathBuf::from(native)
        );
    }
    assert_eq!(
        session_path_for_tab(Path::new(file), &gentle_core::backend::Backend::Local),
        PathBuf::from(file)
    );
}

/// A session found in a WSL distro's own store is guarded by the Gentle
/// Shell snapshots in that distro's agent home, not the app's: a distro
/// that runs it blocks the delete, and its pid, the distro's, is never
/// looked up among this computer's processes.
#[test]
fn a_distro_sessions_delete_waits_for_the_gentle_shell_in_its_own_home() {
    use gentle_core::backend::Backend;

    let tmp = TempDir::new("delete-distro");
    let distro = tmp.0.join("distro");
    let path = write_session(
        &distro.join("sessions").join("--home-me-w--"),
        "2024-12-03T14-00-00-000Z_abc.jsonl",
        &[header("abc", "/home/me/w", "2024-12-03T14:00:00.000Z")],
    );
    let feeds = distro.join("desktop").join("sessions");
    std::fs::create_dir_all(&feeds).unwrap();
    std::fs::write(
        feeds.join("abc.json"),
        format!(
            r#"{{"schema":"gentle-shell.desktop-feed/v1","identity":{{"sessionId":"abc","pid":{},"mode":"interactive"}}}}"#,
            unused_pid()
        ),
    )
    .unwrap();
    let app = tmp.0.join("app");
    std::fs::create_dir_all(&app).unwrap();
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let stores = [
        SessionStore::read(distro.clone(), &wsl, || None),
        SessionStore::read(app, &Backend::Local, || None),
    ];
    let (session, store) = find_session_in(&stores, "abc").unwrap();
    let home = store.home();
    assert_eq!(home, (distro, wsl));
    let home = guarded(home);
    assert_eq!(
        delete_blocker(&session, &[], &home, &HERE),
        Some(DeleteBlocker::Running)
    );
    assert!(matches!(
        trash_session(&session, &[], &home, None, &HERE),
        Err(DeleteError::Blocked(DeleteBlocker::Running))
    ));
    assert!(path.exists());
}

/// Renaming from the row: the name typed in its field (trimmed, as Pi does)
/// lands in the file and in the row; cancelling saves nothing.
#[gpui::test]
fn a_row_renames_its_session_file(cx: &mut TestAppContext) {
    let tmp = TempDir::new("rename-row");
    let path = write_session(
        &tmp.0,
        "a.jsonl",
        &[
            header("abc", "/w", "2024-12-03T14:00:00.000Z"),
            user("u1", "first prompt", 1),
        ],
    );
    let listed = vec![read_summary(&path).unwrap()];
    let (view, cx) = listed_view(&tmp.0.join("none.jsonl"), listed, cx);
    let type_name =
        |view: &Entity<SessionsView>, text: &str, cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    let target = view.target(Row::File(&view.sessions[0]));
                    view.start_rename(&target, "first prompt".into(), window, cx);
                    let input = view.renaming.as_ref().unwrap().input.clone();
                    input.update(cx, |state, cx| state.set_value(text, window, cx));
                })
            });
        };

    type_name(&view, "ignored", cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.finish_rename(false, window, cx)));
    cx.run_until_parked();
    assert_eq!(read_summary(&path).unwrap().name, None);

    type_name(&view, "  Login fixes ", cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.finish_rename(true, window, cx)));
    cx.run_until_parked();
    assert_eq!(
        read_summary(&path).unwrap().name.as_deref(),
        Some("Login fixes")
    );
    let shown = cx.update(|_, cx| view.read(cx).sessions[0].name.clone());
    assert_eq!(shown.as_deref(), Some("Login fixes"));
    assert!(cx.update(|_, cx| view.read(cx).renaming.is_none()));
}

/// Two open tabs in different distros can report the same Linux path
/// for different conversations; renaming one listed by its share path is
/// refused instead of renaming the wrong tab, and nothing changes.
#[gpui::test]
fn a_rename_refuses_an_ambiguous_raw_path_from_two_distros(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let ubuntu_cwd = PathBuf::from(r"\\wsl.localhost\NoSuchGsDistroUbuntu\home\me\proj");
    let debian_cwd = PathBuf::from(r"\\wsl.localhost\NoSuchGsDistroDebian\home\me\proj");
    let listed = PathBuf::from(r"\\wsl.localhost\NoSuchGsDistroUbuntu\home\me\sessions\a.jsonl");
    let raw = PathBuf::from("/home/me/sessions/a.jsonl");
    // The screen doesn't keep the tabs.
    let mut tabs = Vec::new();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let ubuntu = cx.new(|cx| {
            crate::features::session::SessionView::new(ubuntu_cwd.clone(), None, window, cx, false)
        });
        let debian = cx.new(|cx| {
            crate::features::session::SessionView::new(debian_cwd.clone(), None, window, cx, false)
        });
        let mut view = SessionsView::empty(PathBuf::from("/w"), None, None, window, cx);
        view.open_tabs = vec![
            super::OpenTab {
                file: raw.clone(),
                session: Some(ubuntu.downgrade()),
            },
            super::OpenTab {
                file: raw.clone(),
                session: Some(debian.downgrade()),
            },
        ];
        tabs = vec![ubuntu, debian];
        view.sessions = vec![SessionSummary {
            path: listed,
            id: "abc".into(),
            cwd: ubuntu_cwd,
            name: None,
            first_message: Some("Fix".into()),
            modified_ms: 0,
            message_count: 1,
            truncated: false,
            model: None,
        }];
        view
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let target = view.target(Row::File(&view.sessions[0]));
            view.start_rename(&target, "Fix".into(), window, cx);
            let input = view.renaming.as_ref().unwrap().input.clone();
            input.update(cx, |state, cx| state.set_value("Renamed", window, cx));
            view.finish_rename(true, window, cx);
        });
    });
    cx.run_until_parked();
    let (error, expected) = cx.update(|_, cx| {
        (
            view.read(cx).error_text().map(str::to_string),
            format!(
                "{}: {}",
                crate::shared::language::text(cx, "sessions.rename.failed"),
                crate::shared::language::text(cx, "sessions.rename.ambiguous")
            ),
        )
    });
    assert_eq!(error, Some(expected));
    assert_eq!(
        cx.update(|_, cx| view.read(cx).sessions[0].name.clone()),
        None
    );
    assert!(cx.update(|_, cx| view.read(cx).renaming.is_none()));
}

/// A file row is deleted under the guard of the store it was listed from: a
/// Gentle Shell running it in that home (a WSL distro's own) blocks the
/// delete, without the app's home being asked again.
#[gpui::test]
fn a_file_rows_delete_waits_for_the_gentle_shell_in_the_home_it_was_listed_from(
    cx: &mut TestAppContext,
) {
    use gentle_core::backend::Backend;

    let tmp = TempDir::new("delete-file-row");
    let distro = tmp.0.join("distro");
    let path = write_session(
        &distro.join("sessions").join("--home-me-w--"),
        "2024-12-03T14-00-00-000Z_abc.jsonl",
        &[header("abc", "/home/me/w", "2024-12-03T14:00:00.000Z")],
    );
    let feeds = distro.join("desktop").join("sessions");
    std::fs::create_dir_all(&feeds).unwrap();
    std::fs::write(
        feeds.join("abc.json"),
        format!(
            r#"{{"schema":"gentle-shell.desktop-feed/v1","identity":{{"sessionId":"abc","pid":{},"mode":"interactive"}}}}"#,
            unused_pid()
        ),
    )
    .unwrap();
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let listed = vec![read_summary(&path).unwrap()];
    let (view, cx) = listed_view(&tmp.0.join("none.jsonl"), listed, cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let home = (distro, wsl);
            view.files_home = Some(SessionHome::new(home.clone(), &home));
            let target = view.target(Row::File(&view.sessions[0]));
            view.ask_delete(&target, "Fix".into(), window, cx);
        })
    });
    cx.run_until_parked();
    let (error, running) = cx.update(|_, cx| {
        (
            view.read(cx).error_text().map(str::to_string),
            crate::shared::language::text(cx, "sessions.delete.running"),
        )
    });
    assert_eq!(error, Some(format!("\u{201c}Fix\u{201d} {running}")));
    assert!(path.exists());
}

/// A tab's agent for renames: it writes each name it is given to `names` in
/// its folder and takes it, but refuses `refused`, exits on `exits`, and
/// answers `held` once `go` is there (or the test is gone).
#[cfg(unix)]
const RENAMED_AGENT: &str = r#"PATH=/usr/bin:/bin
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  ok=true
  case "$line" in *'"set_session_name"'*)
    name=$(printf '%s' "$line" | sed -n 's/.*"name":"\([^"]*\)".*/\1/p')
    printf '%s\n' "$name" >> "$1/names"
    case "$name" in
      refused) ok=false ;;
      exits) exit 3 ;;
      held) while kill -0 $PPID 2>/dev/null && [ -d "$1" ] && [ ! -e "$1/go" ]; do sleep 0.01; done ;;
    esac ;;
  esac
  printf '{"type":"response","id":"%s","success":%s,"error":"name taken","data":{}}\n' "$id" "$ok"
done"#;

/// A tab whose agent ([`RENAMED_AGENT`], in a folder of its own) runs.
#[cfg(unix)]
struct AgentTab {
    dir: crate::TestDir,
    session: Entity<SessionView>,
}

#[cfg(unix)]
impl AgentTab {
    /// One that shows session `id`, kept in `file`.
    fn new(id: &str, file: &Path, cx: &mut VisualTestContext) -> Self {
        let dir = crate::TestDir::new();
        let cwd = dir.0.clone();
        Self::in_folder(dir, cwd, id, file, cx)
    }

    /// The same for a tab of the folder `cwd`, its agent's own being `dir`.
    fn in_folder(
        dir: crate::TestDir,
        cwd: PathBuf,
        id: &str,
        file: &Path,
        cx: &mut VisualTestContext,
    ) -> Self {
        let session = cx.update(|window, cx| {
            cx.new(|cx| SessionView::new(cwd.clone(), None, window, cx, false))
        });
        if let Some(distro) = gentle_core::backend::Backend::for_folder(&cwd.to_string_lossy()) {
            session.update(cx, |view, _| view.runs_on_for_test(distro));
        }
        let tab = Self { dir, session };
        tab.start(cx);
        let file = file.to_path_buf();
        tab.session
            .update(cx, |view, _| view.shows_for_test(id, file));
        tab
    }

    /// Start its agent, in place of the one it runs.
    fn start(&self, cx: &mut VisualTestContext) {
        let folder = self.dir.0.to_string_lossy();
        let spec = pi_rpc::LaunchSpec {
            program: "/bin/sh".into(),
            args: ["-c", RENAMED_AGENT, "sh", &folder]
                .map(String::from)
                .into(),
            cwd: self.dir.0.clone(),
            env: Vec::new(),
            launcher: "/bin/sh".into(),
            bundled: None,
        };
        self.session.update_in(cx, |view, window, cx| {
            view.start_stand_in(&spec, window, cx)
        });
    }

    /// The names its agent was given, once it read all it was sent.
    fn names(&self, cx: &mut VisualTestContext) -> Vec<String> {
        self.session
            .update(cx, |view, cx| view.rename("last".into(), cx));
        let mut names = Vec::new();
        wait_until("the agent reads its commands", cx, |_| {
            let text = std::fs::read_to_string(self.dir.0.join("names")).unwrap_or_default();
            names = text.lines().map(String::from).collect();
            names.pop().as_deref() == Some("last")
        });
        names
    }
}

#[cfg(unix)]
fn wait_until(
    what: &str,
    cx: &mut VisualTestContext,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The files view of `files`, one session each, none of them named, in a
/// test that waits for real processes.
#[cfg(unix)]
fn unnamed_view<'a>(
    files: &[&PathBuf],
    cx: &'a mut TestAppContext,
) -> (Entity<SessionsView>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let listed = files.iter().map(|file| read_summary(file).unwrap());
    listed_view(Path::new("/none.jsonl"), listed.collect(), cx)
}

/// Type `name` in the row at `row` and press Enter; nothing it started has
/// run yet.
#[cfg(unix)]
fn enter_name(view: &Entity<SessionsView>, row: usize, name: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let target = view.target(Row::File(&view.sessions[row]));
            view.start_rename(&target, String::new(), window, cx);
            let input = view.renaming.as_ref().unwrap().input.clone();
            input.update(cx, |state, cx| state.set_value(name, window, cx));
            view.finish_rename(true, window, cx);
        })
    });
}

/// The rows' names and the error the screen shows.
#[cfg(unix)]
fn named_rows(
    view: &Entity<SessionsView>,
    cx: &mut VisualTestContext,
) -> (Vec<Option<String>>, Option<String>) {
    view.read_with(cx, |view, _| {
        let names = view.sessions.iter().map(|s| s.name.clone()).collect();
        (names, view.error.clone())
    })
}

/// What the screen says of a rename that failed because of `why`.
#[cfg(unix)]
fn rename_failure(why: &str, cx: &mut VisualTestContext) -> Option<String> {
    let failed = cx.update(|_, cx| crate::shared::language::text(cx, "sessions.rename.failed"));
    Some(format!("{failed}: {why}"))
}

#[cfg(unix)]
fn open_tab(tab: &AgentTab, file: &Path) -> OpenTab {
    OpenTab {
        file: file.to_path_buf(),
        session: Some(tab.session.downgrade()),
    }
}

/// Issue #1648: a tab (another distro's, say) that comes to report the same
/// path while the files are compared isn't the one that was matched: the
/// name goes to the matched one.
#[cfg(unix)]
#[gpui::test]
fn a_rename_reaches_only_the_tab_it_matched(cx: &mut TestAppContext) {
    let tmp = TempDir::new("rename-matched");
    let head = header("mine", "/w", "2024-12-03T14:00:00.000Z");
    let file = write_session(&tmp.0, "a.jsonl", &[head]);
    let (view, cx) = unnamed_view(&[&file], cx);
    let elsewhere = tmp.0.join("elsewhere.jsonl");
    let other = AgentTab::new("theirs", &elsewhere, cx);
    let mine = AgentTab::new("mine", &file, cx);
    view.update(cx, |view, _| {
        view.open_tabs = vec![open_tab(&other, &elsewhere), open_tab(&mine, &file)];
    });

    enter_name(&view, 0, "Login fixes", cx);
    other.session.update(cx, |tab, _| {
        tab.shows_for_test("theirs-2", file.clone());
    });
    wait_until("the row takes the name", cx, |cx| {
        named_rows(&view, cx) == (vec![Some("Login fixes".into())], None)
    });
    assert_eq!(other.names(cx), [] as [&str; 0]);
    assert_eq!(mine.names(cx), ["Login fixes"]);
}

/// Issue #1648: the matched tab closed, shows (or was asked for) another
/// conversation, or runs another agent by the time the name would be sent,
/// or a tab only then runs the session: nothing is named, and the screen
/// says why.
#[cfg(unix)]
#[gpui::test]
fn a_rename_is_refused_once_its_tab_changed(cx: &mut TestAppContext) {
    let tmp = TempDir::new("rename-changed");
    let head = header("mine", "/w", "2024-12-03T14:00:00.000Z");
    let file = write_session(&tmp.0, "a.jsonl", &[head]);
    let before = std::fs::read(&file).unwrap();
    let (view, cx) = unnamed_view(&[&file], cx);
    let why = cx.update(|_, cx| crate::shared::language::text(cx, "sessions.rename.tab_changed"));
    let refused = rename_failure(&why, cx);
    for change in ["closed", "same path", "asked", "restarted", "started"] {
        let shown = match change {
            "started" => tmp.0.join("before.jsonl"),
            _ => file.clone(),
        };
        let tab = AgentTab::new("mine", &shown, cx);
        view.update(cx, |view, _| view.open_tabs = vec![open_tab(&tab, &file)]);
        enter_name(&view, 0, "Login fixes", cx);
        let mut tab = Some(tab);
        match change {
            "closed" => {
                let closed = tab.take().unwrap().session;
                cx.update(|_, _| drop(closed));
            }
            "same path" => tab.as_ref().unwrap().session.update(cx, |tab, _| {
                tab.shows_for_test("another", file.clone());
            }),
            "asked" => tab.as_ref().unwrap().session.update(cx, |tab, cx| {
                tab.open_session("/another.jsonl".into(), cx);
            }),
            "restarted" => tab.as_ref().unwrap().start(cx),
            _ => tab.as_ref().unwrap().session.update(cx, |tab, _| {
                tab.shows_for_test("mine", file.clone());
            }),
        }
        wait_until(change, cx, |cx| named_rows(&view, cx).1.is_some());
        let shown = named_rows(&view, cx);
        assert_eq!(shown, (vec![None], refused.clone()), "{change}");
        if let Some(tab) = tab {
            assert_eq!(tab.names(cx), [] as [&str; 0], "{change}");
        }
        assert_eq!(std::fs::read(&file).unwrap(), before, "{change}");
    }
}

/// Issue #1648: the row changes when the agent confirms the name. One it
/// refuses, or leaves unanswered as it exits, leaves the row as it was and
/// says why.
#[cfg(unix)]
#[gpui::test]
fn a_row_takes_its_name_once_the_agent_confirms_it(cx: &mut TestAppContext) {
    let tmp = TempDir::new("rename-confirmed");
    let head = header("mine", "/w", "2024-12-03T14:00:00.000Z");
    let file = write_session(&tmp.0, "a.jsonl", &[head]);
    let (view, cx) = unnamed_view(&[&file], cx);
    let tab = AgentTab::new("mine", &file, cx);
    view.update(cx, |view, _| view.open_tabs = vec![open_tab(&tab, &file)]);

    enter_name(&view, 0, "refused", cx);
    wait_until("the refusal", cx, |cx| named_rows(&view, cx).1.is_some());
    let refused = rename_failure("name taken", cx);
    assert_eq!(named_rows(&view, cx), (vec![None], refused));

    enter_name(&view, 0, "held", cx);
    wait_until("the agent has the name", cx, |_| {
        let names = std::fs::read_to_string(tab.dir.0.join("names"));
        names.is_ok_and(|names| names.ends_with("held\n"))
    });
    assert_eq!(named_rows(&view, cx), (vec![None], None));
    std::fs::write(tab.dir.0.join("go"), "").unwrap();
    wait_until("the row takes the name", cx, |cx| {
        named_rows(&view, cx) == (vec![Some("held".into())], None)
    });

    enter_name(&view, 0, "exits", cx);
    wait_until("the exit", cx, |cx| named_rows(&view, cx).1.is_some());
    let why = cx.update(|_, cx| crate::shared::language::text(cx, "sessions.rename.no_answer"));
    let gone = rename_failure(&why, cx);
    assert_eq!(named_rows(&view, cx), (vec![Some("held".into())], gone));
}

/// Issue #1648: while an agent's answer is awaited, other renames and a
/// reloaded list go on, and the answer still reaches its row, if listed.
#[cfg(unix)]
#[gpui::test]
fn an_awaited_rename_survives_what_happens_meanwhile(cx: &mut TestAppContext) {
    let tmp = TempDir::new("rename-meanwhile");
    let session = |id: &str| {
        let head = header(id, "/w", "2024-12-03T14:00:00.000Z");
        write_session(&tmp.0, &format!("{id}.jsonl"), &[head])
    };
    let (mine, plain) = (session("mine"), session("plain"));
    let (view, cx) = unnamed_view(&[&mine, &plain], cx);
    let tab = AgentTab::new("mine", &mine, cx);
    view.update(cx, |view, _| view.open_tabs = vec![open_tab(&tab, &mine)]);
    let go = tab.dir.0.join("go");
    let some = |name: &str| Some(name.to_string());

    // Another row's rename, one more of the same row that is refused, and
    // the list read again before the first was answered.
    enter_name(&view, 0, "held", cx);
    cx.run_until_parked();
    enter_name(&view, 1, "Plain", cx);
    wait_until("the file's rename", cx, |cx| {
        named_rows(&view, cx) == (vec![None, some("Plain")], None)
    });
    enter_name(&view, 0, "refused", cx);
    cx.run_until_parked();
    let listed = [&plain, &mine].map(|file| read_summary(file).unwrap());
    view.update(cx, |view, _| view.sessions = listed.into());
    std::fs::write(&go, "").unwrap();
    let refused = rename_failure("name taken", cx);
    wait_until("both answers", cx, |cx| {
        named_rows(&view, cx) == (vec![some("Plain"), some("held")], refused.clone())
    });

    // Its row gone, the answer changes no other.
    enter_name(&view, 1, "Last", cx);
    let listed = read_summary(&plain).unwrap();
    view.update(cx, |view, _| view.sessions = vec![listed]);
    cx.run_until_parked();
    assert_eq!(tab.names(cx), ["held", "refused", "Last"]);
    wait_until("the last answer", cx, |cx| {
        tab.session.read_with(cx, |tab, _| tab.title()) == "last"
    });
    assert_eq!(named_rows(&view, cx), (vec![some("Plain")], None));
}

/// Two running tabs in different distros report the same Linux path: the
/// name goes to the one in the distro whose share the session was listed
/// from. Once that one runs no agent, the rename is refused, and the other
/// distro's tab still isn't named.
#[cfg(unix)]
#[gpui::test]
fn a_rename_reaches_the_tab_of_the_distro_the_session_is_in(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder =
        |distro: &str| PathBuf::from(format!(r"\\wsl.localhost\NoSuchGs{distro}\home\me\proj"));
    let raw = Path::new("/home/me/sessions/a.jsonl");
    let listed = SessionSummary {
        path: PathBuf::from(r"\\wsl.localhost\NoSuchGsUbuntu\home\me\sessions\a.jsonl"),
        id: "mine".into(),
        cwd: folder("Ubuntu"),
        name: None,
        first_message: Some("Fix".into()),
        modified_ms: 0,
        message_count: 1,
        truncated: false,
        model: None,
    };
    let (view, cx) = listed_view(Path::new("/none.jsonl"), vec![listed], cx);
    let mut tab =
        |distro, id| AgentTab::in_folder(crate::TestDir::new(), folder(distro), id, raw, cx);
    let (debian, ubuntu) = (tab("Debian", "theirs"), tab("Ubuntu", "mine"));
    view.update(cx, |view, _| {
        view.open_tabs = vec![open_tab(&debian, raw), open_tab(&ubuntu, raw)];
    });

    enter_name(&view, 0, "Login fixes", cx);
    wait_until("the row takes the name", cx, |cx| {
        named_rows(&view, cx) == (vec![Some("Login fixes".into())], None)
    });
    assert_eq!(ubuntu.names(cx), ["Login fixes"]);

    let asleep = cx.update(|window, cx| {
        cx.new(|cx| SessionView::new(folder("Ubuntu"), None, window, cx, false))
    });
    view.update(cx, |view, _| {
        view.open_tabs[1].session = Some(asleep.downgrade());
    });
    enter_name(&view, 0, "Again", cx);
    wait_until("the refusal", cx, |cx| named_rows(&view, cx).1.is_some());
    let why = cx.update(|_, cx| crate::shared::language::text(cx, "sessions.rename.ambiguous"));
    let refused = rename_failure(&why, cx);
    assert_eq!(
        named_rows(&view, cx),
        (vec![Some("Login fixes".into())], refused)
    );
    assert_eq!(debian.names(cx), [] as [&str; 0]);
}

/// A restored tab without a saved title is named from its session file: its
/// name, else its first prompt; a file with neither gives no title.
#[test]
fn a_session_file_names_a_restored_tab() {
    let tmp = TempDir::new("file-title");
    let head = header("abc", "/w", "2024-12-03T14:00:00.000Z");
    let prompted = write_session(
        &tmp.0,
        "a.jsonl",
        &[head.clone(), user("u1", "Fix the relay titles\\nmore", 1)],
    );
    assert_eq!(
        super::file_title(&prompted).as_deref(),
        Some("Fix the relay titles …")
    );
    let named = write_session(
        &tmp.0,
        "b.jsonl",
        &[
            head.clone(),
            user("u1", "first prompt", 1),
            r#"{"type":"session_info","id":"i1","parentId":"u1","timestamp":"2024-12-03T14:01:00.000Z","name":"Auth fixes"}"#.to_string(),
        ],
    );
    assert_eq!(super::file_title(&named).as_deref(), Some("Auth fixes"));
    let empty = write_session(&tmp.0, "c.jsonl", &[head]);
    assert_eq!(super::file_title(&empty), None);
    assert_eq!(super::file_title(&tmp.0.join("missing.jsonl")), None);
}

/// A desktop snapshot of session `id` published by `pid`.
fn snapshot_of(id: &str, pid: u32) -> String {
    format!(
        r#"{{"schema":"gentle-shell.desktop-feed/v1","identity":{{"sessionId":"{id}","pid":{pid},"mode":"interactive"}}}}"#
    )
}

/// A session kept by a WSL distro's store is also guarded by the
/// Gentle Shells publishing in the app's own agent home (this computer's),
/// which may run the same transcript through a shared session folder: a
/// live or unprovable publisher there blocks the delete; a pid is trusted
/// as this computer's per home, by that home's owner and the saved backend.
#[test]
fn a_delete_also_waits_for_the_gentle_shell_in_the_apps_own_home() {
    use gentle_core::backend::Backend;

    let tmp = TempDir::new("delete-app-home");
    let distro = tmp.0.join("distro");
    let path = write_session(
        &distro.join("sessions").join("--home-me-w--"),
        "a.jsonl",
        &[header("abc", "/home/me/w", "2024-12-03T14:00:00.000Z")],
    );
    std::fs::create_dir_all(distro.join("desktop").join("sessions")).unwrap();
    let app = tmp.0.join("app");
    let feeds = app.join("desktop").join("sessions");
    std::fs::create_dir_all(&feeds).unwrap();
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let session = read_summary(&path).unwrap();
    let store = (distro, wsl.clone());
    let home = SessionHome::new(store.clone(), &local(&app));
    assert_eq!(delete_blocker(&session, &[], &home, &HERE), None);
    assert_eq!(delete_blocker(&session, &[], &guarded(store), &HERE), None);

    // A live Gentle Shell in the app's home (this test process stands for it).
    std::fs::write(
        feeds.join("abc.json"),
        snapshot_of("abc", std::process::id()),
    )
    .unwrap();
    assert_eq!(
        delete_blocker(&session, &[], &home, &HERE),
        Some(DeleteBlocker::Running)
    );
    assert!(matches!(
        trash_session(&session, &[], &home, None, &HERE),
        Err(DeleteError::Blocked(DeleteBlocker::Running))
    ));

    // A pid not running here: gone, provably, only while this computer is
    // saved; with a WSL distro saved it can't be proven.
    std::fs::write(feeds.join("abc.json"), snapshot_of("abc", unused_pid())).unwrap();
    assert_eq!(delete_blocker(&session, &[], &home, &HERE), None);
    assert_eq!(
        delete_blocker(&session, &[], &home, &wsl),
        Some(DeleteBlocker::Running)
    );
    assert!(matches!(
        trash_session(&session, &[], &home, None, &wsl),
        Err(DeleteError::Blocked(DeleteBlocker::Running))
    ));

    // A snapshot there that can't be parsed may be the session's own.
    std::fs::write(feeds.join("abc.json"), r#"{"schema":"gentle-shell.desk"#).unwrap();
    assert_eq!(
        delete_blocker(&session, &[], &home, &HERE),
        Some(DeleteBlocker::Unverified)
    );
    assert!(path.exists());
}

/// The final delete check checks the app's agent home as it is now,
/// in addition to the store's home and the app home captured when the check
/// first ran: a Gentle Shell publishing there only after the app home
/// changed still blocks the delete and keeps the file.
#[test]
fn a_delete_final_check_also_checks_the_app_home_it_has_now() {
    let tmp = TempDir::new("delete-current-app-home");
    let store = tmp.0.join("store");
    let path = write_session(
        &store.join("sessions").join("--w--"),
        "a.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    std::fs::create_dir_all(store.join("desktop").join("sessions")).unwrap();
    let session = read_summary(&path).unwrap();
    let app_a = tmp.0.join("app-a");
    let app_b = tmp.0.join("app-b");
    std::fs::create_dir_all(app_a.join("desktop").join("sessions")).unwrap();
    let feeds_b = app_b.join("desktop").join("sessions");
    std::fs::create_dir_all(&feeds_b).unwrap();
    let home = SessionHome::new(local(&store), &local(&app_a));
    assert_eq!(delete_blocker(&session, &[], &home, &HERE), None);

    // A live Gentle Shell publishes for it only in the app home now.
    std::fs::write(
        feeds_b.join("abc.json"),
        snapshot_of("abc", std::process::id()),
    )
    .unwrap();
    let app_now = local(&app_b);
    assert!(matches!(
        trash_session(&session, &[], &home, Some(&app_now), &HERE),
        Err(DeleteError::Blocked(DeleteBlocker::Running))
    ));
    assert!(path.exists());

    // A snapshot there that can't be read or parsed keeps it too.
    std::fs::write(feeds_b.join("abc.json"), r#"{"schema":"gentle-shell.desk"#).unwrap();
    assert!(matches!(
        trash_session(&session, &[], &home, Some(&app_now), &HERE),
        Err(DeleteError::Blocked(DeleteBlocker::Unverified))
    ));
    assert!(path.exists());
}

/// An open tab's file as this computer spells it, through the backend
/// of the tab's own folder: a tab in a WSL distro's folder names it as the
/// distro does; a tab elsewhere, or not built yet, keeps it as it is.
#[test]
fn an_open_tabs_file_reads_back_through_its_folders_distro() {
    let tab = Path::new(r"\\wsl.localhost\NoSuchGsDistro\home\me\proj");
    assert_eq!(
        tab_file_on_host(Path::new("/home/me/sessions/a.jsonl"), Some(tab)),
        PathBuf::from(r"\\wsl.localhost\NoSuchGsDistro\home\me\sessions\a.jsonl")
    );
    assert_eq!(
        tab_file_on_host(Path::new("/mnt/c/Users/me/s/a.jsonl"), Some(tab)),
        PathBuf::from(r"C:\Users\me\s\a.jsonl")
    );
    for (file, cwd) in [
        ("/home/me/sessions/a.jsonl", Some(Path::new(r"C:\w"))),
        ("/home/me/sessions/a.jsonl", None),
        (
            r"\\wsl.localhost\NoSuchGsDistro\home\me\s\a.jsonl",
            Some(tab),
        ),
        (r"C:\Users\me\s\a.jsonl", Some(tab)),
    ] {
        assert_eq!(tab_file_on_host(Path::new(file), cwd), PathBuf::from(file));
    }
}

/// The file of a tab whose agent runs in a distro is that distro's though
/// its folder is one of Windows'; one that runs here names its own.
#[cfg(unix)]
#[gpui::test]
fn an_open_tabs_file_reads_back_through_the_backend_it_runs_on(cx: &mut TestAppContext) {
    use gentle_core::backend::Backend;
    cx.update(gpui_kit::init);
    let cx = cx.add_empty_window();
    let host_file = |running: Backend, folder: &str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let session = cx.new(|cx| SessionView::new(folder.into(), None, window, cx, false));
            session.update(cx, |view, _| view.runs_on_for_test(running));
            let tab = OpenTab {
                file: PathBuf::from("/home/me/sessions/a.jsonl"),
                session: Some(session.downgrade()),
            };
            tab.host_file(cx)
        })
    };
    let ubuntu = Backend::Wsl {
        distro: "NoSuchGsUbuntu".into(),
    };
    assert_eq!(
        host_file(ubuntu, r"C:\work", cx),
        PathBuf::from(r"\\wsl.localhost\NoSuchGsUbuntu\home\me\sessions\a.jsonl")
    );
    assert_eq!(
        host_file(Backend::Local, r"C:\work", cx),
        PathBuf::from("/home/me/sessions/a.jsonl")
    );
}

/// A rename finds the open WSL tab that shows the session listed by
/// its share path through the Linux path the tab reports, and names it as
/// the tab does (the spelling the tab's rename and title look for).
#[test]
fn a_rename_finds_the_wsl_tab_showing_its_session_by_its_linux_path() {
    let tab = Path::new(r"\\wsl.localhost\NoSuchGsDistro\home\me\proj");
    let listed = Path::new(r"\\wsl.localhost\NoSuchGsDistro\home\me\sessions\a.jsonl");
    let linux = PathBuf::from("/home/me/sessions/a.jsonl");
    let open = vec![(linux.clone(), tab_file_on_host(&linux, Some(tab)))];
    assert_eq!(tabs_showing(open, listed), vec![linux]);
}

/// Continue last session skips a session an open WSL tab shows, which
/// it reports by its Linux path, also when the workspace's own folder is
/// this computer's: the tab's folder maps the path.
#[test]
fn continue_last_session_maps_a_tab_through_its_own_folder() {
    use gentle_core::backend::Backend;

    let summary = |path: &str, id: &str| SessionSummary {
        path: PathBuf::from(path),
        id: id.into(),
        cwd: PathBuf::from(r"\\wsl.localhost\NoSuchGsDistro\home\me\proj"),
        name: None,
        first_message: Some(id.into()),
        modified_ms: 0,
        message_count: 1,
        truncated: false,
        model: None,
    };
    let sessions = vec![
        summary(r"\\wsl.localhost\NoSuchGsDistro\home\me\s\new.jsonl", "new"),
        summary(r"\\wsl.localhost\NoSuchGsDistro\home\me\s\old.jsonl", "old"),
    ];
    let tab = Path::new(r"\\wsl.localhost\NoSuchGsDistro\home\me\proj");
    let open = vec![tab_file_on_host(
        Path::new("/home/me/s/new.jsonl"),
        Some(tab),
    )];
    let resolved = resolved_open_paths(&open, &Backend::Local);
    assert_eq!(
        newest_unopened(&sessions, &open, &resolved, &Backend::Local).map(|s| s.id),
        Some("old".to_string())
    );
    assert_eq!(
        newest_unopened(&sessions, &open, &Default::default(), &Backend::Local).map(|s| s.id),
        Some("old".to_string())
    );
}

/// Deleting a session listed by its WSL share path waits for the open
/// tab in that distro's folder that reports it by its Linux path.
#[gpui::test]
fn an_open_wsl_tab_blocks_deleting_its_session_listed_by_share_path(cx: &mut TestAppContext) {
    let tmp = TempDir::new("delete-wsl-tab");
    let agent = tmp.0.join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    let session = SessionSummary {
        path: PathBuf::from(r"\\wsl.localhost\NoSuchGsDistro\home\me\sessions\a.jsonl"),
        id: "abc".into(),
        cwd: PathBuf::from(r"\\wsl.localhost\NoSuchGsDistro\home\me\proj"),
        name: None,
        first_message: Some("Fix".into()),
        modified_ms: 0,
        message_count: 1,
        truncated: false,
        model: None,
    };
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    // The screen doesn't keep the tab.
    let mut open = None;
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = SessionsView::empty(PathBuf::from("/w"), None, None, window, cx);
        let tab = cx.new(|cx| {
            crate::features::session::SessionView::new(
                PathBuf::from(r"\\wsl.localhost\NoSuchGsDistro\home\me\proj"),
                None,
                window,
                cx,
                false,
            )
        });
        view.open_tabs = vec![super::OpenTab {
            file: PathBuf::from("/home/me/sessions/a.jsonl"),
            session: Some(tab.downgrade()),
        }];
        open = Some(tab);
        view.sessions = vec![session];
        let home = local(&agent);
        view.files_home = Some(SessionHome::new(home.clone(), &home));
        view
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let target = view.target(Row::File(&view.sessions[0]));
            view.ask_delete(&target, "Fix".into(), window, cx);
        })
    });
    cx.run_until_parked();
    let (error, open_in_tab) = cx.update(|_, cx| {
        (
            view.read(cx).error_text().map(str::to_string),
            crate::shared::language::text(cx, "sessions.delete.open_in_tab"),
        )
    });
    assert_eq!(error, Some(format!("\u{201c}Fix\u{201d} {open_in_tab}")));
}

/// The corrupt-snapshot name gate stays conservative. An id that isn't
/// a plain `[A-Za-z0-9_-]{1,128}` name gets a hashed snapshot name, so any
/// unreadable snapshot may be its own and blocks; 128 plain characters is
/// still a plain name (another's unreadable snapshot doesn't block, its own
/// does), 129 is not; the session's own unreadable `<id>.json` always blocks.
#[test]
fn the_corrupt_snapshot_name_gate_stays_conservative() {
    let tmp = TempDir::new("delete-ids");
    let agent = tmp.0.join("agent");
    let feeds = agent.join("desktop").join("sessions");
    let check = |id: &str, snapshot: &str| {
        let _ = std::fs::remove_dir_all(&feeds);
        std::fs::create_dir_all(&feeds).unwrap();
        std::fs::write(feeds.join(snapshot), r#"{"schema":"gentle-shell.desk"#).unwrap();
        let path = write_session(
            &agent.join("sessions").join("--w--"),
            "a.jsonl",
            &[header(id, "/w", "2024-12-03T14:00:00.000Z")],
        );
        let session = read_summary(&path).unwrap();
        assert_eq!(session.id, id);
        delete_blocker(&session, &[], &guarded(local(&agent)), &HERE)
    };
    let unverified = Some(DeleteBlocker::Unverified);
    // Hashed names: any unreadable snapshot may be this session's.
    assert_eq!(check("not plain.id", "0123abcd.json"), unverified);
    assert_eq!(check("with space", "other.json"), unverified);
    let plain = "a".repeat(128);
    let long = "a".repeat(129);
    assert_eq!(check(&plain, "other.json"), None);
    assert_eq!(check(&plain, &format!("{plain}.json")), unverified);
    assert_eq!(check(&long, "other.json"), unverified);
    // This session's own unreadable snapshot blocks; another plain id's doesn't.
    assert_eq!(check("abc", "abc.json"), unverified);
    assert_eq!(check("abc", "abd.json"), None);
    assert_eq!(check("A-b_9", "A-b_9.json"), unverified);
}

/// A file row kept by a WSL distro's store whose recorded folder reads
/// back as a Windows folder (opening on another backend) is refused before
/// any Open is emitted, and the reason names both backends.
#[gpui::test]
fn a_distro_row_that_would_open_on_another_backend_is_refused(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let tmp = TempDir::new("refuse-row");
    let (session, home) = wsl_file_row(&tmp, "NoSuchGsDistroUbuntu", "/mnt/c/work/app");
    assert_eq!(session.cwd, Path::new(r"C:\work\app"));
    let cwd = session.cwd.clone();
    let app = local(&tmp.0.join("app"));
    let (opened, closed, error) =
        open_file_row(cx, session, Some(SessionHome::new(home.clone(), &app)));
    assert!(opened.is_empty(), "an Open event was emitted: {opened:?}");
    let expected = cx.update(|cx| other_backend_error(&home.1, &cwd, cx));
    assert_eq!(closed, 0);
    assert_eq!(error, Some(expected));
}

/// Opening through `open_from_file`'s result (the session and the home
/// `find_session` returned) applies the same refusal.
#[gpui::test]
fn a_distro_session_found_by_id_that_would_open_on_another_backend_is_refused(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let tmp = TempDir::new("refuse-found");
    let (session, home) = wsl_file_row(&tmp, "NoSuchGsDistroUbuntu", "/mnt/c/work/app");
    let cwd = session.cwd.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        SessionsView::empty(PathBuf::from("/w"), None, None, window, cx)
    });
    let (opens, closes, _subscription) = watch_open(&view, cx);
    cx.run_until_parked();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_found(Some((session, home.clone())), cx);
        });
    });
    cx.run_until_parked();
    let opened = opens.borrow().clone();
    assert!(opened.is_empty(), "an Open event was emitted: {opened:?}");
    let error = cx.update(|_, cx| view.read(cx).error_text().map(str::to_string));
    let expected = cx.update(|_, cx| other_backend_error(&home.1, &cwd, cx));
    assert_eq!(*closes.borrow(), 0);
    assert_eq!(error, Some(expected));
}

/// A distro-owned row whose cwd is in that distro's share
/// still opens on it, under either share spelling and any case of the name.
#[gpui::test]
fn a_distro_row_opens_in_its_own_distro_share_whatever_spelling(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let tmp = TempDir::new("open-own-distro");
    let (base, home) = wsl_file_row(&tmp, "NoSuchGsDistroUbuntu", "/home/me/w");
    let app = local(&tmp.0.join("app"));
    for cwd in [
        r"\\wsl.localhost\NoSuchGsDistroUbuntu\home\me\w",
        r"\\wsl$\NoSuchGsDistroUbuntu\home\me\w",
        r"\\wsl.localhost\nosuchgsdistroUBUNTU\home\me\w",
    ] {
        let mut session = base.clone();
        session.cwd = PathBuf::from(cwd);
        let expected = (session.path.clone(), session.cwd.clone());
        let (opened, closed, error) =
            open_file_row(cx, session, Some(SessionHome::new(home.clone(), &app)));
        assert_eq!(opened, vec![expected], "{cwd}");
        assert_eq!(closed, 0, "{cwd}");
        assert_eq!(error, None, "{cwd}");
    }
}

/// A row owned by this computer never blocks its open.
#[gpui::test]
fn a_row_kept_by_this_computer_opens_as_before(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let tmp = TempDir::new("open-local-row");
    let session = SessionSummary {
        path: PathBuf::from(r"C:\Users\me\.gentle-shell\agent\sessions\a.jsonl"),
        id: "abc".into(),
        cwd: PathBuf::from(r"C:\work\app"),
        name: None,
        first_message: Some("Fix".into()),
        modified_ms: 0,
        message_count: 1,
        truncated: false,
        model: None,
    };
    let home = SessionHome::new(local(&tmp.0.join("store")), &local(&tmp.0.join("app")));
    let expected = (session.path.clone(), session.cwd.clone());
    let (opened, closed, error) = open_file_row(cx, session, Some(home));
    assert_eq!(opened, vec![expected]);
    assert_eq!(closed, 0);
    assert_eq!(error, None);
}

/// A row with no known home (store owner unknown) opens as
/// before.
#[gpui::test]
fn a_row_without_a_known_home_opens_as_before(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let session = SessionSummary {
        path: PathBuf::from(r"C:\Users\me\.gentle-shell\agent\sessions\a.jsonl"),
        id: "abc".into(),
        cwd: PathBuf::from(r"C:\work\app"),
        name: None,
        first_message: Some("Fix".into()),
        modified_ms: 0,
        message_count: 1,
        truncated: false,
        model: None,
    };
    let expected = (session.path.clone(), session.cwd.clone());
    let (opened, closed, error) = open_file_row(cx, session, None);
    assert_eq!(opened, vec![expected]);
    assert_eq!(closed, 0);
    assert_eq!(error, None);
}

/// `project_sessions` reports the owner of the store it listed, not the
/// folder's backend. A store owned by a WSL distro lists a session in the
/// workspace's own folder without refusal, while a lossy directory-name
/// collision that reads back as a Windows folder is still owned by the
/// distro and is refused.
#[gpui::test]
fn project_sessions_reports_the_store_owner_for_a_lossy_directory_collision(
    cx: &mut TestAppContext,
) {
    use gentle_core::backend::Backend;

    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let tmp = TempDir::new("project-owner");
    let app_home = tmp.0.join("app-home");
    let distro = "NoSuchGsDistroUbuntu";
    let owner = Backend::Wsl {
        distro: distro.into(),
    };
    let workspace = PathBuf::from(format!(r"\\wsl.localhost\{distro}\mnt\c\work\app"));
    let dir = app_home
        .join("sessions")
        .join(session_dir_name(Path::new("/mnt/c/work/app")));
    write_session(
        &dir,
        "inside.jsonl",
        &[header("inside", "/mnt/c/work/app", "2024-01-01T00:00:00Z")],
    );
    write_session(
        &dir,
        "wrong.jsonl",
        &[header("wrong", "/mnt/c/work-app", "2024-01-02T00:00:00Z")],
    );

    // An app home owned by the distro keeps the store in that home without
    // probing a real distro.
    let app = (app_home, owner.clone());
    let (sessions, backend, store_owner) = project_sessions(&app, &workspace);
    assert_eq!(backend, owner);
    assert_eq!(store_owner, owner);
    // Another backend's folder listing that same store: the owner is still
    // the store's, not the folder's backend.
    let (_, elsewhere, store_owner) = project_sessions(&app, Path::new(r"C:\work\app"));
    assert_ne!(elsewhere, owner);
    assert_eq!(
        store_owner, owner,
        "the store's owner, not the folder's backend"
    );
    let inside = sessions
        .iter()
        .find(|s| s.id == "inside")
        .expect("the session in the workspace folder");
    let wrong = sessions
        .iter()
        .find(|s| s.id == "wrong")
        .expect("the session in the colliding directory");
    assert_eq!(inside.cwd, workspace);
    assert_eq!(wrong.cwd, Path::new(r"C:\work-app"));
    cx.update(|cx| {
        assert_eq!(
            other_backend_refusal(&store_owner, &inside.cwd, cx),
            None,
            "the workspace's own distro keeps its session"
        );
        let reason = other_backend_refusal(&store_owner, &wrong.cwd, cx)
            .expect("a Windows folder would open on another backend");
        assert_eq!(reason, other_backend_error(&store_owner, &wrong.cwd, cx));
    });
}

/// The id check reads the file's header fresh from disk, so a
/// replacement holding another conversation is detected.
#[test]
fn confirmed_file_reports_a_replacement_with_another_session_id() {
    let tmp = TempDir::new("delete-replaced");
    let path = write_session(
        &tmp.0,
        "a.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    assert_eq!(confirmed_file(&path, "abc"), ConfirmedFile::Same);
    let replacement = format!("{}\n", header("xyz", "/w", "2024-12-03T14:00:00.000Z"));
    std::fs::write(&path, &replacement).unwrap();
    assert_eq!(confirmed_file(&path, "abc"), ConfirmedFile::Changed);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);
}

/// A file that exists but no longer reads as a session is changed.
#[test]
fn confirmed_file_reports_a_file_that_is_no_longer_a_session() {
    let tmp = TempDir::new("delete-not-session");
    let path = write_session(
        &tmp.0,
        "a.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    for replacement in [
        "just text\n".to_string(),
        format!("{}\n", r#"{"type":"not-a-session","id":"abc"}"#),
    ] {
        std::fs::write(&path, &replacement).unwrap();
        assert_eq!(confirmed_file(&path, "abc"), ConfirmedFile::Changed);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);
    }
}

/// The same session with one more message appended is the
/// same conversation.
#[test]
fn confirmed_file_keeps_the_same_session_after_appended_messages() {
    let tmp = TempDir::new("delete-appended");
    let head = header("abc", "/w", "2024-12-03T14:00:00.000Z");
    let path = write_session(&tmp.0, "a.jsonl", std::slice::from_ref(&head));
    assert_eq!(confirmed_file(&path, "abc"), ConfirmedFile::Same);
    write_session(&tmp.0, "a.jsonl", &[head, user("u1", "hello", 1)]);
    assert_eq!(confirmed_file(&path, "abc"), ConfirmedFile::Same);
}

/// A file that vanished is left for the trash move to report, as
/// before.
#[test]
fn confirmed_file_reports_a_missing_file_as_missing() {
    let tmp = TempDir::new("delete-missing");
    assert_eq!(
        confirmed_file(&tmp.0.join("gone.jsonl"), "abc"),
        ConfirmedFile::Missing
    );
}

/// The check reads straight from disk, so the summary cache cannot
/// hide a replacement with the same length and modified time.
#[test]
fn confirmed_file_ignores_the_summary_cache_for_a_same_length_and_mtime_replacement() {
    use std::time::Duration;

    let tmp = TempDir::new("delete-cache-hit");
    let path = write_session(
        &tmp.0,
        "a.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let stamp = UNIX_EPOCH + Duration::from_secs(6_000_000);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let cache = FileCache::new(8);
    assert_eq!(cached_summary_in(&cache, &path).unwrap().id, "abc");
    let replacement = format!("{}\n", header("xyz", "/w", "2024-12-03T14:00:00.000Z"));
    assert_eq!(
        replacement.len() as u64,
        std::fs::metadata(&path).unwrap().len()
    );
    std::fs::write(&path, &replacement).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    // The summary cache still answers with the old id at the same stamp.
    assert_eq!(cached_summary_in(&cache, &path).unwrap().id, "abc");
    assert_eq!(confirmed_file(&path, "abc"), ConfirmedFile::Changed);
}

/// A delete confirmed for `abc` refuses when the path has been replaced
/// by another session `xyz`, and leaves the replacement file untouched.
#[test]
fn a_delete_refuses_a_file_replaced_by_another_session() {
    let tmp = TempDir::new("delete-other-session");
    let path = write_session(
        &tmp.0,
        "a.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let session = read_summary(&path).unwrap();
    let replacement = format!("{}\n", header("xyz", "/w", "2024-12-03T14:00:00.000Z"));
    std::fs::write(&path, &replacement).unwrap();
    let home = guarded(local(&tmp.0));
    let result = trash_session(&session, &[], &home, None, &HERE);
    assert!(matches!(result, Err(DeleteError::Changed)), "{result:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);
}

/// A delete refuses when the confirmed file now holds something that
/// is not a session, and leaves it untouched.
#[test]
fn a_delete_refuses_a_file_that_is_no_longer_a_session() {
    let tmp = TempDir::new("delete-not-session-trash");
    let path = write_session(
        &tmp.0,
        "a.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let session = read_summary(&path).unwrap();
    let replacement = "just text\n".to_string();
    std::fs::write(&path, &replacement).unwrap();
    let home = guarded(local(&tmp.0));
    let result = trash_session(&session, &[], &home, None, &HERE);
    assert!(matches!(result, Err(DeleteError::Changed)), "{result:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);
}

/// A path that can't be read now (here a folder stands for it) is not
/// trashed either, and the reason is the read error, never that it holds
/// another conversation.
#[test]
fn a_delete_refuses_a_file_it_cannot_read_with_the_real_error() {
    let tmp = TempDir::new("delete-unreadable");
    let path = write_session(
        &tmp.0,
        "a.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let session = read_summary(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let home = guarded(local(&tmp.0));
    let result = trash_session(&session, &[], &home, None, &HERE);
    assert!(
        matches!(&result, Err(DeleteError::Trash(error)) if !error.is_empty()),
        "{result:?}"
    );
    assert!(path.is_dir(), "nothing was moved");
}

/// The existing guard refusals win over the changed-file
/// check, and leave the replacement untouched.
#[test]
fn existing_delete_guards_win_over_a_replaced_file() {
    let tmp = TempDir::new("delete-guard-replaced");
    let agent = tmp.0.join("agent");
    let path = write_session(
        &agent.join("sessions").join("--w--"),
        "a.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let session = read_summary(&path).unwrap();
    let replacement = format!("{}\n", header("xyz", "/w", "2024-12-03T14:00:00.000Z"));
    std::fs::write(&path, &replacement).unwrap();
    let home = guarded(local(&agent));

    let result = trash_session(&session, std::slice::from_ref(&path), &home, None, &HERE);
    assert!(
        matches!(result, Err(DeleteError::Blocked(DeleteBlocker::OpenInTab))),
        "{result:?}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);

    let feeds = agent.join("desktop").join("sessions");
    std::fs::create_dir_all(&feeds).unwrap();
    std::fs::write(feeds.join("abc.json"), r#"{"schema":"gentle-shell.desk"#).unwrap();
    let result = trash_session(&session, &[], &home, None, &HERE);
    assert!(
        matches!(result, Err(DeleteError::Blocked(DeleteBlocker::Unverified))),
        "{result:?}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);

    std::fs::write(
        feeds.join("abc.json"),
        snapshot_of("abc", std::process::id()),
    )
    .unwrap();
    let result = trash_session(&session, &[], &home, None, &HERE);
    assert!(
        matches!(result, Err(DeleteError::Blocked(DeleteBlocker::Running))),
        "{result:?}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);
}

/// The new refusal names the conversation first, like the other delete
/// refusals, with its own text.
#[gpui::test]
fn a_changed_delete_says_the_file_holds_another_conversation(cx: &mut TestAppContext) {
    use crate::shared::language;
    cx.update(|cx| {
        gpui_kit::init(cx);
        let changed = language::text(cx, "sessions.delete.changed");
        assert!(!changed.is_empty());
        assert_ne!(changed, language::text(cx, "sessions.delete.unverified"));
        assert_eq!(
            changed_refusal("Fix", cx),
            format!("\u{201c}Fix\u{201d} {changed}")
        );
    });
}

/// What `read` says of a named pipe no one writes to, on a thread of its own:
/// one that waits for the writer fails the test instead of holding it.
#[cfg(unix)]
fn of_a_pipe<T: Send + 'static>(read: impl FnOnce(&Path) -> T + Send + 'static) -> T {
    use std::os::unix::ffi::OsStrExt as _;
    let tmp = TempDir::new("pipe");
    let pipe = tmp.0.join("abc.jsonl");
    let name = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
    // SAFETY: `name` is a NUL-terminated path that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let (said, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || said.send(read(&pipe)));
    answer
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("it waits for a writer")
}

/// A session file replaced by a named pipe is no longer that session: the
/// last check of a delete says so without waiting for a writer.
#[cfg(unix)]
#[test]
fn a_delete_never_waits_for_a_pipe_in_its_files_place() {
    let confirmed = of_a_pipe(|pipe| confirmed_file(pipe, "abc"));
    assert_eq!(confirmed, ConfirmedFile::Changed);
}

/// Listing, which a delete by id also searches, passes over a named pipe.
#[cfg(unix)]
#[test]
fn a_pipe_among_the_sessions_is_no_session() {
    let summary = of_a_pipe(|pipe| cached_summary_in(&FileCache::new(8), pipe));
    assert_eq!(summary.map(|summary| summary.id), None);
}

/// A snapshot replaced by a named pipe since it was listed can't be read, and
/// isn't waited for.
#[cfg(unix)]
#[test]
fn a_pipe_in_a_snapshots_place_cannot_be_read() {
    assert!(of_a_pipe(|pipe| super::manage::read_snapshot(pipe).is_err()));
}

/// What [`super::opening`] chose: the blank tab, a new tab, or why neither.
fn opened(choice: Result<super::Opening, String>) -> String {
    match choice {
        Ok(super::Opening::InTab(_)) => "the blank tab".into(),
        Ok(super::Opening::NewTab) => "a new tab".into(),
        Err(why) => why,
    }
}

/// S35: a conversation of a WSL distro's store that no tab shows opens where
/// that distro runs its agent: in the folder's blank tab when that tab runs
/// there (one not launched yet goes by its folder), else in a new tab when
/// one would run there, else nowhere, saying why. A conversation of this
/// computer, or of an unknown store, opens as before.
#[gpui::test]
fn a_conversation_opens_only_where_its_distro_runs_it(cx: &mut TestAppContext) {
    use crate::features::session::SessionView;
    use gentle_core::backend::Backend;

    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let ubuntu = Backend::Wsl {
        distro: "NoSuchGsUbuntu".into(),
    };
    let debian = Backend::Wsl {
        distro: "NoSuchGsDebian".into(),
    };
    let in_ubuntu = PathBuf::from(r"\\wsl.localhost\NoSuchGsUbuntu\home\me\w");
    let in_debian = PathBuf::from(r"\\wsl.localhost\NoSuchGsDebian\home\me\w");
    let windows = PathBuf::from(r"C:\work");
    let (_, cx) = cx.add_window_view(|window, cx| {
        SessionsView::empty(PathBuf::from("/w"), None, None, window, cx)
    });
    cx.update(|window, cx| {
        let mut tab = |folder: &Path, runs_on: Option<Backend>| {
            let tab = cx.new(|cx| SessionView::new(folder.to_path_buf(), None, window, cx, false));
            if let Some(runs_on) = runs_on {
                tab.update(cx, |tab, _| tab.runs_on_for_test(runs_on));
            }
            tab
        };
        let in_ubuntus = tab(&windows, Some(ubuntu.clone()));
        let here_in_ubuntu = tab(&in_ubuntu, Some(Backend::Local));
        let here_in_debian = tab(&in_debian, Some(Backend::Local));
        let unlaunched = tab(&in_ubuntu, None);
        let here = tab(&windows, Some(Backend::Local));
        let refused = |backend: &Backend, cx: &gpui_kit::App| {
            super::backend_refusal(&ubuntu, backend, cx).unwrap()
        };

        // Its distro's tab takes it, though its folder is one of Windows'.
        let choice = super::opening(Some(&ubuntu), Some(in_ubuntus), &windows, cx);
        assert_eq!(opened(choice), "the blank tab");
        let choice = super::opening(Some(&ubuntu), Some(unlaunched), &in_ubuntu, cx);
        assert_eq!(opened(choice), "the blank tab");
        // A tab running elsewhere is passed over for a new one in the distro.
        let choice = super::opening(Some(&ubuntu), Some(here_in_ubuntu), &in_ubuntu, cx);
        assert_eq!(opened(choice), "a new tab");
        // Nowhere to run it: neither that tab nor a new one would.
        let choice = super::opening(Some(&ubuntu), Some(here_in_debian), &in_debian, cx);
        assert_eq!(opened(choice), refused(&debian, cx));
        let choice = super::opening(Some(&ubuntu), None, &in_debian, cx);
        assert_eq!(opened(choice), refused(&debian, cx));
        let choice = super::opening(Some(&ubuntu), None, &in_ubuntu, cx);
        assert_eq!(opened(choice), "a new tab");
        // This computer's conversation, or one of a store not known.
        let choice = super::opening(Some(&Backend::Local), Some(here.clone()), &windows, cx);
        assert_eq!(opened(choice), "the blank tab");
        let choice = super::opening(Some(&Backend::Local), None, &in_debian, cx);
        assert_eq!(opened(choice), "a new tab");
        let choice = super::opening(None, Some(here), &in_debian, cx);
        assert_eq!(opened(choice), "the blank tab");
        assert_eq!(
            opened(super::opening(None, None, &in_debian, cx)),
            "a new tab"
        );
    });
}

/// S35: a conversation a tab already shows comes to the front, never
/// refused, wherever that tab runs: no new tab would be started for it.
#[gpui::test]
fn a_conversation_a_tab_shows_is_never_refused(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let tmp = TempDir::new("shown-row");
    let (session, home) = wsl_file_row(&tmp, "NoSuchGsDistroUbuntu", "/mnt/c/work/app");
    let expected = (session.path.clone(), session.cwd.clone());
    let app = local(&tmp.0.join("app"));
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = SessionsView::empty(PathBuf::from("/w"), None, None, window, cx);
        view.open_tabs = vec![super::OpenTab {
            file: session.path.clone(),
            session: None,
        }];
        view.sessions = vec![session];
        view.files_home = Some(SessionHome::new(home, &app));
        view
    });
    let (opens, closes, _subscription) = watch_open(&view, cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let target = view.target(Row::File(&view.sessions[0]));
            view.open_target(&target, cx);
        });
    });
    cx.run_until_parked();
    let error = cx.update(|_, cx| view.read(cx).error_text().map(str::to_string));
    assert_eq!(error, None);
    assert_eq!(*opens.borrow(), vec![expected]);
    assert_eq!(*closes.borrow(), 0);
}

/// S36: the identity read before a delete reads at most its limit: a file
/// with no header in it, or one long line past it, reads as no session, so
/// the delete is refused instead of reading the whole file. A header within
/// the limit is still found.
#[test]
fn the_identity_read_before_a_delete_stops_at_its_limit() {
    use super::summary::session_id_within;

    let tmp = TempDir::new("identity-limit");
    let garbage = "x".repeat(200);
    let late = tmp.0.join("late.jsonl");
    let head = header("abc", "/w", "2024-12-03T14:00:00.000Z");
    std::fs::write(&late, format!("{garbage}\n{head}\n")).unwrap();
    assert_eq!(session_id_within(&late, 100).unwrap(), None);
    assert_eq!(
        session_id_within(&late, 10_000).unwrap().as_deref(),
        Some("abc")
    );
    let endless = tmp.0.join("endless.jsonl");
    std::fs::write(&endless, &garbage).unwrap();
    assert_eq!(session_id_within(&endless, 100).unwrap(), None);
}

/// S37: a rename through the file names only the conversation it was asked
/// for: a file that now holds another one is left exactly as it is.
#[test]
fn a_rename_through_the_file_leaves_another_conversation_alone() {
    let tmp = TempDir::new("rename-replaced");
    let path = write_session(
        &tmp.0,
        "a.jsonl",
        &[header("abc", "/w", "2024-12-03T14:00:00.000Z")],
    );
    let replacement = format!(
        "{}\n{}\n",
        header("xyz", "/w", "2024-12-03T14:00:00.000Z"),
        user("u1", "someone else's", 1)
    );
    std::fs::write(&path, &replacement).unwrap();
    assert!(matches!(
        append_name(&path, "abc", "Renamed"),
        Err(RenameError::Changed)
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), replacement);
}
