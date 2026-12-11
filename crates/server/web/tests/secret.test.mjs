// The phone's secret request card: `node --test crates/server/web/tests`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

import { segments, blockLines, secretCard, answeredLine, secretRequests, spell, OWN_PRESS_MS, BY_PHONE } from '../secret.js';

// Just enough of a DOM: elements, text, attributes, listeners.
class FakeNode {
  get textContent() { return this.data ?? this.childNodes.map((n) => n.textContent).join(''); }
}
class FakeText extends FakeNode {
  constructor(data) { super(); this.data = data; }
}
class FakeElement extends FakeNode {
  constructor(tag) { super(); Object.assign(this, { tagName: tag.toUpperCase(), attrs: new Map(), childNodes: [], listeners: {}, className: '', value: '' }); }
  setAttribute(name, value) { this.attrs.set(name, String(value)); }
  getAttribute(name) { return this.attrs.has(name) ? this.attrs.get(name) : null; }
  removeAttribute(name) { this.attrs.delete(name); }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  fire(type, event = {}) { for (const fn of this.listeners[type] || []) fn({ type, preventDefault() {}, ...event }); }
  click() { if (!(this.tagName === 'BUTTON' && this.attrs.has('disabled'))) this.fire('click'); }
  focus() { document.activeElement = this; this.focused = (this.focused || 0) + 1; }
  setSelectionRange(start, end) { this.selection = [start, end]; }
  append(...nodes) { this.childNodes.push(...nodes.map((n) => (n instanceof FakeNode ? n : new FakeText(String(n))))); }
  replaceChildren(...nodes) { this.childNodes = []; this.append(...nodes); }
  contains(node) { return all(this).includes(node); }
}
const all = (el) => [el, ...(el.childNodes || []).flatMap(all)];
const byTag = (el, tag) => all(el).filter((n) => n.tagName === tag);
const byClass = (el, cls) => all(el).filter((n) => n.className === cls);
const button = (el, label) => byTag(el, 'BUTTON').find((b) => b.textContent === label);
const revealOf = (el) => byTag(el, 'BUTTON').find((b) => b.getAttribute('aria-pressed') != null);
const attrsOf = (el) => Object.fromEntries(el.attrs);
const withDom = (t) => {
  globalThis.Node = FakeNode;
  const listeners = {};
  globalThis.document = {
    createElement: (x) => new FakeElement(x),
    createElementNS: (_, x) => new FakeElement(x),
    addEventListener(type, fn) { (listeners[type] ||= []).push(fn); },
    removeEventListener(type, fn) { listeners[type] = (listeners[type] || []).filter((f) => f !== fn); },
    fire(type, event = {}) { for (const fn of listeners[type] || []) fn({ type, ...event }); },
    count(type) { return (listeners[type] || []).length; },
    // What a point hits: `document.hit`, set by a test (none by default).
    hit: null,
    elementFromPoint() { return this.hit; },
  };
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
};
// A finger down on `el`: the page's capturing listeners hear it first,
// then `el` itself.
const press = (el) => {
  document.fire('pointerdown', { target: el });
  el.fire?.('pointerdown');
};

const ASK = {
  op: 'ask',
  title: 'Secret <b>requested</b>',
  rows: [
    { label: 'Name', value: 'prod_db\n<i>x</i>' },
    { label: 'Command', value: '  ssh host \\\r\n    ./tool \u202ecreate\x1b[0m\n', block: true },
  ],
  fieldLabel: 'Token:',
  toggle: { label: 'Also save to the vault as "prod-db"', suggested: true },
};
const CONFIRM = {
  op: 'confirm',
  title: 'Run with vault secret',
  rows: [{ label: 'Command', value: 'deploy --env prod\n  && echo done', block: true }],
  question: 'Run this command with the vault secret on its stdin?',
  approveLabel: 'Run',
  rejectLabel: 'Reject',
  defaultAnswer: 'approve',
};

test('model text keeps markup literal and spells out control and bidi characters as the desktop does', () => {
  assert.deepEqual(segments('<b>a_b</b>'), [{ text: '<b>a_b</b>' }]);
  assert.deepEqual(segments('a\nb\x1b[0m\u202ec\t'), [
    { text: 'a' }, { escaped: '\\n' }, { text: 'b' }, { escaped: '\\x1b' }, { text: '[0m' }, { escaped: '\\u{202e}' }, { text: 'c' }, { escaped: '\\t' },
  ]);
  assert.deepEqual(segments('​ \u{e0041}\x7f'), [{ escaped: '\\u{200b}\\u{2028}\\u{e0041}\\x7f' }]);
  // Real lines of a block: leading spaces kept, `\r\n` a line end, a lone
  // `\r` spelled out, a trailing newline adding no line.
  assert.deepEqual(blockLines('  a\r\n    b\rc\n'), [[{ text: '  a' }], [{ text: '    b' }, { escaped: '\\r' }, { text: 'c' }]]);
  assert.deepEqual(blockLines('x\n\n'), [[{ text: 'x' }], []]);
});

