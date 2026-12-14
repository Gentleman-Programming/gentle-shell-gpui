//! Paths on another machine, as its server reads them: POSIX, `/` between
//! names, whatever this computer separates its own with. A backslash there
//! is part of a name, never a separator, so nothing here splits on it (this
//! computer's `Path` does on Windows, and joins with it).

/// `relative` inside the folder `base`; an absolute `relative` (`/…`)
/// replaces it, as joining a path does.
pub fn join(base: &str, relative: &str) -> String {
    if relative.starts_with('/') || base.is_empty() {
        return relative.to_string();
    }
    if relative.is_empty() {
        return base.to_string();
    }
    if base.ends_with('/') {
        format!("{base}{relative}")
    } else {
        format!("{base}/{relative}")
    }
}

/// The folder `path` is in: `/` for a name at the root; `None` for the
/// root itself or a lone name.
pub fn parent(path: &str) -> Option<&str> {
    let path = path.trim_end_matches('/');
    let cut = path.rfind('/')?;
    match path[..cut].trim_end_matches('/') {
        "" => Some("/"),
        parent => Some(parent),
    }
}

/// The last name in `path`; `None` for the root.
pub fn file_name(path: &str) -> Option<&str> {
    let path = path.trim_end_matches('/');
    let name = path.rsplit('/').next().unwrap_or(path);
    (!name.is_empty()).then_some(name)
}

/// `path` relative to the folder `base`: empty for `base` itself; `None`
/// outside it (a name that only starts like it is outside).
pub fn relative<'a>(path: &'a str, base: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(base.trim_end_matches('/'))?;
    if rest.is_empty() {
        return Some("");
    }
    rest.strip_prefix('/')
}

#[cfg(test)]
mod tests {
    use super::{file_name, join, parent, relative};

    /// Joined with `/` on every computer; a backslash stays in the name.
    #[test]
    fn joins_with_a_slash_whatever_this_computer_uses() {
        assert_eq!(
            join("/home/user/demo", "README.md"),
            "/home/user/demo/README.md"
        );
        assert_eq!(join("/home/user/demo/", "docs"), "/home/user/demo/docs");
        assert_eq!(
            join("/home/user/demo", "docs/guide.md"),
            "/home/user/demo/docs/guide.md"
        );
        assert_eq!(join("/", "etc"), "/etc");
        assert_eq!(
            join("/home/user/demo", r"a\b.txt"),
            r"/home/user/demo/a\b.txt"
        );
        assert_eq!(join("/home/user/demo", "/srv/other"), "/srv/other");
        assert_eq!(join("/home/user/demo", ""), "/home/user/demo");
    }

    #[test]
    fn parent_and_name_split_on_slashes_only() {
        assert_eq!(parent("/home/user/demo/docs"), Some("/home/user/demo"));
        assert_eq!(parent("/home/user/demo/docs/"), Some("/home/user/demo"));
        assert_eq!(parent("/home"), Some("/"));
        assert_eq!(parent("/"), None);
        assert_eq!(parent("demo"), None);
        assert_eq!(parent(r"/home/user/demo/a\b.txt"), Some("/home/user/demo"));
        assert_eq!(file_name("/home/user/demo"), Some("demo"));
        assert_eq!(file_name("/home/user/demo/"), Some("demo"));
        assert_eq!(file_name(r"/home/user/a\b.txt"), Some(r"a\b.txt"));
        assert_eq!(file_name("/"), None);
    }

    #[test]
    fn relative_to_a_folder_whole_names_only() {
        let demo = "/home/user/demo";
        assert_eq!(
            relative("/home/user/demo/docs/a.md", demo),
            Some("docs/a.md")
        );
        assert_eq!(
            relative("/home/user/demo/docs", "/home/user/demo/"),
            Some("docs")
        );
        assert_eq!(relative(demo, demo), Some(""));
        assert_eq!(relative("/home/user/demos/a.md", demo), None);
        assert_eq!(relative("/srv/a.md", demo), None);
        assert_eq!(relative("/etc/hosts", "/"), Some("etc/hosts"));
    }
}
