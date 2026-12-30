// The links an agent writes. One to a loopback address is a page of the
// machine the agent runs on: this device would look for it in itself, so the
// app opens it another way (`open`) and the browser is never given it.

import { h } from './dom.js';

// `127.0.0.0/8`, and what reaches the device itself by another name.
const LOOPBACK = /^(?:127\.\d+\.\d+\.\d+|\[::ffff:7f[\da-f]{2}:[\da-f]{1,4}\]|\[::\]|.+\.localhost)$/;
const PAGES = ['localhost', '127.0.0.1', '[::1]', '0.0.0.0'];

// The loopback address `text` as the browser reads it: {port, path}, its page;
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
  return { port: Number(url.port || 80), path: url.pathname + url.search + url.hash };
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
