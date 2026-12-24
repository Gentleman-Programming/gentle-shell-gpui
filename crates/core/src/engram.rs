//! Engram's HTTP protocol, pure side: the observation model and decoding API
//! answers. The app does the requests (their paths are
//! `pi_rpc::remote::relay::EngramRead`'s, the same here and on another
//! machine).
//! Also what gentle-engram's session status points at ([`status_target`]).

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Whether `path` is the Engram a self-contained Gentle Shell pins in its
/// `runtime/engram-<stable version>/engram[.exe]` folder. Gentle Shell owns
/// that copy: updating it is Gentle Shell's job, not the app's.
pub fn bundled_runtime_engram(path: &Path) -> bool {
    let mut parts = path.components().rev();
    let Some(file) = parts.next().and_then(|c| c.as_os_str().to_str()) else {
        return false;
    };
    if !file.eq_ignore_ascii_case("engram") && !file.eq_ignore_ascii_case("engram.exe") {
        return false;
    }
    let Some(folder) = parts.next().and_then(|c| c.as_os_str().to_str()) else {
        return false;
    };
    let Some((name, version)) = folder.split_once('-') else {
        return false;
    };
    let matches_dir = |actual: &str, expected: &str| {
        actual == expected || (cfg!(windows) && actual.eq_ignore_ascii_case(expected))
    };
    if !matches_dir(name, "engram") || crate::version::stable_parts(version).is_none() {
        return false;
    }
    parts
        .next()
        .and_then(|c| c.as_os_str().to_str())
        .is_some_and(|dir| matches_dir(dir, "runtime"))
}

/// Screen out scripts and unrelated binaries before probing `version`. Native
/// executable magic and Engram's Go module marker are hints, not proof of origin.
pub fn is_engram_binary(bytes: &[u8]) -> bool {
    const MODULE: &[u8] = b"path\tgithub.com/Gentleman-Programming/engram/";
    let native = matches!(
        bytes,
        [b'M', b'Z', ..] // PE
            | [0x7f, b'E', b'L', b'F', ..]
            // Mach-O, thin and universal, in either byte order.
            | [0xfe, 0xed, 0xfa, 0xce | 0xcf, ..]
            | [0xce | 0xcf, 0xfa, 0xed, 0xfe, ..]
            | [0xca, 0xfe, 0xba, 0xbe | 0xbf, ..]
            | [0xbe | 0xbf, 0xba, 0xfe, 0xca, ..]
    );
    native && bytes.windows(MODULE.len()).any(|window| window == MODULE)
}

/// Whether `path` (canonicalized) is a Homebrew install's Cellar copy: only
/// `brew` may replace it.
pub fn homebrew_cellar(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == "Cellar")
}

/// The existing Engram binaries an update replaces, in order: the app's copy
/// first, then the one on the system PATH, deduplicated. If Gentle Shell
/// pins the app's copy, updating PATH alone would leave the app unchanged.
pub fn update_targets(app: Option<&Path>, system: Option<&Path>) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = Vec::new();
    for path in [app, system].into_iter().flatten() {
        if bundled_runtime_engram(path) {
            break;
        }
        if !targets.iter().any(|target| target == path) {
            targets.push(path.to_path_buf());
        }
    }
    targets
}

/// The endpoint the app asks Engram at, from its environment: `ENGRAM_URL`
/// (trimmed, as the server trims it), else `ENGRAM_PORT` on loopback, else
/// Engram's default port `7437`.
pub fn base_url(engram_url: Option<&str>, engram_port: Option<&str>) -> String {
    if let Some(url) = engram_url
        && !url.trim().is_empty()
    {
        return url.trim().trim_end_matches('/').to_string();
    }
    let port = engram_port
        .filter(|port| port.parse::<u16>().is_ok())
        .unwrap_or("7437");
    format!("http://127.0.0.1:{port}")
}

/// `engram ps` probes exactly this IPv4 address. `localhost` can resolve
/// to a different listener on IPv6, even with the same installation ID.
pub fn loopback_port(base: &str) -> Option<u16> {
    base.strip_prefix("http://127.0.0.1:")?
        .trim_end_matches('/')
        .parse()
        .ok()
}

/// The version a local Engram `/health` answer serves: `{"service":"engram",
/// "version":"3.7.2",…}`. Another service, or an answer without a version,
/// names none.
pub fn health_version(value: &serde_json::Value) -> Option<String> {
    if value.get("service").and_then(serde_json::Value::as_str) != Some("engram") {
        return None;
    }
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_str)?
        .trim();
    (!version.is_empty()).then(|| version.to_string())
}

