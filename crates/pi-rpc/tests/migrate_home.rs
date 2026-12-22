//! The embedded Gentle Shell's home is filled once from the home the app
//! used before (`pi_rpc::migrate_home`), in temporary folders only: what is
//! copied, what never is, that the old home is left as it was, that it runs
//! once and resumes after an interruption, and that a restored tab's
//! `--session` follows its conversation into the new home.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use pi_rpc::{
    HomeLayout, migrate_home, migrate_home_within, migrated_from, migrated_session_from,
    migrated_session_in, migrated_set_up,
};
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
        // A test that stopped before giving a frozen folder its bits back
        // still leaves nothing behind.
        #[cfg(unix)]
        owner_access(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Give `dir` and every folder under it its owner's access, never through
/// a link.
#[cfg(unix)]
fn owner_access(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        owner_access(&entry.path());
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

fn append(path: &Path, text: &str) {
    use std::io::Write;
    let mut file = std::fs::File::options().append(true).open(path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

/// A tab resumed from the old home while another process was still copying
/// it (a start that gave up waiting) added turns its copy lacks: the next
/// resume brings the complete ones over, as long as the copy is how the old
/// conversation began; a copy that went its own way is left alone.
#[test]
fn a_restored_session_catches_up_with_turns_added_to_the_old_copy() {
    let scratch = Scratch::new("catch-up");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    migrate_home(&old, &new).unwrap();
    let (saved, copy) = (old.agent.join(SESSION), new.agent.join(SESSION));
    // Two turns, and a third still being written.
    append(&saved, "{\"turn\":2}\n{\"turn\":3}\n{\"tur");

    assert_eq!(migrated_session_in(&new, &saved), copy);

    assert_eq!(
        read(&copy),
        "{\"type\":\"session\"}\n{\"turn\":2}\n{\"turn\":3}\n"
    );
    // Its permission bits are the copy's own, untouched.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o600)).unwrap();
        append(&saved, "n\":3.5}\n");
        migrated_session_in(&new, &saved);
        let mode = copy.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(read(&copy).ends_with("{\"turn\":3.5}\n"), "{}", read(&copy));
    }

    // The new home's copy got a turn of its own: never touched again.
    append(&copy, "{\"turn\":\"new\"}\n");
    append(&saved, "{\"turn\":\"old\"}\n");
    let diverged = read(&copy);
    assert_eq!(migrated_session_in(&new, &saved), copy);
    assert_eq!(read(&copy), diverged);
}

/// Folders keep the source's permission bits: a private `sessions/` (0700)
/// isn't opened to the group by the umask, and a read-only folder's files
/// still come before it turns read-only. A folder the new home already had
/// keeps its own.
#[cfg(unix)]
#[test]
fn folders_keep_their_permission_bits() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    let set = |path: &Path, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
    };
    let scratch = Scratch::new("modes");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    write(&old.agent.join("prompts/frozen/base.md"), "base");
    write(&new.config.join("mine.json"), "{}");
    set(&new.config, 0o755);
    set(&old.agent.join("sessions/--work-app--"), 0o700);
    set(&old.agent.join("sessions"), 0o700);
    set(&old.agent, 0o700);
    set(&old.config, 0o700);
    set(&old.agent.join("prompts/frozen"), 0o500);

    migrate_home(&old, &new).unwrap();

    for private in ["", "sessions", "sessions/--work-app--"] {
        let dir = new.agent.join(private);
        assert_eq!(mode(&dir) & 0o077, 0, "{}", dir.display());
        assert_eq!(mode(&dir), 0o700, "{}", dir.display());
    }
    assert_eq!(mode(&new.agent.join("prompts/frozen")), 0o500);
    assert_eq!(read(&new.agent.join("prompts/frozen/base.md")), "base");
    assert_eq!(mode(&new.config), 0o755);
    // Writable again, so the scratch folder can go.
    set(&old.agent.join("prompts/frozen"), 0o700);
    set(&new.agent.join("prompts/frozen"), 0o700);
}

/// A folder whose copy had a failure under it doesn't take the source's
/// permission bits (a read-only one would refuse the retry): it stays
/// writable by its owner only, and a later start copies what failed into
/// it.
#[cfg(unix)]
#[test]
fn a_folder_with_a_failure_stays_writable_for_the_retry() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    let set = |path: &Path, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
    };
    let scratch = Scratch::new("modes-failed");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let frozen = old.agent.join("prompts").join("frozen");
    write(&frozen.join("base.md"), "base");
    let locked = frozen.join("locked.md");
    write(&locked, "locked");
    if !unreadable(&locked) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    set(&frozen, 0o500);
    let copy = new.agent.join("prompts").join("frozen");

    set(&old.agent.join("prompts"), 0o750);
    set(&old.agent, 0o710);

    let first = migrate_home(&old, &new).unwrap();
    let first_mode = mode(&copy);
    let first_parents = (mode(&new.agent.join("prompts")), mode(&new.agent));
    set(&locked, 0o600);
    let again = migrate_home(&old, &new).unwrap();
    // R3-005: once everything under them is in, they get the source's.
    let final_mode = mode(&copy);
    let final_parents = (mode(&new.agent.join("prompts")), mode(&new.agent));
    // Writable again, so the scratch folder can go.
    set(&frozen, 0o700);
    set(&copy, 0o700);

    assert!(first.failed.iter().any(|(path, _)| path == &locked));
    assert_eq!(first_mode, 0o700);
    assert_eq!(first_parents, (0o700, 0o700));
    assert_eq!(final_mode, 0o500);
    assert_eq!(final_parents, (0o750, 0o710));
    // Nothing left to retry: they keep it.
    let third = migrate_home(&old, &new).unwrap();
    assert!(third.copied.is_empty(), "{:?}", third.copied);
    assert_eq!(
        (mode(&new.agent.join("prompts")), mode(&new.agent)),
        (0o750, 0o710)
    );
    assert!(again.failed.is_empty(), "{:?}", again.failed);
    assert_eq!(read(&copy.join("locked.md")), "locked");
    assert_eq!(read(&copy.join("base.md")), "base");
}

