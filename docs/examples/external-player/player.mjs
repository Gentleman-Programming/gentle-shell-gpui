// SPDX-License-Identifier: MIT
// A reference external player for Gentle Shell GPUI's ♪ button: a loopback
// WebSocket in front of mpv (JSON IPC) and yt-dlp. See README.md. It is an
// example of the protocol (docs/integrations.md, Music), not a product.
import { execFile, spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { accept } from './websocket.mjs';

const { values: options } = parseArgs({
  options: {
    port: { type: 'string', default: '8765' },
    volume: { type: 'string', default: '50' },
    'exit-with-stdin': { type: 'boolean' },
  },
});
// Gentle Shell GPUI's built-in player: the app holds the other end of its
// input, so the player and its mpv end when the app does, however it ends.
if (options['exit-with-stdin']) {
  const gone = () => process.exit();
  process.stdin.on('end', gone).on('error', gone).resume();
}
const NAME = 'gentle-shell external-player example';
// mpv.exe by name: on Windows a bare `mpv` finds the mpv.com wrapper first.
const MPV = process.env.MPV || (process.platform === 'win32' ? 'mpv.exe' : 'mpv');
const YTDLP = process.env.YTDLP || 'yt-dlp';
// yt-dlp needs a JavaScript runtime for YouTube: use the Node running this.
const JS_RUNTIME = `node:${process.execPath}`;
// A .mjs stand-in (test.mjs) is run with Node.
const command = (program, args) =>
  /\.mjs$/.test(program) ? [process.execPath, [program, ...args]] : [program, args];
const clamp = (value, low, high) => Math.min(high, Math.max(low, Number(value) || 0));

let queue = [];
let position = 0; // the current track's index in `queue`
let loaded = null; // mpv's playlist entry id while a track is loaded
let paused = false;
let volume = clamp(options.volume, 0, 100);
let progress = 0;
let duration = 0;
let video = false;
let error = null;

const snapshot = () => ({
  currentTrack: queue[position] ?? null,
  queue,
  queuePosition: position,
  isPlaying: loaded !== null && !paused,
  volume,
  progress: Math.floor(progress),
  duration,
  video,
  error,
});

const clients = new Set();
let sent = {}; // each field as the clients last got it

// Send the fields that changed since the last push.
function push() {
  const changed = {};
  for (const [key, value] of Object.entries(snapshot())) {
    const json = JSON.stringify(value);
    if (json !== sent[key]) [sent[key], changed[key]] = [json, value];
  }
  if (Object.keys(changed).length) {
    for (const client of clients) client.send({ type: 'state-update', state: changed });
  }
}

// mpv, over its JSON IPC.
const folder = process.platform === 'win32' ? null : mkdtempSync(join(tmpdir(), 'external-player-'));
const ipc = folder ? join(folder, 'mpv.sock') : `\\\\.\\pipe\\external-player-${process.pid}`;
const replies = new Map();
let requests = 0;
let socket;
let mpvProcess;

function fail(message) {
  console.error(message);
  process.exit(1);
}
process.on('exit', () => {
  mpvProcess?.kill();
  if (folder) rmSync(folder, { recursive: true, force: true });
});
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit());

function mpv(...args) {
  return new Promise((resolve) => {
    replies.set(++requests, resolve);
    socket.write(JSON.stringify({ command: args, request_id: requests }) + '\n');
  });
}

function onMessage(message) {
  if (message.request_id && replies.has(message.request_id)) {
    replies.get(message.request_id)(message);
    replies.delete(message.request_id);
  } else if (message.event === 'property-change') {
    if (loaded === null || typeof message.data !== 'number') return;
    if (message.name === 'time-pos') progress = Math.max(0, message.data);
    if (message.name === 'duration') duration = Math.round(message.data);
    push();
  } else if (message.event === 'end-file' && message.playlist_entry_id === loaded) {
    // Only the entry we are on: replacing a track also ends the old one.
    if (message.reason === 'eof') {
      // A control already waiting may have moved on by the time this runs.
      const ended = loaded;
      if (position + 1 < queue.length) return void run(() => ended === loaded && inQueue(position + 1) && play(position + 1));
    } else if (message.reason === 'error') {
      error = 'mpv could not play this track (is yt-dlp up to date?)';
    } else return;
    loaded = null;
    progress = 0;
    push();
  } else if (message.event === 'client-message' && message.args?.[0] === 'close-video') {
    void setVideo(false);
  }
}