test('an ask is a masked field nothing fills, with its rows verbatim and the toggle off', (t) => {
  withDom(t);
  const { el } = secretCard({ id: 's1', request: ASK, busy: false, error: '' }, () => {});
  const [field, toggle] = byTag(el, 'INPUT');
  for (const [name, value] of [['type', 'password'], ['autocomplete', 'off'], ['autocapitalize', 'off'], ['spellcheck', 'false']]) {
    assert.equal(field.getAttribute(name), value, name);
  }
  assert.equal(toggle.getAttribute('type'), 'checkbox');
  // Off even when the model suggests it: the note says so.
  assert.equal(toggle.getAttribute('checked'), null);
  assert.ok(!toggle.checked);
  assert.match(el.textContent, /\(suggested by the model\)/);
  assert.ok(all(el).every((n) => !n.attrs?.has('autofocus')));
  // Markup stays text: one text node holds it, no element was made of it.
  assert.ok(all(el).some((n) => n instanceof FakeText && n.data === 'Secret <b>requested</b>'));
  assert.equal(byTag(el, 'B').length + byTag(el, 'I').length, 0);
  assert.match(el.textContent, /Token:/);
  // A one-line row spells its newline; a block row has its real lines,
  // numbered, leading spaces and all.
  assert.match(byTag(el, 'DD')[0].textContent, /^prod_db\\n<i>x<\/i>$/);
  const lines = byClass(el, 'sl');
  assert.equal(lines.length, 2);
  assert.deepEqual(byClass(el, 'st').map((s) => s.textContent), ['  ssh host \\', '    ./tool \\u{202e}create\\x1b[0m']);
  assert.deepEqual(byClass(el, 'sn').map((s) => s.textContent), ['1', '2']);
  assert.ok(byClass(el, 'esc').length >= 2);
});

test('an ask sends the value once, then its field is empty; empty or Cancel is cancelled', (t) => {
  withDom(t);
  const sent = [];
  const card = secretCard({ id: 's1', request: ASK, busy: false, error: '' }, (reply) => sent.push(reply));
  const [field, toggle] = byTag(card.el, 'INPUT');
  field.value = 'CANARY';
  button(card.el, 'Submit').click();
  assert.equal(field.value, '');
  toggle.checked = true;
  field.value = 'CANARY2';
  field.fire('keydown', { key: 'Enter' });
  assert.equal(field.value, '');
  button(card.el, 'Submit').click();
  field.value = 'typed';
  button(card.el, 'Cancel').click();
  assert.equal(field.value, '');
  assert.deepEqual(sent, [
    { value: 'CANARY', toggle: false },
    { value: 'CANARY2', toggle: true },
    { cancelled: true },
    { cancelled: true },
  ]);
  // The request answered elsewhere or gone: its field is emptied.
  field.value = 'half';
  card.clear();
  assert.equal(field.value, '');
});

test('the eye button shows and hides the secret, starting hidden, keeping its value and attributes', (t) => {
  withDom(t);
  const card = secretCard({ id: 's1', request: ASK, busy: false, error: '' }, () => {});
  const [field] = byTag(card.el, 'INPUT');
  const reveal = revealOf(card.el);
  assert.ok(reveal, 'an eye button next to the field');
  // Hidden at first, a plain button nothing focuses, named as the desktop's.
  assert.equal(field.getAttribute('type'), 'password');
  assert.equal(reveal.getAttribute('type'), 'button');
  assert.equal(reveal.getAttribute('aria-pressed'), 'false');
  assert.equal(reveal.getAttribute('aria-label'), 'Show password');
  assert.equal(reveal.getAttribute('title'), 'Show password');
  assert.ok(!reveal.attrs.has('autofocus'));
  assert.equal(byTag(reveal, 'SVG').length, 2, 'eye and crossed eye, drawn inline');
  field.value = 'CANARY';
  const before = attrsOf(field);
  reveal.click();
  assert.equal(field.getAttribute('type'), 'text');
  assert.equal(reveal.getAttribute('aria-pressed'), 'true');
  assert.equal(reveal.getAttribute('aria-label'), 'Hide password');
  assert.equal(reveal.getAttribute('title'), 'Hide password');
  // Only the type changed: no password-manager hint, and the value stays in
  // the field alone, never copied to another node or attribute.
  assert.deepEqual(attrsOf(field), { ...before, type: 'text' });
  assert.equal(field.value, 'CANARY');
  assert.ok(all(card.el).every((n) => n === field || (!n.value?.includes?.('CANARY') && ![...(n.attrs?.values() ?? [])].some((v) => v.includes('CANARY')))));
  assert.doesNotMatch(card.el.textContent, /CANARY/);
  reveal.click();
  assert.equal(field.getAttribute('type'), 'password');
  assert.equal(reveal.getAttribute('aria-pressed'), 'false');
  assert.equal(reveal.getAttribute('aria-label'), 'Show password');
  assert.deepEqual(attrsOf(field), before);
  assert.equal(field.value, 'CANARY');
});

