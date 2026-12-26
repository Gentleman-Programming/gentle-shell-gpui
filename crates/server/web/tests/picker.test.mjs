// The element picker the preview gateway adds to pages: `node --test crates/server/web/tests/picker.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('../picker.js', import.meta.url), 'utf8');

// The picker outside a page: its helpers.
function helpers() {
  const sandbox = { URL };
  vm.runInNewContext(source, sandbox);
  return sandbox.gentlePicker;
}
const picker = helpers();
// Plain data, out of the picker's own realm.
const plain = (value) => JSON.parse(JSON.stringify(value));

// Just enough of an element tree: tags, ids, classes, text, parents.
function tree(spec, parent = null, doc = { all: [] }) {
  const [tag, props = {}, ...kids] = spec;
  const el = {
    nodeType: 1,
    tagName: tag.toUpperCase(),
    id: props.id || '',
    className: props.class || '',
    attrs: props.attrs || {},
    ownText: props.text || '',
    parentElement: parent,
    children: [],
    ownerDocument: doc.document,
    getAttribute(name) { return this.attrs[name] ?? null; },
    get textContent() { return this.ownText + this.children.map((c) => c.textContent).join(''); },
  };
  if (!doc.document) {
    doc.document = { getElementById: (id) => doc.all.find((x) => x.id === id) || null };
    el.ownerDocument = doc.document;
  }
  doc.all.push(el);
  for (const kid of kids) el.children.push(tree(kid, el, doc));
  return el;
}
const find = (el, test) => (test(el) ? el : el.children.map((c) => find(c, test)).find(Boolean) || null);
const byText = (root, text) => find(root, (el) => el.ownText === text);

test('a picked element is named by a selector from its nearest id, or from body', () => {
  const page = tree(['html', {},
    ['body', {},
      ['main', {},
        ['ul', { class: 'list' },
          ['li', {}, ['a', { text: 'one' }]],
          ['li', {}, ['a', { class: 'btn  primary extra', text: 'two' }]]],
        ['p', { text: 'only p' }]],
      ['section', { id: 'app' },
        ['div', { class: 'card' }],
        ['div', { class: 'card' }, ['button', { text: 'Save' }]]],
      ['div', { id: 'dup' }],
      ['div', { id: 'dup' }, ['span', { text: 'in dup' }]],
      ['div', { id: '1st', class: 'md:flex w-1/2' }, ['i', { text: 'odd' }]]]]);
  const body = page.children[0];
  assert.equal(picker.selectorOf(byText(page, 'two')), 'body > main > ul.list > li:nth-of-type(2) > a.btn.primary');
  assert.equal(picker.selectorOf(byText(page, 'only p')), 'body > main > p');
  assert.equal(picker.selectorOf(byText(page, 'Save')), '#app > div.card:nth-of-type(2) > button');
  assert.equal(picker.selectorOf(find(page, (el) => el.id === 'app')), '#app');
  // An id another element has first names nothing alone.
  assert.equal(picker.selectorOf(byText(page, 'in dup')), 'body > div:nth-of-type(2) > span');
  assert.equal(picker.selectorOf(byText(page, 'odd')), '#\\31 st > i');
  assert.equal(picker.selectorOf(body), 'body');
  assert.equal(picker.selectorOf(page), 'html');
  // Deep down, it stops climbing.
  let deep = ['b', { text: 'deep' }];
  for (let i = 0; i < 10; i++) deep = ['div', {}, deep];
  const nested = tree(['body', {}, deep]);
  assert.equal(picker.selectorOf(byText(nested, 'deep')).split(' > ').length, 6);
  assert.equal(picker.cssIdent('md:flex w-1/2'), 'md\\:flex\\ w-1\\/2');
  assert.equal(picker.cssIdent('-'), '\\-');
  assert.equal(picker.cssIdent('-2x'), '-\\32 x');
  assert.equal(picker.cssIdent('añø_-ok'), 'añø_-ok');
});

test('a selector names an element as CSS reads it, and stays short', () => {
  // A class ends at ASCII whitespace alone: a no-break space is part of one.
  const page = tree(['body', {}, ['button', { class: 'buy\u00a0primary\u2003x\tbig\nred', text: 'Buy' }]]);
  assert.equal(picker.selectorOf(byText(page, 'Buy')), 'body > button.buy\u00a0primary\u2003x.big');
  // An id or a class too long names nothing; the others do, or its place.
  const long = 'x'.repeat(201);
  const wide = tree(['body', {}, ['p', {}], ['p', { id: long, class: `${long} a ${long} b c`, text: 'long' }]]);
  assert.equal(picker.selectorOf(byText(wide, 'long')), 'body > p.a.b:nth-of-type(2)');
  assert.equal(picker.selectorOf(byText(tree(['body', {}, ['p', { id: 'i'.repeat(200), text: 'ok' }]]), 'ok')), `#${'i'.repeat(200)}`);
  // It stops climbing before it grows too long, never cut inside a name.
  const big = 'y'.repeat(200);
  let deep = ['b', { text: 'deep' }];
  for (let i = 0; i < 5; i++) deep = ['div', { class: `${big} ${big}z` }, deep];
  const selector = picker.selectorOf(byText(tree(['body', {}, deep]), 'deep'));
  assert.ok(selector.length <= 1000, String(selector.length));
  assert.match(selector, /^div\.y{200} > .* > b$/);
});

