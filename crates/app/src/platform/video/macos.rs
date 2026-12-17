//! AVFoundation playback. An `AVQueuePlayer` plays the file muted (an
//! `AVPlayerLooper` keeps it looping without a gap), each queued item hands
//! its frames to an `AVPlayerItemVideoOutput`, and a thread polls the outputs
//! for new frames. A frame is the decoder's own IOSurface-backed buffer in
//! the biplanar full-range 4:2:0 format GPUI's Metal renderer draws, with the
//! BT.601 matrix its shader converts with.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, msg_send};
use objc2_av_foundation::{
    AVAsset, AVAsynchronousKeyValueLoading, AVError, AVFoundationErrorDomain, AVKeyValueStatus,
    AVMediaTypeVideo, AVPlayerActionAtItemEnd, AVPlayerItem, AVPlayerItemVideoOutput,
    AVPlayerLooper, AVQueuePlayer, AVURLAsset, AVVideoColorPrimaries_ITU_R_709_2,
    AVVideoColorPrimariesKey, AVVideoColorPropertiesKey, AVVideoComposition,
    AVVideoTransferFunction_ITU_R_709_2, AVVideoTransferFunctionKey,
    AVVideoYCbCrMatrix_ITU_R_601_4, AVVideoYCbCrMatrixKey,
};
use objc2_core_foundation::{CFRetained, CFString, CGAffineTransform};
use objc2_core_media::CMTimeFlags;
use objc2_core_video::{
    CVPixelBuffer, kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString, NSURL};

use super::{PlayOptions, VideoError, VideoFrame};

/// How long opening waits for AVFoundation to read the file's header.
const LOAD_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a paused player keeps looking for its first frame.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(5);

/// The slowest poll, once frames stop coming (the end of a video that
/// doesn't loop, a stall).
const IDLE_PERIOD: Duration = Duration::from_millis(250);

/// Polls without a frame before the poller slows to [`IDLE_PERIOD`].
const IDLE_POLLS: u32 = 60;

pub struct Player {
    mtm: MainThreadMarker,
    player: Retained<AVQueuePlayer>,
    asset: Retained<AVURLAsset>,
    /// Turns a rotated recording upright; `None` when it already is.
    composition: Option<Retained<AVVideoComposition>>,
    looper: RefCell<Option<Retained<AVPlayerLooper>>>,
    options: Cell<PlayOptions>,
    size: (f32, f32),
    frame_rate: f32,
    shared: Arc<Shared>,
    ready: async_channel::Receiver<()>,
    poller: Option<JoinHandle<()>>,
}

impl Player {
    /// Reads the file's header on the calling (main) thread: a few
    /// milliseconds for a local file, and errors surface here.
    pub fn open(path: &Path, options: PlayOptions) -> Result<Self, VideoError> {
        let mtm = MainThreadMarker::new().expect("video players open on the main thread");
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        // SAFETY: A file URL and no options.
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
        load(&asset)?;
        // SAFETY: The asset's tracks, duration and playability are loaded, so
        // these read parsed values. The calls replaced by completion-handler
        // versions exist on macOS 11, the app's floor; the replacements
        // don't.
        #[allow(deprecated)]
        let (playable, track) = unsafe {
            (
                asset.isPlayable(),
                asset
                    .tracksWithMediaType(AVMediaTypeVideo.unwrap())
                    .firstObject(),
            )
        };
        let Some(track) = track else {
            return Err(VideoError::Codec(format!(
                "{} has no video",
                file_name(path)
            )));
        };
        if !playable {
            return Err(VideoError::Codec(format!(
                "{} can't be played on this Mac",
                file_name(path)
            )));
        }
        // SAFETY: As above.
        let (natural, transform, frame_rate) = unsafe {
            (
                track.naturalSize(),
                track.preferredTransform(),
                track.nominalFrameRate(),
            )
        };
        let (composition, size) = if is_identity(&transform) {
            (None, (natural.width as f32, natural.height as f32))
        } else {
            // A recording made sideways (phones): a composition applies the
            // track's rotation. As above.
            #[allow(deprecated)]
            let composition =
                unsafe { AVVideoComposition::videoCompositionWithPropertiesOfAsset(&asset) };
            // SAFETY: A plain property read.
            let render = unsafe { composition.renderSize() };
            (
                Some(composition),
                (render.width as f32, render.height as f32),
            )
        };
        if size.0 < 1. || size.1 < 1. {
            return Err(VideoError::Codec(format!(
                "{} has no picture",
                file_name(path)
            )));
        }

        // SAFETY: The player is created and configured on the main thread;
        // muted, it never touches audio output, and a backdrop must not keep
        // the display awake.
        let player = unsafe {
            let player = AVQueuePlayer::new(mtm);
            player.setMuted(true);
            player.setPreventsDisplaySleepDuringVideoPlayback(false);
            player.setActionAtItemEnd(AVPlayerActionAtItemEnd::Pause);
            player
        };

        let shared = Arc::new(Shared {
            outputs: Mutex::new((0, Vec::new())),
            frame: Mutex::new(None),
            playing: AtomicBool::new(false),
            want: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            period_us: AtomicU64::new(period(frame_rate, options.speed).as_micros() as u64),
        });
        let (sender, ready) = async_channel::bounded(1);
        let poller = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("video-frames".into())
                .spawn(move || poll(&shared, &sender))
                .map_err(|e| VideoError::Open(e.to_string()))?
        };

