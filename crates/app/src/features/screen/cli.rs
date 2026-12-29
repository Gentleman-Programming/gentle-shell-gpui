//! Running one `gentle-screen` op: the launched-apps list, finding windows,
//! scaling captures, the input rule, and the JSON answer.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use gentle_core::screen::{
    Mode, Op, Step, Still, Until, Wait, Window, error, matches, may_drive, ok, parse_args,
    parse_keys, pick, picture_size, run_steps,
};
use image::RgbImage;
use serde_json::{Value, json};

use super::native;

/// `gentle-shell-gpui --screen <args>`: the exit code (1 for an error, 2
/// for bad arguments, 124 for a timeout).
pub fn run(args: Vec<String>) -> i32 {
    let op = match parse_args(&args) {
        Ok(op) => op,
        Err(usage) => {
            eprintln!("{usage}");
            return 2;
        }
    };
    let answer = answer(op).unwrap_or_else(|e| e);
    println!("{answer}");
    match answer["error"]["kind"].as_str() {
        // A plan that stopped half way.
        None if answer["ok"]["done"] == false => 1,
        None => 0,
        Some("timeout") => 124,
        Some(_) => 1,
    }
}

fn answer(op: Op) -> Result<Value, Value> {
    let mut launched = Launched::load();
    match op {
        Op::Windows { app, pid } => {
            let list: Vec<Value> = windows()?
                .into_iter()
                .filter(|w| matches(w, app.as_deref(), pid))
                .map(|w| describe(&w, &launched))
                .collect();
            Ok(ok(json!({ "windows": list })))
        }
        Op::Launch {
            command,
            cwd,
            app,
            wait,
        } => launch(
            &mut launched,
            command,
            cwd,
            app.as_deref(),
            wait.unwrap_or(20.),
        ),
        Op::Screenshot { window, app, pid } => {
            if window.is_none() && app.is_none() && pid.is_none() {
                let picture = native::capture_screen().map_err(|e| error("failed", e))?;
                return save(picture, None);
            }
            let found = match window {
                Some(id) => find(id)?,
                None => pick(&windows()?, app.as_deref(), pid).cloned(),
            }
            .ok_or_else(not_found)?;
            let picture = native::capture_window(&found).map_err(|e| error("failed", e))?;
            save(picture, Some(&found))
        }
        Op::Quit { pid } => {
            if !launched.pids.contains(&pid) {
                return Err(error(
                    "not_allowed",
                    "gentle-screen only quits apps it launched",
                ));
            }
            // Before it ends: its children are found through it.
            let saved = launched.forget(pid);
            stop(pid);
            saved.map_err(|e| error("failed", format!("couldn't save that {pid} quit: {e}")))?;
            Ok(ok(json!({ "quit": pid })))
        }
        Op::Plan { window, steps } => plan(&launched, window, &steps),
        input => drive(&launched, input),
    }
}

fn windows() -> Result<Vec<Window>, Value> {
    native::windows().map_err(|e| error("failed", e))
}

/// Window `id`, looked up alone (not the whole list).
fn find(id: u64) -> Result<Option<Window>, Value> {
    native::window(id).map_err(|e| error("failed", e))
}

fn not_found() -> Value {
    error("not_found", "no such window (see `gentle-screen windows`)")
}

/// After input, before the window's picture (`--screenshot`): time for
/// the app to handle the events and draw a few frames at 60 Hz (Calculator
/// showed a click with no wait at all; apps with transitions take longer,
/// and the agent can look again). Plain input doesn't wait: the agent's
/// next command is a new process anyway, and the events are queued in
/// order.
const SETTLE: Duration = Duration::from_millis(60);

fn describe(w: &Window, launched: &Launched) -> Value {
    json!({
        "window": w.id,
        "pid": w.pid,
        "app": w.app,
        "title": w.title,
        "x": w.x, "y": w.y, "width": w.width, "height": w.height,
        "launched": launched.allows(w.pid),
    })
}

/// One input op, and the window's picture after it when it asks for one.
fn drive(launched: &Launched, op: Op) -> Result<Value, Value> {
    let id = op.input_window().unwrap_or_default();
    let screenshot = op.wants_screenshot();
    let answer = json!({ "done": true, "mode": input(launched, op)? });
    if !screenshot {
        return Ok(ok(answer));
    }
    std::thread::sleep(SETTLE);
    Ok(ok(with_picture(answer, id)))
}