/// What the copy leaves out on purpose is listed in the marker and the
/// result, like a failure: a named pipe (or socket) an extension left
/// behind, and a folder deeper than the copy goes.
#[cfg(unix)]
#[test]
fn pipes_and_too_deep_folders_are_recorded() {
    let scratch = Scratch::new("skipped");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let pipe = old.agent.join("extensions/daemon.fifo");
    std::fs::create_dir_all(pipe.parent().unwrap()).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(made.success());
    let mut deep = old.agent.join("extensions/deep");
    for i in 0..40 {
        deep.push(format!("{i}"));
    }
    write(&deep.join("leaf.md"), "leaf");

    let migration = migrate_home(&old, &new).unwrap();

    assert!(
        new.agent
            .join("extensions/daemon.fifo")
            .symlink_metadata()
            .is_err()
    );
    assert!(
        migration.skipped.iter().any(|(path, _)| path == &pipe),
        "{:?}",
        migration.skipped
    );
    let cut = migration
        .skipped
        .iter()
        .find(|(path, _)| path.starts_with(old.agent.join("extensions/deep")))
        .unwrap_or_else(|| panic!("{:?}", migration.skipped));
    assert!(deep.starts_with(&cut.0));
    assert!(migration.failed.is_empty(), "{:?}", migration.failed);
    let skipped = marker(&new)["skipped"].to_string();
    assert!(skipped.contains("daemon.fifo"), "{skipped}");
    assert!(skipped.contains("deep"), "{skipped}");
    // Not retried, and still listed after a later start.
    let again = migrate_home(&old, &new).unwrap();
    assert!(again.skipped.is_empty(), "{:?}", again.skipped);
    assert!(marker(&new)["skipped"].to_string().contains("daemon.fifo"));
}

/// Setup tells a migrated home (set up by the previous install) from a new
/// one by the home it came from.
#[test]
fn the_home_it_came_from_is_known_once_migrated() {
    let scratch = Scratch::new("came-from");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    assert_eq!(migrated_from(&new), None);

    migrate_home(&old, &new).unwrap();

    assert_eq!(migrated_from(&new), Some(old.agent.clone()));
    // Recorded then: the old home may go away later.
    std::fs::remove_dir_all(&old.agent).unwrap();
    assert!(migrated_set_up(&new));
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

/// The marker a finished migration leaves beside the new launcher config.
fn marker(new: &HomeLayout) -> Value {
    json_of(
        &new.launcher_config
            .parent()
            .unwrap()
            .join("migrated-from.json"),
    )
}

#[test]
fn lock_and_temporary_names_are_skipped_only_at_the_agent_dirs_top() {
    let scratch = Scratch::new("lock-names");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    // An extension's own files that happen to end like a lock or a temp file.
    write(&old.agent.join("extensions/pkg/yarn.lock"), "lockfile v1");
    write(&old.agent.join("extensions/pkg/fixture.tmp"), "fixture");
    write(&old.config.join("claude/state.lock"), "config lock");

    migrate_home(&old, &new).unwrap();

    assert_eq!(
        read(&new.agent.join("extensions/pkg/yarn.lock")),
        "lockfile v1"
    );
    assert_eq!(
        read(&new.agent.join("extensions/pkg/fixture.tmp")),
        "fixture"
    );
    assert_eq!(read(&new.config.join("claude/state.lock")), "config lock");
    assert!(!new.agent.join("auth.json.lock").exists());
}

#[cfg(unix)]
#[test]
fn links_are_recreated_as_links_never_followed() {
    use std::os::unix::fs::symlink;
    let scratch = Scratch::new("links");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    // A skill developed in a working repository, linked into the home.
    let repo = scratch.0.join("repo");
    write(&repo.join("SKILL.md"), "skill");
    write(&repo.join("node_modules/dep/index.js"), "dep");
    write(&repo.join(".git/HEAD"), "ref: refs/heads/main");
    std::fs::create_dir_all(old.agent.join("skills")).unwrap();
    symlink(&repo, old.agent.join("skills/mine")).unwrap();
    // Relative links: one inside the home, one leaving it.
    write(&old.agent.join("prompts/base.md"), "base");
    symlink("base.md", old.agent.join("prompts/alias.md")).unwrap();
    symlink("../../../../repo", old.agent.join("prompts/repo")).unwrap();

    let migration = migrate_home(&old, &new).unwrap();

    let linked = new.agent.join("skills/mine");
    assert!(linked.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read_link(&linked).unwrap(), repo);
    for inside in ["SKILL.md", "index.js", "HEAD"] {
        assert!(
            !migration.copied.iter().any(|p| p.ends_with(inside)),
            "{inside} was copied: {:?}",
            migration.copied
        );
    }
    // Inside the home: still relative, so it names the copy.
    let alias = new.agent.join("prompts/alias.md");
    assert_eq!(
        std::fs::read_link(&alias).unwrap(),
        PathBuf::from("base.md")
    );
    assert_eq!(read(&alias), "base");
    // Leaving the home: the place it named, so it still resolves there.
    let outside = std::fs::read_link(new.agent.join("prompts/repo")).unwrap();
    assert!(outside.is_absolute(), "{}", outside.display());
    assert_eq!(read(&outside.join("SKILL.md")), "skill");
    // The source is left alone.
    assert_eq!(
        std::fs::read_link(old.agent.join("skills/mine")).unwrap(),
        repo
    );
}

#[cfg(unix)]
#[test]
fn a_link_loop_ends_without_duplicates() {
    use std::os::unix::fs::symlink;
    let scratch = Scratch::new("loop");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    write(&old.agent.join("extensions/a/index.ts"), "a");
    symlink("..", old.agent.join("extensions/a/up")).unwrap();

    let migration = migrate_home(&old, &new).unwrap();

    assert_eq!(
        migration
            .copied
            .iter()
            .filter(|p| p.ends_with("index.ts"))
            .count(),
        1,
        "{:?}",
        migration.copied
    );
    assert_eq!(read(&new.agent.join("extensions/a/index.ts")), "a");
    let up = new.agent.join("extensions/a/up");
    assert_eq!(std::fs::read_link(&up).unwrap(), PathBuf::from(".."));
}

/// A file the migration cannot read: `chmod 000`, which root reads anyway.
#[cfg(unix)]
fn unreadable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::read(path).is_err()
}

