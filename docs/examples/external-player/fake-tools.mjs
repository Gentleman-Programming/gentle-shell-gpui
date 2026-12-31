// SPDX-License-Identifier: MIT
// Stand-ins for mpv and yt-dlp, used only by test.mjs: no audio, no network.
import net from 'node:net';

const args = process.argv.slice(2);
if (args.some((arg) => arg.startsWith('ytsearch'))) {
  // yt-dlp --flat-playlist -J ytsearch10:<query>
  const entry = (id, title) => ({ id, title, channel: 'Fake artist', duration: 120 });
  process.stdout.write(JSON.stringify({ entries: [entry('first000000', 'First'), entry('second00000', 'Second')] }));
} else {
  // mpv's JSON IPC: the commands player.mjs sends, and the events it listens to.
  const path = args.find((arg) => arg.startsWith('--input-ipc-server=')).split('=')[1];
  let entry = 0;
  const observed = new Set();
  net.createServer((socket) => {
    const send = (message) => socket.write(JSON.stringify(message) + '\n');
    const change = (name, data) => observed.has(name) && send({ event: 'property-change', name, data });
    let buffer = '';
    socket.on('data', (chunk) => {
      buffer += chunk;
      const lines = buffer.split('\n');
      buffer = lines.pop();
      for (const line of lines) {
        const { command, request_id } = JSON.parse(line);
        const [name, key, value] = command;
        send({ error: 'success', request_id, data: name === 'loadfile' ? { playlist_entry_id: ++entry } : null });
        if (name === 'observe_property') observed.add(value);
        if (name === 'set_property') change(key, value);
        // Like mpv, the old track can still report its time before it is replaced.
        if (key === 'pause' && entry) change('time-pos', 55);
        if (name === 'seek') {
          change('time-pos', key);
          if (key >= 120) send({ event: 'end-file', reason: 'eof', playlist_entry_id: entry });
        }
        if (name === 'loadfile') {
          change('duration', 120);
          change('time-pos', 0);
        }
      }
    });
    socket.on('close', () => process.exit(0));
  }).listen(path);
}
