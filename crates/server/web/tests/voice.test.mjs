// Unit tests for the phone's dictation helpers: `node --test crates/server/web/tests`.
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  BARS,
  MAX_SAMPLES,
  bars,
  canRecord,
  clockOf,
  downmix,
  insertAt,
  loudness,
  micProblem,
  pcm16Base64,
  resampler,
  toPcm16,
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
  assert.match(micProblem(null, false), /secure page/);
  assert.match(micProblem({ name: 'NotAllowedError' }, true), /blocked/);
  assert.match(micProblem({ name: 'NotFoundError' }, true), /No microphone/);
  assert.match(micProblem({ name: 'Weird', message: 'odd' }, true), /odd/);
});