test('tapping the eye keeps the caret in the field when it had it, and takes no focus when it did not', (t) => {
  withDom(t);
  const card = secretCard({ id: 's1', request: ASK, busy: false, error: '' }, () => {});
  const [field] = byTag(card.el, 'INPUT');
  const reveal = revealOf(card.el);
  let prevented = false;
  reveal.fire('mousedown', { preventDefault() { prevented = true; } });
  assert.ok(prevented, 'pressing the eye does not take the focus from the field');
  field.value = 'abcdef';
  Object.assign(field, { selectionStart: 2, selectionEnd: 4 });
  document.activeElement = field;
  reveal.fire('pointerdown');
  document.activeElement = reveal; // a browser that moved it anyway
  reveal.click();
  assert.equal(document.activeElement, field);
  assert.deepEqual(field.selection, [2, 4]);
  document.activeElement = null;
  field.focused = 0;
  reveal.fire('pointerdown');
  reveal.click();
  assert.equal(field.focused, 0);
  assert.equal(document.activeElement, null);
  assert.equal(field.getAttribute('type'), 'password');
});

test('a shown secret is hidden again when the request is submitted, cancelled, cleared or replaced', (t) => {
  withDom(t);
  const card = secretCard({ id: 's1', request: ASK, busy: false, error: '' }, () => {});
  const [field] = byTag(card.el, 'INPUT');
  const reveal = revealOf(card.el);
  const hidden = (why) => {
    assert.equal(field.getAttribute('type'), 'password', why);
    assert.equal(reveal.getAttribute('aria-pressed'), 'false', why);
    assert.equal(reveal.getAttribute('aria-label'), 'Show password', why);
  };
  for (const [why, end] of [
    ['Submit', () => button(card.el, 'Submit').click()],
    ['Enter', () => field.fire('keydown', { key: 'Enter' })],
    ['Cancel', () => button(card.el, 'Cancel').click()],
    ['answered elsewhere, gone or replaced', () => card.clear()],
  ]) {
    field.value = 'x';
    reveal.click();
    assert.equal(field.getAttribute('type'), 'text', why);
    end();
    hidden(why);
  }
  // The next request's card starts hidden, whatever the last one showed.
  reveal.click();
  const next = secretCard({ id: 's2', request: ASK, busy: false, error: '' }, () => {});
  assert.equal(byTag(next.el, 'INPUT')[0].getAttribute('type'), 'password');
  assert.equal(revealOf(next.el).getAttribute('aria-pressed'), 'false');
  // A confirm has no field, so no eye.
  assert.equal(revealOf(secretCard({ id: 's3', request: CONFIRM, busy: false, error: '' }, () => {}).el), undefined);
});

test('a confirm shows the command verbatim and only an explicit tap answers', (t) => {
  withDom(t);
  const sent = [];
  const { el } = secretCard({ id: 's2', request: CONFIRM, busy: false, error: '' }, (reply) => sent.push(reply));
  assert.equal(byTag(el, 'INPUT').length, 0);
  assert.deepEqual(byClass(el, 'st').map((s) => s.textContent), ['deploy --env prod', '  && echo done']);
  assert.match(el.textContent, /Run this command with the vault secret on its stdin\?/);
  // No key answers it and nothing is focused for one.
  assert.ok(all(el).every((n) => !n.listeners?.keydown && !n.attrs?.has('autofocus')));
  button(el, 'Reject').click();
  button(el, 'Run').click();
  assert.deepEqual(sent, [{ approved: false }, { approved: true }]);
  const plain = secretCard({ id: 's3', request: { ...CONFIRM, approveLabel: undefined, rejectLabel: undefined }, busy: true, error: 'Nope.' }, () => {});
  assert.ok(button(plain.el, 'Approve').attrs.has('disabled'));
  assert.ok(button(plain.el, 'Reject').attrs.has('disabled'));
  assert.match(plain.el.textContent, /Sending…/);
  assert.match(plain.el.textContent, /Nope\./);
});

