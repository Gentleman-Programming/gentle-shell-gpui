// The phone client with the iOS keyboard up, run against a fake page:
// `node --test crates/server/web/tests/*.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import * as app from '../app.js';

const appBox = (...args) => app.appBox(...args);

const js = readFileSync(new URL('../app.js', import.meta.url), 'utf8');
const css = readFileSync(new URL('../app.css', import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
// The declarations of the stylesheet's rule for exactly `selector`, top level or in an at-rule.
const rule = (selector) => {
  const found = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].find(([, sel]) => sel.split(',').map((s) => s.trim()).includes(selector));
  return found ? found[2].replace(/\s+/g, ' ').trim() : '';
};

// A phone 796 tall with nothing focused, and `fitViewport` already run on it.
// `screen`: the screen's size as the browser reports it, when the test needs it.
// `pointer`: 'coarse' for a touch screen (a phone), 'fine' for a mouse; the orientation is the layout's.
function harness({ screen, pointer = 'coarse' } = {}) {
  const start = js.indexOf('const KEYBOARD_MIN');
  assert.ok(start >= 0, 'app.js has the keyboard handling');
  const source = js.slice(start, js.indexOf('// ----', start)).replace('export function', 'function');
  const on = { viewport: {}, document: {}, window: {} };
  const listen = (map) => (type, fn) => (map[type] ||= []).push(fn);
  const vars = {};
  const timers = [];
  const scrolls = [];
  const clock = { now: 1000 };
  const viewport = { offsetTop: 0, height: 796, scale: 1, addEventListener: listen(on.viewport) };
  const classes = new Set();
  const classList = { toggle: (name, yes) => (yes ? classes.add(name) : classes.delete(name)), contains: (name) => classes.has(name) };
  const root = { clientHeight: 796, clientWidth: 440, classList, style: { setProperty: (name, value) => (vars[name] = value) } };
  const document = { activeElement: { tagName: 'BODY' }, documentElement: root, addEventListener: listen(on.document) };
  const media = {
    '(pointer: coarse)': () => pointer === 'coarse',
    '(orientation: landscape)': () => root.clientWidth > root.clientHeight,
  };
  const matchMedia = (query) => ({ matches: Boolean(media[query]?.()) });
  const window = { visualViewport: viewport, screen, matchMedia, scrollY: 0, scrollTo: (x, y) => scrolls.push([x, y]), addEventListener: listen(on.window) };
  const context = { window, document, Math, Date: { now: () => clock.now }, setTimeout: (fn, ms) => timers.push({ fn, ms }) };
  vm.runInContext(`${source}\nfitViewport();`, vm.createContext(context));
  return {
    viewport,
    root,
    window,
    vars,
    timers,
    scrolls,
    clock,
    fire: (type) => (on.viewport[type] || []).forEach((fn) => fn()),
    resize: () => (on.window.resize || []).forEach((fn) => fn()),
    // The waits still pending, and running those of one length.
    waits: (ms) => timers.filter((timer) => timer.ms === ms).length,
    run(ms) {
      const due = timers.filter((timer) => timer.ms === ms);
      for (const timer of due) timers.splice(timers.indexOf(timer), 1);
      due.forEach((timer) => timer.fn());
    },
    focus(tagName) {
      document.activeElement = { tagName };
      (on.document.focusin || []).forEach((fn) => fn());
    },
    blur(next = { tagName: 'BODY' }) {
      (on.document.focusout || []).forEach((fn) => fn());
      document.activeElement = next;
    },
    // A newer iOS with the keyboard open: the layout shrunk, the page panned.
    pan() {
      root.clientHeight = 447;
      Object.assign(viewport, { offsetTop: 98, height: 349 });
      window.scrollY = 98;
    },
  };
}

test('appBox follows the visible area, fills a layout shrunk for the keyboard, and gives up while pinch-zoomed', () => {
  assert.deepEqual(appBox({ offsetTop: 0, height: 844, scale: 1 }), { top: 0, height: 844, pinned: false });
  // The keyboard open, the layout left at full height and the page panned:
  // the part above the keyboard, never past it.
  assert.deepEqual(appBox({ offsetTop: 211.4, height: 497.6, scale: 1 }, { height: 844, full: 844 }), { top: 211, height: 497, pinned: false });
  // The keyboard open and the layout shrunk for it (newer iOS reports a shorter
  // visible area and pans by the difference): the whole layout, from its top.
  assert.deepEqual(appBox({ offsetTop: 98, height: 349, scale: 1 }, { height: 447, full: 796 }), { top: 0, height: 447, pinned: true });
  // Sliding the page back did not hold: the visible area after all.
  assert.deepEqual(appBox({ offsetTop: 98, height: 349, scale: 1 }, { height: 447, full: 796 }, true), { top: 98, height: 349, pinned: false });
  // Android resizes the layout too, and both heights agree.
  assert.deepEqual(appBox({ offsetTop: 0, height: 500, scale: 1 }, { height: 500, full: 850 }), { top: 0, height: 500, pinned: true });
  // A layout a little shorter than its tallest (a browser bar) is not a
  // keyboard, and neither is one shorter by exactly the threshold.
  assert.deepEqual(appBox({ offsetTop: 0, height: 796, scale: 1 }, { height: 796, full: 836 }), { top: 0, height: 796, pinned: false });
  assert.deepEqual(appBox({ offsetTop: 0, height: 676, scale: 1 }, { height: 676, full: 796 }), { top: 0, height: 676, pinned: false });
  // Loaded or rotated with the keyboard open: no taller layout known yet.
  assert.deepEqual(appBox({ offsetTop: 98, height: 349, scale: 1 }, { height: 447, full: 447 }), { top: 98, height: 349, pinned: false });
  assert.deepEqual(appBox({ offsetTop: 0, height: 600, scale: 1 }, { height: NaN, full: 796 }), { top: 0, height: 600, pinned: false });
  assert.deepEqual(appBox({ offsetTop: -3, height: 600, scale: 1 }), { top: 0, height: 600, pinned: false });
  assert.equal(appBox({ offsetTop: 0, height: 300, scale: 2 }), null);
  assert.equal(appBox(undefined), null);
});

test('a layout left at full height: the app follows the visible area, its offset and height, and the page is never scrolled', () => {
  const h = harness();
  assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '796px' });
  h.focus('TEXTAREA');
  Object.assign(h.viewport, { offsetTop: 211.4, height: 497.6 });
  h.window.scrollY = 211.4;
  h.fire('resize');
  assert.deepEqual(h.vars, { '--app-top': '211px', '--app-height': '497px' });
  Object.assign(h.viewport, { offsetTop: 180, height: 497.6 });
  h.fire('scroll');
  assert.deepEqual(h.vars, { '--app-top': '180px', '--app-height': '497px' });
  // Pinch-zoomed: left as it was.
  Object.assign(h.viewport, { scale: 2, offsetTop: 10, height: 300 });
  h.fire('scroll');
  assert.deepEqual(h.vars, { '--app-top': '180px', '--app-height': '497px' });
  assert.deepEqual(h.scrolls, []);
});

