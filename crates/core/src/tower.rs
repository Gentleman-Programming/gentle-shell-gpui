//! What `gentle-shell tower` prints once it serves. From Gentle Shell 5.0.0,
//! `--json` prints one `gentle-shell.tower/v1` line
//! (`{"schema","url","host","port"}`) instead of the text; older Shells
//! print `Gentle Tower: <url>` and refuse the flag at argument parsing
//! (`gentle-shell tower: unknown tower argument "--json"` on stderr, exit 2)
//! before starting anything. Also the source the app builds Tower's web app
//! from for the one release published without it.

use serde_json::Value;

/// The schema of `gentle-shell tower --json`'s line.
pub const JSON_SCHEMA: &str = "gentle-shell.tower/v1";

/// The text line an older Shell (or one run without `--json`) prints.
const TEXT_READY: &str = "Gentle Tower: ";

/// The page's URL from one output line: the `--json` line of the known
/// schema, or the text line. Any other line is not the ready signal.
pub fn ready_url(line: &str) -> Option<String> {
    let line = line.trim();
    if line.starts_with('{') {
        let record: Value = serde_json::from_str(line).ok()?;
        if record.get("schema")?.as_str()? != JSON_SCHEMA {
            return None;
        }
        let url = record.get("url")?.as_str()?.trim();
        return (!url.is_empty()).then(|| url.to_string());
    }
    let url = line.strip_prefix(TEXT_READY)?.trim();
    (!url.is_empty()).then(|| url.to_string())
}

/// Whether a Shell that ended without serving refused `--json` as an
/// unknown argument (older than 5.0.0): run it again without the flag.
pub fn refused_json_flag(stderr: &str) -> bool {
    stderr.contains("unknown tower argument \"--json\"")
}

/// A Gentle Shell release published without Tower's web app, and the
/// source the app builds it from: the commit its tag names (gentle-pi's
/// `gitHead` on npm), so a moved tag can't change the download, and the
/// SHA-256 of GitHub's tarball of that commit, which the download must
/// match before anything is unpacked or built.
#[derive(Debug, PartialEq, Eq)]
pub struct Source {
    pub version: &'static str,
    pub commit: &'static str,
    pub sha256: &'static str,
}

/// Every such release. The set is closed: of all gentle-pi versions on npm,
/// Tower first appears in 4.9.0, which lacks `web/tower/dist`, and every
/// later one ships it, so any other version is refused, never built from
/// an unverified download.
///
/// A digest is computed with
/// `curl -sL https://codeload.github.com/Gentleman-Programming/gentle-shell/tar.gz/<commit> | shasum -a 256`
/// and cross-checked: that download's `gzip -dc` is byte for byte
/// `git archive --format=tar --prefix=gentle-shell-<commit>/ <commit>` of a
/// clone. GitHub may change its archives' compression (with six months'
/// notice); the build is then refused until the digest is recomputed.
const UNBUILT: &[Source] = &[Source {
    version: "4.9.0",
    commit: "ce64a9a708e50c0ca899c8023140e63f29f293e1",
    sha256: "42503f76a853f0761b65b1987ffcebae7252cf7ef7f36d891fee92914c952e06",
}];

impl Source {
    /// GitHub's tarball of the commit; its one top folder is
    /// `gentle-shell-<commit>`.
    pub fn url(&self) -> String {
        format!(
            "https://codeload.github.com/Gentleman-Programming/gentle-shell/tar.gz/{}",
            self.commit
        )
    }

    /// Whether a download whose SHA-256 is `digest` (hex) is this source.
    pub fn verifies(&self, digest: &str) -> bool {
        digest.eq_ignore_ascii_case(self.sha256)
    }
}

/// The pinned source of Gentle Shell `version`; `None` when the app has
/// none to build Tower from.
pub fn source(version: &str) -> Option<&'static Source> {
    UNBUILT.iter().find(|source| source.version == version)
}

