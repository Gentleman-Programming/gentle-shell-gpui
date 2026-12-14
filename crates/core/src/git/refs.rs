//! Refs for the Branches tab: branches, remotes, tags, stashes, worktrees and
//! submodules, ahead/behind counts, and the HEAD footer and snapshot models.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    Branch,
    Remote,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefEntry {
    pub kind: RefKind,
    /// Short name: `main`, `origin/main`, `v1.0`.
    pub name: String,
    /// The checked-out branch.
    pub current: bool,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// The upstream was deleted on the remote.
    pub gone: bool,
    pub sha: String,
    pub subject: String,
}

/// The `git for-each-ref --format` [`parse_refs`] reads.
pub const REF_FORMAT: &str = "--format=%(HEAD)%00%(refname)%00%(upstream:short)%00%(upstream:track)%00%(objectname:short)%00%(subject)";

/// Parse `git for-each-ref` with [`REF_FORMAT`]. A remote's symbolic `HEAD`
/// (`origin/HEAD`) is skipped.
pub fn parse_refs(raw: &str) -> Vec<RefEntry> {
    raw.lines()
        .filter_map(|line| {
            let mut f = line.split('\0');
            let head = f.next()?;
            let refname = f.next()?;
            let upstream = f.next().unwrap_or_default();
            let track = f.next().unwrap_or_default();
            let sha = f.next().unwrap_or_default();
            let subject = f.next().unwrap_or_default();
            let (kind, name) = if let Some(name) = refname.strip_prefix("refs/heads/") {
                (RefKind::Branch, name)
            } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
                if name.ends_with("/HEAD") {
                    return None;
                }
                (RefKind::Remote, name)
            } else {
                (RefKind::Tag, refname.strip_prefix("refs/tags/")?)
            };
            let (ahead, behind, gone) = parse_track(track);
            Some(RefEntry {
                kind,
                name: name.to_string(),
                current: head == "*",
                upstream: (!upstream.is_empty()).then(|| upstream.to_string()),
                ahead,
                behind,
                gone,
                sha: sha.to_string(),
                subject: subject.to_string(),
            })
        })
        .collect()
}

/// `%(upstream:track)`: `[ahead 2, behind 1]`, `[behind 3]`, `[gone]` or empty.
fn parse_track(track: &str) -> (u32, u32, bool) {
    let inner = track.trim().trim_start_matches('[').trim_end_matches(']');
    let (mut ahead, mut behind) = (0, 0);
    for part in inner.split(',').map(str::trim) {
        if let Some(n) = part.strip_prefix("ahead ") {
            ahead = n.parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            behind = n.parse().unwrap_or(0);
        }
    }
    (ahead, behind, inner == "gone")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    /// `stash@{0}`: what apply/pop/drop take.
    pub name: String,
    /// The branch it was made on, when git recorded one.
    pub branch: Option<String>,
    pub message: String,
}

/// Parse `git stash list --format=%gd%x00%gs`: `stash@{0}\0On main: msg`
/// or `stash@{1}\0WIP on main: abc1234 subject`.
pub fn parse_stashes(raw: &str) -> Vec<Stash> {
    raw.lines()
        .filter_map(|line| {
            let (name, subject) = line.split_once('\0')?;
            let (branch, message) = subject
                .strip_prefix("WIP on ")
                .or_else(|| subject.strip_prefix("On "))
                .and_then(|rest| rest.split_once(": "))
                .map_or((None, subject), |(b, m)| (Some(b.to_string()), m));
            Some(Stash {
                name: name.to_string(),
                branch,
                message: message.to_string(),
            })
        })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub head: Option<String>,
    /// Short branch name; `None` when detached or bare.
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    /// Locked (`git worktree lock`), with its reason; empty without one.
    pub locked: Option<String>,
    pub prunable: bool,
    /// The main worktree, the one git lists first.
    pub main: bool,
    /// Its folder is gone. git doesn't say so for a locked worktree (it is
    /// never prunable), so whoever can look at the folder fills this in.
    pub missing: bool,
}

