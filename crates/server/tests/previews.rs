//! Previews end to end: a server made host with phone access answers
//! `GET api/previews` with what this machine serves on loopback (its HTTP
//! servers and their page titles), the desktop app's device hub when it
//! answers, and the preview gateway's port, URL and `tailscale serve`
//! command. Only servers of this machine's projects are listed: those whose
//! process works in a session's folder or the git repository it is in. The
//! "project's dev servers" are stub listeners here, in this test's process
//! (working in this package's folder, a session's) or in one of its own
//! ([`DevServer`]).
#![cfg(unix)]

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// One test at a time: every server lists every loopback listener of this
/// machine, so another test's server would probe this one's stubs.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    TEST.fetch_add(1, Ordering::SeqCst);
    serial
}

/// Which test holds [`serial`]: a test's stubs stop listening once another
/// does ([`accept_each`]).
static TEST: AtomicUsize = AtomicUsize::new(0);

/// Serve each connection `listener` takes with `serve`, on a thread of its
/// own, until another test holds [`serial`]: then it stops listening, so no
/// test's stub is listed in another's previews (where its title, asked in
/// the background, could come at any time).
fn accept_each(listener: TcpListener, serve: impl Fn(TcpStream) + Send + Sync + 'static) {
    let test = TEST.load(Ordering::SeqCst);
    listener.set_nonblocking(true).unwrap();
    let serve = Arc::new(serve);
    std::thread::spawn(move || {
        while TEST.load(Ordering::SeqCst) == test {
            match listener.accept() {
                Ok((socket, _)) => {
                    let _ = socket.set_nonblocking(false);
                    let serve = serve.clone();
                    std::thread::spawn(move || serve(socket));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return,
            }
        }
    });
}

/// A temporary home for the server's state, a stand-in agent and the
/// desktop app's data folder; the server is stopped and the folder removed
/// when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Short: the socket path must fit in sun_path.
        let dir = std::env::temp_dir().join(format!("gsp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app")).unwrap();
        // A stand-in agent that stays until the server lets go of it, so a
        // session opened stays listed.
        let agent = dir.join("gentle-shell");
        std::fs::write(&agent, "#!/bin/sh\nexec cat >/dev/null\n").unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self(dir)
    }

    fn command(&self, arg: &str) -> Command {
        let mut command = Command::new(SERVER);
        command
            .arg(arg)
            .env("GENTLE_SHELL_SERVER_DIR", self.0.join("state"))
            .env("GENTLE_SHELL_BIN", self.0.join("gentle-shell"))
            // The desktop app's folder: never the real one.
            .env("GENTLE_SHELL_GPUI_DATA_DIR", self.0.join("app"))
            // No Tailscale unless a test stands one in.
            .env("GENTLE_SHELL_TAILSCALE", self.0.join("no-tailscale"));
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    /// A client through `stdio`, past `hello`.
    fn client(&self) -> Connection {
        let child = self
            .command("stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let connection = Connection::plain(Stream::Child(child), "test".into()).unwrap();
        connection.send(&plain::hello()).unwrap();
        let hello = plain::first_message(&connection, Duration::from_secs(20)).expect("hello");
        plain::check_hello(&hello).unwrap();
        connection
    }

    /// The desktop app's device hub record, as the app writes it.
    fn hub_record(&self, port: u16) {
        let devices = self.0.join("app").join("devices");
        std::fs::create_dir_all(&devices).unwrap();
        let record = json!({"port": port, "pid": 1}).to_string();
        std::fs::write(devices.join("hub.json"), record).unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A loopback port nothing listens on, from 15000-17499: below every
/// system's ephemeral range (Linux 32768-60999, macOS 49152-65535), where
/// port 0 and outgoing connections take theirs, so none of those lands on
/// it meanwhile. The other test files pick theirs apart: gateway.rs
/// 10000-12499, remote_gateway.rs 12500-14999, tcp.rs 17500-19999,
/// server.rs 20000-29999. Still only free when looked at: what binds it
/// itself takes another when it was taken first ([`listen`]).
fn free_port() -> u16 {
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let call = CALLS.fetch_add(1, Ordering::SeqCst);
    let start = ((std::process::id() + call * 101) % 2_500) as u16;
    (0..2_500)
        .map(|step| 15_000 + (start + step * 7) % 2_500)
        .find(|port| TcpStream::connect(("127.0.0.1", *port)).is_err())
        .expect("a free port")
}

/// How phone access stands, from the next `hosting`.
fn web_of(connection: &Connection) -> relay::WebStatus {
    loop {
        let message =
            plain::first_message(connection, Duration::from_secs(10)).expect("a hosting came");
        if message["type"] == "hosting" {
            return relay::WebStatus::parse(&message).expect("hosting says web");
        }
    }
}

/// A stand-in `tailscale` CLI: `status` says this machine is
/// box.tail1234.ts.net, owned by me@example.com; `serve status --json`
/// prints `serve`.
fn stand_in_tailscale(scratch: &Scratch, serve: &Value) -> PathBuf {
    let status = json!({
        "BackendState": "Running",
        "Self": {"UserID": 7, "Tags": null, "TailscaleIPs": ["127.0.0.1"],
            "DNSName": "box.tail1234.ts.net."},
        "User": {"7": {"ID": 7, "LoginName": "me@example.com"}}
    });
    std::fs::write(scratch.0.join("status.json"), status.to_string()).unwrap();
    std::fs::write(scratch.0.join("serve.json"), serve.to_string()).unwrap();
    let tailscale = scratch.0.join("tailscale");
    let dir = scratch.0.display();
    std::fs::write(
        &tailscale,
        format!(
            "#!/bin/sh\ncase \"$1\" in status) cat '{dir}/status.json' ;; \
             serve) cat '{dir}/serve.json' ;; esac\n"
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&tailscale, std::fs::Permissions::from_mode(0o755)).unwrap();
    tailscale
}

/// Start a server with phone access on `phone` and its gateway on
/// `gateway`, made host, for `--web-local` requests; `env` besides. The
/// client and phone access's prefix.
fn serve(
    scratch: &Scratch,
    phone: u16,
    gateway: u16,
    env: &[(&str, &Path)],
) -> (Connection, String) {
    serve_with(scratch, phone, gateway, env, &[])
}

/// [`serve`], the host's list of other machines `machines`.
fn serve_with(
    scratch: &Scratch,
    phone: u16,
    gateway: u16,
    env: &[(&str, &Path)],
    machines: &[Value],
) -> (Connection, String) {
    let started = scratch
        .command("start")
        .arg(format!("--web={phone}"))
        .arg(format!("--web-gateway={gateway}"))
        .arg("--web-local")
        .envs(env.iter().map(|(key, value)| (*key, value)))
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(machines)).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    assert_eq!(web.prefix.len(), 64);
    (client, web.prefix)
}

/// The next message of `kind` `connection` gets; an `error` fails the test.
fn next_of(connection: &Connection, kind: &str) -> Value {
    loop {
        let message = plain::first_message(connection, Duration::from_secs(20))
            .unwrap_or_else(|| panic!("no {kind} came"));
        assert_ne!(message["type"], "error", "{message}");
        if message["type"] == kind {
            return message;
        }
    }
}

/// A session of the server in `folder`, opened by `client`: its folder
/// makes a project of this machine's.
fn session_in(client: &Connection, folder: &Path) {
    client
        .send(&relay::open("project", folder.to_str().unwrap()))
        .unwrap();
    let opened = next_of(client, "opened");
    assert_eq!(opened["id"], "project", "{opened}");
}

/// A project's dev server in a process of its own, working in a folder of
/// the test's choosing: this test binary again, running [`dev_server`],
/// which answers every request on `port` with a page titled as asked. It is
/// killed when dropped, and ends by itself once the test's process does
/// (its stdin closes).
struct DevServer {
    child: Child,
    port: u16,
    /// Every request head it took, a line each ([`dev_server`]).
    log: PathBuf,
}

impl DevServer {
    fn start(cwd: &Path, title: &str) -> Self {
        Self::start_as(cwd, title, None)
    }

    /// [`Self::start`], its command line's first word `arg0` when given.
    fn start_as(cwd: &Path, title: &str, arg0: Option<&str>) -> Self {
        Self::start_program(&std::env::current_exe().unwrap(), cwd, title, arg0)
    }

    /// [`Self::start_as`], running `program`: this test binary, or a copy of
    /// it by another name.
    fn start_program(program: &Path, cwd: &Path, title: &str, arg0: Option<&str>) -> Self {
        use std::os::unix::process::CommandExt as _;
        let port = free_port();
        let log = std::env::temp_dir().join(format!("gsp-dev-{}-{port}.log", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let mut command = Command::new(program);
        if let Some(arg0) = arg0 {
            command.arg0(arg0);
        }
        let child = command
            .args(["dev_server", "--exact", "--nocapture", "--test-threads=1"])
            .env("GSP_DEV_SERVER", format!("{port} {title}"))
            .env("GSP_DEV_LOG", &log)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let server = Self { child, port, log };
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                std::time::Instant::now() < until,
                "the dev server never listened"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        server
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// How many of its requests were the server's: those naming it
    /// ([`from_the_server`]).
    fn probed(&self) -> usize {
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        log.lines()
            .filter(|line| from_the_server(&unlogged(line), self.port))
            .count()
    }
}

impl Drop for DevServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.log);
    }
}

/// A request head as a [`DevServer`] logs it: one line.
fn logged(head: &[u8]) -> String {
    Value::from(String::from_utf8_lossy(head)).to_string()
}

/// A logged request head ([`logged`]) as it came.
fn unlogged(line: &str) -> String {
    serde_json::from_str::<String>(line).unwrap_or_default()
}

/// Whether request head `head` to `port` is the server's: one that names
/// it (`User-Agent: gentle-shell-server`), or its title request (`GET /
/// HTTP/1.0` naming `localhost:<port>`, nothing else).
fn from_the_server(head: &str, port: u16) -> bool {
    head.contains("\r\nUser-Agent: gentle-shell-server\r\n")
        || head == format!("GET / HTTP/1.0\r\nHost: localhost:{port}\r\n\r\n")
}

/// A request's head from `socket`: what came up to its blank line, or
/// none when it closed first.
fn read_head(socket: &mut TcpStream) -> Option<Vec<u8>> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match socket.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(read) => head.extend_from_slice(&chunk[..read]),
        }
    }
    Some(head)
}

