//! The prompts a scope lists, drained from the store as the extension
//! drains it (`store.ts`): the folder's files, or for the global scope
//! every folder's files with the old global seed and its carry files
//! last; each by its newest prompt, then its age; each prompt once;
//! never a hidden one; at most a thousand. `hidden.json` decides first:
//! while it cannot be trusted, nothing is listed.

use std::collections::HashSet;
use std::path::Path;

use gentle_core::prompt_history::{
    drain,
    picker::{PromptRecord, Source},
    selector::Scope,
};

use super::{
    init, policy, roots,
    store::{self, Hidden},
};

/// The most a scope lists, as the extension's drain.
const LIMIT: usize = 1000;

/// What a drain answers.
#[derive(Debug, PartialEq)]
pub enum Loaded {
    /// The prompts, newest first.
    Prompts(Vec<PromptRecord>),
    /// `hidden.json` cannot be trusted: nothing is listed until it is
    /// restored or removed.
    Blocked,
}

/// The prompts of `scope` for the folder `cwd`, where the backend's
/// extension keeps them. Reads files: keep it off the UI thread.
pub(super) fn drain(scope: Scope, cwd: &Path) -> Loaded {
    let stores = roots::stores();
    let stores: Vec<_> = stores
        .roots()
        .iter()
        .map(|roots| (roots.store.as_path(), roots.agent.as_path()))
        .collect();
    drain_stores(&stores, scope, cwd)
}

/// The same over one store of its own (the tests' entry point; the panel
/// always drains both stores).
#[cfg(test)]
pub(super) fn drain_from(root: &Path, agent: &Path, scope: Scope, cwd: &Path) -> Loaded {
    drain_stores(&[(root, agent)], scope, cwd)
}

/// The same over every store (its folder and its agent folder), merged:
/// a prompt both hold is listed once with its newer copy, the newest
/// first whichever store holds it. A hide list nobody can trust in any
/// store blocks the listing, as it does for one.
pub(super) fn drain_stores(stores: &[(&Path, &Path)], scope: Scope, cwd: &Path) -> Loaded {
    let mut hidden = HashSet::new();
    for (root, _) in stores {
        let Hidden::Trusted(keys) = store::read_hidden(root) else {
            return Loaded::Blocked;
        };
        hidden.extend(keys);
    }
    // What the extension does before a selector's first drain, for each
    // store: the legacy stores move once, and the folder gets its seed
    // from that store's own sessions.
    for (root, agent) in stores {
        init::before_capture(root, cwd, agent);
    }
    let files = match scope {
        Scope::Project => store::in_drain_order(
            stores
                .iter()
                .flat_map(|(root, _)| store::list_files(&store::project_dir(root, cwd)))
                .collect(),
        ),
        Scope::Global => {
            store::global_files(&stores.iter().map(|(root, _)| *root).collect::<Vec<_>>())
        }
    };
    let entries = drain::drain(
        files.iter().map(|file| file.entries.as_slice()),
        LIMIT,
        &hidden,
        |key| store::sha256_hex(key.as_bytes()),
    );
    Loaded::Prompts(
        entries
            .into_iter()
            .map(|entry| PromptRecord::captured(entry.text, Source::Editor, entry.ts))
            .collect(),
    )
}

/// What deleting a prompt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deleted {
    /// No file of the scope held it: nothing was removed and nothing hidden.
    Absent,
    /// Removed from the files that could be rewritten (`failed` could not);
    /// `hidden" says whether its tombstone was written.
    Removed { failed: usize, hidden: bool },
}

/// Delete `text` from the scope where the backend's extension keeps it.
/// Reads and rewrites files: keep it off the UI thread.
pub(super) fn delete(scope: Scope, cwd: &Path, text: &str) -> Deleted {
    let roots = roots::resolve();
    delete_from(&roots.store, scope, cwd, text)
}

/// The same over a store of its own, with the flow of the extension: the
/// sweep first; nothing found means nothing to hide; the tombstone
/// always follows a removal, and says so when it fails.
pub(super) fn delete_from(root: &Path, scope: Scope, cwd: &Path, text: &str) -> Deleted {
    let swept = store::sweep(root, scope, cwd, text);
    if swept.removed == 0 && swept.failed == 0 {
        return Deleted::Absent;
    }
    let hidden = store::hide(root, text).is_ok();
    Deleted::Removed {
        failed: swept.failed,
        hidden,
    }
}