        let this = Self {
            mtm,
            player,
            asset,
            composition,
            looper: Default::default(),
            options: Cell::new(options),
            size,
            frame_rate,
            shared,
            ready,
            poller: Some(poller),
        };
        this.queue(options.looping);
        Ok(this)
    }

    pub fn size(&self) -> Option<(f32, f32)> {
        Some(self.size)
    }

    pub fn set_playing(&self, playing: bool) {
        if self.shared.playing.swap(playing, Ordering::AcqRel) == playing {
            return;
        }
        // SAFETY: Main-thread calls on the player this type owns.
        unsafe {
            if playing {
                self.player.setRate(self.options.get().speed);
            } else {
                self.player.pause();
            }
        }
        self.wake();
    }

    pub fn set_options(&self, options: PlayOptions) {
        let old = self.options.replace(options);
        if old == options {
            return;
        }
        self.shared.period_us.store(
            period(self.frame_rate, options.speed).as_micros() as u64,
            Ordering::Relaxed,
        );
        if old.looping != options.looping {
            self.queue(options.looping);
        } else if self.shared.playing.load(Ordering::Acquire) {
            // SAFETY: A main-thread call on the player this type owns.
            unsafe { self.player.setRate(options.speed) };
        }
        self.wake();
    }

    pub fn frame(&self) -> Option<VideoFrame> {
        let frame = self.shared.frame.lock().ok()?;
        frame
            .as_ref()
            .map(|buffer| VideoFrame::Surface(buffer.0.clone()))
    }

    pub fn ready(&self) -> async_channel::Receiver<()> {
        self.ready.clone()
    }

    /// Fill the player's queue from the start: replicas an `AVPlayerLooper`
    /// cycles through, or one item that holds its last frame (also when the
    /// looper can't loop this file). Each item gets its own output (an
    /// output belongs to one item).
    fn queue(&self, looping: bool) {
        let mtm = self.mtm;
        // SAFETY: Main-thread calls on the player, looper and items this type
        // owns; the template item is fresh and in no player. The asset's
        // duration is loaded, so the looper makes its replicas right away.
        let items: Vec<Retained<AVPlayerItem>> = unsafe {
            self.player.pause();
            if let Some(looper) = self.looper.take() {
                looper.disableLooping();
            }
            self.player.removeAllItems();
            let item = AVPlayerItem::playerItemWithAsset(&self.asset, mtm);
            item.setVideoComposition(self.composition.as_deref());
            let replicas = looping
                .then(|| AVPlayerLooper::playerLooperWithPlayer_templateItem(&self.player, &item))
                .map(|looper| (looper.loopingPlayerItems(mtm).to_vec(), looper))
                .filter(|(replicas, _)| !replicas.is_empty());
            match replicas {
                Some((replicas, looper)) => {
                    self.looper.replace(Some(looper));
                    replicas
                }
                None => {
                    self.player.removeAllItems();
                    self.player.insertItem_afterItem(&item, None);
                    vec![item]
                }
            }
        };
        let outputs = items
            .iter()
            .map(|item| {
                let output = output();
                // SAFETY: A fresh output added to an item of this player.
                unsafe { item.addOutput(&output) };
                output
            })
            .collect();
        if let Ok(mut current) = self.shared.outputs.lock() {
            *current = (current.0 + 1, outputs);
        }
        if self.shared.playing.load(Ordering::Acquire) {
            // SAFETY: A main-thread call on the player this type owns.
            unsafe { self.player.setRate(self.options.get().speed) };
        }
        self.shared.want.store(true, Ordering::Release);
        self.wake();
    }

    fn wake(&self) {
        if let Some(poller) = &self.poller {
            poller.thread().unpark();
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: Main-thread calls on the player and looper this type owns.
        unsafe {
            self.player.pause();
            if let Some(looper) = self.looper.take() {
                looper.disableLooping();
            }
            self.player.removeAllItems();
        }
        self.shared.stop.store(true, Ordering::Release);
        if let Some(poller) = self.poller.take() {
            poller.thread().unpark();
            let _ = poller.join();
        }
    }
}