/// Whether a request head's first line is a well-formed `GET`: three
/// words, a path, an HTTP/1 version.
fn well_formed(head: &[u8]) -> bool {
    let line = String::from_utf8_lossy(head);
    let line = line.split("\r\n").next().unwrap_or_default();
    let words: Vec<&str> = line.split(' ').collect();
    matches!(words.as_slice(),
        ["GET", target, version] if target.starts_with('/')
            && version.starts_with("HTTP/1."))
}

/// Not a test of its own: a [`DevServer`]'s process, when `GSP_DEV_SERVER`
/// says `<port> <title>`; nothing otherwise.
#[test]
fn dev_server() {
    let Ok(spec) = std::env::var("GSP_DEV_SERVER") else {
        return;
    };
    let (port, title) = spec.split_once(' ').expect("<port> <title>");
    let listener = TcpListener::bind(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
    std::thread::spawn(|| {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        std::process::exit(0);
    });
    let page = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>{title}</title>");
    let log = std::env::var_os("GSP_DEV_LOG").map(PathBuf::from);
    let logging = Arc::new(std::sync::Mutex::new(()));
    accept_each(listener, move |mut socket| {
        let Some(head) = read_head(&mut socket) else {
            return;
        };
        if let Some(log) = &log {
            let _one = logging.lock().unwrap();
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .unwrap();
            writeln!(file, "{}", logged(&head)).unwrap();
        }
        let _ = socket.write_all(page.as_bytes());
    });
    loop {
        std::thread::park();
    }
}

/// The command a server of this test binary's (this process, or a
/// [`DevServer`]) is listed with: the binary's name.
fn this_command() -> String {
    let exe = std::env::current_exe().unwrap();
    exe.file_name().unwrap().to_str().unwrap().to_string()
}

/// `dir` resolved, as a server working there lists its `folder`.
fn folder_of(dir: &Path) -> String {
    let dir = std::fs::canonicalize(dir).unwrap();
    dir.to_str().unwrap().to_string()
}

/// This package's repository, resolved: the `project` of a server working
/// in this package's folder.
fn here_project() -> String {
    let here = std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
    let repo = here.ancestors().find(|dir| dir.join(".git").exists());
    folder_of(repo.expect("this package is in a repository"))
}

/// The `name` of a server working in this package's folder: no folder from
/// it up to its repository has a `package.json`, so its folder from the
/// repository's parent (`<repository>/crates/server`).
fn here_name() -> String {
    let here = std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
    let repo = here
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .expect("this package is in a repository");
    assert!(
        !here
            .ancestors()
            .take_while(|dir| dir.starts_with(repo))
            .any(|dir| dir.join("package.json").exists()),
        "a package.json between this package and its repository"
    );
    let name = here.strip_prefix(repo.parent().unwrap()).unwrap();
    name.to_str().unwrap().to_string()
}

/// The gateway's key the server keeps (`<state>/gateway-key`): 64 hex
/// digits.
fn key_of(scratch: &Scratch) -> String {
    let key = std::fs::read_to_string(scratch.0.join("state/gateway-key"))
        .expect("the gateway's key is saved")
        .trim()
        .to_string();
    assert!(
        key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{key}"
    );
    key
}

/// `request` as sent to loopback `port`: the whole answer, to its close.
fn raw(port: u16, request: &str) -> String {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    socket.write_all(request.as_bytes()).unwrap();
    let mut answer = Vec::new();
    let _ = socket.read_to_end(&mut answer);
    String::from_utf8_lossy(&answer).into_owned()
}

/// `GET /<prefix>/api/previews` on phone access, as this machine asks it:
/// the whole answer.
fn previews_answer(phone: u16, prefix: &str, headers: &str) -> String {
    raw(
        phone,
        &format!("GET /{prefix}/api/previews HTTP/1.1\r\nHost: 127.0.0.1:{phone}\r\n{headers}\r\n"),
    )
}

fn status(answer: &str) -> u16 {
    answer
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or_else(|| panic!("not an HTTP answer: {answer}"))
}

fn json_body(answer: &str) -> Value {
    let body = answer.split_once("\r\n\r\n").unwrap().1;
    serde_json::from_str(body).unwrap_or_else(|_| panic!("not JSON: {answer}"))
}

/// `api/previews` as JSON, checked answered 200 and never cached.
fn previews(phone: u16, prefix: &str) -> Value {
    let answer = previews_answer(phone, prefix, "");
    assert_eq!(status(&answer), 200, "{answer}");
    let head = answer.split_once("\r\n\r\n").unwrap().0;
    assert!(head.contains("\r\nCache-Control: no-store\r\n"), "{head}");
    assert!(
        head.contains("\r\nContent-Type: application/json\r\n"),
        "{head}"
    );
    json_body(&answer)
}

/// A stub listener on `listener` answering every connection with `answer`
/// once its request head came (or, with `None`, never answering); how many
/// of the server's probes it took: requests exactly as the server probes
/// (`GET / HTTP/1.0` naming `localhost:<port>`, nothing else), counted
/// before they are answered. Another process probing every loopback
/// listener (a hook asking what serves there) is answered too, but counts
/// for nothing.
fn stub(listener: TcpListener, answer: Option<&'static [u8]>) -> Arc<AtomicUsize> {
    let port = listener.local_addr().unwrap().port();
    let ours = format!("GET / HTTP/1.0\r\nHost: localhost:{port}\r\n\r\n").into_bytes();
    let taken = Arc::new(AtomicUsize::new(0));
    let counted = taken.clone();
    accept_each(listener, move |mut socket| {
        let mut head = Vec::new();
        let mut chunk = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            match socket.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(read) => head.extend_from_slice(&chunk[..read]),
            }
        }
        if head == ours {
            counted.fetch_add(1, Ordering::SeqCst);
        }
        match answer {
            Some(answer) => {
                let _ = socket.write_all(answer);
            }
            // Silent: holds the connection until the other side gives up.
            None => {
                let _ = socket.read(&mut chunk);
            }
        }
    });
    taken
}

/// A loopback listener on a [`free_port`], another one when something took
/// that port first.
fn listen() -> (TcpListener, u16) {
    for _ in 0..100 {
        let port = free_port();
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) {
            return (listener, port);
        }
    }
    panic!("no free port could be bound");
}

/// The server on `port` among `machine`'s, if listed.
fn server_on(machine: &Value, port: u16) -> Option<Value> {
    machine["servers"]
        .as_array()
        .expect("servers is a list")
        .iter()
        .find(|server| server["port"] == port)
        .cloned()
}