/// `answer` with window `id`'s picture. The input happened: a picture that
/// fails says so beside `done` rather than as an error the agent would retry
/// the input for. The window is read again, since the input may have moved
/// or closed it.
fn with_picture(mut answer: Value, id: u64) -> Value {
    let picture = match find(id) {
        Ok(Some(w)) => native::capture_window(&w)
            .map_err(|e| error("failed", e))
            .and_then(|picture| save(picture, Some(&w))),
        Ok(None) => Err(not_found()),
        Err(e) => Err(e),
    };
    match picture {
        Ok(picture) => answer["screenshot"] = picture["ok"].clone(),
        Err(e) => answer["screenshot_error"] = e["error"].clone(),
    }
    answer
}

/// Several inputs and waits in one go, and the picture at the end (or where
/// it stopped).
fn plan(launched: &Launched, window: u64, steps: &[Value]) -> Result<Value, Value> {
    drivable(launched, window)?;
    let mut seen: Vec<u64> = windows()?.iter().map(|w| w.id).collect();
    let ran = run_steps(window, steps, |step| match step {
        Step::Input(op) => {
            let mode = input(launched, op)?;
            // Between separate commands the next process's start gives the
            // app this time.
            std::thread::sleep(SETTLE);
            Ok((json!({ "mode": mode }), None))
        }
        Step::Wait(wait) => wait_for(launched, &wait, &mut seen),
    })
    .map_err(|e| error("bad_op", e))?;
    let mut answer = json!({
        "done": ran.failed.is_none(),
        "steps": ran.done,
        "window": ran.window,
    });
    if let Some(failed) = ran.failed {
        answer["failed"] = failed;
    }
    Ok(ok(with_picture(answer, ran.window)))
}

