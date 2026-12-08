use std::path::PathBuf;

/// The bytes sent to the PTY for an ordinary text paste.
pub(super) fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        // Strip ESC so pasted text cannot end the bracket early.
        let body = text.replace('\x1b', "");
        format!("\x1b[200~{body}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

/// Decline the whole drop unless it can be delivered as literal paste text.
pub(super) fn dropped_paste(paths: &[PathBuf], bracketed: bool) -> Option<Vec<u8>> {
    if !bracketed || paths.is_empty() {
        return None;
    }
    let paths = paths
        .iter()
        .map(|path| {
            let text = path.to_str()?;
            (path.is_absolute() && !text.chars().any(char::is_control)).then_some(text)
        })
        .collect::<Option<Vec<_>>>()?;
    Some(paste_bytes(&paths.join(" "), true))
}

#[cfg(test)]
mod tests {
    use super::{dropped_paste, paste_bytes};
    use std::path::PathBuf;

    #[test]
    fn dropped_paths_are_literal_bracketed_pty_input() {
        let root = std::env::temp_dir();
        let paths = [root.join("a b'$x"), root.join("日本語")];
        let expected = format!(
            "\x1b[200~{} {}\x1b[201~",
            paths[0].to_str().unwrap(),
            paths[1].to_str().unwrap()
        );
        assert_eq!(dropped_paste(&paths, true), Some(expected.into_bytes()));
        assert_eq!(dropped_paste(&paths, false), None);
    }

    #[test]
    fn rejects_entire_drop_for_controls_or_relative_paths() {
        let root = std::env::temp_dir();
        for bad in [
            root.join("a\nb"),
            root.join("a\rb"),
            root.join("a\tb"),
            root.join("a\x1bb"),
            root.join("a\u{85}b"),
            PathBuf::from("relative"),
        ] {
            assert_eq!(dropped_paste(&[root.join("good"), bad], true), None);
        }
        assert_eq!(dropped_paste(&[], true), None);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_unicode_path() {
        use std::os::unix::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/\xff".to_vec()));
        assert_eq!(dropped_paste(&[path], true), None);
    }

    #[test]
    fn ordinary_paste_keeps_existing_encoding() {
        assert_eq!(
            paste_bytes("a\x1bb\r\nc\nd", true),
            b"\x1b[200~ab\r\nc\nd\x1b[201~"
        );
        assert_eq!(paste_bytes("a\x1bb\r\nc\nd", false), b"a\x1bb\rc\rd");
    }
}
