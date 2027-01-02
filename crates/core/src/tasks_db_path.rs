//! `tasks-db-path.json`: the project tasks database a workspace's pane last
//! opened through its Open button, read when the workspace's own database
//! is missing. A pure format (the app reads and writes the file); both
//! files live in the workspace's [`FOLDER`].

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The folder inside a workspace its Project Tasks files live in.
pub const FOLDER: &str = ".project-tasks";
/// The workspace's own database.
pub const LOCAL_DB: &str = "project-tasks.db";
/// The file remembering the last database that opened.
pub const FILE: &str = "tasks-db-path.json";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Recorded {
    path: PathBuf,
}

/// The path `text` records. An empty body (a missing file) is `Ok(None)`;
/// anything else is a JSON object with an absolute `path`, or an error
/// saying what is wrong with it.
pub fn parse(text: &str) -> Result<Option<PathBuf>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let recorded = serde_json::from_str::<Recorded>(text)
        .map_err(|error| format!("{FILE} isn't a path record: {error}"))?;
    if !recorded.path.is_absolute() {
        return Err(format!(
            "{FILE} records a relative path: {}",
            recorded.path.display()
        ));
    }
    Ok(Some(recorded.path))
}

/// The file's text for `path`, as [`parse`] reads it back.
pub fn to_text(path: &Path) -> String {
    serde_json::to_string_pretty(&Recorded {
        path: path.to_path_buf(),
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_body_records_no_path() {
        assert_eq!(parse(""), Ok(None));
        assert_eq!(parse("  \n"), Ok(None));
    }

    #[test]
    fn a_relative_path_is_refused() {
        let Err(error) = parse(r#"{"path": "elsewhere/project-tasks.db"}"#) else {
            panic!("a relative path reads as a record");
        };
        assert!(error.contains(FILE), "{error}");
    }

    #[test]
    fn a_path_round_trips() {
        let path = std::env::temp_dir().join("project-tasks.db");
        assert_eq!(parse(&to_text(&path)), Ok(Some(path)));
    }

    #[test]
    fn anything_else_is_an_error() {
        for text in [
            "{",
            "[]",
            "{}",
            r#"{"path": 7}"#,
            r#"{"other": "/work/app.db"}"#,
        ] {
            let Err(error) = parse(text) else {
                panic!("{text:?} reads as a record");
            };
            assert!(error.contains(FILE), "{text:?}: {error}");
        }
    }
}
