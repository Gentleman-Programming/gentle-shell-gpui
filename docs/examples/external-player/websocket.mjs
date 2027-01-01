// SPDX-License-Identifier: MIT
// Just enough of the WebSocket protocol (RFC 6455) for the example: the
// server handshake, unfragmented text frames, ping and close.
import { createHash } from 'node:crypto';

const GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';
const MAX_FRAME = 64 * 1024; // what a client may send; controls are tiny
const [TEXT, CLOSE, PING, PONG] = [1, 8, 9, 10];
const LOCAL_HOSTS = ['localhost', '127.0.0.1', '[::1]'];

// Web pages always send an Origin, so this keeps other sites out. Native
// clients such as Gentle Shell send none.
function allowed(origin) {
  if (origin === undefined) return true;
  try {
    return LOCAL_HOSTS.includes(new URL(origin).hostname);
  } catch {
    return false;
  }
}

function frame(opcode, data) {
  const size = data.length;
  const header = Buffer.alloc(size < 126 ? 2 : size < 65536 ? 4 : 10);
  header[0] = 128 | opcode; // FIN
  header[1] = size < 126 ? size : size < 65536 ? 126 : 127;
  if (header.length === 4) header.writeUInt16BE(size, 2);
  if (header.length === 10) header.writeBigUInt64BE(BigInt(size), 2);
  return Buffer.concat([header, data]);
}

/**
 * Answer an HTTP server's 'upgrade' event. Returns `{ send(object), onclose }`,
 * or null when the request was refused. `receive` gets each text message.
 */
export function accept(request, socket, receive) {
  socket.on('error', () => {});
  const key = request.headers['sec-websocket-key'];
  if (!key || !allowed(request.headers.origin)) {
    socket.end('HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n');
    return null;
  }
  const answer = createHash('sha1').update(key + GUID).digest('base64');
  socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n' +
    `Sec-WebSocket-Accept: ${answer}\r\n\r\n`);

  const client = {
    send: (object) => socket.writable && socket.write(frame(TEXT, Buffer.from(JSON.stringify(object)))),
    onclose: () => {},
  };
  const close = (code) => {
    const status = Buffer.alloc(2);
    status.writeUInt16BE(code);
    socket.end(frame(CLOSE, status));
    socket.removeAllListeners('data');
    socket.resume(); // drain, so the close frame is not lost to a reset
  };
  let buffer = Buffer.alloc(0);
  socket.on('data', (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
    while (buffer.length >= 2 && socket.writable) {
      const opcode = buffer[0] & 15;
      let size = buffer[1] & 127;
      let at = 2;
      // Clients must mask; this example takes whole frames only.
      if (!(buffer[1] & 128) || (buffer[0] & 0x70)) return close(1002);
      if (!(buffer[0] & 128) || opcode === 0) return close(1003);
      if (size === 127) return close(1009);
      if (size === 126) {
        if (buffer.length < 4) return;
        size = buffer.readUInt16BE(2);
        at = 4;
      }
      // The frame cap counts the header too.
      if (at + 4 + size > MAX_FRAME) return close(1009);
      if (buffer.length < at + 4 + size) return;
      const mask = buffer.subarray(at, at + 4);
      const data = Buffer.from(buffer.subarray(at + 4, at + 4 + size));
      for (let i = 0; i < size; i++) data[i] ^= mask[i % 4];
      buffer = buffer.subarray(at + 4 + size);
      if (opcode === TEXT) receive(data.toString(), client);
      else if (opcode === PING) socket.write(frame(PONG, data));
      else if (opcode === CLOSE) return close(1000);
    }
  });
  socket.on('close', () => client.onclose());
  return client;
}
