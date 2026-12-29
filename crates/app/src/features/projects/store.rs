use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;

use gentle_core::projects::{self, MAX_DEPTH, Node, Project};
use rusqlite::{Connection, OptionalExtension, params};

const MIGRATIONS: [(u64, &str); 1] = [(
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
)];

const NEXT_PROJECT_POSITION: &str = "SELECT COALESCE(MAX(position) + 1, 0) FROM projects";
const NEXT_FREE_ID: &str =
    "SELECT COALESCE(MAX(id), 0) + 1 FROM (SELECT id FROM projects UNION ALL SELECT id FROM nodes)";
const NEXT_NODE_POSITION: &str =
    "SELECT COALESCE(MAX(position) + 1, 0) FROM nodes WHERE parent_id IS ?1";
const NEXT_ROOT_POSITION: &str =
    "SELECT COALESCE(MAX(position) + 1, 0) FROM nodes WHERE parent_id IS NULL AND project_id = ?1";

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    Depth,
    Name,
    NotFound,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "projects database: {error}"),
            Self::Depth => write!(f, "a node at depth {MAX_DEPTH} cannot hold children"),
            Self::Name => write!(f, "the name is blank"),
            Self::NotFound => write!(f, "the node does not exist"),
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

    /// A store for tests and headless UI tests.
    #[cfg(test)]
    pub fn in_memory() -> Result<Self, Error> {
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    pub fn app(dir: Option<PathBuf>) -> Result<Option<Self>, Error> {
        dir.map(|dir| Self::open(dir.join("projects.db")))
            .transpose()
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
        let position: i64 = self
            .conn
            .query_row(NEXT_PROJECT_POSITION, [], |row| row.get(0))?;
        self.conn.execute(
            "INSERT INTO projects (name, folder, position) VALUES (?1, ?2, ?3)",
            params![name, folder, position],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn add_node(&self, parent: i64, name: &str) -> Result<i64, Error> {
        let name = checked_name(name)?;
        let depth = self.depth_of(parent).ok_or(Error::NotFound)?;
        if depth >= MAX_DEPTH {
            return Err(Error::Depth);
        }
        let position: i64 = if depth == 0 {
            self.conn
                .query_row(NEXT_ROOT_POSITION, params![parent], |row| row.get(0))?
        } else {
            self.conn
                .query_row(NEXT_NODE_POSITION, params![parent], |row| row.get(0))?
        };
        let id: i64 = self.conn.query_row(NEXT_FREE_ID, [], |row| row.get(0))?;
        let changed = if depth == 0 {
            self.conn.execute(
                "INSERT INTO nodes (id, project_id, parent_id, name, position)
                 VALUES (?1, ?2, NULL, ?3, ?4)",
                params![id, parent, name, position],
            )?
        } else {
            self.conn.execute(
                "INSERT INTO nodes (id, project_id, parent_id, name, position)
                 SELECT ?2, project_id, id, ?3, ?4 FROM nodes WHERE id = ?1",
                params![parent, id, name, position],
            )?
        };
        debug_assert_eq!(changed, 1);
        Ok(id)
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

    pub fn set_folder(&self, project: i64, folder: Option<&str>) -> Result<(), Error> {
        not_found_if_empty(self.conn.execute(
            "UPDATE projects SET folder = ?1 WHERE id = ?2",
            params![folder, project],
        )?)?;
        Ok(())
    }

    pub fn delete(&self, id: i64) -> Result<(), Error> {
        if self
            .conn
            .execute("DELETE FROM nodes WHERE id = ?1", params![id])?
            == 0
        {
            not_found_if_empty(
                self.conn
                    .execute("DELETE FROM projects WHERE id = ?1", params![id])?,
            )?;
        }
        Ok(())
    }

    fn depth_of(&self, mut id: i64) -> Option<usize> {
        let is_project = self
            .conn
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
            let parent = self
                .conn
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
}

fn not_found_if_empty(changed: usize) -> Result<(), Error> {
    if changed == 0 {
        return Err(Error::NotFound);
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static SCRATCH_COUNT: AtomicUsize = AtomicUsize::new(0);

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
        assert!(matches!(
            store.set_folder(42, Some("/x")),
            Err(Error::NotFound)
        ));
        assert!(matches!(store.delete(42), Err(Error::NotFound)));
        assert!(store.tree().unwrap().is_empty());
    }

    #[test]
    fn rename_and_folder_persist_after_reopening_the_file() {
        let scratch = Scratch::new("reopen");
        let (p, a) = {
            let store = Store::open(scratch.db()).unwrap();
            let p = store.add_project("P", None).unwrap();
            let a = store.add_node(p, "a").unwrap();
            store.rename(p, "Renamed").unwrap();
            store.rename(a, "A2").unwrap();
            store.set_folder(p, Some("/work/p")).unwrap();
            (p, a)
        };

        let store = Store::open(scratch.db()).unwrap();
        assert_eq!(
            store.tree().unwrap(),
            vec![project(p, "Renamed", Some("/work/p"), vec![leaf(a, "A2")])]
        );
        store.set_folder(p, None).unwrap();
        assert_eq!(store.tree().unwrap()[0].folder, None);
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
        assert_eq!(version, 1);
        assert_eq!(tables, 2);
        assert!(store.tree().unwrap().is_empty());
        assert_eq!(store.add_project("P", None).unwrap(), 1);
    }

    #[test]
    fn app_resolves_none_and_the_database_file() {
        assert!(Store::app(None).unwrap().is_none());
        let scratch = Scratch::new("app");
        let dir = scratch.0.clone();
        Store::app(Some(dir)).unwrap().unwrap();
        assert!(scratch.db().is_file());
    }
}
