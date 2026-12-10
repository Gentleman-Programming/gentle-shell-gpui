//! When the store's files of one project are compacted, and which of them
//! merge (`store.ts`): past a threshold, the oldest files join one compact
//! file, while the seed, the writer's own file and the newest ones stay.

/// Compact when a project dir holds more files than this.
pub const FILE_THRESHOLD: usize = 50;
/// ...or more valid entries across them than this.
pub const LINE_THRESHOLD: usize = 5_000;
/// The newest this many files are never merged.
pub const KEEP_NEWEST: usize = 10;

/// One file of a project dir as the plan sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileStat<'a> {
    pub name: &'a str,
    /// What orders it: its newest entry's time, else its age.
    pub key: f64,
    pub entries: usize,
    /// The seed or the writer's own file: never merged.
    pub keep: bool,
}

/// Whether the thresholds call for a compaction.
pub fn triggered(
    file_count: usize,
    entry_count: usize,
    file_threshold: usize,
    line_threshold: usize,
) -> bool {
    file_count > file_threshold || entry_count > line_threshold
}

/// The files to merge, oldest first; fewer than two is no merge, since
/// rewriting one file would repeat at every shutdown.
pub fn merge_tail<'a>(files: &[FileStat<'a>], keep_newest: usize) -> Vec<FileStat<'a>> {
    let mut candidates: Vec<FileStat<'a>> =
        files.iter().copied().filter(|file| !file.keep).collect();
    candidates.sort_by(|a, b| {
        b.key
            .partial_cmp(&a.key)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(b.name))
    });
    let tail: Vec<FileStat<'a>> = candidates.into_iter().skip(keep_newest).collect();
    if tail.len() < 2 {
        Vec::new()
    } else {
        tail.into_iter().rev().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compaction_waits_for_a_threshold() {
        assert!(!triggered(
            FILE_THRESHOLD,
            LINE_THRESHOLD,
            FILE_THRESHOLD,
            LINE_THRESHOLD
        ));
        assert!(triggered(
            FILE_THRESHOLD + 1,
            0,
            FILE_THRESHOLD,
            LINE_THRESHOLD
        ));
        assert!(triggered(
            2,
            LINE_THRESHOLD + 1,
            FILE_THRESHOLD,
            LINE_THRESHOLD
        ));
    }

    #[test]
    fn the_oldest_files_merge_and_the_rest_stay() {
        let names: Vec<String> = (0..14).map(|i| format!("f{i:02}")).collect();
        let files: Vec<FileStat> = names
            .iter()
            .enumerate()
            .map(|(i, name)| FileStat {
                name,
                key: i as f64,
                entries: 1,
                keep: i == 0,
            })
            .collect();
        let tail = merge_tail(&files, KEEP_NEWEST);
        let merged: Vec<&str> = tail.iter().map(|file| file.name).collect();
        assert_eq!(
            merged,
            ["f01", "f02", "f03"],
            "the kept file stays out, the newest ten stay, the oldest three merge oldest first"
        );
        assert!(
            merge_tail(&files[..12], KEEP_NEWEST).is_empty(),
            "one candidate is no merge"
        );
    }

    #[test]
    fn ties_break_by_name() {
        let names = ["b", "a", "c"];
        let files: Vec<FileStat> = names
            .iter()
            .map(|name| FileStat {
                name,
                key: 5.0,
                entries: 1,
                keep: false,
            })
            .collect();
        let tail = merge_tail(&files, 1);
        let merged: Vec<&str> = tail.iter().map(|file| file.name).collect();
        assert_eq!(
            merged,
            ["c", "b"],
            "a, b, c newest first; one skipped; the rest oldest first"
        );
    }
}
