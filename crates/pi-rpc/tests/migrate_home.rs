//! The embedded Gentle Shell's home is filled once from the home the app
//! used before (`pi_rpc::migrate_home`), in temporary folders only: what is
//! copied, what never is, that the old home is left as it was, that it runs
//! once and resumes after an interruption, and that a restored tab's
//! `--session` follows its conversation into the new home.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use pi_rpc::{HomeLayout, migrate_home, migrated_session_in};
use serde_json::{Value, json};

/// A fresh folder of its own under the system temp folder.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "pi-rpc-migrate-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// A self-contained install's homes (`~/.gentle-shell`).
    fn old(&self) -> HomeLayout {
        let home = self.0.join("old").join(".gentle-shell");
        HomeLayout {
            agent: home.join("agent"),
            config: home.join("config").join("gentle-ai"),
            launcher_config: home.join("config.json"),
        }
    }

    /// The embedded Shell's home (`<app data dir>/shell`).
    fn new_home(&self) -> HomeLayout {
        let home = self.0.join("data").join("shell");
        HomeLayout {
            agent: home.join("agent"),
            config: home.join("gentle-ai"),
            launcher_config: home.join("config.json"),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn json_of(path: &Path) -> Value {
    serde_json::from_str(&read(path)).unwrap()
}

/// Node's `realpath` of a home, as `provisioned` keys it.
fn key(dir: &Path) -> String {
    dunce::canonicalize(dir)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

const SESSION: &str = "sessions/--work-app--/2026-12-01T10-00-00_abc.jsonl";

/// A previous home as a user of Gentle Shell has it.
fn populate(old: &HomeLayout) {
    let agent = &old.agent;
    write(&agent.join("auth.json"), r#"{"anthropic":{"key":"old"}}"#);
    write(&agent.join("models.json"), r#"{"providers":{}}"#);
    write(
        &agent.join("settings.json"),
        r#"{"packages":["npm:gentle-engram"]}"#,
    );
    write(&agent.join(SESSION), "{\"type\":\"session\"}\n");
    write(&agent.join("extensions").join("mine.ts"), "export {}");
    write(&agent.join("mcp.json"), r#"{"mcpServers":{}}"#);
    // Re-created by Pi in the new home, never copied.
    write(
        &agent
            .join("npm")
            .join("node_modules")
            .join("x")
            .join("index.js"),
        "",
    );
    write(
        &agent
            .join("git")
            .join("github.com")
            .join("x")
            .join("README"),
        "",
    );
    write(&agent.join("tmp").join("cache"), "");
    write(&agent.join("bin").join("fd"), "");
    write(&agent.join("auth.json.lock"), "");
    write(
        &old.config.join("profiles.json"),
        r#"{"profiles":["mine"]}"#,
    );
    write(
        &old.config.join("permission-mode.json"),
        r#"{"mode":"auto"}"#,
    );
    write(&old.config.join("claude").join("bridge.json"), "{}");
    let provisioned = json!({
        "home": "isolated",
        "startupReleaseCheck": {"latest": "5.1.0"},
        "provisioned": {
            key(agent): {"gentleAi": "1.30.0", "gentlePi": "5.1.0", "at": "2026-11-01T00:00:00Z"}
        }
    });
    write(&old.launcher_config, &provisioned.to_string());
}

/// Every file under `root` with its bytes and modification time.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                stack.push(path);
            } else {
                let modified = entry.metadata().unwrap().modified().unwrap();
                files.insert(path.clone(), (std::fs::read(&path).unwrap(), modified));
            }
        }
    }
    files
}

#[test]
fn copies_each_listed_item_when_missing() {
    let scratch = Scratch::new("copies");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);

    let migration = migrate_home(&old, &new).unwrap();

    assert!(!migration.already_done);
    for item in [
        "auth.json",
        "models.json",
        "settings.json",
        SESSION,
        "extensions/mine.ts",
        "mcp.json",
    ] {
        assert_eq!(
            read(&new.agent.join(item)),
            read(&old.agent.join(item)),
            "{item}"
        );
        assert!(migration.copied.contains(&new.agent.join(item)), "{item}");
    }
    for item in [
        "profiles.json",
        "permission-mode.json",
        "claude/bridge.json",
    ] {
        assert_eq!(
            read(&new.config.join(item)),
            read(&old.config.join(item)),
            "{item}"
        );
    }
    // Installed packages, downloads, caches and locks are Pi's to re-create.
    for skipped in ["npm", "git", "tmp", "bin", "auth.json.lock"] {
        assert!(!new.agent.join(skipped).exists(), "{skipped}");
    }
    // The setup record moves to the new home's key; the home mode doesn't.
    let config = json_of(&new.launcher_config);
    assert_eq!(
        config["provisioned"][key(&new.agent)],
        json!({"gentleAi": "1.30.0", "gentlePi": "5.1.0", "at": "2026-11-01T00:00:00Z"})
    );
    assert!(config.get("home").is_none(), "{config}");
    assert!(config.get("startupReleaseCheck").is_none(), "{config}");
}

#[test]
fn an_older_config_folder_not_yet_adopted_comes_along() {
    let scratch = Scratch::new("legacy");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    // `~/.gentle-shell/gentle-ai`, the folder an older launcher used.
    let legacy = old.agent.parent().unwrap().join("gentle-ai");
    write(&legacy.join("routing.json"), "legacy routing");
    write(&legacy.join("profiles.json"), "legacy profiles");

    migrate_home(&old, &new).unwrap();

    assert_eq!(read(&new.config.join("routing.json")), "legacy routing");
    // The current config folder wins over the older one.
    assert_eq!(
        read(&new.config.join("profiles.json")),
        read(&old.config.join("profiles.json"))
    );

    // Once adopted (`adopt_standalone_config`'s marker), the older folder is
    // history: what the user deleted since doesn't come back.
    let scratch = Scratch::new("legacy-adopted");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let legacy = old.agent.parent().unwrap().join("gentle-ai");
    write(&legacy.join("routing.json"), "legacy routing");
    write(&old.config.join(".adopted-standalone-config"), "copied\n");
    migrate_home(&old, &new).unwrap();
    assert!(!new.config.join("routing.json").exists());
    assert!(!new.config.join(".adopted-standalone-config").exists());
}

#[test]
fn never_overwrites_what_the_new_home_has() {
    let scratch = Scratch::new("keeps");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    write(&new.agent.join("auth.json"), "new auth");
    write(&new.agent.join(SESSION), "new session");
    write(&new.config.join("profiles.json"), "new profiles");
    let mine = json!({
        "provisioned": {key(&new.agent): {"gentleAi": "9.9.9", "gentlePi": "9.9.9", "at": "now"}},
        "other": true
    });
    write(&new.launcher_config, &mine.to_string());

    let migration = migrate_home(&old, &new).unwrap();

    assert_eq!(read(&new.agent.join("auth.json")), "new auth");
    assert_eq!(read(&new.agent.join(SESSION)), "new session");
    assert_eq!(read(&new.config.join("profiles.json")), "new profiles");
    assert_eq!(json_of(&new.launcher_config), mine);
    assert!(!migration.copied.contains(&new.agent.join("auth.json")));
    assert!(!migration.copied.contains(&new.launcher_config));
    // What it lacked still comes.
    assert_eq!(
        read(&new.agent.join("models.json")),
        read(&old.agent.join("models.json"))
    );
}

#[test]
fn adds_the_setup_record_beside_what_the_new_config_has() {
    let scratch = Scratch::new("merge");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    write(
        &new.launcher_config,
        r#"{"startupReleaseCheck":{"latest":"5.2.0"}}"#,
    );

    migrate_home(&old, &new).unwrap();

    let config = json_of(&new.launcher_config);
    assert_eq!(config["startupReleaseCheck"]["latest"], "5.2.0");
    assert_eq!(config["provisioned"][key(&new.agent)]["gentleAi"], "1.30.0");
}

#[test]
fn leaves_the_old_home_untouched() {
    let scratch = Scratch::new("source");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let before = snapshot(&scratch.0.join("old"));

    migrate_home(&old, &new).unwrap();
    migrate_home(&old, &new).unwrap();

    assert_eq!(snapshot(&scratch.0.join("old")), before);
}

#[test]
fn a_second_run_does_nothing() {
    let scratch = Scratch::new("once");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    migrate_home(&old, &new).unwrap();
    // The user deletes a conversation and Gentle Shell edits a file: neither
    // is undone.
    std::fs::remove_file(new.agent.join(SESSION)).unwrap();
    write(&new.agent.join("settings.json"), "edited");
    write(
        &old.agent.join("auth.json"),
        "signed in again in the terminal",
    );
    let before = snapshot(&scratch.0.join("data"));

    let again = migrate_home(&old, &new).unwrap();

    assert!(again.already_done);
    assert!(again.copied.is_empty(), "{:?}", again.copied);
    assert_eq!(snapshot(&scratch.0.join("data")), before);
}

#[test]
fn an_interrupted_run_resumes() {
    let scratch = Scratch::new("resume");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    // What a run stopped half way leaves: some files in place, one cut off
    // while it was written (under its temporary name), no marker.
    write(
        &new.agent.join("auth.json"),
        r#"{"anthropic":{"key":"old"}}"#,
    );
    write(&new.agent.join("models.json.migrating"), r#"{"provi"#);

    let migration = migrate_home(&old, &new).unwrap();

    assert!(!migration.already_done);
    assert_eq!(
        read(&new.agent.join("models.json")),
        read(&old.agent.join("models.json"))
    );
    assert!(!new.agent.join("models.json.migrating").exists());
    assert_eq!(
        read(&new.agent.join(SESSION)),
        read(&old.agent.join(SESSION))
    );
    assert!(!migration.copied.contains(&new.agent.join("auth.json")));
    assert_eq!(
        json_of(&new.launcher_config)["provisioned"][key(&new.agent)]["gentlePi"],
        "5.1.0"
    );
    assert!(migrate_home(&old, &new).unwrap().already_done);
}

#[test]
fn concurrent_runs_copy_each_file_once() {
    let scratch = Scratch::new("concurrent");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    for i in 0..200 {
        write(
            &old.agent.join(format!("sessions/--many--/{i}.jsonl")),
            "{}\n",
        );
    }

    let runs: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| migrate_home(&old, &new).unwrap()))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    assert_eq!(runs.iter().filter(|run| !run.already_done).count(), 1);
    let copied: usize = runs.iter().map(|run| run.copied.len()).sum();
    let first = runs.iter().find(|run| !run.already_done).unwrap();
    assert_eq!(copied, first.copied.len());
    for i in 0..200 {
        assert!(
            new.agent
                .join(format!("sessions/--many--/{i}.jsonl"))
                .is_file()
        );
    }
}

