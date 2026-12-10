//! The prompts a scope lists, drained from the store as the extension
//! drains it (`store.ts`): the folder's files, or for the global scope
//! every folder's files with the old global seed and its carry files
//! last; each by its newest prompt, then its age; each prompt once;
//! never a hidden one; at most a thousand. `hidden.json` decides first:
//! while it cannot be trusted, nothing is listed.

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
    let roots = roots::resolve();
    drain_from(&roots.store, &roots.agent, scope, cwd)
}

/// The same over a store of its own.
pub(super) fn drain_from(root: &Path, agent: &Path, scope: Scope, cwd: &Path) -> Loaded {
    let Hidden::Trusted(hidden) = store::read_hidden(root) else {
        return Loaded::Blocked;
    };
    // What the extension does before a selector's first drain: the legacy
    // stores move once, and the folder gets its registry entry and its seed.
    init::before_capture(root, cwd, agent);
    let files = match scope {
        Scope::Project => store::in_drain_order(store::list_files(&store::project_dir(root, cwd))),
        Scope::Global => store::global_files(root),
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
    /// The store could not be listed: nothing was removed and nothing hidden.
    Failed,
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
    let Ok(swept) = store::sweep(root, scope, cwd, text) else {
        return Deleted::Failed;
    };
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
    use std::path::PathBuf;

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
}