#[cfg(unix)]
#[test]
fn an_unreadable_file_is_recorded_and_the_rest_still_comes() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("unreadable");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let locked = old.agent.join("sessions/--work-app--/locked.jsonl");
    write(&locked, "{}\n");
    if !unreadable(&locked) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }

    let migration = migrate_home(&old, &new).unwrap();

    let dest = new.agent.join("sessions/--work-app--/locked.jsonl");
    assert!(!dest.exists());
    assert!(
        migration.failed.iter().any(|(path, _)| path == &locked),
        "{:?}",
        migration.failed
    );
    // Everything else: the other files, the config folder, the setup record
    // and the marker, which lists what failed.
    assert_eq!(
        read(&new.agent.join(SESSION)),
        read(&old.agent.join(SESSION))
    );
    assert_eq!(
        read(&new.config.join("profiles.json")),
        read(&old.config.join("profiles.json"))
    );
    assert_eq!(
        json_of(&new.launcher_config)["provisioned"][key(&new.agent)]["gentlePi"],
        "5.1.0"
    );
    let failed = marker(&new)["failed"].to_string();
    assert!(failed.contains("locked.jsonl"), "{failed}");
    // No temporary file left behind.
    assert!(
        !new.agent
            .join("sessions/--work-app--/locked.jsonl.migrating")
            .exists()
    );

    // Readable again (the lock or the antivirus let go): a restored tab
    // doesn't retry it, it resumes the old copy.
    std::fs::remove_file(new.agent.join("models.json")).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(migrated_session_from(&old, &new, &locked), locked);
    assert!(!dest.exists());
    // A later start retries what failed, and only that: what the user
    // deleted stays deleted.
    let again = migrate_home(&old, &new).unwrap();
    assert!(again.already_done);
    assert_eq!(again.copied, vec![dest.clone()]);
    assert!(again.failed.is_empty(), "{:?}", again.failed);
    assert_eq!(read(&dest), "{}\n");
    assert!(!new.agent.join("models.json").exists());
    assert_eq!(marker(&new)["failed"], json!([]));
    assert_eq!(migrated_session_from(&old, &new, &locked), dest);
    // Nothing left to retry.
    let third = migrate_home(&old, &new).unwrap();
    assert!(third.already_done);
    assert!(third.copied.is_empty(), "{:?}", third.copied);
}

