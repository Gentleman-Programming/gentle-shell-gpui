//! GStreamer: `filesrc ! decodebin ! videoscale ! videoconvert ! capsfilter !
//! appsink`, BGRA frames no wider than [`MAX_WIDTH`]. Audio streams are left
//! undecoded and unlinked. Looping uses segment seeks: the demuxer is sent
//! back to the start when it reaches the end, while the queues still hold the
//! last frames, so the loop has no gap. A thread per player answers the
//! pipeline's bus (loops, errors) and stops the pipeline when the player goes.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use gst::prelude::*;
use gst::{ClockTime, MessageView, SeekFlags};
use gst_video::prelude::*;

use super::{MAX_WIDTH, PlayOptions, VideoError, VideoFrame};

/// How long [`Player::open`] waits for the first frame to learn whether the
/// file plays; past it the player opens and frames come when they come.
const PREROLL: Duration = Duration::from_secs(3);

pub struct Player {
    pipeline: gst::Pipeline,
    shared: Arc<Shared>,
    ready: async_channel::Receiver<()>,
}

/// What the streaming threads, the bus thread and the window share.
struct Shared {
    frame: Mutex<Option<VideoFrame>>,
    /// The pixels of a frame the window no longer holds, reused for the next.
    spare: Mutex<Vec<u8>>,
    /// The video's display size (square pixels), before any scaling down.
    size: Mutex<Option<(f32, f32)>>,
    options: Mutex<PlayOptions>,
    /// Played to the end without looping; the last frame stays.
    ended: AtomicBool,
}

