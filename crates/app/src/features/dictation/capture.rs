//! The microphone, through cpal: the system's default input device at its
//! own rate, sample format and channels, on a thread of its own (the stream
//! lives and ends there, so nothing here asks whether a platform's stream
//! may cross threads). Each block it hears is folded to mono, resampled to
//! 16 kHz and metered (`gentle_core::dictation`) as it arrives, and kept up
//! to the server's limit ([`MAX_AUDIO_SAMPLES`]); whoever opened it reads
//! how it stands, the levels for the voice wave, and finally the samples.

use std::sync::{Arc, Mutex, MutexGuard, mpsc};

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use gentle_core::dictation::{LevelMeter, Resampler, downmix};
use pi_rpc::remote::dictation::{MAX_AUDIO_SAMPLES, SAMPLE_RATE};

/// The level is measured over windows this long: 40 ms at 16 kHz.
const LEVEL_WINDOW: usize = SAMPLE_RATE * 40 / 1000;

/// How many levels are kept: as many as the voice wave shows, its middle
/// bar the newest and each step out one older (`wave_bars`).
const LEVELS_KEPT: usize = super::bubble::BARS / 2 + 1;

/// Why the microphone isn't recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MicError {
    /// The system has no input device (or its audio service isn't there).
    NoDevice,
    /// The system refused it (the microphone's privacy setting).
    Denied,
    /// It failed otherwise, and said why.
    Failed(String),
    /// It records in a sample format the app can't read (its name).
    Unsupported(String),
}

impl MicError {
    fn from_cpal(error: &cpal::Error) -> Self {
        match error.kind() {
            cpal::ErrorKind::PermissionDenied => Self::Denied,
            cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::HostUnavailable => {
                Self::NoDevice
            }
            _ => Self::Failed(error.to_string()),
        }
    }
}

/// How the microphone stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MicState {
    /// Its stream is being built.
    Opening,
    /// It is hearing.
    Live,
    /// It stopped, or never started, and why.
    Failed(MicError),
}

/// What the microphone heard so far, shared between its thread and the app.
struct Heard {
    state: MicState,
    /// 16 kHz mono, at most [`MAX_AUDIO_SAMPLES`].
    samples: Vec<f32>,
    /// The limit was reached: nothing more is kept.
    full: bool,
    /// Taken: what arrives afterwards is dropped.
    closed: bool,
    channels: usize,
    resampler: Resampler,
    meter: LevelMeter,
    /// One block folded to mono (kept to reuse its memory).
    mono: Vec<f32>,
}

impl Heard {
    fn new() -> Self {
        Self {
            state: MicState::Opening,
            samples: Vec::new(),
            full: false,
            closed: false,
            channels: 1,
            resampler: Resampler::new(SAMPLE_RATE as u32, SAMPLE_RATE as u32),
            meter: LevelMeter::new(LEVEL_WINDOW, LEVELS_KEPT),
            mono: Vec::new(),
        }
    }

    /// The device's format is known: `channels` per frame at `rate` Hz.
    fn format(&mut self, channels: usize, rate: u32) {
        self.channels = channels.max(1);
        self.resampler = Resampler::new(rate, SAMPLE_RATE as u32);
    }

    /// Take a block of interleaved samples: folded to mono, resampled,
    /// metered and kept, up to the limit.
    fn hear(&mut self, interleaved: &[f32]) {
        if self.closed || self.full {
            return;
        }
        let Self {
            samples,
            resampler,
            meter,
            mono,
            channels,
            ..
        } = self;
        mono.clear();
        downmix(interleaved, *channels, mono);
        let before = samples.len();
        resampler.push(mono, samples);
        if samples.len() >= MAX_AUDIO_SAMPLES {
            samples.truncate(MAX_AUDIO_SAMPLES);
            self.full = true;
        }
        meter.push(&samples[before.min(samples.len())..]);
    }

    /// The stream failed: unless it was already taken, the take fails.
    fn fail(&mut self, error: MicError) {
        if !self.closed {
            self.state = MicState::Failed(error);
        }
    }
}

