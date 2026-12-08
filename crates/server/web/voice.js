// Dictation on the phone: the microphone captured in the page and made into
// what the host's dictation takes (16 kHz mono PCM16 little-endian, in
// base64, at most five minutes). The audio lives in memory only, until it
// is sent or cancelled. The pure helpers are exported for the tests
// (`node --test crates/server/web/tests`).

// The rate the host's dictation takes, and the most it takes at once.
export const RATE = 16000;
export const MAX_SAMPLES = RATE * 60 * 5;
// How many bars the voice wave has.
export const BARS = 9;

// The mean of each frame across `channels` (Float32Arrays of one length):
// one mono Float32Array.
export function downmix(channels) {
  if (channels.length === 1) return channels[0];
  const out = new Float32Array(channels[0]?.length || 0);
  for (const channel of channels) {
    for (let i = 0; i < out.length; i++) out[i] += channel[i];
  }
  for (let i = 0; i < out.length; i++) out[i] /= channels.length;
  return out;
}

// A resampler from `from` Hz to `to` Hz for a stream of chunks: each output
// sample is the mean of the input it covers, so going down from 48 kHz
// doesn't fold high sounds into the speech band; what a chunk leaves over
// is carried into the next. Going up repeats each sample.
export function resampler(from, to = RATE) {
  const step = from / to; // input samples per output sample
  let sum = 0;
  let filled = 0;
  return (chunk) => {
    const out = new Float32Array(Math.ceil((chunk.length + filled) / step) + 1);
    let n = 0;
    for (let i = 0; i < chunk.length; i++) {
      let left = 1;
      while (left > 1e-9) {
        const take = Math.min(left, step - filled);
        sum += chunk[i] * take;
        filled += take;
        left -= take;
        if (filled >= step - 1e-9) {
          out[n++] = sum / step;
          sum = 0;
          filled = 0;
        }
      }
    }
    return out.subarray(0, n);
  };
}

// Samples from -1 to 1 as 16-bit integers, clipped.
export function toPcm16(samples) {
  const out = new Int16Array(samples.length);
  for (let i = 0; i < samples.length; i++) {
    const s = Math.max(-1, Math.min(1, samples[i] || 0));
    out[i] = Math.round(s < 0 ? s * 32768 : s * 32767);
  }
  return out;
}

// 16-bit samples as little-endian bytes in base64, whatever the device's
// own byte order.
export function pcm16Base64(samples) {
  const bytes = new Uint8Array(samples.length * 2);
  const view = new DataView(bytes.buffer);
  for (let i = 0; i < samples.length; i++) view.setInt16(i * 2, samples[i], true);
  let text = '';
  for (let i = 0; i < bytes.length; i += 0x8000) {
    text += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
  }
  return btoa(text);
}

// How loud `samples` (-1 to 1) are, from 0 to 1: their RMS, on a square-root
// scale so quiet speech still moves the bars.
export function loudness(samples) {
  let sum = 0;
  for (let i = 0; i < samples.length; i++) sum += samples[i] * samples[i];
  const rms = Math.sqrt(sum / (samples.length || 1));
  return Math.min(1, Math.sqrt(rms) * 1.6);
}

// The wave's bar heights (0.12 to 1) for the levels heard, the newest last:
// the last `count`, silence before them.
export function bars(levels, count = BARS) {
  const recent = levels.slice(-count);
  const heights = Array(count - recent.length).fill(0).concat(recent);
  return heights.map((level) => Math.max(0.12, Math.min(1, level)));
}