/// The port of the daemon `engram ps` reports on its "running (pid N) on port
/// P" line. Anything else (nothing running, a listener `engram run -d` doesn't
/// manage) is no managed daemon.
pub fn managed_daemon_port(ps_output: &str) -> Option<u16> {
    let mut running = ps_output
        .lines()
        .filter_map(|line| line.trim().strip_prefix("running (pid "));
    let (pid, port) = running.next()?.split_once(") on port ")?;
    if running.next().is_some() || pid.parse::<u32>().ok()? == 0 {
        return None;
    }
    port.parse::<u16>().ok().filter(|port| *port != 0)
}

/// Comparable Engram version, allowing the server's optional `v` prefix.
pub fn server_version_parts(version: &str) -> Option<[&str; 3]> {
    crate::version::stable_parts(version.strip_prefix('v').unwrap_or(version))
}

/// Only a known older version is eligible for automatic restart.
pub fn server_version_older(served: &str, installed: &str) -> bool {
    match (
        server_version_parts(served),
        server_version_parts(installed),
    ) {
        (Some(served), Some(installed)) => crate::version::is_newer(installed, served),
        _ => false,
    }
}

/// What to do about the local Engram server after its binary was updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerUpdate {
    /// Nothing answers, or it already serves the installed (or a newer)
    /// version.
    Nothing,
    /// An older server that `engram run -d` started on `port`: restart it.
    Restart { port: u16 },
    /// An older server started another way (or not tracked by `ps`): report
    /// it, never kill or restart it.
    Report,
}

/// A version and the installation identity from the same /health response.
#[derive(Debug)]
pub struct ServerHealth {
    pub version: String,
    instance_id: Option<String>,
}

impl ServerHealth {
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        let version = health_version(value)?;
        let instance_id = value
            .get("instance_id")
            .and_then(serde_json::Value::as_str)
            .filter(|_| value["status"] == "ok")
            .map(str::to_owned);
        Some(Self {
            version,
            instance_id,
        })
    }

    /// As in engram_port, `engram instance-id` is exactly 32 hex digits.
    fn is_local(&self, local: Option<&str>) -> bool {
        local.is_some_and(|id| {
            id.len() == 32
                && id.bytes().all(|b| b.is_ascii_hexdigit())
                && self.instance_id.as_deref() == Some(id)
        })
    }

    /// A restart succeeded only if this installation serves the new binary.
    pub fn serves(&self, installed: &str, local: Option<&str>) -> bool {
        self.is_local(local) && self.version.strip_prefix('v').unwrap_or(&self.version) == installed
    }
}

/// `ps` tracks a pidfile, not who answered /health. Require the updated
/// executable's installation ID as well as the managed loopback port.
pub fn server_update(
    health: Option<&ServerHealth>,
    installed: &str,
    managed_port: Option<u16>,
    health_port: Option<u16>,
    local: Option<&str>,
) -> ServerUpdate {
    let Some(health) = health else {
        return ServerUpdate::Nothing;
    };
    if !server_version_older(&health.version, installed) {
        return ServerUpdate::Nothing;
    }
    match managed_port {
        Some(port) if health_port == Some(port) && health.is_local(local) => {
            ServerUpdate::Restart { port }
        }
        _ => ServerUpdate::Report,
    }
}

/// Engram's `store.Observation` (internal/store/store.go), the fields shown here.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Observation {
    pub id: i64,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub content: String,
    pub project: Option<String>,
    #[serde(default)]
    pub scope: String,
    pub topic_key: Option<String>,
    #[serde(default)]
    pub revision_count: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

pub fn parse_observations(value: serde_json::Value) -> Vec<Observation> {
    match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect(),
        _ => Vec::new(),
    }
}

/// One of Engram's projects as `/projects` lists it: its name and how many
/// memories (observations) it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSummary {
    pub name: String,
    pub memories: u64,
}

/// `/projects`' answer (`{"projects":[{"name":…,"observation_count":…}]}`):
/// the projects with a name, most memories first, then by name. A project
/// without a count has none; an answer without the list lists none.
pub fn parse_projects(value: serde_json::Value) -> Vec<ProjectSummary> {
    let mut projects: Vec<ProjectSummary> = value["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|project| {
            let name = project["name"].as_str().filter(|name| !name.is_empty())?;
            Some(ProjectSummary {
                name: name.to_string(),
                memories: project["observation_count"].as_u64().unwrap_or(0),
            })
        })
        .collect();
    projects.sort_by(|a, b| {
        b.memories
            .cmp(&a.memories)
            .then_with(|| a.name.cmp(&b.name))
    });
    projects
}