/// Retried at the next starts until it copies, its source is gone, or five
/// starts in all tried it.
#[cfg(unix)]
#[test]
fn a_failed_copy_is_retried_a_bounded_number_of_times() {
    let scratch = Scratch::new("retry-bound");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let locked = old.agent.join("sessions/--work-app--/locked.jsonl");
    write(&locked, "{}\n");
    let gone = old.agent.join("sessions/--work-app--/gone.jsonl");
    write(&gone, "{}\n");
    if !unreadable(&locked) || !unreadable(&gone) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    let first = migrate_home(&old, &new).unwrap();
    assert_eq!(first.failed.len(), 2, "{:?}", first.failed);
    // One of them is deleted from the old home: no longer retried.
    std::fs::remove_file(&gone).unwrap();

    let retries: Vec<_> = (0..8).map(|_| migrate_home(&old, &new).unwrap()).collect();

    let failing: Vec<usize> = retries.iter().map(|run| run.failed.len()).collect();
    assert_eq!(failing, [1, 1, 1, 1, 0, 0, 0, 0]);
    assert!(retries.iter().all(|run| run.already_done));
    let failed = marker(&new)["failed"].clone();
    assert_eq!(failed.as_array().unwrap().len(), 1, "{failed}");
    assert!(
        failed[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("locked.jsonl")
    );
    assert_eq!(failed[0]["attempts"], 5);
    assert!(!new.agent.join("sessions/--work-app--/gone.jsonl").exists());
}

/// Another process holding the migration's lock (held here, for as long as
/// the test says) makes a start wait a bounded time, and only once: after a
/// start gave up, the restored tabs resume the old copies at once.
#[test]
fn a_held_lock_is_waited_for_a_bounded_time_and_once() {
    use std::time::{Duration, Instant};
    let scratch = Scratch::new("lock-wait");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let home = new.launcher_config.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&home).unwrap();
    let held = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join(".migration.lock"))
        .unwrap();
    held.lock().unwrap();

    let started = Instant::now();
    let error = migrate_home_within(&old, &new, Duration::from_millis(300))
        .expect_err("should give up while the lock is held");
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!home.join("migrated-from.json").exists());
    assert!(!new.agent.join("models.json").exists());

    // Each restored tab after that (which would wait 10 s) resumes the old
    // copy without waiting again.
    let saved = old.agent.join(SESSION);
    for _ in 0..3 {
        let started = Instant::now();
        assert_eq!(migrated_session_from(&old, &new, &saved), saved);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    // Once released, the next start migrates, and the tabs follow.
    held.unlock().unwrap();
    let migration = migrate_home_within(&old, &new, Duration::from_millis(300)).unwrap();
    assert!(!migration.already_done);
    assert!(new.agent.join("models.json").is_file());
    assert_eq!(
        migrated_session_from(&old, &new, &saved),
        new.agent.join(SESSION)
    );
    drop(held);
}

/// A restored tab resolves its `--session` only once the home was filled,
/// whoever started the migration and whenever.
#[test]
fn a_restored_session_waits_for_the_migration() {
    let scratch = Scratch::new("session-order");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let saved = old.agent.join(SESSION);

    // Nothing migrated yet: resolving it migrates first.
    assert_eq!(
        migrated_session_from(&old, &new, &saved),
        new.agent.join(SESSION)
    );

    // A migration still running elsewhere (its lock held, released well
    // within the wait): resolving waits for it, then opens the copy. The
    // lock is held by hand so the wait doesn't depend on how fast this
    // machine copies files.
    let scratch = Scratch::new("session-order-busy");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let home = new.launcher_config.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&home).unwrap();
    let held = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join(".migration.lock"))
        .unwrap();
    held.lock().unwrap();
    let saved = old.agent.join(SESSION);
    let resolved = std::thread::scope(|scope| {
        let resolving = scope.spawn(|| migrated_session_from(&old, &new, &saved));
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(!resolving.is_finished(), "resolved without waiting");
        held.unlock().unwrap();
        resolving.join().unwrap()
    });
    assert_eq!(resolved, new.agent.join(SESSION));
}

/// The failures of the marker's `failed` whose path ends with `name`.
#[cfg(unix)]
fn failed_named(new: &HomeLayout, name: &str) -> Vec<Value> {
    marker(new)["failed"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["path"].as_str().unwrap().ends_with(name))
        .cloned()
        .collect()
}

/// The config folder's, the older config folder's and the setup record's
/// failures are retried at a later start, each with its own rules, like the
/// agent dir's.
#[cfg(unix)]
#[test]
fn config_legacy_and_setup_failures_are_retried() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("retry-trees");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let profile = old.config.join("profiles").join("work.json");
    write(&profile, "work");
    let legacy = old.agent.parent().unwrap().join("gentle-ai");
    let routing = legacy.join("routing.json");
    write(&routing, "legacy routing");
    // The new launcher config can't be read (a folder where it goes): the
    // setup record fails.
    std::fs::create_dir_all(&new.launcher_config).unwrap();
    if !unreadable(&profile) || !unreadable(&routing) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }

    let first = migrate_home(&old, &new).unwrap();
    let failed: Vec<&PathBuf> = first.failed.iter().map(|(path, _)| path).collect();
    assert!(failed.contains(&&profile), "{failed:?}");
    assert!(failed.contains(&&routing), "{failed:?}");
    assert!(failed.contains(&&old.launcher_config), "{failed:?}");
    for (name, tree) in [
        ("work.json", "config"),
        ("routing.json", "legacy"),
        ("config.json", "provisioned"),
    ] {
        let entries = failed_named(&new, name);
        assert_eq!(entries.len(), 1, "{name}: {}", marker(&new));
        assert_eq!(entries[0]["tree"], tree, "{name}");
    }

    for path in [&profile, &routing] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    std::fs::remove_dir(&new.launcher_config).unwrap();
    let again = migrate_home(&old, &new).unwrap();
    assert!(again.already_done);
    assert!(again.failed.is_empty(), "{:?}", again.failed);
    assert_eq!(read(&new.config.join("profiles").join("work.json")), "work");
    assert_eq!(read(&new.config.join("routing.json")), "legacy routing");
    assert_eq!(
        json_of(&new.launcher_config)["provisioned"][key(&new.agent)]["gentlePi"],
        "5.1.0"
    );
    assert_eq!(marker(&new)["failed"], json!([]));
}