// `ms` as m:ss.
export function clockOf(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

// `value` with `text` in place of `start`..`end`, a space on either side
// where it would otherwise touch a word; and the caret, right after the
// text. Empty text changes nothing.
export function insertAt(value, start, end, text) {
  const words = String(text || '').trim();
  const from = Math.max(0, Math.min(start ?? value.length, value.length));
  const to = Math.max(from, Math.min(end ?? from, value.length));
  if (!words) return { value, caret: to };
  const before = value.slice(0, from);
  const after = value.slice(to);
  const lead = before && !/\s$/.test(before) ? ' ' : '';
  const trail = after && !/^\s/.test(after) ? ' ' : '';
  return { value: before + lead + words + trail + after, caret: before.length + lead.length + words.length };
}

// Whether this page may ask for the microphone: browsers offer it only to a
// secure page (HTTPS, or the host itself).
export function canRecord(nav = globalThis.navigator, secure = globalThis.isSecureContext) {
  return Boolean(secure && nav?.mediaDevices?.getUserMedia);
}

// What to tell the person when the microphone can't be used: `error` is
// what asking for it threw (none when the page may not ask).
export function micProblem(error, secure = globalThis.isSecureContext) {
  if (!secure) return 'The microphone needs a secure page. Open the host at its https:// address (its .ts.net name), then try again.';
  switch (error?.name) {
    case 'NotAllowedError':
    case 'SecurityError':
      return 'Microphone access is blocked. Allow it for this site in the browser’s settings, then try again.';
    case 'NotFoundError':
    case 'OverconstrainedError':
      return 'No microphone was found.';
    case 'NotReadableError':
    case 'AbortError':
      return 'The microphone couldn’t start. Another app may be using it.';
    default:
      return error ? `Couldn’t use the microphone: ${error.message || error.name}` : 'This browser can’t record from the microphone.';
  }
}

// Start capturing the microphone. `onFull()` is told once five minutes are
// captured (nothing more is kept). Answers `{level(), stop(), cancel()}`:
// `level()` is how loud it is now (0 to 1, from an AnalyserNode); `stop()`
// resolves to what was captured, as 16 kHz PCM16; both stop and cancel
// release the microphone, and cancel keeps nothing.
export async function capture({ onFull = () => {} } = {}) {
  const media = await navigator.mediaDevices.getUserMedia({
    audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
  });
  let context = null;
  try {
    context = new AudioContext();
    if (context.state === 'suspended') await context.resume();
    const source = context.createMediaStreamSource(media);
    const analyser = context.createAnalyser();
    analyser.fftSize = 1024;
    source.connect(analyser);
    const heard = new Float32Array(analyser.fftSize);

    const toRate = resampler(context.sampleRate);
    let chunks = [];
    let total = 0;
    let full = false;
    const take = (channels) => {
      if (full || !channels?.length) return;
      let mono = toRate(downmix(channels));
      if (total + mono.length >= MAX_SAMPLES) {
        mono = mono.subarray(0, MAX_SAMPLES - total);
        full = true;
      }
      chunks.push(mono.slice());
      total += mono.length;
      if (full) onFull();
    };

    // An AudioWorklet where there is one; the older ScriptProcessor else.
    let node;
    let flush = async () => {};
    if (context.audioWorklet && globalThis.AudioWorkletNode) {
      await context.audioWorklet.addModule(new URL('voice-worklet.js', document.baseURI).href);
      node = new AudioWorkletNode(context, 'gentle-capture', { numberOfInputs: 1, numberOfOutputs: 1, outputChannelCount: [1] });
      let flushed = null;
      node.port.onmessage = (event) => {
        if (event.data === 'flushed') flushed?.();
        else take(event.data);
      };
      flush = () => new Promise((resolve) => {
        const timer = setTimeout(resolve, 300);
        flushed = () => {
          clearTimeout(timer);
          resolve();
        };
        node.port.postMessage('flush');
      });
    } else {
      node = context.createScriptProcessor(4096, 2, 1);
      node.onaudioprocess = (event) => {
        const input = event.inputBuffer;
        const channels = [];
        for (let c = 0; c < input.numberOfChannels; c++) channels.push(new Float32Array(input.getChannelData(c)));
        take(channels);
      };
    }
    source.connect(node);
    // Some browsers run only a node that leads to the speakers: through
    // silence.
    const mute = context.createGain();
    mute.gain.value = 0;
    node.connect(mute).connect(context.destination);

    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      for (const track of media.getTracks()) track.stop();
      try {
        source.disconnect();
        node.disconnect();
      } catch { /* already apart */ }
      context.close().catch(() => {});
    };
    return {
      level() {
        if (released) return 0;
        analyser.getFloatTimeDomainData(heard);
        return loudness(heard);
      },
      async stop() {
        if (!released) await flush();
        release();
        const out = new Float32Array(total);
        let at = 0;
        for (const chunk of chunks) {
          out.set(chunk, at);
          at += chunk.length;
        }
        chunks = [];
        return toPcm16(out);
      },
      cancel() {
        release();
        chunks = [];
        full = true;
      },
    };
  } catch (error) {
    for (const track of media.getTracks()) track.stop();
    context?.close().catch(() => {});
    throw error;
  }
}
