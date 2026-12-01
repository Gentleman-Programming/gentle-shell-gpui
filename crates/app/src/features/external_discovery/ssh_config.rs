//! Read-only import of literal OpenSSH aliases. OpenSSH remains the authority
//! for HostName, User, Port, IdentityFile, ProxyJump and matching rules.
use std::{
    collections::{BTreeMap, HashSet},
    io::Read as _,
    path::{Component, Path, PathBuf},
};

use super::{Remote, ssh_auto::valid_host};

const MAX_FILES: usize = 128;
const MAX_FILE: u64 = 256 * 1024;
const MAX_ALIASES: usize = 256;
const MAX_DEPTH: usize = 12;
const MAX_EXPANSION: usize = 1024;

// SSH config accepts whitespace, quotes and an optional equals separator.
// Preserve Windows path backslashes; comments are ignored outside quotes.
fn words(line: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(|next| {
            matches!(*next, '"' | '\'' | '#' | '\\') || next.is_whitespace()
        }) {
            word.push(chars.next().unwrap_or_default());
            continue;
        }
        if let Some(delimiter) = quote {
            if c == delimiter { quote = None; } else { word.push(c); }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == '#' {
            break;
        } else if c.is_whitespace() || (c == '=' && result.is_empty()) {
            if !word.is_empty() { result.push(std::mem::take(&mut word)); }
        } else {
            word.push(c);
        }
    }
    if quote.is_some() { return Vec::new(); }
    if !word.is_empty() { result.push(word); }
    if result.get(1).is_some_and(|s| s == "=") { result.remove(1); }
    result
}

fn literal_alias(alias: &str) -> bool {
    valid_host(alias) && !alias.contains('@') && !alias.contains(':')
        && !alias.contains('*') && !alias.contains('?') && !alias.contains('!')
}

// Bounded wildcard matching for Include filename components. No shell or
// ssh -G is invoked: Match exec must not execute during import.
fn wildcard(pattern: &str, name: &str) -> bool {
    if pattern.len() > 512 || name.len() > 512 { return false; }
    let mut row = vec![false; name.len() + 1];
    row[0] = true;
    for p in pattern.bytes() {
        let mut next = vec![false; row.len()];
        if p == b'*' { next[0] = row[0]; }
        for (i, b) in name.bytes().enumerate() {
            next[i + 1] = match p {
                b'*' => row[i + 1] || next[i],
                b'?' => row[i],
                other => row[i] && other == b,
            };
        }
        row = next;
    }
    row[name.len()]
}

fn includes(pattern: &str, base: &Path, home: &Path) -> Vec<PathBuf> {
    let path = if let Some(rest) = pattern.strip_prefix("~/").or_else(|| pattern.strip_prefix("~\\")) {
        home.join(rest)
    } else {
        let path = Path::new(pattern);
        if path.is_absolute() { path.to_path_buf() } else { base.join(path) }
    };
    let mut candidates = vec![PathBuf::new()];
    let mut scanned = 0usize;
    for component in path.components() {
        let Component::Normal(part) = component else {
            for candidate in &mut candidates { candidate.push(component.as_os_str()); }
            continue;
        };
        let pattern = part.to_string_lossy();
        if !pattern.contains('*') && !pattern.contains('?') {
            for candidate in &mut candidates { candidate.push(part); }
            continue;
        }
        let mut next = Vec::new();
        for candidate in candidates {
            if next.len() >= MAX_FILES { break; }
            if let Ok(entries) = std::fs::read_dir(candidate) {
                for entry in entries {
                    scanned += 1;
                    if scanned > MAX_EXPANSION { return Vec::new(); }
                    let Ok(entry) = entry else { continue; };
                    if wildcard(&pattern, &entry.file_name().to_string_lossy()) {
                        next.push(entry.path());
                        if next.len() >= MAX_FILES { break; }
                    }
                }
            }
        }
        next.sort();
        next.truncate(MAX_FILES);
        candidates = next;
    }
    candidates
}

#[derive(Default)]
struct Scan {
    seen: HashSet<PathBuf>,
    aliases: BTreeMap<String, String>,
    partial: bool,
}

