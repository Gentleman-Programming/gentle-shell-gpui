// The links an agent writes. One to a loopback address is a page of the
// machine the agent runs on: this device would look for it in itself, so the
// app opens it another way (`open`) and the browser is never given it.

import { h } from './dom.js';

// `127.0.0.0/8`, and what reaches the device itself by another name.
const LOOPBACK = /^(?:127\.\d+\.\d+\.\d+|\[::ffff:7f[\da-f]{2}:[\da-f]{1,4}\]|\[::\]|.+\.localhost)$/;
const PAGES = ['localhost', '127.0.0.1', '[::1]', '0.0.0.0'];

// The loopback address `text` as the browser reads it: {port, path, url}, its page;
// or {reason, address}, why it has none to open and which it is. Null when it
// is any other address, or none.
export function localAddress(text) {
  let url;
  try {
    url = new URL(text);
  } catch {
    return null;
  }
  const host = url.hostname.replace(/\.$/, '');
  const page = PAGES.includes(host);
  if (!/^https?:$/.test(url.protocol) || !(page || LOOPBACK.test(host))) return null;
  const reason = url.username || url.password ? 'user' : url.protocol === 'https:' ? 'https' : page ? null : 'host';
  if (reason) return { reason, address: url.origin };
  return { port: Number(url.port || 80), path: url.pathname + url.search + url.hash, url: url.href };
}

// The link to `local` (localAddress). With no `href`, neither its menu, a
// middle click nor a long press leads to this device's own port.
export function localLink(local, label, open) {
  const go = () => open(local);
  return h('a', { role: 'link', tabindex: '0', onclick: go, onkeydown: (event) => {
    if (event.key !== 'Enter' || event.repeat) return;
    event.preventDefault();
    go();
  } }, label);
}

// The link to `url`, an http(s) or mailto one. Without `open` a local one is
// only its label.
export function linkTo(url, label, open) {
  const local = localAddress(url);
  if (local) return open ? localLink(local, label, open) : h('span', {}, label);
  return h('a', { href: url, target: '_blank', rel: 'noopener noreferrer' }, label);
}

// An address in plain text: up to a space, a quote, `<`, `>`, `|`, `\` or a
// control character, and without the punctuation it ends with. A terminal's
// colors may be inside it (Vite's port is in bold), never at its end. Bounded,
// so no text makes it slow.
const COLOR = String.raw`\x1b\[[\d;:]*[A-Za-z]`;
const MARK = String.raw`.,;:!?…()\[\]{}*`;
const ADDRESS = new RegExp(String.raw`https?:\/\/(?:\[::1\])?(?:(?![)\],;]{1,4}https?:)(?:${COLOR}|[${MARK}]){0,64}[^\s<>"'\x60|\\“”‘’«»\x00-\x1f\x7f${MARK}]){0,2048}`, 'gi');
const LONGEST = 2048;
// A host with nothing after it, and what follows one whose port is to be
// filled in: `http://localhost:<port>`, `"http://localhost:" + port`.
const HOST_ALONE = /^https?:\/\/(?:[^/?#:]+|\[::1\])$/i;
const NO_PORT = new RegExp(String.raw`(?:${COLOR})*:(?:${COLOR})*[^\s\x1b]`, 'y');

// The page of `text` when all of it is one local address that opens, or null.
export function onlyLocal(text) {
  const [found] = text.match(ADDRESS) || [];
  const local = found === text && localAddress(text);
  return local && !local.reason ? local : null;
}

// `text`, a tool's output, as strings and the links to its local addresses,
// opened by `open`. Nothing else in it is one, and none of it is changed.
export function outputLinks(text, open) {
  if (!open) return [text];
  const out = [];
  let last = 0;
  for (const { 0: found, index } of text.matchAll(ADDRESS)) {
    const end = index + found.length;
    const address = found.replace(new RegExp(COLOR, 'g'), '');
    const local = found.length > LONGEST ? null : localAddress(address);
    NO_PORT.lastIndex = end;
    if (!local || (HOST_ALONE.test(address) && NO_PORT.test(text))) continue;
    out.push(text.slice(last, index), localLink(local, found, open));
    last = end;
  }
  out.push(text.slice(last));
  return out;
}