/// A previous launcher config that exists but can't be read is a failure
/// (recorded and retried), not a home without a setup record.
#[cfg(unix)]
#[test]
fn an_unreadable_setup_record_is_recorded() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("unreadable-record");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    if !unreadable(&old.launcher_config) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    let first = migrate_home(&old, &new).unwrap();
    assert!(
        first
            .failed
            .iter()
            .any(|(path, _)| path == &old.launcher_config),
        "{:?}",
        first.failed
    );
    std::fs::set_permissions(&old.launcher_config, std::fs::Permissions::from_mode(0o600)).unwrap();
    let again = migrate_home(&old, &new).unwrap();
    assert!(again.failed.is_empty(), "{:?}", again.failed);
    assert_eq!(
        json_of(&new.launcher_config)["provisioned"][key(&new.agent)]["gentlePi"],
        "5.1.0"
    );
}

/// A retry never drops a failure silently: a folder that failed, where the
/// new home now has a file, is reported as left out; a failure the marker
/// can't map back to its tree (its path outside it, or no older config
/// folder to take it from) stays in the marker and is no longer retried.
#[cfg(unix)]
#[test]
fn a_failure_a_retry_cannot_redo_is_kept_or_reported() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("retry-kept");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let folder = old.agent.join("sessions").join("--locked--");
    write(&folder.join("a.jsonl"), "{}\n");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&folder).is_ok() {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    let first = migrate_home(&old, &new).unwrap();
    assert!(
        first.failed.iter().any(|(path, _)| path == &folder),
        "{:?}",
        first.failed
    );
    // The user (or Pi) put a file where the folder goes.
    let dest = new.agent.join("sessions").join("--locked--");
    write(&dest, "mine");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Two more failures the marker can't map back: an agent path recorded
    // under the config tree, and an older config folder's failure in a
    // marker whose agent dir has no parent.
    let path = new.launcher_config.with_file_name("migrated-from.json");
    let mut text = marker(&new);
    let outside = old.agent.join("models.json");
    text["failed"].as_array_mut().unwrap().push(json!({
        "path": outside.to_string_lossy(), "error": "x", "tree": "config", "attempts": 1
    }));
    std::fs::write(&path, text.to_string()).unwrap();

    let again = migrate_home(&old, &new).unwrap();
    assert!(again.already_done);
    assert_eq!(read(&dest), "mine");
    assert!(
        again.skipped.iter().any(|(path, _)| path == &folder),
        "{:?}",
        again.skipped
    );
    assert!(
        failed_named(&new, "--locked--").is_empty(),
        "{}",
        marker(&new)
    );
    assert!(marker(&new)["skipped"].to_string().contains("--locked--"));
    let kept = failed_named(&new, "models.json");
    assert_eq!(kept.len(), 1, "{}", marker(&new));
    assert_eq!(kept[0]["attempts"], 5, "no longer retried");
    // Nothing left to retry: the next start does nothing.
    let third = migrate_home(&old, &new).unwrap();
    assert!(third.already_done && third.copied.is_empty() && third.skipped.is_empty());
    assert_eq!(failed_named(&new, "models.json").len(), 1);

    let legacy = old.agent.parent().unwrap().join("gentle-ai").join("x.json");
    write(&legacy, "{}");
    let mut text = marker(&new);
    text["agent"] = json!("/");
    text["failed"] = json!([{
        "path": legacy.to_string_lossy(),
        "error": "x", "tree": "legacy", "attempts": 1
    }]);
    std::fs::write(&path, text.to_string()).unwrap();
    migrate_home(&old, &new).unwrap();
    assert_eq!(failed_named(&new, "x.json").len(), 1, "{}", marker(&new));
}

/// Rewrite the marker with `edit`.
fn edit_marker(new: &HomeLayout, edit: impl FnOnce(&mut Value)) {
    let mut text = marker(new);
    edit(&mut text);
    std::fs::write(
        new.launcher_config.with_file_name("migrated-from.json"),
        text.to_string(),
    )
    .unwrap();
}

/// R3-004: a marker written before `setUp` was recorded (older builds) gets
/// it at a later start, from the old home while it can still be read; with
/// the old home gone it stays unknown, which reads as not set up.
#[test]
fn a_marker_without_set_up_gets_it_at_a_later_start() {
    let scratch = Scratch::new("set-up-absent");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    migrate_home(&old, &new).unwrap();
    edit_marker(&new, |m| {
        m.as_object_mut().unwrap().remove("setUp");
    });
    assert!(!migrated_set_up(&new));

    let again = migrate_home(&old, &new).unwrap();

    assert!(again.already_done);
    assert!(again.copied.is_empty(), "{:?}", again.copied);
    assert_eq!(marker(&new)["setUp"], true);
    assert!(migrated_set_up(&new));

    // The old home gone: nothing to read it from.
    edit_marker(&new, |m| {
        m.as_object_mut().unwrap().remove("setUp");
    });
    std::fs::remove_dir_all(old.agent.parent().unwrap()).unwrap();
    assert!(migrate_home(&old, &new).unwrap().already_done);
    assert!(!migrated_set_up(&new));
}

