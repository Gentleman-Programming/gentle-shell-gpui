//! The client end of `exec` ([`super::relay::Exec`]), `engram`
//! ([`super::relay::EngramRead`]), the file reads `fs_list` and `fs_read`
//! and the file changes ([`super::relay::FsChange`]): run a program on the
//! machine at the other end of a [`Connection`] to its
//! `gentle-shell-server` and wait for how it ended, or read its Engram or
//! its files, or change its files, and wait for what it answered.
//!
//! Whoever reads the connection hands every message to [`Execs::deliver`]
//! first, which takes the answers to all of them, and calls [`Execs::lost`]
//! once the connection ends; a caller waits in [`Execs::run`],
//! [`Execs::read_engram`], [`Execs::list_dir`], [`Execs::read_file`] or
//! [`Execs::change_file`] on a thread of its own (it blocks) for its own
//! answer. Ask only a server whose `hello` says it runs exec
//! ([`super::plain::runs_exec`]), reads Engram
//! ([`super::plain::runs_engram`]), reads files
//! ([`super::plain::runs_files`]) or changes them
//! ([`super::plain::runs_file_writes`]); an older one answers "unknown
//! message type".

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use serde_json::Value;

use super::Connection;
use super::relay::{
    self as wire, EngramAnswer, EngramRead, Exec, ExecOutput, FsChange, FsFile, FsListing,
    FsRefusal, FsStamp, FsWriteRefusal,
};

/// How long past an exec's own time its answer may take to arrive: its
/// output on the way, up to two [`wire::EXEC_OUTPUT_LIMIT`] streams.
const ANSWER_MARGIN: Duration = Duration::from_secs(30);

/// How long a file change may take to be answered: a copy or a move of a
/// large folder, or a cross-disk move, runs as long as it has to there,
/// and an answer given up on would report a change that is still made.
const CHANGE_WAIT: Duration = Duration::from_secs(600);

/// Why a run ended without an answer once its connection was lost.
pub const LOST: &str = "the connection to the machine was lost";

/// The execs and Engram reads one machine connection has in flight, by id.
#[derive(Default)]
pub struct Execs {
    next: AtomicU64,
    pending: Mutex<Pending>,
}

#[derive(Default)]
struct Pending {
    /// Each gets the message that answers it.
    waiting: HashMap<String, mpsc::SyncSender<Result<Value, String>>>,
    /// The connection ended ([`Execs::lost`]).
    lost: bool,
}

impl Execs {
    /// Run `exec` on the server `connection` reaches and wait, blocking, for
    /// how it ended: up to its own time and [`ANSWER_MARGIN`]. An `Err`
    /// says why it didn't run or finish, in the server's words, that no
    /// answer came, or that the connection was lost ([`LOST`]). Never
    /// send it again by itself after an `Err`: it may have run.
    pub fn run(&self, connection: &Connection, exec: &Exec) -> Result<ExecOutput, String> {
        self.run_within(connection, exec, exec.timeout() + ANSWER_MARGIN)
    }

    /// [`Self::run`], waiting at most `wait` for the answer.
    fn run_within(
        &self,
        connection: &Connection,
        exec: &Exec,
        wait: Duration,
    ) -> Result<ExecOutput, String> {
        let answer = self.ask(connection, "exec", |id| wire::exec(id, exec), wait)?;
        wire::parse_exec_answer(&answer).map_or_else(
            || Err("the server's answer was malformed".into()),
            |(_, o)| o,
        )
    }

    /// Read `read` from the Engram of the machine `connection` reaches and
    /// wait, blocking, for what it answered: up to the server's own wait
    /// for Engram and [`ANSWER_MARGIN`]. An `Err` says why there is no
    /// answer, as [`Self::run`]'s do.
    pub fn read_engram(
        &self,
        connection: &Connection,
        read: &EngramRead,
    ) -> Result<EngramAnswer, String> {
        let wait = Duration::from_millis(wire::ENGRAM_TIMEOUT_MS) + ANSWER_MARGIN;
        let answer = self.ask(connection, "engram", |id| wire::engram(id, read), wait)?;
        wire::parse_engram_answer(&answer)
            .unwrap_or_else(|| Err("the server's answer was malformed".into()))
    }