/// Parse `git worktree list --porcelain`: blank-line separated blocks of
/// `worktree <path>`, `HEAD <sha>`, `branch <ref>`/`detached`, flags. The
/// first block is the main worktree (or a bare repository).
pub fn parse_worktrees(raw: &str) -> Vec<Worktree> {
    let mut out: Vec<Worktree> = Vec::new();
    for line in raw.lines() {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key == "worktree" {
            out.push(Worktree {
                path: PathBuf::from(value),
                ..Worktree::default()
            });
            continue;
        }
        let Some(tree) = out.last_mut() else {
            continue;
        };
        match key {
            "HEAD" => tree.head = Some(value.to_string()),
            "branch" => {
                tree.branch = Some(
                    value
                        .strip_prefix("refs/heads/")
                        .unwrap_or(value)
                        .to_string(),
                )
            }
            "detached" => tree.detached = true,
            "bare" => tree.bare = true,
            "locked" => tree.locked = Some(value.to_string()),
            "prunable" => tree.prunable = true,
            _ => {}
        }
    }
    if let Some(first) = out.first_mut() {
        first.main = !first.bare;
    }
    out
}

/// Where Gentle Shell's review keeps its candidate views: temporary,
/// read-only worktrees it makes and removes itself, at
/// `<git-common-dir>/gentle-ai/candidate-views/<id>`.
pub fn candidate_views(common_dir: &Path) -> PathBuf {
    common_dir.join("gentle-ai").join("candidate-views")
}

/// The worktrees to list from the one at `current` (its top level), out of
/// every one git lists ([`parse_worktrees`]): the main one and the other
/// linked ones, without `current` itself, a bare repository's entry
/// (nothing to open) or Gentle Shell's review candidate views under
/// `common_dir` ([`candidate_views`]). Paths compare in the form git prints
/// them.
pub fn other_worktrees(all: Vec<Worktree>, current: &Path, common_dir: &Path) -> Vec<Worktree> {
    let views = candidate_views(common_dir);
    all.into_iter()
        .filter(|tree| !tree.bare && tree.path != current && !tree.path.starts_with(&views))
        .collect()
}

/// What a worktree's folder holds besides its commits, from
/// `git status --porcelain=v1 -z --ignored` run in it: what makes
/// `git worktree remove` refuse (modified and untracked files) and what it
/// deletes without asking (ignored files).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderContents {
    /// Tracked files with changes, staged or not.
    pub modified: usize,
    pub untracked: usize,
    /// Ignored files, and folders git reports whole (`node_modules/`).
    pub ignored: Vec<String>,
}

impl FolderContents {
    /// `git worktree remove` refuses without `--force`, which the app
    /// doesn't offer.
    pub fn blocks_removal(&self) -> bool {
        self.modified + self.untracked > 0
    }

    /// "2 modified files and 1 untracked file"; empty when neither.
    fn changes(&self) -> String {
        let counts: Vec<String> = [(self.modified, "modified"), (self.untracked, "untracked")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, kind)| format!("{n} {kind} {}", if n == 1 { "file" } else { "files" }))
            .collect();
        counts.join(" and ")
    }

    /// The Remove worktree dialog's note, after what it deletes: what stops
    /// git, and the ignored files that go with the folder.
    pub fn removal_note(&self) -> String {
        let mut note = String::new();
        if self.blocks_removal() {
            note.push_str(&format!(
                "It has {}, so git won't remove it: commit, stash or delete them first. ",
                self.changes()
            ));
        }
        const SHOWN: usize = 3;
        match self.ignored.len() {
            0 => note.push_str("Ignored files, such as .env, would go with it; it has none."),
            n => {
                let mut names = self.ignored[..n.min(SHOWN)].join(", ");
                if n > SHOWN {
                    names.push_str(&format!(" and {} more", n - SHOWN));
                }
                note.push_str(&format!("Its ignored files go with it: {names}."));
            }
        }
        note
    }

    /// Why `git worktree remove` refused, in place of git's `use --force`.
    pub fn refusal(&self) -> String {
        format!(
            "The worktree stays: it has {}. Commit, stash or delete them, then remove it again.",
            self.changes()
        )
    }
}

/// Parse `git status --porcelain=v1 -z --ignored` into [`FolderContents`].
/// A rename or copy carries its source as an extra field, skipped.
pub fn parse_folder_contents(raw: &str) -> FolderContents {
    let mut contents = FolderContents::default();
    let mut fields = raw.split('\0').filter(|f| !f.is_empty());
    while let Some(entry) = fields.next() {
        let (Some(code), Some(path)) = (entry.get(..2), entry.get(3..)) else {
            continue;
        };
        match code {
            "??" => contents.untracked += 1,
            "!!" => contents.ignored.push(path.to_string()),
            _ => {
                if code.contains(['R', 'C']) {
                    fields.next();
                }
                contents.modified += 1;
            }
        }
    }
    contents
}

