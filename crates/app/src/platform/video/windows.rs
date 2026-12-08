//! Media Foundation backend.
//!
//! Each player owns one thread. That thread joins COM's multithreaded
//! apartment, starts Media Foundation and opens an `IMFSourceReader` on the
//! file with video processing on, so whatever the decoder outputs arrives as
//! 32-bit BGRX. It then reads one frame at a time, scales it down to
//! [`MAX_WIDTH`] when wider, and holds it back until it is due (timestamp ÷
//! speed). Every COM object is created, used and released on that thread;
//! the window only sees reference-counted pixels behind a mutex.
//!
//! Media Foundation's entry points are looked up at run time instead of
//! linked: Windows "N" editions ship without Media Foundation, and a static
//! import of `mfplat.dll` would keep the whole app from starting there. On
//! such a system a video is [`VideoError::Unsupported`]. The interfaces'
//! methods go through their vtables and need no import.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_POINTER, E_UNEXPECTED};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFAttributes, IMFMediaType, IMFSample, IMFSourceReader, MF_E_BUFFERTOOSMALL,
    MF_E_INVALIDMEDIATYPE, MF_E_INVALIDSTREAMNUMBER, MF_E_TOPO_CODEC_NOT_FOUND,
    MF_E_UNSUPPORTED_BYTESTREAM_TYPE, MF_E_UNSUPPORTED_FORMAT, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_SUBTYPE, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_VERSION, MFMediaType_Video,
    MFSTARTUP_LITE, MFVideoArea, MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Variant::VT_I8;
use windows::core::{GUID, HRESULT, HSTRING, Interface, PCWSTR, s, w};

use super::{MAX_WIDTH, PlayOptions, VideoError, VideoFrame};

/// The source reader's first video stream, the only one read.
const VIDEO_STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// How far behind its time a frame may be before the clock restarts at it
/// (a slow decode, the machine waking from sleep) instead of rushing
/// through the backlog.
const LATE: Duration = Duration::from_millis(250);

/// A frame's length when the file doesn't say (100 ns units): 1/30 s.
const FALLBACK_FRAME: i64 = 333_333;

pub struct Player {
    shared: Arc<Shared>,
    size: (u32, u32),
    ready: async_channel::Receiver<()>,
}

impl Player {
    /// Starts the decoder thread and waits for it to open the file, so a
    /// file Media Foundation can't play fails here.
    pub fn open(path: &Path, options: PlayOptions) -> Result<Self, VideoError> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                playing: false,
                options,
                epoch: 0,
                stop: false,
                frame: None,
            }),
            changed: Condvar::new(),
        });
        // One slot: a frame decoded before the window took the last signal
        // doesn't queue a second one.
        let (signal, ready) = async_channel::bounded(1);
        let (opened, open_result) = mpsc::sync_channel(1);
        let path = path.to_path_buf();
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("video-decoder".into())
            .spawn(move || run(&path, &thread_shared, opened, &signal))
            .map_err(|error| VideoError::Open(error.to_string()))?;
        // The thread always answers before it returns; a closed channel
        // means it died, which only a bug can cause.
        let size = open_result.recv().map_err(|_| VideoError::Unsupported)??;
        Ok(Self {
            shared,
            size,
            ready,
        })
    }

    pub fn size(&self) -> Option<(f32, f32)> {
        Some((self.size.0 as f32, self.size.1 as f32))
    }

    pub fn set_playing(&self, playing: bool) {
        self.shared.change(|state| {
            let changed = state.playing != playing;
            state.playing = playing;
            changed
        });
    }

    pub fn set_options(&self, options: PlayOptions) {
        self.shared.change(|state| {
            let changed = state.options != options;
            state.options = options;
            changed
        });
    }

    pub fn frame(&self) -> Option<VideoFrame> {
        self.shared
            .lock()
            .frame
            .as_ref()
            .map(|frame| VideoFrame::Pixels {
                width: frame.width,
                height: frame.height,
                bgra: frame.bgra.clone(),
            })
    }

    pub fn ready(&self) -> async_channel::Receiver<()> {
        self.ready.clone()
    }
}

impl Drop for Player {
    /// Tells the thread to stop and doesn't wait: it may be in the middle of
    /// decoding a frame, and it releases everything it holds on its own.
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.changed.notify_all();
    }
}