/// Observations the Memory screen adds per step while browsing with an
/// empty search.
pub const RECENT_PAGE: usize = 60;

/// `/observations/recent` has no offset, so browsing further asks again for
/// the `shown` newest plus one: the extra row only tells whether Engram holds
/// more, and is dropped.
pub fn recent_page(mut items: Vec<Observation>, shown: usize) -> (Vec<Observation>, bool) {
    let more = items.len() > shown;
    items.truncate(shown);
    (items, more)
}

/// Structured sections commonly produced by Engram's `mem_save` format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    What,
    Why,
    Where,
    Learned,
}

impl SectionKind {
    /// The catalog key naming this section ("What").
    pub fn label_key(self) -> &'static str {
        match self {
            Self::What => "memory.section.what",
            Self::Why => "memory.section.why",
            Self::Where => "memory.section.where",
            Self::Learned => "memory.section.learned",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentSection {
    pub kind: SectionKind,
    pub body: String,
}

/// Parses Engram's `What` / `Why` / `Where` / `Learned` sections (with or without
/// `**...**` bold markers). Returns `None` if the content has non-empty text
/// before the first recognized section or contains no recognized sections, so
/// callers can fall back to full Markdown rendering.
pub fn parse_sections(content: &str) -> Option<Vec<ContentSection>> {
    let mut sections: Vec<ContentSection> = Vec::new();
    let mut current: Option<(SectionKind, Vec<&str>)> = None;

    for line in content.lines() {
        if let Some((kind, rest)) = parse_section_header(line) {
            if let Some((prev_kind, prev_lines)) = current.take() {
                push_section(&mut sections, prev_kind, &prev_lines);
            }
            let first = rest.trim();
            let lines = if first.is_empty() {
                Vec::new()
            } else {
                vec![first]
            };
            current = Some((kind, lines));
        } else if let Some((_, ref mut lines)) = current {
            lines.push(line);
        } else if !line.trim().is_empty() {
            return None;
        }
    }

    if let Some((kind, lines)) = current {
        push_section(&mut sections, kind, &lines);
    }

    (!sections.is_empty()).then_some(sections)
}

fn push_section(out: &mut Vec<ContentSection>, kind: SectionKind, lines: &[&str]) {
    let body = lines.join("\n").trim().to_string();
    if !body.is_empty() {
        out.push(ContentSection {
            kind,
            body: separate_topic_labels(body),
        });
    }
}

/// Give bold topic labels their own paragraph in the reader, without changing
/// the stored Markdown. Only direct children of prose paragraphs qualify;
/// lists, quotations, links and code keep their original structure.
fn separate_topic_labels(body: String) -> String {
    use markdown::mdast::Node;

    if !(body.contains("**") || body.contains("__")) || !body.contains(':') {
        return body;
    }
    let Ok(Node::Root(root)) = markdown::to_mdast(&body, &markdown::ParseOptions::gfm()) else {
        return body;
    };
    let mut formatted = String::new();
    let mut copied = 0;
    for block in root.children {
        let Node::Paragraph(paragraph) = block else {
            continue;
        };
        for pair in paragraph.children.windows(2) {
            let [previous, Node::Strong(label)] = pair else {
                continue;
            };
            let (Some(pos), [Node::Text(text)]) = (&label.position, label.children.as_slice())
            else {
                continue;
            };
            let before = &body[copied..pos.start.offset];
            let after = &body[pos.end.offset..];
            let value = if text.value.ends_with(':') {
                Some(after)
            } else {
                after.strip_prefix(':')
            };
            if !matches!(previous, Node::Break(_))
                && before.ends_with(char::is_whitespace)
                && value.is_some_and(|s| s.is_empty() || s.starts_with(char::is_whitespace))
            {
                formatted.push_str(before.trim_end());
                formatted.push_str("\n\n");
                copied = pos.start.offset;
            }
        }
    }
    if copied == 0 {
        return body;
    }
    formatted.push_str(&body[copied..]);
    formatted
}

fn parse_section_header(line: &str) -> Option<(SectionKind, &str)> {
    let trimmed = line.trim_start();
    let (label, rest) = if let Some(after_open) = trimmed.strip_prefix("**") {
        if let Some((inner, after_close)) = after_open.split_once("**:") {
            (inner, after_close)
        } else if let Some((inner, after_close)) = after_open.split_once(":**") {
            (inner, after_close)
        } else {
            return None;
        }
    } else {
        trimmed.split_once(':')?
    };

    let kind = match label.trim().to_ascii_lowercase().as_str() {
        "what" => SectionKind::What,
        "why" => SectionKind::Why,
        "where" => SectionKind::Where,
        "learned" => SectionKind::Learned,
        _ => return None,
    };
    Some((kind, rest))
}

/// What the Memory screen opens on: a project's memories, and one of them
/// selected (its detail shown) when known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryTarget {
    pub project: Option<String>,
    pub observation: Option<i64>,
}

/// gentle-engram's session status (key `engram`, `🧠 <project> · <state>`)
/// as a place in the Memory screen: the project it names (`unknown` is
/// none) and, after a save, update, read or review, that observation.
/// A deleted one or a saved prompt is no observation to show. `None` for
/// any other text, `🧠 memory disabled` included.
pub fn status_target(status: &str) -> Option<MemoryTarget> {
    let (project, state) = status.trim().strip_prefix('🧠')?.split_once(" · ")?;
    let project = project.trim();
    let observation = ["saved #", "updated #", "observation #", "reviewed #"]
        .iter()
        .find_map(|verb| state.trim().strip_prefix("✓ ")?.strip_prefix(verb))
        .and_then(|id| id.parse().ok());
    Some(MemoryTarget {
        project: (!project.is_empty() && project != "unknown").then(|| project.to_string()),
        observation,
    })
}

/// The interface-text key for the state words gentle-engram writes in its
/// status (`ready`, `✓ saved #42`, `✓ 3 results`) and the part the text
/// takes at its `{}` (`42`, `3`; empty for `ready`), for showing the state in
/// the interface language. `None` for a state this does not know: the status
/// is shown as sent.
pub fn state_text(state: &str) -> Option<(&'static str, &str)> {
    let state = state.trim();
    if state == "ready" {
        return Some(("session.activity.memory_state.ready", ""));
    }
    let done = state.strip_prefix("✓ ")?;
    for (verb, key) in [
        ("saved #", "session.activity.memory_state.saved"),
        ("updated #", "session.activity.memory_state.updated"),
        ("observation #", "session.activity.memory_state.observation"),
        ("reviewed #", "session.activity.memory_state.reviewed"),
        ("deleted #", "session.activity.memory_state.deleted"),
        ("prompt #", "session.activity.memory_state.prompt"),
    ] {
        if let Some(id) = done.strip_prefix(verb) {
            return Some((key, id));
        }
    }
    let count = done.strip_suffix(" results")?;
    count
        .parse::<u32>()
        .ok()
        .map(|_| ("session.activity.memory_state.results", count))
}

#[cfg(test)]
mod tests {
    use super::{
        ContentSection, MemoryTarget, ProjectSummary, SectionKind, ServerUpdate, base_url,
        bundled_runtime_engram, health_version, homebrew_cellar, is_engram_binary, loopback_port,
        managed_daemon_port, parse_observations, parse_projects, parse_sections, recent_page,
        server_update, server_version_older, state_text, status_target, update_targets,
    };
    use std::path::{Path, PathBuf};