/// The title this machine's server on `port` shows, asking `api/previews`
/// again until it does (titles come in the background), within 30 s: the
/// answer that shows it.
fn titled_answer(phone: u16, prefix: &str, port: u16, title: &str) -> Value {
    let until = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let answer = previews(phone, prefix);
        let shown = server_on(&answer["machines"][0], port).map(|server| server["title"].clone());
        if shown == Some(json!(title)) {
            return answer;
        }
        assert!(
            std::time::Instant::now() < until,
            "port {port} never titled {title}: {answer}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// This machine's HTTP servers on loopback are listed with their page
/// titles, probed once for a few seconds; what doesn't answer HTTP, phone
/// access and the gateway are not; the gateway's URL is the HTTPS port
/// `tailscale serve` maps to it.
#[test]
fn previews_list_this_machines_http_servers_and_the_published_gateway() {
    let _serial = serial();
    let scratch = Scratch::new("list");
    let (phone, gateway) = (free_port(), free_port());
    let serve_status = json!({
        "TCP": {"443": {"HTTPS": true}, "8445": {"HTTPS": true}},
        "Web": {
            "box.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{phone}/abc")}}},
            "box.tail1234.ts.net:8445": {"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{gateway}")}}}
        }
    });
    let tailscale = stand_in_tailscale(&scratch, &serve_status);

    let (titled, titled_port) = listen();
    let titled_probes = stub(
        titled,
        Some(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
              <!doctype html><html><head><meta charset=utf-8>\n<TITLE>\n  Stub App \n</TITLE></head><body>hi</body></html>",
        ),
    );
    let (untitled, untitled_port) = listen();
    stub(
        untitled,
        Some(b"HTTP/1.0 404 Not Found\r\nContent-Type: application/json\r\n\r\n{\"title\":\"no\"}"),
    );
    let (silent, silent_port) = listen();
    stub(silent, None);
    let (garbage, garbage_port) = listen();
    stub(garbage, Some(b"SSH-2.0-OpenSSH_9.0\r\n"));

    let (client, prefix) = serve(
        &scratch,
        phone,
        gateway,
        &[("GENTLE_SHELL_TAILSCALE", &tailscale)],
    );
    // The stubs' process works in this package's folder: a session's.
    session_in(&client, &std::env::current_dir().unwrap());
    // Titles come in the background: asked until the titled one shows its
    // own, then, once what was read is no longer kept (3 s), read afresh,
    // its title kept.
    titled_answer(phone, &prefix, titled_port, "Stub App");
    std::thread::sleep(Duration::from_millis(3_100));
    let answer = previews(phone, &prefix);
    // The gateway's key, which the phone opens previews with: the one the
    // gateway keeps, owner-only.
    let key = key_of(&scratch);
    assert_eq!(
        answer["gateway"],
        json!({
            "port": gateway,
            "url": "https://box.tail1234.ts.net:8445",
            "command": format!("tailscale serve --bg --https=8445 http://127.0.0.1:{gateway}"),
            "key": key,
            "error": null,
        })
    );
    // Only under phone access's prefix: anywhere else, 404 and no key.
    let wrong = format!(
        "{}{}",
        &prefix[..63],
        if prefix.ends_with('0') { '1' } else { '0' }
    );
    for path in [
        "/api/previews".to_string(),
        format!("/{wrong}/api/previews"),
        format!("/{}/api/previews", &prefix[..32]),
        format!("/{prefix}x/api/previews"),
    ] {
        let answer = raw(
            phone,
            &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{phone}\r\n\r\n"),
        );
        assert_eq!(status(&answer), 404, "{path}: {answer}");
        assert!(!answer.contains(&key), "{path}: {answer}");
    }
    let machines = answer["machines"].as_array().expect("machines is a list");
    assert_eq!(machines.len(), 1, "{answer}");
    let this = &machines[0];
    let mut fields: Vec<_> = this.as_object().unwrap().keys().cloned().collect();
    fields.sort();
    assert_eq!(
        fields,
        ["devices", "error", "machine", "name", "servers"],
        "{this}"
    );
    assert_eq!(this["machine"], "this");
    assert!(this["name"].as_str().is_some_and(|name| !name.is_empty()));
    assert_eq!(this["error"], Value::Null, "{this}");
    assert_eq!(this["devices"], Value::Null, "{this}");

    let titled = server_on(this, titled_port).expect("the titled server is listed");
    assert!(
        titled["process"]
            .as_str()
            .is_some_and(|process| !process.is_empty()),
        "{titled}"
    );
    assert_eq!(
        titled,
        json!({"port": titled_port, "title": "Stub App", "process": titled["process"],
            "pid": std::process::id(), "name": here_name(),
            "folder": folder_of(&std::env::current_dir().unwrap()),
            "project": here_project(), "command": this_command()})
    );
    let untitled = server_on(this, untitled_port).expect("the untitled server is listed");
    assert_eq!(untitled["title"], Value::Null, "{untitled}");
    for absent in [silent_port, garbage_port, phone, gateway] {
        assert_eq!(server_on(this, absent), None, "port {absent}: {this}");
    }
    let mut ports: Vec<u64> = this["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|server| server["port"].as_u64().unwrap())
        .collect();
    let listed = ports.clone();
    ports.sort_unstable();
    ports.dedup();
    assert_eq!(listed, ports, "listed once each, by port");

    // Asked again at once: the same, without probing again.
    assert_eq!(titled_probes.load(Ordering::SeqCst), 1);
    assert_eq!(previews(phone, &prefix), answer);
    assert_eq!(titled_probes.load(Ordering::SeqCst), 1);

    // Only GET, and only for this machine's owner.
    let post = raw(
        phone,
        &format!(
            "POST /{prefix}/api/previews HTTP/1.1\r\nHost: 127.0.0.1:{phone}\r\n\
             Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
        ),
    );
    assert_eq!(status(&post), 405, "{post}");
    let someone = previews_answer(phone, &prefix, "Tailscale-User-Login: you@example.com\r\n");
    assert_eq!(status(&someone), 403, "{someone}");
    assert!(!someone.contains(&key), "{someone}");
    assert_eq!(
        json_body(&someone),
        json!({"error": "you@example.com is not this machine's owner in Tailscale"})
    );
}

