//! Which workspaces a page's caller folder belongs to (`gentle-open` and
//! `gentle-browser` pages carry no pane, only the folder they ran in).

use crate::paths;

/// Indices of the deepest `roots` that are `folder` or contain it.
pub fn owners(folder: &str, roots: &[&str]) -> Vec<usize> {
    if folder.is_empty() {
        return Vec::new();
    }
    let folder = comparable(folder);
    let held: Vec<(usize, usize)> = roots
        .iter()
        .enumerate()
        .filter(|(_, root)| !root.is_empty())
        .filter_map(|(index, root)| {
            let root = comparable(root);
            (folder == root || paths::strip_dir(&folder, &root, false).is_some())
                .then_some((index, root.len()))
        })
        .collect();
    let deepest = held.iter().map(|&(_, depth)| depth).max();
    held.into_iter()
        .filter(|&(_, depth)| Some(depth) == deepest)
        .map(|(index, _)| index)
        .collect()
}

/// One spelling per folder: [`paths::normalize`], a drive path and a
/// network share in lower case, and both WSL share names as one with the distro in lower case (the
/// Linux path under it keeps its case).
fn comparable(path: &str) -> String {
    let path = paths::normalize(path);
    if let Some((host, share)) = path.strip_prefix("//").and_then(|unc| unc.split_once('/'))
        && (host.eq_ignore_ascii_case("wsl.localhost") || host.eq_ignore_ascii_case("wsl$"))
    {
        let (distro, rest) = share.split_at(share.find('/').unwrap_or(share.len()));
        return format!("//wsl/{}{rest}", distro.to_ascii_lowercase());
    }
    match path.as_bytes() {
        [b'/', b'/', ..] => path.to_ascii_lowercase(),
        [drive, b':', ..] if drive.is_ascii_alphabetic() => path.to_ascii_lowercase(),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::owners;

    #[test]
    fn the_deepest_workspace_holding_the_folder_owns_it() {
        let roots = ["/a", "/a/b", "/z"];
        assert_eq!(owners("/a/b", &roots), [1]);
        assert_eq!(owners("/a/b/c/d", &roots), [1]);
        assert_eq!(owners("/a/x", &roots), [0]);
        assert!(owners("/y", &roots).is_empty());
        assert!(owners("/a", &[]).is_empty());
    }

    #[test]
    fn only_whole_folder_names_match() {
        assert!(owners("/a/bc", &["/a/b"]).is_empty());
        assert!(owners("/a", &["/a/b"]).is_empty());
    }

    #[test]
    fn every_workspace_on_the_same_root_matches() {
        assert_eq!(owners("/a/b/c", &["/a/b", "/a", "/a/b/"]), [0, 2]);
    }

    #[test]
    fn the_filesystem_root_holds_everything_and_a_blank_path_nothing() {
        assert_eq!(owners("/a", &["/"]), [0]);
        assert_eq!(owners("/a", &["/", "/a"]), [1]);
        assert!(owners("", &["/"]).is_empty());
        assert!(owners("/a", &[""]).is_empty());
    }

    #[test]
    fn windows_paths_match_however_they_are_spelled() {
        let roots = [r"C:\Work\App"];
        for folder in ["c:/work/app", r"C:\WORK\App\src\", r"\\?\C:\Work\App"] {
            assert_eq!(owners(folder, &roots), [0], "{folder}");
        }
        assert!(owners(r"C:\Work\Apps", &roots).is_empty());
        assert_eq!(owners(r"\\?\UNC\server\share\p", &[r"\\server\share"]), [0]);
        assert_eq!(
            owners(r"\\SERVER\Share\App\src", &[r"\\server\share\app"]),
            [0]
        );
    }

    #[test]
    fn a_unix_path_keeps_its_case_and_backslashes() {
        assert!(owners("/A/b", &["/a/b"]).is_empty());
        assert!(owners(r"/a\b", &["/a"]).is_empty());
    }

    #[test]
    fn either_wsl_share_name_reaches_the_same_distro_folder() {
        let roots = [r"\\wsl$\Ubuntu\home\Me\app"];
        for folder in [
            r"\\wsl.localhost\ubuntu\home\Me\app",
            r"\\?\UNC\WSL.LOCALHOST\Ubuntu\home\Me\app\src",
            "//wsl.localhost/Ubuntu/home/Me/app/",
        ] {
            assert_eq!(owners(folder, &roots), [0], "{folder}");
        }
        for folder in [
            r"\\wsl.localhost\Ubuntu\home\me\app",
            r"\\wsl.localhost\Debian\home\Me\app",
        ] {
            assert!(owners(folder, &roots).is_empty(), "{folder}");
        }
    }
}