    /// `/projects` lists each project with its memory count, most memories
    /// first (ties by name); a project without a name is left out, one
    /// without a count has none, and an answer without the list lists none.
    #[test]
    fn projects_parse_most_memories_first() {
        let value = serde_json::json!({"count": 5, "projects": [
            {"name": "shop", "observation_count": 3, "session_count": 1,
             "prompt_count": 2, "directories": ["/w/shop"]},
            {"name": "gentle-ai", "observation_count": 14092},
            {"name": "api", "observation_count": 3},
            {"name": "empty"},
            {"observation_count": 9},
            {"name": "", "observation_count": 9},
        ]});
        let project = |name: &str, memories| ProjectSummary {
            name: name.into(),
            memories,
        };
        assert_eq!(
            parse_projects(value),
            [
                project("gentle-ai", 14092),
                project("api", 3),
                project("shop", 3),
                project("empty", 0),
            ]
        );
        assert!(parse_projects(serde_json::json!({"error": "x"})).is_empty());
        assert!(parse_projects(serde_json::json!([{"name": "shop"}])).is_empty());
    }

    #[test]
    fn known_states_map_to_text_keys_with_what_follows_the_word() {
        assert_eq!(
            state_text("ready"),
            Some(("session.activity.memory_state.ready", ""))
        );
        assert_eq!(
            state_text("✓ saved #42"),
            Some(("session.activity.memory_state.saved", "42"))
        );
        assert_eq!(
            state_text("✓ 3 results"),
            Some(("session.activity.memory_state.results", "3"))
        );
        assert_eq!(
            state_text("✓ saved #"),
            Some(("session.activity.memory_state.saved", ""))
        );
        assert_eq!(state_text("starting"), None);
    }