// A fake visual viewport (or window) the card listens to for resizes.
class FakeTarget {
  constructor() { this.listeners = {}; }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  removeEventListener(type, fn) { this.listeners[type] = (this.listeners[type] || []).filter((f) => f !== fn); }
  fire(type) { for (const fn of this.listeners[type] || []) fn({ type }); }
  count(type) { return (this.listeners[type] || []).length; }
}
// A card on a page with a visual viewport, under a clock the test moves.
const settling = (t, request, { viewport = true } = {}) => {
  withDom(t);
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1000 });
  const view = new FakeTarget();
  delete globalThis.visualViewport;
  if (viewport) globalThis.visualViewport = view;
  else Object.assign(globalThis, { addEventListener: view.addEventListener.bind(view), removeEventListener: view.removeEventListener.bind(view) });
  t.after(() => { delete globalThis.visualViewport; delete globalThis.addEventListener; delete globalThis.removeEventListener; });
  const sent = [];
  const card = secretCard({ id: 's1', request, busy: false, error: '' }, (reply) => sent.push(reply));
  return { card, view, sent, tick: (ms) => t.mock.timers.tick(ms) };
};
const held = (el, ...labels) => labels.map((label) => button(el, label).attrs.has('disabled'));

test('Submit and Cancel are disabled for a moment after the field loses focus, then answer', (t) => {
  const { card, sent, tick } = settling(t, ASK);
  const [field, toggle] = byTag(card.el, 'INPUT');
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [false, false]);
  field.value = 'CANARY';
  // A tap on the vault checkbox takes the focus from the field: the page
  // may move under the finger, so the buttons are off for a moment.
  toggle.fire('pointerdown');
  field.fire('blur');
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true]);
  tick(499);
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true]);
  button(card.el, 'Cancel').click();
  button(card.el, 'Submit').click();
  assert.deepEqual(sent, []);
  assert.equal(field.value, 'CANARY', 'a disabled button leaves the field as it was');
  tick(1);
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [false, false]);
  toggle.checked = true;
  button(card.el, 'Submit').click();
  assert.deepEqual(sent, [{ value: 'CANARY', toggle: true }]);
  field.value = 'again';
  field.fire('blur');
  tick(200);
  button(card.el, 'Cancel').click();
  assert.equal(sent.length, 1);
  tick(300);
  button(card.el, 'Cancel').click();
  assert.deepEqual(sent.at(-1), { cancelled: true });
  assert.equal(field.value, '');
});

test('Submit and Cancel are disabled for a moment after the viewport resizes, then answer', (t) => {
  for (const viewport of [true, false]) {
    const { card, view, sent, tick } = settling(t, ASK, { viewport });
    const [field] = byTag(card.el, 'INPUT');
    field.value = 'CANARY';
    // The soft keyboard closing (or a window without visualViewport
    // resizing); each resize starts the moment again.
    view.fire('resize');
    tick(300);
    view.fire('resize');
    tick(300);
    assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true], `viewport ${viewport}`);
    button(card.el, 'Submit').click();
    button(card.el, 'Cancel').click();
    assert.deepEqual(sent, [], `viewport ${viewport}`);
    assert.equal(field.value, 'CANARY');
    tick(200);
    assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [false, false], `viewport ${viewport}`);
    button(card.el, 'Cancel').click();
    assert.deepEqual(sent, [{ cancelled: true }], `viewport ${viewport}`);
    // The card gone: it stops listening.
    card.clear();
    assert.equal(view.count('resize'), 0, `viewport ${viewport}`);
    t.mock.timers.reset();
  }
});