test('only the phone on this page’s own host name may switch the picker', () => {
  for (const origin of ['https://box.tail1.ts.net', 'https://box.tail1.ts.net:8443', 'http://box.tail1.ts.net:47472']) {
    assert.equal(picker.acceptsParent(origin, 'box.tail1.ts.net'), true, origin);
  }
  for (const origin of ['https://other.tail1.ts.net', 'https://box.tail1.ts.net.evil.example', 'https://evil.example', 'null', '', 'file://', 'javascript:alert(1)', 'https://box.tail1.ts.net/', undefined, 42]) {
    assert.equal(picker.acceptsParent(origin, 'box.tail1.ts.net'), false, String(origin));
  }
  assert.equal(picker.acceptsParent('https://box.tail1.ts.net', ''), false);
  assert.deepEqual(plain(picker.pickRequest({ type: 'gentle-pick', on: true, ask: 1 })), { on: true, ask: 1 });
  assert.deepEqual(plain(picker.pickRequest({ type: 'gentle-pick', on: false, ask: 2 })), { on: false, ask: 2 });
  for (const not of [{ type: 'gentle-pick', ask: 1 }, { type: 'gentle-pick', on: 'yes', ask: 1 }, { type: 'gentle-pick', on: true }, { type: 'gentle-pick', on: true, ask: '1' }, { type: 'other', on: true, ask: 1 }, 'gentle-pick', null, undefined]) {
    assert.equal(picker.pickRequest(not), null, JSON.stringify(not));
  }
});

test('what a picked element tells the phone: its selector, tag, text within 200 characters and the page', () => {
  const page = tree(['body', {},
    ['h1', { text: '  Hello\n\n   world  ' }],
    ['p', { text: 'x'.repeat(500) }],
    ['img', { attrs: { alt: 'A cat' } }],
    ['input', { attrs: { placeholder: 'Email' } }]]);
  const [h1, p, img, input] = page.children;
  input.value = 'typed secret';
  assert.deepEqual(plain(picker.pickedMessage(h1, 'https://box.ts.net:8443/docs?a=1')),
    { type: 'gentle-picked', selector: 'body > h1', tag: 'h1', text: 'Hello world', url: 'https://box.ts.net:8443/docs?a=1' });
  const long = picker.pickedMessage(p, 'https://box.ts.net:8443/').text;
  assert.equal([...long].length, 200);
  assert.ok(long.endsWith('…'));
  assert.equal(picker.pickedMessage(img, 'u').text, 'A cat');
  assert.equal(picker.pickedMessage(input, 'u').text, 'Email', 'never what was typed');
  assert.equal(picker.clipText('é'.repeat(200)), 'é'.repeat(200));
});

// The picker in a framed page: a window, its parent, a document.
function framed(hostname = 'box.tail1.ts.net', extra = {}) {
  const listeners = new Map();
  const posted = [];
  const parent = { postMessage: (message, origin) => posted.push([message, origin]) };
  const added = [];
  const box = { style: {}, remove() { box.removed = true; } };
  const window = {
    parent,
    addEventListener: (type, fn) => listeners.set(type, [...(listeners.get(type) || []), fn]),
    removeEventListener: (type, fn) => listeners.set(type, (listeners.get(type) || []).filter((x) => x !== fn)),
  };
  const document = {
    createElement: () => box,
    body: { appendChild: (el) => added.push(el) },
    elementFromPoint: () => null,
  };
  const sandbox = { URL, window, document, location: { hostname, href: `https://${hostname}:8443/page` }, ...extra };
  vm.runInNewContext(source, sandbox);
  const fire = (type, event) => {
    for (const fn of listeners.get(type) || []) fn({ type, preventDefault() { event.prevented = true; }, stopPropagation() {}, stopImmediatePropagation() { event.stopped = true; }, ...event });
    return event;
  };
  return { sandbox, parent, posted, listeners, fire, added, box };
}