/// What the window and the decoder thread share.
struct Shared {
    state: Mutex<State>,
    /// Woken on every change to `state` the thread cares about.
    changed: Condvar,
}

struct State {
    playing: bool,
    options: PlayOptions,
    /// Bumped by every real change to `playing` or `options`, so the thread
    /// notices it, even mid-wait, and restarts its clock.
    epoch: u64,
    /// The player was dropped.
    stop: bool,
    /// The newest decoded frame.
    frame: Option<Pixels>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies `edit`, waking the thread when it reports a change.
    fn change(&self, edit: impl FnOnce(&mut State) -> bool) {
        let mut state = self.lock();
        if edit(&mut state) {
            state.epoch += 1;
            drop(state);
            self.changed.notify_all();
        }
    }
}

struct Pixels {
    width: u32,
    height: u32,
    bgra: Arc<Vec<u8>>,
}

/// The decoder thread: opens the file, reports how that went through
/// `opened`, then plays until the player is dropped or decoding fails (the
/// last frame stays up).
fn run(
    path: &Path,
    shared: &Shared,
    opened: SyncSender<Result<(u32, u32), VideoError>>,
    ready: &async_channel::Sender<()>,
) {
    let Some(api) = api() else {
        let _ = opened.send(Err(VideoError::Unsupported));
        return;
    };
    // Locals drop in reverse order, which is the order these must be
    // released in: the decoder (and every Media Foundation object it holds)
    // first, then Media Foundation, then COM.
    let Some(_com) = Com::enter() else {
        let _ = opened.send(Err(VideoError::Unsupported));
        return;
    };
    let Some(_media_foundation) = MediaFoundation::start(api) else {
        let _ = opened.send(Err(VideoError::Unsupported));
        return;
    };
    let mut decoder = match Decoder::open(api, path) {
        Ok(decoder) => decoder,
        Err(error) => {
            let _ = opened.send(Err(error));
            return;
        }
    };
    let _ = opened.send(Ok(decoder.layout.out));
    drop(opened);
    if let Err(error) = decoder.play(shared, ready) {
        eprintln!(
            "gentle-shell-gpui: video {} stopped: {error}",
            path.display()
        );
    }
}

type Proc = unsafe extern "system" fn() -> isize;
type StartupFn = unsafe extern "system" fn(u32, u32) -> HRESULT;
type ShutdownFn = unsafe extern "system" fn() -> HRESULT;
type CreateAttributesFn = unsafe extern "system" fn(*mut *mut c_void, u32) -> HRESULT;
type CreateMediaTypeFn = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
type CreateSourceReaderFromUrlFn =
    unsafe extern "system" fn(PCWSTR, *mut c_void, *mut *mut c_void) -> HRESULT;

/// The few Media Foundation functions (as opposed to interface methods)
/// the player calls, found at run time.
struct Api {
    startup: StartupFn,
    shutdown: ShutdownFn,
    create_attributes: CreateAttributesFn,
    create_media_type: CreateMediaTypeFn,
    create_source_reader_from_url: CreateSourceReaderFromUrlFn,
}

/// Media Foundation, or None on a system without it. Looked up once.
fn api() -> Option<&'static Api> {
    static API: LazyLock<Option<Api>> = LazyLock::new(Api::load);
    API.as_ref()
}