test('a layout shrunk for the keyboard and panned past its end: the app fills it and the page is slid back once', () => {
  const h = harness();
  h.focus('TEXTAREA');
  h.pan();
  h.fire('resize');
  assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '447px' });
  assert.deepEqual(h.scrolls, [[0, 0]]);
  // A second event right away waits its turn instead of scrolling again.
  h.fire('scroll');
  h.fire('scroll');
  assert.deepEqual(h.scrolls, [[0, 0]]);
  assert.equal(h.waits(250), 1);
  // The page back in place: nothing more to do.
  Object.assign(h.viewport, { offsetTop: 0, height: 447 });
  h.window.scrollY = 0;
  h.clock.now += 250;
  h.run(250);
  h.fire('scroll');
  assert.deepEqual(h.scrolls, [[0, 0]]);
  assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '447px' });
});

test('a page that keeps panning: after twelve slides the app follows the visible area, until the next focus', () => {
  const h = harness();
  h.focus('TEXTAREA');
  h.pan();
  for (let slide = 0; slide < 12; slide += 1) {
    h.fire('scroll');
    h.clock.now += 250;
  }
  assert.equal(h.scrolls.length, 12);
  assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '447px' });
  h.fire('scroll');
  assert.equal(h.scrolls.length, 12);
  assert.deepEqual(h.vars, { '--app-top': '98px', '--app-height': '349px' });
  h.clock.now += 250;
  h.focus('TEXTAREA');
  assert.equal(h.scrolls.length, 13);
  assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '447px' });
});