/// What the main thread and the polling thread share.
struct Shared {
    /// The outputs of the queued items, with a generation that changes when
    /// the queue is rebuilt.
    outputs: Mutex<(u64, Vec<Retained<AVPlayerItemVideoOutput>>)>,
    frame: Mutex<Option<Buffer>>,
    playing: AtomicBool,
    /// Look for a frame even while paused: the first one, or the first after
    /// the queue was rebuilt.
    want: AtomicBool,
    stop: AtomicBool,
    period_us: AtomicU64,
}

/// A decoded frame, handed from the polling thread to the main thread.
struct Buffer(CFRetained<CVPixelBuffer>);

// SAFETY: CoreVideo buffers are reference counted atomically, and nothing
// writes to a buffer once the decoder hands it out.
unsafe impl Send for Buffer {}

/// The polling thread: while playing (or looking for a first frame), ask
/// the outputs for a new frame about twice per video frame; signal `ready`
/// once per new frame, coalesced by the channel's single slot.
fn poll(shared: &Shared, ready: &async_channel::Sender<()>) {
    let mut generation = u64::MAX;
    // Each output's item time at the last poll.
    let mut times: Vec<f64> = Vec::new();
    let mut idle = 0u32;
    let mut wanted_since: Option<Instant> = None;
    while !shared.stop.load(Ordering::Acquire) {
        let playing = shared.playing.load(Ordering::Acquire);
        let want = shared.want.load(Ordering::Acquire);
        if !playing && !want {
            wanted_since = None;
            thread::park();
            continue;
        }
        let found = autoreleasepool(|_| {
            let Ok(outputs) = shared.outputs.lock() else {
                return None;
            };
            if outputs.0 != generation {
                generation = outputs.0;
                times = vec![f64::NEG_INFINITY; outputs.1.len()];
            }
            newest(&outputs.1, &mut times, playing)
        });
        match found {
            Some(buffer) => {
                idle = 0;
                wanted_since = None;
                shared.want.store(false, Ordering::Release);
                if let Ok(mut frame) = shared.frame.lock() {
                    *frame = Some(buffer);
                }
                if ready.try_send(()).is_err() && ready.is_closed() {
                    return;
                }
            }
            None => {
                idle = idle.saturating_add(1);
                if want && !playing {
                    let since = *wanted_since.get_or_insert_with(Instant::now);
                    if since.elapsed() > FIRST_FRAME_TIMEOUT {
                        shared.want.store(false, Ordering::Release);
                    }
                }
            }
        }
        let period = if idle > IDLE_POLLS {
            IDLE_PERIOD
        } else {
            Duration::from_micros(shared.period_us.load(Ordering::Relaxed))
        };
        thread::park_timeout(period);
    }
}