test('Enter in the field still submits at once, and pressing Submit itself does not disable it', (t) => {
  const { card, view, sent, tick } = settling(t, ASK);
  const [field] = byTag(card.el, 'INPUT');
  view.fire('resize');
  field.fire('blur');
  tick(1);
  field.value = 'CANARY';
  field.fire('keydown', { key: 'Enter' });
  assert.deepEqual(sent, [{ value: 'CANARY', toggle: false }]);
  assert.equal(field.value, '');
  // Typed, then Submit pressed: the press is what takes the focus from the
  // field, so that blur leaves its own button on.
  tick(4000);
  field.value = 'CANARY2';
  const submit = button(card.el, 'Submit');
  submit.fire('pointerdown');
  tick(50);
  field.fire('blur', { relatedTarget: null });
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [false, false]);
  tick(30);
  submit.click();
  assert.deepEqual(sent.at(-1), { value: 'CANARY2', toggle: false });
  // Focus moving to Cancel is the same.
  tick(4000);
  field.value = 'x';
  field.fire('blur', { relatedTarget: button(card.el, 'Cancel') });
  button(card.el, 'Cancel').click();
  assert.deepEqual(sent.at(-1), { cancelled: true });
});

const toggleRow = (el) => byClass(el, 'stoggle')[0];

test('a stray Cancel press then a tap on the checkbox row still disables the buttons', (t) => {
  const { card, sent, tick } = settling(t, ASK);
  const [field] = byTag(card.el, 'INPUT');
  field.value = 'CANARY';
  const cancel = button(card.el, 'Cancel');
  // A press on Cancel that never became a tap, then the checkbox row: the
  // row's press is what takes the focus from the field.
  cancel.fire('pointerdown');
  tick(100);
  toggleRow(card.el).fire('pointerdown');
  field.fire('blur', { relatedTarget: null });
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true]);
  cancel.click();
  assert.deepEqual(sent, []);
  assert.equal(field.value, 'CANARY');
});

test('a cancelled press, or one older than a second, is not what took the focus', (t) => {
  const { card, sent, tick } = settling(t, ASK);
  const [field] = byTag(card.el, 'INPUT');
  field.value = 'CANARY';
  const cancel = button(card.el, 'Cancel');
  cancel.fire('pointerdown');
  cancel.fire('pointercancel');
  field.fire('blur', { relatedTarget: null });
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true]);
  tick(600);
  cancel.fire('pointerdown');
  tick(1001);
  field.fire('blur', { relatedTarget: null });
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true]);
  cancel.click();
  assert.deepEqual(sent, []);
});

test('a press on an answer button exempts one blur only, and a resize long after it still disables', (t) => {
  const { card, view, sent, tick } = settling(t, ASK);
  const [field] = byTag(card.el, 'INPUT');
  field.value = 'CANARY';
  button(card.el, 'Submit').fire('pointerdown');
  field.fire('blur', { relatedTarget: null });
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [false, false]);
  tick(10);
  field.fire('blur', { relatedTarget: null });
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true]);
  tick(600);
  button(card.el, 'Cancel').fire('pointerdown');
  field.fire('blur', { relatedTarget: null });
  tick(OWN_PRESS_MS);
  view.fire('resize');
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true]);
  button(card.el, 'Cancel').click();
  assert.deepEqual(sent, []);
});

test('the keyboard closing because Submit was pressed does not lose that tap', (t) => {
  // Pressing Submit takes the focus from the field, the soft
  // keyboard closes and the viewport resizes, all before the click: the
  // finger was on Submit before anything moved.
  const { card, view, sent, tick } = settling(t, ASK);
  const [field] = byTag(card.el, 'INPUT');
  field.value = 'CANARY';
  const submit = button(card.el, 'Submit');
  press(submit);
  field.fire('blur', { relatedTarget: null });
  tick(120);
  view.fire('resize');
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [false, false]);
  tick(30);
  submit.click();
  assert.deepEqual(sent, [{ value: 'CANARY', toggle: false }]);
  // The tap done, the next resize counts again.
  view.fire('resize');
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true]);
});

test('a press anywhere else after one on an answer button leaves it no exemption', (t) => {
  // A press on Submit that never became a tap, then one on
  // the card's title: the title's press is what took the focus.
  const { card, view, sent } = settling(t, ASK);
  const [field] = byTag(card.el, 'INPUT');
  field.value = 'CANARY';
  press(button(card.el, 'Submit'));
  press(byTag(card.el, 'H2')[0]);
  field.fire('blur', { relatedTarget: null });
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true], 'the blur');
  button(card.el, 'Submit').click();
  assert.deepEqual(sent, []);
  // And a resize after such a press isn't exempt either.
  const other = secretCard({ id: 's2', request: ASK, busy: false, error: '' }, () => {});
  press(button(other.el, 'Cancel'));
  press(byTag(other.el, 'H2')[0]);
  view.fire('resize');
  assert.deepEqual(held(other.el, 'Cancel', 'Submit'), [true, true], 'the resize');
  card.clear();
  other.clear();
  assert.equal(document.count('pointerdown'), 0, 'the cards stop listening once gone');
});