test('a keyboard that settles with no event from the visible area is still caught', () => {
  // By the window's resize.
  const resized = harness();
  resized.focus('TEXTAREA');
  Object.assign(resized.viewport, { offsetTop: 98, height: 349 });
  resized.window.scrollY = 98;
  resized.fire('resize');
  assert.deepEqual(resized.vars, { '--app-top': '98px', '--app-height': '349px' });
  resized.root.clientHeight = 447;
  resized.resize();
  assert.deepEqual(resized.vars, { '--app-top': '0px', '--app-height': '447px' });
  assert.equal(resized.scrolls.length, 1);
  // By the looks that follow a focus.
  const silent = harness();
  silent.focus('TEXTAREA');
  assert.deepEqual([300, 600, 1000].map(silent.waits), [1, 1, 1]);
  silent.pan();
  silent.run(300);
  assert.deepEqual(silent.vars, { '--app-top': '0px', '--app-height': '447px' });
  assert.equal(silent.scrolls.length, 1);
});

test('a rotation forgets the tallest layout of the other width', () => {
  const h = harness();
  Object.assign(h.root, { clientWidth: 956, clientHeight: 400 });
  Object.assign(h.viewport, { offsetTop: 50, height: 350 });
  h.resize();
  assert.deepEqual(h.vars, { '--app-top': '50px', '--app-height': '350px' });
});

// An iPhone 17 Pro Max: 440 x 956 whichever way it is held, as iOS reports its screen.
const IPHONE = { width: 440, height: 956 };
// Turned on its side: the window's resize reads the new width with the upright
// height, then the layout settles at 440 with nothing focused.
function onItsSide(h) {
  Object.assign(h.root, { clientWidth: 956, clientHeight: 796 });
  Object.assign(h.viewport, { offsetTop: 0, height: 440 });
  h.resize();
  h.root.clientHeight = 440;
  for (const wait of [300, 600, 1000]) h.run(wait);
}

test('on its side, the upright height read once while turning is no keyboard: the app keeps to the visible area above the keyboard', () => {
  // The layout kept at 440 and the visible area 180 tall, at the field or panned to it.
  for (const offsetTop of [0, 260]) {
    const h = harness({ screen: IPHONE });
    onItsSide(h);
    assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '440px' });
    assert.equal(h.root.classList.contains('keyboard'), false);
    h.focus('TEXTAREA');
    Object.assign(h.viewport, { offsetTop, height: 180 });
    h.window.scrollY = offsetTop;
    h.fire('resize');
    assert.deepEqual(h.vars, { '--app-top': `${offsetTop}px`, '--app-height': '180px' }, String(offsetTop));
    assert.equal(h.root.classList.contains('keyboard'), true, String(offsetTop));
    assert.deepEqual(h.scrolls, [], String(offsetTop));
  }
  // The layout shrunk to 200 for the keyboard and the page panned past its end:
  // the whole layout, and the page slid back, as upright.
  const shrunk = harness({ screen: IPHONE });
  onItsSide(shrunk);
  shrunk.focus('TEXTAREA');
  shrunk.root.clientHeight = 200;
  Object.assign(shrunk.viewport, { offsetTop: 20, height: 180 });
  shrunk.window.scrollY = 20;
  shrunk.fire('resize');
  assert.deepEqual(shrunk.vars, { '--app-top': '0px', '--app-height': '200px' });
  assert.equal(shrunk.root.classList.contains('keyboard'), true);
  assert.deepEqual(shrunk.scrolls, [[0, 0]]);
});