/// Only the servers of this machine's projects are listed: a server whose
/// process works in the git repository a session's folder is in (not only
/// in that folder), and none working elsewhere (Docker's, another tool's).
#[test]
fn previews_list_only_the_servers_of_this_machines_projects() {
    let _serial = serial();
    let scratch = Scratch::new("projects");
    let repo = scratch.0.join("repo");
    let (folder, web) = (repo.join("app"), repo.join("web"));
    let elsewhere = scratch.0.join("elsewhere");
    for dir in [
        repo.join(".git"),
        folder.clone(),
        web.clone(),
        elsewhere.clone(),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let inside = DevServer::start(&web, "Project App");
    let outside = DevServer::start(&elsewhere, "Some Tool");
    // This test's own process works in this package's folder: no session's
    // here.
    let (here, here_port) = listen();
    stub(
        here,
        Some(b"HTTP/1.0 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Here</title>"),
    );
    let (phone, gateway) = (free_port(), free_port());
    let (client, prefix) = serve(&scratch, phone, gateway, &[]);
    session_in(&client, &folder);

    let answer = titled_answer(phone, &prefix, inside.port, "Project App");
    let this = &answer["machines"][0];
    assert_eq!(this["error"], Value::Null, "{this}");
    let listed = server_on(this, inside.port).expect("the project's server is listed");
    assert_eq!(
        listed,
        json!({"port": inside.port, "title": "Project App", "process": listed["process"],
            "pid": inside.pid(), "name": "repo/web", "folder": folder_of(&web),
            "project": folder_of(&repo), "command": this_command()})
    );
    for absent in [outside.port, here_port] {
        assert_eq!(server_on(this, absent), None, "port {absent}: {this}");
    }
}

/// Each server says which it is: the name of its package (the nearest
/// `package.json` from its folder up to its project), else its folder from
/// its project's parent; the folder its process works in; and a short
/// command. Maestro's servers aren't listed: one whose command line names
/// Maestro (never asked anything), nor one whose page is titled "Maestro
/// Viewer".
#[test]
fn previews_name_each_server_and_leave_maestro_s_out() {
    let _serial = serial();
    let scratch = Scratch::new("ident");
    let repo = scratch.0.join("urbanmate");
    let (web, api, tools) = (
        repo.join("apps/web"),
        repo.join("apps/api"),
        repo.join("tools"),
    );
    for dir in [repo.join(".git"), web.clone(), api.clone(), tools.clone()] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(web.join("package.json"), r#"{"name":"web-app"}"#).unwrap();
    let app = DevServer::start(&web, "Web App");
    let unpackaged = DevServer::start(&api, "API");
    let maestro = DevServer::start_as(&tools, "Studio", Some("/opt/Maestro/lib/maestro-cli"));
    let viewer = DevServer::start(&tools, "Maestro Viewer");
    // The control: the same server in the same folder, but not Maestro's; its
    // program's path has spaces.
    let program = scratch.0.join("My Tools/v 2/peer");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(&program, "").unwrap();
    let peer = DevServer::start_as(&tools, "Tools", program.to_str());
    let (phone, gateway) = (free_port(), free_port());
    let (client, prefix) = serve(&scratch, phone, gateway, &[]);
    session_in(&client, &repo);

    titled_answer(phone, &prefix, app.port, "Web App");
    titled_answer(phone, &prefix, peer.port, "Tools");
    let answer = titled_answer(phone, &prefix, unpackaged.port, "API");
    let this = &answer["machines"][0];
    assert_eq!(this["error"], Value::Null, "{this}");
    let listed = server_on(this, app.port).expect("the web app is listed");
    assert_eq!(
        listed,
        json!({"port": app.port, "title": "Web App", "process": listed["process"],
            "pid": app.pid(), "name": "web-app", "folder": folder_of(&web),
            "project": folder_of(&repo), "command": this_command()})
    );
    let listed = server_on(this, unpackaged.port).expect("the api is listed");
    assert_eq!(listed["name"], "urbanmate/apps/api", "{listed}");
    assert_eq!(listed["folder"], folder_of(&api), "{listed}");
    assert_eq!(server_on(this, maestro.port), None, "{this}");
    // Maestro's viewer is left out once its title is known: within the
    // time titles take, and from then on.
    let until = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let answer = previews(phone, &prefix);
        let this = &answer["machines"][0];
        assert!(server_on(this, app.port).is_some(), "{this}");
        assert_eq!(server_on(this, maestro.port), None, "{this}");
        if server_on(this, viewer.port).is_none() {
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "Maestro's viewer stays listed: {this}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(3_100));
    let this = &previews(phone, &prefix)["machines"][0];
    assert_eq!(server_on(this, viewer.port), None, "{this}");
    assert_eq!(server_on(this, maestro.port), None, "{this}");
    let listed = server_on(this, peer.port).expect("the control is listed");
    assert_eq!(listed["command"], "peer", "{listed}");
    // The control was asked (told HTTP, its title read); Maestro's never
    // was, though it listened all along and answers HTTP as the control
    // does.
    assert!(peer.probed() >= 2, "the control was probed");
    assert!(viewer.probed() >= 2, "Maestro's viewer was probed");
    assert_eq!(maestro.probed(), 0, "Maestro's server was probed");
    let asked = raw(
        maestro.port,
        &format!(
            "GET / x HTTP/1.1\r\nHost: localhost:{}\r\nContent-Length: x\r\n\r\n",
            maestro.port
        ),
    );
    assert!(asked.starts_with("HTTP/1.1 200 "), "{asked}");
    assert_eq!(maestro.probed(), 0);
}

/// Engram's server (the memory, started from a project's folder) isn't
/// listed, nor ever asked anything: its own program is `engram`. A project
/// named engram is: its servers' programs aren't, whatever their paths say.
#[test]
fn previews_leave_engram_s_out_but_not_a_project_named_engram() {
    let _serial = serial();
    let scratch = Scratch::new("engram");
    let repo = scratch.0.join("engram");
    let (web, bin) = (repo.join("web"), scratch.0.join("bin"));
    for dir in [repo.join(".git"), web.clone(), bin.clone()] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let program = bin.join("engram");
    std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    let engram = DevServer::start_program(&program, &web, "Memory", None);
    // The control: the same server in the same folder, engram only in its
    // paths.
    let app = DevServer::start_as(&web, "Engram Web", Some("/opt/engram/web/vite"));
    let (phone, gateway) = (free_port(), free_port());
    let (client, prefix) = serve(&scratch, phone, gateway, &[]);
    session_in(&client, &repo);

    let answer = titled_answer(phone, &prefix, app.port, "Engram Web");
    let this = &answer["machines"][0];
    assert_eq!(this["error"], Value::Null, "{this}");
    let listed = server_on(this, app.port).expect("the project's server is listed");
    assert_eq!(listed["name"], "engram/web", "{listed}");
    assert_eq!(listed["command"], "vite", "{listed}");
    assert_eq!(server_on(this, engram.port), None, "{this}");
    // The control was asked (told HTTP, its title read); Engram's never
    // was, though it listened all along and answers HTTP as the control
    // does.
    assert!(app.probed() >= 2, "the control was probed");
    assert_eq!(engram.probed(), 0, "Engram's server was probed");
    let asked = raw(
        engram.port,
        &format!(
            "GET / x HTTP/1.1\r\nHost: localhost:{}\r\nContent-Length: x\r\n\r\n",
            engram.port
        ),
    );
    assert!(asked.starts_with("HTTP/1.1 200 "), "{asked}");
}

/// How the server tells an HTTP server: a request line no HTTP server takes
/// (a word too many), which the HTTP layer refuses with 400 before any app
/// sees it.
fn classifying(port: u16) -> Vec<u8> {
    format!(
        "GET / x HTTP/1.1\r\nHost: localhost:{port}\r\nUser-Agent: gentle-shell-server\r\n\
         Content-Length: x\r\n\r\n"
    )
    .into_bytes()
}

/// A slow app's server on `listener`, as `next-server` under load: a
/// well-formed `GET` gets its page, titled `title`, only after 3 s; what
/// its HTTP layer refuses gets 400 at once. How many classifying requests
/// ([`classifying`]) and title requests (`GET / HTTP/1.0` naming
/// `localhost:<port>`, nothing else) it took.
fn slow_app(listener: TcpListener, title: &'static str) -> (Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let port = listener.local_addr().unwrap().port();
    let title_request = format!("GET / HTTP/1.0\r\nHost: localhost:{port}\r\n\r\n").into_bytes();
    let (classified, titled) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let counts = (classified.clone(), titled.clone());
    accept_each(listener, move |mut socket| {
        let mut head = Vec::new();
        let mut chunk = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            match socket.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(read) => head.extend_from_slice(&chunk[..read]),
            }
        }
        let line = String::from_utf8_lossy(&head);
        let line = line.split("\r\n").next().unwrap_or_default();
        let words: Vec<&str> = line.split(' ').collect();
        let well_formed = matches!(words.as_slice(),
            ["GET", target, version] if target.starts_with('/')
                && version.starts_with("HTTP/1."));
        if head == classifying(port) {
            counts.0.fetch_add(1, Ordering::SeqCst);
        } else if head == title_request {
            counts.1.fetch_add(1, Ordering::SeqCst);
        }
        if !well_formed {
            let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
            return;
        }
        std::thread::sleep(Duration::from_secs(3));
        let page = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n\
             <!doctype html><html><head><title>{title}</title></head></html>"
        );
        let _ = socket.write_all(page.as_bytes());
    });
    (classified, titled)
}

/// A server whose app takes seconds to answer a page is listed at once,
/// told HTTP by a request its HTTP layer refuses by itself, untitled
/// (`title: null`) until its page's title comes in the background, which
/// is asked once; a listener in the project that doesn't speak HTTP isn't
/// listed.
#[test]
fn previews_list_a_slow_server_at_once_and_its_title_once_it_comes() {
    let _serial = serial();
    let scratch = Scratch::new("slow");
    let (slow, slow_port) = listen();
    let (classified, titled) = slow_app(slow, "Slow App");
    let (garbage, garbage_port) = listen();
    stub(garbage, Some(b"SSH-2.0-OpenSSH_9.0\r\n"));
    let (phone, gateway) = (free_port(), free_port());
    let (client, prefix) = serve(&scratch, phone, gateway, &[]);
    // The stubs' process works in this package's folder: a session's.
    session_in(&client, &std::env::current_dir().unwrap());

    let first = previews(phone, &prefix);
    let this = &first["machines"][0];
    assert_eq!(this["error"], Value::Null, "{this}");
    let listed = server_on(this, slow_port).expect("listed at once");
    assert_eq!(
        listed,
        json!({"port": slow_port, "title": null, "process": listed["process"],
            "pid": std::process::id(), "name": here_name(),
            "folder": folder_of(&std::env::current_dir().unwrap()),
            "project": here_project(), "command": this_command()}),
        "untitled until its title comes: {this}"
    );
    assert!(classified.load(Ordering::SeqCst) >= 1, "told by its 400");
    assert_eq!(server_on(this, garbage_port), None, "{this}");

    let later = titled_answer(phone, &prefix, slow_port, "Slow App");
    let this = &later["machines"][0];
    assert_eq!(server_on(this, garbage_port), None, "{this}");
    // Its title is kept: asked again, not fetched again.
    let again = titled_answer(phone, &prefix, slow_port, "Slow App");
    assert_eq!(server_on(&again["machines"][0], garbage_port), None);
    assert_eq!(titled.load(Ordering::SeqCst), 1, "its title asked once");
}

