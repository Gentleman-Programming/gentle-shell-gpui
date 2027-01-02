use std::collections::HashMap;
use std::fmt;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use gentle_core::projects::{self, MAX_DEPTH, Node, Project};
use gentle_core::tasks_db_path;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};

/// The status written with every project and node: nothing is left unset,
/// and a row from an older database without one reads the same.
const DEFAULT_STATUS: &str = "NotStarted";

const MIGRATIONS: [(u64, &str); 4] = [
    (
        1,
        "CREATE TABLE projects (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        folder TEXT,
        position INTEGER NOT NULL
    );
    CREATE TABLE nodes (
        id INTEGER PRIMARY KEY,
        project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        parent_id INTEGER REFERENCES nodes(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        position INTEGER NOT NULL
    );",
    ),
    (
        2,
        "ALTER TABLE projects ADD COLUMN status TEXT;
    ALTER TABLE nodes ADD COLUMN status TEXT;
    CREATE TABLE notes (
        id INTEGER PRIMARY KEY,
        text TEXT NOT NULL
    );
    CREATE TABLE note_images (
        id INTEGER PRIMARY KEY,
        note_id INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        kind TEXT NOT NULL,
        data BLOB NOT NULL
    );",
    ),
    (
        3,
        "CREATE TABLE note_files (
        id INTEGER PRIMARY KEY,
        note_id INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        position INTEGER NOT NULL,
        data BLOB NOT NULL
    );",
    ),
    (
        4,
        r#"CREATE TABLE examples (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        tree TEXT NOT NULL
    );
    INSERT INTO examples (id, tree) VALUES (1, '[{"id":1,"name":"User login and register","folder":null,"children":[{"id":2,"name":"Login","children":[{"id":3,"name":"Validate credentials","children":[]},{"id":4,"name":"Session token","children":[]}]},{"id":5,"name":"Register","children":[{"id":6,"name":"Form validation","children":[]},{"id":7,"name":"Email confirmation","children":[]}]}]},{"id":8,"name":"User maintenance (crud)","folder":null,"children":[{"id":9,"name":"List users","children":[]},{"id":10,"name":"Create user","children":[]},{"id":11,"name":"Edit user","children":[{"id":12,"name":"Validate fields","children":[]}]},{"id":13,"name":"Delete user","children":[]}]}]');"#,
    ),
];

const DELETE_SUBTREE_NOTES: &str = "WITH RECURSIVE subtree(id) AS (
        SELECT ?1
        UNION ALL
        SELECT nodes.id FROM nodes, subtree
        WHERE nodes.project_id = subtree.id OR nodes.parent_id = subtree.id
    )
    DELETE FROM notes WHERE id IN (SELECT id FROM subtree)";

const NEXT_PROJECT_POSITION: &str = "SELECT COALESCE(MAX(position) + 1, 0) FROM projects";
const NEXT_FREE_ID: &str =
    "SELECT COALESCE(MAX(id), 0) + 1 FROM (SELECT id FROM projects UNION ALL SELECT id FROM nodes)";
const NEXT_NODE_POSITION: &str =
    "SELECT COALESCE(MAX(position) + 1, 0) FROM nodes WHERE parent_id IS ?1";
const NEXT_ROOT_POSITION: &str =
    "SELECT COALESCE(MAX(position) + 1, 0) FROM nodes WHERE parent_id IS NULL AND project_id = ?1";
const LOCATION: &str = "SELECT parent_id, project_id FROM nodes WHERE id = ?1";
/// How far the deepest node under `?1` is below it (0 for a leaf).
const SUBTREE_HEIGHT: &str = "WITH RECURSIVE below(id, d) AS (
        SELECT id, 0 FROM nodes WHERE id = ?1
        UNION ALL
        SELECT nodes.id, below.d + 1 FROM nodes, below WHERE nodes.parent_id = below.id
    )
    SELECT COALESCE(MAX(d), 0) FROM below";

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    Depth,
    Name,
    NotFound,
    OtherProject,
    OwnSubtree,
    Image(String),
    /// A file that can't be attached, by name.
    File(String),
    /// The saved example can't be read back, by the parser's reason.
    Example(String),
    /// The file is a database, but not this app's: it doesn't carry the
    /// schema, so it is never opened for writing.
    NotOurs,
}

/// The status of a project or node, stored by name so a later state can be
/// inserted; one definition, in core, for the store and the view.
pub use gentle_core::projects::Status;

/// A note saved on a project or node; `text` is empty when nothing is saved.
#[derive(Debug, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    pub images: Vec<Image>,
    /// The text files attached to the note, in order.
    pub files: Vec<File>,
}

/// A text file attached to a note, stored whole.
#[derive(Debug, PartialEq, Eq)]
pub struct File {
    pub id: i64,
    pub name: String,
    pub data: Vec<u8>,
}