test('turned on its side with the keyboard up: the screen stands in for the height not seen yet without it', () => {
  for (const [layout, offsetTop, box] of [
    // The layout shrunk for the keyboard: the whole layout.
    [200, 0, { '--app-top': '0px', '--app-height': '200px' }],
    // The layout kept and the visible area panned to the field: the visible area.
    [440, 260, { '--app-top': '260px', '--app-height': '180px' }],
  ]) {
    const h = harness({ screen: IPHONE });
    h.focus('TEXTAREA');
    h.pan();
    h.fire('resize');
    assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '447px' });
    Object.assign(h.root, { clientWidth: 956, clientHeight: layout });
    Object.assign(h.viewport, { offsetTop, height: 180 });
    h.window.scrollY = offsetTop;
    h.resize();
    assert.deepEqual(h.vars, box, String(layout));
    assert.equal(h.root.classList.contains('keyboard'), true, String(layout));
    // The keyboard gone on its side: the whole screen, no keyboard.
    h.blur();
    h.root.clientHeight = 440;
    Object.assign(h.viewport, { offsetTop: 0, height: 440 });
    h.window.scrollY = 0;
    h.run(150);
    assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '440px' }, String(layout));
    assert.equal(h.root.classList.contains('keyboard'), false, String(layout));
  }
  // A window narrower than the screen (a split screen, a computer) has no such
  // stand-in: what it reads is all it knows.
  const narrow = harness({ screen: IPHONE });
  narrow.focus('TEXTAREA');
  Object.assign(narrow.root, { clientWidth: 700, clientHeight: 200 });
  Object.assign(narrow.viewport, { offsetTop: 0, height: 180 });
  narrow.resize();
  assert.deepEqual(narrow.vars, { '--app-top': '0px', '--app-height': '180px' });
  assert.equal(narrow.root.classList.contains('keyboard'), false);
});

test('a layout read short while it still changes is looked at again as it settles', () => {
  // On its side with the keyboard up the layout is 150 tall; turned upright,
  // the window's resize can come while the layout still reads that, and the
  // portrait height (keyboard still up) arrives with no event of its own.
  const h = harness();
  Object.assign(h.root, { clientWidth: 844, clientHeight: 150 });
  Object.assign(h.viewport, { offsetTop: 0, height: 150 });
  h.resize();
  h.focus('TEXTAREA');
  h.run(300);
  h.run(600);
  h.run(1000);
  h.clock.now += 5000;
  h.root.clientWidth = 390;
  h.resize();
  assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '150px' });
  Object.assign(h.root, { clientHeight: 470 });
  Object.assign(h.viewport, { offsetTop: 0, height: 470 });
  assert.deepEqual([300, 600, 1000].map(h.waits), [1, 1, 1]);
  h.run(300);
  assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '470px' });
});

test('the keyboard closing gives the app back the whole screen, whichever comes first, with no event of its own too', () => {
  for (const order of ['viewport', 'layout', 'none']) {
    const h = harness();
    h.focus('TEXTAREA');
    h.pan();
    h.fire('resize');
    assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '447px' }, order);
    assert.equal(h.root.classList.contains('keyboard'), true, order);
    h.blur();
    const viewport = () => Object.assign(h.viewport, { offsetTop: 0, height: 796 });
    const layout = () => { h.root.clientHeight = 796; };
    if (order === 'viewport') { viewport(); h.fire('resize'); layout(); h.resize(); }
    if (order === 'layout') { layout(); h.resize(); viewport(); h.fire('resize'); }
    if (order === 'none') { layout(); viewport(); }
    h.window.scrollY = 0;
    h.run(150);
    assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '796px' }, order);
    assert.equal(h.root.classList.contains('keyboard'), false, order);
  }
});

