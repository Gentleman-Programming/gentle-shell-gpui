// SPDX-License-Identifier: MIT
// Protocol test: `node test.mjs`. Starts player.mjs with the fake tools.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import net from 'node:net';
import { fileURLToPath } from 'node:url';

const here = (name) => fileURLToPath(new URL(name, import.meta.url));
const fake = here('fake-tools.mjs');
const env = { ...process.env, MPV: fake, YTDLP: fake };
const start = (port) => spawn(process.execPath, [here('player.mjs'), '--port', String(port), '--volume', '10'], { env });
const output = (child) => new Promise((resolve) => child.stdout.once('data', (data) => resolve(String(data))));
const exit = (child) => new Promise((resolve) => child.once('exit', resolve));

// A client that can also misbehave: `frame` writes any opcode, masked or not.
function connect(port, headers = '') {
  const socket = net.connect(port, '127.0.0.1');
  const key = randomBytes(16).toString('base64');
  let buffer = Buffer.alloc(0);
  let head = null;
  const inbox = [];
  let wake = () => {};
  socket.on('data', (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
    if (head === null) {
      const end = buffer.indexOf('\r\n\r\n');
      if (end < 0) return;
      head = buffer.subarray(0, end).toString();
      buffer = buffer.subarray(end + 4);
    }
    while (buffer.length >= 2) {
      let length = buffer[1] & 127;
      let at = 2;
      if (length === 126) [length, at] = [buffer.length >= 4 ? buffer.readUInt16BE(2) : Infinity, 4];
      else if (length === 127) [length, at] = [buffer.length >= 10 ? Number(buffer.readBigUInt64BE(2)) : Infinity, 10];
      if (buffer.length < at + length) break;
      inbox.push({ opcode: buffer[0] & 15, data: buffer.subarray(at, at + length) });
      buffer = buffer.subarray(at + length);
    }
    wake();
  });
  socket.on('error', () => {});
  socket.on('close', () => wake());
  socket.write(`GET /ws HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n` +
    `Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: ${key}\r\n${headers}\r\n`);
  const wait = async (ready) => {
    const deadline = Date.now() + 5000;
    while (!ready()) {
      assert(Date.now() < deadline, 'timed out waiting for the player');
      await new Promise((resolve) => { wake = resolve; setTimeout(resolve, 100); });
    }
  };
  const frame = (opcode, payload, masked = true) => {
    const data = Buffer.from(payload);
    const mask = randomBytes(4);
    const length = data.length < 126 ? [data.length] : [126, data.length >> 8, data.length & 255];
    length[0] |= masked ? 128 : 0;
    const body = masked ? data.map((byte, i) => byte ^ mask[i % 4]) : data;
    socket.write(Buffer.concat([Buffer.from([128 | opcode, ...length]), masked ? mask : Buffer.alloc(0), body]));
  };
  const next = async () => {
    await wait(() => inbox.length);
    return inbox.shift();
  };
  const message = async () => JSON.parse((await next()).data);
  return {
    key, socket, frame, next, message,
    head: async () => (await wait(() => head !== null), head),
    send: (object) => frame(1, JSON.stringify(object)),
    command: (category, fields = {}) => frame(1, JSON.stringify({ type: 'command', action: { category, ...fields } })),
    // Reads updates until the accumulated state satisfies `done`.
    state: {},
    async until(done) {
      while (!done(this.state)) {
        const update = await message();
        assert.equal(update.type, 'state-update');
        check(update.state);
        Object.assign(this.state, update.state);
      }
      return this.state;
    },
  };
}

// The fields and types gentle_core::external_player reads.
const isTrack = (track) => typeof track.videoId === 'string' && typeof track.title === 'string' &&
  track.artists.every((artist) => typeof artist.name === 'string') && track.thumbnail.startsWith('https://');
