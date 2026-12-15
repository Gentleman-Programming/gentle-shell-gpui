// Unit tests for the phone's dictation helpers: `node --test crates/server/web/tests/voice.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  BARS,
  CODES,
  answered,
  capture,
  MAX_SAMPLES,
  bars,
  canRecord,
  cancelTake,
  captureFailed,
  captured,
  clockOf,
  downmix,
  encoded,
  failed,
  insertAt,
  loudness,
  maySend,
  micPressed,
  micProblem,
  notReady,
  passing,
  phaseOf,
  problemOf,
  readiness,
  pcm16Base64,
  preloadFailed,
  resampler,
  retryTake,
  stopTake,
  takeFlow,
  toPcm16,
  transcribed,
} from '../voice.js';

test('the host takes five minutes at 16 kHz at most', () => {
  assert.equal(MAX_SAMPLES, 4_800_000);
});

test('downmix averages the channels frame by frame', () => {
  const mono = new Float32Array([0.5, -0.5]);
  assert.equal(downmix([mono]), mono);
  assert.deepEqual([...downmix([new Float32Array([1, 0]), new Float32Array([0, -1])])], [0.5, -0.5]);
});

test('resampling 48 kHz to 16 kHz averages each three samples, across chunks', () => {
  const down = resampler(48000);
  assert.deepEqual([...down(new Float32Array([0.3, 0.6, 0.9, 0.3]))].map((x) => +x.toFixed(6)), [0.6]);
  // The fourth sample is carried into the next chunk.
  assert.deepEqual([...down(new Float32Array([0.3, 0.3, 1, 1, 1]))].map((x) => +x.toFixed(6)), [0.3, 1]);
});

test('resampling keeps the length a rate that is not a multiple of 16 kHz says', () => {
  const down = resampler(44100);
  let total = 0;
  for (let i = 0; i < 100; i++) total += down(new Float32Array(441)).length;
  // One second of 44.1 kHz is one second of 16 kHz, within a sample.
  assert.ok(Math.abs(total - 16000) <= 1, `${total}`);
  // A steady signal stays the same level.
  const steady = resampler(44100)(new Float32Array(4410).fill(0.25));
  assert.ok(steady.every((x) => Math.abs(x - 0.25) < 1e-6));
});

test('resampling up repeats each sample', () => {
  assert.deepEqual([...resampler(8000)(new Float32Array([0.5, -0.5]))], [0.5, 0.5, -0.5, -0.5]);
});

test('toPcm16 scales to 16 bits and clips what goes past full scale', () => {
  assert.deepEqual([...toPcm16(new Float32Array([0, 1, -1, 0.5, 2, -2, NaN]))], [0, 32767, -32768, 16384, 32767, -32768, 0]);
});

test('pcm16Base64 writes little-endian bytes in base64', () => {
  // 1 = 01 00, -2 = FE FF, 256 = 00 01
  assert.equal(pcm16Base64(new Int16Array([1, -2, 256])), Buffer.from([1, 0, 0xfe, 0xff, 0, 1]).toString('base64'));
  assert.equal(pcm16Base64(new Int16Array([])), '');
  // Longer than one chunk of the encoder.
  const long = new Int16Array(40000).fill(-1);
  assert.equal(Buffer.from(pcm16Base64(long), 'base64').length, 80000);
});

test('loudness is 0 for silence and grows with the RMS up to 1', () => {
  assert.equal(loudness(new Float32Array(128)), 0);
  assert.equal(loudness(new Float32Array([])), 0);
  const quiet = loudness(new Float32Array(128).fill(0.01));
  const loud = loudness(new Float32Array(128).fill(0.3));
  assert.ok(quiet > 0 && quiet < loud && loud <= 1, `${quiet} ${loud}`);
  assert.equal(loudness(new Float32Array(128).fill(1)), 1);
});

test('bars show the last levels, newest last, never flat', () => {
  assert.equal(bars([]).length, BARS);
  assert.ok(bars([]).every((h) => h === 0.12));
  const heights = bars([0.5, 2, 0], 3);
  assert.deepEqual(heights, [0.5, 1, 0.12]);
  assert.deepEqual(bars([0.9, 0.8, 0.7, 0.6], 2), [0.7, 0.6]);
});

test('clockOf reads m:ss', () => {
  assert.equal(clockOf(0), '0:00');
  assert.equal(clockOf(7_900), '0:07');
  assert.equal(clockOf(300_000), '5:00');
  assert.equal(clockOf(-5), '0:00');
});