impl Scan {
    fn visit(&mut self, path: &Path, base: &Path, home: &Path, depth: usize) {
        if depth > MAX_DEPTH || self.seen.len() >= MAX_FILES {
            self.partial = true;
            return;
        }
        let Ok(path) = path.canonicalize() else { return; };
        if !self.seen.insert(path.clone()) { return; }
        let Ok(metadata) = std::fs::metadata(&path) else { self.partial = true; return; };
        if !metadata.is_file() || metadata.len() > MAX_FILE { self.partial = true; return; }
        let mut data = String::new();
        if std::fs::File::open(path)
            .and_then(|file| file.take(MAX_FILE + 1).read_to_string(&mut data)).is_err()
            || data.len() as u64 > MAX_FILE {
            self.partial = true;
            return;
        }
        for line in data.lines() {
            let tokens = words(line);
            let Some(key) = tokens.first() else { continue; };
            if key.eq_ignore_ascii_case("host") {
                for alias in &tokens[1..] {
                    if literal_alias(alias) {
                        if self.aliases.len() >= MAX_ALIASES { self.partial = true; break; }
                        self.aliases.entry(alias.to_ascii_lowercase()).or_insert_with(|| alias.clone());
                    }
                }
            } else if key.eq_ignore_ascii_case("include") {
                for pattern in &tokens[1..] {
                    // User config relative paths are relative to ~/.ssh, not
                    // the included file's directory (OpenSSH semantics).
                    if pattern.contains('[') || pattern.contains('%') || pattern.contains('$') {
                        self.partial = true;
                        continue;
                    }
                    for path in includes(pattern, base, home) {
                        self.visit(&path, base, home, depth + 1);
                    }
                }
            }
        }
    }
}

pub(super) struct Import {
    pub aliases: Vec<String>,
    pub partial: bool,
}

pub(super) fn discover() -> Result<Import, String> {
    let home = dirs::home_dir().ok_or("Could not resolve the SSH home directory")?;
    let base = home.join(".ssh");
    let mut scan = Scan::default();
    scan.visit(&base.join("config"), &base, &home, 0);
    Ok(Import { aliases: scan.aliases.into_values().collect(), partial: scan.partial })
}

pub(super) fn machine_id(host: &str, remotes: &[Remote]) -> String {
    let base: String = host.chars().map(|c| {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }
    }).collect();
    let base = if base.eq_ignore_ascii_case("local") { "remote-local".into() } else { base };
    let mut id = base.clone();
    let mut suffix = 2;
    while remotes.iter().any(|remote| remote.id == id) {
        id = format!("{base}-{suffix}");
        suffix += 1;
    }
    id
}

pub(super) fn add_alias(remotes: &mut Vec<Remote>, host: &str) -> bool {
    if remotes.len() >= 32 || !literal_alias(host)
        || remotes.iter().any(|r| r.host.eq_ignore_ascii_case(host)) {
        return false;
    }
    remotes.push(Remote {
        id: machine_id(host, remotes),
        host: host.to_owned(),
        cli: String::new(),
        node: None,
        password_auth: false,
        remember_password: false,
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_literal_hosts_not_patterns_or_comments() {
        assert_eq!(words("Host=alpha beta # comment"), ["Host", "alpha", "beta"]);
        assert_eq!(words("Include \"config dir/*.conf\""), ["Include", "config dir/*.conf"]);
        for pattern in ["*", "!blocked", "dev?", "foo*", "user@host", "-option"] {
            assert!(!literal_alias(pattern));
        }
        assert!(wildcard("*.conf", "team.conf"));
        assert!(!wildcard("*.conf", "team.txt"));
        assert!(wildcard("a?c", "abc"));
    }

    #[test]
    fn import_preserves_existing_password_machine_and_respects_limit() {
        let mut remotes = Vec::new();
        assert!(add_alias(&mut remotes, "first"));
        remotes[0].password_auth = true;
        remotes[0].remember_password = true;
        let saved = remotes[0].clone();
        assert!(!add_alias(&mut remotes, "FIRST"));
        assert_eq!(remotes[0], saved);
        for i in 1..32 {
            assert!(add_alias(&mut remotes, &format!("machine-{i}")));
        }
        assert_eq!(remotes.len(), 32);
        assert!(!add_alias(&mut remotes, "overflow"));
        assert_eq!(remotes.len(), 32);
    }

    #[test]
    fn scans_nested_includes_without_executing_match_and_deduplicates() {
        let root = std::env::temp_dir().join(format!("gsb-ssh-import-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let base = root.join(".ssh");
        std::fs::create_dir_all(base.join("config.d")).unwrap();
        std::fs::write(base.join("config"), "Host first * !blocked\nInclude config.d/*.conf\nMatch exec \"never execute this\"\n").unwrap();
        std::fs::write(base.join("config.d/a.conf"), "Host FIRST second\nInclude config\n").unwrap();
        let mut scan = Scan::default();
        scan.visit(&base.join("config"), &base, &root, 0);
        assert_eq!(scan.aliases.into_values().collect::<Vec<_>>(), ["first", "second"]);
        let mut remotes = Vec::new();
        assert!(add_alias(&mut remotes, "first"));
        assert!(!add_alias(&mut remotes, "FIRST"));
        assert!(add_alias(&mut remotes, "local"));
        assert_eq!(remotes[1].id, "remote-local");
        std::fs::remove_dir_all(root).unwrap();
    }
}
