//! The typer's files, under `<app data dir>/typer/`: `history.json`,
//! `stats.json`, `settings.json` and `collections/*.json`, in AiberTyper's
//! formats. Nothing here runs until the panel is first opened.

use std::io;
use std::path::{Path, PathBuf};

use gentle_core::typer::{
    Collection, DayOf, FileContent, HistoryFile, MAX_BYTES, Message, Session,
};

const HISTORY: &str = "history.json";
const STATS: &str = "stats.json";
const SETTINGS: &str = "settings.json";
const COLLECTIONS: &str = "collections";

/// Why a collection file was not imported.
pub(super) enum ImportError {
    /// The file is not a usable collection: nothing was copied.
    Invalid(Message),
    /// The system's own words for a failed read, trash or write.
    System(String),
}

#[derive(Clone)]
pub(crate) struct Store {
    /// None when the system has no data directory: nothing is read or saved.
    root: Option<PathBuf>,
}

impl Store {
    /// The app's own folder; never AiberTyper's.
    pub fn new() -> Store {
        Store {
            root: crate::shared::data_dir::app().map(|dir| dir.join("typer")),
        }
    }

    #[cfg(test)]
    pub fn at(root: PathBuf) -> Store {
        Store { root: Some(root) }
    }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        self.root
            .as_ref()
            .map(|root| root.join(name))
            .ok_or_else(|| io::Error::other("no data directory"))
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.path(name).ok()?).ok()
    }

    fn history(&self) -> HistoryFile {
        let Ok(path) = self.path(HISTORY) else {
            return HistoryFile::Missing;
        };
        match std::fs::read_to_string(path) {
            Ok(text) => HistoryFile::Text(text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => HistoryFile::Missing,
            Err(_) => HistoryFile::Unreadable,
        }
    }

    /// Every `*.json` of the collections folder, as [`Collection::load`] takes them.
    fn collection_files(&self) -> Vec<(String, FileContent)> {
        let Ok(entries) = self.path(COLLECTIONS).and_then(std::fs::read_dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let json = Path::new(&name)
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
                json.then(|| (name, file_content(&entry.path())))
            })
            .collect()
    }

    /// The session as the files leave it, with a round ready.
    pub fn session(
        &self,
        name: &dyn Fn(&'static str) -> String,
        random: Box<dyn FnMut() -> f64>,
    ) -> Session {
        Session::new(
            self.read(SETTINGS).as_deref(),
            self.history(),
            self.read(STATS).as_deref(),
            Collection::load(self.collection_files()),
            name,
            random,
        )
    }

    /// The collections folder, made if it was not there yet: what "Open folder" shows.
    pub fn collections_folder(&self) -> io::Result<PathBuf> {
        let folder = self.path(COLLECTIONS)?;
        std::fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    /// Reads the collections folder again: before the picker or the collections list opens and after an import.
    pub fn reload_collections(&self, session: &mut Session, name: &dyn Fn(&'static str) -> String) {
        session.set_collections(Collection::load(self.collection_files()), name);
    }

    pub fn save_settings(&self, session: &Session) {
        // The settings are kept in memory either way; the next change writes them again.
        let _ = self.write(SETTINGS, session.settings_json().as_bytes());
    }

    /// Types `text` into the round and, on the keystroke that completes it, writes the history and the key stats.
    /// True when the round just finished.
    pub fn type_text(&self, session: &mut Session, text: &str, now: f64, day_of: DayOf) -> bool {
        let Some(saved) = session.type_text(text, now, || self.history(), day_of) else {
            return false;
        };
        if let Some(history) = saved.history
            && let Err(error) = self.write(HISTORY, history.as_bytes())
        {
            session.save_failed(&error.to_string());
        }
        let _ = self.write(STATS, saved.stats.as_bytes());
        true
    }

    /// Validates the file at `source` and copies those exact bytes into the collections folder, so a broken file
    /// never lands there. A different file with the same name goes to the trash. Returns the id the copy loads
    /// under. Blocking (the trash): call it off the UI thread.
    pub fn import(&self, source: &Path) -> Result<String, ImportError> {
        let system = |error: io::Error| ImportError::System(error.to_string());
        let bytes = match file_content(source) {
            FileContent::Bytes(bytes) => bytes,
            FileContent::NotRegular => {
                return Err(ImportError::Invalid(Message::new(
                    "typer.collection.error.not_regular",
                )));
            }
            FileContent::TooBig => {
                return Err(ImportError::Invalid(Message::new(
                    "typer.collection.error.too_big",
                )));
            }
            FileContent::Unreadable(why) => return Err(ImportError::System(why)),
        };
        let name = source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| ImportError::System("file name is not text".into()))?;
        let id = Collection::file_id(name);
        Collection::parse(&bytes, &id).map_err(ImportError::Invalid)?;
        let destination = self.path(COLLECTIONS).map_err(system)?.join(name);
        // Importing the folder's own file again, or the same bytes, has nothing to replace.
        if std::fs::read(&destination).is_ok_and(|existing| existing == bytes) {
            return Ok(id);
        }
        if destination.exists() {
            crate::platform::trash::move_to_trash(&destination).map_err(ImportError::System)?;
        }
        self.write(&format!("{COLLECTIONS}/{name}"), &bytes)
            .map_err(system)?;
        Ok(id)
    }

    /// Through a temporary file and a rename, so a crash mid-write leaves the old file whole.
    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let path = self.path(name)?;
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let temp = dir.join(format!(".typer.{}-{nanos}.tmp", std::process::id()));
        let written = std::fs::write(&temp, bytes).and_then(|()| std::fs::rename(&temp, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written
    }
}

fn file_content(path: &Path) -> FileContent {
    match std::fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => FileContent::NotRegular,
        Ok(metadata) if metadata.len() > MAX_BYTES as u64 => FileContent::TooBig,
        Ok(_) => match std::fs::read(path) {
            Ok(bytes) => FileContent::Bytes(bytes),
            Err(error) => FileContent::Unreadable(error.to_string()),
        },
        Err(error) => FileContent::Unreadable(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(key: &'static str) -> String {
        key.to_string()
    }

    fn random() -> Box<dyn FnMut() -> f64> {
        Box::new(|| 0.5)
    }

    /// Types the whole round a second after its first character; true when it finished.
    fn finish_round(store: &Store, session: &mut Session) -> bool {
        let target: String = session.round().target().iter().collect();
        let first: String = target.chars().take(1).collect();
        store.type_text(session, &first, 1_000.0, &|_| 0);
        store.type_text(session, &target, 1_030.0, &|_| 0)
    }

    #[test]
    fn a_missing_history_is_empty_and_the_round_is_written() {
        let dir = crate::TestDir::new();
        let store = Store::at(dir.0.join("typer"));
        let mut session = store.session(&name, random());
        assert!(session.rounds().is_empty() && session.history_writable());
        assert!(finish_round(&store, &mut session));
        assert_eq!(session.note(), None);
        // What was written is what the next start reads.
        let again = store.session(&name, random());
        assert_eq!(again.rounds().len(), 1);
        assert!(dir.0.join("typer/stats.json").is_file());
    }

    #[test]
    fn an_unreadable_or_malformed_history_is_left_untouched() {
        for broken in [&b"not json"[..], &[0xff, 0xfe, 0x00][..]] {
            let dir = crate::TestDir::new();
            let store = Store::at(dir.0.join("typer"));
            let path = dir.0.join("typer/history.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, broken).unwrap();
            let mut session = store.session(&name, random());
            assert!(!session.history_writable());
            assert!(finish_round(&store, &mut session));
            assert!(session.note().is_some(), "the results say it was not saved");
            assert_eq!(std::fs::read(&path).unwrap(), broken);
        }
    }

    #[test]
    fn import_refuses_a_broken_file_and_copies_the_exact_bytes_of_a_good_one() {
        let dir = crate::TestDir::new();
        let store = Store::at(dir.0.join("typer"));
        let folder = dir.0.join("typer/collections");
        let broken = dir.0.join("broken.json");
        std::fs::write(&broken, br#"{"name": "No quotes"}"#).unwrap();
        assert!(matches!(
            store.import(&broken),
            Err(ImportError::Invalid(_))
        ));
        assert!(!folder.exists(), "nothing was copied");
        assert!(matches!(
            store.import(&dir.0.join("missing.json")),
            Err(ImportError::System(_))
        ));

        let good = dir.0.join("mine.json");
        let bytes = b"{\"name\": \"Mine\",\n  \"quotes\": [{\"text\": \"one two three\"}]}";
        std::fs::write(&good, bytes).unwrap();
        assert_eq!(store.import(&good).ok().as_deref(), Some("file:mine.json"));
        assert_eq!(std::fs::read(folder.join("mine.json")).unwrap(), bytes);
        // The folder's own file, imported again, is not trashed.
        assert!(store.import(&folder.join("mine.json")).is_ok());
        assert_eq!(std::fs::read(folder.join("mine.json")).unwrap(), bytes);

        let mut session = store.session(&name, random());
        let mine = session
            .collections()
            .iter()
            .find(|c| c.id == "file:mine.json")
            .cloned()
            .expect("the imported collection loads");
        assert_eq!(mine.name, "Mine");
        session.choose(mine);
        assert_eq!(
            session.round().target().iter().collect::<String>(),
            "one two three"
        );
    }

    #[test]
    fn the_collections_folder_is_made_before_it_is_shown() {
        let dir = crate::TestDir::new();
        let store = Store::at(dir.0.join("typer"));
        let folder = dir.0.join("typer/collections");
        assert!(!folder.exists());
        assert_eq!(store.collections_folder().unwrap(), folder);
        assert!(folder.is_dir());
        // Again, with a collection in it: nothing is lost.
        std::fs::write(folder.join("mine.json"), b"{}").unwrap();
        assert_eq!(store.collections_folder().unwrap(), folder);
        assert!(folder.join("mine.json").is_file());
    }

    #[test]
    fn settings_round_trip() {
        let dir = crate::TestDir::new();
        let store = Store::at(dir.0.join("typer"));
        let mut session = store.session(&name, random());
        let lang = session.lang();
        session.toggle_language();
        session.toggle_favorite("stoic");
        session.smooth_caret = false;
        store.save_settings(&session);
        let again = store.session(&name, random());
        assert_eq!(again.lang(), lang.toggled());
        assert!(again.is_favorite("stoic") && !again.smooth_caret && again.shows_ghost);
    }
}
