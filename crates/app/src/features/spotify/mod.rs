//! Spotify's desktop client, for the Spotify island: what it plays, read
//! over MPRIS every `POLL` through `busctl` (`gentle_core::spotify`), and
//! the controls the island presses. Linux only: elsewhere nothing is ever
//! read, so the island never shows.

use std::process::{Command, Stdio};
use std::time::Duration;

use gentle_core::spotify::{self, Control, NowPlaying};
use gpui_kit::*;

/// How often Spotify is asked what it plays.
const POLL: Duration = Duration::from_millis(1500);

pub struct Spotify {
    /// `None`: Spotify isn't running or has no track loaded.
    now: Option<NowPlaying>,
    _poll: Task<()>,
}

struct SpotifyHandle(Entity<Spotify>);

impl Global for SpotifyHandle {}

/// Start following Spotify, once for the whole app.
pub fn init(cx: &mut App) {
    let spotify = cx.new(Spotify::new);
    cx.set_global(SpotifyHandle(spotify));
}

/// The app's Spotify, for the session views to read and observe.
pub fn entity(cx: &App) -> Option<Entity<Spotify>> {
    cx.try_global::<SpotifyHandle>()
        .map(|handle| handle.0.clone())
}

impl Spotify {
    fn new(cx: &mut Context<Self>) -> Self {
        let poll = if cfg!(target_os = "linux") {
            cx.spawn(async move |this, cx| {
                loop {
                    let now = cx.background_executor().spawn(async { read() }).await;
                    if this.update(cx, |this, cx| this.set(now, cx)).is_err() {
                        return;
                    }
                    cx.background_executor().timer(POLL).await;
                }
            })
        } else {
            Task::ready(())
        };
        Self {
            now: None,
            _poll: poll,
        }
    }

    pub fn now(&self) -> Option<&NowPlaying> {
        self.now.as_ref()
    }

    fn set(&mut self, now: Option<NowPlaying>, cx: &mut Context<Self>) {
        if self.now != now {
            self.now = now;
            cx.notify();
        }
    }

    /// Press a control, then read Spotify again. Play/pause flips at once
    /// rather than waiting for Spotify's answer.
    pub fn press(&mut self, control: Control, cx: &mut Context<Self>) {
        if control == Control::PlayPause
            && let Some(now) = &mut self.now
        {
            now.playing = !now.playing;
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            let now = cx
                .background_executor()
                .spawn(async move {
                    busctl(&spotify::control_args(control));
                    read()
                })
                .await;
            this.update(cx, |this, cx| this.set(now, cx)).ok();
        })
        .detach();
    }
}

/// Run `busctl args…`; its stdout when it succeeded.
fn busctl(args: &[&str]) -> Option<String> {
    let out = Command::new("busctl")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn read() -> Option<NowPlaying> {
    spotify::parse_status(&busctl(&spotify::status_args())?)
}
