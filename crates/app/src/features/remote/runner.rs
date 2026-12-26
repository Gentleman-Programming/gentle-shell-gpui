//! Running a program on another machine for a tab that follows one of its
//! sessions (`exec`, `pi_rpc::remote::Execs`), or reading its Engram
//! (`engram`) or its files (`fs_list`, `fs_read`), or changing them
//! (`fs_create`, `fs_rename`, `fs_copy`, `fs_delete`, `fs_write`): a [`Runner`] is the
//! machine's way to do it off the UI thread, kept up to date with its
//! connection by `machines.rs`.

use std::path::Path;
use std::sync::{Arc, Mutex};

use pi_rpc::remote::relay::{
    EngramAnswer, EngramRead, Exec, ExecOutput, FsChange, FsFile, FsListing, FsRefusal, FsStamp,
    FsWriteRefusal,
};
use pi_rpc::remote::{Connection, Execs};

/// A machine's way to run a program there, for work off the UI thread:
/// its connection while it is up. Equal to another for the same machine.
#[derive(Clone)]
pub struct Runner {
    fingerprint: String,
    name: String,
    link: Arc<Mutex<Option<Link>>>,
}

/// A machine's connection, with the execs waiting on it.
struct Link {
    connection: Arc<Connection>,
    execs: Arc<Execs>,
}

impl Runner {
    pub(super) fn new(fingerprint: &str, name: &str) -> Self {
        Self {
            fingerprint: fingerprint.to_string(),
            name: name.to_string(),
            link: Arc::default(),
        }
    }

    /// The machine's name, as the person gave it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The machine's key fingerprint, as `machines.rs` knows it.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Run over `connection` from now on, its answers coming through
    /// `execs`; `None` while the machine is unreachable.
    pub(super) fn connect(&self, link: Option<(Arc<Connection>, Arc<Execs>)>) {
        *self.link.lock().unwrap() = link.map(|(connection, execs)| Link { connection, execs });
    }

    /// Run `exec` there and wait, blocking, for how it ended; why not (it
    /// isn't connected, it didn't answer, it lost the connection, it
    /// couldn't run it). Never sent again by itself: after an `Err` it may
    /// have run there.
    pub fn run(&self, exec: &Exec) -> Result<ExecOutput, String> {
        let (connection, execs) = self.link()?;
        execs
            .run(&connection, exec)
            .map_err(|why| format!("{}: {why}", self.name))
    }

    /// Read `read` from its Engram and wait, blocking, for what Engram
    /// answered; why not, in [`Self::run`]'s words. Ask only a machine
    /// whose server reads it (`machines.rs`).
    pub fn engram(&self, read: &EngramRead) -> Result<EngramAnswer, String> {
        let (connection, execs) = self.link()?;
        execs
            .read_engram(&connection, read)
            .map_err(|why| format!("{}: {why}", self.name))
    }

    /// List its folder `path` as the app's tree does (ignored entries only
    /// with `show_ignored`) and wait, blocking, for the entries and whether
    /// it has more; why not, in [`Self::run`]'s words. Ask only a machine
    /// whose server reads its files (`machines.rs`).
    pub fn list(&self, path: &Path, show_ignored: bool) -> Result<FsListing, String> {
        let (connection, execs) = self.link()?;
        execs
            .list_dir(&connection, &path.to_string_lossy(), show_ignored)
            .map_err(|why| format!("{}: {why}", self.name))
    }

    /// Read up to `limit` bytes of its file `path` (`0`: only its size and
    /// when it was written) and wait, blocking, for them; why not, as
    /// [`Self::list`] says it.
    pub fn read(&self, path: &Path, limit: u64) -> Result<FsFile, String> {
        let (connection, execs) = self.link()?;
        execs
            .read_file(&connection, &path.to_string_lossy(), limit)
            .map_err(|why| format!("{}: {why}", self.name))
    }

    /// Make `change` to its files and wait, blocking, for it to be made;
    /// why not, as [`Self::list`] says it, and whether it was a delete that
    /// machine has no trash for ([`FsRefusal::no_trash`]). Ask only a
    /// machine whose server changes its files (`machines.rs`).
    pub fn change(&self, change: &FsChange) -> Result<(), FsRefusal> {
        let (connection, execs) = self.link().map_err(|message| FsRefusal {
            message,
            no_trash: false,
        })?;
        execs
            .change_file(&connection, change)
            .map_err(|why| FsRefusal {
                message: format!("{}: {}", self.name, why.message),
                no_trash: why.no_trash,
            })
    }

    /// Save `data` as its file `path` while it is still as `expect` says
    /// (its size and last write when read), and wait, blocking, for what
    /// it is after; why not, as [`Self::list`] says it, and when it was
    /// written since, what it is now ([`FsWriteRefusal::conflict`]). Ask
    /// only a machine whose server changes its files (`machines.rs`).
    pub fn write(
        &self,
        path: &Path,
        data: &[u8],
        expect: FsStamp,
    ) -> Result<FsStamp, FsWriteRefusal> {
        let (connection, execs) = self.link().map_err(|message| FsWriteRefusal {
            message,
            conflict: None,
        })?;
        execs
            .write_file(&connection, &path.to_string_lossy(), data, expect)
            .map_err(|why| FsWriteRefusal {
                message: format!("{}: {}", self.name, why.message),
                conflict: why.conflict,
            })
    }

    /// Whether it is `other`, the same machine over the same connection
    /// slot: not one removed and added again under the same key.
    pub(crate) fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.link, &other.link)
    }

    /// Its connection and what waits on it; why not while it isn't up.
    fn link(&self) -> Result<(Arc<Connection>, Arc<Execs>), String> {
        self.link
            .lock()
            .unwrap()
            .as_ref()
            .map(|link| (link.connection.clone(), link.execs.clone()))
            .ok_or_else(|| format!("{} isn't connected", self.name))
    }

    /// A runner over `connection` for tests, its answers read on a thread
    /// of its own.
    #[cfg(test)]
    pub(crate) fn over(name: &str, connection: Connection) -> Self {
        let runner = Self::new(name, name);
        runner.answer_over(connection);
        runner
    }

    /// Run over `connection` from now on, its answers read on a thread of
    /// its own (tests).
    #[cfg(test)]
    pub(crate) fn answer_over(&self, connection: Connection) {
        let (connection, execs) = (Arc::new(connection), Arc::new(Execs::default()));
        let (incoming, reading) = (connection.incoming(), execs.clone());
        std::thread::spawn(move || {
            while let Ok(message) = incoming.recv_blocking() {
                reading.deliver(&message);
            }
            reading.lost();
        });
        self.connect(Some((connection, execs)));
    }
}

impl PartialEq for Runner {
    fn eq(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint
    }
}

impl Eq for Runner {}

impl std::hash::Hash for Runner {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.fingerprint.hash(state);
    }
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Runner({})", self.name)
    }
}