/// Compact the store of `cwd`, as the extension does when a session of
/// that folder ends: only while capture is on.
pub(super) fn compact(cwd: &Path) -> usize {
    let roots = roots::resolve();
    let on = policy::resolve(&roots.config).enabled;
    compact_in(&roots.store, cwd, on).merged
}

/// The same over a store of its own.
pub(super) fn compact_in(root: &Path, cwd: &Path, on: bool) -> store::Compacted {
    if !on {
        return store::Compacted::default();
    }
    let own = store::capture_file(&store::project_dir(root, cwd));
    store::compact(root, cwd, &own)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::prompt_history::store;
    use std::path::{MAIN_SEPARATOR, PathBuf};

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gs-history-load-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn texts(loaded: &Loaded) -> Vec<&str> {
        match loaded {
            Loaded::Prompts(records) => records.iter().map(|record| record.text.as_str()).collect(),
            Loaded::Blocked => vec!["<blocked>"],
        }
    }

    #[test]
    fn a_folder_lists_its_prompts_newest_first_once_and_never_a_hidden_one() {
        let root = temp("list-root");
        let agent = temp("list-agent");
        let cwd = temp("list-cwd");
        let dir = store::project_dir(&root, &cwd);
        std::fs::create_dir_all(&dir).unwrap();
        let lines = [
            store::entry_line(1.0, "again", Some(1.0)),
            store::entry_line(1.0, "first", Some(2.0)),
        ]
        .concat();
        std::fs::write(dir.join("capture-1.jsonl"), lines).unwrap();
        let lines = [
            store::entry_line(1.0, "again", Some(3.0)),
            store::entry_line(1.0, "Hidden  one", Some(4.0)),
        ]
        .concat();
        std::fs::write(dir.join("capture-2.jsonl"), lines).unwrap();
        std::fs::write(
            root.join("hidden.json"),
            serde_json::to_string(&["hidden one"]).unwrap(),
        )
        .unwrap();

        let loaded = drain_from(&root, &agent, Scope::Project, &cwd);

        assert_eq!(texts(&loaded), ["again", "first"]);
        let Loaded::Prompts(records) = &loaded else {
            panic!("listed")
        };
        assert_eq!(
            records[0].ts,
            Some(3.0),
            "the newest copy is the one listed"
        );
        assert!(records[0].source.is_some());
        for dir in [root, agent, cwd] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn an_untrusted_hide_list_blocks_before_the_store_is_touched() {
        let root = temp("blocked-root");
        let agent = temp("blocked-agent");
        let cwd = temp("blocked-cwd");
        let dir = store::project_dir(&root, &cwd);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("capture-1.jsonl"),
            store::entry_line(1.0, "prompt", Some(1.0)),
        )
        .unwrap();
        std::fs::write(root.join("hidden.json"), "{not an array").unwrap();

        assert_eq!(
            drain_from(&root, &agent, Scope::Project, &cwd),
            Loaded::Blocked
        );
        assert!(
            !root.join("registry.json").exists(),
            "nothing of the store is touched"
        );
        for dir in [root, agent, cwd] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn the_global_scope_also_lists_the_other_folders_and_the_old_global_seed() {
        let root = temp("global-root");
        let agent = temp("global-agent");
        let cwd = temp("global-cwd");
        let mine = store::project_dir(&root, &cwd);
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::write(
            mine.join("capture.jsonl"),
            store::entry_line(1.0, "mine", Some(2.0)),
        )
        .unwrap();
        let other = root.join("projects").join("0123456789abcdef");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            other.join("capture.jsonl"),
            store::entry_line(1.0, "theirs", Some(1.0)),
        )
        .unwrap();
        std::fs::write(
            root.join(crate::features::prompt_history::init::GLOBAL_SEED),
            store::entry_line(1.0, "legacy", Some(3.0)),
        )
        .unwrap();

        assert_eq!(
            texts(&drain_from(&root, &agent, Scope::Project, &cwd)),
            ["mine"]
        );
        assert_eq!(
            texts(&drain_from(&root, &agent, Scope::Global, &cwd)),
            ["mine", "theirs", "legacy"],
            "every folder by its newest prompt, the old global seed last"
        );
        for dir in [root, agent, cwd] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_deleted_prompt_leaves_its_scope_and_stays_hidden() {
        let root = temp("delete-root");
        let agent = temp("delete-agent");
        let cwd = temp("delete-cwd");
        let dir = store::project_dir(&root, &cwd);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("capture.jsonl"),
            [
                store::entry_line(1.0, "gone", Some(1.0)),
                store::entry_line(1.0, "kept", Some(2.0)),
            ]
            .concat(),
        )
        .unwrap();

        assert_eq!(
            delete_from(&root, Scope::Project, &cwd, "  GONE "),
            Deleted::Removed {
                failed: 0,
                hidden: true
            }
        );
        assert_eq!(
            texts(&drain_from(&root, &agent, Scope::Project, &cwd)),
            ["kept"]
        );
        assert_eq!(
            delete_from(&root, Scope::Project, &cwd, "never sent"),
            Deleted::Absent
        );
        for dir in [root, agent, cwd] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn the_store_is_compacted_only_while_capture_is_on() {
        let root = temp("gc-root");
        let agent = temp("gc-agent");
        let cwd = temp("gc-cwd");
        let dir = store::project_dir(&root, &cwd);
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..60 {
            std::fs::write(
                dir.join(format!("capture-{n}.jsonl")),
                store::entry_line(1.0, &format!("prompt {n}"), Some(n as f64 + 1.0)),
            )
            .unwrap();
        }

        assert_eq!(compact_in(&root, &cwd, false).merged, 0);
        assert_eq!(compact_in(&root, &cwd, true).merged, 50);
        for dir in [root, agent, cwd] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// A store holding one file of prompts for `cwd`, with its agent
    /// folder beside it.
    fn one_store(name: &str, cwd: &Path, prompts: &[(&str, f64)]) -> (PathBuf, PathBuf) {
        let root = temp(name);
        let agent = temp(&format!("{name}-agent"));
        std::fs::create_dir_all(&agent).unwrap();
        write_capture(&root, name, cwd, prompts);
        (root, agent)
    }

    fn write_capture(root: &Path, file: &str, cwd: &Path, prompts: &[(&str, f64)]) {
        let dir = store::project_dir(root, cwd);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{file}.jsonl")),
            prompts
                .iter()
                .map(|(text, ts)| store::entry_line(1.0, text, Some(*ts)))
                .collect::<String>(),
        )
        .unwrap();
    }

    /// A folder that exists nowhere: both stores are written for it.
    fn folder(name: &str) -> PathBuf {
        PathBuf::from(format!("t4-{name}-cwd"))
    }

    fn transcript(prompts: &[(String, u64)]) -> String {
        let mut text = String::from(r#"{"type":"session","version":3}"#);
        for (content, timestamp) in prompts {
            text.push_str(&format!(
                "\n{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":{},\"timestamp\":{timestamp}}}}}",
                serde_json::to_string(content).unwrap()
            ));
        }
        text.push('\n');
        text
    }

    #[test]
    fn a_prompt_in_both_stores_is_listed_once_with_its_newest_copy() {
        let cwd = folder("a_prompt_in_both_stores_is_listed_once_with_its_newest_copy");
        let (a, agent_a) = one_store("both-a", &cwd, &[("again", 1.0)]);
        let (b, agent_b) = one_store("both-b", &cwd, &[("again", 3.0)]);

        let loaded = drain_stores(&[(&a, &agent_a), (&b, &agent_b)], Scope::Project, &cwd);

        assert_eq!(texts(&loaded), ["again"]);
        let Loaded::Prompts(records) = &loaded else {
            panic!("listed")
        };
        assert_eq!(records[0].ts, Some(3.0), "the newer copy's ts wins");
        for dir in [a, b, agent_a, agent_b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn each_store_prompts_are_listed_newest_first_whichever_holds_the_newer() {
        for (name, a_ts, b_ts, expected) in [
            ("shell-newer", 1.0, 5.0, ["from b", "from a"]),
            ("pi-newer", 5.0, 1.0, ["from a", "from b"]),
        ] {
            let cwd =
                folder("each_store_prompts_are_listed_newest_first_whichever_holds_the_newer");
            let (a, agent_a) = one_store(&format!("{name}-a"), &cwd, &[("from a", a_ts)]);
            let (b, agent_b) = one_store(&format!("{name}-b"), &cwd, &[("from b", b_ts)]);

            assert_eq!(
                texts(&drain_stores(
                    &[(&a, &agent_a), (&b, &agent_b)],
                    Scope::Project,
                    &cwd
                )),
                expected
            );
            for dir in [a, b, agent_a, agent_b] {
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    #[test]
    fn the_project_scope_reads_both_project_folders_and_the_global_one_every_folder() {
        let cwd =
            folder("the_project_scope_reads_both_project_folders_and_the_global_one_every_folder");
        let (a, agent_a) = one_store("scopes-a", &cwd, &[("mine", 2.0)]);
        let (b, agent_b) = one_store("scopes-b", &cwd, &[("theirs", 1.0)]);
        let other_cwd = PathBuf::from("elsewhere-cwd");
        for (root, other) in [(&a, "other a"), (&b, "other b")] {
            let dir = store::project_dir(root, &other_cwd);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("capture.jsonl"),
                store::entry_line(1.0, other, Some(if other == "other a" { 9.0 } else { 8.0 })),
            )
            .unwrap();
        }
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(
            a.join("history-global.jsonl.carry-1-1.jsonl"),
            store::entry_line(1.0, "carried", Some(100.0)),
        )
        .unwrap();
        std::fs::write(
            b.join(init::GLOBAL_SEED),
            store::entry_line(1.0, "legacy", Some(200.0)),
        )
        .unwrap();
        let stores = [
            (a.as_path(), agent_a.as_path()),
            (b.as_path(), agent_b.as_path()),
        ];

        assert_eq!(
            texts(&drain_stores(&stores, Scope::Project, &cwd)),
            ["mine", "theirs"],
            "only the two project folders"
        );
        assert_eq!(
            texts(&drain_stores(&stores, Scope::Global, &cwd)),
            ["other a", "other b", "mine", "theirs", "carried", "legacy"],
            "every folder of both, then the carries, then the seeds"
        );
        for dir in [a, b, agent_a, agent_b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn an_untrusted_hide_list_in_the_second_store_blocks_the_whole_drain() {
        let cwd = folder("an_untrusted_hide_list_in_the_second_store_blocks_the_whole_drain");
        let (a, agent_a) = one_store("block2-a", &cwd, &[("kept", 2.0)]);
        let (b, agent_b) = one_store("block2-b", &cwd, &[("prompt", 1.0)]);
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join("hidden.json"), "{not an array").unwrap();

        assert_eq!(
            drain_stores(&[(&a, &agent_a), (&b, &agent_b)], Scope::Project, &cwd),
            Loaded::Blocked
        );
        assert!(
            !store::project_dir(&a, &cwd).join(init::SEED).exists(),
            "nothing of any store is touched"
        );

        // A trusted hide list of either store hides the prompt in both.
        std::fs::write(
            a.join("hidden.json"),
            serde_json::to_string(&["prompt"]).unwrap(),
        )
        .unwrap();
        std::fs::write(b.join("hidden.json"), "[]").unwrap();
        assert_eq!(
            texts(&drain_stores(
                &[(&a, &agent_a), (&b, &agent_b)],
                Scope::Project,
                &cwd
            )),
            ["kept"]
        );
        for dir in [a, b, agent_a, agent_b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn the_second_store_is_seeded_from_its_own_sessions() {
        let cwd = folder("the_second_store_is_seeded_from_its_own_sessions");
        let (a, agent_a) = one_store("seed2-a", &cwd, &[("from a", 2.0)]);
        let (b, agent_b) = one_store("seed2-b", &cwd, &[]);
        // The sessions root names a folder as `init` does, which is private there.
        let marker = format!(
            "--{}--",
            cwd.display()
                .to_string()
                .trim_start_matches(MAIN_SEPARATOR)
                .replace(['/', '\\', ':'], "-")
        );
        let mine = agent_b.join("sessions").join(marker);
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::write(
            mine.join("x.jsonl"),
            transcript(&[("from b's transcript".to_string(), 30)]),
        )
        .unwrap();

        let loaded = drain_stores(&[(&a, &agent_a), (&b, &agent_b)], Scope::Project, &cwd);

        assert_eq!(texts(&loaded), ["from b's transcript", "from a"]);
        assert!(
            store::project_dir(&b, &cwd).join(init::SEED).is_file(),
            "the second store's seed"
        );
        for dir in [a, b, agent_a, agent_b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn one_folder_named_twice_lists_its_prompt_once_and_seeds_once() {
        let cwd = folder("one_folder_named_twice_lists_its_prompt_once_and_seeds_once");
        let (root, agent) = one_store("same", &cwd, &[("again", 2.0)]);

        let loaded = drain_stores(&[(&root, &agent), (&root, &agent)], Scope::Project, &cwd);

        assert_eq!(texts(&loaded), ["again"]);
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(agent).unwrap();
    }
}