/// R4-001: a first run that couldn't read the old settings (and found no
/// setup record) doesn't know whether that home was set up: a later start
/// that retries what failed reads it again.
#[cfg(unix)]
#[test]
fn an_unreadable_source_settings_is_read_again_for_set_up() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("set-up-unreadable");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    // A `--link` setup: no record, only gentle-engram in the settings.
    write(&old.launcher_config, "{}");
    let settings = old.agent.join("settings.json");
    if !unreadable(&settings) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }

    migrate_home(&old, &new).unwrap();
    assert_eq!(marker(&new)["setUp"], Value::Null);
    assert!(!migrated_set_up(&new));

    std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o600)).unwrap();
    let again = migrate_home(&old, &new).unwrap();

    assert!(again.failed.is_empty(), "{:?}", again.failed);
    assert_eq!(marker(&new)["setUp"], true);
    assert!(migrated_set_up(&new));
}

/// Once read, it is what that home was then: a later start that retries
/// some other failure keeps it, whatever the old home became.
#[cfg(unix)]
#[test]
fn a_set_up_read_once_is_kept() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("set-up-kept");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    write(&old.launcher_config, "{}");
    write(&old.agent.join("settings.json"), "{}");
    let locked = old.agent.join("sessions/--work-app--/locked.jsonl");
    write(&locked, "{}\n");
    if !unreadable(&locked) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }

    migrate_home(&old, &new).unwrap();
    assert_eq!(marker(&new)["setUp"], false);

    // Set up since (by the user's own Gentle Shell): not this copy's.
    write(
        &old.agent.join("settings.json"),
        r#"{"packages":["npm:gentle-engram"]}"#,
    );
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
    let again = migrate_home(&old, &new).unwrap();

    assert_eq!(again.copied.len(), 1, "{:?}", again.copied);
    assert_eq!(marker(&new)["setUp"], false);
    assert!(!migrated_set_up(&new));
}

/// The older config folder never takes the place of a current config file
/// whose copy failed: it waits for that retry, and the rest of it comes.
#[cfg(unix)]
#[test]
fn a_current_config_that_failed_wins_over_the_older_one_at_the_retry() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("legacy-precedence");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let legacy = old.agent.parent().unwrap().join("gentle-ai");
    write(&legacy.join("profiles.json"), "legacy profiles");
    write(&legacy.join("routing.json"), "legacy routing");
    let current = old.config.join("profiles.json");
    if !unreadable(&current) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }

    migrate_home(&old, &new).unwrap();

    assert!(!new.config.join("profiles.json").exists());
    assert_eq!(read(&new.config.join("routing.json")), "legacy routing");

    std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o600)).unwrap();
    let again = migrate_home(&old, &new).unwrap();

    assert!(again.failed.is_empty(), "{:?}", again.failed);
    assert_eq!(
        read(&new.config.join("profiles.json")),
        r#"{"profiles":["mine"]}"#
    );
    assert_eq!(marker(&new)["failed"], json!([]));
}

/// An old home that can't be reached (its folder's permissions) is a
/// failure the next start retries, not a home that isn't there.
#[cfg(unix)]
#[test]
fn an_old_home_that_cannot_be_reached_is_retried() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("unreachable-root");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let parent = old.agent.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
    if old.agent.metadata().is_ok() {
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }

    let first = migrate_home(&old, &new);
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    let first = first.unwrap();
    assert!(
        first.failed.iter().any(|(path, _)| path == &old.agent),
        "{:?}",
        first.failed
    );

    let again = migrate_home(&old, &new).unwrap();

    assert!(again.already_done);
    assert_eq!(
        read(&new.agent.join("auth.json")),
        read(&old.agent.join("auth.json"))
    );
    assert_eq!(
        read(&new.agent.join(SESSION)),
        read(&old.agent.join(SESSION))
    );
}

/// A name that isn't UTF-8 (Linux allows it) is retried under its own
/// name, not the marker's readable spelling of it.
#[cfg(target_os = "linux")]
#[test]
fn a_failed_name_that_is_not_utf8_is_retried() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("not-utf8");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9.jsonl");
    let locked = old.agent.join("sessions/--work-app--").join(name);
    std::fs::write(&locked, "{}\n").unwrap();
    if !unreadable(&locked) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    let first = migrate_home(&old, &new).unwrap();
    assert!(first.failed.iter().any(|(path, _)| path == &locked));

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
    let again = migrate_home(&old, &new).unwrap();

    let dest = new.agent.join("sessions/--work-app--").join(name);
    assert_eq!(again.copied, vec![dest.clone()]);
    assert_eq!(read(&dest), "{}\n");
    assert_eq!(marker(&new)["failed"], json!([]));
}

