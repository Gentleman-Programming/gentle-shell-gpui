// Dictation on the phone: the microphone captured in the page and made into
// what the host's dictation takes (16 kHz mono PCM16 little-endian, in
// base64, at most five minutes). The audio lives in memory only, until it
// is sent or cancelled. The pure helpers are exported for the tests
// (`node --test crates/server/web/tests/voice.test.mjs`).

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

// -- What to tell the person. A problem is `''` (none), `{key, vars}` (a
// text of the phone's catalog, `phone.ui.<key>`, chosen by the voice
// contract's code or by what the microphone said) or `{text}` (a refusal
// with no code, in the host's or the browser's words).

// The voice contract's codes the host's dictation answers with (the
// desktop's voice speaks the same); any other is no code.
export const CODES = ['invalid_request', 'voice_unavailable', 'not_installed', 'no_speech', 'decode_failed'];

// The problem a code says.
export function said(code, vars) {
  return vars ? { key: `voice_${code}`, vars } : { key: `voice_${code}` };
}

// The problem a failed request says: by its code, else in its own words.
export function problemOf(error) {
  if (CODES.includes(error?.code)) return said(error.code);
  return { text: error?.message || String(error) };
}

// Why the host's dictation (its `api/transcribe/status`, the voice
// contract's `{installed, installing, download, error}`) can't take a
// take now: no engine there, its model downloading (how far), or none;
// null when it can, or when how it stands isn't known.
export function readiness(status) {
  if (!status || status.installed) return null;
  if (status.error === 'voice_unavailable') return said('voice_unavailable');
  if (status.installing) {
    const { done_bytes: done = 0, total_bytes: total = 0 } = status.download || {};
    return { key: 'voice_installing', vars: { percent: total > 0 ? Math.floor((done * 100) / total) : 0 } };
  }
  return said('not_installed');
}

// -- The take flow: what dictation in the composer does, as pure steps the
// page drives. A flow is `{take, takes, problem}`: `take` is null (no take)
// or `{n, phase, audio}`, `phase` the voice contract's
//   'starting'      the microphone is being opened,
//   'recording'     it listens,
//   'transcribing'  the take is being encoded or the host transcribes it,
//   'idle'          nothing goes on: a transient failure kept its encoded
//                   `audio` for Retry;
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

// The flow's phase: its take's, or 'idle' without one.
export function phaseOf(flow) {
  return flow.take?.phase ?? 'idle';
}

const is = (flow, n, ...phases) => flow.take?.n === n && phases.includes(flow.take.phase);
const ended = (flow, problem = '') => ({ ...flow, take: null, problem });