impl Api {
    fn load() -> Option<Self> {
        // Both libraries stay loaded for the life of the process (they are
        // never freed), which keeps the function pointers below valid.
        // SAFETY: loading system libraries by name from System32 only.
        let (platform, readwrite) = unsafe {
            (
                LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?,
                LoadLibraryExW(w!("mfreadwrite.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?,
            )
        };
        // SAFETY: each pointer is the documented export of that name, cast
        // to its documented signature.
        unsafe {
            Some(Self {
                startup: std::mem::transmute::<Proc, StartupFn>(GetProcAddress(
                    platform,
                    s!("MFStartup"),
                )?),
                shutdown: std::mem::transmute::<Proc, ShutdownFn>(GetProcAddress(
                    platform,
                    s!("MFShutdown"),
                )?),
                create_attributes: std::mem::transmute::<Proc, CreateAttributesFn>(GetProcAddress(
                    platform,
                    s!("MFCreateAttributes"),
                )?),
                create_media_type: std::mem::transmute::<Proc, CreateMediaTypeFn>(GetProcAddress(
                    platform,
                    s!("MFCreateMediaType"),
                )?),
                create_source_reader_from_url: std::mem::transmute::<
                    Proc,
                    CreateSourceReaderFromUrlFn,
                >(GetProcAddress(
                    readwrite,
                    s!("MFCreateSourceReaderFromURL"),
                )?),
            })
        }
    }
}

/// Wraps the interface pointer a `Create…(…, &mut out)` call writes; the
/// one reference it hands over now belongs to the returned value.
fn create<T: Interface>(
    call: impl FnOnce(*mut *mut c_void) -> HRESULT,
) -> windows::core::Result<T> {
    let mut raw = null_mut();
    call(&mut raw).ok()?;
    if raw.is_null() {
        return Err(E_POINTER.into());
    }
    // SAFETY: a non-null pointer to a `T` the call AddRef'd for us.
    Ok(unsafe { T::from_raw(raw) })
}

/// COM on the decoder thread (multithreaded apartment, which Media
/// Foundation's objects are built for), left when dropped.
struct Com;

impl Com {
    fn enter() -> Option<Self> {
        // SAFETY: a fresh thread; balanced by `CoUninitialize` in `drop`.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED | COINIT_DISABLE_OLE1DDE) };
        result.is_ok().then_some(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: matches the successful `CoInitializeEx` on this thread.
        unsafe { CoUninitialize() };
    }
}

/// Media Foundation started for one player. It counts starts and shuts
/// down at the last `MFShutdown`, so players start and stop it
/// independently.
struct MediaFoundation(&'static Api);

impl MediaFoundation {
    fn start(api: &'static Api) -> Option<Self> {
        // SAFETY: balanced by `MFShutdown` in `drop`. Lite: a local file
        // needs no sockets.
        let result = unsafe { (api.startup)(MF_VERSION, MFSTARTUP_LITE) };
        result.is_ok().then_some(Self(api))
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        // SAFETY: matches the successful `MFStartup`; every object made
        // since was released before this (see `run`).
        let _ = unsafe { (self.0.shutdown)() };
    }
}

/// The source reader and what's needed to turn its samples into frames.
struct Decoder {
    reader: IMFSourceReader,
    layout: Layout,
    /// The previous frame's buffer, back from the window once it let go,
    /// reused for the next frame.
    spare: Option<Vec<u8>>,
}

enum Read {
    Frame {
        /// Presentation time, 100 ns units.
        time: i64,
        /// Length, 100 ns units, when the file says.
        duration: Option<i64>,
        pixels: Pixels,
    },
    /// The stream ended.
    End,
    /// No picture this time (a gap in the stream).
    Nothing,
}

impl Decoder {
    fn open(api: &Api, path: &Path) -> Result<Self, VideoError> {
        let open = |error: windows::core::Error| open_error(path, &error);
        let attributes: IMFAttributes =
            create(|out| unsafe { (api.create_attributes)(out, 1) }).map_err(open)?;
        // Video processing: the reader converts the decoder's YUV to RGB32
        // itself (and deinterlaces).
        unsafe { attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }
            .map_err(open)?;
        let url = HSTRING::from(path);
        // SAFETY: `url` and `attributes` outlive the call, which AddRefs
        // what it keeps.
        let reader: IMFSourceReader = create(|out| unsafe {
            (api.create_source_reader_from_url)(PCWSTR(url.as_ptr()), attributes.as_raw(), out)
        })
        .map_err(open)?;

        // Only the first video stream is read: audio isn't even decoded.
        unsafe {
            reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
                .map_err(open)?;
            reader
                .SetStreamSelection(VIDEO_STREAM, true)
                .map_err(|error| match error.code() {
                    MF_E_INVALIDSTREAMNUMBER => VideoError::Codec("no video track".into()),
                    _ => open(error),
                })?;
        }

        let rgb: IMFMediaType =
            create(|out| unsafe { (api.create_media_type)(out) }).map_err(open)?;
        unsafe {
            rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(open)?;
            rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(open)?;
            // Fails when no installed decoder takes this codec (HEVC, VP9
            // or AV1 without their Store extensions).
            reader
                .SetCurrentMediaType(VIDEO_STREAM, None, &rgb)
                .map_err(|error| VideoError::Codec(codec(&reader).unwrap_or(error.message())))?;
        }
        let layout = Layout::of(&reader).map_err(|error| VideoError::Codec(error.message()))?;
        Ok(Self {
            reader,
            layout,
            spare: None,
        })
    }

    /// Shows frames on time until the player is dropped. Shows the first
    /// frame even while paused, so a paused video isn't blank.
    fn play(
        &mut self,
        shared: &Shared,
        ready: &async_channel::Sender<()>,
    ) -> windows::core::Result<()> {
        // The thread's view of `State::epoch`; differs at first so the
        // first pass syncs up.
        let mut epoch = u64::MAX;
        // The wall-clock instant a media time is due at. None restarts the
        // clock at the next frame.
        let mut clock: Option<(Instant, i64)> = None;
        // Where the restarted clock starts, when not now: right after the
        // last frame's own length when looping, so the loop doesn't stutter.
        let mut resume_at: Option<Instant> = None;
        // When the last shown frame was due and its length (100 ns units).
        let mut last: Option<(Instant, i64)> = None;
        let mut previous_time: Option<i64> = None;
        let mut shown = false;
        // Frames read since the start or the last rewind: a stream that ends
        // without any can't loop.
        let mut since_rewind = 0u32;
        // A non-looping video reached its end and holds its last frame.
        let mut ended = false;

        loop {
            let options = {
                let mut state = shared.lock();
                loop {
                    if state.stop {
                        return Ok(());
                    }
                    if state.epoch != epoch {
                        epoch = state.epoch;
                        clock = None;
                        resume_at = None;
                        if ended && state.options.looping {
                            self.rewind()?;
                            since_rewind = 0;
                            ended = false;
                        }
                    }
                    if !ended && (!shown || state.playing) {
                        break state.options;
                    }
                    // Paused or done: park until something changes. No CPU.
                    state = shared
                        .changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };

            let (time, duration, pixels) = match self.read()? {
                Read::Frame {
                    time,
                    duration,
                    pixels,
                } => (time, duration, pixels),
                Read::Nothing => continue,
                Read::End => {
                    if options.looping && since_rewind > 0 {
                        self.rewind()?;
                        since_rewind = 0;
                        clock = None;
                        resume_at = last.map(|(due, length)| due + media(length, options.speed));
                    } else {
                        ended = true;
                    }
                    continue;
                }
            };
            since_rewind += 1;
            let length = duration
                .or(previous_time
                    .map(|previous| time - previous)
                    .filter(|gap| *gap > 0))
                .unwrap_or(FALLBACK_FRAME);
            previous_time = Some(time);

            let now = Instant::now();
            let mut due = match clock {
                Some((at, origin)) => at + media(time - origin, options.speed),
                None => {
                    let at = resume_at.take().unwrap_or(now);
                    clock = Some((at, time));
                    at
                }
            };
            if now > due + LATE {
                clock = Some((now, time));
                due = now;
            }

            let old = {
                let mut state = shared.lock();
                loop {
                    if state.stop {
                        return Ok(());
                    }
                    // A change shows this frame now; the next pass applies it.
                    if state.epoch != epoch {
                        break;
                    }
                    let now = Instant::now();
                    if now >= due {
                        break;
                    }
                    state = shared
                        .changed
                        .wait_timeout(state, due - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                state.frame.replace(pixels)
            };
            let _ = ready.try_send(());
            shown = true;
            last = Some((due, length));
            // The window usually dropped the old frame's pixels once it made
            // its image from them; then they become the next frame's buffer.
            if let Some(old) = old {
                self.spare = Arc::try_unwrap(old.bgra).ok();
            }
        }
    }

    /// Reads the next sample from the video stream.
    fn read(&mut self) -> windows::core::Result<Read> {
        let mut flags = 0u32;
        let mut time = 0i64;
        let mut sample: Option<IMFSample> = None;
        // SAFETY: synchronous read; every out pointer outlives the call.
        unsafe {
            self.reader.ReadSample(
                VIDEO_STREAM,
                0,
                None,
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )?;
        }
        let flags = flags as i32;
        if flags & MF_SOURCE_READERF_ERROR.0 != 0 {
            return Err(E_UNEXPECTED.into());
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 != 0 {
            self.layout = Layout::of(&self.reader)?;
        }
        let Some(sample) = sample else {
            return Ok(if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 != 0 {
                Read::End
            } else {
                Read::Nothing
            });
        };
        let duration = unsafe { sample.GetSampleDuration() }
            .ok()
            .filter(|length| *length > 0);
        Ok(Read::Frame {
            time,
            duration,
            pixels: self.pixels(&sample)?,
        })
    }

    /// The sample's picture as tightly packed, opaque BGRA at the output
    /// size.
    fn pixels(&mut self, sample: &IMFSample) -> windows::core::Result<Pixels> {
        let layout = &self.layout;
        let (width, height) = layout.out;
        let mut bgra = self.spare.take().unwrap_or_default();
        bgra.resize(width as usize * height as usize * 4, 0);
        // A sample with one buffer (the usual case) hands back that buffer
        // itself, not a copy.
        let buffer = unsafe { sample.ConvertToContiguousBuffer()? };
        if let Ok(buffer) = buffer.cast::<IMF2DBuffer>() {
            // A 2D buffer knows its own pitch and where its top row is,
            // whichever way its rows are stored.
            let mut top = null_mut();
            let mut pitch = 0i32;
            unsafe {
                buffer.Lock2D(&mut top, &mut pitch)?;
                // SAFETY: locked until `Unlock2D`; the buffer holds a frame
                // of the type's size, which the crop lies within.
                layout.write(top, pitch as isize, &mut bgra);
                buffer.Unlock2D()?;
            }
        } else {
            let mut data = null_mut();
            let mut length = 0u32;
            unsafe { buffer.Lock(&mut data, None, Some(&mut length))? };
            let stride = layout.stride.unsigned_abs() as usize;
            let fits = length as usize >= stride * layout.rows as usize;
            if fits {
                // Bottom-up rows (negative stride) put the top row last.
                let top = if layout.stride < 0 {
                    unsafe { data.add(stride * (layout.rows as usize - 1)) }
                } else {
                    data
                };
                // SAFETY: locked until `Unlock`, and just checked to hold
                // `rows` rows of `stride` bytes, each at least a row wide.
                unsafe { layout.write(top, layout.stride as isize, &mut bgra) };
            }
            unsafe { buffer.Unlock()? };
            if !fits {
                return Err(MF_E_BUFFERTOOSMALL.into());
            }
        }
        Ok(Pixels {
            width,
            height,
            bgra: Arc::new(bgra),
        })
    }

    /// Back to the start, for the next loop.
    fn rewind(&self) -> windows::core::Result<()> {
        // Position 0 in 100 ns units: a VT_I8 PROPVARIANT, nothing in it to
        // free.
        let mut position = PROPVARIANT::default();
        // SAFETY: setting the tag of a zeroed variant whose value is 0.
        unsafe {
            (*position.Anonymous.Anonymous).vt = VT_I8;
            self.reader.SetCurrentPosition(&GUID::zeroed(), &position)
        }
    }
}

/// Why opening failed: a format or codec Media Foundation can't play, or
/// anything else about the file.
fn open_error(path: &Path, error: &windows::core::Error) -> VideoError {
    match error.code() {
        MF_E_UNSUPPORTED_BYTESTREAM_TYPE
        | MF_E_UNSUPPORTED_FORMAT
        | MF_E_INVALIDMEDIATYPE
        | MF_E_TOPO_CODEC_NOT_FOUND => VideoError::Codec(error.message()),
        _ => VideoError::Open(format!("{}: {}", path.display(), error.message())),
    }
}

/// The video's codec as its FourCC ("HEVC", "VP90", "AV01"), naming what
/// is missing when no decoder takes it.
fn codec(reader: &IMFSourceReader) -> Option<String> {
    let native = unsafe { reader.GetNativeMediaType(VIDEO_STREAM, 0) }.ok()?;
    let subtype = unsafe { native.GetGUID(&MF_MT_SUBTYPE) }.ok()?;
    let code = subtype.data1.to_le_bytes();
    code.iter()
        .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
        .then(|| String::from_utf8_lossy(&code).trim_end().to_owned())
}

/// `length` of media time (100 ns units) at `speed`, in wall-clock time.
fn media(length: i64, speed: f32) -> Duration {
    Duration::from_secs_f64(length.max(0) as f64 / 1e7 / f64::from(speed.clamp(0.25, 2.)))
}

/// The two 32-bit halves Media Foundation packs a size or ratio into.
fn halves(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, packed as u32)
}

/// Where the picture is in the reader's buffers and how it maps to output
/// pixels. Changes only when the stream's type does.
struct Layout {
    /// Bytes from one row to the next for buffers that don't carry their
    /// own pitch; negative when rows are stored bottom-up.
    stride: i32,
    /// Rows in a decoded buffer.
    rows: u32,
    /// The part of the buffer that is picture: x, y, width, height. H.264
    /// 1080p, for one, decodes into 1088 rows.
    crop: [u32; 4],
    /// Output size.
    out: (u32, u32),
    /// Horizontal and vertical resampling, or None to copy as is.
    taps: Option<(Vec<Tap>, Vec<Tap>)>,
}

impl Layout {
    fn of(reader: &IMFSourceReader) -> windows::core::Result<Self> {
        let media_type = unsafe { reader.GetCurrentMediaType(VIDEO_STREAM)? };
        let (width, height) = halves(unsafe { media_type.GetUINT64(&MF_MT_FRAME_SIZE)? });
        if width == 0 || height == 0 {
            return Err(MF_E_INVALIDMEDIATYPE.into());
        }
        let row = width * 4;
        // RGB32 rows are top-down unless the type says otherwise. A stride
        // narrower than a row is nonsense and isn't trusted.
        let stride = match unsafe { media_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) } {
            Ok(stride) if (stride as i32).unsigned_abs() >= row => stride as i32,
            _ => row as i32,
        };
        let crop = aperture(&media_type).map_or([0, 0, width, height], |area| {
            let x = (area.OffsetX.value.max(0) as u32).min(width - 1);
            let y = (area.OffsetY.value.max(0) as u32).min(height - 1);
            [
                x,
                y,
                (area.Area.cx.max(1) as u32).min(width - x),
                (area.Area.cy.max(1) as u32).min(height - y),
            ]
        });
        // Non-square pixels (anamorphic video) widen or narrow the picture.
        let (numerator, denominator) = unsafe { media_type.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO) }
            .map(halves)
            .ok()
            .filter(|&(n, d)| n > 0 && d > 0)
            .unwrap_or((1, 1));
        let shown = (u64::from(crop[2]) * u64::from(numerator) / u64::from(denominator))
            .clamp(1, u64::from(u32::MAX)) as u32;
        let out = if shown > MAX_WIDTH {
            let height = (u64::from(crop[3]) * u64::from(MAX_WIDTH) + u64::from(shown) / 2)
                / u64::from(shown);
            (MAX_WIDTH, height.max(1) as u32)
        } else {
            (shown, crop[3])
        };
        let taps =
            (out != (crop[2], crop[3])).then(|| (taps(crop[2], out.0), taps(crop[3], out.1)));
        Ok(Self {
            stride,
            rows: height,
            crop,
            out,
            taps,
        })
    }

    /// Writes the picture into `out` at the output size.
    ///
    /// # Safety
    /// `top` points at the first byte of a buffer's top row, its rows
    /// `pitch` bytes apart, and the buffer stays readable for the call and
    /// covers `crop`.
    unsafe fn write(&self, top: *const u8, pitch: isize, out: &mut [u8]) {
        let [x, y, width, _] = self.crop;
        let row = |r: u32| {
            // SAFETY: a row of the crop, inside the buffer per the caller.
            unsafe {
                std::slice::from_raw_parts(
                    top.offset((y + r) as isize * pitch + x as isize * 4),
                    width as usize * 4,
                )
            }
        };
        match &self.taps {
            Some((xs, ys)) => resample(row, xs, ys, out),
            None => copy(row, width, out),
        }
    }
}

/// The minimum display aperture: the part of a decoded frame that is
/// picture, when the type says.
fn aperture(media_type: &IMFMediaType) -> Option<MFVideoArea> {
    let mut area = MFVideoArea::default();
    // SAFETY: `MFVideoArea` is plain data; the blob is exactly one.
    let bytes = unsafe {
        std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>())
    };
    unsafe { media_type.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None) }.ok()?;
    Some(area)
}

/// One output pixel's position along an axis: the two source pixels it
/// lies between and the second one's weight, 0–256.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tap {
    a: u32,
    b: u32,
    weight: u32,
}

/// Bilinear taps from `source` pixels to `out` pixels, sampling at pixel
/// centers. Halving (4K to 1920) averages each 2×2 block exactly; much
/// larger reductions skip source pixels, which videos wider than twice
/// [`MAX_WIDTH`] are rare enough to accept.
fn taps(source: u32, out: u32) -> Vec<Tap> {
    let scale = f64::from(source) / f64::from(out);
    let last = f64::from(source - 1);
    (0..out)
        .map(|i| {
            let at = ((f64::from(i) + 0.5) * scale - 0.5).clamp(0., last);
            let a = at.floor() as u32;
            Tap {
                a,
                b: (a + 1).min(source - 1),
                weight: ((at - f64::from(a)) * 256.).round() as u32,
            }
        })
        .collect()
}

/// Resizes BGRX rows into tightly packed BGRA with opaque alpha (RGB32's
/// fourth byte is undefined, often 0). `row(y)` is source row `y`.
fn resample<'a>(row: impl Fn(u32) -> &'a [u8], xs: &[Tap], ys: &[Tap], out: &mut [u8]) {
    for (line, y) in out.chunks_exact_mut(xs.len() * 4).zip(ys) {
        let (upper, lower) = (row(y.a), row(y.b));
        for (pixel, x) in line.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
            let (a, b) = (x.a as usize * 4, x.b as usize * 4);
            for channel in 0..3 {
                let mix = |source: &[u8]| {
                    u32::from(source[a + channel]) * (256 - x.weight)
                        + u32::from(source[b + channel]) * x.weight
                };
                let value = mix(upper) * (256 - y.weight) + mix(lower) * y.weight;
                pixel[channel] = ((value + (1 << 15)) >> 16) as u8;
            }
            pixel[3] = u8::MAX;
        }
    }
}