/// The newest frame any output has. While playing, only an output whose item
/// time moves forward counts: the looper's waiting replicas decode their
/// first frame early, and their time stands still until their turn.
fn newest(
    outputs: &[Retained<AVPlayerItemVideoOutput>],
    times: &mut [f64],
    playing: bool,
) -> Option<Buffer> {
    // SAFETY: A plain clock read.
    let now = unsafe { mach_absolute_time() } as i64;
    let mut found = None;
    for (output, last) in outputs.iter().zip(times.iter_mut()) {
        // SAFETY: Item outputs are made to be polled from a thread other than
        // the player's (a display link's); the time comes from the output.
        unsafe {
            let time = output.itemTimeForMachAbsoluteTime(now);
            if !time.flags.contains(CMTimeFlags::Valid) {
                continue;
            }
            let seconds = time.seconds();
            let moving = seconds > *last;
            *last = seconds;
            if found.is_some() || (playing && !moving) || !output.hasNewPixelBufferForItemTime(time)
            {
                continue;
            }
            if let Some(buffer) =
                output.copyPixelBufferForItemTime_itemTimeForDisplay(time, ptr::null_mut())
            {
                found = Some(Buffer(core_video(buffer)));
            }
        }
    }
    found
}

/// The same buffer as a CoreFoundation reference, the type GPUI takes.
fn core_video(buffer: Retained<CVPixelBuffer>) -> CFRetained<CVPixelBuffer> {
    let raw = Retained::into_raw(buffer);
    // SAFETY: `into_raw` hands over the +1 reference `Retained` held, and the
    // pointer came from a `Retained`, so it isn't null.
    unsafe { CFRetained::from_raw(NonNull::new_unchecked(raw)) }
}

/// An output asking for frames GPUI draws as they are: IOSurface-backed,
/// Metal-compatible, full-range biplanar 4:2:0, Rec. 709 primaries and
/// transfer with the BT.601 matrix GPUI's surface shader assumes (the
/// decoder converts other sources to that).
fn output() -> Retained<AVPlayerItemVideoOutput> {
    // SAFETY: The AVFoundation constants are present on every supported
    // macOS; the CoreVideo keys are CFStrings, toll-free bridged to NSString.
    unsafe {
        let color = NSDictionary::<NSString, AnyObject>::from_slices(
            &[
                AVVideoColorPrimariesKey.unwrap(),
                AVVideoTransferFunctionKey.unwrap(),
                AVVideoYCbCrMatrixKey.unwrap(),
            ],
            &[
                as_object(AVVideoColorPrimaries_ITU_R_709_2.unwrap()),
                as_object(AVVideoTransferFunction_ITU_R_709_2.unwrap()),
                as_object(AVVideoYCbCrMatrix_ITU_R_601_4.unwrap()),
            ],
        );
        let format = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
        let surface = NSDictionary::<NSString, AnyObject>::new();
        let metal = NSNumber::new_bool(true);
        let settings = NSDictionary::<NSString, AnyObject>::from_slices(
            &[
                ns_string(kCVPixelBufferPixelFormatTypeKey),
                ns_string(kCVPixelBufferIOSurfacePropertiesKey),
                ns_string(kCVPixelBufferMetalCompatibilityKey),
                AVVideoColorPropertiesKey.unwrap(),
            ],
            &[
                as_object(&*format),
                as_object(&*surface),
                as_object(&*metal),
                as_object(&*color),
            ],
        );
        AVPlayerItemVideoOutput::initWithOutputSettings(
            AVPlayerItemVideoOutput::alloc(),
            Some(&settings),
        )
    }
}

fn ns_string(string: &CFString) -> &NSString {
    // SAFETY: CFString and NSString are toll-free bridged.
    unsafe { &*(string as *const CFString).cast::<NSString>() }
}

fn as_object<T: objc2::Message>(object: &T) -> &AnyObject {
    // SAFETY: Every Objective-C object is an `AnyObject`.
    unsafe { &*(object as *const T).cast::<AnyObject>() }
}