test('insertAt puts the text at the caret, spaced from the words around it', () => {
  assert.deepEqual(insertAt('', 0, 0, ' hello world '), { value: 'hello world', caret: 11 });
  assert.deepEqual(insertAt('fix the', 7, 7, 'bug'), { value: 'fix the bug', caret: 11 });
  assert.deepEqual(insertAt('fix bug', 4, 4, 'the'), { value: 'fix the bug', caret: 7 });
  assert.deepEqual(insertAt('fix it now', 4, 6, 'the bug'), { value: 'fix the bug now', caret: 11 });
  assert.deepEqual(insertAt('a(b', 2, 2, 'x'), { value: 'a( x b', caret: 4 });
  // Nothing heard changes nothing.
  assert.deepEqual(insertAt('keep', 2, 2, '  '), { value: 'keep', caret: 2 });
  // A caret past the end, or none, means the end.
  assert.deepEqual(insertAt('end', 99, 99, 'more'), { value: 'end more', caret: 8 });
  assert.deepEqual(insertAt('end', undefined, undefined, 'more'), { value: 'end more', caret: 8 });
});

test('the microphone is offered only to a secure page that can ask for it', () => {
  const nav = { mediaDevices: { getUserMedia() {} } };
  assert.equal(canRecord(nav, true), true);
  assert.equal(canRecord(nav, false), false);
  assert.equal(canRecord({}, true), false);
  // Each kind of capture failure says its own text of the catalog.
  assert.deepEqual(micProblem(null, false), { key: 'voice_mic_secure' });
  assert.deepEqual(micProblem({ name: 'NotAllowedError' }, true), { key: 'voice_mic_blocked' });
  assert.deepEqual(micProblem({ name: 'SecurityError' }, true), { key: 'voice_mic_blocked' });
  assert.deepEqual(micProblem({ name: 'NotFoundError' }, true), { key: 'voice_mic_missing' });
  assert.deepEqual(micProblem({ name: 'NotReadableError' }, true), { key: 'voice_mic_busy' });
  assert.deepEqual(micProblem({ name: 'Weird', message: 'odd' }, true), { key: 'voice_mic_failed', vars: { reason: 'odd' } });
  assert.deepEqual(micProblem(null, true), { key: 'voice_mic_unsupported' });
});

test('a failure says its voice contract code, or its own words without one', () => {
  assert.deepEqual(CODES, ['invalid_request', 'voice_unavailable', 'not_installed', 'no_speech', 'decode_failed']);
  for (const code of CODES) {
    assert.deepEqual(problemOf(Object.assign(new Error('the host\'s words'), { status: 502, code })), { key: `voice_${code}` });
  }
  // No code, or one outside the closed set: the refusal's own words.
  assert.deepEqual(problemOf(Object.assign(new Error('too many large requests at once'), { status: 503 })), { text: 'too many large requests at once' });
  assert.deepEqual(problemOf(Object.assign(new Error('odd'), { code: 'made_up' })), { text: 'odd' });
});

test('the host\'s voice status says whether a take can start, and why not', () => {
  assert.equal(readiness(null), null, 'not known yet: the take tries');
  assert.equal(readiness({ installed: true, installing: false, download: null, error: null }), null);
  // Installed, with a failed load before: the take tries again.
  assert.equal(readiness({ installed: true, installing: false, download: null, error: 'decode_failed' }), null);
  assert.deepEqual(readiness({ installed: false, installing: false, download: null, error: null }), { key: 'voice_not_installed' });
  assert.deepEqual(readiness({ installed: false, installing: true, download: { done_bytes: 335, total_bytes: 670 }, error: null }), {
    key: 'voice_installing',
    vars: { percent: 50 },
  });
  assert.deepEqual(readiness({ installed: false, installing: true, download: null, error: null }), { key: 'voice_installing', vars: { percent: 0 } });
  assert.deepEqual(readiness({ installed: false, installing: false, download: null, error: 'voice_unavailable' }), { key: 'voice_voice_unavailable' });
});

// -- the take flow

// What `effects` ask the page to do, by name.
const does = (effects) => effects.map((effect) => effect.do);

// A flow through `steps` from a fresh one, each `(flow) => [flow, effects]`:
// the last flow and the effects of the last step.
function through(...steps) {
  let flow = takeFlow();
  let effects = [];
  for (const step of steps) [flow, effects] = step(flow);
  return [flow, effects];
}

