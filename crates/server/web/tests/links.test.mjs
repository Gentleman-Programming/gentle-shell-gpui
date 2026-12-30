// The local addresses an agent writes: `node --test crates/server/web/tests/links.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';

import { localAddress, outputLinks } from '../links.js';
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
  ]) assert.deepEqual(localAddress(address), { port, path, url: new URL(address).href }, address);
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
  assert.deepEqual(opened.map(({ port, path }) => ({ port, path })), [{ port: 5173, path: '/a' }]);
});

const ESC = '\u001b';
const outputOf = (text, opened = []) => {
  const root = drawn(outputLinks(text, (local) => opened.push(local)));
  assert.equal(root.textContent, text, 'what it says is untouched');
  return root;
};

test('in a tool’s output only the local addresses are links, without what is around them', (t) => {
  withDom(t);
  for (const [text, ...found] of [
    ['  ➜  Local:   http://localhost:5173/\n  ➜  Network: http://192.168.1.4:5173/', 'http://localhost:5173/'],
    ['Listening on http://127.0.0.1:8000.', 'http://127.0.0.1:8000'],
    ['(http://localhost:1), "http://localhost:2/a?b=1#c"; \'http://[::1]:3\', `http://0.0.0.0:4`! <http://localhost:5> [http://localhost:6]', 'http://localhost:1', 'http://localhost:2/a?b=1#c', 'http://[::1]:3', 'http://0.0.0.0:4', 'http://localhost:5', 'http://localhost:6'],
    ['“http://localhost:1” «http://localhost:2» **http://localhost:3** http://localhost:4…', 'http://localhost:1', 'http://localhost:2', 'http://localhost:3', 'http://localhost:4'],
    ['at http://[::1]. Or http://localhost: here', 'http://[::1]', 'http://localhost'],
    ['[docs](http://localhost:8/docs), {"url":"http://localhost:9/\\n"}', 'http://localhost:8/docs', 'http://localhost:9/'],
    ['ORIGINS=http://localhost:1,http://localhost:2/;http://example.com', 'http://localhost:1', 'http://localhost:2/'],
    ['https://localhost:3000 http://app.localhost:1', 'https://localhost:3000', 'http://app.localhost:1'],
    [`${ESC}[32m➜${ESC}[39m ${ESC}[36mhttp://localhost:5173/${ESC}[39m${ESC}[1m.${ESC}[22m`, 'http://localhost:5173/'],
    // Vite prints its port in bold.
    [`${ESC}[36mhttp://localhost:${ESC}[1m5173${ESC}[22m/${ESC}[39m`, `http://localhost:${ESC}[1m5173${ESC}[22m/`],
    // Ports to be filled in, and addresses that aren’t local.
    ['http://localhost:${PORT} http://localhost:$PORT/a http://localhost:PORT http://localhost:<port> http://localhost:{port} http://localhost:%d http://localhost:*'],
    ['"http://localhost:" + port, `http://localhost:`'],
    [`http://localhost:${ESC}[1m<port>`],
    ['https://example.com/?next=http://localhost:5173 localhost:5173 http://studio:5173 http://localhost.example.com ws://localhost:1 http://'],
  ]) assert.deepEqual(links(outputOf(text)).map((a) => a.textContent), found, text);
});

test('a link of an output opens as those of the markdown, and the rest stays text', (t) => {
  withDom(t);
  const opened = [];
  const root = outputOf(`<img src=x onerror=alert(1)> [a](https://example.com) http://localhost:${ESC}[1m5173${ESC}[22m/x <b>`, opened);
  assert.deepEqual(all(root).filter((n) => n.tagName).map((n) => n.tagName), ['DIV', 'A']);
  assert.deepEqual([...links(root)[0].attrs], [['role', 'link'], ['tabindex', '0']]);
  links(root)[0].fire('click');
  assert.deepEqual(opened.map(({ port, path }) => ({ port, path })), [{ port: 5173, path: '/x' }]);
  assert.deepEqual(outputLinks('http://localhost:5173'), ['http://localhost:5173'], 'nobody to open it');
});

test('reading an output costs as much more as it is longer, whatever it says', (t) => {
  withDom(t);
  const best = (text) => Math.min(...Array.from({ length: 5 }, () => {
    const began = performance.now();
    outputLinks(text, () => {});
    return performance.now() - began;
  }));
  const [size, times] = [2_000, 16];
  const alike = ['x', 'http://', 'http://localhost:', 'https://example.com/a,', 'http://localhost:1/)))).', `http://localhost${ESC}[1m`, 'GET /index.html 200\n'].map((piece) => ['', piece]);
  const after = [')', '.', `${ESC}[1m`, 'a.'].map((piece) => ['http://localhost:1/', piece]);
  for (const [start, piece] of [...alike, ...after]) {
    const [short, long] = [size, size * times].map((letters) => best(start + piece.repeat(letters / piece.length)));
    // In step with the length it is 16 times; with its square, 256. No clock
    // tells less than 0.05 ms well.
    const ratio = long / Math.max(short, 0.05);
    assert.ok(ratio < 100, `${JSON.stringify(start + piece)}: ${ratio} times`);
  }
});

test('inline code that is all one local address opens as a link, still as code', (t) => {
  withDom(t);
  const opened = [];
  const root = drawn(markdown('Run `http://localhost:5173/a?b=1#c`.\n\n- **`http://[::1]:2`**\n\n| `http://0.0.0.0:3` |\n| - |\n\n> # `http://127.0.0.1`', (local) => opened.push(local)));
  assert.deepEqual(links(root).map((a) => [a.childNodes[0].tagName, a.textContent]),
    [['CODE', 'http://localhost:5173/a?b=1#c'], ['CODE', 'http://[::1]:2'], ['CODE', 'http://0.0.0.0:3'], ['CODE', 'http://127.0.0.1']]);
  for (const a of links(root)) {
    assert.deepEqual([...a.attrs], [['role', 'link'], ['tabindex', '0']]);
    a.fire('click');
  }
  assert.deepEqual(opened.map(({ port, path }) => ({ port, path })), [{ port: 5173, path: '/a?b=1#c' }, { port: 2, path: '/' }, { port: 3, path: '/' }, { port: 80, path: '/' }]);
});

test('any other code stays code, and in a link’s label it is no second link', (t) => {
  withDom(t);
  const code = (text, open = () => {}) => drawn(markdown(text, open));
  for (const text of ['curl http://localhost:5173', 'http://localhost:5173 ', ' http://localhost:5173', 'http://localhost:5173/ -v', 'http://localhost:5173.', '"http://localhost:5173"',
    'http://localhost:1,http://localhost:2', 'http://localhost:1 http://localhost:2', 'http://localhost:', 'http://localhost:<port>', 'http://localhost:${PORT}', 'localhost:5173',
    'https://localhost:5173', 'http://app.localhost:1', 'http://me:pw@localhost:1', 'https://example.com', 'http://studio:5173']) {
    const root = code(`\`${text}\``);
    assert.deepEqual([links(root), all(root).filter((n) => n.tagName === 'CODE').map((n) => n.textContent)], [[], [text]], text);
  }
  assert.deepEqual(links(code('```\nhttp://localhost:5173\n```')), [], 'a code block');
  assert.deepEqual(links(code('`http://localhost:5173`', null)), [], 'nobody to open it');
  for (const [url, href] of [['http://localhost:2', null], ['https://example.com', 'https://example.com']]) {
    assert.deepEqual(links(code(`[\`http://localhost:1\`](${url})`)).map((a) => a.getAttribute('href')), [href]);
  }
});
