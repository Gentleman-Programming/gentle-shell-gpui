//! Reading the store: what orders its files and the backward drain that
//! lists the prompts newest first, once each and never a hidden one. The
//! rules are the extension's (`store.ts`).

use std::collections::HashSet;

use super::identity::{self, identity};

/// One valid line of a store file.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub text: String,
    pub ts: Option<f64>,
}

/// What orders a file: its newest entry's `ts`, or its age when it has none.
pub fn file_sort_key(entries: &[Entry], mtime_ms: f64) -> f64 {
    let newest = entries
        .iter()
        .filter_map(|entry| entry.ts)
        .fold(0.0, f64::max);
    if newest > 0.0 { newest } else { mtime_ms }
}

/// The files in drain order: newest first by their key, empty files
/// dropped, ties keeping the given order.
pub fn sort_for_drain<T>(
    files: Vec<T>,
    key: impl Fn(&T) -> f64,
    is_empty: impl Fn(&T) -> bool,
) -> Vec<T> {
    let mut keyed: Vec<(T, f64)> = files
        .into_iter()
        .filter(|file| !is_empty(file))
        .map(|file| {
            let sort_key = key(&file);
            (file, sort_key)
        })
        .collect();
    keyed.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    keyed.into_iter().map(|(file, _)| file).collect()
}

/// The prompts of the files, each read from its last line backward: newest
/// first, each identity once (the first one wins), never a hidden one, at
/// most `limit`.
pub fn drain<'a, I>(
    files: I,
    limit: usize,
    hidden: &HashSet<String>,
    hash: impl Fn(&str) -> String,
) -> Vec<Entry>
where
    I: IntoIterator<Item = &'a [Entry]>,
{
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entries in files {
        for entry in entries.iter().rev() {
            let key = identity(&entry.text);
            if seen.contains(&key) || identity::is_hidden(hidden, &entry.text, &hash) {
                continue;
            }
            seen.insert(key);
            out.push(entry.clone());
            if out.len() >= limit {
                return out;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(text: &str, ts: Option<f64>) -> Entry {
        Entry {
            text: text.to_string(),
            ts,
        }
    }

    /// Stands in for the digest: the tests need a function, not a hash.
    fn hash(text: &str) -> String {
        text.to_string()
    }

    fn texts(found: &[Entry]) -> Vec<&str> {
        found.iter().map(|entry| entry.text.as_str()).collect()
    }

    #[test]
    fn a_file_is_ordered_by_its_newest_entry_else_by_its_age() {
        let entries = [
            entry("a", Some(5.0)),
            entry("b", Some(9.0)),
            entry("c", None),
        ];
        assert_eq!(file_sort_key(&entries, 100.0), 9.0);
        assert_eq!(file_sort_key(&[entry("a", None)], 100.0), 100.0);
        assert_eq!(file_sort_key(&[entry("a", Some(0.0))], 100.0), 100.0);
    }

    #[test]
    fn files_drain_newest_first_and_empty_files_are_dropped() {
        let oldest = vec![entry("e", Some(1.0)), entry("f", Some(2.0))];
        let newest = vec![entry("a", Some(5.0)), entry("e", Some(6.0))];
        let empty: Vec<Entry> = Vec::new();
        let files = vec![oldest, empty, newest];
        let ordered = sort_for_drain(
            files,
            |file| file_sort_key(file, 0.0),
            |file| file.is_empty(),
        );
        let names: Vec<&str> = ordered.iter().map(|file| file[0].text.as_str()).collect();
        assert_eq!(names, ["a", "e"]);
    }

    #[test]
    fn the_drain_reads_each_file_backward_and_lists_a_prompt_once() {
        let oldest = [entry("e", Some(1.0)), entry("f", Some(2.0))];
        let newest = [entry("a", Some(5.0)), entry("e", Some(6.0))];
        let files: Vec<&[Entry]> = vec![&newest, &oldest];
        assert_eq!(
            texts(&drain(files.iter().copied(), 10, &HashSet::new(), hash)),
            ["e", "a", "f"]
        );
        assert_eq!(
            texts(&drain(files.iter().copied(), 2, &HashSet::new(), hash)),
            ["e", "a"]
        );
    }

    #[test]
    fn a_hidden_prompt_never_lists() {
        let entries = [entry("secret plan", Some(1.0)), entry("plain", Some(2.0))];
        let files: Vec<&[Entry]> = vec![&entries];
        let hidden = HashSet::from([identity::tombstone_key(&hash(&identity("SECRET  plan")))]);
        assert_eq!(
            texts(&drain(files.iter().copied(), 10, &hidden, hash)),
            ["plain"]
        );
    }
}
