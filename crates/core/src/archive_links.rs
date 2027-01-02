//! Where a link inside an archive points, for systems that unpack it as a
//! copy instead of a link (Windows without Developer Mode can't create one).

use std::path::{Component, Path, PathBuf};

/// `path` with its `.` and `..` folded, when it stays inside the folder it
/// is relative to and names something there; `None` when it is absolute,
/// climbs above that folder, or folds to the folder itself.
pub fn inside_root(path: &Path) -> Option<PathBuf> {
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => parts.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.into_iter().collect())
}

/// Where a link stored at `link` (relative to the extraction root) pointing
/// to `target` lands, relative to the same root; `None` when either one
/// leaves the root or the target is absolute.
pub fn resolve_link(link: &Path, target: &Path) -> Option<PathBuf> {
    let link = inside_root(link)?;
    let folder = link.parent().unwrap_or(Path::new(""));
    inside_root(&folder.join(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Temurin JRE's license links: a sibling module's file.
    #[test]
    fn a_relative_target_inside_the_root_resolves() {
        assert_eq!(
            resolve_link(
                Path::new("jdk-21.0.5+11-jre/legal/jdk.zipfs/LICENSE"),
                Path::new("../java.base/LICENSE"),
            ),
            Some(PathBuf::from("jdk-21.0.5+11-jre/legal/java.base/LICENSE"))
        );
        assert_eq!(
            resolve_link(Path::new("bin/tool"), Path::new("./real")),
            Some(PathBuf::from("bin/real"))
        );
        assert_eq!(
            resolve_link(Path::new("link"), Path::new("file")),
            Some(PathBuf::from("file"))
        );
    }

    #[test]
    fn a_target_escaping_the_root_is_rejected() {
        assert_eq!(
            resolve_link(Path::new("a/link"), Path::new("../../outside")),
            None
        );
        assert_eq!(resolve_link(Path::new("link"), Path::new("..")), None);
        assert_eq!(
            resolve_link(Path::new("a/link"), Path::new("/etc/passwd")),
            None
        );
        // Down and back up past the root still escapes.
        assert_eq!(
            resolve_link(Path::new("a/link"), Path::new("b/../../../x")),
            None
        );
        // A link that is itself outside the root resolves nowhere.
        assert_eq!(resolve_link(Path::new("../link"), Path::new("x")), None);
    }

    #[test]
    fn the_root_itself_is_not_a_file_to_copy() {
        assert_eq!(resolve_link(Path::new("a/link"), Path::new("..")), None);
        assert_eq!(inside_root(Path::new("a/..")), None);
        assert_eq!(inside_root(Path::new("a/./b")), Some(PathBuf::from("a/b")));
    }
}