/// When what `tailscale serve` publishes can't be read (its command fails or
/// prints no JSON, Tailscale says nothing at all, its CLI given by its path
/// or by its name on the PATH, or isn't there), the phone gets no command,
/// which might replace what already uses that port, but why and what to
/// check, as `phone-url` says it; the key, as ever, and what runs.
#[test]
fn previews_suggest_no_command_when_what_serve_publishes_is_unread() {
    let _serial = serial();
    let silent = "tailscale status failed; see the server's log";
    let failing = "tailscale serve failed; see the server's log";
    let no_json = "tailscale serve did not print JSON: expected ident at line 1 column 2";
    for (name, program, why) in [
        ("unfail", None, Some(failing)),
        ("unjson", None, Some(no_json)),
        ("unsaid", None, Some(silent)),
        ("unpath", Some("tailscale"), Some(silent)),
        ("notail", Some("nowhere/tailscale"), None),
    ] {
        let scratch = Scratch::new(name);
        let (phone, gateway) = (free_port(), free_port());
        let stand_in = stand_in_tailscale(&scratch, &json!({}));
        match name {
            "unfail" => std::fs::remove_file(scratch.0.join("serve.json")).unwrap(),
            "unjson" => std::fs::write(scratch.0.join("serve.json"), "not JSON").unwrap(),
            _ => std::fs::remove_file(scratch.0.join("status.json")).unwrap(),
        }
        let path = PathBuf::from(format!("{}:/usr/bin:/bin", scratch.0.display()));
        let program = program.map_or(stand_in.as_path(), Path::new);
        let env = [
            ("GENTLE_SHELL_TAILSCALE", program),
            ("PATH", path.as_path()),
        ];
        let (_client, prefix) = serve(&scratch, phone, gateway, &env);
        let answer = previews(phone, &prefix);
        let error = answer["gateway"]["error"].as_str().unwrap_or_default();
        let said = error
            .strip_prefix("what Tailscale Serve publishes on this machine can't be read (")
            .and_then(|error| {
                error.strip_suffix(
                    "), so neither their address nor a free HTTPS port for them is known. Check \
                     Tailscale (`tailscale status`, `tailscale serve status`)",
                )
            })
            .unwrap_or_else(|| panic!("{name}: {answer}"));
        assert!(!said.is_empty(), "{name}: {answer}");
        assert_eq!(said, why.unwrap_or(said), "{name}: {answer}");
        assert_eq!(
            answer["gateway"],
            json!({
                "port": gateway,
                "url": null,
                "command": null,
                "key": key_of(&scratch),
                "error": error,
            }),
            "{name}"
        );
        assert_eq!(answer["machines"][0]["error"], Value::Null, "{answer}");
    }
}

/// Without `tailscale serve` for the gateway its URL is null and the command
/// suggests port 8444, or the next one up when something else is served
/// there, also when this machine has no name in Tailscale; the same when it
/// is published on 443 alone, which phone access's command takes. A route to
/// it that isn't its alone gives no command, which would leave it so, but
/// why.
#[test]
fn previews_suggest_how_to_publish_the_gateway() {
    let _serial = serial();
    for (name, https) in [
        ("unpub", Some(8444)),
        ("taken", Some(8445)),
        ("noname", Some(8445)),
        ("on443", Some(8444)),
        ("shared", None),
    ] {
        let scratch = Scratch::new(name);
        let (phone, gateway) = (free_port(), free_port());
        let on =
            |port: u16| json!({"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{port}")}}});
        let mut serve_status = json!({
            "TCP": {"443": {"HTTPS": true}},
            "Web": {"box.tail1234.ts.net:443": on(3000)}
        });
        let web = &mut serve_status["Web"];
        match name {
            "taken" | "noname" => web["box.tail1234.ts.net:8444"] = on(3000),
            "on443" => web["box.tail1234.ts.net:443"] = on(gateway),
            "shared" => {
                web["box.tail1234.ts.net:8444"] = on(gateway);
                web["box.tail1234.ts.net:8444"]["Handlers"]["/api"] =
                    json!({"Proxy": "http://127.0.0.1:3000"});
            }
            _ => {}
        }
        let stand_in = stand_in_tailscale(&scratch, &serve_status);
        if name == "noname" {
            let itself = scratch.0.join("status.json");
            let named = std::fs::read_to_string(&itself).unwrap();
            std::fs::write(itself, named.replace("box.tail1234.ts.net.", "")).unwrap();
        }
        let env = [("GENTLE_SHELL_TAILSCALE", stand_in.as_path())];
        let (_client, prefix) = serve(&scratch, phone, gateway, &env);
        let answer = previews(phone, &prefix);
        let error = answer["gateway"]["error"].as_str().unwrap_or_default();
        match https {
            Some(_) => assert_eq!(error, "", "{answer}"),
            None => assert!(
                error.contains("a route that isn't its alone over private HTTPS"),
                "{answer}"
            ),
        }
        let command = https.map(|https| {
            format!("tailscale serve --bg --https={https} http://127.0.0.1:{gateway}")
        });
        assert_eq!(
            answer["gateway"],
            json!({
                "port": gateway,
                "url": null,
                "command": command,
                "key": key_of(&scratch),
                "error": answer["gateway"]["error"],
            }),
            "{name}"
        );
        assert_eq!(answer["machines"][0]["error"], Value::Null, "{answer}");
    }
}

/// A gateway key that can't be kept (a folder in its file's place) stops the
/// gateway alone: phone access serves its page and its list, and says why
/// previews can't open, as `hosting` and `phone-url` do. Once it can be
/// kept, the gateway runs, with phone access as it was.
#[test]
fn a_gateway_key_that_cant_be_kept_leaves_phone_access_serving() {
    use std::os::unix::fs::PermissionsExt as _;
    let _serial = serial();
    let scratch = Scratch::new("nokey");
    let state = scratch.0.join("state");
    let in_its_place = state.join("gateway-key");
    std::fs::create_dir_all(&in_its_place).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    let tailscale = stand_in_tailscale(&scratch, &json!({}));
    let (phone, gateway) = (free_port(), free_port());
    let env = [("GENTLE_SHELL_TAILSCALE", tailscale.as_path())];
    let (client, prefix) = serve(&scratch, phone, gateway, &env);

    client.send(&relay::web(None)).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.error.as_deref()), (true, None));
    let stands = web.gateway.expect("hosting says how the gateway stands");
    assert_eq!((stands.port, stands.on), (gateway, false));
    let why = stands.error.unwrap_or_default();
    assert!(
        why.starts_with("could not save the preview gateway's key: ")
            && why.contains(&in_its_place.display().to_string()),
        "{why}"
    );
    let page = raw(
        phone,
        &format!("GET /{prefix}/ HTTP/1.1\r\nHost: 127.0.0.1:{phone}\r\n\r\n"),
    );
    assert_eq!(status(&page), 200, "{page}");
    let answer = previews(phone, &prefix);
    assert_eq!(
        answer["gateway"],
        json!({"port": gateway, "url": null, "command": null, "key": null, "error": why})
    );
    assert_eq!(answer["machines"][0]["error"], Value::Null, "{answer}");
    assert!(TcpStream::connect(("127.0.0.1", gateway)).is_err());
    let url = scratch
        .command("phone-url")
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(url.status.success(), "{url:?}");
    let said = String::from_utf8_lossy(&url.stdout);
    assert!(
        said.ends_with(&format!("\nPreviews are not available: {why}\n")),
        "{said}"
    );

    std::fs::remove_dir(&in_its_place).unwrap();
    client.send(&relay::web(Some(true))).unwrap();
    let web = loop {
        let web = web_of(&client);
        if web.gateway.as_ref().is_some_and(|gateway| gateway.on) {
            break web;
        }
    };
    assert_eq!((web.port, web.prefix.as_str()), (phone, prefix.as_str()));
    assert_eq!(web.gateway.and_then(|gateway| gateway.error), None);
    assert_eq!(
        previews(phone, &prefix)["gateway"],
        json!({
            "port": gateway,
            "url": null,
            "command": format!("tailscale serve --bg --https=8444 http://127.0.0.1:{gateway}"),
            "key": key_of(&scratch),
            "error": null,
        })
    );
}

/// While this server's own gateway doesn't run (another process holds its
/// port), the phone gets no address to open nor the gateway's key, though
/// `tailscale serve` still publishes that port: it would hand the key to
/// that process. `error` says why instead, and phone access and its list
/// go on. Once the gateway runs, both come, at once.
#[test]
fn previews_hand_out_nothing_to_open_while_the_gateway_does_not_run() {
    let _serial = serial();
    let scratch = Scratch::new("down");
    let phone = free_port();
    let (taken, gateway) = listen();
    let tailscale = stand_in_tailscale(
        &scratch,
        &json!({
            "TCP": {"8444": {"HTTPS": true}},
            "Web": {"box.tail1234.ts.net:8444":
                {"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{gateway}")}}}}
        }),
    );
    let (client, prefix) = serve(
        &scratch,
        phone,
        gateway,
        &[("GENTLE_SHELL_TAILSCALE", &tailscale)],
    );
    let key = key_of(&scratch);
    let answer = previews(phone, &prefix);
    assert!(!answer.to_string().contains(&key), "{answer}");
    let error = answer["gateway"]["error"].as_str().unwrap_or_default();
    assert!(
        error.contains(&format!("could not listen on 127.0.0.1 port {gateway}")),
        "{answer}"
    );
    assert_eq!(
        answer["gateway"],
        json!({"port": gateway, "url": null, "command": null, "key": null, "error": error})
    );
    assert_eq!(answer["machines"][0]["error"], Value::Null, "{answer}");

    // Free again, and tried again.
    drop(taken);
    client.send(&relay::web(Some(true))).unwrap();
    while !web_of(&client).gateway.is_some_and(|gateway| gateway.on) {}
    assert_eq!(
        previews(phone, &prefix)["gateway"],
        json!({
            "port": gateway,
            "url": "https://box.tail1234.ts.net:8444",
            "command": format!("tailscale serve --bg --https=8444 http://127.0.0.1:{gateway}"),
            "key": key,
            "error": null,
        })
    );
}