    /// Each state word has its text in both languages, and English text
    /// rebuilds the state exactly as gentle-engram sent it.
    #[test]
    fn state_texts_exist_in_both_languages_and_english_is_the_original() {
        let catalog = crate::locale::Catalog::builtin();
        for state in [
            "ready",
            "✓ saved #42",
            "✓ updated #7",
            "✓ observation #3",
            "✓ reviewed #9",
            "✓ deleted #4",
            "✓ prompt #5",
            "✓ 3 results",
        ] {
            let (key, part) = state_text(state).expect(state);
            assert_eq!(
                catalog.lookup("en", key).unwrap().replace("{}", part),
                state
            );
            assert_ne!(catalog.lookup("es", key), None, "{key}");
        }
        assert_eq!(
            catalog.lookup("es", state_text("ready").unwrap().0),
            Some("listo")
        );
        assert_eq!(state_text("✓ many results"), None);
    }

    #[test]
    fn observations_and_search_results_parse() {
        // `/search` returns SearchResult = Observation + rank, flattened.
        let value = serde_json::json!([
            {"id": 7, "sync_id": "s", "session_id": "x", "type": "decision", "title": "Use GPUI", "content": "Because…",
             "project": "gentle-shell-gpui", "scope": "project", "topic_key": "arch/ui", "revision_count": 2,
             "duplicate_count": 0, "created_at": "2026-11-06T10:00:00Z", "updated_at": "2026-11-06T10:05:00Z", "rank": -1.5},
            {"unexpected": true}
        ]);
        let items = parse_observations(value);
        assert_eq!(items.len(), 1);
        assert_eq!(
            (
                items[0].id,
                items[0].kind.as_str(),
                items[0].topic_key.as_deref()
            ),
            (7, "decision", Some("arch/ui"))
        );
        assert!(parse_observations(serde_json::json!({"error": "x"})).is_empty());
    }

    #[test]
    fn a_recent_page_shows_what_was_asked_and_knows_if_more_remain() {
        let rows = |n: i64| -> Vec<_> {
            parse_observations(serde_json::Value::Array(
                (1..=n).map(|id| serde_json::json!({ "id": id })).collect(),
            ))
        };
        let ids = |(items, more): (Vec<super::Observation>, bool)| {
            (items.iter().map(|o| o.id).collect::<Vec<_>>(), more)
        };
        // The probe row past the page is not shown, and says there's more.
        assert_eq!(ids(recent_page(rows(3), 2)), (vec![1, 2], true));
        // Exactly a page, or less, is the end.
        assert_eq!(ids(recent_page(rows(2), 2)), (vec![1, 2], false));
        assert_eq!(ids(recent_page(rows(1), 2)), (vec![1], false));
    }

    #[test]
    fn engram_status_points_at_its_project_and_observation() {
        let target = |project: Option<&str>, observation| {
            Some(MemoryTarget {
                project: project.map(str::to_string),
                observation,
            })
        };
        assert_eq!(
            status_target("🧠 gentle-shell-gpui · ✓ saved #42"),
            target(Some("gentle-shell-gpui"), Some(42))
        );
        assert_eq!(
            status_target("🧠 app · ✓ updated #7"),
            target(Some("app"), Some(7))
        );
        assert_eq!(
            status_target("🧠 app · ✓ observation #3"),
            target(Some("app"), Some(3))
        );
        assert_eq!(
            status_target("🧠 app · ✓ reviewed #9"),
            target(Some("app"), Some(9))
        );
        // Gone or not an observation: the project's memories.
        assert_eq!(
            status_target("🧠 app · ✓ deleted #4"),
            target(Some("app"), None)
        );
        assert_eq!(
            status_target("🧠 app · ✓ prompt #5"),
            target(Some("app"), None)
        );
        assert_eq!(
            status_target("🧠 app · ✓ 3 results"),
            target(Some("app"), None)
        );
        assert_eq!(status_target("🧠 app · ready"), target(Some("app"), None));
        assert_eq!(status_target("🧠 app · save…"), target(Some("app"), None));
        assert_eq!(status_target("🧠 unknown · offline"), target(None, None));
        assert_eq!(status_target("🧠 memory disabled"), None);
        assert_eq!(status_target("server ready"), None);
    }