/// A retry never writes through a folder of the new home that became a
/// link since: what it would copy there is left out (recorded).
#[cfg(unix)]
#[test]
fn a_retry_never_writes_through_a_folder_replaced_by_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("retry-linked-parent");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let locked = old.agent.join("sessions/--work-app--/locked.jsonl");
    write(&locked, "{}\n");
    if !unreadable(&locked) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    migrate_home(&old, &new).unwrap();
    let outside = scratch.0.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let folder = new.agent.join("sessions/--work-app--");
    std::fs::remove_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(&outside, &folder).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();

    let again = migrate_home(&old, &new).unwrap();

    assert!(!outside.join("locked.jsonl").exists());
    assert!(again.copied.is_empty(), "{:?}", again.copied);
    assert!(
        again.skipped.iter().any(|(path, _)| path == &locked),
        "{:?}",
        again.skipped
    );
}

/// A new home's agent folder the user moved elsewhere and replaced with a
/// link to it: the migration goes through that link, as for a folder.
#[cfg(unix)]
#[test]
fn a_destination_folder_replaced_by_a_link_is_migrated_through_it() {
    let scratch = Scratch::new("linked-root");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let moved = scratch.0.join("moved-agent");
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::create_dir_all(new.agent.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&moved, &new.agent).unwrap();

    let migration = migrate_home(&old, &new).unwrap();

    for item in ["auth.json", "settings.json", SESSION, "extensions/mine.ts"] {
        assert_eq!(
            read(&moved.join(item)),
            read(&old.agent.join(item)),
            "{item}"
        );
    }
    assert!(new.agent.symlink_metadata().unwrap().is_symlink());
    assert!(migration.skipped.is_empty(), "{:?}", migration.skipped);
    assert!(migration.failed.is_empty(), "{:?}", migration.failed);
    let marker = marker(&new);
    assert_eq!(marker["skipped"], json!([]), "{marker}");
    assert_eq!(marker["failed"], json!([]), "{marker}");
}

/// A failure under a linked destination folder is retried through the
/// link, and the folder kept private for it gets the source's bits then.
#[cfg(unix)]
#[test]
fn a_retry_goes_through_a_destination_folder_replaced_by_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("retry-linked-root");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let locked = old.agent.join("sessions/--work-app--/locked.jsonl");
    write(&locked, "{}\n");
    if !unreadable(&locked) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    let source = old.agent.join("sessions/--work-app--");
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o750)).unwrap();
    let moved = scratch.0.join("moved-agent");
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::create_dir_all(new.agent.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&moved, &new.agent).unwrap();
    let first = migrate_home(&old, &new).unwrap();
    assert!(
        first.failed.iter().any(|(path, _)| path == &locked),
        "{:?}",
        first.failed
    );
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();

    let again = migrate_home(&old, &new).unwrap();

    let folder = moved.join("sessions/--work-app--");
    assert_eq!(read(&folder.join("locked.jsonl")), "{}\n");
    assert!(again.skipped.is_empty(), "{:?}", again.skipped);
    assert!(again.failed.is_empty(), "{:?}", again.failed);
    let mode = folder.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o750);
}

/// A link a cut-off run left under a file's temporary name is never
/// written through: the file it names stays as it was.
#[cfg(unix)]
#[test]
fn a_temporary_link_a_cut_off_run_left_is_never_written_through() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("stale-partial-link");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let locked = old.agent.join("sessions/--work-app--/locked.jsonl");
    write(&locked, "{\"turn\":1}\n");
    if !unreadable(&locked) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    migrate_home(&old, &new).unwrap();
    let victim = scratch.0.join("victim.txt");
    write(&victim, "untouched");
    let folder = new.agent.join("sessions/--work-app--");
    std::os::unix::fs::symlink(&victim, folder.join("locked.jsonl.migrating")).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();

    migrate_home(&old, &new).unwrap();

    assert_eq!(read(&victim), "untouched");
    assert_eq!(read(&folder.join("locked.jsonl")), "{\"turn\":1}\n");
}

/// A copy that can't be brought up to date (it can't be written) isn't
/// resumed short of the turns the old file has: that resume opens the old
/// file, and a later one, once it can, the completed copy.
#[cfg(unix)]
#[test]
fn a_copy_that_cannot_catch_up_resumes_the_old_file() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("catch-up-fails");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    migrate_home(&old, &new).unwrap();
    let (saved, copy) = (old.agent.join(SESSION), new.agent.join(SESSION));
    append(&saved, "{\"turn\":2}\n");
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o400)).unwrap();
    if std::fs::File::options().append(true).open(&copy).is_ok() {
        eprintln!("skipped: running as root, chmod 400 is writable");
        return;
    }

    assert_eq!(migrated_session_in(&new, &saved), saved);

    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(migrated_session_in(&new, &saved), copy);
    assert_eq!(read(&copy), "{\"type\":\"session\"}\n{\"turn\":2}\n");
}