async function startMpv() {
  const args = [
    '--no-config', '--no-terminal', '--idle=yes', `--input-ipc-server=${ipc}`,
    `--volume=${volume}`, '--vid=no', '--force-window=no',
    '--ytdl-format=bestvideo[height<=?480]+bestaudio/best',
    `--ytdl-raw-options=js-runtimes=${JS_RUNTIME}`,
  ];
  if (process.env.YTDLP) args.push(`--script-opts=ytdl_hook-ytdl_path=${YTDLP}`);
  mpvProcess = spawn(...command(MPV, args), { stdio: 'ignore', windowsHide: true });
  mpvProcess.on('error', (problem) => fail(`Cannot run mpv (${MPV}): ${problem.message}`));
  mpvProcess.on('exit', (code) => fail(`mpv ended (${code})`));
  // The socket or pipe appears a moment after mpv starts.
  for (let tries = 0; !socket; tries++) {
    await new Promise((resolve) => {
      const attempt = net.connect(ipc, () => resolve((socket = attempt)));
      attempt.on('error', () => setTimeout(resolve, 100));
    });
    if (tries > 100) fail('mpv did not open its IPC socket');
  }
  let buffer = '';
  socket.setEncoding('utf8').on('data', (chunk) => {
    const lines = (buffer + chunk).split('\n');
    buffer = lines.pop();
    for (const line of lines) onMessage(JSON.parse(line));
  });
  socket.on('error', () => {});
  await mpv('observe_property', 1, 'time-pos');
  await mpv('observe_property', 2, 'duration');
  // Closing the video window hides the video instead of quitting mpv.
  await mpv('keybind', 'CLOSE_WIN', 'script-message close-video');
}

// ── Controls ──────────────────────────────────────────────────────────────

let turn = Promise.resolve(); // controls run one at a time, in order

function run(step) {
  turn = turn.then(step).then(push).catch((problem) => console.error(problem));
}

async function play(index) {
  loaded = null; // the old track's events no longer count
  position = index;
  paused = false;
  progress = 0;
  duration = queue[index].duration ?? 0;
  error = null;
  await mpv('set_property', 'pause', false);
  const reply = await mpv('loadfile', `https://www.youtube.com/watch?v=${queue[index].videoId}`);
  loaded = reply.data?.playlist_entry_id ?? null;
  push();
}

async function stop() {
  loaded = null;
  progress = duration = 0;
  await mpv('stop');
}

async function setVideo(on) {
  video = on;
  await mpv('set_property', 'force-window', on ? 'yes' : 'no');
  await mpv('set_property', 'vid', on ? 'auto' : 'no');
  push();
}

async function setPaused(value) {
  if (loaded === null) {
    if (!value && queue[position]) await play(position);
    return;
  }
  paused = value;
  await mpv('set_property', 'pause', value);
}

async function seek(seconds) {
  if (loaded === null) return;
  progress = clamp(seconds, 0, duration);
  await mpv('seek', progress, 'absolute');
}

// Only what is rebuilt here reaches the queue, whatever a client sends.
function track(raw) {
  if (typeof raw?.videoId !== 'string' || !/^[\w-]{1,64}$/.test(raw.videoId)) return null;
  const artists = Array.isArray(raw.artists) ? raw.artists : [];
  return {
    videoId: raw.videoId,
    title: String(raw.title ?? ''),
    artists: artists.map((artist) => ({ name: String(artist?.name ?? '') })),
    thumbnail: `https://i.ytimg.com/vi/${raw.videoId}/mqdefault.jpg`,
    duration: clamp(raw.duration, 0, 1e6),
  };
}

const inQueue = (index) => Number.isInteger(index) && index >= 0 && index < queue.length;