/// Where a new worktree for `branch` goes: `<repo>.worktrees/<branch>` next
/// to the main worktree `main`, with the branch's `/` as `-` so it stays one
/// folder. Outside the repository, so it never shows up in its status. A
/// name `taken` gets `-2`, `-3`, … appended.
pub fn worktree_path(main: &Path, branch: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let repo = main
        .file_name()
        .map_or_else(|| "repo".into(), |name| name.to_string_lossy());
    let parent = main.parent().unwrap_or(main);
    let base = parent.join(format!("{repo}.worktrees"));
    let leaf = worktree_leaf(branch);
    let first = base.join(&leaf);
    if !taken(&first) {
        return first;
    }
    (2..)
        .map(|n| base.join(format!("{leaf}-{n}")))
        .find(|path| !taken(path))
        .expect("an unbounded range yields a free name")
}

/// [`worktree_path`] for a repository on another machine, whose main
/// worktree `main` is a path there ([`crate::remote_path`]): `/` between
/// names whatever this computer uses. A name taken there is git's to
/// refuse.
pub fn worktree_path_there(main: &str, branch: &str) -> String {
    use crate::remote_path;
    let repo = remote_path::file_name(main).unwrap_or("repo");
    let parent = remote_path::parent(main).unwrap_or(main);
    let base = remote_path::join(parent, &format!("{repo}.worktrees"));
    remote_path::join(&base, &worktree_leaf(branch))
}