const fields = {
  currentTrack: (value) => value === null || isTrack(value),
  queue: (value) => value.every(isTrack),
  queuePosition: (value) => Number.isInteger(value) && value >= 0,
  isPlaying: (value) => typeof value === 'boolean',
  volume: (value) => value >= 0 && value <= 100,
  progress: (value) => value >= 0,
  duration: (value) => value >= 0,
  video: (value) => typeof value === 'boolean',
  error: (value) => value === null || typeof value === 'string',
};
function check(state) {
  for (const [key, value] of Object.entries(state)) assert(fields[key]?.(value), `bad field ${key}: ${JSON.stringify(value)}`);
}

// Without --port it takes 8765: it listens there, says another program holds
// it, or exits 0 because a player like this one already answers there.
const unset = spawn(process.execPath, [here('player.mjs')], { env });
const said = await new Promise((resolve) => {
  unset.stdout.once('data', (data) => resolve(String(data)));
  unset.stderr.once('data', (data) => resolve(String(data)));
  unset.once('exit', (code) => setTimeout(resolve, 100, `exit ${code}`));
});
unset.kill();
assert(['Listening on ws://127.0.0.1:8765/ws', 'Port 8765 is not available', 'exit 0'].some((start) => said.startsWith(start)), said);

const player = start(0);
player.stderr.pipe(process.stderr);
let errors = '';
player.stderr.on('data', (chunk) => (errors += chunk));
try {
  const port = Number((await output(player)).match(/:(\d+)\/ws/)[1]);

  // A client that resets while mpv is still starting must not end the player.
  const gone = connect(port);
  await new Promise((resolve) => gone.socket.once('connect', resolve));
  await new Promise((resolve) => setTimeout(resolve, 20));
  gone.socket.resetAndDestroy();

  const app = connect(port);
  const accept = createHash('sha1').update(app.key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
  assert.match(await app.head(), /^HTTP\/1\.1 101/);
  assert((await app.head()).includes(accept), 'wrong accept key');
  const first = await app.until((s) => 'currentTrack' in s);
  assert.deepEqual(Object.keys(first).sort(), Object.keys(fields).sort(), 'a new client gets the whole state');
  assert.equal(first.currentTrack, null);
  assert.equal(first.volume, 10);

  for (const origin of ['https://evil.example', 'http://127.0.0.1.evil.example', 'null']) {
    assert.match(await connect(port, `Origin: ${origin}\r\n`).head(), /^HTTP\/1\.1 403/, origin);
  }
  const local = connect(port, 'Origin: http://localhost:3000\r\n');
  assert.match(await local.head(), /^HTTP\/1\.1 101/);

  app.send({ type: 'search-request', query: '-x --exec calc', searchType: 'songs' });
  const found = await app.message();
  assert.equal(found.type, 'search-results');
  assert.equal(found.query, '-x --exec calc', 'the reply says which search it answers');
  assert.deepEqual(found.results.map((r) => [r.type, r.data.videoId, r.data.duration]),
    [['song', 'first000000', 120], ['song', 'second00000', 120]]);
  assert(isTrack(found.results[0].data));

  // Adding with nothing loaded starts it; the next one waits.
  app.command('ADD_TO_QUEUE', { track: found.results[0].data });
  await app.until((s) => s.isPlaying && s.currentTrack?.videoId === 'first000000' && s.duration === 120);
  app.command('ADD_TO_QUEUE', { track: found.results[1].data });
  await app.until((s) => s.queue.length === 2);
  app.command('PAUSE');
  await app.until((s) => !s.isPlaying);
  app.command('RESUME');
  await app.until((s) => s.isPlaying);
  app.command('SET_VOLUME', { volume: 12 });
  await app.until((s) => s.volume === 12);
  app.command('SEEK', { position: 30 });
  await app.until((s) => s.progress === 30);
  app.command('SET_VIDEO', { enabled: true });
  await app.until((s) => s.video);
  app.command('SET_VIDEO', { enabled: false });
  await app.until((s) => !s.video);
  // Reaching the end of a track moves on to the next.
  app.command('SEEK', { position: 999 });
  await app.until((s) => s.queuePosition === 1 && s.currentTrack.videoId === 'second00000');
  app.command('PREVIOUS');
  await app.until((s) => s.queuePosition === 0);
  app.command('NEXT');
  await app.until((s) => s.queuePosition === 1);
  assert.equal(app.state.progress, 0, 'the old track\'s time is not the new one\'s');
  app.command('PREVIOUS');
  await app.until((s) => s.queuePosition === 0);
  app.command('MOVE_QUEUE_ITEM', { fromIndex: 1, toIndex: 0 });
  await app.until((s) => s.queuePosition === 1 && s.queue[0].videoId === 'second00000');
  app.command('SET_QUEUE_POSITION', { position: 0 });
  await app.until((s) => s.currentTrack.videoId === 'second00000');
  app.command('REMOVE_FROM_QUEUE', { index: 1 });
  await app.until((s) => s.queue.length === 1);

  // A track ending with NEXT already waiting advances once.
  app.command('ADD_TO_QUEUE', { track: found.results[0].data });
  await app.until((s) => s.queue.length === 2);
  app.command('SET_QUEUE_POSITION', { position: 0 });
  await app.until((s) => s.queuePosition === 0 && s.isPlaying);
  app.command('SEEK', { position: 999 });
  app.command('NEXT');
  app.command('SET_VOLUME', { volume: 44 });
  await app.until((s) => s.volume === 44);
  assert.equal(app.state.queuePosition, 1);
  assert.equal(app.state.currentTrack?.videoId, 'first000000');
  assert.doesNotMatch(errors, /TypeError/);
  app.command('REMOVE_FROM_QUEUE', { index: 1 });
  await app.until((s) => s.queue.length === 1);

  // A track without a string id never reaches the queue.
  const size = app.state.queue.length;
  for (const track of [null, {}, { videoId: 12 }, { videoId: ['abc'] }]) app.command('ADD_TO_QUEUE', { track });
  app.command('SET_VOLUME', { volume: 33 });
  await app.until((s) => s.volume === 33);
  assert.equal(app.state.queue.length, size);
  assert.doesNotMatch(errors, /TypeError/);

  // Ping is answered, close is echoed.
  const other = connect(port);
  await other.until((s) => 'queue' in s);
  other.frame(9, 'hi');
  assert.deepEqual(await other.next(), { opcode: 10, data: Buffer.from('hi') });
  other.frame(8, [3, 232]);
  assert.equal((await other.next()).opcode, 8);

  // An unmasked or oversized frame ends that connection only.
  for (const [payload, masked, code] of [['{}', false, 1002], ['x'.repeat(65535), true, 1009]]) {
    const bad = connect(port);
    await bad.until((s) => 'queue' in s);
    bad.frame(1, payload, masked);
    const close = await bad.next();
    assert.equal(close.opcode, 8);
    assert.equal(close.data.readUInt16BE(), code);
  }
  app.command('PAUSE');
  await app.until((s) => !s.isPlaying);

  // Run by an app: it ends, and its mpv with it, when the app's end of its
  // input goes.
  const owned = spawn(process.execPath, [here('player.mjs'), '--port', '0', '--exit-with-stdin'], { env });
  const ownedExit = exit(owned);
  assert.match(await Promise.race([output(owned), ownedExit.then((code) => `exit ${code}`)]), /^Listening on /);
  owned.stdin.end();
  assert.equal(await Promise.race([ownedExit, new Promise((resolve) => setTimeout(resolve, 3000, 'still running').unref())]), 0);

  // A second start says it is already running.
  assert.equal(await exit(start(port)), 0);

  // A port another program holds is a failure.
  const taken = net.createServer((socket) => socket.destroy()).listen(0, '127.0.0.1');
  await new Promise((resolve) => taken.once('listening', resolve));
  assert.equal(await exit(start(taken.address().port)), 1);
  taken.close();
  console.log('external-player: ok');
} catch (problem) {
  console.error(problem);
  process.exitCode = 1;
} finally {
  player.kill();
  // Sockets and fake players may still hold the event loop.
  setTimeout(() => process.exit(), 100);
}