/// A stand-in device hub on `listener`: `/readyz` answers 200, and
/// `/api/devices?booted=1` answers `devices` after `slow`
/// (close-delimited, as the hub answers HTTP/1.0); every request's target,
/// in order.
fn hub_stub(
    listener: TcpListener,
    devices: &'static str,
    slow: Duration,
) -> Arc<std::sync::Mutex<Vec<String>>> {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = asked.clone();
    accept_each(listener, move |mut socket| {
        let mut head = Vec::new();
        let mut chunk = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            match socket.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(read) => head.extend_from_slice(&chunk[..read]),
            }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let target = head.split(' ').nth(1).unwrap_or_default().to_string();
        kept.lock().unwrap().push(target.clone());
        if target == "/api/devices?booted=1" {
            std::thread::sleep(slow);
        }
        let answer = match target.as_str() {
            "/readyz" => "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_string(),
            "/api/devices?booted=1" => format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\n\
                 Connection: close\r\n\r\n{devices}"
            ),
            _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_string(),
        };
        let _ = socket.write_all(answer.as_bytes());
    });
    asked
}

/// What a stand-in device hub lists: running and shut down simulators, a
/// physical device, one whose id can't be pinned, and an emulator.
const HUB_DEVICES: &str = r#"{"simulators":[
    {"id":"72136A55-52B0-4F09-816E-5F8C6B19C9BA","name":"iPad Pro 13-inch (M5)","platform":"ios","booted":true,"physical":false},
    {"id":"F0641277-D996-439D-9639-5E68C8634C01","name":"QA iPhone","platform":"ios","booted":false,"physical":false},
    {"id":"00008110-0001","name":"My iPhone","platform":"ios","booted":true,"physical":true},
    {"id":"bad id","name":"Odd","platform":"ios","booted":true,"physical":false}],
  "emulators":[{"id":"emulator-5554","name":"Pixel 9","platform":"android","booted":true}],
  "errors":[]}"#;

