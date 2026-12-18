//! Architecture docs as the `architecture-docs` skill keeps them: each
//! document's title from its front matter, and how current it is from the
//! skill's `docs-check --json` report.

use serde::Deserialize;

/// `docs-check.mjs --json`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct Report {
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Finding {
    /// Repository-relative, `/`-separated.
    pub file: String,
    pub kind: String,
    pub message: String,
    #[serde(default)]
    pub changed: Vec<String>,
}

/// How a document stands, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    /// Its code changed since it was last checked.
    Stale,
    /// Never checked against its code, or its check points nowhere.
    Unverified,
    /// Broken links, malformed diagrams or front matter.
    Issues,
    Current,
}

impl Standing {
    /// How the docs screen names it, in the interface language
    /// (`language::text`).
    pub fn label_key(self) -> &'static str {
        match self {
            Standing::Stale => "docs.standing.stale",
            Standing::Unverified => "docs.standing.unverified",
            Standing::Issues => "docs.standing.issues",
            Standing::Current => "docs.standing.current",
        }
    }
}

impl Report {
    pub fn parse(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }

    /// The findings about `file`.
    pub fn about<'a>(&'a self, file: &'a str) -> impl Iterator<Item = &'a Finding> + 'a {
        self.findings.iter().filter(move |f| f.file == file)
    }

    /// The worst thing said about `file`.
    pub fn standing(&self, file: &str) -> Standing {
        self.about(file)
            .map(|f| match f.kind.as_str() {
                "stale" => Standing::Stale,
                "unverified" | "source" => Standing::Unverified,
                _ => Standing::Issues,
            })
            .min()
            .unwrap_or(Standing::Current)
    }
}

/// One folder as a walk lists it: each entry's name and whether it is a
/// folder, and whether there were more than it gives (`truncated`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<(String, bool)>,
    pub truncated: bool,
}

/// The Markdown files a walk of `docs/` found, and whether some folder
/// below it couldn't be read, or was listed only in part, so the list may
/// miss some.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Walk {
    pub files: Vec<String>,
    pub incomplete: bool,
}

/// The Markdown files under a folder's `docs/`, as `/`-separated paths
/// relative to the folder (`docs/adr/0001-x.md`, as the report names them),
/// in path order. `list` lists one of its folders, named the same way
/// (`docs`, `docs/adr`); `None` when it can't be read. No `docs/` is no
/// documents; a folder below it that can't be read, or a listing cut short,
/// marks the walk incomplete. The same walk reads this computer's disk and
/// another machine's.
pub fn markdown_files(mut list: impl FnMut(&str) -> Option<Listing>) -> Walk {
    let mut walk = Walk::default();
    let mut folders = vec!["docs".to_string()];
    while let Some(folder) = folders.pop() {
        let Some(listing) = list(&folder) else {
            walk.incomplete |= folder != "docs";
            continue;
        };
        walk.incomplete |= listing.truncated;
        for (name, is_dir) in listing.entries {
            let path = format!("{folder}/{name}");
            if is_dir {
                folders.push(path);
            } else if name
                .rsplit_once('.')
                .is_some_and(|(stem, extension)| !stem.is_empty() && extension == "md")
            {
                walk.files.push(path);
            }
        }
    }
    walk.files.sort_by(|a, b| a.split('/').cmp(b.split('/')));
    walk
}

/// The documents of another machine's folder, from its walk of `docs/`
/// (`walk`) and why `docs/` itself couldn't be listed (`unlisted`), if it
/// couldn't. Then `folder` lists the folder itself, only then: no `docs`
/// in a whole listing is no documents; a `docs` there, or a listing cut
/// short (which can't tell it is missing), is `unlisted`'s reason; a
/// folder that can't be listed either is its own.
pub fn walked_there<E>(
    walk: Walk,
    unlisted: Option<E>,
    folder: impl FnOnce() -> Result<Listing, E>,
) -> Result<Walk, E> {
    let Some(why) = unlisted else {
        return Ok(walk);
    };
    let listing = folder()?;
    match listing.truncated || listing.entries.iter().any(|(name, _)| name == "docs") {
        true => Err(why),
        false => Ok(Walk::default()),
    }
}

/// What the focused pane works on, as Architecture docs chooses where to
/// act: a folder `F` of another machine (its key, `machine`; its name,
/// `name`), or nothing of another machine's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Focus<F> {
    /// No pane, or one of this computer's.
    Here,
    /// A diff or file of `machine`, in `folder` there.
    MachinePane { machine: String, folder: F },
    /// A shell on `machine`, in `folder` there once listed.
    Shell {
        machine: String,
        name: String,
        folder: Option<F>,
    },
    /// An agent following a session of `machine`, in its listed `folder`.
    Agent {
        machine: String,
        name: String,
        folder: Option<F>,
    },
}

/// Where Architecture docs acts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target<F> {
    /// The workspace's folder, on this computer.
    Here,
    /// A folder of another machine.
    There(F),
    /// Another machine, named, whose folder isn't known: refused, never
    /// this computer instead.
    Unknown(String),
}