/// Reads the levels while the microphone is on, from anywhere (the voice
/// wave draws on a layer of its own).
#[derive(Clone)]
pub struct Levels(Arc<Mutex<Heard>>);

impl Levels {
    /// The last levels, oldest first, each from 0 to 1.
    pub fn levels(&self) -> Vec<f32> {
        lock(&self.0).meter.levels()
    }
}

/// A poisoned lock still holds what was heard: a panic in the audio
/// callback mustn't take the take with it.
fn lock(heard: &Mutex<Heard>) -> MutexGuard<'_, Heard> {
    heard
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The microphone, open until it is finished or dropped.
pub struct Mic {
    heard: Arc<Mutex<Heard>>,
    /// Dropping it ends the stream's thread.
    _stop: Option<mpsc::Sender<()>>,
}

impl Mic {
    /// Open the default input device; how it went shows in [`Self::state`].
    pub fn open() -> Self {
        let heard = Arc::new(Mutex::new(Heard::new()));
        let (stop, stopped) = mpsc::channel::<()>();
        let shared = heard.clone();
        let spawned = std::thread::Builder::new()
            .name("dictation-mic".into())
            .spawn(move || run(shared, stopped));
        if let Err(error) = spawned {
            lock(&heard).fail(MicError::Failed(error.to_string()));
        }
        Self {
            heard,
            _stop: Some(stop),
        }
    }

    /// A microphone that heard `samples` (16 kHz mono) and is live, for
    /// tests: no device, no thread.
    #[cfg(test)]
    pub fn heard(samples: Vec<f32>) -> Self {
        let mut heard = Heard::new();
        heard.state = MicState::Live;
        heard.hear(&samples);
        Self {
            heard: Arc::new(Mutex::new(heard)),
            _stop: None,
        }
    }

    /// What fails this microphone's stream as a device error would, for
    /// tests of a take whose microphone fails while it records.
    #[cfg(all(test, unix))]
    pub fn failer(&self) -> impl Fn(MicError) + use<> {
        let heard = self.heard.clone();
        move |error| lock(&heard).fail(error)
    }

    pub fn state(&self) -> MicState {
        lock(&self.heard).state.clone()
    }

    /// The limit was reached: time to stop.
    pub fn full(&self) -> bool {
        lock(&self.heard).full
    }

    pub fn levels(&self) -> Levels {
        Levels(self.heard.clone())
    }

    /// Stop and take what it heard, 16 kHz mono; one that failed gives
    /// its failure instead (looked at under the same lock).
    pub fn finish(self) -> Result<Vec<f32>, MicError> {
        let mut heard = lock(&self.heard);
        heard.closed = true;
        if let MicState::Failed(error) = &heard.state {
            return Err(error.clone());
        }
        Ok(std::mem::take(&mut heard.samples))
    }
}

/// The stream's thread: build it on the default input device, play it, and
/// keep it until the [`Mic`] stops (or goes). A take cancelled while the
/// stream was built never plays it.
fn run(heard: Arc<Mutex<Heard>>, stopped: mpsc::Receiver<()>) {
    let stream = match open_stream(&heard) {
        Ok(stream) => stream,
        Err(error) => {
            lock(&heard).fail(error);
            return;
        }
    };
    if matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Disconnected)) {
        return;
    }
    if let Err(error) = stream.play() {
        lock(&heard).fail(MicError::from_cpal(&error));
        return;
    }
    {
        let mut heard = lock(&heard);
        if heard.state == MicState::Opening {
            heard.state = MicState::Live;
        }
    }
    // Nothing is ever sent: it returns once the sender is dropped.
    let _ = stopped.recv();
    drop(stream);
}