test('the keyboard mark: a shorter visible area or layout, not a browser bar or an accessory bar', () => {
  // A layout left at full height with a shorter visible area.
  const kept = harness();
  Object.assign(kept.viewport, { offsetTop: 211, height: 497 });
  kept.fire('resize');
  assert.equal(kept.root.classList.contains('keyboard'), true);
  // A browser bar is not a keyboard.
  const bar = harness();
  Object.assign(bar.viewport, { height: 756 });
  bar.fire('resize');
  assert.equal(bar.root.classList.contains('keyboard'), false);
  // Nor an accessory bar under the threshold.
  const accessory = harness();
  accessory.focus('TEXTAREA');
  accessory.root.clientHeight = 726;
  accessory.viewport.height = 726;
  accessory.fire('resize');
  assert.equal(accessory.root.classList.contains('keyboard'), false);
  // A home-screen app: it comes with the keyboard and goes with it.
  const home = harness();
  home.root.clientHeight = 894;
  home.viewport.height = 894;
  home.resize();
  home.focus('TEXTAREA');
  home.root.clientHeight = 541;
  home.viewport.height = 541;
  home.fire('resize');
  assert.equal(home.root.classList.contains('keyboard'), true);
  home.blur();
  home.root.clientHeight = 894;
  home.viewport.height = 894;
  home.run(150);
  assert.equal(home.root.classList.contains('keyboard'), false);
  // A computer's window made shorter, a field focused or not, is no keyboard.
  for (const focused of [false, true]) {
    const desk = harness({ pointer: 'fine' });
    if (focused) desk.focus('TEXTAREA');
    desk.root.clientHeight = 300;
    desk.viewport.height = 300;
    desk.fire('resize');
    assert.equal(desk.root.classList.contains('keyboard'), false);
  }
});

test('a panned page is not slid back unless a field has the focus', () => {
  const h = harness();
  h.pan();
  h.fire('resize');
  assert.deepEqual(h.scrolls, []);
});

test('leaving a field puts the page back after 150 ms, unless another field took the focus', () => {
  for (const [next, count] of [
    [{ tagName: 'BODY' }, 1],
    [{ tagName: 'BUTTON' }, 1],
    [null, 1],
    [{ tagName: 'TEXTAREA' }, 0],
    [{ tagName: 'INPUT' }, 0],
    [{ tagName: 'SELECT' }, 0],
    [{ tagName: 'IFRAME' }, 0],
    [{ tagName: 'DIV', isContentEditable: true }, 0],
  ]) {
    const h = harness();
    h.blur(next);
    assert.deepEqual(h.timers.map((timer) => timer.ms), [150]);
    assert.deepEqual(h.scrolls, []);
    h.timers.splice(0).forEach((timer) => timer.fn());
    assert.equal(h.scrolls.length, count, String(next?.tagName));
  }
});

test('the keyboard handling starts with the app', () => {
  assert.match(js, /function boot\(\) \{\r?\n\s*fitViewport\(\);/);
});

test('the app is fixed to the box app.js keeps, so the composer and its chips end where the keyboard starts', () => {
  const app = rule('.app');
  assert.match(app, /position: fixed;/);
  assert.match(app, /top: var\(--app-top, 0px\);/);
  assert.match(app, /left: 0; right: 0;/);
  assert.match(app, /height: var\(--app-height, 100dvh\);/);
  assert.doesNotMatch(app, /(^|; )height: 100dvh/);
  // The safe area still pads it; with the keyboard up the bottom is the keyboard's.
  assert.match(app, /padding: env\(safe-area-inset-top\) env\(safe-area-inset-right\) env\(safe-area-inset-bottom\) env\(safe-area-inset-left\)/);
  assert.equal(rule('html.keyboard .app'), 'padding-bottom: 0');
  // The composer keeps its height; a question card gives up height first and scrolls in what is left.
  assert.match(rule('.composer'), /flex: none/);
  assert.match(rule('.asks'), /flex: 0 1 auto; min-height: 0;/);
  assert.match(rule('.asks'), /overflow-y: auto/);
});

test('an installed app asks for the whole screen with a root taller than its short viewport', () => {
  assert.match(css, /@media \(display-mode: standalone\) \{\s*html \{ min-height: min\(100lvh, calc\(100% \+ env\(safe-area-inset-top\)\)\) \}\s*\}/);
});

test('a sheet keeps to the visible area the app keeps, so its search field and list stay above the keyboard', () => {
  const back = rule('.sheet-back');
  assert.match(back, /position: fixed;/);
  assert.match(back, /top: var\(--app-top, 0px\);/);
  assert.match(back, /left: 0; right: 0;/);
  assert.match(back, /height: var\(--app-height, 100dvh\);/);
  assert.doesNotMatch(back, /inset: 0/);
  // A bottom sheet is at most 85 % of that area; a full one is all of it.
  assert.match(rule('.sheet'), /max-height: calc\(var\(--app-height, 100dvh\) \* \.85\)/);
  assert.match(rule('.sheet-back.full .sheet'), /height: var\(--app-height, 100dvh\)/);
  // No sheet rule sizes itself by the whole screen any more, the wide layout's included.
  const sized = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter(([, sel]) => sel.includes('.sheet'));
  assert.ok(sized.length > 4);
  for (const [, sel, body] of sized) assert.doesNotMatch(body, /\d+dvh(?!\))/, sel.trim());
  assert.match(css, /\.sheet \{[^}]*max-height: calc\(var\(--app-height, 100dvh\) \* \.8\)/, 'the wide layout’s centred sheet');
  // With the keyboard up the sheet's bottom is the keyboard's, as the app's is.
  assert.equal(rule('html.keyboard .sheet'), 'padding-bottom: 0');
});