/// The folder name of a worktree for `branch`: its `/` (and `\`, `:`) as
/// `-`, so it stays one folder.
fn worktree_leaf(branch: &str) -> String {
    let leaf: String = branch
        .trim_matches('/')
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':') {
                '-'
            } else {
                c
            }
        })
        .collect();
    if leaf.is_empty() {
        "worktree".into()
    } else {
        leaf
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submodule {
    pub path: String,
    pub sha: String,
    /// ` ` in sync, `-` not initialized, `+` checked out at another commit,
    /// `U` merge conflicts.
    pub state: char,
    pub describe: Option<String>,
}

/// Parse `git submodule status`: `<state><sha> <path>[ (<describe>)]`.
pub fn parse_submodules(raw: &str) -> Vec<Submodule> {
    raw.lines()
        .filter_map(|line| {
            let mut chars = line.chars();
            let state = chars.next()?;
            let (sha, rest) = chars.as_str().split_once(' ')?;
            let (path, describe) = match rest.strip_suffix(')').and_then(|r| r.rsplit_once(" (")) {
                Some((path, describe)) => (path, Some(describe.to_string())),
                None => (rest, None),
            };
            Some(Submodule {
                path: path.to_string(),
                sha: sha.to_string(),
                state,
                describe,
            })
        })
        .collect()
}

/// Parse `git rev-list --left-right --count A...B`: `(left only, right only)`.
pub fn parse_left_right(raw: &str) -> Option<(u32, u32)> {
    let mut parts = raw.split_whitespace();
    let left = parts.next()?.parse().ok()?;
    let right = parts.next()?.parse().ok()?;
    Some((left, right))
}

/// HEAD as the Branches footer shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeadInfo {
    /// `None` on a detached HEAD.
    pub branch: Option<String>,
    /// Short commit id; `None` before the first commit.
    pub sha: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub commits: u64,
    /// Tracked files have uncommitted changes (a checkout may refuse).
    pub dirty: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefsSnapshot {
    pub head: HeadInfo,
    pub branches: Vec<RefEntry>,
    pub remotes: Vec<RefEntry>,
    pub tags: Vec<RefEntry>,
    pub stashes: Vec<Stash>,
    /// The other worktrees, the main one included ([`other_worktrees`]).
    pub worktrees: Vec<Worktree>,
    pub submodules: Vec<Submodule>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_kinds_tracking_and_remote_head() {
        let raw = concat!(
            "*\0refs/heads/main\0origin/main\0[ahead 2, behind 1]\0abc1234\0feat: add x\n",
            " \0refs/heads/feature/old\0origin/feature/old\0[gone]\0def5678\0wip: thing\n",
            " \0refs/heads/local only\0\0\0beef123\0chore: y\n",
            " \0refs/remotes/origin/HEAD\0\0\0abc1234\0feat: add x\n",
            " \0refs/remotes/origin/main\0\0\0abc1234\0feat: add x\n",
            " \0refs/tags/v1.0.0\0\0\0fff0000\0Release 1.0.0\n",
        );
        let refs = parse_refs(raw);
        assert_eq!(refs.len(), 5);
        let main = &refs[0];
        assert!(main.current && main.kind == RefKind::Branch);
        assert_eq!(main.upstream.as_deref(), Some("origin/main"));
        assert_eq!((main.ahead, main.behind, main.gone), (2, 1, false));
        assert!(refs[1].gone && !refs[1].current);
        assert_eq!(refs[1].name, "feature/old");
        assert_eq!(refs[2].name, "local only");
        assert_eq!(
            (refs[2].upstream.clone(), refs[2].sha.as_str()),
            (None, "beef123")
        );
        assert_eq!(
            (refs[3].kind, refs[3].name.as_str()),
            (RefKind::Remote, "origin/main")
        );
        assert_eq!(
            (refs[4].kind, refs[4].subject.as_str()),
            (RefKind::Tag, "Release 1.0.0")
        );
    }

    #[test]
    fn stash_list_messages_and_branches() {
        let raw = "stash@{0}\0On main: half-done refactor\nstash@{1}\0WIP on feature/x: abc1234 feat: thing\nstash@{2}\0autostash\n";
        let stashes = parse_stashes(raw);
        assert_eq!(stashes.len(), 3);
        assert_eq!(stashes[0].name, "stash@{0}");
        assert_eq!(stashes[0].branch.as_deref(), Some("main"));
        assert_eq!(stashes[0].message, "half-done refactor");
        assert_eq!(stashes[1].branch.as_deref(), Some("feature/x"));
        assert_eq!(stashes[1].message, "abc1234 feat: thing");
        assert_eq!(
            (stashes[2].branch.clone(), stashes[2].message.as_str()),
            (None, "autostash")
        );
    }

    #[test]
    fn worktree_porcelain_blocks() {
        let raw = concat!(
            "worktree /Users/me/repo\nHEAD 1111111111111111111111111111111111111111\nbranch refs/heads/main\n\n",
            "worktree /Users/me/repo wt/feature\nHEAD 2222222222222222222222222222222222222222\nbranch refs/heads/feature/a\nlocked\n\n",
            "worktree /tmp/detached\nHEAD 3333333333333333333333333333333333333333\ndetached\nprunable gitdir file points to non-existent location\n\n",
            "worktree /Volumes/usb/spike\nHEAD 4444444444444444444444444444444444444444\nbranch refs/heads/spike\nlocked on the usb drive\n\n",
        );
        let trees = parse_worktrees(raw);
        assert_eq!(trees.len(), 4);
        assert_eq!(trees[0].branch.as_deref(), Some("main"));
        assert!(trees[0].main && !trees[1].main);
        assert_eq!(trees[1].path, PathBuf::from("/Users/me/repo wt/feature"));
        assert_eq!(trees[1].branch.as_deref(), Some("feature/a"));
        assert_eq!(trees[1].locked.as_deref(), Some(""));
        assert!(trees[2].detached && trees[2].prunable && trees[2].branch.is_none());
        assert_eq!(trees[2].locked, None);
        assert_eq!(trees[3].locked.as_deref(), Some("on the usb drive"));
    }

    #[test]
    fn a_bare_repository_has_no_main_worktree() {
        let raw = "worktree /srv/repo.git\nbare\n\nworktree /srv/wt\nHEAD 1111111111111111111111111111111111111111\nbranch refs/heads/x\n\n";
        let trees = parse_worktrees(raw);
        assert!(trees[0].bare && !trees[0].main && !trees[1].main);
        let listed = other_worktrees(trees, Path::new("/srv/wt"), Path::new("/srv/repo.git"));
        assert!(listed.is_empty());
    }

    #[test]
    fn other_worktrees_from_the_main_or_a_linked_one() {
        let tree = |path: &str, main: bool| Worktree {
            path: PathBuf::from(path),
            main,
            ..Worktree::default()
        };
        let all = vec![
            tree("/code/shop", true),
            tree("/code/shop.worktrees/login", false),
            tree("/code/shop.worktrees/signup", false),
            tree("/code/shop/.git/gentle-ai/candidate-views/0b1c", false),
            tree("/code/shop/.git/gentle-ai/notes", false),
        ];
        let paths = |current: &str| -> Vec<PathBuf> {
            other_worktrees(
                all.clone(),
                Path::new(current),
                Path::new("/code/shop/.git"),
            )
            .into_iter()
            .map(|t| t.path)
            .collect()
        };
        // From the main one: the linked ones, no review candidate view.
        assert_eq!(
            paths("/code/shop"),
            vec![
                PathBuf::from("/code/shop.worktrees/login"),
                PathBuf::from("/code/shop.worktrees/signup"),
                PathBuf::from("/code/shop/.git/gentle-ai/notes"),
            ]
        );
        // From a linked one: the main one and the others, not itself.
        assert_eq!(
            paths("/code/shop.worktrees/login/"),
            vec![
                PathBuf::from("/code/shop"),
                PathBuf::from("/code/shop.worktrees/signup"),
                PathBuf::from("/code/shop/.git/gentle-ai/notes"),
            ]
        );
    }

    #[test]
    fn folder_contents_and_what_removal_says() {
        let raw = " M src/a.rs\0R  new.rs\0old.rs\0?? scratch.txt\0!! .env\0!! node_modules/\0!! debug.log\0!! target/\0";
        let contents = parse_folder_contents(raw);
        assert_eq!((contents.modified, contents.untracked), (2, 1));
        assert_eq!(
            contents.ignored,
            vec![".env", "node_modules/", "debug.log", "target/"]
        );
        assert!(contents.blocks_removal());
        assert_eq!(
            contents.removal_note(),
            "It has 2 modified files and 1 untracked file, so git won't remove it: commit, \
             stash or delete them first. Its ignored files go with it: .env, node_modules/, \
             debug.log and 1 more."
        );
        assert_eq!(
            contents.refusal(),
            "The worktree stays: it has 2 modified files and 1 untracked file. Commit, stash \
             or delete them, then remove it again."
        );
        let only_ignored = parse_folder_contents("!! .env\0");
        assert!(!only_ignored.blocks_removal());
        assert_eq!(
            only_ignored.removal_note(),
            "Its ignored files go with it: .env."
        );
        let clean = parse_folder_contents("");
        assert_eq!(
            clean.removal_note(),
            "Ignored files, such as .env, would go with it; it has none."
        );
    }

    #[test]
    fn new_worktrees_go_beside_the_repository() {
        let main = Path::new("/code/app");
        assert_eq!(
            worktree_path(main, "feature/login", |_| false),
            PathBuf::from("/code/app.worktrees/feature-login")
        );
        // A folder already there is never reused.
        let taken = [
            PathBuf::from("/code/app.worktrees/fix"),
            PathBuf::from("/code/app.worktrees/fix-2"),
        ];
        assert_eq!(
            worktree_path(main, "fix", |p| taken.iter().any(|t| t == p)),
            PathBuf::from("/code/app.worktrees/fix-3")
        );
    }

    /// Another machine's: `/` between names on every computer.
    #[test]
    fn new_worktrees_there_go_beside_the_repository_with_slashes() {
        assert_eq!(
            worktree_path_there("/home/user/demo", "feature/login"),
            "/home/user/demo.worktrees/feature-login"
        );
        assert_eq!(
            worktree_path_there("/home/user/demo/", ""),
            "/home/user/demo.worktrees/worktree"
        );
    }

    #[test]
    fn submodule_status_lines() {
        let raw = " 1234567890abcdef1234567890abcdef12345678 vendor/lib (v1.2.0)\n-abcdefabcdefabcdefabcdefabcdefabcdefabcd third party/tool\n+fedcbafedcbafedcbafedcbafedcbafedcbafedc docs (heads/main)\n";
        let subs = parse_submodules(raw);
        assert_eq!(subs.len(), 3);
        assert_eq!((subs[0].state, subs[0].path.as_str()), (' ', "vendor/lib"));
        assert_eq!(subs[0].describe.as_deref(), Some("v1.2.0"));
        assert_eq!(
            (
                subs[1].state,
                subs[1].path.as_str(),
                subs[1].describe.clone()
            ),
            ('-', "third party/tool", None)
        );
        assert_eq!(subs[2].state, '+');
    }

    #[test]
    fn left_right_counts() {
        assert_eq!(parse_left_right("3\t5\n"), Some((3, 5)));
        assert_eq!(parse_left_right("0\t0"), Some((0, 0)));
        assert_eq!(parse_left_right(""), None);
    }
}