test('while the secret shows, a hint says the keyboard may learn it', (t) => {
  // A shown field is a plain text field to the keyboard.
  withDom(t);
  const card = secretCard({ id: 's1', request: ASK, busy: false, error: '' }, () => {});
  const reveal = revealOf(card.el);
  const hint = byClass(card.el, 'shint')[0];
  assert.ok(hint, 'a hint next to the field');
  assert.ok(hint.attrs.has('hidden'), 'hidden while the secret is');
  reveal.click();
  assert.ok(!hint.attrs.has('hidden'));
  assert.match(hint.textContent, /keyboard may learn/);
  reveal.click();
  assert.ok(hint.attrs.has('hidden'));
  reveal.click();
  card.clear();
  assert.ok(hint.attrs.has('hidden'), 'hidden again once the request ends');
});

test('Run and Reject are disabled for a moment after the viewport resizes, then answer', (t) => {
  const { card, view, sent, tick } = settling(t, CONFIRM);
  view.fire('resize');
  tick(499);
  assert.deepEqual(held(card.el, 'Run', 'Reject'), [true, true]);
  button(card.el, 'Run').click();
  button(card.el, 'Reject').click();
  assert.deepEqual(sent, []);
  tick(1);
  assert.deepEqual(held(card.el, 'Run', 'Reject'), [false, false]);
  button(card.el, 'Reject').click();
  view.fire('resize');
  tick(100);
  button(card.el, 'Run').click();
  tick(400);
  button(card.el, 'Run').click();
  assert.deepEqual(sent, [{ approved: false }, { approved: true }]);
  card.clear();
  assert.equal(view.count('resize'), 0);
});

test('a press on Run exempts the resize it causes, and its tap answers', (t) => {
  const { card, view, sent, tick } = settling(t, CONFIRM);
  const run = button(card.el, 'Run');
  press(run);
  tick(120);
  view.fire('resize');
  assert.deepEqual(held(card.el, 'Run', 'Reject'), [false, false]);
  run.fire('pointerup');
  run.click();
  assert.deepEqual(sent, [{ approved: true }]);
  // The tap done, the next resize counts again.
  tick(1);
  view.fire('resize');
  assert.deepEqual(held(card.el, 'Run', 'Reject'), [true, true]);
});

test('a tap whose blur and resize come after the finger lifts on the button still answers', (t) => {
  for (const [request, label, other, reply] of [[ASK, 'Submit', 'Cancel', { cancelled: true }], [CONFIRM, 'Run', 'Reject', { approved: true }]]) {
    for (const capture of [{}, { clientX: 0, clientY: 0 }]) {
      const { card, view, sent, tick } = settling(t, request);
      const b = button(card.el, label);
      const what = `${label} ${JSON.stringify(capture)}`;
      press(b);
      tick(40);
      document.hit = b.childNodes[0];
      b.fire('pointerup', { clientX: 10, clientY: 10 });
      // Chromium's capture release after it carries no point (0, 0 hits
      // the page's corner): it must not undo the lift on the button.
      document.hit = card.el;
      b.fire('lostpointercapture', capture);
      // On a touch screen the focus moves (and the keyboard closes) with
      // the tap's mouse events, after the finger lifted.
      tick(1);
      byTag(card.el, 'INPUT').find((i) => i.getAttribute('type') === 'password')?.fire('blur');
      view.fire('resize');
      assert.deepEqual(held(card.el, label, other), [false, false], what);
      b.click();
      assert.deepEqual(sent, [reply], what);
      card.clear();
      t.mock.timers.reset();
    }
  }
});

test('a press that slides off an answer button keeps no exemption once the finger lifts', (t) => {
  for (const [request, label, other] of [[ASK, 'Cancel', 'Submit'], [CONFIRM, 'Run', 'Reject']]) {
    for (const lift of [{ clientX: 10, clientY: 300 }, {}]) {
      const { card, view, sent, tick } = settling(t, request);
      const b = button(card.el, label);
      const what = `${label} ${JSON.stringify(lift)}`;
      // Pressed, slid off and lifted elsewhere (or with no point): no click.
      press(b);
      tick(50);
      document.hit = card.el;
      b.fire('pointerup', lift);
      tick(1);
      view.fire('resize');
      assert.deepEqual(held(card.el, label, other), [true, true], what);
      b.click();
      assert.deepEqual(sent, [], what);
      card.clear();
      t.mock.timers.reset();
    }
  }
});