test('a screen too short for its chrome with the keyboard up (a phone on its side): the header and the task pill yield, so the composer and its chips stay whole', () => {
  // The screen is the box measured: its own height, whatever the keyboard
  // left of the app, not the window's.
  assert.match(rule('.screen'), /container-type: size/);
  const short = css.match(/@container \(max-height: 20rem\) \{((?:[^{}]*\{[^{}]*\})+)\s*\}/);
  assert.ok(short, 'a query on the screen’s height');
  // The photos about to be sent shrink, so a short screen keeps them and the chips.
  assert.equal(
    short[1].replace(/\s+/g, ' ').trim(),
    'html.keyboard .convhead, html.keyboard .todo-pill { display: none } html.keyboard .thumbs img { width: 2rem; height: 2rem }',
  );
  // Only there: with the keyboard down, or a screen tall enough, nothing changes,
  // and the composer, its chips and the working line never yield.
  for (const selector of ['.convhead', '.todo-pill']) {
    const hiding = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter(([, sel, body]) => sel.includes(selector) && /display: none/.test(body));
    assert.ok(hiding.length && hiding.every(([, sel]) => /html\.(keyboard|blind)/.test(sel)), selector);
  }
  assert.doesNotMatch(short[1], /composer|cbar|chip|strip|textarea/);
  assert.match(rule('.composer'), /flex: none/);
});

// The installed app on a 440 x 956 iPhone (real readings): iOS reports a
// keyboard opened on its side as 68 px, and upright as 68 px too from then on.
function typingOnItsSide(h) {
  Object.assign(h.root, { clientWidth: 956, clientHeight: 440 });
  Object.assign(h.viewport, { offsetTop: 0, height: 440 });
  h.resize();
  for (const wait of [300, 600, 1000]) h.run(wait);
  h.focus('TEXTAREA');
  h.root.clientHeight = 372;
  h.viewport.height = 372;
  h.fire('resize');
}
function upright(h) {
  h.blur();
  Object.assign(h.root, { clientWidth: 440, clientHeight: 956 });
  Object.assign(h.viewport, { offsetTop: 0, height: 956 });
  h.run(150);
  h.resize();
  for (const wait of [300, 600, 1000]) h.run(wait);
}
function typingUpright(h, layout) {
  h.focus('TEXTAREA');
  h.root.clientHeight = layout;
  h.viewport.height = layout;
  h.fire('resize');
}