/// The input stream of the default device, built but not playing yet.
fn open_stream(heard: &Arc<Mutex<Heard>>) -> Result<cpal::Stream, MicError> {
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or(MicError::NoDevice)?;
    let supported = device
        .default_input_config()
        .map_err(|error| MicError::from_cpal(&error))?;
    lock(heard).format(usize::from(supported.channels()), supported.sample_rate());
    let config = supported.config();
    let heard = heard.clone();
    match supported.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&device, config, heard),
        cpal::SampleFormat::F64 => build::<f64>(&device, config, heard),
        cpal::SampleFormat::I8 => build::<i8>(&device, config, heard),
        cpal::SampleFormat::I16 => build::<i16>(&device, config, heard),
        cpal::SampleFormat::I24 => build::<cpal::I24>(&device, config, heard),
        cpal::SampleFormat::I32 => build::<i32>(&device, config, heard),
        cpal::SampleFormat::I64 => build::<i64>(&device, config, heard),
        cpal::SampleFormat::U8 => build::<u8>(&device, config, heard),
        cpal::SampleFormat::U16 => build::<u16>(&device, config, heard),
        cpal::SampleFormat::U24 => build::<cpal::U24>(&device, config, heard),
        cpal::SampleFormat::U32 => build::<u32>(&device, config, heard),
        cpal::SampleFormat::U64 => build::<u64>(&device, config, heard),
        other => Err(MicError::Unsupported(other.to_string())),
    }
}

/// An input stream of samples of type `T`, each block converted to `f32`
/// and heard. Errors that end the stream fail the take; a reroute to a new
/// default device or a refused real-time priority don't.
fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    heard: Arc<Mutex<Heard>>,
) -> Result<cpal::Stream, MicError>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let errors = heard.clone();
    let mut block = Vec::new();
    device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _| {
                block.clear();
                block.extend(data.iter().map(|sample| sample.to_sample::<f32>()));
                lock(&heard).hear(&block);
            },
            move |error| {
                if matches!(
                    error.kind(),
                    cpal::ErrorKind::DeviceNotAvailable
                        | cpal::ErrorKind::HostUnavailable
                        | cpal::ErrorKind::PermissionDenied
                        | cpal::ErrorKind::StreamInvalidated
                ) {
                    lock(&errors).fail(MicError::from_cpal(&error));
                }
            },
            None,
        )
        .map_err(|error| MicError::from_cpal(&error))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 48 kHz stereo from the device is kept as 16 kHz mono, its level
    /// metered, and nothing past the server's limit is kept.
    #[test]
    fn a_48_khz_stereo_device_is_kept_as_16_khz_mono_up_to_the_limit() {
        let mut heard = Heard::new();
        heard.format(2, 48_000);
        // 30 ms of stereo frames: left loud, right silent.
        let block: Vec<f32> = (0..1_440).flat_map(|_| [0.5, 0.]).collect();
        heard.hear(&block);
        assert_eq!(heard.samples.len(), 480);
        assert!(heard.samples.iter().all(|s| (s - 0.25).abs() < 1e-6));
        assert!(heard.meter.levels().is_empty(), "no 40 ms window yet");
        heard.hear(&block);
        assert_eq!(heard.meter.levels().len(), 1);
        assert!(heard.meter.levels()[0] > 0.);
        assert!(!heard.full);
        // Feeding past five minutes stops at exactly the limit.
        let minute: Vec<f32> = vec![0.1; 48_000 * 2 * 60];
        for _ in 0..6 {
            heard.hear(&minute);
        }
        assert!(heard.full);
        assert_eq!(heard.samples.len(), MAX_AUDIO_SAMPLES);
        heard.hear(&block);
        assert_eq!(heard.samples.len(), MAX_AUDIO_SAMPLES);
    }

    /// Once taken, what still arrives and a late stream error are dropped.
    #[test]
    fn a_finished_take_ignores_late_audio_and_errors() {
        let mic = Mic::heard(vec![0.2; 3_200]);
        assert_eq!(mic.state(), MicState::Live);
        let heard = mic.heard.clone();
        assert_eq!(mic.finish().map(|heard| heard.len()), Ok(3_200));
        lock(&heard).hear(&[0.3; 640]);
        lock(&heard).fail(MicError::NoDevice);
        let heard = lock(&heard);
        assert!(heard.samples.is_empty());
        assert_eq!(heard.state, MicState::Live);
    }
}