    /// Each section's label is named in both languages, and English keeps
    /// the word it showed before (the header Engram's format writes).
    #[test]
    fn section_labels_exist_in_both_languages_and_english_is_the_original() {
        let catalog = crate::locale::Catalog::builtin();
        for (kind, label) in [
            (SectionKind::What, "What"),
            (SectionKind::Why, "Why"),
            (SectionKind::Where, "Where"),
            (SectionKind::Learned, "Learned"),
        ] {
            assert_eq!(catalog.lookup("en", kind.label_key()), Some(label));
            assert_ne!(
                catalog.lookup("es", kind.label_key()),
                None,
                "{}",
                kind.label_key()
            );
        }
        assert_eq!(
            catalog.lookup("es", SectionKind::What.label_key()),
            Some("Qué")
        );
    }

    #[test]
    fn structured_sections_parse_bold_and_plain_headers() {
        let input = "\
**What**: Fixed N+1 query in UserList.
**Why**: N+1 caused 200ms overhead
on every page load.
**Where:** internal/repo/user_list.go
Learned: preload() avoids the N+1.";

        let sections = parse_sections(input).expect("should parse structured sections");
        assert_eq!(
            sections,
            vec![
                ContentSection {
                    kind: SectionKind::What,
                    body: "Fixed N+1 query in UserList.".to_string(),
                },
                ContentSection {
                    kind: SectionKind::Why,
                    body: "N+1 caused 200ms overhead\non every page load.".to_string(),
                },
                ContentSection {
                    kind: SectionKind::Where,
                    body: "internal/repo/user_list.go".to_string(),
                },
                ContentSection {
                    kind: SectionKind::Learned,
                    body: "preload() avoids the N+1.".to_string(),
                },
            ]
        );
    }

    #[test]
    fn memory_detail_separates_topic_labels_but_preserves_other_markdown() {
        let body = "Intro with **ordinary emphasis**. **Decisions:** Keep it.\n**Fact-check**: Verified.\n\n- Keep **Note:** in a list.\n\n`**Example:**` stays code.\n\n```md\nText **Example:** literal.\n```";
        let sections = parse_sections(&format!("**Why:** {body}")).unwrap();
        assert_eq!(
            sections[0].body,
            "Intro with **ordinary emphasis**.\n\n**Decisions:** Keep it.\n\n**Fact-check**: Verified.\n\n- Keep **Note:** in a list.\n\n`**Example:**` stays code.\n\n```md\nText **Example:** literal.\n```"
        );
    }

    /// The Engram a self-contained Gentle Shell pins lives in
    /// `runtime/engram-<stable version>/engram[.exe]`; anything else is not
    /// managed by Gentle Shell.
    #[test]
    fn bundled_runtime_engrams_are_the_ones_gentle_shell_pins() {
        let runtime = |version: &str, file: &str| {
            Path::new("gentle-shell")
                .join("runtime")
                .join(format!("engram-{version}"))
                .join(file)
        };
        for path in [
            runtime("3.7.2", "engram"),
            runtime("3.8.0", "engram.exe"),
            runtime("3.8.0", "Engram.exe"),
            runtime("3.8.0", "ENGRAM.EXE"),
        ] {
            assert!(bundled_runtime_engram(&path), "{}", path.display());
        }
        for path in [
            PathBuf::from("gentle-shell").join("bin").join("engram"),
            runtime("dev", "engram"),
            runtime("3.7", "engram"),
            runtime("3.7.2-beta.1", "engram"),
            runtime("3.7.2", "other"),
            Path::new("gentle-shell")
                .join("runtime")
                .join("engram-3.7.2")
                .join("nested")
                .join("engram"),
        ] {
            assert!(!bundled_runtime_engram(&path), "{}", path.display());
        }
    }

    /// Only Engram's own build (its Go build info names its module) may be
    /// replaced: never a shim, wrapper script or launcher in front of it.
    #[test]
    fn is_engram_binary_needs_engrams_build_info() {
        assert!(is_engram_binary(
            b"MZ...path\tgithub.com/Gentleman-Programming/engram/v3/cmd/engram\n..."
        ));
        assert!(!is_engram_binary(
            b"#!/bin/sh\nexec ~/.asdf/shims/engram \"$@\"\n"
        ));
        assert!(!is_engram_binary(
            b"@\"%~dp0\\..\\apps\\engram\\engram.exe\" %*\r\n"
        ));
        assert!(!is_engram_binary(b"MZ...path\tgithub.com/other/tool\n..."));
    }

