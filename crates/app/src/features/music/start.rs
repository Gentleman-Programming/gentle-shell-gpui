//! The external player's start command: the user's own command line, run
//! through the system's shell when ♪ opens and the player is probably not up.
//! Whether to run it is `gentle_core::external_player::Startup`, one for the whole app.

use std::process::{Command, Stdio};
use std::time::Instant;

use gentle_core::external_player::{Player, START_TIMEOUT, Startup, shell_invocation};
use gpui_kit::*;

/// The app's one start, watched by every window's ♪: each reconnects when it
/// changes, so it is written only when it does ([`change`]).
#[derive(Default)]
pub struct Starting(pub Startup);

impl Global for Starting {}

/// When the player was last heard from, in any window. Nobody watches it.
struct Heard(Instant);

impl Global for Heard {}

/// When a connection to the player was last lost, in any window.
struct Lost(Instant);

impl Global for Lost {}

fn change(cx: &mut App, apply: impl FnOnce(&mut Startup) -> bool) {
    let mut startup = cx
        .try_global::<Starting>()
        .map(|starting| starting.0.clone())
        .unwrap_or_default();
    if apply(&mut startup) {
        cx.set_global(Starting(startup));
    }
}

/// ♪ opened: run `command` if the player is probably not up
/// (`Startup::begin`).
pub fn open(command: &str, connected: bool, refused: bool, cx: &mut App) {
    let player = Player {
        connected,
        refused,
        heard: cx.try_global::<Heard>().map(|heard| heard.0),
        lost: cx.try_global::<Lost>().map(|lost| lost.0),
    };
    let mut begun = None;
    change(cx, |startup| {
        begun = startup.begin(command, &player, Instant::now());
        begun.is_some()
    });
    let Some(number) = begun else {
        return;
    };
    let (done, ended) = async_channel::bounded(1);
    // The command may be the player itself and run for hours: a thread of its
    // own, not one of the executor's.
    let command = command.to_string();
    let thread = std::thread::Builder::new()
        .name("external-player-start".into())
        .spawn(move || {
            let _ = done.send_blocking(run(&command));
        });
    cx.spawn(async move |cx| {
        cx.background_executor().timer(START_TIMEOUT).await;
        cx.update(|cx| change(cx, |startup| startup.expire(number)));
    })
    .detach();
    cx.spawn(async move |cx| {
        let result = match thread {
            Ok(_) => ended
                .recv()
                .await
                .unwrap_or_else(|error| Err(error.to_string())),
            Err(error) => Err(error.to_string()),
        };
        cx.update(|cx| change(cx, |startup| startup.finish(number, result)));
    })
    .detach();
}

/// The player said something.
pub fn heard(cx: &mut App) {
    cx.set_global(Heard(Instant::now()));
}

/// A connection to the player was just lost.
pub fn lost(cx: &mut App) {
    cx.set_global(Lost(Instant::now()));
}

/// Another address: what was heard or lost at the old one says nothing.
pub fn unheard(cx: &mut App) {
    if cx.has_global::<Heard>() {
        cx.remove_global::<Heard>();
    }
    if cx.has_global::<Lost>() {
        cx.remove_global::<Lost>();
    }
}

/// The player answered, if only to refuse: the start is over.
pub fn answered(cx: &mut App) {
    heard(cx);
    change(cx, Startup::answered);
}

/// The start command changed.
pub fn forget(cx: &mut App) {
    change(cx, Startup::reset);
}

fn shell(command: &str) -> Command {
    let (program, args) = shell_invocation(command, cfg!(windows));
    let mut shell = pi_rpc::command(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // As they are: Rust's quoting would escape the command's own quotes.
        for arg in args {
            shell.raw_arg(arg);
        }
    }
    #[cfg(not(windows))]
    shell.args(args);
    shell
}

/// Run it to the end: its exit code, or why there is none. No pipes, so a
/// player it leaves running holds nothing of the app's.
fn run(command: &str) -> Result<i32, String> {
    let status = shell(command)
        .env("PATH", pi_rpc::child_path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| error.to_string())?;
    status.code().ok_or_else(|| status.to_string())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::TestAppContext;

    use super::{Starting, answered, forget, open, run};

    /// Every notification makes each disconnected window reconnect, so one
    /// that changes nothing is a storm between two windows.
    #[gpui::test]
    fn nothing_new_notifies_no_window(cx: &mut TestAppContext) {
        let seen = Rc::new(Cell::new(0));
        let count = seen.clone();
        cx.update(|cx| {
            cx.observe_global::<Starting>(move |_| count.set(count.get() + 1))
                .detach();
        });
        cx.update(answered);
        cx.update(|cx| open("", false, false, cx));
        cx.update(|cx| open("player", true, false, cx));
        cx.update(|cx| open("player", false, true, cx));
        cx.update(forget);
        // Just heard from: not started.
        cx.update(|cx| open("player", false, false, cx));
        cx.update(answered);
        assert_eq!(seen.get(), 0);
    }

    #[test]
    fn runs_the_command_as_written_and_reports_its_exit_code() {
        let dir = std::env::temp_dir().join(format!("gentle music start {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A quoted path with spaces and a quoted argument, as a user writes it.
        let (name, script) = if cfg!(windows) {
            (
                "play er.cmd",
                "@if \"%~1\"==\"a b\" exit /b 7
@exit /b 1
",
            )
        } else {
            (
                "play er.sh",
                "[ \"$1\" = \"a b\" ] && exit 7
exit 1
",
            )
        };
        let path = dir.join(name);
        std::fs::write(&path, script).unwrap();
        let runner = if cfg!(windows) { "" } else { "sh " };
        let command = format!("{runner}\"{}\" \"a b\"", path.display());
        let ran = run(&command);
        let missing = run("gentle-shell-no-such-player");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(ran, Ok(7));
        assert!(matches!(missing, Ok(code) if code != 0), "{missing:?}");
    }
}