#[test]
fn a_restored_session_resumes_from_the_new_home() {
    let scratch = Scratch::new("session");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let saved = old.agent.join(SESSION);
    // Before the migration there is nothing to follow.
    assert_eq!(migrated_session_in(&new, &saved), saved);

    migrate_home(&old, &new).unwrap();

    assert_eq!(migrated_session_in(&new, &saved), new.agent.join(SESSION));
    // Already the new one, elsewhere, or one the old home got afterwards.
    let moved = new.agent.join(SESSION);
    assert_eq!(migrated_session_in(&new, &moved), moved);
    let elsewhere = scratch.0.join("project").join("session.jsonl");
    assert_eq!(migrated_session_in(&new, &elsewhere), elsewhere);
    let later = old.agent.join("sessions/--work-app--/later.jsonl");
    write(&later, "{}\n");
    assert_eq!(migrated_session_in(&new, &later), later);
}

#[test]
fn a_new_user_gets_nothing_and_no_error() {
    let scratch = Scratch::new("fresh");
    let (old, new) = (scratch.old(), scratch.new_home());

    let migration = migrate_home(&old, &new).unwrap();

    assert!(migration.copied.is_empty(), "{:?}", migration.copied);
    assert!(!new.agent.exists());
    assert!(!new.config.exists());
    assert!(!new.launcher_config.exists());
    assert!(!scratch.0.join("old").exists());
    // And it isn't asked again.
    assert!(migrate_home(&old, &new).unwrap().already_done);
}
