//! A looping, silent video for a theme's backdrop, decoded by the system:
//! AVFoundation on macOS, Media Foundation on Windows and GStreamer on
//! Linux. A player decodes on its own; the window asks for the newest
//! frame when [`VideoPlayer::ready`] says there is one.
//!
//! On macOS a frame is the decoder's own `CVPixelBuffer`, which GPUI draws
//! without copying (`Window::paint_surface`). Elsewhere a frame is BGRA
//! pixels the window turns into an image.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(windows)]
use windows as imp;

use std::path::Path;
use std::sync::Arc;

/// The widest a decoded frame gets (px); larger videos are scaled down to it
/// where the decoder copies frames (Windows, Linux).
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub const MAX_WIDTH: u32 = 1920;

/// How a player plays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayOptions {
    /// Playback rate: 1 is normal, 0.25 to 2.
    pub speed: f32,
    /// Start again at the end; otherwise hold the last frame.
    pub looping: bool,
}

impl Default for PlayOptions {
    fn default() -> Self {
        Self {
            speed: 1.,
            looping: true,
        }
    }
}

/// Why a video can't play.
#[derive(Debug, Clone, PartialEq)]
pub enum VideoError {
    /// The file is missing or unreadable.
    Open(String),
    /// The system has no decoder for this format (on Linux, a GStreamer
    /// plugin; the text names what is missing when the system says).
    Codec(String),
    /// Video backgrounds aren't available on this system (Windows without
    /// Media Foundation, Linux without GStreamer).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Unsupported,
}

/// One decoded frame.
#[derive(Clone)]
pub enum VideoFrame {
    /// The decoder's own buffer, drawn without a copy.
    #[cfg(target_os = "macos")]
    Surface(objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>),
    /// BGRA pixels, `width * height * 4` bytes, rows without padding (the
    /// Windows and Linux decoders).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Pixels {
        width: u32,
        height: u32,
        bgra: Arc<Vec<u8>>,
    },
}

/// A playing video. Dropping it stops the decoder.
pub struct VideoPlayer {
    inner: imp::Player,
}

impl VideoPlayer {
    /// Open `path` and start playing it, paused until [`set_playing`].
    ///
    /// [`set_playing`]: Self::set_playing
    pub fn open(path: &Path, options: PlayOptions) -> Result<Self, VideoError> {
        if !path.is_file() {
            return Err(VideoError::Open(path.display().to_string()));
        }
        imp::Player::open(path, options).map(|inner| Self { inner })
    }

    /// The video's size in pixels, once the decoder knows it.
    pub fn size(&self) -> Option<(f32, f32)> {
        self.inner.size()
    }

    /// Play or pause; a paused player keeps showing its current frame and
    /// costs nothing.
    pub fn set_playing(&self, playing: bool) {
        self.inner.set_playing(playing);
    }

    pub fn set_options(&self, options: PlayOptions) {
        self.inner.set_options(options);
    }

    /// The newest frame, if one has been decoded.
    pub fn frame(&self) -> Option<VideoFrame> {
        self.inner.frame()
    }

    /// Signals once per new frame (coalesced: a slow reader gets one signal
    /// for several frames). Ends when the player is dropped.
    pub fn ready(&self) -> async_channel::Receiver<()> {
        self.inner.ready()
    }
}

/// Whether `path` names a file the backdrop plays as a video, by extension.
pub fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIDEO_EXTENSIONS.iter().any(|v| v.eq_ignore_ascii_case(e)))
}

/// The extensions offered and recognized as video.
pub const VIDEO_EXTENSIONS: [&str; 4] = ["mp4", "mov", "m4v", "webm"];