    /// List the folder `path` of the machine `connection` reaches, as the
    /// app's tree does (ignored entries only with `show_ignored`), and wait,
    /// blocking, up to [`ANSWER_MARGIN`] for its entries and whether it has
    /// more. An `Err` says why there are none, as [`Self::run`]'s do.
    pub fn list_dir(
        &self,
        connection: &Connection,
        path: &str,
        show_ignored: bool,
    ) -> Result<FsListing, String> {
        let answer = self.ask(
            connection,
            "fs",
            |id| wire::fs_list(id, path, show_ignored),
            ANSWER_MARGIN,
        )?;
        wire::parse_fs_list_answer(&answer)
            .unwrap_or_else(|| Err("the server's answer was malformed".into()))
    }

    /// Read up to `limit` bytes of the file `path` of the machine
    /// `connection` reaches (`0`: only its size and when it was written),
    /// and wait, blocking, up to [`ANSWER_MARGIN`] for them. An `Err` says
    /// why nothing was read, as [`Self::run`]'s do.
    pub fn read_file(
        &self,
        connection: &Connection,
        path: &str,
        limit: u64,
    ) -> Result<FsFile, String> {
        let answer = self.ask(
            connection,
            "fs",
            |id| wire::fs_read(id, path, limit),
            ANSWER_MARGIN,
        )?;
        wire::parse_fs_read_answer(&answer)
            .unwrap_or_else(|| Err("the server's answer was malformed".into()))
    }

    /// Make `change` to the files of the machine `connection` reaches, and
    /// wait, blocking, up to [`CHANGE_WAIT`] for it to be made. An `Err`
    /// says why it wasn't, and whether it was a delete that machine has no
    /// trash for ([`FsRefusal::no_trash`]).
    pub fn change_file(&self, connection: &Connection, change: &FsChange) -> Result<(), FsRefusal> {
        let refused = |message: String| FsRefusal {
            message,
            no_trash: false,
        };
        let answer = self
            .ask(
                connection,
                "fs",
                |id| wire::fs_change(id, change),
                CHANGE_WAIT,
            )
            .map_err(refused)?;
        wire::parse_fs_done_answer(&answer)
            .unwrap_or_else(|| Err(refused("the server's answer was malformed".into())))
    }

    /// Save `data` as the file `path` of the machine `connection` reaches,
    /// while it is still as `expect` says (as it was read), and wait,
    /// blocking, up to [`CHANGE_WAIT`] for its size and last write now. An
    /// `Err` says why it wasn't saved, and when it was written since it was
    /// read, how it is now ([`FsWriteRefusal::conflict`]).
    pub fn write_file(
        &self,
        connection: &Connection,
        path: &str,
        data: &[u8],
        expect: FsStamp,
    ) -> Result<FsStamp, FsWriteRefusal> {
        let refused = |message: String| FsWriteRefusal {
            message,
            conflict: None,
        };
        // The server would refuse it, or drop the connection over its line.
        if data.len() as u64 > wire::FS_READ_LIMIT {
            let limit = wire::FS_READ_LIMIT / (1024 * 1024);
            return Err(refused(format!("{path} is larger than {limit} MB")));
        }
        let answer = self
            .ask(
                connection,
                "fs",
                |id| wire::fs_write(id, path, data, expect),
                CHANGE_WAIT,
            )
            .map_err(refused)?;
        wire::parse_fs_write_answer(&answer)
            .unwrap_or_else(|| Err(refused("the server's answer was malformed".into())))
    }