/// Where Architecture docs acts for `focus`, with `shown` the shown tab's
/// session folder and its machine's key, when it follows one listed with
/// its folder. A pane of this machine's own server ([`THIS_MACHINE`]) is
/// this computer's. A diff, file or shell of a machine prefers the shown
/// tab's session folder on that same machine, as its Files do; an agent
/// acts in its own session's folder.
///
/// [`THIS_MACHINE`]: crate::remote_machines::THIS_MACHINE
pub fn target<F>(focus: Focus<F>, shown: Option<(String, F)>) -> Target<F> {
    let on = |machine: &str| {
        shown
            .filter(|(there, _)| there == machine)
            .map(|(_, folder)| folder)
    };
    match focus {
        Focus::Here => Target::Here,
        Focus::MachinePane { machine, .. }
        | Focus::Shell { machine, .. }
        | Focus::Agent { machine, .. }
            if machine == crate::remote_machines::THIS_MACHINE =>
        {
            Target::Here
        }
        Focus::MachinePane { machine, folder } => Target::There(on(&machine).unwrap_or(folder)),
        Focus::Shell {
            machine,
            name,
            folder,
        } => on(&machine)
            .or(folder)
            .map_or(Target::Unknown(name), Target::There),
        Focus::Agent { name, folder, .. } => folder.map_or(Target::Unknown(name), Target::There),
    }
}

/// How `gentle-shell install` of the skill ended, from what it printed and
/// its exit code (`None`: a signal stopped it, or it ran out of time):
/// `Ok` only on exit 0; else the last line it printed that isn't blank,
/// `None` when it printed none.
pub fn install_outcome(code: Option<i32>, output: &str) -> Result<(), Option<String>> {
    match code {
        Some(0) => Ok(()),
        _ => Err(last_line(output)),
    }
}