const start = (flow) => micPressed(flow);
const open = (n = 1) => (flow) => captured(flow, n);
const stop = (n = 1) => (flow) => stopTake(flow, n);
const encode = (audio = 'AAAA', n = 1) => (flow) => encoded(flow, n, audio);
const refusal = (status, message = 'refused') => Object.assign(new Error(message), { status });
const offline = () => Object.assign(new Error("Couldn't reach the host."), { network: true });

test('the flow\'s phases are the voice contract\'s', () => {
  assert.equal(phaseOf(takeFlow()), 'idle');
  assert.equal(phaseOf(through(start)[0]), 'starting');
  assert.equal(phaseOf(through(start, open())[0]), 'recording');
  assert.equal(phaseOf(through(start, open(), stop())[0]), 'transcribing');
  // A take held for Retry: nothing goes on.
  assert.equal(phaseOf(through(start, open(), stop(), encode(), (f) => failed(f, 1, refusal(503)))[0]), 'idle');
});

test('a host that can\'t take a take starts none, and drops one held for Retry', () => {
  const problem = { key: 'voice_not_installed' };
  assert.deepEqual(notReady(takeFlow(), problem), [{ take: null, takes: 0, problem }, []]);
  const held = through(start, open(), stop(), encode('AUDIO'), (f) => failed(f, 1, refusal(503)))[0];
  assert.deepEqual(notReady(held, problem), [{ take: null, takes: 1, problem }, []]);
  // A take under way is left be.
  for (const busy of [through(start)[0], through(start, open())[0], through(start, open(), stop())[0]]) {
    assert.deepEqual(notReady(busy, problem), [busy, []]);
  }
});

test('a take opens the microphone, listens, and transcribes once stopped', () => {
  let [flow, effects] = through(start);
  assert.deepEqual(flow.take, { n: 1, phase: 'starting', audio: null });
  assert.deepEqual(effects, [{ do: 'preload', n: 1 }, { do: 'capture', n: 1 }]);
  [flow, effects] = captured(flow, 1);
  assert.equal(flow.take.phase, 'recording');
  assert.deepEqual(does(effects), ['listen']);
  // The mic again stops it, as Stop does.
  [flow, effects] = micPressed(flow);
  assert.equal(flow.take.phase, 'transcribing');
  assert.deepEqual(does(effects), ['encode']);
  [flow, effects] = encoded(flow, 1, 'AAAA');
  assert.deepEqual(effects, [{ do: 'transcribe', audio: 'AAAA' }]);
  [flow, effects] = transcribed(flow, 1, '  hello world ');
  assert.deepEqual(flow, { take: null, takes: 1, problem: '' });
  assert.deepEqual(effects, [{ do: 'insert', text: 'hello world' }]);
});

test('the draft is not sent while a take listens or transcribes', () => {
  assert.equal(maySend(takeFlow()), true);
  assert.equal(maySend(through(start)[0]), false);
  assert.equal(maySend(through(start, open())[0]), false);
  assert.equal(maySend(through(start, open(), stop())[0]), false);
  assert.equal(maySend(through(start, open(), stop(), encode())[0]), false);
  // A take held for Retry doesn't hold the draft back.
  assert.equal(maySend(through(start, open(), stop(), encode(), (f) => failed(f, 1, refusal(503)))[0]), true);
  // Nor does one that ended.
  assert.equal(maySend(through(start, open(), stop(), encode(), (f) => transcribed(f, 1, 'hi'))[0]), true);
  // The mic does nothing while one starts or transcribes.
  for (const busy of [through(start)[0], through(start, open(), stop())[0]]) {
    assert.deepEqual(micPressed(busy), [busy, []]);
  }
});

test('a refused preload ends only its own take, and never one transcribing', () => {
  // While the microphone opens, or while it listens: that take ends.
  for (const steps of [[start], [start, open()]]) {
    const error = Object.assign(refusal(502, 'choose a dictation model first'), { code: 'not_installed' });
    const [flow, effects] = preloadFailed(through(...steps)[0], 1, error);
    assert.deepEqual(flow, { take: null, takes: 1, problem: { key: 'voice_not_installed' } });
    assert.deepEqual(does(effects), ['release']);
  }
  // An earlier take's refusal, arriving late, leaves this one be.
  const second = through(start, cancelTake, start, open(2))[0];
  assert.equal(second.take.n, 2);
  assert.deepEqual(preloadFailed(second, 1, refusal(502)), [second, []]);
  // A take already transcribing waits for its own answer.
  const sending = through(start, open(), stop(), encode())[0];
  assert.deepEqual(preloadFailed(sending, 1, refusal(502)), [sending, []]);
});