// The mic: a new take when none listens or transcribes (one held for Retry
// is dropped); stop when one listens; else nothing.
export function micPressed(flow) {
  const phase = phaseOf(flow);
  if (phase === 'recording') return stopTake(flow, flow.take.n);
  if (phase !== 'idle') return [flow, []];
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

// The host's dictation can't take a take now (`problem`, from
// [`readiness`]): nothing starts, and a take held for Retry goes.
export function notReady(flow, problem) {
  return phaseOf(flow) === 'idle' ? [ended(flow, problem), []] : [flow, []];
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
  if (!audio) return [ended(flow, said('no_speech')), []];
  return [{ ...flow, take: { ...flow.take, audio } }, [{ do: 'transcribe', audio }]];
}

// The host's `text` for take `n`: into the draft; none heard (its code
// `no_speech`, or blank text) says so.
export function transcribed(flow, n, text) {
  if (!is(flow, n, 'transcribing')) return [flow, []];
  const words = String(text || '').trim();
  if (!words) return [ended(flow, said('no_speech')), []];
  return [ended(flow), [{ do: 'insert', text: words }]];
}

// The host's answer for take `n`: its `text` lands as [`transcribed`]; an
// answer whose body never arrived (no `text`: the connection dropped after
// its headers) is held for Retry, its audio kept, as a network failure.
export function answered(flow, n, answer) {
  if (typeof answer?.text === 'string') return transcribed(flow, n, answer.text);
  if (!is(flow, n, 'transcribing')) return [flow, []];
  return [{ ...flow, take: { ...flow.take, phase: 'idle' }, problem: { key: 'voice_answer_lost' } }, []];
}

// Whether a failure to transcribe may pass if tried again: the host busy
// (503: another phone's dictation, dictation busy or stopping, too many
// large requests), its turn not coming in time (504: the load or run it
// waited for goes on, so a later try is answered), or the network failing
// on the way. Its audio is kept.
export function passing(error) {
  return error?.status === 503 || error?.status === 504 || Boolean(error?.network);
}

// Take `n`'s transcription failed with `error`: held for Retry (idle, its
// audio kept) when that may pass, else ended; its code, or its message
// without one, is the problem either way.
export function failed(flow, n, error) {
  if (!is(flow, n, 'transcribing')) return [flow, []];
  const problem = problemOf(error);
  if (!passing(error) || !flow.take.audio) return [ended(flow, problem), []];
  return [{ ...flow, take: { ...flow.take, phase: 'idle' }, problem }, []];
}

// Send a held take's audio again.
export function retryTake(flow) {
  if (flow.take?.phase !== 'idle') return [flow, []];
  const take = { ...flow.take, phase: 'transcribing' };
  return [{ ...flow, take, problem: '' }, [{ do: 'transcribe', audio: take.audio }]];
}

// The host refused to load the model for take `n` (an HTTP refusal: no
// model chosen, say): that take ends, unless it already transcribes (its
// own answer says). A network failure ends nothing: the transcription
// tries the host again anyway.
export function preloadFailed(flow, n, error) {
  if (typeof error?.status !== 'number' || !is(flow, n, 'starting', 'recording')) return [flow, []];
  return [ended(flow, problemOf(error)), [{ do: 'release' }]];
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
  return phaseOf(flow) === 'idle';
}

// Whether this page may ask for the microphone: browsers offer it only to a
// secure page (HTTPS, or the host itself).
export function canRecord(nav = globalThis.navigator, secure = globalThis.isSecureContext) {
  return Boolean(secure && nav?.mediaDevices?.getUserMedia);
}

// What to tell the person when the microphone can't be used (the voice
// contract's `capture_failed`, by its kind): `error` is what asking for it
// threw (none when the page may not ask).
export function micProblem(error, secure = globalThis.isSecureContext) {
  if (!secure) return { key: 'voice_mic_secure' };
  switch (error?.name) {
    case 'NotAllowedError':
    case 'SecurityError':
      return { key: 'voice_mic_blocked' };
    case 'NotFoundError':
    case 'OverconstrainedError':
      return { key: 'voice_mic_missing' };
    case 'NotReadableError':
    case 'AbortError':
      return { key: 'voice_mic_busy' };
    default:
      return error ? { key: 'voice_mic_failed', vars: { reason: error.message || error.name } } : { key: 'voice_mic_unsupported' };
  }
}

// Start capturing the microphone. `onFull()` is told once five minutes are
// captured (nothing more is kept). Answers `{level(), stop(), cancel()}`:
// `level()` is how loud it is now (0 to 1, from an AnalyserNode); `stop()`
// resolves to what was captured, as 16 kHz PCM16; both stop and cancel
// release the microphone, and cancel keeps nothing. `signal` aborts the
// setup: the microphone goes back at once, even while the setup waits
// (for the worklet's module), and the capture rejects with an AbortError.
export async function capture({ onFull = () => {}, signal } = {}) {
  const media = await navigator.mediaDevices.getUserMedia({
    audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
  });
  const giveBack = () => {
    for (const track of media.getTracks()) track.stop();
  };
  const cancelled = () => new DOMException('the take was cancelled', 'AbortError');
  if (signal?.aborted) {
    giveBack();
    throw cancelled();
  }
  signal?.addEventListener('abort', giveBack, { once: true });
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
    if (signal?.aborted) throw cancelled();
    signal?.removeEventListener('abort', giveBack);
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
    signal?.removeEventListener('abort', giveBack);
    giveBack();
    context?.close().catch(() => {});
    throw error;
  }
}
