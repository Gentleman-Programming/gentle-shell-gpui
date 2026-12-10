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

use gentle_core::theme::{css_roles, embedded_gentle};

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
        // The port pick races: the probe listener is dropped before the
        // server binds, so another process can take the port in between and
        // this attempt's bind fails. Retry with a fresh port, at most 3
        // attempts, instead of failing the whole test on that race.
        for _ in 0..3 {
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
            // Up once the prefix file appears; a failed bind shows as the
            // server exiting (its error goes to its log) or the file never
            // appearing within the wait.
            let until = Instant::now() + DEADLINE;
            loop {
                if dir.join("web-prefix").exists() {
                    return Self { dir, port, child };
                }
                if child.try_wait().unwrap().is_some() || Instant::now() >= until {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            // The attempt failed to listen: stop it and clean the folder
            // before trying a fresh port.
            let mut stop = Command::new(SERVER);
            stop.arg("stop").env("GENTLE_SHELL_SERVER_DIR", &dir);
            let _ = stop.output();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&dir);
        }
        panic!("phone access did not start within {DEADLINE:?} on any of 3 ports");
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
    // The role names are spelled once, in core: any theme answers them.
    let cute = embedded_gentle::<()>()
        .into_iter()
        .find(|theme| theme.name == "Gentleman-Cute")
        .expect("Gentleman-Cute is embedded");
    let roles = css_roles(&cute);
    assert_eq!(vars.len(), roles.len(), "{vars:?}");
    for (role, _) in roles {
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
