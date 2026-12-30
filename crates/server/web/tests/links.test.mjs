// The local addresses an agent writes: `node --test crates/server/web/tests/links.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';

import { localAddress } from '../links.js';
import { markdown } from '../rich.js';
import { surface } from '../surfaces.js';

class FakeNode {
  get textContent() { return this.data ?? this.childNodes.map((n) => n.textContent).join(''); }
}
class FakeText extends FakeNode {
  constructor(data) { super(); this.data = data; }
}
class FakeElement extends FakeNode {
  constructor(tag) { super(); Object.assign(this, { tagName: tag.toUpperCase(), attrs: new Map(), childNodes: [], listeners: {}, className: '' }); }
  setAttribute(name, value) { this.attrs.set(name, String(value)); }
  getAttribute(name) { return this.attrs.get(name) ?? null; }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  fire(type, event = {}) { for (const fn of this.listeners[type] || []) fn({ type, preventDefault() {}, ...event }); }
  append(...nodes) { this.childNodes.push(...nodes.map((n) => (n instanceof FakeNode ? n : new FakeText(String(n))))); }
}
const all = (el) => [el, ...(el.childNodes || []).flatMap(all)];
const withDom = (t) => {
  globalThis.Node = FakeNode;
  globalThis.document = { createElement: (x) => new FakeElement(x), createElementNS: (_, x) => new FakeElement(x) };
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
};
const links = (el) => all(el).filter((n) => n.tagName === 'A');
const drawn = (nodes) => {
  const root = new FakeElement('div');
  root.append(...nodes);
  return root;
};

test('a page of a loopback address is its port, 80 without one, its path, query and fragment', () => {
  for (const [address, port, path] of [
    ['http://localhost:5173', 5173, '/'],
    ['http://localhost', 80, '/'],
    ['http://127.0.0.1:8000/docs?a=1&b=%20#top', 8000, '/docs?a=1&b=%20#top'],
    ['http://[::1]:3000/x', 3000, '/x'],
    ['http://0.0.0.0:4000/', 4000, '/'],
    // As the browser reads them, not as they are written.
    ['HTTP://LocalHost:80/A b', 80, '/A%20b'],
    ['http://localhost.:5173/', 5173, '/'],
    ['http://127.1:5173/', 5173, '/'],
    ['http://2130706433:5173/', 5173, '/'],
    ['http:///localhost:5173/ñ', 5173, '/%C3%B1'],
    ['http://local\thost:5173/a/../b', 5173, '/b'],
  ]) assert.deepEqual(localAddress(address), { port, path }, address);
});

test('the other addresses that reach the device itself are told apart, with why they don’t open', () => {
  for (const [address, reason, origin] of [
    ['https://localhost:5173/a', 'https', 'https://localhost:5173'],
    ['https://127.0.0.1', 'https', 'https://127.0.0.1'],
    ['http://app.localhost:3000/a', 'host', 'http://app.localhost:3000'],
    ['http://127.0.0.2:3000', 'host', 'http://127.0.0.2:3000'],
    ['http://[::]:8000/', 'host', 'http://[::]:8000'],
    ['http://[::ffff:127.0.0.1]:8000/', 'host', 'http://[::ffff:7f00:1]:8000'],
    ['http://me:secret@localhost:3000/', 'user', 'http://localhost:3000'],
    ['http://example.com@127.0.0.1:3000/', 'user', 'http://127.0.0.1:3000'],
  ]) assert.deepEqual(localAddress(address), { reason, address: origin }, address);
});

test('any other address isn’t local', () => {
  for (const address of ['https://example.com', 'http://localhost.example.com:5173', 'http://localhost@example.com/', 'http://example.com/?u=http://localhost:5173',
    'http://192.168.1.4:5173', 'http://studio:5173', 'https://studio.tail.ts.net', 'http://128.0.0.1', 'http://notlocalhost', 'mailto:me@localhost', 'ftp://localhost',
    'localhost:5173', 'http://localhost:${PORT}', 'http://localhost:PORT', 'http://localhost:70000', 'http://', '', null]) assert.equal(localAddress(address), null, String(address));
});