/// The last line of `output` that isn't blank, trimmed: what a failure
/// shows of what was printed.
pub fn last_line(output: &str) -> Option<String> {
    output
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// `title:` from a document's front matter, if it has one.
pub fn title(text: &str) -> Option<&str> {
    let body = text.strip_prefix("---")?.trim_start_matches(['\r', '\n']);
    let end = body.find("\n---")?;
    body[..end].lines().find_map(|line| {
        let value = line.strip_prefix("title:")?.trim();
        let value = value.trim_matches(|c| c == '"' || c == '\'');
        (!value.is_empty()).then_some(value)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_stands_by_its_worst_finding() {
        let report = Report::parse(
            r#"{"head":"7d9fad6","documents":3,"findings":[
                {"file":"docs/a.md","kind":"link","message":"Broken link: x.md"},
                {"file":"docs/a.md","kind":"stale","message":"2 source file(s) changed","changed":["src/x.ts"]},
                {"file":"docs/b.md","kind":"source","message":"Source `src/gone.ts` does not exist."},
                {"file":"docs/c.md","kind":"mermaid","message":"A fenced block is not closed."}
            ]}"#,
        )
        .unwrap();
        assert_eq!(report.standing("docs/a.md"), Standing::Stale);
        assert_eq!(report.standing("docs/b.md"), Standing::Unverified);
        assert_eq!(report.standing("docs/c.md"), Standing::Issues);
        assert_eq!(report.standing("docs/d.md"), Standing::Current);
        assert_eq!(report.about("docs/a.md").count(), 2);
        assert!(Report::parse("docs-check: not json").is_none());
    }

    #[test]
    fn the_documents_are_every_markdown_file_under_docs() {
        let tree = |gone: bool, cut: bool| {
            move |folder: &str| -> Option<Listing> {
                let entries: &[(&str, bool)] = match folder {
                    "docs" => &[
                        ("a.md", false),
                        ("a", true),
                        ("a-b.md", false),
                        ("notes.txt", false),
                        (".md", false),
                    ],
                    "docs/a" => &[("x.md", false), ("deep", true), ("gone", true)],
                    "docs/a/deep" => &[("y.md", false)],
                    "docs/a/gone" if !gone => &[],
                    _ => return None,
                };
                Some(Listing {
                    entries: entries.iter().map(|(n, d)| (n.to_string(), *d)).collect(),
                    truncated: cut && folder == "docs/a/deep",
                })
            }
        };
        // Folders sort by name before what only starts like them.
        let files = [
            "docs/a/deep/y.md",
            "docs/a/x.md",
            "docs/a-b.md",
            "docs/a.md",
        ];
        let whole = markdown_files(tree(false, false));
        assert_eq!(whole.files, files);
        assert!(!whole.incomplete);
        // A folder below docs/ that can't be read, or one listed in part:
        // what was found, said to be incomplete.
        let unread = markdown_files(tree(true, false));
        assert_eq!(unread.files, files);
        assert!(unread.incomplete);
        assert!(markdown_files(tree(false, true)).incomplete);
        // No docs/ at all: no documents, nothing missing.
        assert_eq!(markdown_files(|_| None), Walk::default());
    }

    #[test]
    fn another_machines_docs_are_none_only_when_its_folder_lacks_them() {
        let found = Walk {
            files: vec!["docs/a.md".into()],
            incomplete: false,
        };
        let folder = |names: &[&str], truncated: bool| {
            let listing = Listing {
                entries: names.iter().map(|name| (name.to_string(), true)).collect(),
                truncated,
            };
            move || -> Result<Listing, &'static str> { Ok(listing) }
        };
        // docs/ listed: its walk, the folder never asked.
        assert_eq!(
            walked_there(found.clone(), None, || -> Result<Listing, &str> {
                panic!("the folder was listed")
            }),
            Ok(found)
        );
        // docs/ couldn't be listed, and the folder has none: no documents.
        assert_eq!(
            walked_there(Walk::default(), Some("denied"), folder(&["src"], false)),
            Ok(Walk::default())
        );
        // It has one, or its listing was cut short: docs/'s reason.
        assert_eq!(
            walked_there(Walk::default(), Some("denied"), folder(&["docs"], false)),
            Err("denied")
        );
        assert_eq!(
            walked_there(Walk::default(), Some("denied"), folder(&["src"], true)),
            Err("denied")
        );
        // The folder can't be listed either: its own reason.
        assert_eq!(
            walked_there(Walk::default(), Some("denied"), || Err("gone")),
            Err("gone")
        );
    }

    fn there(path: &str) -> Option<(String, String)> {
        Some(("ssh://box".to_string(), path.to_string()))
    }

    #[test]
    fn docs_act_where_the_focused_pane_works() {
        let here = crate::remote_machines::THIS_MACHINE.to_string();
        let shell = |machine: &str, folder: Option<&str>| Focus::Shell {
            machine: machine.to_string(),
            name: "box".to_string(),
            folder: folder.map(str::to_string),
        };
        let agent = |folder: Option<&str>| Focus::Agent {
            machine: "ssh://box".to_string(),
            name: "box".to_string(),
            folder: folder.map(str::to_string),
        };
        let pane = |machine: &str| Focus::MachinePane {
            machine: machine.to_string(),
            folder: "/srv/pane".to_string(),
        };
        let there_at = |path: &str| Target::There(path.to_string());
        // This computer: no pane of another machine's.
        assert_eq!(target::<String>(Focus::Here, None), Target::Here);
        assert_eq!(target(Focus::Here, there("/srv/shown")), Target::Here);
        // An agent of another machine: its own folder there, or refused.
        assert_eq!(
            target(agent(Some("/srv/app")), there("/srv/shown")),
            there_at("/srv/app")
        );
        assert_eq!(
            target(agent(None), there("/srv/shown")),
            Target::Unknown("box".into())
        );
        // A diff or file there: the shown tab's folder on that machine first.
        assert_eq!(
            target(pane("ssh://box"), there("/srv/shown")),
            there_at("/srv/shown")
        );
        assert_eq!(
            target(pane("ssh://other"), there("/srv/shown")),
            there_at("/srv/pane")
        );
        assert_eq!(target(pane("ssh://box"), None), there_at("/srv/pane"));
        // A shell there: the shown tab's folder, its own, else refused.
        assert_eq!(
            target(shell("ssh://box", None), there("/srv/shown")),
            there_at("/srv/shown")
        );
        assert_eq!(
            target(shell("ssh://box", Some("/srv/sh")), None),
            there_at("/srv/sh")
        );
        assert_eq!(
            target(shell("ssh://box", None), None),
            Target::Unknown("box".into())
        );
        // This machine's own server is this computer.
        assert_eq!(target(shell(&here, None), None), Target::Here);
        assert_eq!(target(shell(&here, Some("/srv/sh")), None), Target::Here);
        assert_eq!(target(pane(&here), None), Target::Here);
    }

    #[test]
    fn an_install_works_only_when_it_exits_zero() {
        assert_eq!(install_outcome(Some(0), "warning: x\n"), Ok(()));
        assert_eq!(
            install_outcome(Some(1), "cloning…\n  fatal: no repo  \n\n"),
            Err(Some("fatal: no repo".into()))
        );
        // Stopped by a signal or out of time.
        assert_eq!(
            install_outcome(None, "cloning…\n"),
            Err(Some("cloning…".into()))
        );
        // Nothing printed: the caller says it in its own words.
        assert_eq!(install_outcome(Some(2), " \n"), Err(None));
        assert_eq!(
            last_line("box: the machine didn't answer"),
            Some("box: the machine didn't answer".into())
        );
    }

    #[test]
    fn the_title_comes_from_front_matter_only() {
        assert_eq!(
            title("---\ntitle: \"Payments — states\"\nowner: x\n---\n# H\n"),
            Some("Payments — states")
        );
        assert_eq!(title("---\nowner: x\n---\ntitle: not this\n"), None);
        assert_eq!(title("# No front matter\n"), None);
    }
}