test('a preload that fails on the network never cancels a take', () => {
  for (const steps of [[start], [start, open()]]) {
    const flow = through(...steps)[0];
    assert.deepEqual(preloadFailed(flow, 1, offline()), [flow, []]);
    assert.deepEqual(preloadFailed(flow, 1, new Error('odd')), [flow, []]);
  }
});

test('cancel closes the microphone or aborts the transcription, keeping nothing', () => {
  for (const steps of [[start], [start, open()], [start, open(), stop()], [start, open(), stop(), encode()]]) {
    const [flow, effects] = cancelTake(through(...steps)[0]);
    assert.deepEqual(flow, { take: null, takes: 1, problem: '' });
    assert.deepEqual(does(effects), ['release', 'abort']);
  }
  // Its answer, arriving after, changes nothing.
  const [after] = through(start, open(), stop(), encode(), cancelTake);
  assert.deepEqual(transcribed(after, 1, 'late'), [after, []]);
  assert.deepEqual(failed(after, 1, refusal(503)), [after, []]);
  // A microphone that opens once its take was cancelled is closed.
  assert.deepEqual(does(captured(after, 1)[1]), ['discard']);
  // Nothing to cancel clears what was said.
  assert.deepEqual(cancelTake({ take: null, takes: 3, problem: 'old' }), [{ take: null, takes: 3, problem: '' }, []]);
});

test('leaving the conversation cancels the take', () => {
  // `leave()` calls cancelTake: a take listening stops listening.
  const [flow, effects] = cancelTake(through(start, open())[0]);
  assert.equal(flow.take, null);
  assert.ok(does(effects).includes('release'));
});

test('five minutes heard stop the take that listens, not a later one', () => {
  const [flow, effects] = stopTake(through(start, open())[0], 1);
  assert.equal(flow.take.phase, 'transcribing');
  assert.deepEqual(does(effects), ['encode']);
  // A full capture of an earlier take does nothing to this one.
  const second = through(start, cancelTake, start, open(2))[0];
  assert.deepEqual(stopTake(second, 1), [second, []]);
});

test('a take that comes to nothing says so', () => {
  const none = { key: 'voice_no_speech' };
  assert.deepEqual(through(start, open(), stop(), encode(''))[0], { take: null, takes: 1, problem: none });
  assert.deepEqual(through(start, open(), stop(), encode(), (f) => transcribed(f, 1, '  '))[0], { take: null, takes: 1, problem: none });
  // The host's `no_speech` comes with empty text.
  assert.deepEqual(through(start, open(), stop(), encode(), (f) => transcribed(f, 1, ''))[0], { take: null, takes: 1, problem: none });
  const missing = { key: 'voice_mic_missing' };
  assert.deepEqual(captureFailed(through(start)[0], 1, missing)[0], { take: null, takes: 1, problem: missing });
});

test('a failure that may pass keeps the audio for Retry, which sends it again', () => {
  assert.equal(passing(refusal(503)), true);
  assert.equal(passing(refusal(504)), true);
  assert.equal(passing(offline()), true);
  for (const status of [400, 408, 413, 502]) assert.equal(passing(refusal(status)), false, `${status}`);
  const underWay = Object.assign(refusal(503, 'a dictation from the phone is under way; try again once it ends'), { code: 'voice_unavailable' });
  for (const [error, problem] of [
    [underWay, { key: 'voice_voice_unavailable' }],
    [refusal(503, 'too many large requests at once'), { text: 'too many large requests at once' }],
    [offline(), { text: "Couldn't reach the host." }],
  ]) {
    let [flow, effects] = through(start, open(), stop(), encode('AUDIO'), (f) => failed(f, 1, error));
    assert.deepEqual(flow, { take: { n: 1, phase: 'idle', audio: 'AUDIO' }, takes: 1, problem });
    assert.deepEqual(effects, []);
    [flow, effects] = retryTake(flow);
    assert.deepEqual(flow, { take: { n: 1, phase: 'transcribing', audio: 'AUDIO' }, takes: 1, problem: '' });
    assert.deepEqual(effects, [{ do: 'transcribe', audio: 'AUDIO' }]);
    // Its answer lands as any take's.
    assert.deepEqual(transcribed(flow, 1, 'again')[1], [{ do: 'insert', text: 'again' }]);
  }
  // Retry with nothing held does nothing.
  const idle = takeFlow();
  assert.deepEqual(retryTake(idle), [idle, []]);
});