impl Player {
    pub fn open(path: &Path, options: PlayOptions) -> Result<Self, VideoError> {
        gst::init().map_err(|_| VideoError::Unsupported)?;
        let location = path
            .to_str()
            .ok_or_else(|| VideoError::Open(path.display().to_string()))?;

        // Missing core elements (GStreamer's base plugins) mean no video
        // plays at all, whatever the format.
        let make = |name: &str| {
            gst::ElementFactory::make(name)
                .build()
                .map_err(|_| VideoError::Unsupported)
        };
        let src = gst::ElementFactory::make("filesrc")
            .property("location", location)
            .build()
            .map_err(|_| VideoError::Unsupported)?;
        let decode = make("decodebin")?;
        // Scaling before converting: a 4K frame shrinks while still YUV, and
        // only the smaller one is turned into BGRA.
        let scale = make("videoscale")?;
        let convert = make("videoconvert")?;
        let filter = make("capsfilter")?;
        filter.set_property("caps", bgra_caps(None));
        let sink = gst_app::AppSink::builder()
            .max_buffers(1)
            .drop(true)
            .sync(true)
            .enable_last_sample(false)
            .build();

        let pipeline = gst::Pipeline::new();
        pipeline
            .add_many([&src, &decode, &scale, &convert, &filter, sink.upcast_ref()])
            .map_err(|_| VideoError::Unsupported)?;
        src.link(&decode).map_err(|_| VideoError::Unsupported)?;
        gst::Element::link_many([&scale, &convert, &filter, sink.upcast_ref()])
            .map_err(|_| VideoError::Unsupported)?;

        let shared = Arc::new(Shared {
            frame: Mutex::new(None),
            spare: Mutex::new(Vec::new()),
            size: Mutex::new(None),
            options: Mutex::new(options),
            ended: AtomicBool::new(false),
        });
        let (ready_tx, ready) = async_channel::bounded(1);
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_preroll({
                    let shared = shared.clone();
                    let ready = ready_tx.clone();
                    move |sink| {
                        let sample = sink.pull_preroll().map_err(|_| gst::FlowError::Flushing)?;
                        shared.store(&sample, &ready)
                    }
                })
                .new_sample({
                    let shared = shared.clone();
                    move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Flushing)?;
                        shared.store(&sample, &ready_tx)
                    }
                })
                .build(),
        );

        // Audio stays as the demuxer gives it: no parser, no decoder.
        decode.connect("autoplug-continue", false, |args| {
            let audio = args[2]
                .get::<gst::Caps>()
                .ok()
                .and_then(|caps| caps.structure(0).map(|s| s.name().starts_with("audio/")))
                .unwrap_or(false);
            Some((!audio).to_value())
        });
        let video_in = scale.static_pad("sink").expect("videoscale has a sink pad");
        decode.connect_pad_added({
            let shared = shared.clone();
            let video_in = video_in.clone();
            move |_, pad| {
                let Some(caps) = pad.current_caps() else {
                    return;
                };
                let Some(s) = caps.structure(0) else {
                    return;
                };
                if !s.name().starts_with("video/") || video_in.is_linked() {
                    return;
                }
                if let (Ok(width), Ok(height)) = (s.get::<i32>("width"), s.get::<i32>("height")) {
                    let par = s
                        .get::<gst::Fraction>("pixel-aspect-ratio")
                        .unwrap_or_else(|_| gst::Fraction::new(1, 1));
                    let shown = width as f32 * par.numer() as f32 / par.denom() as f32;
                    *lock(&shared.size) = Some((shown, height as f32));
                    if shown > MAX_WIDTH as f32 {
                        filter.set_property("caps", bgra_caps(Some(MAX_WIDTH)));
                    }
                }
                // A failed link leaves the pad unlinked: `no-more-pads` says so.
                let _ = pad.link(&video_in);
            }
        });
        decode.connect_no_more_pads(move |decode| {
            if !video_in.is_linked() {
                gst::element_error!(decode, gst::StreamError::WrongType, ("no video stream"));
            }
        });

        let bus = pipeline.bus().expect("a pipeline has a bus");
        // A failure here (unreadable file) is also posted on the bus.
        let _ = pipeline.set_state(gst::State::Paused);
        let prerolled = match preroll(&bus) {
            Ok(prerolled) => prerolled,
            Err(err) => {
                let _ = pipeline.set_state(gst::State::Null);
                return Err(err);
            }
        };
        if prerolled {
            seek(
                &pipeline,
                options.speed,
                SeekFlags::FLUSH | SeekFlags::ACCURATE,
                ClockTime::ZERO,
            );
        }

        std::thread::Builder::new()
            .name("video bus".into())
            .spawn({
                let pipeline = pipeline.clone();
                let shared = shared.clone();
                move || watch(pipeline, bus, shared, prerolled)
            })
            .map_err(|err| {
                let _ = pipeline.set_state(gst::State::Null);
                VideoError::Open(err.to_string())
            })?;

        Ok(Self {
            pipeline,
            shared,
            ready,
        })
    }

    pub fn size(&self) -> Option<(f32, f32)> {
        *lock(&self.shared.size)
    }

    pub fn set_playing(&self, playing: bool) {
        let state = if playing {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        // A failure is posted on the bus, where the bus thread reports it.
        let _ = self.pipeline.set_state(state);
    }

    pub fn set_options(&self, options: PlayOptions) {
        let old = std::mem::replace(&mut *lock(&self.shared.options), options);
        let ended = self.shared.ended.load(Ordering::Acquire);
        if ended && options.looping {
            self.shared.ended.store(false, Ordering::Release);
            seek(
                &self.pipeline,
                options.speed,
                SeekFlags::FLUSH | SeekFlags::ACCURATE,
                ClockTime::ZERO,
            );
        } else if !ended && old.speed != options.speed {
            // The rate of a segment is set by a seek: start a new one where
            // the video is, at the new speed.
            let at = self
                .pipeline
                .query_position::<ClockTime>()
                .unwrap_or(ClockTime::ZERO);
            seek(
                &self.pipeline,
                options.speed,
                SeekFlags::FLUSH | SeekFlags::ACCURATE,
                at,
            );
        }
    }

    pub fn frame(&self) -> Option<VideoFrame> {
        lock(&self.shared.frame).clone()
    }

    pub fn ready(&self) -> async_channel::Receiver<()> {
        self.ready.clone()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.ready.close();
        // The bus thread stops the pipeline (off the window's thread) and ends.
        let stop = gst::message::Application::new(gst::Structure::new_empty("stop"));
        let _ = self.pipeline.post_message(stop);
    }
}

impl Shared {
    /// Copy `sample` into the newest frame (rows without padding) and signal.
    fn store(
        &self,
        sample: &gst::Sample,
        ready: &async_channel::Sender<()>,
    ) -> Result<gst::FlowSuccess, gst::FlowError> {
        let (Some(buffer), Some(caps)) = (sample.buffer(), sample.caps()) else {
            return Err(gst::FlowError::Error);
        };
        let info =
            gst_video::VideoInfo::from_caps(caps).map_err(|_| gst::FlowError::NotNegotiated)?;
        let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)
            .map_err(|_| gst::FlowError::Error)?;
        let (width, height) = (frame.width(), frame.height());
        let row = width as usize * 4;
        let stride = frame.plane_stride()[0] as usize;
        let data = frame.plane_data(0).map_err(|_| gst::FlowError::Error)?;

