//! The prompts a scope lists, drained from the store as the extension
//! drains it (`store.ts`): the folder's files, or for the global scope
//! every folder's files with the old global seed and its carry files
//! last; each by its newest prompt, then its age; each prompt once, by
//! its whole identity and then by its first 120 UTF-16 units; never a
//! hidden one; at most a thousand. It only reads: migration and seeding
//! run before a launch's first capture. `hidden.json` decides first:
//! while it cannot be trusted, nothing is listed.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use gentle_core::prompt_history::{
    drain, identity,
    picker::{PromptRecord, Source},
    selector::Scope,
};

use super::{
    roots,
    store::{self, Hidden},
};

/// The most a scope lists, as the extension's drain.
const LIMIT: usize = 1000;

/// What a drain answers.
#[derive(Debug, PartialEq)]
pub enum Loaded {
    /// The prompts, newest first.
    Prompts(Vec<PromptRecord>),
    /// `hidden.json` cannot be trusted, and which one: nothing is
    /// listed until it is restored or moved aside.
    Blocked { file: PathBuf },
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

/// Move a hide list nobody can trust out of the store's way, under the
/// name it keeps: `hidden.json.corrupt-<ms>` beside it, so its keys stay
/// recoverable. The next read finds no list, which is trusted and empty.
/// Not a file that is gone: that is `NotFound`, not a move.
pub(super) fn discard_hide_list(file: &Path) -> io::Result<PathBuf> {
    let mut kept = file.as_os_str().to_owned();
    kept.push(format!(".corrupt-{}", super::now_ms()));
    let kept = PathBuf::from(kept);
    std::fs::rename(file, &kept)?;
    Ok(kept)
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
            return Loaded::Blocked {
                file: root.join("hidden.json"),
            };
        };
        hidden.extend(keys);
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
    // The extension's selector dedupes a second time over the drained
    // list, on the first 120 UTF-16 units of the identity; keep-first, so
    // the newest copy wins.
    let mut seen = HashSet::new();
    Loaded::Prompts(
        entries
            .into_iter()
            .filter(|entry| seen.insert(identity::legacy_dedup_key(&entry.text)))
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

/// Delete `text` in the store this app writes, and hide it in every
/// store: the other program's files are read, never rewritten. Reads and
/// rewrites files: keep it off the UI thread.
pub(super) fn delete(scope: Scope, cwd: &Path, text: &str) -> Deleted {
    let stores = roots::stores();
    let every: Vec<&Path> = stores
        .roots()
        .iter()
        .map(|roots| roots.store.as_path())
        .collect();
    delete_owned(&stores.shell.store, &every, scope, cwd, text)
}

/// The same over given stores, each swept: a prompt no store holds is
/// absent and nothing is hidden; otherwise every store takes the
/// tombstone, `failed` counts every store's failures and `hidden` says
/// whether every store took it (the tests' entry point: a delete from
/// the panel rewrites one store only).
#[cfg(test)]
pub(super) fn delete_stores(stores: &[&Path], scope: Scope, cwd: &Path, text: &str) -> Deleted {
    let swept: Vec<store::Sweep> = stores
        .iter()
        .map(|root| store::sweep(root, scope, cwd, text))
        .collect();
    combine(&swept, &[], stores, text)
}

/// The same where only `own` is this app's to rewrite: it is swept,
/// every other store is read to see whether it holds the prompt, and its
/// files stay as the program that owns them wrote them. The tombstone
/// still goes to every store that could hold it, so the prompt does not
/// reappear from the other history.
pub(super) fn delete_owned(
    own: &Path,
    stores: &[&Path],
    scope: Scope,
    cwd: &Path,
    text: &str,
) -> Deleted {
    let swept = [store::sweep(own, scope, cwd, text)];
    let held: Vec<store::Held> = stores
        .iter()
        .copied()
        .filter(|root| *root != own)
        .map(|root| store::holds(root, scope, cwd, text))
        .collect();
    combine(&swept, &held, stores, text)
}

/// The same over one store (the tests' entry point; a delete from the
/// panel always covers both stores).
#[cfg(test)]
pub(super) fn delete_from(root: &Path, scope: Scope, cwd: &Path, text: &str) -> Deleted {
    combine(&[store::sweep(root, scope, cwd, text)], &[], &[root], text)
}

/// What the sweeps and the readings amount to, with the flow of the
/// extension: nothing swept and nothing held means nothing to hide; the
/// tombstone always follows, in every store, and says so when one fails.
/// A store that could not be read is counted like one that could not be
/// rewritten.
fn combine(swept: &[store::Sweep], held: &[store::Held], stores: &[&Path], text: &str) -> Deleted {
    let unchecked = held
        .iter()
        .filter(|held| **held == store::Held::Unlisted)
        .count();
    let absent = unchecked == 0
        && swept
            .iter()
            .all(|sweep| sweep.removed == 0 && sweep.failed == 0)
        && held.iter().all(|held| *held == store::Held::No);
    if absent {
        return Deleted::Absent;
    }
    let failed = swept.iter().map(|sweep| sweep.failed).sum::<usize>() + unchecked;
    let mut hidden = true;
    for root in stores {
        // Every store takes its tombstone; one that cannot does not keep
        // the others from theirs.
        hidden &= store::hide(root, text).is_ok();
    }
    Deleted::Removed { failed, hidden }
}

/// Compact the store of `cwd` in every store, as the extension does when
/// a session of that folder ends, and only while capture is on: with it
/// off the store is never rewritten. The count is the files merged over
/// all the stores.
pub(super) fn compact(cwd: &Path) -> usize {
    let stores = roots::stores();
    let capturing = super::policy::resolve(&stores.shell.config).enabled;
    // Only the store this app writes: the other program's files are its own.
    compact_while_capturing(&[stores.shell.store.as_path()], cwd, capturing)
}

/// The same over given stores, only while `capturing`.
pub(super) fn compact_while_capturing(stores: &[&Path], cwd: &Path, capturing: bool) -> usize {
    if !capturing {
        return 0;
    }
    compact_stores(stores, cwd)
}

/// The same over given stores, each compacted once.
pub(super) fn compact_stores(stores: &[&Path], cwd: &Path) -> usize {
    stores.iter().map(|root| compact_in(root, cwd).merged).sum()
}

/// The same over a store of its own.
pub(super) fn compact_in(root: &Path, cwd: &Path) -> store::Compacted {
    let own = store::capture_file(&store::project_dir(root, cwd));
    store::compact(root, cwd, &own)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::prompt_history::{init, store};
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
            Loaded::Blocked { .. } => vec!["<blocked>"],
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

        let Loaded::Blocked { file } = drain_from(&root, &agent, Scope::Project, &cwd) else {
            panic!("blocked")
        };
        assert_eq!(
            file,
            root.join("hidden.json"),
            "the notice can name the file"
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
    fn a_discarded_hide_list_is_moved_aside_unchanged() {
        let root = temp("discarded-root");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("hidden.json");
        std::fs::write(&file, "{not an array").unwrap();

        let kept = discard_hide_list(&file).unwrap();

        assert!(!file.exists(), "the hide list is gone from its place");
        assert_eq!(kept.parent(), Some(root.as_path()));
        assert!(
            kept.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("hidden.json.corrupt-")),
            "kept beside the store: {}",
            kept.display()
        );
        assert_eq!(
            std::fs::read_to_string(&kept).unwrap(),
            "{not an array",
            "its keys stay recoverable"
        );

        let later = discard_hide_list(&file);
        assert_eq!(
            later.unwrap_err().kind(),
            std::io::ErrorKind::NotFound,
            "a file already gone is not reported as moved"
        );
        assert_eq!(
            std::fs::read_dir(&root).unwrap().count(),
            1,
            "nothing else was written"
        );
        std::fs::remove_dir_all(&root).unwrap();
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

    #[gpui::test]
    fn prompt_history_compacts_the_shell_store(_cx: &mut gpui_kit::TestAppContext) {
        if crate::features::workspace::isolate_test_homes(
            "features::prompt_history::load::tests::prompt_history_compacts_the_shell_store",
        ) {
            return;
        }
        let cwd = std::env::temp_dir().join("history-project");
        std::fs::create_dir_all(&cwd).unwrap();
        let stores = roots::stores();
        for n in 0..60 {
            write_capture(
                &stores.shell.store,
                &format!("capture-{n:02}"),
                &cwd,
                &[("prompt", n as f64 + 1.0)],
            );
        }
        let roots: Vec<&Path> = stores
            .roots()
            .iter()
            .map(|roots| roots.store.as_path())
            .collect();
        assert_eq!(compact_while_capturing(&roots, &cwd, true), 50);
        assert_eq!(compact_files_of(&stores.shell.store, &cwd), 1);
    }

    #[test]
    fn nothing_is_compacted_while_capture_is_off() {
        let root = temp("gc-off-root");
        let cwd = temp("gc-off-cwd");
        let dir = store::project_dir(&root, &cwd);
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..60 {
            std::fs::write(
                dir.join(format!("capture-{n}.jsonl")),
                store::entry_line(1.0, &format!("prompt {n}"), Some(n as f64 + 1.0)),
            )
            .unwrap();
        }

        assert_eq!(
            compact_while_capturing(&[&root], &cwd, false),
            0,
            "with capture off the store is never rewritten"
        );
        assert_eq!(
            store::list_files(&dir).len(),
            60,
            "every file is where it was"
        );
        assert_eq!(compact_while_capturing(&[&root], &cwd, true), 50);
        for dir in [root, cwd] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn the_store_is_compacted() {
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

        assert_eq!(compact_in(&root, &cwd).merged, 50);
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

    /// The prompts a store holds for `cwd`, each file's oldest first.
    fn stored(root: &Path, cwd: &Path) -> Vec<String> {
        store::list_files(&store::project_dir(root, cwd))
            .iter()
            .flat_map(|file| file.entries.iter().map(|entry| entry.text.clone()))
            .collect()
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

    /// The keys of a store's `hidden.json`.
    fn hidden_keys(root: &Path) -> Vec<String> {
        serde_json::from_str(&std::fs::read_to_string(root.join("hidden.json")).unwrap()).unwrap()
    }

    fn tombstone_of(text: &str) -> String {
        gentle_core::prompt_history::identity::tombstone_key(&store::sha256_hex(
            gentle_core::prompt_history::identity::identity(text).as_bytes(),
        ))
    }

    #[cfg(unix)]
    #[test]
    fn a_delete_counts_a_store_it_only_reads_and_cannot_list() {
        let cwd = folder("a_delete_counts_a_store_it_only_reads_and_cannot_list");
        let (own, _) = one_store("read-shut-own", &cwd, &[("kept a", 1.0)]);
        let (other, _) = one_store("read-shut-other", &cwd, &[("gone", 1.0), ("kept b", 2.0)]);
        let shut = store::project_dir(&other, &cwd);
        let before = std::fs::read_to_string(shut.join("read-shut-other.jsonl")).unwrap();
        unreadable(&shut);

        let deleted = delete_owned(&own, &[&own, &other], Scope::Project, &cwd, "gone");

        readable(&shut);
        assert_eq!(
            deleted,
            Deleted::Removed {
                failed: 1,
                hidden: true
            },
            "the store that could not be read counts as a failure, and is hidden all the same"
        );
        assert_eq!(
            std::fs::read_to_string(shut.join("read-shut-other.jsonl")).unwrap(),
            before,
            "the other program's file is not rewritten"
        );
        assert_eq!(
            [hidden_keys(&own), hidden_keys(&other)],
            [[tombstone_of("gone")], [tombstone_of("gone")]],
            "every store takes the tombstone"
        );
        for dir in [own, other] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_store_this_app_does_not_rewrite_is_hidden_and_left_as_it_is() {
        let cwd = folder("a_store_this_app_does_not_rewrite_is_left_alone");
        let (own, _) = one_store("read-only-own", &cwd, &[("kept a", 1.0)]);
        let (other, _) = one_store("read-only-other", &cwd, &[("GONE", 1.0), ("kept b", 2.0)]);
        let before =
            std::fs::read_to_string(store::project_dir(&other, &cwd).join("read-only-other.jsonl"))
                .unwrap();

        assert_eq!(
            delete_owned(&own, &[&own, &other], Scope::Project, &cwd, "gone"),
            Deleted::Removed {
                failed: 0,
                hidden: true
            },
            "held by a reading: not absent"
        );
        assert_eq!(
            std::fs::read_to_string(store::project_dir(&other, &cwd).join("read-only-other.jsonl"))
                .unwrap(),
            before,
            "the other program's file is not rewritten"
        );
        assert_eq!(
            [hidden_keys(&own), hidden_keys(&other)],
            [[tombstone_of("gone")], [tombstone_of("gone")]],
            "hidden in both"
        );
        for dir in [own, other] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_prompt_no_store_holds_is_absent_without_being_swept_elsewhere() {
        let cwd = folder("a_prompt_no_store_holds_is_absent_without_being_swept_elsewhere");
        let (own, _) = one_store("absent-own", &cwd, &[("kept a", 1.0)]);
        let (other, _) = one_store("absent-other", &cwd, &[("kept b", 1.0)]);

        assert_eq!(
            delete_owned(&own, &[&own, &other], Scope::Project, &cwd, "never sent"),
            Deleted::Absent
        );
        for root in [&own, &other] {
            assert!(!root.join("hidden.json").exists());
        }
        for dir in [own, other] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_prompt_in_both_stores_is_removed_and_hidden_in_both() {
        let cwd = folder("a_prompt_in_both_stores_is_removed_and_hidden_in_both");
        let (a, _) = one_store("hide-both-a", &cwd, &[("gone", 1.0), ("kept a", 2.0)]);
        let (b, _) = one_store("hide-both-b", &cwd, &[("GONE", 1.0), ("kept b", 2.0)]);

        assert_eq!(
            delete_stores(&[&a, &b], Scope::Project, &cwd, "  gone "),
            Deleted::Removed {
                failed: 0,
                hidden: true
            }
        );
        assert_eq!(stored(&a, &cwd), ["kept a"], "removed from the first file");
        assert_eq!(stored(&b, &cwd), ["kept b"], "removed from the second");
        assert_eq!(
            [hidden_keys(&a), hidden_keys(&b)],
            [[tombstone_of("gone")], [tombstone_of("gone")]],
            "both hide lists hold its tombstone"
        );
        for dir in [a, b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_prompt_in_one_store_is_hidden_in_the_other_too() {
        let cwd = folder("a_prompt_in_one_store_is_hidden_in_the_other_too");
        let (a, _) = one_store("hide-one-a", &cwd, &[("gone", 1.0)]);
        let (b, _) = one_store("hide-one-b", &cwd, &[("kept", 1.0)]);
        std::fs::create_dir_all(&b).unwrap();

        assert_eq!(
            delete_stores(&[&a, &b], Scope::Project, &cwd, "gone"),
            Deleted::Removed {
                failed: 0,
                hidden: true
            },
            "found in one store: not absent"
        );
        assert_eq!(stored(&a, &cwd), Vec::<String>::new(), "removed there");
        assert_eq!(
            stored(&b, &cwd),
            ["kept"],
            "the other file keeps its prompts"
        );
        assert_eq!(
            [hidden_keys(&a), hidden_keys(&b)],
            [[tombstone_of("gone")], [tombstone_of("gone")]],
            "the other store's hide list gets the tombstone as well"
        );
        for dir in [a, b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_last_line_without_its_newline_is_deleted_like_any_other() {
        let cwd = folder("a_last_line_without_its_newline_is_deleted_like_any_other");
        let (terminated, _) = one_store("no-lf-a", &cwd, &[("gone", 1.0)]);
        let (unterminated, _) = one_store("no-lf-b", &cwd, &[("gone", 1.0)]);
        let file = store::project_dir(&unterminated, &cwd).join("no-lf-b.jsonl");
        let mut bytes = std::fs::read(&file).unwrap();
        assert_eq!(bytes.last(), Some(&10));
        bytes.pop();
        std::fs::write(&file, bytes).unwrap();

        assert_eq!(
            texts(&drain_from(
                &unterminated,
                &terminated,
                Scope::Project,
                &cwd
            )),
            ["gone"],
            "the line without its newline is listed"
        );
        assert_eq!(
            delete_stores(&[&terminated, &unterminated], Scope::Project, &cwd, "gone"),
            Deleted::Removed {
                failed: 0,
                hidden: true
            }
        );
        assert!(
            texts(&drain_from(
                &unterminated,
                &terminated,
                Scope::Project,
                &cwd
            ))
            .is_empty(),
            "nothing left to list"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "",
            "the text leaves the file, not only the listing"
        );
        for dir in [terminated, unterminated] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_prompt_in_no_store_is_absent_and_hidden_nowhere() {
        let cwd = folder("a_prompt_in_no_store_is_absent_and_hidden_nowhere");
        let (a, _) = one_store("hide-none-a", &cwd, &[("kept", 1.0)]);
        let (b, _) = one_store("hide-none-b", &cwd, &[("kept", 1.0)]);

        assert_eq!(
            delete_stores(&[&a, &b], Scope::Project, &cwd, "never sent"),
            Deleted::Absent
        );
        for root in [&a, &b] {
            assert!(
                !root.join("hidden.json").exists(),
                "no tombstone without a removal"
            );
        }
        for dir in [a, b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_hide_list_that_cannot_be_written_keeps_the_other_tombstone() {
        let cwd = folder("a_hide_list_that_cannot_be_written_keeps_the_other_tombstone");
        let (a, _) = one_store("hide-fail-a", &cwd, &[("gone", 1.0)]);
        let (b, _) = one_store("hide-fail-b", &cwd, &[("GONE", 1.0)]);
        std::fs::create_dir_all(a.join("hidden.json")).unwrap();

        assert_eq!(
            delete_stores(&[&a, &b], Scope::Project, &cwd, "gone"),
            Deleted::Removed {
                failed: 0,
                hidden: false
            },
            "removed everywhere, but not hidden everywhere"
        );
        assert_eq!(
            [stored(&a, &cwd), stored(&b, &cwd)],
            [Vec::<String>::new(), Vec::<String>::new()],
            "removed from both files"
        );
        assert_eq!(hidden_keys(&b), [tombstone_of("gone")]);
        for dir in [a, b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// A folder no process may read; the delete must say it could not
    /// look inside.
    #[cfg(unix)]
    fn unreadable(dir: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    }

    /// The same folder, readable again.
    #[cfg(unix)]
    fn readable(dir: &Path) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_global_delete_counts_a_project_folder_it_cannot_list() {
        let cwd = folder("a_global_delete_counts_a_project_folder_it_cannot_list");
        let (a, agent_a) = one_store("unlisted-a", &cwd, &[("gone", 1.0), ("kept", 2.0)]);
        let (b, agent_b) = one_store("unlisted-b", &cwd, &[("other", 1.0)]);
        let shut = store::project_dir(&b, &cwd);
        unreadable(&shut);

        let deleted = delete_stores(&[&a, &b], Scope::Global, &cwd, "gone");

        readable(&shut);
        assert_eq!(
            deleted,
            Deleted::Removed {
                failed: 1,
                hidden: true
            },
            "the folder that could not be listed is a failure, not a success"
        );
        assert_eq!(stored(&a, &cwd), ["kept"], "removed where it was found");
        assert_eq!(stored(&b, &cwd), ["other"], "the shut folder kept its file");
        assert_eq!(hidden_keys(&a), [tombstone_of("gone")]);
        for dir in [a, b, agent_a, agent_b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_global_delete_whose_only_copy_is_in_a_folder_it_cannot_list_is_not_absent() {
        let cwd = folder("a_global_delete_whose_only_copy_is_shut");
        let (a, agent_a) = one_store("unlisted-only-a", &cwd, &[("kept", 1.0)]);
        let (b, agent_b) = one_store("unlisted-only-b", &cwd, &[("gone", 1.0)]);
        let shut = store::project_dir(&b, &cwd);
        unreadable(&shut);

        let deleted = delete_stores(&[&a, &b], Scope::Global, &cwd, "gone");

        readable(&shut);
        assert_eq!(
            deleted,
            Deleted::Removed {
                failed: 1,
                hidden: true
            },
            "nothing was checked everywhere: not absent, and hidden"
        );
        assert_eq!(
            stored(&b, &cwd),
            ["gone"],
            "the copy stays where nobody could look"
        );
        assert_eq!(
            [hidden_keys(&a), hidden_keys(&b)],
            [vec![tombstone_of("gone")], vec![tombstone_of("gone")]],
            "every store takes the tombstone"
        );
        for dir in [a, b, agent_a, agent_b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_project_delete_counts_its_folder_when_it_cannot_be_listed() {
        let cwd = folder("a_project_delete_counts_its_shut_folder");
        let (a, agent) = one_store("unlisted-project", &cwd, &[("gone", 1.0)]);
        let shut = store::project_dir(&a, &cwd);
        unreadable(&shut);

        let deleted = delete_stores(&[&a], Scope::Project, &cwd, "gone");

        readable(&shut);
        assert_eq!(
            deleted,
            Deleted::Removed {
                failed: 1,
                hidden: true
            },
            "not absent: the folder was never checked"
        );
        assert_eq!(stored(&a, &cwd), ["gone"]);
        for dir in [a, agent] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_global_delete_over_no_project_folder_is_absent() {
        let cwd = folder("a_global_delete_over_no_projects");
        let root = temp("no-projects-root");

        assert_eq!(
            delete_stores(&[&root], Scope::Global, &cwd, "never sent"),
            Deleted::Absent,
            "a missing list of projects is nothing to report"
        );
        assert!(!root.join("hidden.json").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A store past the compaction thresholds: sixty files of one prompt.
    fn crowded_store(name: &str, cwd: &Path) -> PathBuf {
        let root = temp(name);
        let names: Vec<String> = (0..60).map(|n| format!("prompt {n}")).collect();
        let prompts: Vec<(&str, f64)> = names
            .iter()
            .enumerate()
            .map(|(n, text)| (text.as_str(), n as f64 + 1.0))
            .collect();
        for (n, (text, ts)) in prompts.iter().enumerate() {
            write_capture(&root, &format!("capture-{n:02}"), cwd, &[(text, *ts)]);
        }
        root
    }

    fn compact_files_of(root: &Path, cwd: &Path) -> usize {
        std::fs::read_dir(store::project_dir(root, cwd))
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("compact-"))
            .count()
    }

    #[test]
    fn compaction_merges_in_each_store_and_one_folder_runs_once() {
        let cwd = folder("compaction_merges_in_each_store_and_one_folder_runs_once");
        let a = crowded_store("gc-two-a", &cwd);
        let b = crowded_store("gc-two-b", &cwd);

        assert_eq!(
            compact_stores(&[&a, &b], &cwd),
            100,
            "fifty files merged in each store"
        );
        assert_eq!(
            [compact_files_of(&a, &cwd), compact_files_of(&b, &cwd)],
            [1, 1]
        );
        let c = crowded_store("gc-once-c", &cwd);

        assert_eq!(
            compact_stores(&[&c, &c], &cwd),
            50,
            "one folder for both homes: merged once"
        );
        assert_eq!(compact_files_of(&c, &cwd), 1);
        for dir in [a, b, c] {
            std::fs::remove_dir_all(dir).unwrap();
        }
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

        let Loaded::Blocked { file } =
            drain_stores(&[(&a, &agent_a), (&b, &agent_b)], Scope::Project, &cwd)
        else {
            panic!("blocked")
        };
        assert_eq!(file, b.join("hidden.json"));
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
    fn two_prompts_sharing_their_first_120_units_list_once_newest_first() {
        let cwd = folder("two_prompts_sharing_their_first_120_units_list_once_newest_first");
        let head = "x".repeat(120);
        let (root, agent) = one_store(
            "dedupe-120",
            &cwd,
            &[
                (&format!("{head} first"), 1.0),
                (&format!("{head} SECOND"), 2.0),
            ],
        );

        let loaded = drain_stores(&[(&root, &agent)], Scope::Project, &cwd);

        assert_eq!(
            texts(&loaded),
            [format!("{head} SECOND")],
            "keep-first, newest copy wins"
        );
        for dir in [root, agent] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_drain_seeds_nothing_from_the_sessions() {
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

        std::fs::write(
            agent_b.join("editor-history.jsonl"),
            store::entry_line(1.0, "legacy prompt", Some(40.0)),
        )
        .unwrap();

        let loaded = drain_stores(&[(&a, &agent_a), (&b, &agent_b)], Scope::Global, &cwd);

        assert_eq!(
            texts(&loaded),
            ["from a"],
            "only what the stores held: the panel load imports nothing"
        );
        assert!(
            !store::project_dir(&b, &cwd).join(init::SEED).exists(),
            "no seed is written by a drain"
        );
        assert!(
            !b.join(init::GLOBAL_SEED).exists(),
            "no legacy store is migrated by a drain"
        );
        for dir in [a, b, agent_a, agent_b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn one_folder_named_twice_lists_its_prompt_once() {
        let cwd = folder("one_folder_named_twice_lists_its_prompt_once_and_seeds_once");
        let (root, agent) = one_store("same", &cwd, &[("again", 2.0)]);

        let loaded = drain_stores(&[(&root, &agent), (&root, &agent)], Scope::Project, &cwd);

        assert_eq!(texts(&loaded), ["again"]);
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(agent).unwrap();
    }
}
