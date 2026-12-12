//! The Changes list's file filter: which changed paths a typed query keeps,
//! best first, and which characters of each to highlight. The matching and
//! ranking are the switcher's ([`crate::fuzzy`]); the app only renders.

use crate::fuzzy::{FileEntry, Needle, rank_files};

/// One path kept by the filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// Index into the paths handed to [`filter_paths`].
    pub index: usize,
    /// Byte offset of the start of each matched character in the path,
    /// ascending; empty for an empty query.
    pub positions: Vec<usize>,
}

/// The `paths` (repository-relative) that match `query`, best first: name
/// matches before path-only ones, then shorter paths. An empty (or blank)
/// query keeps every path in its own order, nothing highlighted.
pub fn filter_paths<S: AsRef<str>>(paths: &[S], query: &str) -> Vec<Match> {
    let needle = Needle::new(query);
    if needle.lower.is_empty() {
        return (0..paths.len())
            .map(|index| Match {
                index,
                positions: Vec::new(),
            })
            .collect();
    }
    let entries: Vec<FileEntry> = paths
        .iter()
        .map(|path| FileEntry::new(path.as_ref().to_string()))
        .collect();
    rank_files(&entries, &needle.lower, usize::MAX)
        .into_iter()
        .map(|index| Match {
            index,
            positions: highlight(&entries[index].path, &needle.lower),
        })
        .collect()
}

/// Where `query` (lowercase) sits in `path`: a run in the file name, else a
/// run anywhere, else its letters in order (the name's first). Empty when
/// the characters can't be located one by one (exotic lowercasing).
fn highlight(path: &str, query: &str) -> Vec<usize> {
    let chars: Vec<(usize, char)> = path
        .char_indices()
        .map(|(at, c)| (at, c.to_lowercase().next().unwrap_or(c)))
        .collect();
    let query: Vec<char> = query.chars().collect();
    let name = path.rfind(['/', '\\']).map_or(0, |i| i + 1);
    let from = chars.iter().position(|(at, _)| *at >= name).unwrap_or(0);
    let run = |from: usize| {
        (from..chars.len().saturating_sub(query.len() - 1))
            .find(|&start| chars[start..].iter().zip(&query).all(|((_, c), q)| c == q))
    };
    if let Some(start) = run(from).or_else(|| run(0)) {
        return chars[start..start + query.len()]
            .iter()
            .map(|(at, _)| *at)
            .collect();
    }
    let scatter = |from: usize| {
        let mut found = Vec::with_capacity(query.len());
        let mut rest = chars[from..].iter();
        for q in &query {
            let (at, _) = rest.find(|(_, c)| c == q)?;
            found.push(*at);
        }
        Some(found)
    };
    scatter(from).or_else(|| scatter(0)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{Match, filter_paths};

    fn indexes(paths: &[&str], query: &str) -> Vec<usize> {
        filter_paths(paths, query).iter().map(|m| m.index).collect()
    }

    fn positions(path: &str, query: &str) -> Vec<usize> {
        let found = filter_paths(&[path], query);
        assert_eq!(found.len(), 1, "{query:?} should match {path:?}");
        found[0].positions.clone()
    }

    #[test]
    fn keeps_only_the_paths_that_match() {
        let paths = ["src/main.rs", "README.md", "crates/app/changes.rs"];
        assert_eq!(indexes(&paths, "main"), [0]);
        assert_eq!(indexes(&paths, "chg"), [2]);
        assert_eq!(indexes(&paths, "md"), [1]);
    }

    #[test]
    fn highlights_a_run_and_a_scattered_match() {
        assert_eq!(positions("src/main.rs", "main"), [4, 5, 6, 7]);
        // Not contiguous anywhere: the letters in order, from the name first.
        assert_eq!(positions("src/main.rs", "mrs"), [4, 9, 10]);
        // Matches in the folder when the name has none.
        assert_eq!(positions("src/main.rs", "src"), [0, 1, 2]);
    }

    #[test]
    fn highlight_positions_are_byte_offsets_of_the_original_path() {
        assert_eq!(positions("docs/Ünïcode.txt", "ünï"), [5, 7, 8]);
    }

    #[test]
    fn ignores_case_in_the_query_and_the_path() {
        let paths = ["Readme.MD", "docs/readme.md"];
        assert_eq!(indexes(&paths, "README"), [0, 1]);
        assert_eq!(positions("Readme.MD", "readme"), [0, 1, 2, 3, 4, 5]);
        assert_eq!(positions("a/b.rs", "B.RS"), [2, 3, 4, 5]);
    }

    #[test]
    fn an_empty_query_keeps_every_path_in_order() {
        let paths = ["b.rs", "a.rs", "c/d.rs"];
        let all = vec![
            Match {
                index: 0,
                positions: vec![],
            },
            Match {
                index: 1,
                positions: vec![],
            },
            Match {
                index: 2,
                positions: vec![],
            },
        ];
        assert_eq!(filter_paths(&paths, ""), all);
        assert_eq!(filter_paths(&paths, "   "), all);
    }

    #[test]
    fn no_match_keeps_nothing() {
        assert!(filter_paths(&["a.rs", "b/c.rs"], "zzz").is_empty());
        assert!(filter_paths::<&str>(&[], "a").is_empty());
    }

    #[test]
    fn name_matches_rank_before_path_only_ones() {
        let paths = ["app/zzz.rs", "src/app.rs", "app/deeper/zzz.rs"];
        assert_eq!(indexes(&paths, "app"), [1, 0, 2]);
    }
}