    /// Send what `message` makes of a new id starting with `kind`, and
    /// wait at most `wait` for the message that answers it.
    fn ask(
        &self,
        connection: &Connection,
        kind: &str,
        message: impl FnOnce(&str) -> Value,
        wait: Duration,
    ) -> Result<Value, String> {
        let id = format!("{kind}-{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        let (answer, answered) = mpsc::sync_channel(1);
        {
            let mut pending = self.pending.lock().unwrap();
            if pending.lost {
                return Err(LOST.to_string());
            }
            pending.waiting.insert(id.clone(), answer);
        }
        if let Err(error) = connection.send(&message(&id)) {
            self.pending.lock().unwrap().waiting.remove(&id);
            return Err(format!("could not send the command: {error:#}"));
        }
        let outcome = answered.recv_timeout(wait);
        self.pending.lock().unwrap().waiting.remove(&id);
        outcome.unwrap_or_else(|_| {
            Err(format!(
                "the machine didn't answer within {} ms",
                wait.as_millis()
            ))
        })
    }

    /// Give `message` to the run or read waiting for it, when it answers
    /// one. Whether it was one: `exec_result`, `exec_error`,
    /// `engram_result`, `fs_list_result`, `fs_read_result`, `fs_done` and
    /// `fs_write_result` always are
    /// (one nobody waits for any more is dropped), an `error` only when it
    /// names one in flight.
    pub fn deliver(&self, message: &Value) -> bool {
        let kind = message["type"].as_str();
        let (
            Some(id),
            Some(
                "exec_result" | "exec_error" | "engram_result" | "fs_list_result"
                | "fs_read_result" | "fs_done" | "fs_write_result" | "error",
            ),
        ) = (message["id"].as_str(), kind)
        else {
            return false;
        };
        let waiting = self.pending.lock().unwrap().waiting.remove(id);
        let ours = waiting.is_some() || kind != Some("error");
        if let Some(waiting) = waiting {
            let _ = waiting.try_send(Ok(message.clone()));
        }
        ours
    }

    /// The connection ended: every run waiting ends now with [`LOST`],
    /// and so does every later one, without being sent.
    pub fn lost(&self) {
        let mut pending = self.pending.lock().unwrap();
        pending.lost = true;
        for (_, waiting) in pending.waiting.drain() {
            let _ = waiting.try_send(Err(LOST.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::Stream;
    use crate::remote::relay::{FsEntry, error, exec_error, exec_result};
    use serde_json::json;
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;

    /// Both ends of a plain connection over 127.0.0.1.
    fn pair() -> (Connection, Connection) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        (
            Connection::plain(Stream::Tcp(client), "server".into()).unwrap(),
            Connection::plain(Stream::Tcp(server), "client".into()).unwrap(),
        )
    }

    /// The app's reader: every message goes through `execs` first; the
    /// others are kept, and returned once the connection closes, when
    /// `execs` hears it was lost.
    fn read(connection: &Connection, execs: &Arc<Execs>) -> std::thread::JoinHandle<Vec<Value>> {
        let (incoming, execs) = (connection.incoming(), execs.clone());
        std::thread::spawn(move || {
            let mut others = Vec::new();
            while let Ok(message) = incoming.recv_blocking() {
                if !execs.deliver(&message) {
                    others.push(message);
                }
            }
            execs.lost();
            others
        })
    }

    fn ls() -> Exec {
        Exec {
            cwd: "/work".into(),
            argv: vec!["ls".into()],
            env: Vec::new(),
            timeout_ms: Some(2_000),
        }
    }

    #[test]
    fn a_run_waits_for_the_answer_to_its_own_exec() {
        let (client, server) = pair();
        let execs = Arc::new(Execs::default());
        let reader = read(&client, &execs);
        let output = ExecOutput {
            code: Some(0),
            stdout: "a\n".into(),
            stderr: String::new(),
            truncated: false,
        };
        let served = output.clone();
        let host = std::thread::spawn(move || {
            let incoming = server.incoming();
            let first = incoming.recv_blocking().unwrap();
            let id = first["id"].as_str().unwrap().to_string();
            assert_eq!(
                first,
                json!({"type": "exec", "id": id, "cwd": "/work", "argv": ["ls"],
                    "timeoutMs": 2_000})
            );
            // Other messages and others' answers go on to the app.
            server
                .send(&json!({"type": "sessions", "sessions": []}))
                .unwrap();
            server.send(&exec_result("someone-else", &served)).unwrap();
            server.send(&exec_result(&id, &served)).unwrap();
            let second = incoming.recv_blocking().unwrap();
            let id = second["id"].as_str().unwrap();
            server
                .send(&exec_error(id, "program not found: ls"))
                .unwrap();
            // A server from before exec.
            let third = incoming.recv_blocking().unwrap();
            server
                .send(&error(&third, "unknown message type \"exec\""))
                .unwrap();
            server
        });
        assert_eq!(execs.run(&client, &ls()), Ok(output));
        assert_eq!(
            execs.run(&client, &ls()),
            Err("program not found: ls".to_string())
        );
        assert_eq!(
            execs.run(&client, &ls()),
            Err("unknown message type \"exec\"".to_string())
        );
        drop(host.join().unwrap());
        drop(client);
        assert_eq!(
            reader.join().unwrap(),
            [json!({"type": "sessions", "sessions": []})]
        );
    }

    #[test]
    fn an_engram_read_waits_for_its_own_answer() {
        let (client, server) = pair();
        let execs = Arc::new(Execs::default());
        let reader = read(&client, &execs);
        let host = std::thread::spawn(move || {
            let incoming = server.incoming();
            let first = incoming.recv_blocking().unwrap();
            let id = first["id"].as_str().unwrap().to_string();
            assert_eq!(
                first,
                json!({"type": "engram", "id": id,
                    "read": {"kind": "recent", "project": "shop", "limit": 61}})
            );
            server
                .send(&json!({"type": "engram_result", "id": "someone-else", "status": 200}))
                .unwrap();
            server
                .send(&json!({"type": "engram_result", "id": id, "status": 200, "body": [1]}))
                .unwrap();
            let second = incoming.recv_blocking().unwrap();
            server
                .send(&error(&second, "Engram is not running on this machine"))
                .unwrap();
            server
        });
        let recent = EngramRead::Recent {
            project: Some("shop".into()),
            limit: 61,
        };
        assert_eq!(
            execs.read_engram(&client, &recent),
            Ok(EngramAnswer {
                status: 200,
                body: Some(json!([1]))
            })
        );
        assert_eq!(
            execs.read_engram(&client, &EngramRead::Observation { id: 7 }),
            Err("Engram is not running on this machine".to_string())
        );
        drop(host.join().unwrap());
        drop(client);
        assert!(reader.join().unwrap().is_empty());
    }

    /// A malformed `exec_result` or `exec_error` naming a run in flight
    /// ends that run at once, saying so (an `exec_error` without its
    /// `error`, that no reason was given), rather than leaving it to wait
    /// out its time.
    #[test]
    fn a_malformed_answer_fails_its_run_at_once() {
        let (client, server) = pair();
        let execs = Arc::new(Execs::default());
        let _reader = read(&client, &execs);
        let host = std::thread::spawn(move || {
            let incoming = server.incoming();
            for malformed in [
                json!({"type": "exec_result", "code": "zero"}),
                json!({"type": "exec_error"}),
            ] {
                let sent = incoming.recv_blocking().unwrap();
                let mut answer = malformed;
                answer["id"] = sent["id"].clone();
                server.send(&answer).unwrap();
            }
            server
        });
        for why in [
            "the server's answer was malformed",
            "the server gave no reason",
        ] {
            let started = std::time::Instant::now();
            assert_eq!(
                execs.run_within(&client, &ls(), Duration::from_secs(30)),
                Err(why.to_string())
            );
            assert!(started.elapsed() < Duration::from_secs(5));
        }
        drop(host.join().unwrap());
        assert!(execs.pending.lock().unwrap().waiting.is_empty());
    }

    /// A listing and a file read each wait for their own answer, and a
    /// refusal comes back in the server's words.
    #[test]
    fn file_reads_wait_for_their_own_answers() {
        let (client, server) = pair();
        let execs = Arc::new(Execs::default());
        let reader = read(&client, &execs);
        let host = std::thread::spawn(move || {
            let incoming = server.incoming();
            let list = incoming.recv_blocking().unwrap();
            let id = list["id"].as_str().unwrap().to_string();
            assert_eq!(
                list,
                json!({"type": "fs_list", "id": id, "path": "/w", "showIgnored": true})
            );
            let entry = FsEntry {
                name: "src".into(),
                is_dir: true,
                hidden: false,
                ignored: false,
            };
            server
                .send(&wire::fs_list_result("someone-else", &[]))
                .unwrap();
            server.send(&wire::fs_list_result(&id, &[entry])).unwrap();
            let read = incoming.recv_blocking().unwrap();
            assert_eq!(read["limit"], 0);
            let file = FsFile {
                len: 3,
                modified: Some(9),
                data: Vec::new(),
                truncated: true,
            };
            let id = read["id"].as_str().unwrap();
            server.send(&wire::fs_read_result(id, &file)).unwrap();
            let refused = incoming.recv_blocking().unwrap();
            server
                .send(&error(&refused, "/w/a is a folder, not a file"))
                .unwrap();
            server
        });
        assert_eq!(
            execs
                .list_dir(&client, "/w", true)
                .map(|l| (l.entries.len(), l.truncated)),
            Ok((1, false))
        );
        assert_eq!(
            execs
                .read_file(&client, "/w/f", 0)
                .map(|f| (f.len, f.modified)),
            Ok((3, Some(9)))
        );
        assert_eq!(
            execs.read_file(&client, "/w/a", 10),
            Err("/w/a is a folder, not a file".to_string())
        );
        drop(host.join().unwrap());
        drop(client);
        assert!(reader.join().unwrap().is_empty());
    }

    /// A save waits for its own answer: the file's stamp after, or the one
    /// it has now when it was written since it was read.
    #[test]
    fn saves_wait_for_their_own_answers() {
        let (client, server) = pair();
        let execs = Arc::new(Execs::default());
        let reader = read(&client, &execs);
        let read_as = FsStamp {
            len: 3,
            modified: Some(10),
        };
        let now = FsStamp {
            len: 4,
            modified: Some(20),
        };
        let host = std::thread::spawn(move || {
            let incoming = server.incoming();
            let asked = incoming.recv_blocking().unwrap();
            let id = asked["id"].as_str().unwrap().to_string();
            assert_eq!(asked, wire::fs_write(&id, "/w/f", b"new!", read_as));
            server.send(&wire::fs_write_result(&id, now)).unwrap();
            let asked = incoming.recv_blocking().unwrap();
            let id = asked["id"].as_str().unwrap().to_string();
            let conflict = FsWriteRefusal {
                message: "written since".into(),
                conflict: Some(now),
            };
            server
                .send(&wire::fs_write_refused(&id, &conflict))
                .unwrap();
            server
        });
        // Past what a save carries: refused here, and nothing is sent.
        let large = vec![b'x'; wire::FS_READ_LIMIT as usize + 1];
        assert_eq!(
            execs.write_file(&client, "/w/f", &large, read_as),
            Err(FsWriteRefusal {
                message: "/w/f is larger than 8 MB".into(),
                conflict: None
            })
        );
        assert_eq!(execs.write_file(&client, "/w/f", b"new!", read_as), Ok(now));
        assert_eq!(
            execs.write_file(&client, "/w/f", b"mine", read_as),
            Err(FsWriteRefusal {
                message: "written since".into(),
                conflict: Some(now)
            })
        );
        drop(host.join().unwrap());
        drop(client);
        assert!(reader.join().unwrap().is_empty());
    }

    /// A file change waits for its own `fs_done`; a refused delete says
    /// whether the machine has no trash.
    #[test]
    fn file_changes_wait_for_their_own_answers() {
        let (client, server) = pair();
        let execs = Arc::new(Execs::default());
        let reader = read(&client, &execs);
        let create = FsChange::Create {
            path: "/w/a".into(),
            is_dir: false,
        };
        let delete = FsChange::Delete {
            path: "/w/a".into(),
            permanent: false,
        };
        let (sent_create, sent_delete) = (create.clone(), delete.clone());
        let host = std::thread::spawn(move || {
            let incoming = server.incoming();
            let asked = incoming.recv_blocking().unwrap();
            let id = asked["id"].as_str().unwrap().to_string();
            assert_eq!(asked, wire::fs_change(&id, &sent_create));
            server.send(&wire::fs_done("someone-else")).unwrap();
            server.send(&wire::fs_done(&id)).unwrap();
            let asked = incoming.recv_blocking().unwrap();
            let id = asked["id"].as_str().unwrap().to_string();
            assert_eq!(asked, wire::fs_change(&id, &sent_delete));
            server
                .send(&wire::fs_refused(&id, "no trash here", true))
                .unwrap();
            server
        });
        assert_eq!(execs.change_file(&client, &create), Ok(()));
        assert_eq!(
            execs.change_file(&client, &delete),
            Err(FsRefusal {
                message: "no trash here".into(),
                no_trash: true
            })
        );
        drop(host.join().unwrap());
        drop(client);
        assert!(reader.join().unwrap().is_empty());
    }

    #[test]
    fn a_run_with_no_answer_in_time_says_so_and_forgets_it() {
        let (client, server) = pair();
        let execs = Arc::new(Execs::default());
        let _reader = read(&client, &execs);
        let started = std::time::Instant::now();
        assert_eq!(
            execs.run_within(&client, &ls(), Duration::from_millis(200)),
            Err("the machine didn't answer within 200 ms".to_string())
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        let sent = server.incoming().recv_blocking().unwrap();
        // A late answer is taken, and goes nowhere.
        let late = exec_error(sent["id"].as_str().unwrap(), "late");
        assert!(execs.deliver(&late));
        assert!(execs.pending.lock().unwrap().waiting.is_empty());
    }

    #[test]
    fn a_run_fails_at_once_when_its_connection_is_lost() {
        let (client, server) = pair();
        let client = Arc::new(client);
        let execs = Arc::new(Execs::default());
        let reader = read(&client, &execs);
        let running = {
            let (client, execs) = (client.clone(), execs.clone());
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                (execs.run(&client, &ls()), started.elapsed())
            })
        };
        // The exec reached the machine; then its connection drops.
        server.incoming().recv_blocking().unwrap();
        drop(server);
        let (outcome, waited) = running.join().unwrap();
        assert_eq!(outcome, Err(LOST.to_string()));
        assert!(waited < Duration::from_secs(5), "{waited:?}");
        reader.join().unwrap();
        // Later ones too, without waiting.
        assert_eq!(execs.run(&client, &ls()), Err(LOST.to_string()));
        assert!(execs.pending.lock().unwrap().waiting.is_empty());
    }

    #[test]
    fn a_run_on_a_closed_connection_fails_at_once() {
        let (client, server) = pair();
        drop(server);
        client.finish();
        let execs = Execs::default();
        let failed = execs.run(&client, &ls()).unwrap_err();
        assert!(
            failed.starts_with("could not send the command: "),
            "{failed}"
        );
        assert!(execs.pending.lock().unwrap().waiting.is_empty());
    }
}