/// Copies `width`-pixel BGRX rows into tightly packed BGRA with opaque
/// alpha.
fn copy<'a>(row: impl Fn(u32) -> &'a [u8], width: u32, out: &mut [u8]) {
    for (y, line) in out.chunks_exact_mut(width as usize * 4).enumerate() {
        line.copy_from_slice(row(y as u32));
        for pixel in line.as_chunks_mut::<4>().0 {
            pixel[3] = u8::MAX;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `width`×`height` BGRX picture with alpha 0, as RGB32 often has.
    fn picture(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<Vec<u8>> {
        (0..height)
            .map(|y| {
                (0..width)
                    .flat_map(|x| {
                        let [b, g, r] = pixel(x, y);
                        [b, g, r, 0]
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn halving_averages_each_block_and_makes_it_opaque() {
        // 4×2 → 2×1: each output pixel is the mean of a 2×2 block.
        let rows = picture(4, 2, |x, y| {
            let v = (x * 20 + y * 100) as u8;
            [v, v + 1, v + 2]
        });
        let mut out = vec![0; 2 * 4];
        resample(|y| &rows[y as usize], &taps(4, 2), &taps(2, 1), &mut out);
        // Block (0..2, 0..2): (0 + 20 + 100 + 120) / 4 = 60.
        // Block (2..4, 0..2): (40 + 60 + 140 + 160) / 4 = 100.
        assert_eq!(out, [60, 61, 62, 255, 100, 101, 102, 255]);
    }

    #[test]
    fn copy_keeps_pixels_and_drops_row_padding() {
        let rows = picture(2, 2, |x, y| [x as u8, y as u8, 7]);
        let mut out = vec![0; 2 * 2 * 4];
        // Rows handed out wider than the picture, as a padded buffer's are.
        let padded: Vec<Vec<u8>> = rows
            .iter()
            .map(|row| [row.as_slice(), &[9; 8]].concat())
            .collect();
        copy(|y| &padded[y as usize][..8], 2, &mut out);
        assert_eq!(
            out,
            [0, 0, 7, 255, 1, 0, 7, 255, 0, 1, 7, 255, 1, 1, 7, 255]
        );
    }

    #[test]
    fn taps_stay_inside_the_source() {
        for (source, out) in [(3840, 1920), (2560, 1920), (1000, 1920), (1, 5)] {
            for tap in taps(source, out) {
                assert!(tap.a < source && tap.b < source && tap.weight <= 256);
            }
        }
    }
}