/// Wait until what `wait` names happens, or fail at its limit. `seen` are
/// the windows that don't count as opened.
fn wait_for(
    launched: &Launched,
    wait: &Wait,
    seen: &mut Vec<u64>,
) -> Result<(Value, Option<u64>), Value> {
    let until = Instant::now() + wait.limit();
    let mut still = Still::default();
    loop {
        match wait.until {
            Until::Stable => {
                let w = drivable(launched, wait.window)?;
                let picture = native::capture_window(&w).map_err(|e| error("failed", e))?;
                if still.see(picture, Instant::now()) {
                    return Ok((json!({ "stable": wait.window }), None));
                }
            }
            Until::Opened => {
                let found = windows()?.into_iter().find(|w| {
                    !seen.contains(&w.id)
                        && launched.allows(w.pid)
                        && wait
                            .title
                            .as_ref()
                            .is_none_or(|t| w.title.to_lowercase().contains(&t.to_lowercase()))
                });
                if let Some(w) = found {
                    seen.push(w.id);
                    return Ok((json!({ "opened": describe(&w, launched) }), Some(w.id)));
                }
            }
            Until::Closed => {
                if find(wait.window)?.is_none() {
                    return Ok((json!({ "closed": wait.window }), None));
                }
            }
        }
        if Instant::now() >= until {
            let what = match wait.until {
                Until::Stable => "the window kept changing",
                Until::Opened => "no such window opened",
                Until::Closed => "the window is still open",
            };
            let limit = wait.limit().as_secs_f64();
            return Err(error("timeout", format!("{what} after {limit} s")));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Window `id`, if input may reach it.
fn drivable(launched: &Launched, id: u64) -> Result<Window, Value> {
    let w = find(id)?.ok_or_else(not_found)?;
    if !launched.allows(w.pid) {
        return Err(error(
            "not_allowed",
            format!(
                "{} wasn't started by `gentle-screen launch`; input only reaches apps it launched, never one you're using",
                w.app
            ),
        ));
    }
    Ok(w)
}

/// Click, type, key or scroll in a window of an app `launch` started: in
/// the background when the OS can (macOS), else through the front. Answers
/// which.
fn input(launched: &Launched, op: Op) -> Result<Mode, Value> {
    let w = &drivable(launched, op.input_window().unwrap_or_default())?;
    native::input_ready().map_err(|e| error("permission", e))?;
    let op = match op {
        Op::Click { x, y, .. } => {
            inside(w, x, y)?;
            op
        }
        Op::Scroll {
            window,
            x,
            y,
            dy,
            foreground,
            screenshot,
        } => {
            let (x, y) = (x.unwrap_or(w.width / 2.), y.unwrap_or(w.height / 2.));
            inside(w, x, y)?;
            Op::Scroll {
                window,
                x: Some(x),
                y: Some(y),
                dy,
                foreground,
                screenshot,
            }
        }
        op => op,
    };
    let mode = if !op.foreground_only() && background(w, &op).map_err(|e| error("failed", e))? {
        Mode::Background
    } else {
        // The window as it is once in front: bringing it there can move it.
        let w = &native::focus(w, op.point(w.width, w.height)).map_err(|e| error("failed", e))?;
        foreground(w, op).map_err(|e| error("failed", e))?;
        Mode::Foreground
    };
    Ok(mode)
}

/// The op without bringing the app forward: whether it was done.
#[cfg(target_os = "macos")]
fn background(w: &Window, op: &Op) -> Result<bool, String> {
    native::background(w, op)
}

/// Windows and Linux have no background path.
#[cfg(not(target_os = "macos"))]
fn background(_: &Window, _: &Op) -> Result<bool, String> {
    Ok(false)
}

/// The op through the front (its app brought forward first): events at the
/// window's place, the pointer moving to it.
fn foreground(w: &Window, op: Op) -> Result<(), String> {
    match op {
        Op::Click {
            x,
            y,
            button,
            count,
            ..
        } => native::click(w, x, y, button, count),
        Op::Type { text, per_key, .. } => native::type_text(w, &text, per_key),
        Op::Key { keys, .. } => {
            parse_keys(&keys).and_then(|chords| chords.iter().try_for_each(|c| native::key(w, c)))
        }
        Op::Scroll {
            x: Some(x),
            y: Some(y),
            dy,
            ..
        } => native::scroll(w, x, y, dy),
        _ => Ok(()),
    }
}

fn inside(w: &Window, x: f64, y: f64) -> Result<(), Value> {
    if (0. ..w.width).contains(&x) && (0. ..w.height).contains(&y) {
        Ok(())
    } else {
        Err(error(
            "bad_op",
            format!(
                "{x},{y} is outside the window ({}×{}): use its screenshot's pixels",
                w.width, w.height
            ),
        ))
    }
}

/// Write `picture` (a window's scaled to its size, so its pixels are click
/// points) to the temporary folder as a JPEG.
fn save(mut picture: RgbImage, window: Option<&Window>) -> Result<Value, Value> {
    if let Some(w) = window
        && let Some((width, height)) = picture_size(picture.dimensions(), (w.width, w.height))
    {
        // Area averaging: fast, and sharp enough for text at these ratios.
        picture = image::imageops::thumbnail(&picture, width, height);
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let path =
        std::env::temp_dir().join(format!("gentle-screen-{}-{stamp}.jpg", std::process::id()));
    let failed = |e: String| error("failed", e);
    let file = std::fs::File::create(&path).map_err(|e| failed(e.to_string()))?;
    let mut out = std::io::BufWriter::new(file);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
        .encode_image(&picture)
        .map_err(|e| failed(e.to_string()))?;
    std::io::Write::flush(&mut out).map_err(|e| failed(e.to_string()))?;
    Ok(ok(json!({
        "path": path,
        "mime": "image/jpeg",
        "width": picture.width(),
        "height": picture.height(),
        "window": window.map(|w| w.id),
    })))
}

fn launch(
    launched: &mut Launched,
    command: Vec<String>,
    cwd: Option<String>,
    app: Option<&str>,
    wait: f64,
) -> Result<Value, Value> {
    let before: Vec<u64> = windows().unwrap_or_default().iter().map(|w| w.id).collect();
    let mut process = std::process::Command::new(&command[0]);
    process
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(cwd) = cwd {
        process.current_dir(cwd);
    }
    detach(&mut process);
    let child = process
        .spawn()
        .map_err(|e| error("failed", format!("couldn't start {}: {e}", command[0])))?;
    let pid = child.id();
    let unsaved = |e: io::Error| {
        let program = &command[0];
        error(
            "failed",
            format!("{program} started (pid {pid}) but input may not reach it: {e}"),
        )
    };
    // Not the list `update` reloads: a window of an app that another command
    // is launching meanwhile isn't this one's.
    let mut known = launched.pids.clone();
    known.push(pid);
    launched.update(|pids| pids.push(pid)).map_err(unsaved)?;
    let until = Instant::now() + Duration::from_secs_f64(wait.clamp(1., 120.));
    while Instant::now() < until {
        // Checked every 50 ms: a new window shows up within a frame or two
        // of the check that first can see it.
        std::thread::sleep(Duration::from_millis(50));
        let Ok(list) = native::windows() else {
            continue;
        };
        // The app's first new window: from the process started or a child
        // of it, or (when the command hands off, `open -a`) from `app`.
        let found = list.into_iter().find(|w| {
            !before.contains(&w.id)
                && (may_drive(w.pid, &known, native::parent)
                    || app.is_some_and(|app| matches(w, Some(app), None)))
        });
        if let Some(w) = found {
            launched.keep(pid, w.pid).map_err(unsaved)?;
            return Ok(ok(json!({ "pid": pid, "window": describe(&w, launched) })));
        }
    }
    Err(error(
        "timeout",
        format!(
            "{} started (pid {pid}) but showed no window in {wait} s; `gentle-screen windows` lists them",
            command[0]
        ),
    ))
}

#[cfg(unix)]
fn detach(process: &mut std::process::Command) {
    use std::os::unix::process::CommandExt as _;
    // Its own process group: the agent's shell ending doesn't stop it.
    process.process_group(0);
}

#[cfg(windows)]
fn detach(process: &mut std::process::Command) {
    use std::os::windows::process::CommandExt as _;
    use windows::Win32::Foundation::{HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation};
    use windows::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    process.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    // Windows hands every inheritable handle to the new process, even with
    // its stdio set to null: without this, the app would keep a copy of the
    // pipes the agent's tool reads this answer from, and the tool (and its
    // Stop) would wait until that app exits. Unix closes them on exec.
    for std in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain Win32 calls on this process's own standard handles.
        unsafe {
            if let Ok(handle) = GetStdHandle(std) {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
    }
}

/// Ask the app to end, as `kill <pid>` (SIGTERM) did, without spawning it.
#[cfg(unix)]
fn stop(pid: u32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGTERM: i32 = 15;
    // A pid of 0 or less would signal a whole process group.
    if let Ok(pid) = i32::try_from(pid)
        && pid > 0
    {
        // SAFETY: a plain signal to one process `launch` started.
        unsafe { kill(pid, SIGTERM) };
    }
}

/// Ask the app (and the processes it started) to close their windows, as
/// `taskkill /PID <pid> /T` did, without spawning it.
#[cfg(windows)]
fn stop(pid: u32) {
    native::close(pid);
}

/// The processes `launch` started (`<data dir>/screen/launched.json`),
/// the only ones input may reach.
struct Launched {
    path: Option<PathBuf>,
    pids: Vec<u32>,
}

impl Launched {
    fn path() -> Option<PathBuf> {
        Some(
            crate::shared::data_dir::app()?
                .join("screen")
                .join("launched.json"),
        )
    }

    fn load() -> Self {
        let path = Self::path();
        let pids = path.as_deref().and_then(|p| Self::read(p).ok());
        Self {
            path,
            pids: pids.unwrap_or_default(),
        }
    }

    /// The saved list, without processes that ended.
    fn read(path: &Path) -> io::Result<Vec<u32>> {
        let saved = match fs::read(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            saved => saved?,
        };
        let pids: Vec<u32> = serde_json::from_slice(&saved).unwrap_or_default();
        Ok(pids.into_iter().filter(|p| native::alive(*p)).collect())
    }

    /// Change the list as it is saved now, not as this command read it:
    /// `launch` waits for its window while other commands save theirs.
    fn update(&mut self, change: impl FnOnce(&mut Vec<u32>)) -> io::Result<()> {
        let path = self.path.as_deref().ok_or(io::ErrorKind::NotFound)?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.lock()?;
        self.pids = Self::read(path)?;
        change(&mut self.pids);
        fs::write(path, serde_json::to_string(&self.pids)?)
    }

    /// Remember the process of the window `launch` found, also when it is
    /// already allowed as a child: the command that started it may exit
    /// (Windows 11's `notepad.exe` does), and `read` drops ended processes.
    /// Not when `quit` took a `launcher` still running off the list meanwhile.
    fn keep(&mut self, launcher: u32, window: u32) -> io::Result<()> {
        self.update(|pids| {
            let quit = !pids.contains(&launcher) && native::alive(launcher);
            if !quit && !pids.contains(&window) {
                pids.push(window);
            }
        })
    }

    /// Take `pid` off the list, and the windows' processes it started.
    fn forget(&mut self, pid: u32) -> io::Result<()> {
        self.update(|pids| pids.retain(|p| !may_drive(*p, &[pid], native::parent)))
    }

    fn allows(&self, pid: u32) -> bool {
        may_drive(pid, &self.pids, native::parent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list in its own temporary folder. This process stands for the
    /// window's, its parent for the command that started it.
    struct Fixture {
        dir: PathBuf,
        launcher: u32,
        window: u32,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let window = std::process::id();
            let dir = std::env::temp_dir().join(format!("gsg-screen-{name}-{window}"));
            fs::create_dir_all(&dir).unwrap();
            let launcher = native::parent(window).expect("the test runner");
            Self {
                dir,
                launcher,
                window,
            }
        }

        /// What one more command reads.
        fn load(&self) -> Launched {
            let path = self.dir.join("launched.json");
            Launched {
                pids: Launched::read(&path).unwrap_or_default(),
                path: Some(path),
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn a_launched_window_stays_drivable_after_its_launcher_exits() {
        let test = Fixture::new("handoff");
        // No process has this pid, as after Windows 11's `notepad.exe` stub
        // exits.
        let exited = u32::MAX;
        let mut launched = test.load();
        launched.update(|pids| pids.push(exited)).unwrap();
        // Another command saves the list, without the launcher.
        test.load().update(|_| {}).unwrap();
        launched.keep(exited, test.window).unwrap();
        assert_eq!(test.load().pids, [test.window]);
    }

    #[test]
    fn a_change_waits_for_the_command_that_holds_the_list() {
        let test = Fixture::new("lock");
        let lock = File::create(test.dir.join("launched.lock")).unwrap();
        lock.lock().unwrap();
        std::thread::scope(|scope| {
            let change = scope.spawn(|| test.load().update(|pids| pids.push(test.window)));
            // Time for a change that doesn't wait to read the list too early.
            std::thread::sleep(Duration::from_millis(100));
            let saved = format!("[{}]", test.launcher);
            fs::write(test.dir.join("launched.json"), saved).unwrap();
            drop(lock);
            change.join().unwrap().unwrap();
        });
        assert_eq!(test.load().pids, [test.launcher, test.window]);
    }

    #[test]
    fn a_damaged_list_is_replaced() {
        let test = Fixture::new("damaged");
        fs::write(test.dir.join("launched.json"), b"\xff\xfe[").unwrap();
        test.load().update(|pids| pids.push(test.window)).unwrap();
        assert_eq!(test.load().pids, [test.window]);
    }

    #[test]
    fn launches_that_overlap_keep_each_others_processes() {
        let test = Fixture::new("overlap");
        let (mut first, mut second) = (test.load(), test.load());
        first.update(|pids| pids.push(test.launcher)).unwrap();
        second.update(|pids| pids.push(test.window)).unwrap();
        assert_eq!(test.load().pids, [test.launcher, test.window]);
    }

    #[test]
    fn quitting_the_launcher_takes_its_window_off_the_list() {
        let test = Fixture::new("quit");
        let mut launched = test.load();
        launched.update(|pids| pids.push(test.launcher)).unwrap();
        launched.keep(test.launcher, test.window).unwrap();
        test.load().forget(test.launcher).unwrap();
        assert!(!test.load().allows(test.window));
    }

    #[test]
    fn a_window_found_after_its_launcher_quit_stays_off_the_list() {
        let test = Fixture::new("late");
        let mut waiting = test.load();
        waiting.update(|pids| pids.push(test.launcher)).unwrap();
        test.load().forget(test.launcher).unwrap();
        waiting.keep(test.launcher, test.window).unwrap();
        assert!(!waiting.allows(test.window));
        assert!(test.load().pids.is_empty());
    }

    #[test]
    fn a_list_that_cannot_be_read_is_an_error() {
        let test = Fixture::new("unread");
        // A folder where the file goes fails on every OS.
        fs::create_dir(test.dir.join("launched.json")).unwrap();
        assert!(test.load().keep(test.launcher, test.window).is_err());
    }
}