const actions = {
  PAUSE: () => setPaused(true),
  RESUME: () => setPaused(false),
  NEXT: () => inQueue(position + 1) && play(position + 1),
  PREVIOUS: () => (inQueue(position - 1) ? play(position - 1) : seek(0)),
  SEEK: (action) => seek(action.position),
  SET_VOLUME: (action) => {
    volume = clamp(action.volume, 0, 100);
    return mpv('set_property', 'volume', volume);
  },
  SET_VIDEO: (action) => setVideo(action.enabled === true),
  async ADD_TO_QUEUE(action) {
    const added = track(action.track);
    if (!added || queue.length >= 200) return;
    queue.push(added);
    if (loaded === null) await play(queue.length - 1);
  },
  async SET_QUEUE_POSITION(action) {
    if (!inQueue(action.position)) return;
    if (action.position === position && loaded !== null) await setPaused(false);
    else await play(action.position);
  },
  MOVE_QUEUE_ITEM({ fromIndex, toIndex }) {
    if (!inQueue(fromIndex) || !inQueue(toIndex)) return;
    const current = queue[position];
    queue.splice(toIndex, 0, ...queue.splice(fromIndex, 1));
    position = queue.indexOf(current);
  },
  async REMOVE_FROM_QUEUE({ index }) {
    if (!inQueue(index)) return;
    const wasCurrent = index === position;
    queue.splice(index, 1);
    if (index < position || position === queue.length) position = Math.max(0, position - 1);
    if (!wasCurrent || loaded === null) return;
    if (inQueue(index)) await play(index);
    else await stop();
  },
};

function search(query) {
  const args = ['--flat-playlist', '-J', '--no-warnings', '--js-runtimes', JS_RUNTIME, `ytsearch10:${query}`];
  return new Promise((resolve, reject) => {
    execFile(...command(YTDLP, args), { timeout: 14_000, maxBuffer: 8 << 20, windowsHide: true }, (problem, out) => {
      if (problem) return reject(new Error('yt-dlp search failed'));
      const results = JSON.parse(out).entries.flatMap((entry) => {
        const data = track({ ...entry, videoId: entry.id, artists: [{ name: entry.channel ?? entry.uploader }] });
        return data ? [{ type: 'song', data }] : [];
      });
      resolve(results);
    });
  });
}

let ready;

function receive(text, client) {
  let message;
  try {
    message = JSON.parse(text);
  } catch {
    return;
  }
  if (message?.type === 'command' && Object.hasOwn(actions, message.action?.category)) {
    run(() => actions[message.action.category](message.action));
  } else if (message?.type === 'search-request' && typeof message.query === 'string') {
    // Each answer says its query; one client's searches also answer in order,
    // for apps that don't read it.
    client.searches = (client.searches ?? Promise.resolve()).then(async () => {
      try {
        client.send({ type: 'search-results', query: message.query, results: await search(message.query.slice(0, 200)) });
      } catch (problem) {
        client.send({ type: 'error', error: problem.message });
        client.send({ type: 'search-results', query: message.query, results: [] });
      }
    });
  }
}

const server = http.createServer((request, response) => response.end(NAME));
server.on('upgrade', async (request, connection) => {
  connection.on('error', () => {}); // it may reset while mpv is starting
  await ready;
  if (connection.destroyed) return; // gone meanwhile: its 'close' already fired
  push(); // bring the others up to date before the newcomer gets everything
  const client = accept(request, connection, receive);
  if (!client) return;
  clients.add(client);
  client.onclose = () => clients.delete(client);
  client.send({ type: 'state-update', state: snapshot() });
});

// Exit 0 when this player is already there, so it works as a start command.
server.on('error', (problem) => {
  const taken = () => fail(`Port ${options.port} is not available: ${problem.message}`);
  if (problem.code !== 'EADDRINUSE') return taken();
  http.get({ host: '127.0.0.1', port: options.port, timeout: 2000 }, (response) => {
    let body = '';
    response.on('data', (chunk) => (body += chunk));
    response.on('end', () => (body === NAME ? process.exit(0) : taken()));
  }).on('error', taken).on('timeout', taken);
});

server.listen(Number(options.port), '127.0.0.1', () => {
  ready = startMpv();
  console.log(`Listening on ws://127.0.0.1:${server.address().port}/ws`);
});
