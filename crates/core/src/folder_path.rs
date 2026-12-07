//! A folder path typed into the switcher's Workspaces search (`~/pro`,
//! `./sample`, `/srv/`, `C:\code`): whether the text is a path rather than
//! a workspace name, which folder it lists, and what Tab (complete a
//! subfolder) and Shift+Tab (go to the parent) turn it into.

use crate::backend::Backend;

/// A typed path, split where its last separator ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderQuery {
    /// The folder whose subfolders are listed, as this computer reads it:
    /// `~` and relative parts resolved, `.` and `..` removed.
    pub dir: String,
    /// The text as typed up to and including its last separator (`~` alone
    /// reads as `~/`, a bare drive `C:` as `C:\`).
    pub prefix: String,
    /// What follows: filters the listed folder's subfolders.
    pub filter: String,
}

/// The folder query `typed` names, or `None` when it is not a path (then it
/// is a workspace name). A path starts with `~` (alone or `~/`), `./`, `../`
/// or is absolute as [`crate::explorer::typed_path`] reads it; on Windows
/// `\` works as well as `/`. `~` is `home`, a relative path starts at
/// `base`. `windows` is whether this computer runs Windows.
pub fn query(
    typed: &str,
    home: &str,
    base: &str,
    backend: &Backend,
    windows: bool,
) -> Option<FolderQuery> {
    let text = typed.trim();
    let text = ['"', '\'']
        .iter()
        .find_map(|q| text.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(text)
        .trim();
    let seps: &[char] = if windows { &['/', '\\'] } else { &['/'] };
    let (prefix, filter) = match text.rfind(seps) {
        Some(at) => (text[..=at].to_string(), text[at + 1..].to_string()),
        None if text == "~" => ("~/".to_string(), String::new()),
        None if windows && is_drive(text) => (format!("{text}\\"), String::new()),
        None => return None,
    };
    let starts = |lead: &str| {
        seps.iter()
            .any(|sep| prefix.starts_with(&format!("{lead}{sep}")))
    };
    let sep = separator(windows);
    let dir = if starts("~") {
        if home.is_empty() {
            return None;
        }
        normalize(&format!("{home}{sep}{}", &prefix[2..]), windows)
    } else if starts(".") || starts("..") {
        normalize(&format!("{base}{sep}{prefix}"), windows)
    } else {
        normalize(
            &crate::explorer::typed_path(&prefix, backend, windows)?,
            windows,
        )
    };
    Some(FolderQuery {
        dir,
        prefix,
        filter,
    })
}

/// `C:` alone.
fn is_drive(text: &str) -> bool {
    matches!(text.as_bytes(), [drive, b':'] if drive.is_ascii_alphabetic())
}

fn separator(windows: bool) -> char {
    if windows { '\\' } else { '/' }
}

/// `path`'s root: `/`; on Windows `C:\`, `\\server\share\` or their `\\?\`
/// forms (always ending in `\`). Empty for a relative path.
fn root(path: &str, windows: bool) -> String {
    if !windows {
        return if path.starts_with('/') { "/" } else { "" }.to_string();
    }
    let (lead, parts) = if path.starts_with(r"\\?\UNC\") {
        (8, 2)
    } else if path.starts_with(r"\\?\") {
        (4, 1)
    } else if path.starts_with(r"\\") {
        (2, 2)
    } else if path.get(..2).is_some_and(is_drive) {
        (0, 1)
    } else {
        return String::new();
    };
    let mut end = lead;
    for _ in 0..parts {
        match path[end..].find('\\') {
            Some(at) => end += at + 1,
            None => end = path.len(),
        }
    }
    let mut root = path[..end].to_string();
    if !root.ends_with('\\') {
        root.push('\\');
    }
    root
}

/// `path` with `.` and `..` resolved by name (never above its root), no
/// repeated or trailing separator; on Windows every `/` becomes `\`.
fn normalize(path: &str, windows: bool) -> String {
    let sep = separator(windows);
    let path = if windows {
        path.replace('/', r"\")
    } else {
        path.to_string()
    };
    let root = root(&path, windows);
    let rest = path.get(root.len()..).unwrap_or_default();
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split(sep) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    root + &parts.join(&sep.to_string())
}

impl FolderQuery {
    /// The text Tab leaves for the subfolder `name`: the typed prefix, the
    /// name and the prefix's own separator, so that folder is listed next.
    pub fn complete(&self, name: &str) -> String {
        format!("{}{name}{}", self.prefix, self.separator())
    }

    /// The separator the user typed last (the one ending the prefix).
    fn separator(&self) -> char {
        self.prefix.chars().last().unwrap_or('/')
    }

    /// The text Shift+Tab leaves: the listed folder's parent, written from
    /// `~` when it is in `home` (in `backend`'s WSL distro, as its Linux
    /// path), absolute otherwise. `None` when the listed folder is a root.
    pub fn parent(&self, home: &str, backend: &Backend, windows: bool) -> Option<String> {
        if root(&self.dir, windows) == self.dir {
            return None;
        }
        let parent = normalize(&format!("{}{}..", self.dir, separator(windows)), windows);
        let with_sep = |path: String, sep: char| {
            if path.ends_with(sep) {
                path
            } else {
                format!("{path}{sep}")
            }
        };
        if let Some(linux) = backend.distro_path(&parent) {
            return Some(with_sep(linux, '/'));
        }
        let sep = self.separator();
        if !home.is_empty() {
            let (at, home) = (
                crate::paths::normalize(&parent),
                crate::paths::normalize(home),
            );
            if crate::paths::same(&at, &home, windows) {
                return Some(format!("~{sep}"));
            }
            if let Some(rest) = crate::paths::strip_dir(&at, &home, windows) {
                return Some(format!(
                    "~{sep}{}{sep}",
                    rest.replace('/', &sep.to_string())
                ));
            }
        }
        let parent = if windows && sep == '/' {
            parent.replace('\\', "/")
        } else {
            parent
        };
        Some(with_sep(parent, sep))
    }
}

#[cfg(test)]
mod tests {
    use super::{FolderQuery, query};
    use crate::backend::Backend;

    const HOME: &str = "/home/me";
    const BASE: &str = "/home/me/projects/app";

    fn unix(typed: &str) -> Option<FolderQuery> {
        query(typed, HOME, BASE, &Backend::Local, false)
    }

    fn q(dir: &str, prefix: &str, filter: &str) -> Option<FolderQuery> {
        Some(FolderQuery {
            dir: dir.into(),
            prefix: prefix.into(),
            filter: filter.into(),
        })
    }

    #[test]
    fn a_path_from_home_lists_the_folder_its_last_separator_ends() {
        assert_eq!(unix("~"), q(HOME, "~/", ""));
        assert_eq!(unix("~/"), q(HOME, "~/", ""));
        assert_eq!(unix("~/pro"), q(HOME, "~/", "pro"));
        assert_eq!(
            unix("~/projects/"),
            q("/home/me/projects", "~/projects/", "")
        );
        assert_eq!(
            unix("~/projects/gen"),
            q("/home/me/projects", "~/projects/", "gen")
        );
        assert_eq!(
            unix("~/projects/../docs/x"),
            q("/home/me/docs", "~/projects/../docs/", "x")
        );
    }

    #[test]
    fn an_absolute_path_lists_its_folder() {
        assert_eq!(unix("/abs/x"), q("/abs", "/abs/", "x"));
        assert_eq!(unix("/"), q("/", "/", ""));
        assert_eq!(unix(" /srv/data/ "), q("/srv/data", "/srv/data/", ""));
        assert_eq!(unix("/a/./b/../c/"), q("/a/c", "/a/./b/../c/", ""));
        assert_eq!(unix("/../../x"), q("/", "/../../", "x"));
    }

    /// `./` and `../` start at the focused pane's folder (S5).
    #[test]
    fn a_relative_path_starts_at_the_base_folder() {
        assert_eq!(unix("./a"), q(BASE, "./", "a"));
        assert_eq!(unix("../a"), q("/home/me/projects", "../", "a"));
        assert_eq!(
            unix("./sample-project/"),
            q(
                "/home/me/projects/app/sample-project",
                "./sample-project/",
                ""
            )
        );
        assert_eq!(unix("../../../../../x"), q("/", "../../../../../", "x"));
    }

    /// Anything else stays a workspace name, as before.
    #[test]
    fn a_name_is_not_a_path() {
        for typed in [
            "gentle", "src", ".git", "", "  ", "~me", ".", "..", "a/b", r".\a", r"C:\x", "C:",
        ] {
            assert_eq!(unix(typed), None, "{typed:?}");
        }
        assert_eq!(query("~", "", BASE, &Backend::Local, false), None);
    }

    const WIN_HOME: &str = r"C:\Users\me";
    const WIN_BASE: &str = r"C:\code\app";

    fn wsl() -> Backend {
        Backend::Wsl {
            distro: "Ubuntu".into(),
        }
    }

    fn windows(typed: &str) -> Option<FolderQuery> {
        query(typed, WIN_HOME, WIN_BASE, &Backend::Local, true)
    }

    #[test]
    fn on_windows_either_separator_and_drives_are_paths() {
        assert_eq!(windows(r".\a"), q(WIN_BASE, r".\", "a"));
        assert_eq!(windows(r"..\a"), q(r"C:\code", r"..\", "a"));
        assert_eq!(windows("./a"), q(WIN_BASE, "./", "a"));
        assert_eq!(windows(r"~\pro"), q(WIN_HOME, r"~\", "pro"));
        assert_eq!(windows("~"), q(WIN_HOME, "~/", ""));
        assert_eq!(windows(r"C:\x"), q(r"C:\", r"C:\", "x"));
        assert_eq!(windows("C:"), q(r"C:\", r"C:\", ""));
        assert_eq!(windows("c:/Users/"), q(r"c:\Users", "c:/Users/", ""));
        assert_eq!(
            windows(r"\\server\share\a"),
            q(r"\\server\share\", r"\\server\share\", "a")
        );
        assert_eq!(windows(r"C:\..\..\x"), q(r"C:\", r"C:\..\..\", "x"));
        for typed in ["gentle", "src", ".git", "", "C:relative", "/home/me"] {
            assert_eq!(windows(typed), None, "{typed:?}");
        }
    }

    #[test]
    fn on_windows_a_linux_path_is_in_the_wsl_distro() {
        assert_eq!(
            query("/home/me/pro", WIN_HOME, WIN_BASE, &wsl(), true),
            q(r"\\wsl.localhost\Ubuntu\home\me", "/home/me/", "pro")
        );
        assert_eq!(
            query("/", WIN_HOME, WIN_BASE, &wsl(), true),
            q(r"\\wsl.localhost\Ubuntu\", "/", "")
        );
    }

    /// Tab: the typed prefix, the name and the user's separator (S4).
    #[test]
    fn completing_a_subfolder_keeps_the_typed_prefix_and_separator() {
        let complete = |typed: &str, name: &str| unix(typed).unwrap().complete(name);
        assert_eq!(complete("~/pro", "projects"), "~/projects/");
        assert_eq!(
            complete("~/projects/gen", "gentle-shell-gpui"),
            "~/projects/gentle-shell-gpui/"
        );
        assert_eq!(complete("~", "projects"), "~/projects/");
        assert_eq!(complete("./", "src"), "./src/");
        let complete = |typed: &str, name: &str| windows(typed).unwrap().complete(name);
        assert_eq!(complete(r".\a", "app"), r".\app\");
        assert_eq!(complete("c:/Users/", "me"), "c:/Users/me/");
        assert_eq!(complete("C:", "code"), r"C:\code\");
    }

    /// Shift+Tab: the listed folder's parent, from `~` when inside home (S4).
    #[test]
    fn the_parent_is_written_from_home_or_absolute() {
        let parent = |typed: &str| unix(typed).unwrap().parent(HOME, &Backend::Local, false);
        assert_eq!(
            parent("~/projects/gentle-shell-gpui/").as_deref(),
            Some("~/projects/")
        );
        assert_eq!(parent("~/projects/gen").as_deref(), Some("~/"));
        assert_eq!(parent("~/projects/").as_deref(), Some("~/"));
        assert_eq!(parent("~").as_deref(), Some("/home/"));
        assert_eq!(parent("./a").as_deref(), Some("~/projects/"));
        assert_eq!(parent("/opt/x/y/").as_deref(), Some("/opt/x/"));
        assert_eq!(parent("/abs/x").as_deref(), Some("/"));
        assert_eq!(parent("/"), None);
        assert_eq!(parent("/x"), None);

        let parent = |typed: &str, backend: &Backend| {
            query(typed, WIN_HOME, WIN_BASE, backend, true)
                .unwrap()
                .parent(WIN_HOME, backend, true)
        };
        assert_eq!(
            parent(r"C:\Users\me\code\", &Backend::Local).as_deref(),
            Some(r"~\")
        );
        assert_eq!(
            parent(r"c:\users\ME\code\x\", &Backend::Local).as_deref(),
            Some(r"~\code\")
        );
        assert_eq!(
            parent(r".\x", &Backend::Local).as_deref(),
            Some(r"C:\code\")
        );
        assert_eq!(parent("C:/a/b/", &Backend::Local).as_deref(), Some("C:/a/"));
        assert_eq!(parent(r"C:\x", &Backend::Local), None);
        assert_eq!(
            parent("/home/me/code/", &wsl()).as_deref(),
            Some("/home/me/")
        );
        assert_eq!(parent("/home/", &wsl()).as_deref(), Some("/"));
        assert_eq!(parent("/x", &wsl()), None);
    }
}