/// Waits for AVFoundation to read the asset's tracks, duration and
/// playability. Fails like the file does: unreadable (`Open`) or not a
/// format AVFoundation decodes (`Codec`).
fn load(asset: &AVAsset) -> Result<(), VideoError> {
    let keys = ["tracks", "duration", "playable"].map(NSString::from_str);
    let (sender, receiver) = mpsc::sync_channel(1);
    let handler = RcBlock::new(move || {
        let _ = sender.send(());
    });
    // SAFETY: Property names of AVAsset; the handler outlives the call
    // (AVFoundation copies it).
    unsafe {
        asset.loadValuesAsynchronouslyForKeys_completionHandler(
            &NSArray::from_retained_slice(&keys),
            Some(&handler),
        );
    }
    receiver
        .recv_timeout(LOAD_TIMEOUT)
        .map_err(|_| VideoError::Open("the file took too long to read".into()))?;
    for key in &keys {
        let mut error: Option<Retained<NSError>> = None;
        // SAFETY: `statusOfValueForKey:error:` takes a key and an error out
        // pointer and returns an `AVKeyValueStatus`.
        let status: AVKeyValueStatus =
            unsafe { msg_send![asset, statusOfValueForKey: &**key, error: &mut error] };
        if status == AVKeyValueStatus::Failed {
            return Err(error.map_or_else(
                || VideoError::Open("the file can't be read".into()),
                |error| video_error(&error),
            ));
        }
    }
    Ok(())
}

fn video_error(error: &NSError) -> VideoError {
    let text = error.localizedDescription().to_string();
    // SAFETY: A constant present on every supported macOS.
    let domain = unsafe { AVFoundationErrorDomain };
    let codec = domain.is_some_and(|domain| *error.domain() == *domain)
        && [
            AVError::DecodeFailed,
            AVError::DecoderNotFound,
            AVError::DecoderTemporarilyUnavailable,
            AVError::FailedToParse,
            AVError::FileFormatNotRecognized,
            AVError::FormatUnsupported,
            AVError::OperationNotSupportedForAsset,
        ]
        .contains(&AVError(error.code()));
    if codec {
        VideoError::Codec(text)
    } else {
        VideoError::Open(text)
    }
}

