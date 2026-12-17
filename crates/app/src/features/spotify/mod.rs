//! Spotify's desktop client, for the Spotify island: what it plays, read
//! over MPRIS every `POLL` through `busctl` (`gentle_core::spotify`), the
//! controls the island presses, the cover it downloads and the seek and
//! volume sliders of its expanded panel. Linux only: elsewhere nothing is
//! ever read, so the island never shows.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gentle_core::spotify::{self, Control, NowPlaying};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::*;

/// How often Spotify is asked what it plays; also how often the progress
/// bar moves.
const POLL: Duration = Duration::from_millis(1000);
/// The seek slider's resolution: its value is the played part, in
/// thousandths of the track.
const SEEK_STEPS: f32 = 1000.;
/// How long the panel takes to open or close.
const MOTION: Duration = Duration::from_millis(380);
/// The largest cover the island downloads.
const MAX_COVER_BYTES: u64 = 4 * 1024 * 1024;

pub struct Spotify {
    /// `None`: Spotify isn't running or has no track loaded.
    now: Option<NowPlaying>,
    /// The expanded panel shows under the pill (or is opening).
    expanded: bool,
    /// The open/close motion: from where it started, toward where, since
    /// when. `None` before the first toggle.
    motion_from: f32,
    motion_to: f32,
    motion_at: Option<Instant>,
    /// The cover and the URL it came from.
    cover: Option<(String, Arc<Image>)>,
    /// The cover URL being downloaded, so it's fetched once.
    cover_loading: Option<String>,
    seek: Entity<SliderState>,
    volume: Entity<SliderState>,
    /// A slider is being dragged: polls don't move it under the pointer.
    seeking: bool,
    adjusting_volume: bool,
    _poll: Task<()>,
    _subscriptions: [Subscription; 2],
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
        let seek = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(SEEK_STEPS)
                .step(1.)
                .default_value(0.)
        });
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(0.)
        });
        let subscriptions = [
            cx.subscribe(&seek, |this, _, event: &SliderEvent, cx| match event {
                SliderEvent::Change(_) => this.seeking = true,
                SliderEvent::Release(value) => {
                    this.seeking = false;
                    let Some(now) = &this.now else { return };
                    if now.track_id.is_empty() || now.length_us == 0 {
                        return;
                    }
                    let part = f64::from(value.start().clamp(0., SEEK_STEPS) / SEEK_STEPS);
                    let control = Control::Seek {
                        track_id: now.track_id.clone(),
                        position_us: (now.length_us as f64 * part) as u64,
                    };
                    this.press(control, cx);
                }
            }),
            cx.subscribe(&volume, |this, _, event: &SliderEvent, cx| {
                let (value, done) = match event {
                    SliderEvent::Change(value) => (value.start(), false),
                    SliderEvent::Release(value) => (value.start(), true),
                };
                this.adjusting_volume = !done;
                let volume = value.round().clamp(0., 100.) as u8;
                // A drag repeats the same step many times: send each once.
                if this.now.as_ref().is_some_and(|now| now.volume != volume) {
                    this.press(Control::Volume(volume), cx);
                }
            }),
        ];
        Self {
            now: None,
            expanded: false,
            motion_from: 0.,
            motion_to: 0.,
            motion_at: None,
            cover: None,
            cover_loading: None,
            seek,
            volume,
            seeking: false,
            adjusting_volume: false,
            _poll: poll,
            _subscriptions: subscriptions,
        }
    }

    pub fn now(&self) -> Option<&NowPlaying> {
        self.now.as_ref()
    }

    pub fn expanded(&self) -> bool {
        self.expanded
    }

    /// How open the panel is, 0 (closed) to 1 (open), eased along the
    /// motion.
    pub fn openness(&self) -> f32 {
        let Some(at) = self.motion_at else {
            return self.motion_to;
        };
        let t = (at.elapsed().as_secs_f32() / MOTION.as_secs_f32()).min(1.);
        self.motion_from + (self.motion_to - self.motion_from) * ease_in_out(t)
    }

    /// Open or close the panel, starting from wherever the motion is now so
    /// a click mid-animation turns it back smoothly. A task repaints for the
    /// duration of the motion.
    pub fn toggle_expanded(&mut self, cx: &mut Context<Self>) {
        let from = self.openness();
        self.expanded = !self.expanded;
        self.motion_from = from;
        self.motion_to = if self.expanded { 1. } else { 0. };
        self.motion_at = Some(Instant::now());
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let moving = this
                    .update(cx, |this, cx| {
                        let moving = this.motion_at.is_some_and(|at| at.elapsed() < MOTION);
                        if moving {
                            cx.notify();
                        }
                        moving
                    })
                    .unwrap_or(false);
                if !moving {
                    break;
                }
            }
            // Paint the exact end state.
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// The current track's cover, once downloaded.
    pub fn cover(&self) -> Option<Arc<Image>> {
        let now = self.now.as_ref()?;
        self.cover
            .as_ref()
            .filter(|(url, _)| *url == now.art_url)
            .map(|(_, image)| image.clone())
    }

    pub fn seek_slider(&self) -> &Entity<SliderState> {
        &self.seek
    }

    pub fn volume_slider(&self) -> &Entity<SliderState> {
        &self.volume
    }

    /// Move the sliders to what Spotify plays, unless one is being dragged.
    /// Needs a window, so the island calls it while it renders.
    pub fn sync_sliders(&self, window: &mut Window, cx: &mut App) {
        let Some(now) = &self.now else { return };
        if !self.seeking {
            let part = if now.length_us == 0 {
                0.
            } else {
                (now.position_us as f64 / now.length_us as f64) as f32
            };
            let value = (part * SEEK_STEPS).round();
            if self.seek.read(cx).value().start() != value {
                self.seek
                    .update(cx, |slider, cx| slider.set_value(value, window, cx));
            }
        }
        if !self.adjusting_volume {
            let value = f32::from(now.volume);
            if self.volume.read(cx).value().start() != value {
                self.volume
                    .update(cx, |slider, cx| slider.set_value(value, window, cx));
            }
        }
    }

    fn set(&mut self, now: Option<NowPlaying>, cx: &mut Context<Self>) {
        if self.now != now {
            self.now = now;
            self.fetch_cover(cx);
            cx.notify();
        }
    }

    /// Download the current track's cover when it isn't there yet.
    fn fetch_cover(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.now.as_ref().map(|now| now.art_url.clone()) else {
            return;
        };
        let have = self.cover.as_ref().is_some_and(|(have, _)| *have == url);
        if url.is_empty() || have || self.cover_loading.as_ref() == Some(&url) {
            return;
        }
        self.cover_loading = Some(url.clone());
        cx.spawn(async move |this, cx| {
            let fetched = url.clone();
            let image = cx
                .background_executor()
                .spawn(async move { download_cover(&fetched) })
                .await;
            this.update(cx, |this, cx| {
                if this.cover_loading.as_ref() == Some(&url) {
                    this.cover_loading = None;
                }
                if let Some(image) = image {
                    this.cover = Some((url, image));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Press a control, then read Spotify again. Play/pause, shuffle,
    /// repeat, seek and volume change at once rather than waiting for
    /// Spotify's answer.
    pub fn press(&mut self, control: Control, cx: &mut Context<Self>) {
        if let Some(now) = &mut self.now {
            match &control {
                Control::PlayPause => now.playing = !now.playing,
                Control::Shuffle(on) => now.shuffle = *on,
                Control::Repeat(repeat) => now.repeat = *repeat,
                Control::Seek { position_us, .. } => now.position_us = *position_us,
                Control::Volume(volume) => now.volume = *volume,
                Control::Previous | Control::Next => {}
            }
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

/// Ease in and out (cubic): starts and lands softly.
fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t < 0.5 {
        4. * t * t * t
    } else {
        1. - (-2. * t + 2.).powi(3) / 2.
    }
}

/// Run `busctl args…`; its stdout when it succeeded.
fn busctl<S: AsRef<std::ffi::OsStr>>(args: &[S]) -> Option<String> {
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

/// The cover at `url`, when it downloads and is an image.
fn download_cover(url: &str) -> Option<Arc<Image>> {
    if !url.starts_with("https://") {
        return None;
    }
    let agent: ureq::Agent = crate::shared::http::config()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let response = agent.get(url).call().ok()?;
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_COVER_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let format = crate::features::session::attachments::sniff(&bytes)?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}