test('the phone\'s own label is the host\'s', () => {
  const rust = readFileSync(new URL('../../../pi-rpc/src/remote/relay.rs', import.meta.url), 'utf8');
  const [, label] = rust.match(/pub const BY_PHONE: &str = "([^"]*)";/) ?? [];
  assert.equal(BY_PHONE, label);
});

test('a busy card stays disabled through and after a resize', (t) => {
  withDom(t);
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1000 });
  const view = new FakeTarget();
  globalThis.visualViewport = view;
  t.after(() => { delete globalThis.visualViewport; });
  const card = secretCard({ id: 's1', request: ASK, busy: true, error: '' }, () => {});
  view.fire('resize');
  t.mock.timers.tick(600);
  assert.deepEqual(held(card.el, 'Cancel', 'Submit'), [true, true]);
});

// The secret requests of a conversation as the page wires them: drawn in a
// box, who answered in a note, answers posted through `post`.
const page = (t, post = () => Promise.resolve()) => {
  withDom(t);
  const box = new FakeElement('section');
  const note = { hidden: true, textContent: '' };
  const posted = [];
  let changes = 0;
  const requests = secretRequests({
    box,
    note,
    post: (id, reply) => {
      posted.push({ id, ...reply });
      return post(id, reply);
    },
    changed: () => { changes += 1; },
  });
  const field = () => byTag(box, 'INPUT')[0];
  return { box, note, posted, requests, field, changes: () => changes };
};
const settled = () => new Promise((resolve) => setImmediate(resolve));

test('the page keeps a half-typed secret while the conversation redraws, and shows the oldest request', (t) => {
  // Records stream in while the user types; each redraw must
  // leave the card, and its field, as they are.
  const { box, requests, field } = page(t);
  requests.secret({ id: '1/a', request: ASK });
  assert.equal(requests.size, 1);
  field().value = 'half';
  const card = box.childNodes[0];
  requests.draw();
  requests.secret({ id: '1/b', request: CONFIRM });
  requests.draw();
  assert.equal(box.childNodes[0], card, 'the same card');
  assert.equal(field().value, 'half');
  assert.equal(requests.size, 2);
  // Not one the phone can show: ignored.
  requests.secret({ id: '1/c', request: { op: 'eval' } });
  requests.secret({ id: 7, request: ASK });
  assert.equal(requests.size, 2);
  // The oldest gone: its field emptied, the next drawn.
  const old = field();
  requests.gone({ id: '1/a' });
  assert.equal(old.value, '');
  assert.equal(byTag(box, 'INPUT').length, 0, 'the confirm has no field');
  assert.match(box.textContent, /Run with vault secret/);
});

test('a failed answer stays on the card to try again, and the next try goes', async (t) => {
  let fail = true;
  const { box, posted, requests, field } = page(t, () => (fail ? Promise.reject(new Error('The machine did not answer.')) : Promise.resolve()));
  requests.secret({ id: '1/a', request: ASK });
  field().value = 'CANARY';
  button(box, 'Submit').click();
  assert.match(box.textContent, /Sending…/);
  assert.ok(button(box, 'Submit').attrs.has('disabled'), 'busy while it goes');
  await settled();
  assert.match(box.textContent, /The machine did not answer\. You can try again\./);
  assert.equal(requests.size, 1, 'still asked');
  assert.equal(field().value, '', 'the value went with the try');
  assert.ok(!button(box, 'Submit').attrs.has('disabled'));
  fail = false;
  field().value = 'CANARY2';
  button(box, 'Submit').click();
  await settled();
  assert.deepEqual(posted, [
    { id: '1/a', value: 'CANARY', toggle: false },
    { id: '1/a', value: 'CANARY2', toggle: false },
  ]);
  assert.equal(requests.size, 0);
  assert.equal(box.childNodes.length, 0);
});