test('held audio is dropped by Cancel, by a new take, and by a failure that will not pass', () => {
  const held = through(start, open(), stop(), encode('AUDIO'), (f) => failed(f, 1, refusal(503)))[0];
  assert.deepEqual(cancelTake(held)[0], { take: null, takes: 1, problem: '' });
  const [next, effects] = micPressed(held);
  assert.deepEqual(next, { take: { n: 2, phase: 'starting', audio: null }, takes: 2, problem: '' });
  assert.deepEqual(does(effects), ['preload', 'capture']);
  const decode = Object.assign(refusal(502, 'the model refused it'), { code: 'decode_failed' });
  assert.deepEqual(through(start, open(), stop(), encode('AUDIO'), (f) => failed(f, 1, decode))[0], {
    take: null,
    takes: 1,
    problem: { key: 'voice_decode_failed' },
  });
});

test('an answer whose body never arrived keeps the audio for Retry; a real one lands', () => {
  const sent = through(start, open(), stop(), encode('AUDIO'))[0];
  for (const lost of [null, undefined, {}, { text: 7 }]) {
    const [flow, effects] = answered(sent, 1, lost);
    assert.deepEqual(flow, { take: { n: 1, phase: 'idle', audio: 'AUDIO' }, takes: 1, problem: { key: 'voice_answer_lost' } }, `${JSON.stringify(lost)}`);
    assert.deepEqual(effects, []);
  }
  assert.deepEqual(answered(sent, 1, { text: ' hi ' })[1], [{ do: 'insert', text: 'hi' }]);
  assert.deepEqual(answered(sent, 1, { text: '', code: 'no_speech' })[0].problem, { key: 'voice_no_speech' });
  // A late answer for another take changes nothing.
  assert.deepEqual(answered(sent, 2, null), [sent, []]);
});

// A microphone the browser gives: its tracks, and whether each was stopped.
function fakeMic(t, { addModule = () => new Promise(() => {}) } = {}) {
  const tracks = [{ stopped: false, stop() { this.stopped = true; } }];
  let give;
  const given = new Promise((resolve) => { give = resolve; });
  const saved = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  Object.defineProperty(globalThis, 'navigator', {
    configurable: true,
    value: { mediaDevices: { getUserMedia: () => given } },
  });
  globalThis.document = { baseURI: 'https://host.example/p/' };
  globalThis.AudioWorkletNode = class {};
  globalThis.AudioContext = class {
    constructor() { this.state = 'running'; this.sampleRate = 48000; this.audioWorklet = { addModule }; }
    createMediaStreamSource() { return { connect() {}, disconnect() {} }; }
    createAnalyser() { return { connect() {} }; }
    close() { return Promise.resolve(); }
  };
  t.after(() => {
    if (saved) Object.defineProperty(globalThis, 'navigator', saved);
    else delete globalThis.navigator;
    for (const name of ['document', 'AudioWorkletNode', 'AudioContext']) delete globalThis[name];
  });
  return { tracks, give: () => give({ getTracks: () => tracks }) };
}

test('a take cancelled while its microphone is set up gives the microphone back at once', async (t) => {
  const mic = fakeMic(t);
  const cancel = new AbortController();
  const opening = capture({ signal: cancel.signal });
  mic.give();
  await new Promise((resolve) => setImmediate(resolve));
  // The worklet's module never arrives; Cancel is pressed meanwhile.
  assert.equal(mic.tracks[0].stopped, false, 'still opening');
  cancel.abort();
  assert.equal(mic.tracks[0].stopped, true, 'the microphone goes back before setup ends');
  opening.catch(() => {});
});

test('a microphone the browser gives after the take was cancelled goes back unused', async (t) => {
  const mic = fakeMic(t);
  const cancel = new AbortController();
  const opening = capture({ signal: cancel.signal });
  cancel.abort();
  mic.give();
  await assert.rejects(opening, { name: 'AbortError' });
  assert.equal(mic.tracks[0].stopped, true);
});
