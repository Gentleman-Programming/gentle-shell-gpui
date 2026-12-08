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

// What a take that came to nothing says.
export const NOTHING_RECORDED = 'Nothing was recorded. Check that the microphone isn’t muted, then try again.';
export const NOTHING_RECOGNIZED = 'Nothing was recognized. Check that the microphone isn’t muted, then try again.';

// -- The take flow: what dictation in the composer does, as pure steps the
// page drives. A flow is `{take, takes, problem}`: `take` is null (no take)
// or `{n, phase, audio}`, `phase` one of
//   'starting'      the microphone is being opened,
//   'recording'     it listens,
//   'transcribing'  the take is being encoded or the host transcribes it,
//   'held'          a transient failure kept its encoded `audio` for Retry;
// `takes` counts the takes started, and `problem` is what to tell the
// person. Each step answers `[flow, effects]`: what the page does next, in
// order, each `{do}` one of
//   'preload'     ask the host to load the model, for take `n`,
//   'capture'     open the microphone, for take `n`,
//   'listen'      the microphone is open: show its level,
//   'release'     close the microphone, keeping nothing,
//   'discard'     close the microphone that just opened: its take is gone,
//   'encode'      stop the microphone and encode what it heard,
//   'transcribe'  send `audio` to the host,
//   'abort'       stop waiting for the host's text,
//   'insert'      put `text` into the draft.
// A step for another take than the current one (an answer that came late)
// changes nothing.

export function takeFlow() {
  return { take: null, takes: 0, problem: '' };
}

const is = (flow, n, ...phases) => flow.take?.n === n && phases.includes(flow.take.phase);
const ended = (flow, problem = '') => ({ ...flow, take: null, problem });

// The mic: a new take when none listens or transcribes (one held for Retry
// is dropped); stop when one listens; else nothing.
export function micPressed(flow) {
  const phase = flow.take?.phase;
  if (phase === 'recording') return stopTake(flow, flow.take.n);
  if (phase && phase !== 'held') return [flow, []];
  const n = flow.takes + 1;
  return [
    { take: { n, phase: 'starting', audio: null }, takes: n, problem: '' },
    [{ do: 'preload', n }, { do: 'capture', n }],
  ];
}

// Take `n`'s microphone opened; a take cancelled meanwhile closes it.
export function captured(flow, n) {
  if (!is(flow, n, 'starting')) return [flow, [{ do: 'discard' }]];
  return [{ ...flow, take: { ...flow.take, phase: 'recording' } }, [{ do: 'listen' }]];
}

// Take `n`'s microphone couldn't open: `problem` says why.
export function captureFailed(flow, n, problem) {
  return is(flow, n, 'starting') ? [ended(flow, problem), []] : [flow, []];
}

// Stop take `n` and transcribe it (Stop, the mic, or five minutes heard).
export function stopTake(flow, n) {
  if (!is(flow, n, 'recording')) return [flow, []];
  return [{ ...flow, take: { ...flow.take, phase: 'transcribing' } }, [{ do: 'encode' }]];
}

// Take `n` encoded as `audio` (base64; empty when nothing was heard).
export function encoded(flow, n, audio) {
  if (!is(flow, n, 'transcribing')) return [flow, []];
  if (!audio) return [ended(flow, NOTHING_RECORDED), []];
  return [{ ...flow, take: { ...flow.take, audio } }, [{ do: 'transcribe', audio }]];
}

// The host's `text` for take `n`: into the draft; none heard says so.
export function transcribed(flow, n, text) {
  if (!is(flow, n, 'transcribing')) return [flow, []];
  const words = String(text || '').trim();
  if (!words) return [ended(flow, NOTHING_RECOGNIZED), []];
  return [ended(flow), [{ do: 'insert', text: words }]];
}

// Whether a failure to transcribe may pass if tried again: the host busy
// (503: another phone's dictation, dictation busy or stopping, too many
// large requests), its turn not coming in time (504: the load or run it
// waited for goes on, so a later try is answered), or the network failing
// on the way. Its audio is kept.
export function passing(error) {
  return error?.status === 503 || error?.status === 504 || Boolean(error?.network);
}

// Take `n`'s transcription failed with `error`: held for Retry when that
// may pass, else ended; its message is the problem either way.
export function failed(flow, n, error) {
  if (!is(flow, n, 'transcribing')) return [flow, []];
  const problem = error?.message || String(error);
  if (!passing(error) || !flow.take.audio) return [ended(flow, problem), []];
  return [{ ...flow, take: { ...flow.take, phase: 'held' }, problem }, []];
}

// Send a held take's audio again.
export function retryTake(flow) {
  if (flow.take?.phase !== 'held') return [flow, []];
  const take = { ...flow.take, phase: 'transcribing' };
  return [{ ...flow, take, problem: '' }, [{ do: 'transcribe', audio: take.audio }]];
}

// The host refused to load the model for take `n` (an HTTP refusal: no
// model chosen, say): that take ends, unless it already transcribes (its
// own answer says). A network failure ends nothing: the transcription
// tries the host again anyway.
export function preloadFailed(flow, n, error) {
  if (typeof error?.status !== 'number' || !is(flow, n, 'starting', 'recording')) return [flow, []];
  return [ended(flow, error.message), [{ do: 'release' }]];
}

// Cancel, or leaving the conversation: whatever the take does stops, and
// nothing of it is kept.
export function cancelTake(flow) {
  if (!flow.take) return [{ ...flow, problem: '' }, []];
  return [ended(flow), [{ do: 'release' }, { do: 'abort' }]];
}

// Whether the draft may be sent: never while a take listens or transcribes
// (its text joins the draft first); a take held for Retry doesn't wait.
export function maySend(flow) {
  return !flow.take || flow.take.phase === 'held';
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