test('who answered shows for another client, never for this phone\'s own answer', async (t) => {
  // This phone answered; a note naming the phone itself, even
  // one that comes before the post is done, is its own answer.
  let done;
  const { box, note, requests, field } = page(t, () => new Promise((resolve) => { done = resolve; }));
  requests.secret({ id: '1/a', request: ASK });
  field().value = 'CANARY';
  button(box, 'Submit').click();
  requests.answered({ id: '1/a', by: 'Phone' });
  assert.ok(note.hidden, 'while its post goes');
  done();
  await settled();
  requests.answered({ id: '1/a', by: 'Phone' });
  assert.ok(note.hidden, 'after it went');
  // Another client's answer, shown or answered here or not.
  requests.secret({ id: '1/b', request: ASK });
  requests.answered({ id: '1/b', by: 'laptop' });
  assert.equal(note.hidden, false);
  assert.equal(note.textContent, 'Secret answered from laptop');
  // A new request hides it; one never shown here says nothing.
  requests.secret({ id: '1/c', request: ASK });
  assert.ok(note.hidden);
  requests.answered({ id: '1/z', by: 'laptop' });
  assert.ok(note.hidden);
});

test('forgetting the requests empties the card and hides who answered', (t) => {
  // A new snapshot, the stream down, the session ended or left.
  const { box, note, requests, field } = page(t);
  requests.secret({ id: '1/a', request: ASK });
  requests.secret({ id: '1/b', request: ASK });
  requests.answered({ id: '1/b', by: 'laptop' });
  assert.equal(note.hidden, false);
  const typed = field();
  typed.value = 'half';
  requests.forget();
  assert.equal(typed.value, '');
  assert.equal(requests.size, 0);
  assert.equal(box.childNodes.length, 0);
  assert.ok(note.hidden);
});

test('the escaping table is the desktop dialog\'s, character for character', () => {
  // `spell` copies gentle_core::secret's `spell`; both must spell out the
  // same characters the same way. A drift guard, not a proof: it reads the
  // Rust ranges out of the source text between `fn spell(c: char)` and
  // `hidden.then(` (a reformatted or renamed function breaks the slice),
  // compares code points up to U+E00FF only (the Rust table ends at the
  // tags, U+E007F), and this suite runs by hand, not in CI.
  const rust = readFileSync(new URL('../../../core/src/secret.rs', import.meta.url), 'utf8');
  const spellFn = rust.slice(rust.indexOf('fn spell(c: char)'), rust.indexOf('hidden.then('));
  const body = spellFn.slice(spellFn.indexOf('let hidden ='));
  const hiddenByRust = new Set();
  for (const [, from, to] of body.matchAll(/0x([0-9a-f]+)(?:\.\.=0x([0-9a-f]+))?/g)) {
    for (let code = parseInt(from, 16); code <= parseInt(to ?? from, 16); code++) hiddenByRust.add(code);
  }
  // The C0 controls and DEL the table spells `\x..` are read as ranges too.
  const spelled = (code) => spell(String.fromCodePoint(code));
  for (let code = 0; code <= 0xe00ff; code++) {
    if (code >= 0xd800 && code <= 0xdfff) continue;
    const rustHides = hiddenByRust.has(code) || code < 0x20 || code === 0x7f;
    assert.equal(spelled(code) != null, rustHides, `U+${code.toString(16)}`);
  }
  assert.match(spellFn, /code < 0x20 \|\| code == 0x7f/, 'C0 controls and DEL as `\\x..`');
  for (const [ch, named] of [['\n', 'n'], ['\r', 'r'], ['\t', 't'], ['\0', '0']]) {
    assert.ok(spellFn.includes(`'\\${named}' => "\\\\${named}"`), `Rust names \\${named}`);
    assert.equal(spell(ch), `\\${named}`);
  }
  assert.equal(spell('\x1b'), '\\x1b');
  assert.equal(spell('\u202e'), '\\u{202e}');
});

test('nothing of a secret is stored or parsed as markup', () => {
  for (const file of ['../secret.js', '../app.js']) {
    const source = readFileSync(new URL(file, import.meta.url), 'utf8');
    assert.doesNotMatch(source, /localStorage|sessionStorage|indexedDB|innerHTML|insertAdjacentHTML/, file);
  }
});

test('who answered a secret elsewhere is one short plain line', () => {
  assert.equal(answeredLine('this computer'), 'Secret answered from this computer');
  assert.equal(answeredLine('  Pixel\t 8\n'), 'Secret answered from Pixel 8');
  assert.equal(answeredLine('evil\u202etxt\u001b[0m\u200b'), 'Secret answered from eviltxt[0m');
  assert.equal(answeredLine('<b>x</b>'), 'Secret answered from <b>x</b>');
  assert.equal(answeredLine('ñ'.repeat(100)), `Secret answered from ${'ñ'.repeat(40)}`);
  for (const nobody of ['', '\u0007\ufeff', null, 7]) {
    assert.equal(answeredLine(nobody), 'Secret answered elsewhere');
  }
});