    #[test]
    fn is_engram_binary_requires_a_native_header() {
        let module = b"path\tgithub.com/Gentleman-Programming/engram/v3/cmd/engram\n";
        for header in [b"MZ..", b"\x7fELF", b"\xcf\xfa\xed\xfe"] {
            assert!(is_engram_binary(&[header.as_slice(), module].concat()));
        }
        assert!(!is_engram_binary(module));
        assert!(!is_engram_binary(
            b"#!/bin/sh\n# path\tgithub.com/Gentleman-Programming/engram/v3/cmd/engram\necho engram 3.6.2\n"
        ));
    }

    /// A Homebrew install resolves into its Cellar; only `brew` may replace it.
    #[test]
    fn homebrew_cellar_is_only_the_cellar_copy() {
        assert!(homebrew_cellar(Path::new(
            "/opt/homebrew/Cellar/engram/3.7.2/bin/engram"
        )));
        assert!(!homebrew_cellar(Path::new("/opt/homebrew/bin/engram")));
        assert!(!homebrew_cellar(Path::new("/home/me/.local/bin/engram")));
    }

    /// The update targets are the app's Engram first, then the system one,
    /// deduplicated.
    #[test]
    fn update_targets_keeps_distinct_real_engrams_app_first() {
        let app = Path::new("/app/toolchain/bin/engram");
        let system = Path::new("/home/me/.local/bin/engram");
        assert!(update_targets(None, None).is_empty());
        assert_eq!(update_targets(Some(app), Some(app)), [app.to_path_buf()]);
        assert_eq!(
            update_targets(Some(app), Some(system)),
            [app.to_path_buf(), system.to_path_buf()]
        );
    }

    #[test]
    fn update_targets_stops_when_the_app_uses_bundled_engram() {
        let bundled = Path::new("/opt/gentle-shell/runtime/engram-3.7.2/engram");
        let standalone = Path::new("/home/me/.local/bin/engram");
        assert_eq!(
            update_targets(Some(standalone), Some(bundled)),
            [standalone.to_path_buf()]
        );
        assert!(update_targets(Some(bundled), Some(standalone)).is_empty());
        assert!(update_targets(Some(bundled), None).is_empty());
        assert!(update_targets(Some(bundled), Some(bundled)).is_empty());
    }

    #[test]
    fn freeform_markdown_falls_back_to_none() {
        assert_eq!(
            parse_sections("## Goal\nWorking on memory view\n\n- item 1"),
            None
        );
        assert_eq!(parse_sections("Intro line\n**What**: something"), None);
        assert_eq!(parse_sections("   \n  "), None);
    }

    /// A local Engram `/health` answer names the version it serves; another
    /// service, or an answer without one, names none.
    #[test]
    fn health_version_reads_only_engram_answers() {
        assert_eq!(
            health_version(&serde_json::json!({
                "status": "ok", "service": "engram", "version": "3.7.2",
                "instance_id": "0123456789abcdef0123456789abcdef"
            })),
            Some("3.7.2".to_string())
        );
        assert_eq!(
            health_version(&serde_json::json!({"service": "engram", "version": "v3.7.2"})),
            Some("v3.7.2".to_string())
        );
        assert_eq!(
            health_version(&serde_json::json!({"service": "other", "version": "3.7.2"})),
            None
        );
        assert_eq!(
            health_version(&serde_json::json!({"version": "3.7.2"})),
            None,
            "another service that omits its name is not Engram either"
        );
        assert_eq!(
            health_version(&serde_json::json!({"service": "engram", "status": "starting"})),
            None
        );
        assert_eq!(
            health_version(&serde_json::json!({"service": "engram", "version": "  "})),
            None
        );
    }

    /// `engram ps` tracks a pidfile daemon with its "running (pid N) on port
    /// P" line; anything else (nothing running, a listener started another way)
    /// is no daemon `engram run -d` manages.
    #[test]
    fn managed_daemon_port_reads_only_the_ps_running_line() {
        assert_eq!(
            managed_daemon_port("running (pid 4321) on port 7437\n"),
            Some(7437)
        );
        assert_eq!(
            managed_daemon_port(
                "engram ps\nrunning (pid 99) on port 7438\nversion skew: cli 3.7.2, server 3.6.2\n"
            ),
            Some(7438)
        );
        for other in [
            "",
            "not running\n",
            "a listener answers on port 7437, not started by `engram run -d`\n",
            "running (pid x) on port 7437\n",
            "running (pid 12) on port 99999\n",
            "not running (pid 12) on port 7437\n",
            "running (pid 0) on port 7437\n",
            "running (pid 12) on port 0\n",
            "running (pid 12) on port 7437junk\n",
            "running (pid 12) on port 7437\nrunning (pid 42) on port 7438\n",
            "running (pid 12) on port\n",
        ] {
            assert_eq!(managed_daemon_port(other), None, "{other:?}");
        }
    }