fn is_identity(t: &CGAffineTransform) -> bool {
    (t.a, t.b, t.c, t.d, t.tx, t.ty) == (1., 0., 0., 1., 0., 0.)
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// How often to poll: twice per frame at this speed, 120 Hz at most and
/// 30 Hz at least.
fn period(frame_rate: f32, speed: f32) -> Duration {
    let frame_rate = if frame_rate > 0. { frame_rate } else { 30. };
    let per_second = (2. * frame_rate * speed.max(0.01)).clamp(30., 120.);
    Duration::from_secs_f32(1. / per_second)
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::process::Command;

    use objc2_av_foundation::{
        AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor, AVFileTypeMPEG4,
        AVVideoCodecKey, AVVideoCodecTypeH264, AVVideoHeightKey, AVVideoWidthKey,
    };
    use objc2_core_media::CMTime;
    use objc2_core_video::{
        CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
        CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
        CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
        kCVImageBufferYCbCrMatrix_ITU_R_601_4, kCVImageBufferYCbCrMatrixKey,
        kCVPixelFormatType_32BGRA, kCVReturnSuccess,
    };

    use super::super::VideoPlayer;
    use super::*;

    // AVPlayer only comes alive on the process's main thread (its setup
    // waits on the main queue), and libtest keeps that thread for itself. So
    // a test writes a sample video, then runs this test binary again with
    // `SCENARIO` set; before libtest starts, `run_scenario` plays the video
    // on the main thread, spinning its run loop as the app's would, and
    // exits with the result.

    const SCENARIO: &str = "GSD_VIDEO_SCENARIO";

    #[used]
    #[unsafe(link_section = "__DATA,__mod_init_func")]
    static RUN_SCENARIO: extern "C" fn() = run_scenario;

    extern "C" fn run_scenario() {
        let Some(scenario) = std::env::var_os(SCENARIO) else {
            return;
        };
        let scenario = scenario.to_string_lossy().into_owned();
        let (name, path) = scenario.split_once('\n').expect("a scenario and a path");
        let path = Path::new(path);
        let passed = std::panic::catch_unwind(|| match name {
            "loop" => plays_and_loops(path),
            "rotated" => turns_upright(path),
            "codec" => refuses(path),
            _ => panic!("no scenario {name}"),
        })
        .is_ok();
        std::process::exit(if passed { 0 } else { 1 });
    }

    /// Runs `scenario` on `path` in a fresh process's main thread.
    fn run(scenario: &str, path: &Path) {
        let output = Command::new(std::env::current_exe().unwrap())
            .env(SCENARIO, format!("{scenario}\n{}", path.display()))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{scenario}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn plays_and_loops(path: &Path) {
        let player = VideoPlayer::open(path, PlayOptions::default()).unwrap();
        assert_eq!(player.size(), Some((64., 48.)));

        // Paused, the player still shows its first frame.
        let first =
            next_frame(&player, Duration::from_secs(5)).expect("a first frame while paused");
        assert_eq!(
            (
                CVPixelBufferGetWidth(&first),
                CVPixelBufferGetHeight(&first)
            ),
            (64, 48)
        );
        assert_eq!(
            CVPixelBufferGetPixelFormatType(&first),
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        );
        // The matrix GPUI's shader converts with, whatever the file used.
        // SAFETY: CoreVideo's constant keys; no mode wanted.
        let (matrix, bt601) = unsafe {
            (
                first.attachment(kCVImageBufferYCbCrMatrixKey, ptr::null_mut()),
                kCVImageBufferYCbCrMatrix_ITU_R_601_4.to_string(),
            )
        };
        assert_eq!(
            matrix.and_then(|m| m.downcast_ref::<CFString>().map(ToString::to_string)),
            Some(bt601)
        );
        assert!(
            next_frame(&player, Duration::from_millis(300)).is_none(),
            "paused, nothing new"
        );

        // The one-second clip at double speed takes half a second through:
        // frames still coming well after that mean it loops. (Only that
        // they come, not how many: a virtual machine without the hardware
        // scaler decodes far fewer per second.)
        player.set_options(PlayOptions {
            speed: 2.,
            looping: true,
        });
        player.set_playing(true);
        std::thread::sleep(Duration::from_millis(1200));
        let frames = count_frames(&player, Duration::from_millis(800));
        assert!(frames > 0, "no frames after the first pass: it didn't loop");

        // Without looping it plays once from the start, then holds the last
        // frame: frames stop coming.
        player.set_options(PlayOptions {
            speed: 2.,
            looping: false,
        });
        let start = Instant::now();
        let mut frames = 0;
        while next_frame(&player, Duration::from_millis(700)).is_some() {
            frames += 1;
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "still playing after {:?}: it loops",
                start.elapsed()
            );
        }
        assert!(frames > 0, "it plays once from the start");
        assert!(player.frame().is_some(), "the last frame stays");

        // Paused, nothing more comes.
        player.set_playing(false);
        assert!(
            next_frame(&player, Duration::from_millis(300)).is_none(),
            "paused, nothing new"
        );
    }

    fn turns_upright(path: &Path) {
        let player = VideoPlayer::open(path, PlayOptions::default()).unwrap();
        assert_eq!(player.size(), Some((48., 64.)));
        let frame = next_frame(&player, Duration::from_secs(5)).expect("a first frame");
        assert_eq!(
            (
                CVPixelBufferGetWidth(&frame),
                CVPixelBufferGetHeight(&frame)
            ),
            (48, 64)
        );
    }

    fn refuses(path: &Path) {
        let error = VideoPlayer::open(path, PlayOptions::default()).err();
        assert!(matches!(error, Some(VideoError::Codec(_))), "{error:?}");
    }

    /// Spins the main run loop until the next `ready` signal, then returns
    /// the frame.
    fn next_frame(player: &VideoPlayer, timeout: Duration) -> Option<CFRetained<CVPixelBuffer>> {
        let ready = player.ready();
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            // SAFETY: On the main thread, in the default mode, for 5 ms.
            unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.005, 0) };
            if ready.try_recv().is_ok() {
                return match player.frame()? {
                    VideoFrame::Surface(buffer) => Some(buffer),
                    VideoFrame::Pixels { .. } => None,
                };
            }
        }
        None
    }

    fn count_frames(player: &VideoPlayer, span: Duration) -> usize {
        let start = Instant::now();
        let mut frames = 0;
        while start.elapsed() < span {
            if next_frame(player, span.saturating_sub(start.elapsed())).is_some() {
                frames += 1;
            }
        }
        frames
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopDefaultMode: &'static CFString;
        fn CFRunLoopRunInMode(
            mode: &CFString,
            seconds: f64,
            return_after_source_handled: u8,
        ) -> i32;
    }

    /// A fresh directory for one test's files.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsd-video-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Writes an H.264 MP4 of `frames` frames at 30 fps, each a different
    /// shade, stored with `transform` as the track's rotation.
    fn write_sample(
        path: &Path,
        width: usize,
        height: usize,
        frames: i64,
        transform: CGAffineTransform,
    ) {
        // SAFETY: Plain AVFoundation and CoreVideo calls on objects made here,
        // with settings dictionaries of the documented types.
        unsafe {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            let writer =
                AVAssetWriter::assetWriterWithURL_fileType_error(&url, AVFileTypeMPEG4.unwrap())
                    .unwrap();
            let width_number = NSNumber::new_usize(width);
            let height_number = NSNumber::new_usize(height);
            let settings = NSDictionary::<NSString, AnyObject>::from_slices(
                &[
                    AVVideoCodecKey.unwrap(),
                    AVVideoWidthKey.unwrap(),
                    AVVideoHeightKey.unwrap(),
                ],
                &[
                    as_object(AVVideoCodecTypeH264.unwrap()),
                    as_object(&*width_number),
                    as_object(&*height_number),
                ],
            );
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                AVMediaTypeVideo.unwrap(),
                Some(&settings),
            );
            input.setTransform(transform);
            let adaptor =
                AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                    &input, None,
                );
            writer.addInput(&input);
            assert!(writer.startWriting(), "{:?}", writer.error());
            writer.startSessionAtSourceTime(CMTime::new(0, 30));
            for index in 0..frames {
                let mut buffer = ptr::null_mut();
                let status = CVPixelBufferCreate(
                    None,
                    width,
                    height,
                    kCVPixelFormatType_32BGRA,
                    None,
                    NonNull::from(&mut buffer),
                );
                assert_eq!(status, kCVReturnSuccess);
                let buffer = CFRetained::from_raw(NonNull::new(buffer).unwrap());
                CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
                let row = CVPixelBufferGetBytesPerRow(&buffer);
                let shade = (index * 255 / frames.max(1)) as u8;
                std::slice::from_raw_parts_mut(
                    CVPixelBufferGetBaseAddress(&buffer).cast::<u8>(),
                    row * height,
                )
                .fill(shade);
                CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
                while !input.isReadyForMoreMediaData() {
                    thread::sleep(Duration::from_millis(5));
                }
                assert!(
                    adaptor.appendPixelBuffer_withPresentationTime(&buffer, CMTime::new(index, 30))
                );
            }
            input.markAsFinished();
            let (sender, receiver) = mpsc::sync_channel(1);
            writer.finishWritingWithCompletionHandler(&RcBlock::new(move || {
                let _ = sender.send(());
            }));
            receiver.recv_timeout(LOAD_TIMEOUT).unwrap();
            assert!(writer.error().is_none(), "{:?}", writer.error());
        }
    }

    const UPRIGHT: CGAffineTransform = CGAffineTransform {
        a: 1.,
        b: 0.,
        c: 0.,
        d: 1.,
        tx: 0.,
        ty: 0.,
    };

    #[test]
    fn plays_paused_looping_and_once_as_surfaces_gpui_draws() {
        let dir = scratch("loop");
        let path = dir.join("clip.mp4");
        write_sample(&path, 64, 48, 30, UPRIGHT);
        run("loop", &path);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_sideways_recording_plays_upright() {
        let dir = scratch("rotated");
        let path = dir.join("clip.mp4");
        let quarter_turn = CGAffineTransform {
            a: 0.,
            b: 1.,
            c: -1.,
            d: 0.,
            tx: 48.,
            ty: 0.,
        };
        write_sample(&path, 64, 48, 10, quarter_turn);
        run("rotated", &path);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_avfoundation_cannot_decode_is_a_codec_error() {
        let dir = scratch("codec");
        let path = dir.join("clip.webm");
        // An EBML header (WebM's), then nothing AVFoundation can parse.
        std::fs::write(
            &path,
            [
                0x1a, 0x45, 0xdf, 0xa3, 0x9f, 0x42, 0x86, 0x81, 0x01, 0, 0, 0, 0,
            ],
        )
        .unwrap();
        run("codec", &path);
        let _ = std::fs::remove_dir_all(dir);
    }
}