/// CodeRabbit r2: a previous home whose path isn't UTF-8 (Linux allows it)
/// is retried from that home, not from the marker's readable spelling of
/// it, where nothing is found.
#[cfg(target_os = "linux")]
#[test]
fn a_home_whose_path_is_not_utf8_is_retried() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("home-not-utf8");
    let home = scratch
        .0
        .join(std::ffi::OsStr::from_bytes(b"caf\xe9"))
        .join(".gentle-shell");
    let old = HomeLayout {
        agent: home.join("agent"),
        config: home.join("config").join("gentle-ai"),
        launcher_config: home.join("config.json"),
    };
    let new = scratch.new_home();
    populate(&old);
    let locked = old.agent.join("sessions/--work-app--/locked.jsonl");
    write(&locked, "{}\n");
    if !unreadable(&locked) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    migrate_home(&old, &new).unwrap();
    assert_eq!(migrated_from(&new), Some(old.agent.clone()));
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();

    let again = migrate_home(&old, &new).unwrap();

    let dest = new.agent.join("sessions/--work-app--/locked.jsonl");
    assert_eq!(again.copied, vec![dest.clone()]);
    assert_eq!(read(&dest), "{}\n");
    assert_eq!(marker(&new)["failed"], json!([]));
}

/// CodeRabbit r2: an old agent folder that is a link (the user moved it)
/// and couldn't be reached at the first start is retried as the first
/// start copies it, its entries into a folder of the new home, never as a
/// link from the new home back to the old one.
#[cfg(unix)]
#[test]
fn an_unreachable_linked_old_home_is_retried_as_a_folder() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("linked-root-retry");
    let new = scratch.new_home();
    let real = scratch.0.join("moved").join("agent");
    let old = scratch.old();
    populate(&HomeLayout {
        agent: real.clone(),
        ..old.clone()
    });
    let parent = old.agent.parent().unwrap().to_path_buf();
    std::os::unix::fs::symlink(&real, &old.agent).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
    if old.agent.metadata().is_ok() {
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    let first = migrate_home(&old, &new);
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        first
            .unwrap()
            .failed
            .iter()
            .any(|(path, _)| path == &old.agent)
    );
    // Pi started in the new home meanwhile: its agent folder is there.
    std::fs::create_dir_all(&new.agent).unwrap();

    migrate_home(&old, &new).unwrap();

    assert!(
        new.agent.symlink_metadata().unwrap().is_dir(),
        "the new agent folder is a folder of its own"
    );
    assert_eq!(
        read(&new.agent.join("auth.json")),
        read(&real.join("auth.json"))
    );
    assert_eq!(read(&new.agent.join(SESSION)), read(&real.join(SESSION)));
}

/// CodeRabbit r2: a conversation's copy the user replaced with a link (to
/// a backup) is never appended to through it.
#[cfg(unix)]
#[test]
fn a_linked_copy_is_never_caught_up_through() {
    let scratch = Scratch::new("catch-up-linked");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    migrate_home(&old, &new).unwrap();
    let (saved, copy) = (old.agent.join(SESSION), new.agent.join(SESSION));
    let backup = scratch.0.join("backup.jsonl");
    std::fs::write(&backup, read(&copy)).unwrap();
    std::fs::remove_file(&copy).unwrap();
    std::os::unix::fs::symlink(&backup, &copy).unwrap();
    append(&saved, "{\"turn\":2}\n");

    migrated_session_in(&new, &saved);

    assert_eq!(read(&backup), "{\"type\":\"session\"}\n");
}

/// CodeRabbit r2: an older config folder's entry whose name differs only in
/// case from a current one that failed waits for it too (on a volume that
/// ignores case they are one file there).
#[cfg(unix)]
#[test]
fn an_older_entry_named_like_a_failed_current_one_but_for_case_waits() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("legacy-case");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let legacy = old.agent.parent().unwrap().join("gentle-ai");
    write(&legacy.join("profiles.json"), "legacy profiles");
    std::fs::remove_file(old.config.join("profiles.json")).unwrap();
    let current = old.config.join("Profiles.json");
    write(&current, "current profiles");
    if !unreadable(&current) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }

    migrate_home(&old, &new).unwrap();

    assert!(!new.config.join("profiles.json").exists());
    std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o600)).unwrap();
    migrate_home(&old, &new).unwrap();
    assert_eq!(read(&new.config.join("Profiles.json")), "current profiles");
}

/// Architecture finding (CodeRabbit r2): a retry reads only inside the old
/// home: a folder on the way to an entry that failed, replaced since by a
/// link to somewhere else, is never read through.
#[cfg(unix)]
#[test]
fn a_retry_never_reads_through_an_old_folder_replaced_by_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("retry-linked-source");
    let (old, new) = (scratch.old(), scratch.new_home());
    populate(&old);
    let folder = old.agent.join("sessions/--work-app--");
    let locked = folder.join("locked.jsonl");
    write(&locked, "{}\n");
    if !unreadable(&locked) {
        eprintln!("skipped: running as root, chmod 000 is readable");
        return;
    }
    migrate_home(&old, &new).unwrap();
    let outside = scratch.0.join("outside");
    write(&outside.join("locked.jsonl"), "outside");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::rename(&folder, scratch.0.join("kept")).unwrap();
    std::os::unix::fs::symlink(&outside, &folder).unwrap();

    let again = migrate_home(&old, &new).unwrap();

    assert!(
        !new.agent
            .join("sessions/--work-app--/locked.jsonl")
            .exists()
    );
    assert!(again.copied.is_empty(), "{:?}", again.copied);
}