    const HERE: &str = "0123456789abcdef0123456789abcdef";
    const OTHER: &str = "abcdef0123456789abcdef0123456789";

    fn health(version: &str, id: Option<&str>) -> super::ServerHealth {
        super::ServerHealth::from_json(&serde_json::json!({
            "status": "ok", "service": "engram", "version": version, "instance_id": id
        }))
        .unwrap()
    }

    #[test]
    fn server_update_restarts_only_the_daemon_that_answered() {
        let older = health("3.6.2", Some(HERE));
        let update =
            |managed, endpoint| server_update(Some(&older), "3.7.2", managed, endpoint, Some(HERE));
        let port = Some(7437);
        assert_eq!(update(port, port), ServerUpdate::Restart { port: 7437 });
        for (managed, endpoint) in [(None, port), (port, None), (port, Some(7500))] {
            assert_eq!(update(managed, endpoint), ServerUpdate::Report);
        }
        // A loopback port can be shared between installations (e.g. WSL).
        for (local, served) in [
            (None, None),
            (None, Some(HERE)),
            (Some(HERE), None),
            (Some(HERE), Some(OTHER)),
            (Some("invalid"), Some("invalid")),
        ] {
            let server = health("3.6.2", served);
            assert_eq!(
                server_update(Some(&server), "3.7.2", port, port, local),
                ServerUpdate::Report
            );
        }
    }

    #[test]
    fn engram_restart_must_serve_the_installed_version_from_the_same_instance() {
        let verified = |version, id| health(version, id).serves("3.7.2", Some(HERE));
        assert!(verified("v3.7.2", Some(HERE)));
        assert!(!verified("3.6.2", Some(HERE)));
        assert!(!verified("3.7.2", Some(OTHER)));
        assert!(!verified("3.7.2", None));
    }

    /// Only an endpoint on this computer names the port a local daemon
    /// listens on.
    #[test]
    fn loopback_port_reads_only_a_local_endpoint() {
        assert_eq!(loopback_port("http://127.0.0.1:7437"), Some(7437));
        // `engram ps` confirms the IPv4 listener, not a same-port IPv6 server.
        assert_eq!(loopback_port("http://localhost:7500/"), None);
        assert_eq!(loopback_port("http://[::1]:7437"), None);
        assert_eq!(loopback_port("http://other-host:7437"), None);
        assert_eq!(loopback_port("https://127.0.0.1:7437"), None);
        assert_eq!(loopback_port("http://127.0.0.1"), None);
        assert_eq!(loopback_port("http://127.0.0.1:7437/proxy"), None);
    }

    /// Versions it can't compare are never older, so nothing restarts.
    #[test]
    fn server_version_older_ignores_what_it_cannot_compare() {
        assert!(!server_version_older("3.6.2-rc1", "3.7.2"));
        assert!(!server_version_older("", "3.7.2"));
        assert!(!server_version_older("3.6", "3.7.2"));
    }

    #[test]
    fn server_update_restarts_only_an_older_managed_daemon() {
        assert!(!server_version_older("3.7.2", "3.7.2"));
        assert!(!server_version_older("3.10.0", "3.9.0"));
        assert!(!server_version_older("dev", "3.7.2"));
        assert!(server_version_older("3.6.2", "3.7.2"));
        assert!(server_version_older("v3.6.2", "3.7.2"));
        assert!(server_version_older("3.9.0", "3.10.0"));
        for server in [None, Some("3.7.2"), Some("3.7.3"), Some("dev")] {
            let answer = server.map(|version| health(version, Some(HERE)));
            assert_eq!(
                server_update(answer.as_ref(), "3.7.2", Some(7437), Some(7437), Some(HERE)),
                ServerUpdate::Nothing
            );
        }
    }

    /// The endpoint the app asks follows `ENGRAM_URL`, else `ENGRAM_PORT` on
    /// loopback, else Engram's default port, trimmed as the server trims it.
    #[test]
    fn base_url_reads_engram_url_else_loopback_port() {
        assert_eq!(
            base_url(Some(" http://127.0.0.1:7500/ "), Some("7438")),
            "http://127.0.0.1:7500"
        );
        assert_eq!(base_url(None, Some("7438")), "http://127.0.0.1:7438");
        assert_eq!(
            base_url(Some("   "), Some("not a port")),
            "http://127.0.0.1:7437"
        );
        assert_eq!(base_url(None, None), "http://127.0.0.1:7437");
    }
}