        let mut bgra = std::mem::take(&mut *lock(&self.spare));
        bgra.clear();
        if stride == row {
            bgra.extend_from_slice(&data[..row * height as usize]);
        } else {
            bgra.reserve(row * height as usize);
            for line in data.chunks(stride).take(height as usize) {
                bgra.extend_from_slice(&line[..row]);
            }
        }
        let old = lock(&self.frame).replace(VideoFrame::Pixels {
            width,
            height,
            bgra: Arc::new(bgra),
        });
        if let Some(VideoFrame::Pixels { bgra, .. }) = old
            && let Ok(bgra) = Arc::try_unwrap(bgra)
        {
            *lock(&self.spare) = bgra;
        }
        // Full: a signal is already waiting for the window.
        let _ = ready.try_send(());
        Ok(gst::FlowSuccess::Ok)
    }
}

/// BGRA in square pixels, `width` wide when given (the height follows the
/// aspect ratio).
fn bgra_caps(width: Option<u32>) -> gst::Caps {
    let caps = gst_video::VideoCapsBuilder::new()
        .format(gst_video::VideoFormat::Bgra)
        .pixel_aspect_ratio(gst::Fraction::new(1, 1));
    match width {
        Some(width) => caps.width(width as i32).build(),
        None => caps.build(),
    }
}

/// Wait for the first frame (true), or up to [`PREROLL`] (false), or for the
/// error that stops the file from playing.
fn preroll(bus: &gst::Bus) -> Result<bool, VideoError> {
    let deadline = Instant::now() + PREROLL;
    let mut missing = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(message) = bus.timed_pop_filtered(
            ClockTime::from_mseconds(left.as_millis() as u64),
            &[
                gst::MessageType::AsyncDone,
                gst::MessageType::Error,
                gst::MessageType::Element,
            ],
        ) else {
            return Ok(false);
        };
        match message.view() {
            MessageView::AsyncDone(_) => return Ok(true),
            MessageView::Element(_) => missing.extend(missing_plugin(&message)),
            MessageView::Error(err) => {
                let err = err.error();
                return Err(if !missing.is_empty() {
                    VideoError::Codec(missing.join(", "))
                } else if err.is::<gst::ResourceError>() {
                    VideoError::Open(err.message().to_string())
                } else {
                    VideoError::Codec(err.message().to_string())
                });
            }
            _ => {}
        }
    }
}

/// What a `missing-plugin` message (decodebin's, when no element handles a
/// stream) says is missing: its description, or the caps it couldn't decode.
fn missing_plugin(message: &gst::MessageRef) -> Option<String> {
    let s = message
        .structure()
        .filter(|s| s.has_name("missing-plugin"))?;
    s.get::<String>("name")
        .ok()
        .or_else(|| {
            s.get::<gst::Caps>("detail")
                .ok()
                .map(|caps| caps.to_string())
        })
        .or_else(|| s.get::<String>("detail").ok())
}

/// Start a segment at `from` at `speed`; its end posts `SegmentDone`.
fn seek(pipeline: &gst::Pipeline, speed: f32, flags: SeekFlags, from: ClockTime) -> bool {
    pipeline
        .seek(
            f64::from(speed),
            flags | SeekFlags::SEGMENT,
            gst::SeekType::Set,
            from,
            gst::SeekType::None,
            ClockTime::NONE,
        )
        .is_ok()
}

/// The bus thread: loops, ends and errors, until the player is dropped.
/// `segmented` is whether the first segment seek was already made (after
/// the first frame).
fn watch(pipeline: gst::Pipeline, bus: gst::Bus, shared: Arc<Shared>, mut segmented: bool) {
    for message in bus.iter_timed(ClockTime::NONE) {
        match message.view() {
            MessageView::Application(_) => break,
            MessageView::AsyncDone(_) if !segmented => {
                segmented = true;
                let speed = lock(&shared.options).speed;
                seek(
                    &pipeline,
                    speed,
                    SeekFlags::FLUSH | SeekFlags::ACCURATE,
                    ClockTime::ZERO,
                );
            }
            // The demuxer reached the end; the queues still hold frames, so
            // a seek without flushing continues right after them.
            MessageView::SegmentDone(_) => {
                let options = *lock(&shared.options);
                if !options.looping
                    || !seek(
                        &pipeline,
                        options.speed,
                        SeekFlags::empty(),
                        ClockTime::ZERO,
                    )
                {
                    shared.ended.store(true, Ordering::Release);
                }
            }
            // Only when the file can't do segment seeks: start over flushing.
            MessageView::Eos(_) => {
                let options = *lock(&shared.options);
                if !options.looping
                    || !seek(&pipeline, options.speed, SeekFlags::FLUSH, ClockTime::ZERO)
                {
                    shared.ended.store(true, Ordering::Release);
                }
            }
            MessageView::Error(err) => eprintln!("video: {}", err.error()),
            _ => {}
        }
    }
    let _ = pipeline.set_state(gst::State::Null);
}

/// A lock that outlives a panic on another thread: the data is a frame or
/// plain values, never half-written in a way that matters.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}
