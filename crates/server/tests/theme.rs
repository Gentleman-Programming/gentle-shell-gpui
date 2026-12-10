//! The phone client's theme endpoint over real HTTP, against the binary:
//! `GET /api/theme` answers the host's active theme as the base CSS-var
//! roles, uncached, and only `GET` is served there. Like `local.rs`, the
//! server runs against its own temp state folder and is stopped (and the
//! folder removed) when the test ends.

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// How long the server may take to come up, and one request to be answered.
const DEADLINE: Duration = Duration::from_secs(30);

/// A server serving phone access from `dir`, on a port of its own.
struct Web {
    dir: PathBuf,
    port: u16,
    child: Child,
}

impl Web {
    fn start(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gss-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // This machine is the host (an empty machine list), so `--web` serves.
        std::fs::write(dir.join("machines.json"), r#"{"host":true,"machines":[]}"#).unwrap();
        // A port nothing else holds this second.
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut child = Command::new(SERVER)
            .args(["run", &format!("--web={port}"), "--web-local"])
            .env("GENTLE_SHELL_SERVER_DIR", &dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let until = Instant::now() + DEADLINE;
        while !dir.join("web-prefix").exists() {
            assert!(
                Instant::now() < until,
                "phone access did not start within {DEADLINE:?}"
            );
            assert!(
                child.try_wait().unwrap().is_none(),
                "the server exited before serving"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        Self { dir, port, child }
    }

    /// The secret path prefix phone access serves under.
    fn prefix(&self) -> String {
        std::fs::read_to_string(self.dir.join("web-prefix"))
            .unwrap()
            .trim()
            .to_string()
    }

    /// One request over a raw connection, as a browser would send it; the
    /// whole answer, head and body.
    fn request(&self, method: &str, path: &str, headers: &[(&str, &str)]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(DEADLINE)).unwrap();
        let head = headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect::<String>();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{head}Connection: close\r\n\r\n",
            self.port
        )
        .unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        String::from_utf8_lossy(&answer).into_owned()
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        let mut stop = Command::new(SERVER);
        stop.arg("stop").env("GENTLE_SHELL_SERVER_DIR", &self.dir);
        let _ = stop.output();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `GET /api/theme`: the active theme as JSON, never cached; `POST` there:
/// not served. The theme itself is the machine's own choice — only the
/// answer's shape is pinned here, not a name.
#[test]
fn the_theme_endpoint_answers_the_active_theme_uncached_and_get_only() {
    let web = Web::start("web-theme");
    let path = format!("/{}/api/theme", web.prefix());
    let get = web.request("GET", &path, &[]);
    let (head, body) = get.split_once("\r\n\r\n").expect("an answer");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(
        head.contains("\r\nContent-Type: application/json\r\n"),
        "{head}"
    );
    assert!(head.contains("\r\nCache-Control: no-store\r\n"), "{head}");
    let answer: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    assert!(answer["name"].is_string(), "{answer}");
    assert!(answer["light"].is_boolean(), "{answer}");
    let vars = answer["vars"].as_object().expect("vars");
    let roles = [
        "bg", "fg", "muted", "petal", "raised", "warning", "success", "info", "error",
    ];
    assert_eq!(vars.len(), roles.len(), "{vars:?}");
    for role in roles {
        let hex = vars[role]
            .as_str()
            .unwrap_or_else(|| panic!("{role}: {vars:?}"));
        let digits = hex.strip_prefix('#').unwrap_or_default();
        assert!(
            hex.len() == 7
                && digits.len() == 6
                && digits
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "{role}: {hex} is not lowercase #rrggbb"
        );
    }
    // Anything but GET (and the JSON POSTs of the other routes): refused.
    let post = web.request(
        "POST",
        &path,
        &[
            ("Content-Type", "application/json"),
            ("Content-Length", "0"),
        ],
    );
    assert!(
        post.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"),
        "{post}"
    );
}