test('typing on a touch screen with no keyboard seen, on its side or upright after that: html.blind, and the box as it was', () => {
  const h = harness({ screen: IPHONE, pointer: 'coarse' });
  const marks = () => ({ keyboard: h.root.classList.contains('keyboard'), blind: h.root.classList.contains('blind') });
  assert.deepEqual(marks(), { keyboard: false, blind: false });
  // On its side, keyboard opened there: 956 x 372 of 440, no keyboard seen.
  typingOnItsSide(h);
  assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '372px' });
  assert.deepEqual(marks(), { keyboard: false, blind: true });
  // The field left: gone.
  h.blur();
  h.root.clientHeight = 440;
  h.viewport.height = 440;
  h.run(150);
  assert.deepEqual(marks(), { keyboard: false, blind: false });
  // Pinch-zoomed on its side, the field left: gone too.
  const zoomed = harness({ screen: IPHONE, pointer: 'coarse' });
  typingOnItsSide(zoomed);
  assert.equal(zoomed.root.classList.contains('blind'), true);
  zoomed.viewport.scale = 2;
  zoomed.blur();
  zoomed.run(150);
  assert.equal(zoomed.root.classList.contains('blind'), false);
  // Upright afterwards, keyboard up: 440 x 888 of 956, no keyboard seen.
  upright(h);
  assert.deepEqual(marks(), { keyboard: false, blind: false });
  typingUpright(h, 888);
  assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '888px' });
  assert.deepEqual(marks(), { keyboard: false, blind: true });
  // iOS reports the keyboard again (541): it goes by itself.
  h.root.clientHeight = 541;
  h.viewport.height = 541;
  h.fire('resize');
  assert.deepEqual(h.vars, { '--app-top': '0px', '--app-height': '541px' });
  assert.deepEqual(marks(), { keyboard: true, blind: false });
});

test('html.blind: never upright with no turn typed on its side first, never with a keyboard seen, never with a mouse', () => {
  // Upright, never typed on its side: the 68 px reading is no keyboard, and no mark either.
  const fresh = harness({ screen: IPHONE, pointer: 'coarse' });
  upright(fresh);
  typingUpright(fresh, 888);
  assert.equal(fresh.root.classList.contains('blind'), false);
  // Upright with the keyboard seen (541), after typing on its side.
  const seen = harness({ screen: IPHONE, pointer: 'coarse' });
  typingOnItsSide(seen);
  upright(seen);
  typingUpright(seen, 541);
  assert.equal(seen.root.classList.contains('keyboard'), true);
  assert.equal(seen.root.classList.contains('blind'), false);
  // A mouse (a computer): never, on its side or after.
  const desk = harness({ screen: IPHONE, pointer: 'fine' });
  typingOnItsSide(desk);
  assert.equal(desk.root.classList.contains('blind'), false);
  upright(desk);
  typingUpright(desk, 888);
  assert.equal(desk.root.classList.contains('blind'), false);
});

test('html.blind: the composer, its photos and its error at the top of the conversation, the header and the task pill yielding, the safe area kept', () => {
  // Drawn first in the screen's column, a question card being answered above it.
  for (const selector of ['html.blind .composer', 'html.blind .asks:focus-within']) assert.equal(rule(selector), 'order: -1', selector);
  assert.equal(rule('html.blind .convhead'), 'display: none');
  assert.equal(rule('html.blind .todo-pill'), 'display: none');
  assert.equal(rule('html.blind .thumbs img'), 'width: 2rem; height: 2rem');
  // The photos and the send error are the form's own: they go with it.
  assert.match(js, /const form = h\('form', \{ class: 'composer'[\s\S]*?\}, thumbs, h\('div', \{ class: 'box' \}[\s\S]*?\), sendError, picker\);/);
  // Only those: the app's safe-area padding and the sheets are left as they are.
  const blind = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter(([, sel]) => sel.includes('html.blind'));
  const selectors = blind.flatMap(([, sel]) => sel.split(',').map((s) => s.trim()));
  assert.deepEqual(selectors.sort(), ['html.blind .asks:focus-within', 'html.blind .composer', 'html.blind .convhead', 'html.blind .thumbs img', 'html.blind .todo-pill']);
  for (const [, sel, body] of blind) assert.doesNotMatch(body, /padding/, sel.trim());
});