/// `api/previews`, asked again until its device hub was read (what runs on
/// it, or that none answers), within 30 s.
fn devices_read(phone: u16, prefix: &str) -> Value {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let answer = previews(phone, prefix);
        let devices = &answer["machines"][0]["devices"];
        if devices.is_null() || devices["read"] == true {
            return answer;
        }
        assert_eq!(devices["read"], false, "{answer}");
        assert!(
            Instant::now() < until,
            "the devices were never read: {answer}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A desktop app's device hub that answers `/readyz` is listed apart, not
/// as a server, with the simulators and emulators it says are running (no
/// physical device, none shut down), so the phone can open the hub pinned to
/// one; without `tailscale serve` for the gateway, its URL is null and the
/// command suggests port 8444.
#[test]
fn previews_list_the_desktop_device_hub_when_it_answers() {
    let _serial = serial();
    let scratch = Scratch::new("hub");
    let (phone, gateway) = (free_port(), free_port());
    let tailscale = stand_in_tailscale(
        &scratch,
        &json!({"Web": {"box.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}}}}),
    );
    let (hub, hub_port) = listen();
    let asked = hub_stub(hub, HUB_DEVICES, Duration::ZERO);
    scratch.hub_record(hub_port);
    let (_client, prefix) = serve(
        &scratch,
        phone,
        gateway,
        &[("GENTLE_SHELL_TAILSCALE", &tailscale)],
    );
    let answer = devices_read(phone, &prefix);
    assert_eq!(
        answer["gateway"],
        json!({
            "port": gateway,
            "url": null,
            "command": format!("tailscale serve --bg --https=8444 http://127.0.0.1:{gateway}"),
            "key": key_of(&scratch),
            "error": null,
        })
    );
    let this = &answer["machines"][0];
    assert_eq!(
        this["devices"],
        json!({"port": hub_port, "read": true, "error": null, "booted": [
            {"id": "72136A55-52B0-4F09-816E-5F8C6B19C9BA", "name": "iPad Pro 13-inch (M5)", "platform": "ios"},
            {"id": "emulator-5554", "name": "Pixel 9", "platform": "android"},
        ]}),
        "{this}"
    );
    assert_eq!(server_on(this, hub_port), None, "{this}");
    // Only read; another server on this machine (another test's) may probe
    // it as it probes every listener, with `/`.
    // Its devices are read again in the background while the phone asks.
    let mut asked = asked.lock().unwrap().clone();
    asked.retain(|target| target != "/");
    asked.sort();
    asked.dedup();
    assert_eq!(asked, ["/api/devices?booted=1", "/readyz"], "only read");
}

/// A device hub that answers `/readyz` but not its list is listed with no
/// running device and why.
#[test]
fn previews_say_why_the_device_hub_lists_no_devices() {
    let _serial = serial();
    let scratch = Scratch::new("hubbad");
    let (phone, gateway) = (free_port(), free_port());
    let (hub, hub_port) = listen();
    hub_stub(hub, "<html>not a list</html>", Duration::ZERO);
    scratch.hub_record(hub_port);
    let (_client, prefix) = serve(&scratch, phone, gateway, &[]);
    let this = &devices_read(phone, &prefix)["machines"][0];
    assert_eq!(
        this["devices"],
        json!({"port": hub_port, "booted": [], "read": true,
            "error": "the device hub's list is unreadable"}),
        "{this}"
    );
}

/// The key `api/previews` hands the phone is the gateway's current one:
/// once its file is deleted and the server started again, the new key,
/// never the old.
#[test]
fn previews_hand_the_phone_the_gateway_s_key_anew_once_rotated() {
    let _serial = serial();
    let scratch = Scratch::new("rotate");
    let (phone, gateway) = (free_port(), free_port());
    let (client, prefix) = serve(&scratch, phone, gateway, &[]);
    let key = key_of(&scratch);
    assert_eq!(previews(phone, &prefix)["gateway"]["key"], key);

    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
    std::fs::remove_file(scratch.0.join("state/gateway-key")).unwrap();
    let (_client, prefix) = serve(&scratch, phone, gateway, &[]);
    let rotated = key_of(&scratch);
    assert_ne!(rotated, key);
    let answer = previews(phone, &prefix);
    assert_eq!(answer["gateway"]["key"], rotated, "{answer}");
    assert!(!answer.to_string().contains(&key), "{answer}");
}

/// The list never waits for the device hub: one that takes connections and
/// says nothing is said not read yet, which isn't that nothing runs on it.
#[test]
fn previews_never_wait_for_the_device_hub() {
    let _serial = serial();
    let scratch = Scratch::new("hubmute");
    let (phone, gateway) = (free_port(), free_port());
    let (hub, hub_port) = listen();
    stub(hub, None);
    scratch.hub_record(hub_port);
    let (_client, prefix) = serve(&scratch, phone, gateway, &[]);
    let this = &previews(phone, &prefix)["machines"][0];
    assert_eq!(
        this["devices"],
        json!({"port": hub_port, "booted": [], "read": false, "error": null}),
        "{this}"
    );
    // Once it is known not to answer, there is none.
    let this = &devices_read(phone, &prefix)["machines"][0];
    assert_eq!(this["devices"], Value::Null, "{this}");
}

/// The recorded device hub's port is never an ordinary server's, though it
/// isn't ready and serves pages from a project's folder: opened as one, it
/// would be opened on no device.
#[test]
fn previews_never_list_the_device_hub_as_a_server() {
    let _serial = serial();
    let scratch = Scratch::new("hubplain");
    let (phone, gateway) = (free_port(), free_port());
    let (hub, hub_port) = listen();
    stub(
        hub,
        Some(b"HTTP/1.0 503 Busy\r\nContent-Type: text/html\r\n\r\n<title>Hub</title>"),
    );
    let (page, page_port) = listen();
    stub(
        page,
        Some(b"HTTP/1.0 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Page</title>"),
    );
    scratch.hub_record(hub_port);
    let (client, prefix) = serve(&scratch, phone, gateway, &[]);
    // The stubs' process works in this package's folder: a session's.
    session_in(&client, &std::env::current_dir().unwrap());
    let this = &titled_answer(phone, &prefix, page_port, "Page")["machines"][0];
    assert_eq!(server_on(this, hub_port), None, "{this}");
    let this = &devices_read(phone, &prefix)["machines"][0];
    assert_eq!(this["devices"], Value::Null, "{this}");
}

/// With a device hub's record that can't be read, any server may be the hub:
/// none is offered but those last listed while it could be, and why is said;
/// never the hub's port, though it serves pages from a project's folder. A
/// server that never read one lists none.
#[test]
fn previews_offer_no_server_that_may_be_the_device_hub() {
    let _serial = serial();
    let html = |title: &str| {
        format!("HTTP/1.0 200 OK\r\nContent-Type: text/html\r\n\r\n<title>{title}</title>")
    };
    let (hub, hub_port) = listen();
    stub(hub, Some(html("Hub").leak().as_bytes()));
    let (page, page_port) = listen();
    stub(page, Some(html("Page").leak().as_bytes()));
    let why = "the device hub's record can't be read: it names no port";
    for read_once in [true, false] {
        let scratch = Scratch::new(if read_once { "hubbad" } else { "hubnever" });
        let (phone, gateway) = (free_port(), free_port());
        let record = scratch.0.join("app/devices/hub.json");
        scratch.hub_record(hub_port);
        if !read_once {
            std::fs::write(&record, "").unwrap();
        }
        let (client, prefix) = serve(&scratch, phone, gateway, &[]);
        // The stubs' process works in this package's folder: a session's.
        session_in(&client, &std::env::current_dir().unwrap());
        if read_once {
            titled_answer(phone, &prefix, page_port, "Page");
            std::fs::write(&record, "").unwrap();
        }
        let until = Instant::now() + Duration::from_secs(20);
        let this = loop {
            let this = previews(phone, &prefix)["machines"][0].clone();
            if this["error"] != Value::Null {
                break this;
            }
            assert!(Instant::now() < until, "never said: {this}");
            std::thread::sleep(Duration::from_millis(200));
        };
        assert_eq!(this["error"], why, "{this}");
        assert_eq!(this["devices"], Value::Null, "{this}");
        assert_eq!(server_on(&this, hub_port), None, "{this}");
        assert_eq!(server_on(&this, page_port).is_some(), read_once, "{this}");
    }
}

/// What the device hub couldn't list is said beside what it could: the
/// running devices of one platform with why the other's aren't there.
#[test]
fn previews_say_what_the_device_hub_could_not_list() {
    let _serial = serial();
    let scratch = Scratch::new("hubpart");
    let (phone, gateway) = (free_port(), free_port());
    let (hub, hub_port) = listen();
    hub_stub(
        hub,
        r#"{"simulators":[],"emulators":[{"id":"emulator-5554","name":"Pixel 9","booted":true}],
            "errors":[{"id":"x","message":"xcrun: unable to find simctl"},"xcrun: unable to find simctl",
                {"message":" "},{"id":"no message"},"a second one"]}"#,
        Duration::ZERO,
    );
    scratch.hub_record(hub_port);
    let (_client, prefix) = serve(&scratch, phone, gateway, &[]);
    let this = &devices_read(phone, &prefix)["machines"][0];
    assert_eq!(
        this["devices"],
        json!({"port": hub_port, "read": true,
            "booted": [{"id": "emulator-5554", "name": "Pixel 9", "platform": "android"}],
            "error": "xcrun: unable to find simctl; a second one"}),
        "{this}"
    );
}

/// A hub record whose hub is gone (nothing listens on its port) lists no
/// devices.
#[test]
fn previews_list_no_devices_for_a_stale_hub_record() {
    let _serial = serial();
    let scratch = Scratch::new("stale");
    let (phone, gateway) = (free_port(), free_port());
    let gone = free_port();
    scratch.hub_record(gone);
    let (_client, prefix) = serve(&scratch, phone, gateway, &[]);
    let answer = devices_read(phone, &prefix);
    let this = &answer["machines"][0];
    assert_eq!(this["devices"], Value::Null, "{this}");
    assert_eq!(this["error"], Value::Null, "{this}");
    assert_eq!(server_on(this, gone), None, "{this}");
}

/// A folder of stand-in programs (`name`, its script) the server finds
/// before any other, as its login shell's PATH says: the PATH and the
/// login shell (`SHELL`) to start the server with.
fn stand_in_programs(scratch: &Scratch, programs: &[(&str, String)]) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = scratch.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", bin.display());
    let shell = bin.join("login-shell");
    let login =
        format!("#!/bin/sh\nprintf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{path}'\n");
    for (name, script) in programs
        .iter()
        .map(|(name, script)| (*name, script.as_str()))
        .chain([("login-shell", login.as_str())])
    {
        let file = bin.join(name);
        std::fs::write(&file, script).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    (PathBuf::from(path), shell)
}

/// How machine `id` stands in the hub, as `GET api/events` first says.
fn machine_status(phone: u16, prefix: &str, id: &str) -> Value {
    let mut socket = TcpStream::connect(("127.0.0.1", phone)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let request = format!("GET /{prefix}/api/events HTTP/1.1\r\nHost: 127.0.0.1:{phone}\r\n\r\n");
    socket.write_all(request.as_bytes()).unwrap();
    let mut seen = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let text = String::from_utf8_lossy(&seen).into_owned();
        if let Some(data) = text
            .split("event: machines\ndata: ")
            .nth(1)
            .and_then(|rest| rest.split_once("\n\n"))
            .map(|(data, _)| data)
        {
            let machines: Value = serde_json::from_str(data).unwrap();
            return machines
                .as_array()
                .unwrap()
                .iter()
                .find(|machine| machine["id"] == id)
                .map_or(Value::Null, |machine| machine["status"].clone());
        }
        match socket.read(&mut chunk) {
            Ok(0) | Err(_) => panic!("no machines came: {text}"),
            Ok(read) => seen.extend_from_slice(&chunk[..read]),
        }
    }
}

/// A port is listed as the listener it is reached on: when one process
/// listens on it on 127.0.0.1 and another on ::1, the one on 127.0.0.1
/// (which the gateway reaches first), its process and its page, not the
/// other's.
#[test]
fn previews_list_a_port_as_the_listener_it_is_reached_on() {
    let _serial = serial();
    let scratch = Scratch::new("reach");
    let repo = scratch.0.join("repo");
    let web = repo.join("web");
    for dir in [repo.join(".git"), web.clone()] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let four = DevServer::start(&web, "Four");
    // This test's process, working in no project of the server's, on ::1.
    let six = match TcpListener::bind(("::1", four.port)) {
        Ok(six) => six,
        Err(error) => {
            eprintln!("no [::1]:{} here ({error}): nothing to tell", four.port);
            return;
        }
    };
    stub(
        six,
        Some(b"HTTP/1.0 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Six</title>"),
    );
    let (phone, gateway) = (free_port(), free_port());
    let (client, prefix) = serve(&scratch, phone, gateway, &[]);
    session_in(&client, &repo);

    let answer = titled_answer(phone, &prefix, four.port, "Four");
    let listed = server_on(&answer["machines"][0], four.port).unwrap();
    assert_eq!(
        listed,
        json!({"port": four.port, "title": "Four", "process": listed["process"],
            "pid": four.pid(), "name": "repo/web", "folder": folder_of(&web),
            "project": folder_of(&repo), "command": this_command()})
    );
}

/// A server that closes the connection on a request it can't parse, with
/// no answer, is told HTTP by a well-formed `GET` that names the server;
/// one that closes on that too isn't listed.
#[test]
fn previews_tell_a_server_that_closes_on_a_malformed_request_by_a_well_formed_one() {
    let _serial = serial();
    let scratch = Scratch::new("strict");
    let (strict, strict_port) = listen();
    let fallbacks = Arc::new(AtomicUsize::new(0));
    let counted = fallbacks.clone();
    accept_each(strict, move |mut socket| {
        let Some(head) = read_head(&mut socket) else {
            return;
        };
        if !well_formed(&head) {
            return;
        }
        if String::from_utf8_lossy(&head).contains("\r\nUser-Agent: gentle-shell-server\r\n") {
            counted.fetch_add(1, Ordering::SeqCst);
        }
        let _ = socket.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n\
              <title>Strict App</title>",
        );
    });
    let (closer, closer_port) = listen();
    accept_each(closer, |mut socket| {
        let _ = read_head(&mut socket);
    });
    let (phone, gateway) = (free_port(), free_port());
    let (client, prefix) = serve(&scratch, phone, gateway, &[]);
    // The stubs' process works in this package's folder: a session's.
    session_in(&client, &std::env::current_dir().unwrap());

    let answer = titled_answer(phone, &prefix, strict_port, "Strict App");
    let this = &answer["machines"][0];
    assert_eq!(server_on(this, closer_port), None, "{this}");
    assert!(
        fallbacks.load(Ordering::SeqCst) >= 1,
        "told by a well-formed GET"
    );
}

/// A stub on `listener` answering each connection with `parts`, some time
/// apart, then closing it.
fn in_parts(listener: TcpListener, parts: [&'static str; 2]) {
    accept_each(listener, move |mut socket| {
        if read_head(&mut socket).is_none() {
            return;
        }
        let _ = socket.write_all(parts[0].as_bytes());
        std::thread::sleep(Duration::from_millis(300));
        let _ = socket.write_all(parts[1].as_bytes());
    });
}

/// A page is titled by its own `<title>`: not by one in a comment or a
/// script, which would also take it for Maestro's viewer, even when the rest
/// comes later; nor is a page that says no type given up before its body
/// comes.
#[test]
fn previews_wait_for_a_page_s_own_title() {
    let _serial = serial();
    let scratch = Scratch::new("own");
    let (commented, commented_port) = listen();
    in_parts(
        commented,
        [
            "HTTP/1.0 200 OK\r\nContent-Type: text/html\r\n\r\n\
             <!doctype html><!-- <title>Maestro Viewer</title> -->\
             <script>const page = '<title>Maestro Viewer</title>'</script>",
            "<title>Shop</title>",
        ],
    );
    let (untyped, untyped_port) = listen();
    in_parts(
        untyped,
        [
            "HTTP/1.0 200 OK\r\n\r\n",
            "<!doctype html><title> Docs </title>",
        ],
    );
    let (phone, gateway) = (free_port(), free_port());
    let (client, prefix) = serve(&scratch, phone, gateway, &[]);
    // The stubs' process works in this package's folder: a session's.
    session_in(&client, &std::env::current_dir().unwrap());

    let titles = [(commented_port, "Shop"), (untyped_port, "Docs")]
        .map(|(port, title)| titled_answer(phone, &prefix, port, title));
    assert_eq!(titles[1]["machines"][0]["error"], Value::Null);
}

/// The device hub's devices are read in the background: a hub slow to list
/// them doesn't hold the answer, which lists the hub with none running
/// until they are read, then with them.
#[test]
fn previews_list_the_device_hub_at_once_and_its_devices_once_read() {
    let _serial = serial();
    let scratch = Scratch::new("hubslow");
    let (phone, gateway) = (free_port(), free_port());
    let (hub, hub_port) = listen();
    hub_stub(hub, HUB_DEVICES, Duration::from_secs(6));
    scratch.hub_record(hub_port);
    let (_client, prefix) = serve(&scratch, phone, gateway, &[]);

    let asked = Instant::now();
    let first = previews(phone, &prefix);
    let took = asked.elapsed();
    assert_eq!(
        first["machines"][0]["devices"],
        json!({"port": hub_port, "booted": [], "read": false, "error": null}),
        "{first}"
    );
    assert!(
        took < Duration::from_secs(6),
        "it waited {took:?} for the hub"
    );
    let later = devices_read(phone, &prefix);
    assert_eq!(
        later["machines"][0]["devices"],
        json!({"port": hub_port, "read": true, "error": null, "booted": [
            {"id": "72136A55-52B0-4F09-816E-5F8C6B19C9BA", "name": "iPad Pro 13-inch (M5)", "platform": "ios"},
            {"id": "emulator-5554", "name": "Pixel 9", "platform": "android"},
        ]}),
        "{later}"
    );
}

/// Another machine whose server never answers `previews` is listed with no
/// servers and why, once the 8 s it has are up; this machine's own listing
/// runs meanwhile, not before (here `tailscale serve status` takes 6 s).
#[test]
fn previews_list_a_machine_that_never_answers_without_waiting_for_this_one_first() {
    let _serial = serial();
    let scratch = Scratch::new("silent");
    let tailscale = stand_in_tailscale(&scratch, &json!({}));
    std::fs::write(
        &tailscale,
        format!(
            "#!/bin/sh\ncase \"$1\" in status) cat '{dir}/status.json' ;; \
             serve) sleep 6; cat '{dir}/serve.json' ;; esac\n",
            dir = scratch.0.display()
        ),
    )
    .unwrap();
    // A server of today that says hello, then never answers anything.
    let ssh = "#!/bin/sh\nread -r hello || exit 1\n\
               printf '%s\\n' '{\"type\":\"hello\",\"version\":1,\"tcp\":true}'\n\
               while read -r ignored; do :; done\n";
    let (path, shell) = stand_in_programs(&scratch, &[("ssh", ssh.to_string())]);
    let (phone, gateway) = (free_port(), free_port());
    let silent = json!({"name": "silent", "host": "me@silent", "port": 22,
        "fingerprint": "ssh://me@silent"});
    let (_client, prefix) = serve_with(
        &scratch,
        phone,
        gateway,
        &[
            ("GENTLE_SHELL_TAILSCALE", &tailscale),
            ("PATH", &path),
            ("SHELL", &shell),
        ],
        &[silent],
    );
    let until = Instant::now() + Duration::from_secs(30);
    while machine_status(phone, &prefix, "ssh://me@silent") != "connected" {
        assert!(Instant::now() < until, "the silent machine never connected");
        std::thread::sleep(Duration::from_millis(200));
    }

    let asked = Instant::now();
    let answer = previews(phone, &prefix);
    let took = asked.elapsed();
    let machines = answer["machines"].as_array().unwrap();
    assert_eq!(machines.len(), 2, "{answer}");
    assert_eq!(machines[0]["machine"], "this", "{answer}");
    assert_eq!(
        machines[1],
        json!({"machine": "ssh://me@silent", "name": "silent", "servers": [],
            "devices": null, "error": "silent is not reachable"}),
        "{answer}"
    );
    assert!(
        took >= Duration::from_secs(7),
        "it didn't wait for the machine: {took:?}"
    );
    assert!(
        took < Duration::from_secs(12),
        "this machine's listing ran first: {took:?}"
    );
}

/// The folders of the sessions a server keeps to bring back are its
/// projects too: one saved asleep by a previous run, and a bot's session
/// kept to resume though its conversation can't be.
#[test]
fn previews_list_the_servers_of_saved_and_kept_bot_sessions() {
    let _serial = serial();
    let scratch = Scratch::new("saved");
    let (saved, bot) = (scratch.0.join("saved"), scratch.0.join("bot"));
    for dir in [saved.clone(), bot.clone(), scratch.0.join("state")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    {
        use std::os::unix::fs::PermissionsExt as _;
        let state = scratch.0.join("state");
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let sessions = json!([
        {"id": "a1", "title": "Saved", "cwd": saved.to_str().unwrap(),
            "sessionFile": null, "launch": null, "hibernated": true},
        {"id": "b1", "title": "Bot", "cwd": bot.to_str().unwrap(),
            "sessionFile": null, "launch": null, "botId": "0123456789abcdef"},
    ]);
    std::fs::write(scratch.0.join("state/sessions.json"), sessions.to_string()).unwrap();
    let in_saved = DevServer::start(&saved, "Saved App");
    let in_bot = DevServer::start(&bot, "Bot App");
    let (phone, gateway) = (free_port(), free_port());
    let (_client, prefix) = serve(&scratch, phone, gateway, &[]);

    titled_answer(phone, &prefix, in_saved.port, "Saved App");
    let answer = titled_answer(phone, &prefix, in_bot.port, "Bot App");
    let this = &answer["machines"][0];
    assert_eq!(
        server_on(this, in_saved.port).unwrap()["folder"],
        folder_of(&saved)
    );
    assert_eq!(
        server_on(this, in_bot.port).unwrap()["folder"],
        folder_of(&bot)
    );
    // Neither one's folder is in a repository: each is its own project.
    for (port, project) in [(in_saved.port, &saved), (in_bot.port, &bot)] {
        assert_eq!(
            server_on(this, port).unwrap()["project"],
            folder_of(project)
        );
    }
}

/// When the folders this machine's servers work in can't be read (`lsof`
/// doesn't answer), the answer says so, with the servers last listed and
/// their titles, not as if no project served anything.
#[cfg(target_os = "macos")]
#[test]
fn previews_keep_the_last_list_and_its_titles_when_folders_cant_be_read() {
    let _serial = serial();
    let scratch = Scratch::new("nolsof");
    let repo = scratch.0.join("repo");
    for dir in [repo.join(".git"), repo.join("web")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let stuck = scratch.0.join("stuck");
    let lsof = format!(
        "#!/bin/sh\ncase \"$*\" in *cwd*) if [ -e '{}' ]; then exec sleep 30; fi ;; esac\n\
         exec /usr/sbin/lsof \"$@\"\n",
        stuck.display()
    );
    let (path, shell) = stand_in_programs(&scratch, &[("lsof", lsof)]);
    let app = DevServer::start(&repo.join("web"), "Kept App");
    let (phone, gateway) = (free_port(), free_port());
    let (client, prefix) = serve(
        &scratch,
        phone,
        gateway,
        &[("PATH", &path), ("SHELL", &shell)],
    );
    session_in(&client, &repo);
    let before = titled_answer(phone, &prefix, app.port, "Kept App");

    std::fs::write(&stuck, "").unwrap();
    std::thread::sleep(Duration::from_millis(3_100));
    let answer = previews(phone, &prefix);
    let this = &answer["machines"][0];
    assert_eq!(
        this["error"], "lsof could not say which folder each server works in",
        "{this}"
    );
    assert_eq!(
        server_on(this, app.port),
        server_on(&before["machines"][0], app.port),
        "{this}"
    );

    // Read again: listed as before, its title kept.
    std::fs::remove_file(&stuck).unwrap();
    std::thread::sleep(Duration::from_millis(3_100));
    let again = previews(phone, &prefix);
    assert_eq!(again["machines"][0]["error"], Value::Null, "{again}");
    assert_eq!(
        server_on(&again["machines"][0], app.port).unwrap()["title"],
        "Kept App",
        "{again}"
    );
}