test('in markdown a local address is a link with no address of its own, that hands its page over', (t) => {
  withDom(t);
  const opened = [];
  const root = drawn(markdown('See [**the app**](http://localhost:5173/a#b), <http://127.0.0.1:1>, http://[::1]. and http://[::1]:3000/x.\n\n- http://0.0.0.0:2\n\n| a |\n| - |\n| http://localhost:3 |\n\n> # http://localhost:4', (local) => opened.push(local)));
  assert.deepEqual(links(root).map((a) => a.textContent), ['the app', 'http://127.0.0.1:1', 'http://[::1]', 'http://[::1]:3000/x', 'http://0.0.0.0:2', 'http://localhost:3', 'http://localhost:4']);
  for (const a of links(root)) {
    assert.deepEqual([...a.attrs], [['role', 'link'], ['tabindex', '0']], 'nothing for the browser’s own menu or a middle click to open');
    a.fire('click');
  }
  assert.deepEqual(opened.map(({ port }) => port), [5173, 1, 80, 3000, 2, 3, 4]);
  assert.equal(opened[0].path, '/a#b');
  // From the keyboard: Enter, once however long it is held.
  const [first] = links(root);
  let prevented = 0;
  const press = (key, repeat = false) => first.fire('keydown', { key, repeat, preventDefault() { prevented += 1; } });
  press('Tab');
  press('Enter');
  press('Enter', true);
  assert.deepEqual([opened.length, prevented], [8, 1]);
});

test('a link’s label never opens another page than its own', (t) => {
  withDom(t);
  const opened = [];
  const root = drawn(markdown('[https://example.com](http://localhost:1) [http://localhost:2](http://localhost:2) [http://localhost:3](https://example.com) http://localhost:<port>', (local) => opened.push(local.port)));
  assert.deepEqual(links(root).map((a) => [a.textContent, a.getAttribute('href')]), [['https://example.com', null], ['http://localhost:2', null], ['http://localhost:3', 'https://example.com']]);
  for (const a of links(root)) a.fire('click');
  assert.deepEqual(opened, [1, 2]);
  assert.match(root.textContent, /http:\/\/localhost:<port>$/);
});

test('every other link of the markdown is as it was, and with nobody to open them local ones are text', (t) => {
  withDom(t);
  const others = '[a](https://example.com/x) <http://studio:5173> http://192.168.1.4:3000/, [m](mailto:me@example.com)';
  for (const open of [() => assert.fail('not local'), undefined]) {
    const root = drawn(markdown(others, open));
    assert.deepEqual(links(root).map((a) => [a.getAttribute('href'), a.getAttribute('target'), a.getAttribute('rel')]),
      ['https://example.com/x', 'http://studio:5173', 'http://192.168.1.4:3000/', 'mailto:me@example.com'].map((href) => [href, '_blank', 'noopener noreferrer']));
    for (const a of links(root)) a.fire('click');
  }
  const alone = drawn(markdown('[the app](https://localhost:5173)'));
  assert.deepEqual([links(alone), alone.textContent], [[], 'the app']);
});

test('a table the agent draws has its local addresses open alike', (t) => {
  withDom(t);
  const opened = [];
  const spec = { columns: [{ key: 'url', type: 'link' }], rows: ['http://localhost:5173/a', 'https://example.com'].map((url) => ({ cells: { url } })) };
  const root = surface({ id: 't', kind: 'table', spec }, { openLocal: (local) => opened.push(local) });
  assert.deepEqual(links(root).map((a) => a.getAttribute('href')), [null, 'https://example.com']);
  links(root)[0].fire('click');
  assert.deepEqual(opened, [{ port: 5173, path: '/a' }]);
});