#[cfg(test)]
mod tests {
    use super::{UNBUILT, ready_url, refused_json_flag, source};

    #[test]
    fn the_json_line_names_the_url() {
        // As `tests/tower-open.test.ts` upstream prints it.
        let line = r#"{"schema":"gentle-shell.tower/v1","url":"http://127.0.0.1:47321/","host":"127.0.0.1","port":47321}"#;
        assert_eq!(ready_url(line).as_deref(), Some("http://127.0.0.1:47321/"));
        assert_eq!(
            ready_url(&format!("{line}\n")).as_deref(),
            Some("http://127.0.0.1:47321/")
        );
    }

    #[test]
    fn other_json_is_not_the_ready_line() {
        for line in [
            r#"{"schema":"gentle-shell.tower/v2","url":"http://127.0.0.1:1/"}"#,
            r#"{"url":"http://127.0.0.1:1/"}"#,
            r#"{"schema":"gentle-shell.tower/v1","url":""}"#,
            r#"{"schema":"gentle-shell.tower/v1","url":7}"#,
            r#"{"schema":"gentle-shell.tower/v1""#,
        ] {
            assert_eq!(ready_url(line), None, "{line}");
        }
    }

    #[test]
    fn the_text_line_of_older_shells_still_names_the_url() {
        assert_eq!(
            ready_url("Gentle Tower: http://127.0.0.1:47321/\n").as_deref(),
            Some("http://127.0.0.1:47321/")
        );
        assert_eq!(ready_url("Building the web app…"), None);
        assert_eq!(ready_url("Gentle Tower: "), None);
    }

    #[test]
    fn only_a_refused_json_flag_falls_back() {
        // Gentle Shell 4.9.0's `fail(...)` for the flag it does not know.
        assert!(refused_json_flag(
            "gentle-shell tower: unknown tower argument \"--json\"\nRun 'gentle-shell --help' for usage.\n"
        ));
        assert!(!refused_json_flag(
            "gentle-shell tower: unknown tower argument \"--port\""
        ));
        assert!(!refused_json_flag("EADDRINUSE: address already in use"));
    }

    #[test]
    fn only_the_release_without_tower_builds_it_from_pinned_source() {
        let pinned = source("4.9.0").expect("4.9.0 shipped without web/tower/dist");
        assert_eq!(
            pinned.url(),
            "https://codeload.github.com/Gentleman-Programming/gentle-shell/tar.gz/ce64a9a708e50c0ca899c8023140e63f29f293e1"
        );
        // Releases that ship it, ones from before Tower, and look-alikes.
        for version in ["5.0.0", "5.1.0", "4.8.0", "4.9", "v4.9.0", "4.9.0 ", ""] {
            assert_eq!(source(version), None, "{version:?}");
        }
    }

    #[test]
    fn a_download_verifies_only_with_its_pinned_digest() {
        let pinned = source("4.9.0").unwrap();
        assert!(pinned.verifies(pinned.sha256));
        assert!(pinned.verifies(&pinned.sha256.to_ascii_uppercase()));
        // The tag's tarball (a different top folder) is not the commit's.
        assert!(
            !pinned.verifies("4503c3c58fbbe4508c0eefc6d518313ecb5d219fb14d1a784f3e7fa793ff5d72")
        );
        assert!(!pinned.verifies(&pinned.sha256[..63]));
        assert!(!pinned.verifies(""));
    }

    #[test]
    fn every_pin_is_a_full_commit_and_digest() {
        let lower_hex = |s: &str, len: usize| {
            s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        };
        for (i, pin) in UNBUILT.iter().enumerate() {
            assert!(lower_hex(pin.commit, 40), "{}", pin.version);
            assert!(lower_hex(pin.sha256, 64), "{}", pin.version);
            assert!(
                UNBUILT[..i]
                    .iter()
                    .all(|other| other.version != pin.version),
                "{} twice",
                pin.version
            );
        }
    }
}