/// An image of a note, always stored as PNG (`kind` is `"png"`).
#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    pub id: i64,
    pub data: Vec<u8>,
    pub kind: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "projects database: {error}"),
            Self::Depth => write!(f, "a node at depth {MAX_DEPTH} cannot hold children"),
            Self::Name => write!(f, "the name is blank"),
            Self::NotFound => write!(f, "the node does not exist"),
            Self::OtherProject => write!(f, "a node can't move to another project"),
            Self::OwnSubtree => write!(f, "a node can't go under itself or its own subtree"),
            Self::Image(reason) => write!(f, "the image cannot be used: {reason}"),
            Self::File(name) => {
                write!(f, "{name} isn't a text file, so it can't be attached")
            }
            Self::Example(reason) => write!(f, "the example can't be read: {reason}"),
            Self::NotOurs => write!(
                f,
                "it is not a Project Tasks database (it doesn't carry this app's schema)"
            ),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: PathBuf) -> Result<Self, Error> {
        let mut conn = Connection::open(path)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    /// A store no file keeps: for tests.
    #[cfg(test)]
    pub fn in_memory() -> Result<Self, Error> {
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    /// The store at `path`, for reading what is there: `None` when the file
    /// isn't there or isn't this app's database (a file of another program,
    /// or one no pane wrote to yet). A look writes nothing: it neither
    /// creates the file nor migrates it ([`Self::open`] does both).
    pub fn open_existing(path: &Path) -> Result<Option<Self>, Error> {
        if !path.exists() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        if !carries_schema(&conn) {
            return Ok(None);
        }
        Ok(Some(Self { conn }))
    }

    pub fn tree(&self) -> Result<Vec<Project>, Error> {
        let mut projects: Vec<(i64, i64, String, Option<String>)> = self
            .conn
            .prepare("SELECT id, position, name, folder FROM projects")?
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<Result<_, _>>()?;
        projects.sort_by_key(|&(id, position, _, _)| (position, id));

        let mut children: HashMap<i64, Vec<(i64, i64, String)>> = HashMap::new();
        let nodes = self
            .conn
            .prepare("SELECT id, project_id, parent_id, position, name FROM nodes")?
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (id, project, parent, position, name) in nodes {
            children
                .entry(parent.unwrap_or(project))
                .or_default()
                .push((id, position, name));
        }
        for siblings in children.values_mut() {
            siblings.sort_by_key(|&(id, position, _)| (position, id));
        }

        Ok(projects
            .into_iter()
            .map(|(id, _, name, folder)| Project {
                id,
                name,
                folder,
                children: take_children(&mut children, id),
            })
            .collect())
    }

    pub fn add_project(&self, name: &str, folder: Option<&str>) -> Result<i64, Error> {
        let name = checked_name(name)?;
        insert_project(&self.conn, name, folder)
    }

    /// Link the project `id` to `folder`, or unlink it (`None`). An unknown
    /// project is refused.
    pub fn set_folder(&self, id: i64, folder: Option<&str>) -> Result<(), Error> {
        not_found_if_empty(self.conn.execute(
            "UPDATE projects SET folder = ?2 WHERE id = ?1",
            params![id, folder],
        )?)
    }

    pub fn add_node(&self, parent: i64, name: &str) -> Result<i64, Error> {
        let name = checked_name(name)?;
        insert_node(&self.conn, parent, name)
    }

    /// Remove every project, node, note, image, file and status, in one
    /// transaction; the example stays.
    pub fn delete_all(&self) -> Result<(), Error> {
        let tx = self.conn.unchecked_transaction()?;
        clear(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Replace everything with the example tree, in one transaction: what
    /// [`Self::delete_all`] removes goes, then the example is inserted with
    /// fresh ids from the one space, every status Not Started.
    pub fn load_example(&self) -> Result<(), Error> {
        let example = self.example()?;
        let tx = self.conn.unchecked_transaction()?;
        clear(&tx)?;
        insert_tree(&tx, &example)?;
        tx.commit()?;
        Ok(())
    }

    /// The example tree saved with the database.
    pub fn example(&self) -> Result<Vec<Project>, Error> {
        let json: String =
            self.conn
                .query_row("SELECT tree FROM examples WHERE id = 1", [], |row| {
                    row.get(0)
                })?;
        serde_json::from_str(&json).map_err(|error| Error::Example(error.to_string()))
    }

    /// Move the node `id` under `new_parent` (`None`: a root of its project)
    /// at `position`, its index among the new parent's children once moved;
    /// its subtree goes with it. Refused, with nothing written, for an
    /// unknown id or parent, a project, another project's parent, the node's
    /// own subtree, and a depth past the limit (by the subtree's height).
    /// Both sibling lists end up numbered from 0 in their old order.
    pub fn move_node(
        &self,
        id: i64,
        new_parent: Option<i64>,
        position: usize,
    ) -> Result<(), Error> {
        let (old_parent, project) = self
            .conn
            .query_row(LOCATION, params![id], |row| {
                Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, i64>(1)?))
            })
            .optional()?
            .ok_or(Error::NotFound)?;
        let (new_parent, new_depth, owner) = match new_parent {
            None => (None, 1, project),
            Some(parent) => {
                let depth = depth_of(&self.conn, parent).ok_or(Error::NotFound)?;
                // A project's own row has no node row; its id owns the project.
                let owner = self
                    .conn
                    .query_row(LOCATION, params![parent], |row| row.get::<_, i64>(1))
                    .optional()?
                    .unwrap_or(parent);
                (Some(parent), depth + 1, owner)
            }
        };
        if owner != project {
            return Err(Error::OtherProject);
        }
        // Neither under itself nor under one of its descendants.
        let mut above = new_parent;
        while let Some(ancestor) = above {
            if ancestor == id {
                return Err(Error::OwnSubtree);
            }
            above = self
                .conn
                .query_row(LOCATION, params![ancestor], |row| {
                    row.get::<_, Option<i64>>(0)
                })
                .optional()?
                .flatten();
        }
        let height: i64 = self
            .conn
            .query_row(SUBTREE_HEIGHT, params![id], |row| row.get(0))?;
        if new_depth + height as usize > MAX_DEPTH {
            return Err(Error::Depth);
        }

        let tx = self.conn.unchecked_transaction()?;
        let mut old = siblings(&tx, old_parent, project)?;
        old.retain(|sibling| *sibling != id);
        let mut new = if new_parent == old_parent {
            old.clone()
        } else {
            siblings(&tx, new_parent, project)?
        };
        new.insert(position.min(new.len()), id);
        tx.execute(
            "UPDATE nodes SET parent_id = ?1 WHERE id = ?2",
            params![new_parent, id],
        )?;
        if old_parent != new_parent {
            renumber(&tx, &old)?;
        }
        renumber(&tx, &new)?;
        tx.commit()?;
        Ok(())
    }

    pub fn rename(&self, id: i64, name: &str) -> Result<(), Error> {
        let name = checked_name(name)?;
        if self.conn.execute(
            "UPDATE nodes SET name = ?1 WHERE id = ?2",
            params![name, id],
        )? == 0
            && self.conn.execute(
                "UPDATE projects SET name = ?1 WHERE id = ?2",
                params![name, id],
            )? == 0
        {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    pub fn delete(&self, id: i64) -> Result<(), Error> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(DELETE_SUBTREE_NOTES, params![id])?;
        if tx.execute("DELETE FROM nodes WHERE id = ?1", params![id])? == 0 {
            not_found_if_empty(tx.execute("DELETE FROM projects WHERE id = ?1", params![id])?)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The status of the node or project `id`. One never set, or set to a
    /// name this app doesn't know, reads Not Started. The pane reads every
    /// status at once ([`Self::statuses`]); this single read is for tests.
    #[cfg(test)]
    pub fn status(&self, id: i64) -> Result<Option<Status>, Error> {
        let name: Option<String> = self
            .conn
            .query_row(
                "SELECT status FROM nodes WHERE id = ?1
                 UNION ALL
                 SELECT status FROM projects WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        Ok(Some(read_status(name.as_deref())))
    }

    /// Every project's and node's status by id, read at once, each as
    /// [`Self::status`] gives it.
    pub fn statuses(&self) -> Result<HashMap<i64, Status>, Error> {
        let stored = self
            .conn
            .prepare(
                "SELECT id, status FROM nodes
                 UNION ALL
                 SELECT id, status FROM projects",
            )?
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(stored
            .into_iter()
            .map(|(id, name)| (id, read_status(name.as_deref())))
            .collect())
    }

    pub fn set_status(&self, id: i64, status: Status) -> Result<(), Error> {
        let name = status.as_str();
        if self.conn.execute(
            "UPDATE nodes SET status = ?1 WHERE id = ?2",
            params![name, id],
        )? == 0
            && self.conn.execute(
                "UPDATE projects SET status = ?1 WHERE id = ?2",
                params![name, id],
            )? == 0
        {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    pub fn note(&self, id: i64) -> Result<Note, Error> {
        let text: Option<String> = self
            .conn
            .query_row("SELECT text FROM notes WHERE id = ?1", params![id], |row| {
                row.get(0)
            })
            .optional()?;
        let Some(text) = text else {
            return Ok(Note {
                text: String::new(),
                images: Vec::new(),
                files: Vec::new(),
            });
        };
        let images = self
            .conn
            .prepare(
                "SELECT id, data, kind FROM note_images
                 WHERE note_id = ?1 ORDER BY position, id",
            )?
            .query_map(params![id], |row| {
                Ok(Image {
                    id: row.get(0)?,
                    data: row.get(1)?,
                    kind: row.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let files = self
            .conn
            .prepare(
                "SELECT id, name, data FROM note_files
                 WHERE note_id = ?1 ORDER BY position, id",
            )?
            .query_map(params![id], |row| {
                Ok(File {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    data: row.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(Note {
            text,
            images,
            files,
        })
    }

    /// Whether a note worth marking is saved on `id`: text that isn't
    /// blank, an image or a file. Without reading their bytes.
    pub fn has_note(&self, id: i64) -> Result<bool, Error> {
        let text: Option<String> = self
            .conn
            .query_row("SELECT text FROM notes WHERE id = ?1", params![id], |row| {
                row.get(0)
            })
            .optional()?;
        // Blank by Rust's rules (spaces, tabs, newlines), not only spaces.
        if text.is_some_and(|text| !text.trim().is_empty()) {
            return Ok(true);
        }
        let images: i64 = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM note_images WHERE note_id = ?1)",
            params![id],
            |row| row.get(0),
        )?;
        if images != 0 {
            return Ok(true);
        }
        let files: i64 = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM note_files WHERE note_id = ?1)",
            params![id],
            |row| row.get(0),
        )?;
        Ok(files != 0)
    }

    /// Replaces the note, in one transaction: its text, every image (each
    /// re-encoded as PNG before anything is written) and its files (`name`,
    /// UTF-8 bytes) in the order given. A file that isn't UTF-8 is
    /// [`Error::File`] and nothing is written.
    pub fn save_note(
        &self,
        id: i64,
        text: &str,
        images: &[Vec<u8>],
        files: &[(String, Vec<u8>)],
    ) -> Result<(), Error> {
        depth_of(&self.conn, id).ok_or(Error::NotFound)?;
        let pngs = images
            .iter()
            .map(|data| to_png(data))
            .collect::<Result<Vec<_>, _>>()?;
        for (name, data) in files {
            if std::str::from_utf8(data).is_err() {
                return Err(Error::File(name.clone()));
            }
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM notes WHERE id = ?1", params![id])?;
        tx.execute(
            "INSERT INTO notes (id, text) VALUES (?1, ?2)",
            params![id, text],
        )?;
        for (position, data) in pngs.iter().enumerate() {
            tx.execute(
                "INSERT INTO note_images (note_id, position, kind, data)
                 VALUES (?1, ?2, 'png', ?3)",
                params![id, position as i64, data],
            )?;
        }
        for (position, (name, data)) in files.iter().enumerate() {
            tx.execute(
                "INSERT INTO note_files (note_id, name, position, data)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, name, position as i64, data],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// Append a project with the next free id of the one space projects and
/// nodes share.
fn insert_project(conn: &Connection, name: &str, folder: Option<&str>) -> Result<i64, Error> {
    let position: i64 = conn.query_row(NEXT_PROJECT_POSITION, [], |row| row.get(0))?;
    // Projects and nodes share one id space, as `insert_node` does.
    let id: i64 = conn.query_row(NEXT_FREE_ID, [], |row| row.get(0))?;
    let changed = conn.execute(
        "INSERT INTO projects (id, name, folder, position, status) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, name, folder, position, DEFAULT_STATUS],
    )?;
    debug_assert_eq!(changed, 1);
    Ok(id)
}

/// Append a node under `parent` (a project's or a node's id) with the next
/// free id of the one space.
fn insert_node(conn: &Connection, parent: i64, name: &str) -> Result<i64, Error> {
    let depth = depth_of(conn, parent).ok_or(Error::NotFound)?;
    if depth >= MAX_DEPTH {
        return Err(Error::Depth);
    }
    let position: i64 = if depth == 0 {
        conn.query_row(NEXT_ROOT_POSITION, params![parent], |row| row.get(0))?
    } else {
        conn.query_row(NEXT_NODE_POSITION, params![parent], |row| row.get(0))?
    };
    let id: i64 = conn.query_row(NEXT_FREE_ID, [], |row| row.get(0))?;
    let changed = if depth == 0 {
        conn.execute(
            "INSERT INTO nodes (id, project_id, parent_id, name, position, status)
             VALUES (?1, ?2, NULL, ?3, ?4, ?5)",
            params![id, parent, name, position, DEFAULT_STATUS],
        )?
    } else {
        conn.execute(
            "INSERT INTO nodes (id, project_id, parent_id, name, position, status)
             SELECT ?2, project_id, id, ?3, ?4, ?5 FROM nodes WHERE id = ?1",
            params![parent, id, name, position, DEFAULT_STATUS],
        )?
    };
    debug_assert_eq!(changed, 1);
    Ok(id)
}

/// Empty every table of the pane's content; the example stays.
fn clear(tx: &Transaction<'_>) -> Result<(), Error> {
    for table in ["note_images", "note_files", "notes", "nodes", "projects"] {
        tx.execute(&format!("DELETE FROM {table}"), [])?;
    }
    Ok(())
}

/// Insert a tree in order, each row with a fresh id.
fn insert_tree(tx: &Transaction<'_>, tree: &[Project]) -> Result<(), Error> {
    fn branch(tx: &Transaction<'_>, parent: i64, nodes: &[Node]) -> Result<(), Error> {
        for node in nodes {
            let id = insert_node(tx, parent, &node.name)?;
            branch(tx, id, &node.children)?;
        }
        Ok(())
    }
    for project in tree {
        let id = insert_project(tx, &project.name, project.folder.as_deref())?;
        branch(tx, id, &project.children)?;
    }
    Ok(())
}

fn depth_of(conn: &Connection, mut id: i64) -> Option<usize> {
    let is_project = conn
        .query_row("SELECT 1 FROM projects WHERE id = ?1", params![id], |_| {
            Ok(())
        })
        .optional()
        .ok()?
        .is_some();
    if is_project {
        return Some(0);
    }
    let mut depth = 1;
    loop {
        let parent = conn
            .query_row(
                "SELECT parent_id FROM nodes WHERE id = ?1",
                params![id],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()
            .ok()??;
        let Some(next) = parent else {
            return Some(depth);
        };
        depth += 1;
        id = next;
    }
}

/// The status stored as `name`: one never stored, or stored under a name
/// this app doesn't know, is Not Started.
fn read_status(name: Option<&str>) -> Status {
    name.and_then(Status::parse).unwrap_or(Status::NotStarted)
}

fn not_found_if_empty(changed: usize) -> Result<(), Error> {
    if changed == 0 {
        return Err(Error::NotFound);
    }
    Ok(())
}

fn to_png(data: &[u8]) -> Result<Vec<u8>, Error> {
    let decoded = image::load_from_memory(data).map_err(|e| Error::Image(e.to_string()))?;
    let mut png = Cursor::new(Vec::new());
    decoded
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| Error::Image(e.to_string()))?;
    Ok(png.into_inner())
}

fn checked_name(raw: &str) -> Result<&str, Error> {
    projects::valid_name(raw).ok_or(Error::Name)
}

fn take_children(children: &mut HashMap<i64, Vec<(i64, i64, String)>>, parent: i64) -> Vec<Node> {
    children
        .remove(&parent)
        .unwrap_or_default()
        .into_iter()
        .map(|(id, _, name)| Node {
            id,
            name,
            children: take_children(children, id),
        })
        .collect()
}

/// The children of `parent` (`None`: the roots of `project`) in order.
fn siblings(tx: &Transaction<'_>, parent: Option<i64>, project: i64) -> Result<Vec<i64>, Error> {
    let sql = match parent {
        Some(_) => "SELECT id FROM nodes WHERE parent_id = ?1 ORDER BY position, id",
        None => {
            "SELECT id FROM nodes WHERE parent_id IS NULL AND project_id = ?1 ORDER BY position, id"
        }
    };
    let ids = tx
        .prepare(sql)?
        .query_map(params![parent.unwrap_or(project)], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

/// Number `ids` from 0, in the order given.
fn renumber(tx: &Transaction<'_>, ids: &[i64]) -> Result<(), Error> {
    for (position, id) in ids.iter().enumerate() {
        tx.execute(
            "UPDATE nodes SET position = ?1 WHERE id = ?2",
            params![position as i64, id],
        )?;
    }
    Ok(())
}

/// Every table of the latest schema.
const TABLES: [&str; 6] = [
    "projects",
    "nodes",
    "notes",
    "note_images",
    "note_files",
    "examples",
];

/// Whether the database already has this app's tables: a schema version
/// was set and every table of the latest schema is there, the example with
/// its `tree` column (a file that merely has a table of that name is not
/// ours). Reading only; a file that can't be read as SQLite doesn't.
fn carries_schema(conn: &Connection) -> bool {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap_or(0);
    version >= 1
        && TABLES.iter().all(|table| {
            conn.query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |_| Ok(()),
            )
            .is_ok()
        })
        && conn
            .query_row(
                "SELECT 1 FROM pragma_table_info('examples') WHERE name = 'tree'",
                [],
                |_| Ok(()),
            )
            .is_ok()
}

fn migrate(conn: &mut Connection) -> Result<(), Error> {
    let mut version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    for (target, sql) in MIGRATIONS {
        if target as i64 <= version {
            continue;
        }
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", target as i64)?;
        tx.commit()?;
        version = target as i64;
    }
    Ok(())
}

/// Which database a workspace's Project Tasks pane opens, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The workspace's own `project-tasks.db`.
    Local,
    /// The one `tasks-db-path.json` remembers, from the Open button.
    Recorded,
    /// Neither opens: the local one, empty, at the `Resolution::path` given;
    /// the pane creates the database there when it opens.
    Blank,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    pub path: PathBuf,
    pub source: Source,
}

/// The workspace's own database, under its `.project-tasks` folder.
pub fn local_db(root: &Path) -> PathBuf {
    root.join(tasks_db_path::FOLDER)
        .join(tasks_db_path::LOCAL_DB)
}

/// The workspace's `tasks-db-path.json`, beside the local database.
pub fn recorded_file(root: &Path) -> PathBuf {
    root.join(tasks_db_path::FOLDER).join(tasks_db_path::FILE)
}

/// Which database the pane of the workspace `root` opens, in order: the one
/// recorded, when its file is there and opens (a record that can't be read
/// counts as none); else the local one, when it is there and opens; else
/// blank, at the local path, which the pane then creates empty. Looking
/// writes nothing.
pub fn resolve(root: &Path) -> Resolution {
    let recorded = std::fs::read_to_string(recorded_file(root))
        .ok()
        .and_then(|text| tasks_db_path::parse(&text).ok().flatten())
        .filter(|path| matches!(Store::open_existing(path), Ok(Some(_))));
    if let Some(path) = recorded {
        return Resolution {
            path,
            source: Source::Recorded,
        };
    }
    let local = local_db(root);
    if let Ok(Some(_)) = Store::open_existing(&local) {
        return Resolution {
            path: local,
            source: Source::Local,
        };
    }
    Resolution {
        path: local,
        source: Source::Blank,
    }
}

/// The folder of the project a database belongs to: the one its
/// `.project-tasks` sits in, or the folder itself for a database kept
/// loose in one.
pub fn project_of(db: &Path) -> Option<&Path> {
    let folder = db.parent()?;
    match folder.file_name() {
        Some(name) if name == tasks_db_path::FOLDER => folder.parent(),
        _ => Some(folder),
    }
}

/// Whether the database `db` is the project of the workspace `root`'s, as
/// copies of one project are told apart on every machine: by their git
/// remote, when both folders are repositories with one; else by the name
/// of their folder.
pub fn same_project(db: &Path, root: &Path) -> bool {
    let Some(project) = project_of(db) else {
        return false;
    };
    let remote = |folder: &Path| {
        crate::features::git::ops::remote_url(&crate::features::git::Folder::here(
            folder.to_path_buf(),
        ))
    };
    match (remote(project), remote(root)) {
        (Some(theirs), Some(ours)) => project_key(&theirs) == project_key(&ours),
        _ => project.file_name() == root.file_name(),
    }
}

/// A remote URL as the project it names, whatever its form (`https`,
/// `ssh`, scp-like, a local path): `host/path`, the host in lower case and
/// without its port or user, the path without a leading slash or a
/// trailing `.git`; in lower case, as hosts that matter (GitHub, GitLab)
/// tell repositories apart without regard to it.
fn project_key(url: &str) -> String {
    let url = url.trim().trim_end_matches("/");
    let url = url.strip_suffix(".git").unwrap_or(url);
    fn without_user(authority: &str) -> &str {
        authority
            .rsplit_once("@")
            .map_or(authority, |(_, host)| host)
    }
    let (host, path) = if let Some((_, rest)) = url.split_once("://") {
        let (authority, path) = rest.split_once("/").unwrap_or((rest, ""));
        let host = without_user(authority);
        (host.rsplit_once(":").map_or(host, |(host, _)| host), path)
    } else if let Some((authority, path)) = url.split_once(":") {
        (without_user(authority), path)
    } else {
        (url, "")
    };
    format!(
        "{}/{}",
        host.to_ascii_lowercase(),
        path.trim_start_matches('/').to_ascii_lowercase()
    )
}

/// Remember `db` as the database the workspace `root` last opened, in its
/// `tasks-db-path.json` (written atomically; a failure says why). A path
/// the file can't hold, so it wouldn't read back as `db`, is refused before
/// anything is written.
pub fn record(root: &Path, db: &Path) -> Result<(), String> {
    let text = tasks_db_path::to_text(db);
    if tasks_db_path::parse(&text) != Ok(Some(db.to_path_buf())) {
        return Err(format!(
            "{} can't be recorded in {}",
            db.display(),
            tasks_db_path::FILE
        ));
    }
    let folder = root.join(tasks_db_path::FOLDER);
    let file = recorded_file(root);
    let temp = folder.join(format!(
        ".{}.{}.tmp",
        tasks_db_path::FILE,
        std::process::id()
    ));
    // Flushed before it takes the file's name: on a network share (SMB,
    // NFS) a renamed file can be seen elsewhere before its content arrives,
    // and a record that reads empty counts as none.
    let written = std::fs::create_dir_all(&folder).and_then(|()| {
        let mut out = std::fs::File::create(&temp)?;
        out.write_all(text.as_bytes())?;
        out.sync_all().or_else(flushed_enough)?;
        std::fs::rename(&temp, &file)
    });
    written.map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("{}: {error}", file.display())
    })
}

/// A flush the file system doesn't offer leaves nothing to wait for: a
/// network share (SMB, NFS) answers ENOTSUP to the full flush macOS asks
/// for, and the record is still written there, as before the flush. Any
/// other failure stays one.
fn flushed_enough(error: std::io::Error) -> std::io::Result<()> {
    let unsupported = error.kind() == std::io::ErrorKind::Unsupported
        || error.raw_os_error() == Some(libc_enotsup());
    if unsupported { Ok(()) } else { Err(error) }
}

/// This platform's "operation not supported" errno.
fn libc_enotsup() -> i32 {
    if cfg!(target_os = "macos") { 45 } else { -1 }
}

#[cfg(test)]
mod tests {
    /// Only an unsupported flush is tolerated.
    #[test]
    fn a_flush_the_file_system_does_not_offer_is_not_a_failure() {
        assert!(flushed_enough(std::io::Error::from(std::io::ErrorKind::Unsupported)).is_ok());
        if cfg!(target_os = "macos") {
            let share = std::io::Error::from_raw_os_error(45);
            assert!(flushed_enough(share).is_ok(), "what an SMB share answers");
        }
        let other = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(flushed_enough(other).is_err());
    }

    /// One project, however its remote is written: another form of the same
    /// URL, another copy of the repository.
    #[test]
    fn a_remote_is_the_same_project_however_it_is_written() {
        for (a, b) in [
            (
                "https://github.com/Gentle/app",
                "git@github.com:gentle/app.git",
            ),
            (
                "https://GitHub.com/Gentle/app.git/",
                "ssh://git@github.com:22/Gentle/app",
            ),
            ("git://code.org/x/y.git", "git@code.org:x/y"),
        ] {
            assert_eq!(project_key(a), project_key(b), "{a} and {b}");
        }
    }

    #[test]
    fn another_remote_is_another_project() {
        let key = project_key("https://github.com/Gentle/app");
        assert_ne!(key, project_key("https://github.com/Gentle/other"));
        assert_ne!(key, project_key("https://gitlab.com/gentle/app"));
    }

    /// Copies of one project in two folders: told apart by their remote when
    /// both have one, else by their folder's name.
    #[test]
    fn copies_of_a_project_are_known_by_their_remote_or_their_folder_name() {
        let base = std::env::temp_dir().join(format!("gentle-kinship-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let folder = |name: &str, remote: Option<&str>| {
            let dir = base.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let git = |args: &[&str]| {
                let out = std::process::Command::new("git")
                    .args(args)
                    .current_dir(&dir)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "git {args:?}");
            };
            if let Some(remote) = remote {
                git(&["init", "-q"]);
                git(&["remote", "add", "origin", remote]);
            }
            dir
        };
        let db = |dir: &Path| {
            dir.join(tasks_db_path::FOLDER)
                .join(tasks_db_path::LOCAL_DB)
        };
        let mine = folder("mine", Some("git@github.com:gentle/app.git"));
        let copy = folder("copy", Some("https://github.com/Gentle/app"));
        assert!(same_project(&db(&copy), &mine), "one remote");

        // The same folder name, another remote: another project.
        let same_name = folder(
            &format!("else{}mine", std::path::MAIN_SEPARATOR),
            Some("https://github.com/Gentle/other"),
        );
        assert!(!same_project(&db(&same_name), &mine));

        // Without a repository: the folder's name.
        let plain = folder("plain", None);
        let plain_copy = folder(&format!("copies{}plain", std::path::MAIN_SEPARATOR), None);
        assert!(same_project(&db(&plain_copy), &plain));
        assert!(!same_project(&db(&folder("other", None)), &plain));
        let _ = std::fs::remove_dir_all(&base);
    }

    use image::GenericImageView;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static SCRATCH_COUNT: AtomicUsize = AtomicUsize::new(0);

    // ── Per workspace ─────────────────────────────────────────────────────

    #[test]
    fn open_existing_creates_nothing_at_a_missing_path() {
        let scratch = Scratch::new("existing");
        let missing = scratch.0.join("nowhere").join("project-tasks.db");
        assert_eq!(Store::open_existing(&missing).unwrap().map(|_| ()), None);
        assert!(!missing.exists(), "nothing was created");
        let there = scratch.db();
        Store::open(there.clone()).unwrap();
        assert_eq!(Store::open_existing(&there).unwrap().map(|_| ()), Some(()));
    }

    #[test]
    fn a_recorded_database_wins_over_the_local_one() {
        let scratch = Scratch::new("recorded-first");
        let root = &scratch.0;
        let local = local_db(root);
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        let there = Store::open(local.clone()).unwrap();
        there.add_project("Local", None).unwrap();
        let other = scratch.0.join("other").join("project-tasks.db");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        Store::open(other.clone())
            .unwrap()
            .add_project("Other", None)
            .unwrap();
        record(root, &other).unwrap();
        assert_eq!(
            resolve(root),
            Resolution {
                path: other,
                source: Source::Recorded
            }
        );
    }

    #[test]
    fn without_the_local_database_the_recorded_one_opens() {
        let scratch = Scratch::new("recorded");
        let root = &scratch.0;
        let other = scratch.0.join("other").join("project-tasks.db");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        Store::open(other.clone())
            .unwrap()
            .add_project("Other", None)
            .unwrap();
        record(root, &other).unwrap();
        assert_eq!(
            resolve(root),
            Resolution {
                path: other,
                source: Source::Recorded
            }
        );
    }

    /// Nothing is there to open yet: the resolution is the local path, an
    /// empty list, and the look writes nothing (the pane creates the empty
    /// database there when it opens).
    #[test]
    fn a_workspace_without_a_database_starts_with_an_empty_local_one() {
        let scratch = Scratch::new("blank");
        let root = &scratch.0;
        assert_eq!(
            resolve(root),
            Resolution {
                path: local_db(root),
                source: Source::Blank
            }
        );
        assert!(
            !root.join(tasks_db_path::FOLDER).exists(),
            "nothing was written"
        );
    }

    #[test]
    fn a_recorded_database_that_is_gone_falls_back_to_blank() {
        let scratch = Scratch::new("gone");
        let root = &scratch.0;
        let other = scratch.0.join("other").join("project-tasks.db");
        record(root, &other).unwrap();
        assert_eq!(resolve(root).source, Source::Blank);
    }

    #[test]
    fn a_malformed_record_counts_as_none() {
        let scratch = Scratch::new("malformed");
        let root = &scratch.0;
        let file = recorded_file(root);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let other = scratch.0.join("other").join("project-tasks.db");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        Store::open(other.clone())
            .unwrap()
            .add_project("Other", None)
            .unwrap();
        for text in ["{", "[]", "{\"path\": 4}"] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(resolve(root).source, Source::Blank, "{text:?}");
        }
        // A file that opens without a record doesn't count either.
        assert_eq!(resolve(&scratch.0.join("nowhere")).source, Source::Blank);
    }

    #[test]
    fn a_record_is_read_back_as_the_path_written() {
        let scratch = Scratch::new("record");
        let root = &scratch.0;
        let other = scratch.0.join("else where").join("project-tasks.db");
        record(root, &other).unwrap();
        let text = std::fs::read_to_string(recorded_file(root)).unwrap();
        assert_eq!(tasks_db_path::parse(&text), Ok(Some(other.clone())));
        // Writing again replaces it, leaving no temp file behind.
        record(root, &other).unwrap();
        let left: Vec<_> = std::fs::read_dir(root.join(tasks_db_path::FOLDER))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, [std::ffi::OsString::from(tasks_db_path::FILE)]);
    }

    /// A recorded file of another program (a SQLite file without this app's
    /// tables) doesn't count as the recorded database: the pane starts
    /// blank, and looking at the file wrote nothing into it.
    #[test]
    fn a_recorded_file_that_does_not_open_counts_as_none_and_stays_as_it_was() {
        let scratch = Scratch::new("foreign");
        let root = &scratch.0;
        let foreign = scratch.0.join("elsewhere").join("theirs.db");
        std::fs::create_dir_all(foreign.parent().unwrap()).unwrap();
        let theirs = rusqlite::Connection::open(&foreign).unwrap();
        theirs
            .execute_batch("CREATE TABLE theirs (id INTEGER PRIMARY KEY)")
            .unwrap();
        drop(theirs);
        let before = std::fs::read(&foreign).unwrap();
        record(root, &foreign).unwrap();
        assert_eq!(Store::open_existing(&foreign).unwrap().map(|_| ()), None);
        assert_eq!(resolve(root).source, Source::Blank);
        assert_eq!(
            std::fs::read(&foreign).unwrap(),
            before,
            "looking at it wrote nothing"
        );
    }

    /// A local file that is there but doesn't carry the app's schema (here
    /// empty) doesn't count as the local database: the recorded one opens,
    /// and the empty file stays as it was while it is only looked at.
    #[test]
    fn a_local_file_that_does_not_open_falls_to_the_recorded_one() {
        let scratch = Scratch::new("local-foreign");
        let root = &scratch.0;
        let local = local_db(root);
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, b"").unwrap();
        let other = scratch.0.join("other").join("project-tasks.db");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        Store::open(other.clone())
            .unwrap()
            .add_project("Other", None)
            .unwrap();
        record(root, &other).unwrap();
        assert_eq!(
            resolve(root),
            Resolution {
                path: other,
                source: Source::Recorded
            }
        );
        assert_eq!(std::fs::read(&local).unwrap(), b"", "still empty");
    }

    /// A bare SQLite file (version 0, none of our tables) recorded as the
    /// database: looking at it never writes into it. It counts as none, so
    /// the pane starts blank and the file stays without this app's tables.
    #[test]
    fn looking_at_a_recorded_file_never_writes_into_it() {
        let scratch = Scratch::new("bare");
        let root = &scratch.0;
        let bare = scratch.0.join("elsewhere").join("bare.db");
        std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
        drop(rusqlite::Connection::open(&bare).unwrap());
        let before = std::fs::read(&bare).unwrap();
        record(root, &bare).unwrap();
        assert_eq!(resolve(root).source, Source::Blank);
        assert_eq!(std::fs::read(&bare).unwrap(), before, "nothing was written");
        let version: i64 = rusqlite::Connection::open(&bare)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 0, "not migrated by a look");
    }

    /// A file that carries the schema version and a table named `examples`
    /// but not this app's tables is not ours: it counts as none, so the
    /// pane doesn't pick a database it can't read.
    #[test]
    fn a_file_with_only_the_examples_table_name_is_not_ours() {
        let scratch = Scratch::new("name-only");
        let root = &scratch.0;
        let theirs = scratch.0.join("elsewhere").join("lookalike.db");
        std::fs::create_dir_all(theirs.parent().unwrap()).unwrap();
        rusqlite::Connection::open(&theirs)
            .unwrap()
            .execute_batch("PRAGMA user_version = 4; CREATE TABLE examples(unrelated TEXT);")
            .unwrap();
        record(root, &theirs).unwrap();
        assert_eq!(Store::open_existing(&theirs).unwrap().map(|_| ()), None);
        assert_eq!(resolve(root).source, Source::Blank);
    }

    /// A project's folder can be set, changed and removed, and the tree
    /// shows it; an unknown project is refused.
    #[test]
    fn a_projects_folder_is_set_changed_and_removed() {
        let store = Store::in_memory().unwrap();
        let id = store.add_project("Site", None).unwrap();
        store.set_folder(id, Some("/srv/site")).unwrap();
        assert_eq!(
            store.tree().unwrap()[0].folder.as_deref(),
            Some("/srv/site")
        );
        store.set_folder(id, Some("/srv/web")).unwrap();
        assert_eq!(store.tree().unwrap()[0].folder.as_deref(), Some("/srv/web"));
        store.set_folder(id, None).unwrap();
        assert_eq!(store.tree().unwrap()[0].folder, None);
        assert!(matches!(
            store.set_folder(id + 1, None),
            Err(Error::NotFound)
        ));
    }

    /// A path the record can't hold (not UTF-8) is refused before anything
    /// is written: no record and no folder claim a database to open.
    #[cfg(unix)]
    #[test]
    fn a_path_that_cannot_be_recorded_writes_no_record() {
        use std::os::unix::ffi::OsStrExt;
        let scratch = Scratch::new("not-utf8");
        let root = &scratch.0;
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"/work/\xff/project-tasks.db"));
        assert!(record(root, odd).is_err());
        assert!(
            !root.join(tasks_db_path::FOLDER).exists(),
            "no record and no folder were written"
        );
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let n = SCRATCH_COUNT.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("gs-projects-{tag}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn db(&self) -> PathBuf {
            self.0.join("projects.db")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn leaf(id: i64, name: &str) -> Node {
        Node {
            id,
            name: name.to_string(),
            children: Vec::new(),
        }
    }

    fn project(id: i64, name: &str, folder: Option<&str>, children: Vec<Node>) -> Project {
        Project {
            id,
            name: name.to_string(),
            folder: folder.map(str::to_string),
            children,
        }
    }

    fn names(tree: &[Project]) -> Vec<(i64, &str)> {
        tree.iter()
            .flat_map(|p| {
                std::iter::once((p.id, p.name.as_str()))
                    .chain(p.children.iter().map(|n| (n.id, n.name.as_str())))
            })
            .collect()
    }

    fn count(store: &Store, table: &str) -> i64 {
        let sql = match table {
            "projects" => "SELECT COUNT(*) FROM projects",
            "nodes" => "SELECT COUNT(*) FROM nodes",
            _ => unreachable!("unknown table {table}"),
        };
        store.conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn tree_round_trips_projects_and_nested_children_in_order() {
        let store = Store::in_memory().unwrap();
        let beta = store.add_project("Beta", None).unwrap();
        let alpha = store.add_project("  Alpha  ", Some("/tmp/alpha")).unwrap();
        let backend = store.add_node(alpha, "Backend").unwrap();
        let frontend = store.add_node(alpha, "Frontend").unwrap();
        let api = store.add_node(backend, "API").unwrap();
        let auth = store.add_node(api, "Auth").unwrap();

        let tree = store.tree().unwrap();
        assert_eq!(
            tree,
            vec![
                project(beta, "Beta", None, vec![]),
                project(
                    alpha,
                    "Alpha",
                    Some("/tmp/alpha"),
                    vec![
                        Node {
                            id: backend,
                            name: "Backend".to_string(),
                            children: vec![Node {
                                id: api,
                                name: "API".to_string(),
                                children: vec![leaf(auth, "Auth")]
                            }]
                        },
                        leaf(frontend, "Frontend")
                    ]
                )
            ]
        );
    }

    #[test]
    fn adding_under_a_depth_3_node_is_refused_and_writes_nothing() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let a = store.add_node(p, "a").unwrap();
        let b = store.add_node(a, "b").unwrap();
        let c = store.add_node(b, "c").unwrap();
        assert_eq!(MAX_DEPTH, 3);

        assert!(matches!(store.add_node(c, "d"), Err(Error::Depth)));
        assert_eq!(count(&store, "nodes"), 3);
        let tree = store.tree().unwrap();
        let leaf_id = tree[0].children[0].children[0].children[0].id;
        assert_eq!(leaf_id, c);
    }

    #[test]
    fn blank_names_are_refused_and_write_nothing() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let a = store.add_node(p, "a").unwrap();
        let before = store.tree().unwrap();

        assert!(matches!(store.add_project("   ", None), Err(Error::Name)));
        assert!(matches!(store.add_node(a, "\t"), Err(Error::Name)));
        assert!(matches!(store.rename(p, ""), Err(Error::Name)));
        assert_eq!(count(&store, "projects"), 1);
        assert_eq!(count(&store, "nodes"), 1);
        assert_eq!(store.tree().unwrap(), before);
    }

    #[test]
    fn unknown_ids_are_not_found() {
        let store = Store::in_memory().unwrap();
        assert!(matches!(store.add_node(42, "x"), Err(Error::NotFound)));
        assert!(matches!(store.rename(42, "x"), Err(Error::NotFound)));
        assert!(matches!(store.delete(42), Err(Error::NotFound)));
        assert!(store.tree().unwrap().is_empty());
    }

    #[test]
    fn delete_removes_a_subtree_or_a_whole_project() {
        let store = Store::in_memory().unwrap();
        let p1 = store.add_project("One", None).unwrap();
        let p2 = store.add_project("Two", None).unwrap();
        let a = store.add_node(p1, "a").unwrap();
        let b = store.add_node(a, "b").unwrap();
        let c = store.add_node(b, "c").unwrap();
        let keep = store.add_node(p2, "keep").unwrap();

        store.delete(a).unwrap();
        assert_eq!(count(&store, "nodes"), 1);
        assert_eq!(
            names(&store.tree().unwrap()),
            vec![(p1, "One"), (p2, "Two"), (keep, "keep")]
        );

        store.delete(c).unwrap_err();
        store.delete(p2).unwrap();
        assert_eq!(names(&store.tree().unwrap()), vec![(p1, "One")]);
        assert_eq!(count(&store, "projects"), 1);
        assert_eq!(count(&store, "nodes"), 0);
    }

    #[test]
    fn siblings_get_distinct_positions_in_insertion_order() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let a = store.add_node(p, "a").unwrap();
        let b = store.add_node(p, "b").unwrap();
        let a1 = store.add_node(a, "a1").unwrap();
        store.add_node(b, "b1").unwrap();

        let positions = |ids: &[i64]| -> Vec<i64> {
            ids.iter()
                .map(|id| {
                    store
                        .conn
                        .query_row(
                            "SELECT position FROM nodes WHERE id = ?1",
                            params![id],
                            |row| row.get(0),
                        )
                        .unwrap()
                })
                .collect()
        };
        assert_eq!(positions(&[a, b]), vec![0, 1]);
        assert_eq!(positions(&[a1]), vec![0]);
    }

    #[test]
    fn a_database_without_tables_is_migrated() {
        let scratch = Scratch::new("migrate");
        {
            let bare = Connection::open(scratch.db()).unwrap();
            bare.pragma_update(None, "user_version", 0).unwrap();
        }

        let store = Store::open(scratch.db()).unwrap();
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        let tables: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('projects', 'nodes')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(version, 4);
        assert_eq!(tables, 2);
        assert!(store.tree().unwrap().is_empty());
        assert_eq!(store.add_project("P", None).unwrap(), 1);
    }

    fn png(red: u8) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([red, 0, 0, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    fn rows(store: &Store, sql: &str) -> i64 {
        store.conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn a_project_created_after_nodes_gets_an_id_of_its_own() {
        let store = Store::in_memory().unwrap();
        let first = store.add_project("First", None).unwrap();
        let node = store.add_node(first, "Task").unwrap();
        let second = store.add_project("Second", None).unwrap();
        assert_ne!(second, node);
        assert_eq!(store.tree().unwrap().len(), 2);
        assert!(store.rename(second, "Renamed").is_ok());
        let tree = store.tree().unwrap();
        assert_eq!(tree[1].name, "Renamed");
        assert_eq!(tree[0].children[0].name, "Task");
    }

    #[test]
    fn a_v1_database_is_migrated_to_v4_with_its_tree_intact() {
        let scratch = Scratch::new("v1");
        {
            let v1 = Connection::open(scratch.db()).unwrap();
            v1.execute_batch(MIGRATIONS[0].1).unwrap();
            v1.pragma_update(None, "user_version", 1).unwrap();
            v1.execute(
                "INSERT INTO projects (id, name, folder, position) VALUES (4, 'P', NULL, 0)",
                [],
            )
            .unwrap();
            v1.execute(
                "INSERT INTO nodes (id, project_id, parent_id, name, position)
                 VALUES (7, 4, NULL, 'a', 0)",
                [],
            )
            .unwrap();
        }

        let store = Store::open(scratch.db()).unwrap();
        assert_eq!(
            rows(&store, "PRAGMA user_version"),
            4,
            "a database created with the v1 schema only"
        );
        assert_eq!(
            store.tree().unwrap(),
            vec![project(4, "P", None, vec![leaf(7, "a")])]
        );
        assert_eq!(store.status(4).unwrap(), Some(Status::NotStarted));
        assert_eq!(store.note(7).unwrap().text, "");
        assert_eq!(store.add_node(7, "b").unwrap(), 8);
    }

    #[test]
    fn status_round_trips_every_value_and_starts_not_started() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let a = store.add_node(p, "a").unwrap();
        assert_eq!(store.status(p).unwrap(), Some(Status::NotStarted));
        assert_eq!(store.status(a).unwrap(), Some(Status::NotStarted));
        // Written with the row, so an older app reads the same default.
        for (sql, id) in [
            ("SELECT status FROM projects WHERE id = ?1", p),
            ("SELECT status FROM nodes WHERE id = ?1", a),
        ] {
            let stored: String = store
                .conn
                .query_row(sql, params![id], |row| row.get(0))
                .unwrap();
            assert_eq!(stored, "NotStarted");
        }

        for status in Status::all() {
            assert_eq!(Status::parse(status.as_str()), Some(status));
            store.set_status(p, status).unwrap();
            store.set_status(a, status).unwrap();
            assert_eq!(store.status(p).unwrap(), Some(status));
            assert_eq!(store.status(a).unwrap(), Some(status));
        }
        let stored: String = store
            .conn
            .query_row(
                "SELECT status FROM nodes WHERE id = ?1",
                params![a],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, "Cancelled");
        assert!(matches!(
            store.set_status(42, Status::InProgress),
            Err(Error::NotFound)
        ));
    }

    #[test]
    fn a_node_added_under_a_node_also_starts_not_started() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let a = store.add_node(p, "a").unwrap();
        let b = store.add_node(a, "b").unwrap();
        assert_eq!(store.status(a).unwrap(), Some(Status::NotStarted));
        assert_eq!(store.status(b).unwrap(), Some(Status::NotStarted));
    }

    #[test]
    fn a_v2_database_with_unset_statuses_reads_not_started_unrewritten() {
        let scratch = Scratch::new("v2-status");
        let (p, a, b) = {
            let v2 = Connection::open(scratch.db()).unwrap();
            for (_, sql) in &MIGRATIONS[..2] {
                v2.execute_batch(sql).unwrap();
            }
            v2.pragma_update(None, "user_version", 2).unwrap();
            // One statement per row: each parent exists before its child.
            v2.execute(
                "INSERT INTO projects (id, name, folder, position, status) VALUES (4, 'P', NULL, 0, NULL)",
                [],
            )
            .unwrap();
            for (id, parent, name, status) in [
                (Some(7), None, "a", None),
                (Some(8), Some(7), "b", Some("InProgress")),
            ] {
                let mut insert = v2
                    .prepare(
                        "INSERT INTO nodes (id, project_id, parent_id, name, position, status)
                         VALUES (?1, 4, ?2, ?3, 0, ?4)",
                    )
                    .unwrap();
                insert.execute(params![id, parent, name, status]).unwrap();
            }
            (4, 7, 8)
        };

        let store = Store::open(scratch.db()).unwrap();
        for id in [p, a] {
            assert_eq!(store.status(id).unwrap(), Some(Status::NotStarted));
        }
        assert_eq!(store.status(b).unwrap(), Some(Status::InProgress));
        assert_eq!(
            store.statuses().unwrap(),
            HashMap::from([
                (p, Status::NotStarted),
                (a, Status::NotStarted),
                (b, Status::InProgress),
            ])
        );
        // Reading rewrote nothing: the rows keep their NULL.
        let unset: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM (
                     SELECT status FROM projects UNION ALL SELECT status FROM nodes)
                 WHERE status IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unset, 2);
        assert_eq!(rows(&store, "PRAGMA user_version"), 4);
        // A status nobody knows reads as Not Started too.
        store
            .conn
            .execute(
                "UPDATE nodes SET status = 'Someday' WHERE id = ?1",
                params![a],
            )
            .unwrap();
        assert_eq!(store.status(a).unwrap(), Some(Status::NotStarted));
        assert_eq!(store.statuses().unwrap()[&a], Status::NotStarted);
        assert!(matches!(store.status(42), Err(Error::NotFound)));
    }

    #[test]
    fn note_round_trips_text_and_images_as_png() {
        let scratch = Scratch::new("note");
        let id = {
            let store = Store::open(scratch.db()).unwrap();
            let p = store.add_project("P", None).unwrap();
            let a = store.add_node(p, "a").unwrap();
            assert_eq!(store.note(a).unwrap().text, "");
            assert!(store.note(a).unwrap().images.is_empty());

            let mut bmp = Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]))
                .write_to(&mut bmp, image::ImageFormat::Bmp)
                .unwrap();
            store
                .save_note(a, "Sketch\nsecond line", &[png(10), bmp.into_inner()], &[])
                .unwrap();
            a
        };

        let store = Store::open(scratch.db()).unwrap();
        let note = store.note(id).unwrap();
        assert_eq!(note.text, "Sketch\nsecond line");
        assert_eq!(note.images.len(), 2);
        assert_eq!(note.images[0].kind, "png");
        assert_eq!(note.images[1].kind, "png");
        assert_ne!(note.images[0].id, note.images[1].id);
        for (image, red) in note.images.iter().zip([10, 0]) {
            let decoded = image::load_from_memory(&image.data).unwrap();
            assert_eq!(decoded.width(), 2);
            assert_eq!(
                decoded.get_pixel(0, 0).0,
                [red, u8::from(red == 0) * 255, 0, 255]
            );
        }
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_images"), 2);
    }

    #[test]
    fn an_undecodable_image_is_refused_and_writes_nothing() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        store.save_note(p, "Kept", &[png(1)], &[]).unwrap();
        let before = store.note(p).unwrap();

        assert!(matches!(
            store.save_note(p, "Replaced", &[png(2), b"not an image".to_vec()], &[]),
            Err(Error::Image(_))
        ));
        assert_eq!(store.note(p).unwrap().text, before.text);
        assert_eq!(store.note(p).unwrap().images.len(), 1);
        assert_eq!(store.note(p).unwrap().images[0].data, png(1));
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM notes"), 1);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_images"), 1);
    }

    #[test]
    fn deleting_a_node_removes_its_note_images_and_status() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let other = store.add_project("Other", None).unwrap();
        let a = store.add_node(p, "a").unwrap();
        let b = store.add_node(a, "b").unwrap();
        for id in [p, a, b, other] {
            store.set_status(id, Status::Finished).unwrap();
            store.save_note(id, "n", &[png(1)], &[]).unwrap();
        }

        store.delete(a).unwrap();
        for id in [a, b] {
            assert!(matches!(store.status(id), Err(Error::NotFound)));
            assert_eq!(store.note(id).unwrap().images.len(), 0);
        }
        assert_eq!(store.status(p).unwrap(), Some(Status::Finished));
        assert_eq!(store.note(p).unwrap().images.len(), 1);
        assert_eq!(store.note(other).unwrap().images.len(), 1);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM notes"), 2);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_images"), 2);

        store.delete(p).unwrap();
        assert!(matches!(store.status(p), Err(Error::NotFound)));
        assert_eq!(store.note(p).unwrap().images.len(), 0);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM notes"), 1);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_images"), 1);
        assert_eq!(store.note(other).unwrap().images.len(), 1);
    }

    /// A text file and its bytes to attach, under `name`.
    fn text_file(name: &str, body: &str) -> (String, Vec<u8>) {
        (name.to_string(), body.as_bytes().to_vec())
    }

    #[test]
    fn files_round_trip_in_order_with_name_and_bytes() {
        let scratch = Scratch::new("files");
        let a = {
            let store = Store::open(scratch.db()).unwrap();
            let p = store.add_project("P", None).unwrap();
            let a = store.add_node(p, "a").unwrap();
            store
                .save_note(
                    a,
                    "Steps",
                    &[png(1)],
                    &[
                        text_file("steps.md", "one\ntwo\n"),
                        text_file("notes.txt", "café \u{1F600}"),
                    ],
                )
                .unwrap();
            a
        };

        let store = Store::open(scratch.db()).unwrap();
        let note = store.note(a).unwrap();
        assert_eq!(note.text, "Steps");
        assert_eq!(note.images.len(), 1);
        assert_eq!(note.files.len(), 2);
        assert_eq!(note.files[0].name, "steps.md");
        assert_eq!(note.files[0].data, b"one\ntwo\n");
        assert_eq!(note.files[1].name, "notes.txt");
        assert_eq!(note.files[1].data, "café \u{1F600}".as_bytes());
        assert_ne!(note.files[0].id, note.files[1].id);
        let positions: Vec<i64> = store
            .conn
            .prepare("SELECT position FROM note_files ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(positions, [0, 1]);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_files"), 2);

        // Saving again replaces the list: one kept, one dropped.
        store
            .save_note(a, "Steps", &[], &[text_file("notes.txt", "again")])
            .unwrap();
        let note = store.note(a).unwrap();
        assert_eq!(note.files.len(), 1);
        assert_eq!(note.files[0].name, "notes.txt");
        assert_eq!(note.files[0].data, b"again");
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_files"), 1);
    }

    #[test]
    fn a_file_that_is_not_utf8_is_refused_and_writes_nothing() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        store
            .save_note(p, "Kept", &[png(1)], &[text_file("old.md", "kept")])
            .unwrap();
        let before = store.note(p).unwrap();

        assert!(matches!(
            store.save_note(
                p,
                "Replaced",
                &[png(2)],
                &[text_file("fine.txt", "ok"), ("blob.bin".to_string(), vec![0xff, 0xfe])]
            ),
            Err(Error::File(name)) if name == "blob.bin"
        ));
        assert_eq!(store.note(p).unwrap(), before);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM notes"), 1);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_images"), 1);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_files"), 1);
    }

    #[test]
    fn a_v2_database_is_migrated_to_v4_with_its_note_and_images_intact() {
        let scratch = Scratch::new("v2");
        {
            let v2 = Connection::open(scratch.db()).unwrap();
            for (_, sql) in &MIGRATIONS[..2] {
                v2.execute_batch(sql).unwrap();
            }
            v2.pragma_update(None, "user_version", 2).unwrap();
            v2.execute_batch(
                "INSERT INTO projects (id, name, folder, position) VALUES (4, 'P', NULL, 0);
                 INSERT INTO notes (id, text) VALUES (4, 'Kept');
                 INSERT INTO note_images (id, note_id, position, kind, data)
                 VALUES (1, 4, 0, 'png', X'8950');",
            )
            .unwrap();
        }

        let store = Store::open(scratch.db()).unwrap();
        assert_eq!(rows(&store, "PRAGMA user_version"), 4);
        let note = store.note(4).unwrap();
        assert_eq!(note.text, "Kept");
        assert_eq!(note.images.len(), 1);
        assert_eq!(note.images[0].data, [0x89, 0x50]);
        assert!(note.files.is_empty(), "v2 knew no files");
        store
            .save_note(4, "Kept", &[], &[text_file("new.md", "after the step")])
            .unwrap();
        assert_eq!(store.note(4).unwrap().files[0].name, "new.md");
    }

    #[test]
    fn deleting_a_node_removes_its_files() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let a = store.add_node(p, "a").unwrap();
        for id in [p, a] {
            store
                .save_note(id, "n", &[], &[text_file("n.md", "n")])
                .unwrap();
        }
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_files"), 2);

        store.delete(a).unwrap();
        assert_eq!(store.note(a).unwrap().files.len(), 0);
        assert_eq!(store.note(p).unwrap().files.len(), 1);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_files"), 1);

        // Replacing the note drops its files with it.
        store.save_note(p, "n", &[], &[]).unwrap();
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_files"), 0);
    }

    #[test]
    fn a_blank_or_empty_note_saves_as_an_empty_note() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        store.save_note(p, "Kept", &[png(1)], &[]).unwrap();

        for blank in ["   \n\t", ""] {
            store.save_note(p, blank, &[], &[]).unwrap();
            let note = store.note(p).unwrap();
            assert_eq!(note.text, blank);
            assert!(note.images.is_empty());
        }
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM notes"), 1);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_images"), 0);
    }

    #[test]
    fn a_note_is_marked_by_its_text_or_an_image_only() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let n = store.add_node(p, "n").unwrap();
        assert!(!store.has_note(p).unwrap());
        store.save_note(p, "Ship it", &[], &[]).unwrap();
        assert!(store.has_note(p).unwrap());
        // A blank text alone is an empty note, as one never written.
        store.save_note(p, "  \n", &[], &[]).unwrap();
        assert!(!store.has_note(p).unwrap());
        store.save_note(p, "", &[png(1)], &[]).unwrap();
        assert!(store.has_note(p).unwrap());
        assert!(!store.has_note(n).unwrap());
    }

    #[test]
    fn a_note_is_marked_by_a_file_only() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        store
            .save_note(p, "", &[], &[("a.txt".to_string(), b"a".to_vec())])
            .unwrap();
        assert!(store.has_note(p).unwrap());
        // Once the file is gone, the note is empty again.
        store.save_note(p, " \t", &[], &[]).unwrap();
        assert!(!store.has_note(p).unwrap());
    }

    #[test]
    fn open_creates_the_database_file_when_missing() {
        let scratch = Scratch::new("create");
        assert!(!scratch.db().exists());
        Store::open(scratch.db()).unwrap();
        assert!(scratch.db().is_file());
    }

    // ── Moving ────────────────────────────────────────────────────────────

    /// `P > a, b, c` with `a > a1, a2`: (project, a, b, c, a1, a2).
    fn movable() -> (Store, [i64; 6]) {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let a = store.add_node(p, "a").unwrap();
        let b = store.add_node(p, "b").unwrap();
        let c = store.add_node(p, "c").unwrap();
        let a1 = store.add_node(a, "a1").unwrap();
        let a2 = store.add_node(a, "a2").unwrap();
        (store, [p, a, b, c, a1, a2])
    }

    /// Every node of the tree as (depth, id), in order.
    fn outline(tree: &[Project]) -> Vec<(usize, i64)> {
        fn walk(nodes: &[Node], depth: usize, out: &mut Vec<(usize, i64)>) {
            for node in nodes {
                out.push((depth, node.id));
                walk(&node.children, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        for project in tree {
            out.push((0, project.id));
            walk(&project.children, 1, &mut out);
        }
        out
    }

    /// The stored `position` of each of `ids`, in the order given, and
    /// whether every sibling list is numbered from 0 without a gap.
    fn positions(store: &Store, ids: &[i64]) -> (Vec<i64>, bool) {
        let of = |id: i64| -> i64 {
            store
                .conn
                .query_row(
                    "SELECT position FROM nodes WHERE id = ?1",
                    params![id],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let listed = ids.iter().map(|id| of(*id)).collect();
        let tree = store.tree().unwrap();
        let mut contiguous = true;
        // The roots of each project, then every node's children.
        let mut lists: Vec<(String, Option<i64>)> = tree
            .iter()
            .map(|project| {
                (
                    "SELECT position FROM nodes WHERE parent_id IS NULL AND project_id = ?1 ORDER BY position"
                        .to_string(),
                    Some(project.id),
                )
            })
            .collect();
        lists.extend(outline(&tree).into_iter().map(|(_, id)| {
            (
                "SELECT position FROM nodes WHERE parent_id = ?1 ORDER BY position".to_string(),
                Some(id),
            )
        }));
        for (sql, owner) in lists {
            let found: Vec<i64> = store
                .conn
                .prepare(&sql)
                .unwrap()
                .query_map(params![owner], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            contiguous &= found
                .iter()
                .enumerate()
                .all(|(i, position)| i as i64 == *position);
        }
        (listed, contiguous)
    }

    #[test]
    fn moving_between_parents_takes_the_subtree_and_renumbers_both_lists() {
        let (store, [p, a, b, c, a1, a2]) = movable();
        store.move_node(a1, Some(b), 0).unwrap();
        assert_eq!(
            outline(&store.tree().unwrap()),
            vec![(0, p), (1, a), (2, a2), (1, b), (2, a1), (1, c)]
        );
        assert_eq!(positions(&store, &[a2, a1]), (vec![0, 0], true));
        // Back under `a`, after `a2`.
        store.move_node(a1, Some(a), 5).unwrap();
        assert_eq!(
            outline(&store.tree().unwrap()),
            vec![(0, p), (1, a), (2, a2), (2, a1), (1, b), (1, c)]
        );
        assert_eq!(positions(&store, &[a2, a1]), (vec![0, 1], true));
        // A child takes its subtree along: `a` under `c` carries `a2` and `a1`.
        store.move_node(a, Some(c), 0).unwrap();
        assert_eq!(
            outline(&store.tree().unwrap()),
            vec![(0, p), (1, b), (1, c), (2, a), (3, a2), (3, a1)]
        );
        assert_eq!(
            positions(&store, &[a, b, c, a1, a2]),
            (vec![0, 0, 1, 1, 0], true)
        );
    }

    #[test]
    fn reordering_among_siblings_to_first_middle_and_last_keeps_them_numbered() {
        let (store, [p, a, b, c, a1, a2]) = movable();
        store.move_node(c, None, 0).unwrap();
        assert_eq!(positions(&store, &[a, b, c]), (vec![1, 2, 0], true));
        store.move_node(c, None, 2).unwrap();
        assert_eq!(positions(&store, &[a, b, c]), (vec![0, 1, 2], true));
        store.move_node(a, None, 1).unwrap();
        assert_eq!(positions(&store, &[a, b, c]), (vec![1, 0, 2], true));
        // A position past the end lands at the end.
        store.move_node(b, None, 99).unwrap();
        assert_eq!(
            outline(&store.tree().unwrap()),
            vec![(0, p), (1, a), (2, a1), (2, a2), (1, c), (1, b)]
        );
        assert_eq!(positions(&store, &[a, b, c]), (vec![0, 2, 1], true));
    }

    #[test]
    fn a_subtree_that_would_go_past_the_last_level_is_refused_and_writes_nothing() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let t = store.add_node(p, "t").unwrap();
        let t1 = store.add_node(t, "t1").unwrap();
        let a = store.add_node(p, "a").unwrap();
        let b = store.add_node(a, "b").unwrap();
        let c = store.add_node(b, "c").unwrap();
        assert_eq!(MAX_DEPTH, 3);
        let before = store.tree().unwrap();

        // `a` holds two levels below it: under `t1` its great-grandchild
        // would sit at depth 4.
        assert!(matches!(store.move_node(a, Some(t1), 0), Err(Error::Depth)));
        assert_eq!(store.tree().unwrap(), before);
        assert_eq!(positions(&store, &[t, a, b]), (vec![0, 1, 0], true));

        // `b` holds one level: under `t` its child lands on the last level.
        store.move_node(b, Some(t), 0).unwrap();
        assert_eq!(
            outline(&store.tree().unwrap()),
            vec![(0, p), (1, t), (2, b), (3, c), (2, t1), (1, a)]
        );
    }

    #[test]
    fn moving_under_itself_or_its_own_descendant_is_refused_and_writes_nothing() {
        let store = Store::in_memory().unwrap();
        let p = store.add_project("P", None).unwrap();
        let a = store.add_node(p, "a").unwrap();
        let b = store.add_node(a, "b").unwrap();
        let c = store.add_node(b, "c").unwrap();
        let before = store.tree().unwrap();

        assert!(matches!(
            store.move_node(a, Some(a), 0),
            Err(Error::OwnSubtree)
        ));
        assert!(matches!(
            store.move_node(a, Some(c), 0),
            Err(Error::OwnSubtree)
        ));
        assert_eq!(store.tree().unwrap(), before);
        assert_eq!(positions(&store, &[a, b, c]), (vec![0, 0, 0], true));
    }

    #[test]
    fn moving_into_another_project_or_to_an_unknown_place_is_refused_and_writes_nothing() {
        let store = Store::in_memory().unwrap();
        let one = store.add_project("One", None).unwrap();
        let a = store.add_node(one, "a").unwrap();
        let two = store.add_project("Two", None).unwrap();
        let x = store.add_node(two, "x").unwrap();
        let before = store.tree().unwrap();

        assert!(matches!(
            store.move_node(a, Some(x), 0),
            Err(Error::OtherProject)
        ));
        assert!(matches!(
            store.move_node(a, Some(two), 0),
            Err(Error::OtherProject)
        ));
        assert!(matches!(
            store.move_node(a, Some(999), 0),
            Err(Error::NotFound)
        ));
        assert!(matches!(
            store.move_node(999, None, 0),
            Err(Error::NotFound)
        ));
        assert!(matches!(
            store.move_node(one, None, 0),
            Err(Error::NotFound)
        ));
        assert_eq!(store.tree().unwrap(), before);
        assert_eq!(positions(&store, &[a, x]), (vec![0, 0], true));
    }

    // ── Example and start over ─────────────────────────────────────────────

    /// The shape of a tree: each name with its depth, ids aside.
    fn shape(tree: &[Project]) -> Vec<(usize, &str)> {
        fn below<'a>(
            nodes: &'a [gentle_core::projects::Node],
            depth: usize,
            out: &mut Vec<(usize, &'a str)>,
        ) {
            for node in nodes {
                out.push((depth, node.name.as_str()));
                below(&node.children, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        for project in tree {
            out.push((0, project.name.as_str()));
            below(&project.children, 1, &mut out);
        }
        out
    }

    /// The example as the user saved it: two main tasks, their subtasks.
    const EXAMPLE: [(usize, &str); 13] = [
        (0, "User login and register"),
        (1, "Login"),
        (2, "Validate credentials"),
        (2, "Session token"),
        (1, "Register"),
        (2, "Form validation"),
        (2, "Email confirmation"),
        (0, "User maintenance (crud)"),
        (1, "List users"),
        (1, "Create user"),
        (1, "Edit user"),
        (2, "Validate fields"),
        (1, "Delete user"),
    ];

    #[test]
    fn the_seeded_example_is_the_two_main_tasks_tree() {
        let store = Store::in_memory().unwrap();
        let example = store.example().unwrap();
        assert_eq!(shape(&example), EXAMPLE);
        // Structure only: no folder linked.
        assert!(example.iter().all(|project| project.folder.is_none()));
    }

    #[test]
    fn loading_the_example_replaces_the_content_and_repeats_identically() {
        let store = Store::in_memory().unwrap();
        let mine = store.add_project("Mine", Some("/mine")).unwrap();
        let gone = store.add_node(mine, "gone").unwrap();
        store.save_note(gone, "Kept", &[png(1)], &[]).unwrap();
        store.set_status(mine, Status::Finished).unwrap();

        store.load_example().unwrap();
        let loaded = store.tree().unwrap();
        assert_eq!(shape(&loaded), EXAMPLE);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM notes"), 0);
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM note_images"), 0);
        // Fresh ids from the one space, every one its own; nothing started.
        fn ids(nodes: &[gentle_core::projects::Node], out: &mut Vec<i64>) {
            for node in nodes {
                out.push(node.id);
                ids(&node.children, out);
            }
        }
        let mut all: Vec<i64> = loaded.iter().map(|project| project.id).collect();
        for project in &loaded {
            ids(&project.children, &mut all);
        }
        let mut unique = all.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!((all.len(), unique.len()), (EXAMPLE.len(), EXAMPLE.len()));
        let first_ids = all;
        let statuses = store.statuses().unwrap();
        assert_eq!(statuses.len(), EXAMPLE.len());
        assert!(
            statuses
                .values()
                .all(|status| *status == Status::NotStarted)
        );

        // Again: the same tree, no duplicates.
        store.load_example().unwrap();
        let again = store.tree().unwrap();
        assert_eq!(shape(&again), EXAMPLE);
        // The same ids both times: the pane's old ids are all gone before.
        assert_eq!(
            again.iter().map(|project| project.id).collect::<Vec<_>>(),
            first_ids.iter().take(2).copied().collect::<Vec<_>>()
        );
        assert_eq!(count(&store, "projects"), 2);
        assert_eq!(count(&store, "nodes"), EXAMPLE.len() as i64 - 2);
        assert_eq!(shape(&store.example().unwrap()), EXAMPLE);
    }

    #[test]
    fn delete_all_removes_everything_but_the_example() {
        let store = Store::in_memory().unwrap();
        let mine = store.add_project("Mine", Some("/mine")).unwrap();
        let a = store.add_node(mine, "a").unwrap();
        store
            .save_note(a, "Kept", &[png(1)], &[text_file("steps.md", "one")])
            .unwrap();
        store.set_status(a, Status::Cancelled).unwrap();
        let example = store.example().unwrap();

        store.delete_all().unwrap();
        assert!(store.tree().unwrap().is_empty());
        assert!(store.statuses().unwrap().is_empty());
        for table in ["projects", "nodes", "notes", "note_images", "note_files"] {
            assert_eq!(
                rows(&store, &format!("SELECT COUNT(*) FROM {table}")),
                0,
                "{table} is empty"
            );
        }
        assert_eq!(rows(&store, "SELECT COUNT(*) FROM examples"), 1);
        assert_eq!(store.example().unwrap(), example);

        // An empty store is fine too, and adding goes on from the top.
        store.delete_all().unwrap();
        assert_eq!(store.add_project("New", None).unwrap(), 1);
    }

    #[test]
    fn a_version_3_database_migrates_and_holds_the_example() {
        let scratch = Scratch::new("v3");
        let kept = {
            let old = Connection::open(scratch.db()).unwrap();
            for (target, sql) in MIGRATIONS.iter().take(3) {
                old.execute_batch(sql).unwrap();
                old.pragma_update(None, "user_version", *target as i64)
                    .unwrap();
            }
            old.query_row(
                "INSERT INTO projects (id, name, position) VALUES (7, 'Kept', 0) RETURNING id",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
        };

        let store = Store::open(scratch.db()).unwrap();
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 4);
        // What was there stays, beside the example.
        assert_eq!(names(&store.tree().unwrap()), [(kept, "Kept")]);
        assert_eq!(shape(&store.example().unwrap()), EXAMPLE);
    }
}
