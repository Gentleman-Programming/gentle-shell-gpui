//! The right rail's and file tree's change list: porcelain v1 status and
//! numstat, with untracked files' line counts read from disk and cached
//! (not on another machine, whose files aren't this computer's).

use std::path::Path;
use std::sync::LazyLock;

use gentle_core::git::status::{GitSnapshot, parse_numstat, parse_status};
use pi_rpc::file_cache::{FileCache, Stamp};

use super::flight::{Flights, Want};
use super::{Folder, git};

/// The snapshot read running for each folder: the right rail of every tab
/// on a folder, its file tree and its live cards share one at a time.
static SNAPSHOTS: LazyLock<Flights<Folder, Option<GitSnapshot>>> = LazyLock::new(Flights::new);

/// `None` when `cwd` is not inside a git work tree. Asked while one for
/// `cwd` is running, it waits for that one and shares it ([`Want::Recent`])
/// or the next ([`Want::Fresh`]).
pub fn snapshot(cwd: &Folder, want: Want) -> Option<GitSnapshot> {
    SNAPSHOTS.run(cwd, want, || read(cwd))
}

fn read(cwd: &Folder) -> Option<GitSnapshot> {
    let status = git(
        cwd,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ],
    )?;
    // `symbolic-ref` also names the branch of a repository without commits;
    // it fails only on a detached HEAD.
    let branch = git(cwd, &["symbolic-ref", "--short", "-q", "HEAD"])
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty());
    // Staged + unstaged against HEAD; a repository without commits has no HEAD.
    // `diff` rewrites a stat-dirty index even without optional locks.
    let numstat = git(
        cwd,
        &[
            "-c",
            "diff.autoRefreshIndex=false",
            "diff",
            "--numstat",
            "-z",
            "HEAD",
        ],
    )
    .or_else(|| {
        git(
            cwd,
            &[
                "-c",
                "diff.autoRefreshIndex=false",
                "diff",
                "--numstat",
                "-z",
            ],
        )
    })
    .unwrap_or_default();
    let mut files = parse_status(&status);
    let stats = parse_numstat(&numstat);
    for file in &mut files {
        if let Some(&(added, removed)) = stats.get(&file.path) {
            (file.added, file.removed) = (added, removed);
        } else if file.status == '?' && !cwd.is_remote() {
            file.added = count_lines(&cwd.join(&file.path));
            file.removed = Some(0);
        }
    }
    Some(GitSnapshot { branch, files })
}

/// Untracked files' line counts, so each poll only reads files that changed.
static LINE_COUNTS: FileCache<Option<u64>> = FileCache::new(16_384);

fn count_lines(path: &Path) -> Option<u64> {
    count_lines_in(&LINE_COUNTS, path)
}

fn count_lines_in(cache: &FileCache<Option<u64>>, path: &Path) -> Option<u64> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let stamp = Stamp::from_metadata(&meta);
    if let Some(count) = cache.get(path, stamp) {
        return count;
    }
    // An unreadable file is not cached: it may become readable unchanged.
    let bytes = std::fs::read(path).ok()?;
    let count = (!bytes.contains(&0)).then(|| {
        let newlines = bytes.iter().filter(|&&b| b == b'\n').count() as u64;
        newlines + u64::from(!bytes.is_empty() && !bytes.ends_with(b"\n"))
    });
    cache.insert(path, stamp, count);
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untracked_line_counts_are_cached_by_mtime_and_len() {
        use std::time::{Duration, SystemTime};
        let path = std::env::temp_dir().join(format!("gentle-git-lines-{}", std::process::id()));
        let set_mtime = |secs: u64| {
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
                .unwrap();
        };
        let cache = FileCache::new(8);
        std::fs::write(&path, "a\nb\nc").unwrap();
        set_mtime(5_000_000);
        assert_eq!(count_lines_in(&cache, &path), Some(3));

        // Same mtime and length: served from the cache, not re-read.
        std::fs::write(&path, "abcd\n").unwrap();
        set_mtime(5_000_000);
        assert_eq!(count_lines_in(&cache, &path), Some(3));

        set_mtime(5_000_001);
        assert_eq!(count_lines_in(&cache, &path), Some(1));

        std::fs::write(&path, "a\0b\n").unwrap();
        assert_eq!(count_lines_in(&cache, &path), None);
        std::fs::remove_file(&path).unwrap();
    }

    /// The Files tab polls `snapshot` every few seconds: it must not rewrite
    /// `.git/index` (and take `index.lock`) under the user's own git.
    #[test]
    fn snapshot_leaves_a_stat_dirty_index_unwritten() {
        let Some(dir) = super::super::tests::stat_dirty_repo("snapshot") else {
            return;
        };
        let index = std::fs::read(dir.join(".git/index")).unwrap();

        let snapshot = snapshot(&dir, Want::Fresh).unwrap();

        let unchanged = std::fs::read(dir.join(".git/index")).unwrap() == index;
        let _ = std::fs::remove_dir_all(dir.path());
        assert_eq!(snapshot.branch.as_deref(), Some("main"));
        let files: Vec<_> = snapshot
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.status, f.added, f.removed))
            .collect();
        assert_eq!(
            files,
            vec![
                ("edit.txt", 'M', Some(2), Some(1)),
                ("new.txt", '?', Some(1), Some(0)),
            ]
        );
        assert!(unchanged, "snapshot rewrote .git/index");
    }

    /// `snapshot` goes through the shared flights: asked while a read for
    /// its folder runs, it waits on that read instead of starting another.
    #[test]
    fn snapshot_waits_on_the_read_running_for_its_folder() {
        use std::time::{Duration, Instant};
        let dir = Folder::here(std::env::temp_dir().join(format!(
            "gs-git-snapshot-flight-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
        std::fs::create_dir_all(dir.path()).unwrap();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let busy = {
            let dir = dir.clone();
            std::thread::spawn(move || {
                SNAPSHOTS.run(&dir, Want::Fresh, move || {
                    released.recv().unwrap();
                    None
                })
            })
        };
        let until_users = |users: usize| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while SNAPSHOTS.users(&dir) != users {
                assert!(Instant::now() < deadline, "never reached {users} users");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until_users(1);
        let asked = {
            let dir = dir.clone();
            std::thread::spawn(move || snapshot(&dir, Want::Fresh))
        };
        until_users(2);
        release.send(()).unwrap();
        assert_eq!(busy.join().unwrap(), None);
        // It returns, with whatever the folder holds (nothing: no
        // repository was made there).
        asked.join().expect("the call returns");
        let _ = std::fs::remove_dir_all(dir.path());
    }
}