test('framed, the picker waits to be asked by the phone, picks one tapped element, and tells only the phone', () => {
  const page = framed();
  assert.equal(page.sandbox.gentlePicker, undefined, 'a page gets no helpers');
  const phone = 'https://box.tail1.ts.net';
  const el = tree(['body', {}, ['button', { class: 'go', text: 'Buy', attrs: {} }]]).children[0];
  el.getBoundingClientRect = () => ({ left: 1, top: 2, width: 30, height: 40 });

  // Off: a tap is the page's.
  const before = page.fire('click', { target: el });
  assert.equal(before.prevented, undefined);
  // Asked by anyone else: nothing.
  page.fire('message', { data: { type: 'gentle-pick', on: true, ask: 1 }, source: page.parent, origin: 'https://evil.example' });
  page.fire('message', { data: { type: 'gentle-pick', on: true, ask: 1 }, source: {}, origin: phone });
  assert.deepEqual(page.posted, []);
  assert.equal((page.listeners.get('click') || []).length, 0);

  // Asked by the phone: on, and says so to it alone.
  page.fire('message', { data: { type: 'gentle-pick', on: true, ask: 1 }, source: page.parent, origin: phone });
  assert.deepEqual(plain(page.posted), [[{ type: 'gentle-pick-state', on: true, ask: 1 }, phone]]);
  // A touch outlines; the tap is kept from the page and picked.
  page.fire('pointerdown', { target: el });
  assert.equal(page.box.style.display, 'block');
  assert.equal(page.box.style.width, '30px');
  const tap = page.fire('pointerup', { target: el, button: 0 });
  assert.equal(tap.prevented, true);
  assert.equal(tap.stopped, true);
  assert.deepEqual(plain(page.posted[1]), [{ type: 'gentle-picked', selector: 'body > button.go', tag: 'button', text: 'Buy', url: 'https://box.tail1.ts.net:8443/page' }, phone]);
  // What a mouse still sends of that tap (mouseup, then click) is kept from the page too.
  const up = page.fire('mouseup', { target: el });
  assert.equal(up.prevented, true);
  assert.equal(up.stopped, true);
  const trailing = page.fire('click', { target: el });
  assert.equal(trailing.prevented, true);
  assert.equal(trailing.stopped, true);
  // Then off again: the next tap is the page's.
  assert.equal(page.box.removed, true);
  assert.equal(page.fire('click', { target: el }).prevented, undefined);
  assert.equal(page.posted.length, 2);
  // Switched off when asked; each answer names the request it is to.
  page.fire('message', { data: { type: 'gentle-pick', on: true, ask: 2 }, source: page.parent, origin: phone });
  page.fire('message', { data: { type: 'gentle-pick', on: false, ask: 3 }, source: page.parent, origin: phone });
  assert.deepEqual(plain(page.posted.slice(2).map(([m]) => m)), [{ type: 'gentle-pick-state', on: true, ask: 2 }, { type: 'gentle-pick-state', on: false, ask: 3 }]);
  assert.equal(page.fire('click', { target: el }).prevented, undefined);
});

test('on a phone, a touch picks at its end and the page gets the next tap', () => {
  let now = 1000;
  const page = framed('box.tail1.ts.net', { Date: { now: () => now } });
  const phone = 'https://box.tail1.ts.net';
  const el = tree(['body', {}, ['p', { text: 'Hello', attrs: {} }]]).children[0];
  el.getBoundingClientRect = () => ({ left: 0, top: 0, width: 10, height: 10 });
  page.fire('message', { data: { type: 'gentle-pick', on: true, ask: 1 }, source: page.parent, origin: phone });

  // A scroll: the touch outlines, the browser cancels the pointer, nothing is picked.
  assert.equal(page.fire('touchstart', { target: el }).prevented, undefined, 'scrolling stays');
  page.fire('pointerdown', { target: el, button: 0 });
  page.fire('pointercancel', { target: el });
  assert.equal(page.posted.length, 1);

  // A tap, in a phone browser's order: pointerup (the pick), then touchend,
  // kept from the page (so the browser makes no click of it).
  page.fire('touchstart', { target: el });
  page.fire('pointerdown', { target: el, button: 0 });
  const end = page.fire('pointerup', { target: el, button: 0 });
  assert.equal(end.prevented, true);
  assert.deepEqual(plain(page.posted[1]), [{ type: 'gentle-picked', selector: 'body > p', tag: 'p', text: 'Hello', url: 'https://box.tail1.ts.net:8443/page' }, phone]);
  const touchend = page.fire('touchend', { target: el });
  assert.equal(touchend.prevented, true, 'the picking tap never reaches the page');
  assert.equal(touchend.stopped, true);

  // No click came; the user's next tap, a while later, is the page's.
  now += 5000;
  assert.equal(page.fire('touchend', { target: el }).prevented, undefined);
  assert.equal(page.fire('click', { target: el }).prevented, undefined);
  assert.equal(page.fire('click', { target: el }).prevented, undefined);
  assert.deepEqual([...page.listeners.values()].flat().length, page.listeners.get('message').length, 'no listener of the tap is left');
  assert.equal(page.posted.length, 2);
});
