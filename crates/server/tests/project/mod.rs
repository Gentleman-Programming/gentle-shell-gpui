//! A project's own web server, for the tests that list pages.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A project's own web server, a process working in its folder: this test
/// binary again, running [`project_server`]. It ends when dropped, or with
/// this process (its stdin closes).
pub struct ProjectServer {
    child: Child,
    pub port: u16,
}

/// The file in a folder that makes [`project_server`] serve there; `quiet` in
/// it, it never answers.
const SERVES: &str = "serves";

impl ProjectServer {
    pub fn start(folder: &Path, quiet: bool) -> Self {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join(SERVES), if quiet { "quiet" } else { "" }).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["project::project_server", "--exact", "--nocapture"])
            // An argument no page may show.
            .arg("token=hunter2")
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut server = Self { child, port: 0 };
        let until = Instant::now() + Duration::from_secs(30);
        while server.port == 0 {
            assert!(Instant::now() < until, "the project's server never began");
            std::thread::sleep(Duration::from_millis(20));
            let port = std::fs::read_to_string(folder.join("port")).ok();
            server.port = port.and_then(|port| port.parse().ok()).unwrap_or(0);
        }
        server
    }
}

impl Drop for ProjectServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Not a test of its own: a [`ProjectServer`]'s process, in a folder with
/// [`SERVES`]; nothing anywhere else.
#[test]
fn project_server() {
    let Ok(how) = std::fs::read_to_string(SERVES) else {
        return;
    };
    std::thread::spawn(|| {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        std::process::exit(0);
    });
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    std::fs::write(
        "port.new",
        listener.local_addr().unwrap().port().to_string(),
    )
    .unwrap();
    std::fs::rename("port.new", "port").unwrap();
    let mut open = Vec::new();
    for socket in listener.incoming() {
        let mut socket = socket.unwrap();
        if how == "quiet" {
            open.push(socket);
            continue;
        }
        let (mut head, mut byte) = (Vec::new(), [0u8]);
        while !head.ends_with(b"\r\n\r\n") && socket.read_exact(&mut byte).is_ok() {
            head.push(byte[0]);
        }
        let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
    }
}
