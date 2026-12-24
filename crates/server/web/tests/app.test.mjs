// Phone client tests: `node --test crates/server/web/tests/app.test.mjs crates/server/web/tests/rich.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import * as app from '../app.js';
import { markdown } from '../rich.js';
import {
  ago,
  diffRows,
  groupOf,
  joinPath,
  parentPath,
  renderItem,
  routeParts,
  testSummary,
  toolLine,
  toolResult,
  transcriptModel,
} from '../app.js';

test('testSummary sums cargo crates and reads node and plain summaries', () => {
  const cargo = 'test result: ok. 3 passed; 0 failed; 0 ignored\n…\ntest result: FAILED. 4 passed; 2 failed; 0 ignored';
  assert.deepEqual(testSummary(cargo), { passed: 7, failed: 2 });
  assert.deepEqual(testSummary('# tests 5\n# pass 4\n# fail 1\n'), { passed: 4, failed: 1 });
  assert.deepEqual(testSummary('Tests: 1 failed, 40 passed, 41 total'), { passed: 40, failed: 1 });
  assert.deepEqual(testSummary('=== 20 passed in 1.2s ==='), { passed: 20, failed: 0 });
  assert.equal(testSummary('compiled'), null);
});

test('diffRows reads added, removed, context and gap lines', () => {
  assert.deepEqual(diffRows('+12 added\n-3 removed\n 4 kept\n   ...\n'), [
    { kind: 'add', sign: '+', num: '12', text: 'added' },
    { kind: 'del', sign: '−', num: '3', text: 'removed' },
    { kind: 'ctx', sign: ' ', num: '4', text: 'kept' },
    { kind: 'gap', sign: ' ', num: '', text: '...' },
  ]);
});

test('toolResult summarizes bash, edit, read and running tools', () => {
  assert.deepEqual(toolResult({ name: 'bash', status: 'running' }), { text: 'Running…' });
  assert.deepEqual(
    toolResult({ name: 'bash', status: 'done', output: 'test result: ok. 9 passed; 1 failed; 0 ignored' }),
    { text: '9 passed · 1 failed', tone: 'bad' },
  );
  assert.deepEqual(
    toolResult({ name: 'bash', status: 'failed', output: 'boom\nexited with code 2' }),
    { text: 'Exit code 2', tone: 'bad' },
  );
  assert.deepEqual(
    toolResult({ name: 'edit', status: 'done', details: { diff: '+1 a\n+2 b\n-3 c' } }),
    { text: 'Added 2 lines, removed 1' },
  );
  assert.deepEqual(toolResult({ name: 'read', status: 'done', output: 'a\nb\nc' }), { text: 'Read 3 lines' });
});

test('applyRecord builds a turn from live records', () => {
  const latest = [];
  const { c, loadSnapshot, applyRecord } = transcriptModel({ onLatest: (l) => latest.push(l) });
  loadSnapshot({ messages: [], state: { isStreaming: false }, questions: [] });
  for (const r of [
    { type: 'agent_start' },
    { type: 'message_start', message: { role: 'user', content: 'run the tests' } },
    { type: 'message_start', message: { role: 'assistant', content: [] } },
    { type: 'message_update', assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: 'On it' } },
    { type: 'message_end', message: { role: 'assistant', content: [{ type: 'text', text: 'On it.' }] } },
    { type: 'tool_execution_start', toolCallId: 't1', toolName: 'bash', args: { command: 'cargo test' } },
    { type: 'tool_execution_update', toolCallId: 't1', partialResult: { content: [{ type: 'text', text: 'Compiling' }] } },
    { type: 'tool_execution_end', toolCallId: 't1', isError: false, result: { content: [{ type: 'text', text: 'ok' }] } },
    { type: 'agent_settled' },
  ]) applyRecord(r);
  assert.deepEqual(c.items.map((i) => i.kind), ['user', 'assistant', 'tool', 'worked']);
  assert.equal(c.items[1].blocks[0].text, 'On it.');
  assert.equal(c.items[1].streaming, false);
  assert.equal(c.items[2].status, 'done');
  assert.equal(c.items[2].output, 'ok');
  assert.equal(c.working, false);
  assert.deepEqual(latest, [{ lead: 'On it.' }, { lead: 'Running', code: 'cargo test' }]);
});

test('a message update before its start leaves a pending block for the gap', () => {
  const { c, loadSnapshot, applyRecord } = transcriptModel();
  loadSnapshot({ messages: [] });
  applyRecord({ type: 'message_update', assistantMessageEvent: { type: 'text_delta', contentIndex: 1, delta: 'hi' } });
  assert.deepEqual(c.items[0].blocks, [{ type: 'pending', text: '' }, { type: 'text', text: 'hi' }]);
});

const turn = [
  { role: 'user', content: 'go' },
  {
    role: 'assistant',
    content: [
      { type: 'toolCall', id: 'ok', name: 'read', arguments: { path: 'a' } },
      { type: 'toolCall', id: 'bad', name: 'read', arguments: { path: 'b' } },
      { type: 'toolCall', id: 'open', name: 'bash', arguments: { command: 'sleep 9' } },
    ],
  },
  { role: 'toolResult', toolCallId: 'ok', content: 'x' },
  { role: 'toolResult', toolCallId: 'bad', content: 'nope', isError: true },
];
const statuses = (c) => c.items.filter((i) => i.kind === 'tool').map((i) => [i.id, i.status]);

test('loadSnapshot keeps unanswered calls running while the agent streams', () => {
  const { c, loadSnapshot, applyRecord } = transcriptModel();
  loadSnapshot({ messages: turn, state: { isStreaming: true } });
  assert.deepEqual(statuses(c), [['ok', 'done'], ['bad', 'failed'], ['open', 'running']]);
  // Its start record reuses the snapshot's item instead of adding a second.
  applyRecord({ type: 'tool_execution_start', toolCallId: 'open', toolName: 'bash', args: { command: 'sleep 9' } });
  assert.deepEqual(statuses(c), [['ok', 'done'], ['bad', 'failed'], ['open', 'running']]);
});

test('loadSnapshot marks unanswered calls failed once the agent stopped', () => {
  const { c, loadSnapshot } = transcriptModel();
  loadSnapshot({ messages: turn, state: { isStreaming: false } });
  assert.deepEqual(statuses(c), [['ok', 'done'], ['bad', 'failed'], ['open', 'failed']]);
});

test('a new snapshot keeps each still-asked question\u2019s answer state and draft', () => {
  const { c, loadSnapshot } = transcriptModel();
  const ask = (id) => ({ id, method: 'input', title: `Q ${id}` });
  loadSnapshot({ messages: [], questions: [ask('a'), ask('b'), ask('c')] });
  Object.assign(c.questions.get('a'), { done: true });
  Object.assign(c.questions.get('b'), { busy: true, draft: 'half typed' });
  loadSnapshot({ messages: [], questions: [ask('a'), ask('b')] });
  assert.deepEqual([...c.questions.keys()], ['a', 'b']);
  assert.equal(c.questions.get('a').done, true);
  assert.equal(c.questions.get('b').busy, true);
  assert.equal(c.questions.get('b').draft, 'half typed');
});

const words = (c) => c.items.map((i) => i.text ?? i.output ?? i.blocks?.map((b) => b.text).join('') ?? i.kind);

test('an earlier page goes before the snapshot and the message being written goes on', () => {
  const latest = [];
  const { c, loadSnapshot, applyRecord, prepend } = transcriptModel({ onLatest: (l) => latest.push(l) });
  loadSnapshot({ messages: [{ role: 'user', content: 'now' }], historyBefore: 'e9', questions: [{ id: 'q', method: 'confirm' }] });
  assert.equal(c.before, 'e9');
  applyRecord({ type: 'message_start', message: { role: 'assistant', content: [] } });
  const seen = latest.length;
  prepend({ messages: [{ role: 'user', content: 'first' }, { role: 'assistant', content: 'old answer' }], historyBefore: 'e2' });
  applyRecord({ type: 'message_update', assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: 'new' } });
  assert.deepEqual(words(c), ['first', 'old answer', 'now', 'new']);
  assert.equal(c.before, 'e2');
  assert.equal(latest.length, seen, 'the inbox keeps the latest action');
  assert.equal(c.questions.size, 1);
  prepend({ messages: [], historyBefore: null });
  assert.equal(c.before, null);
  // A new snapshot starts over, and one from an older server has no cursor.
  loadSnapshot({ messages: [] });
  assert.deepEqual([c.items.length, c.before], [0, null]);
});

test('a result whose call is in an earlier page shows with it once it comes', () => {
  const { c, loadSnapshot, prepend } = transcriptModel();
  const call = (id) => ({ role: 'assistant', content: [{ type: 'toolCall', id, name: 'read', arguments: { path: 'a' } }] });
  loadSnapshot({ messages: [{ role: 'toolResult', toolCallId: 'b', content: 'kept' }, { role: 'user', content: 'now' }], historyBefore: 'e5' });
  assert.deepEqual(statuses(c), [], 'no half of a call');
  prepend({ messages: [{ role: 'toolResult', toolCallId: 'a', content: 'x', isError: true }, { role: 'user', content: 'then' }], historyBefore: 'e3' });
  assert.deepEqual(statuses(c), []);
  prepend({ messages: [call('a'), call('b'), call('lost')], historyBefore: null });
  assert.deepEqual(statuses(c), [['a', 'failed'], ['b', 'done'], ['lost', 'failed']]);
  assert.equal(c.tools.get('b').output, 'kept');
});

test('a call that ended before its page came shows how it ended', () => {
  const { c, loadSnapshot, applyRecord, prepend } = transcriptModel();
  loadSnapshot({ messages: [{ role: 'user', content: 'now' }], state: { isStreaming: true }, historyBefore: 'e5' });
  applyRecord({ type: 'tool_execution_end', toolCallId: 'a', isError: false, result: { content: 'late' } });
  assert.deepEqual(statuses(c), []);
  prepend({ messages: [{ role: 'assistant', content: [{ type: 'toolCall', id: 'a', name: 'read', arguments: {} }] }], historyBefore: null });
  assert.deepEqual(statuses(c), [['a', 'done']]);
  assert.equal(c.tools.get('a').output, 'late');
});

test('earlier shell and extension rows never share a name with the ones shown', () => {
  const { c, loadSnapshot, applyRecord, prepend } = transcriptModel();
  const shell = (output) => ({ role: 'bashExecution', command: 'ls', output });
  const note = (content) => ({ role: 'custom', customType: 'note', content });
  loadSnapshot({ messages: [shell('1'), note('2')], historyBefore: 'e5' });
  const shown = c.items.map((i) => i.id);
  assert.deepEqual(shown, ['shell-0', 'custom-1']);
  prepend({ messages: [shell('0'), note('0')], historyBefore: 'e3' });
  prepend({ messages: [shell('0'), note('0')], historyBefore: null });
  applyRecord({ type: 'message_end', message: note('3') });
  const ids = c.items.map((i) => i.id);
  assert.deepEqual(ids.slice(4), [...shown, 'custom-2'], 'the shown ones keep theirs');
  assert.equal(new Set(ids).size, ids.length);
});

test('an earlier page changes neither the plan nor the latest state of a surface', () => {
  const { c, loadSnapshot, applyRecord, prepend } = transcriptModel();
  const drawn = (id, surface, version) => ({ role: 'toolResult', toolCallId: id, content: '', details: { id: surface, version, kind: 'checklist', spec: {} } });
  const plan = (id, title) => ({ role: 'toolResult', toolCallId: id, content: '', details: { gentleTodo: { tasks: [{ title, status: 'pending' }] } } });
  const calls = (...list) => ({ role: 'assistant', content: list.map(([id, name]) => ({ type: 'toolCall', id, name, arguments: {} })) });
  loadSnapshot({ messages: [calls(['s3', 'gentle_ui'], ['t2', 'todo']), drawn('s3', 'board', 3), plan('t2', 'now')], historyBefore: 'e5' });
  const board = c.surfaces.get('board');
  assert.ok(board, 'the surface is drawn');
  prepend({ messages: [calls(['s1', 'gentle_ui'], ['s2', 'gentle_ui'], ['o1', 'gentle_ui'], ['o2', 'gentle_ui'], ['t1', 'todo']),
    drawn('s1', 'board', 1), drawn('s2', 'board', 9), drawn('o1', 'old', 1), drawn('o2', 'old', 2), plan('t1', 'then')], historyBefore: null });
  assert.equal(c.surfaces.get('board'), board);
  assert.equal(board.snap.version, 3);
  assert.equal(board.owner.id, 's3', 'drawn where the reader has it');
  assert.equal(c.tools.get('s1').surface, undefined);
  assert.equal(c.surfaces.get('old').snap.version, 2, 'one only the page has shows its last state');
  assert.equal(c.surfaces.get('old').owner.id, 'o1');
  assert.equal(c.todo[0].title, 'now');
  applyRecord({ type: 'tool_execution_start', toolCallId: 's4', toolName: 'gentle_ui', args: {} });
  applyRecord({ type: 'tool_execution_end', toolCallId: 's4', result: drawn('s4', 'board', 4) });
  assert.equal(board.snap.version, 4);
});

test('parentPath and joinPath handle POSIX and Windows paths', () => {
  assert.equal(parentPath('/'), null);
  assert.equal(parentPath(''), null);
  assert.equal(parentPath('/home'), '/');
  assert.equal(parentPath('/home/me/'), '/home');
  assert.equal(parentPath('C:\\'), null);
  assert.equal(parentPath('C:/'), null);
  assert.equal(parentPath('C:\\Users'), 'C:\\');
  assert.equal(parentPath('C:\\Users\\me'), 'C:\\Users');
  assert.equal(parentPath('C:/Users/me'), 'C:/Users');
  assert.equal(joinPath('/', 'home'), '/home');
  assert.equal(joinPath('/home', 'me'), '/home/me');
  assert.equal(joinPath('C:\\', 'Users'), 'C:\\Users');
  assert.equal(joinPath('C:\\Users', 'me'), 'C:\\Users\\me');
});

test('a malformed hash routes to the inbox and an invalid time reads as unknown', () => {
  assert.deepEqual(routeParts('#/s/%E0%A4%A/x'), []);
  assert.deepEqual(routeParts('#/s/m%201/s1'), ['s', 'm 1', 's1']);
  assert.equal(ago(Number.NaN), 'unknown time');
  assert.equal(ago(1e20), 'unknown time');
  assert.equal(ago('soon'), 'unknown time');
});

test('groupOf maps states to inbox groups, unknown ones to done', () => {
  assert.deepEqual(['waiting', 'error', 'working', 'idle', 'odd'].map(groupOf), ['need', 'error', 'working', 'open', 'open']);
});

// The declarations of the stylesheet's rule for exactly `selector`.
const css = readFileSync(new URL('../app.css', import.meta.url), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const rule = (selector) => {
  const found = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].find(([, sel]) => sel.split(',').map((s) => s.trim()).includes(selector));
  return found ? found[2].replace(/\s+/g, ' ') : '';
};

test('only the lists scroll: the page stays put and the keyboard resizes the layout', () => {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  assert.match(html, /name="viewport" content="[^"]*interactive-widget=resizes-content/);
  for (const page of ['html', 'body']) {
    assert.match(rule(page), /overflow: hidden/, page);
    assert.match(rule(page), /overscroll-behavior: none/, page);
  }
  for (const list of ['.scroll', '.tx', '.asks']) {
    assert.match(rule(list), /overflow-y: auto/, list);
    assert.match(rule(list), /overscroll-behavior: contain/, list);
  }
});

// #1338: on the iOS home screen 100% stops short of the screen's bottom, so the
// page is 100dvh tall and the shell and the full sheet take the page's height.
test('the shell is exactly as tall as the page that clips it', () => {
  assert.match(rule('html'), /height: 100%; height: 100dvh/);
  assert.match(rule('.app'), /height: 100%/);
  assert.doesNotMatch(rule('.app'), /[dsl]?vh/);
  assert.match(rule('.sheet-back.full .sheet'), /height: 100%/);
  assert.doesNotMatch(rule('.sheet-back.full .sheet'), /[dsl]?vh/);
});

// #1338: iOS ignores resizes-content, so with the keyboard open the page takes
// the visible viewport's height instead of shifting the header off the top.
test('with the keyboard open the page fits above it and stays at the top', () => {
  assert.match(rule('html.keyboard'), /height: var\(--vvh\)/);
  assert.match(rule('html.keyboard body'), /height: var\(--vvh\)/);
  assert.match(rule('html.keyboard .app'), /padding-bottom: 0/);

  const listeners = {};
  const props = new Map();
  const classes = new Set();
  const scrolls = [];
  const vv = { height: 852, offsetTop: 0, addEventListener: (name, fn) => { listeners[name] = fn; } };
  const win = {
    innerWidth: 393,
    innerHeight: 852,
    scrollY: 0,
    visualViewport: vv,
    scrollTo: (x, y) => { scrolls.push([x, y]); win.scrollY = y; },
    document: { documentElement: {
      style: { setProperty: (k, v) => props.set(k, v), removeProperty: (k) => props.delete(k) },
      classList: { toggle: (k, on) => (on ? classes.add(k) : classes.delete(k)) },
    } },
  };
  app.fitKeyboard(win);
  assert.equal(classes.has('keyboard'), false);
  assert.equal(props.has('--vvh'), false);
  // The status bar's height is not a keyboard: the page keeps its 100dvh.
  vv.height = 793;
  listeners.resize();
  assert.equal(classes.has('keyboard'), false);
  // The keyboard opens and iOS scrolls the page to reveal the composer.
  vv.height = 500;
  win.scrollY = 300;
  listeners.resize();
  assert.equal(classes.has('keyboard'), true);
  assert.equal(props.get('--vvh'), '500px');
  assert.deepEqual(scrolls.at(-1), [0, 0]);
  vv.offsetTop = 40;
  listeners.scroll();
  assert.deepEqual(scrolls.at(-1), [0, 0]);
  vv.offsetTop = 0;
  // It closes.
  vv.height = 852;
  listeners.resize();
  assert.equal(classes.has('keyboard'), false);
  assert.equal(props.has('--vvh'), false);
  // Turning the phone is not a keyboard either.
  win.innerWidth = 852;
  vv.height = 393;
  listeners.resize();
  assert.equal(classes.has('keyboard'), false);
  // Pinch zoom shrinks the visual viewport without a keyboard: the page keeps
  // its height and safe area, is not scrolled, and the zoom sets no baseline.
  win.innerWidth = 393;
  vv.height = 852;
  listeners.resize();
  const before = scrolls.length;
  vv.scale = 2;
  vv.height = 426;
  win.scrollY = 200;
  listeners.resize();
  listeners.scroll();
  assert.equal(classes.has('keyboard'), false);
  assert.equal(props.has('--vvh'), false);
  assert.equal(scrolls.length, before, 'a zoomed page is not scrolled back');
  vv.scale = 0.5;
  vv.height = 1704;
  listeners.resize();
  // Back at scale 1 the keyboard is still told from the real height.
  vv.scale = 1;
  vv.height = 852;
  win.scrollY = 0;
  listeners.resize();
  vv.height = 793;
  listeners.resize();
  assert.equal(classes.has('keyboard'), false, 'a zoomed-out height is no baseline');
  vv.height = 500;
  listeners.resize();
  assert.equal(classes.has('keyboard'), true);
  assert.equal(props.get('--vvh'), '500px');
  // Zooming back out, iOS can report scale 1 with a zoomed-out height for a
  // moment: no baseline above the page's own height, so 852 is no keyboard.
  vv.height = 1704;
  listeners.resize();
  vv.height = 852;
  listeners.resize();
  assert.equal(classes.has('keyboard'), false, 'a stale zoomed-out height is no baseline');
  assert.equal(props.has('--vvh'), false);
  // No visualViewport: nothing to do.
  assert.doesNotThrow(() => app.fitKeyboard({}));
});

test('the iOS Home Screen shell uses the normal safe-area padding without extra top space', () => {
  assert.match(rule('.app'), /padding: env\(safe-area-inset-top\) env\(safe-area-inset-right\) env\(safe-area-inset-bottom\) env\(safe-area-inset-left\);/);
  assert.doesNotMatch(rule('.app'), /padding-top:/);
  assert.doesNotMatch(rule('html.ios-home .app'), /\bpadding(?:-top)?:/);
});

test('fixed sheet backdrops and dialogs fit the same visible area as the composer', () => {
  assert.match(rule('html.keyboard .sheet-back'), /bottom: auto; height: var\(--vvh\)/);
  assert.match(rule('html.keyboard .sheet'), /max-height: 100%; padding-bottom: 0/);
  assert.match(rule('.sheet-body'), /overflow-y: auto/);
  assert.match(rule('.sheet'), /padding-bottom: env\(safe-area-inset-bottom\)/);
});

function phoneViewport(standalone, localStorage, userAgent = 'iPhone') {
  // One listener table per target: a window scroll is not a viewport scroll.
  const handlers = { vv: {}, doc: {}, win: {} };
  const on = (target) => (name, fn) => { handlers[target][name] = fn; };
  const classes = new Set(), styles = new Map();
  const root = {
    classList: { toggle: (key, on) => on ? classes.add(key) : classes.delete(key) },
    style: { setProperty: (k, v) => styles.set(k, v), removeProperty: (k) => styles.delete(k) },
  };
  const vv = { height: 852, scale: 1, addEventListener: on('vv') };
  const doc = { documentElement: root, addEventListener: on('doc') };
  const scrolls = [];
  // Timers run only when the test lets time pass (settle).
  const timers = new Map();
  const delays = [];
  let nextTimer = 1;
  const win = { document: doc, navigator: { standalone, userAgent }, innerWidth: 393, innerHeight: 852,
    visualViewport: vv, addEventListener: on('win'), localStorage, scrollY: 0,
    scrollTo: (x, y) => { scrolls.push([x, y]); win.scrollY = y; },
    setTimeout: (fn, delay) => { delays.push(delay); timers.set(nextTimer, fn); return nextTimer++; },
    clearTimeout: (id) => { timers.delete(id); } };
  app.fitKeyboard(win);
  const fire = (name) => { for (const target of Object.values(handlers)) target[name]?.({ type: name }); };
  const fireOn = (target, name) => handlers[target][name]?.({ type: name });
  const settle = () => {
    for (const [id, fn] of [...timers]) {
      timers.delete(id);
      fn();
    }
  };
  return { win, doc, vv, classes, scrolls, fire, fireOn, settle, delays, height: () => styles.get('--vvh') };
}

// What an iPhone 15 Pro on iOS 27 reports in a Home Screen app: the layout
// itself shrinks with the keyboard (innerHeight and vv both 852 -> 456), and
// after a rotation both report 784 while the keyboard still covers ~396 px.
const memory = () => {
  const items = new Map();
  return { getItem: (k) => items.get(k) ?? null, setItem: (k, v) => items.set(k, String(v)) };
};
const keyboard = (env, height) => {
  env.doc.activeElement = { tagName: 'TEXTAREA' };
  env.fire('focusin');
  env.win.innerHeight = env.vv.height = height;
  env.fire('resize');
};
const dismiss = (env) => {
  env.doc.activeElement = null;
  env.fire('focusout');
  env.win.innerHeight = env.vv.height = 852;
  env.fire('resize');
  env.settle();
};
const rotate = (env) => {
  Object.assign(env.win, { innerWidth: 852, innerHeight: 393 });
  env.vv.height = 393;
  env.fire('orientationchange');
  Object.assign(env.win, { innerWidth: 393, innerHeight: 852 });
  env.vv.height = 852;
  env.fire('resize');
};

test('a Home Screen iPhone learns the keyboard when the whole layout shrinks with it', () => {
  const env = phoneViewport(true, memory());
  keyboard(env, 456);
  assert.equal(env.height(), '456px', 'a 396 px drop is a keyboard, even with innerHeight down too');
  dismiss(env);
  rotate(env);
  keyboard(env, 784);
  assert.equal(env.height(), '456px', 'the 784 WebKit reports after a rotation is not the visible area');
  dismiss(env);
  assert.equal(env.height(), undefined);
});

// Seen on the iPhone: after a rotation WebKit also reported a live keyboard
// 26 px too short (481.65625 instead of 456), covering the composer's edge.
test('after a rotation the keyboard WebKit reports is not learned, nor beats a real one', () => {
  const storage = memory();
  const env = phoneViewport(true, storage);
  keyboard(env, 456);
  dismiss(env);
  rotate(env);
  keyboard(env, 481.65625);
  assert.equal(env.height(), '456px', 'the smaller, measured height wins');
  assert.deepEqual(JSON.parse(storage.getItem('gentle-shell.keyboard'))[393], { full: 852, height: 456 });
  dismiss(env);
  keyboard(env, 420);
  assert.equal(env.height(), '420px', 'a taller keyboard still fits above it');
});

// Seen on an iPad (it reports a Mac user agent): its page keeps 768 px with
// the keyboard and vv reports the keyboard truthfully (360), but rotated
// with the keyboard open the page was never seen unfocused in landscape, and
// its keyboard key hides the keyboard without blurring the field.
test('an iPad keeps the composer above a keyboard it rotated with', () => {
  const env = phoneViewport(true, memory(), 'Macintosh');
  Object.assign(env.win, { innerWidth: 768, innerHeight: 1024 });
  env.vv.height = 1024;
  env.fire('resize');
  env.doc.activeElement = { tagName: 'TEXTAREA' };
  env.fire('focusin');
  env.vv.height = 704;
  env.fire('resize');
  assert.equal(env.height(), '704px');
  Object.assign(env.win, { innerWidth: 1024, innerHeight: 768 });
  env.vv.height = 360;
  env.fire('orientationchange');
  env.fire('resize');
  assert.equal(env.height(), '360px', 'landscape, never seen unfocused');
  env.vv.height = 768;
  env.fire('resize');
  assert.equal(env.height(), undefined, 'keyboard hidden, field still focused');
  env.vv.height = 360;
  env.fire('resize');
  assert.equal(env.height(), '360px');
});

// Focus moving between two fields passes through the body with the keyboard
// still up, when a Home Screen app's innerHeight already reads the shrunken
// page: that is not the page without the keyboard.
// Seen on an iPhone 15 Pro: turned on its side with nothing focused, iOS
// reported a half-turned page (393 wide, 393 tall), which became the upright
// page's height; back upright with the keyboard, its 68 px sliver then matched
// nothing and the composer stayed under the keyboard.
test('a half-turned reading does not become the upright page height', () => {
  const env = phoneViewport(true, memory());
  keyboard(env, 456);
  dismiss(env);
  Object.assign(env.win, { innerWidth: 393, innerHeight: 393 });
  env.vv.height = 393;
  env.fire('orientationchange');
  Object.assign(env.win, { innerWidth: 852, innerHeight: 393 });
  env.fire('resize');
  env.doc.activeElement = { tagName: 'TEXTAREA' };
  env.fire('focusin');
  env.win.innerHeight = env.vv.height = 325;
  env.fire('resize');
  Object.assign(env.win, { innerWidth: 393, innerHeight: 784 });
  env.vv.height = 784;
  env.fire('orientationchange');
  env.fire('resize');
  assert.equal(env.height(), '456px', 'upright again, above the keyboard it measured');
});

// Reported by fisidj on an iPhone 17 Pro Max: with the keyboard open, every
// button took two taps. Tapping one takes the focus from the field; dropping
// the layout at once moved the button from under the finger before iOS
// delivered the click.
test('a tap that takes the focus from the field keeps the layout until the click lands', () => {
  const env = phoneViewport(true, memory());
  keyboard(env, 456);
  env.doc.activeElement = null;
  env.fire('focusout');
  assert.deepEqual(env.delays, [250], 'focusout schedules one 250 ms hold');
  assert.equal(env.height(), '456px', 'the button stays under the finger');
  env.win.innerHeight = env.vv.height = 852;
  env.fire('resize');
  assert.equal(env.height(), '456px', 'the keyboard sliding away does not drop it early');
  env.settle();
  assert.equal(env.height(), undefined, 'then the composer goes back down');
  keyboard(env, 456);
  assert.equal(env.height(), '456px', 'the page height was learned again once it closed');
});

test('moving focus between fields keeps the keyboard fitted', () => {
  const env = phoneViewport(true, memory());
  keyboard(env, 456);
  env.doc.activeElement = null;
  env.fire('focusout');
  env.doc.activeElement = { tagName: 'INPUT', type: 'search' };
  env.fire('focusin');
  assert.equal(env.height(), '456px', 'still above the keyboard in the second field');
  dismiss(env);
  assert.equal(env.height(), undefined);
  keyboard(env, 456);
  assert.equal(env.height(), '456px', 'the page height was learned again once it closed');
});

// A previewed page's fields are inside its frame: the focused element out here
// is the frame, with the keyboard up or not.
test('a keyboard opened from a field of a previewed page fits the page above it too', () => {
  for (const standalone of [true, false]) {
    const env = phoneViewport(standalone, memory());
    env.doc.activeElement = { tagName: 'IFRAME' };
    env.fire('focusin');
    assert.equal(env.height(), undefined, 'a page touched, no keyboard');
    env.vv.height = 456;
    if (standalone) env.win.innerHeight = 456;
    env.win.scrollY = 300; // iOS shows the field
    env.fire('resize');
    assert.equal(env.height(), '456px');
    assert.equal(env.classes.has('keyboard'), true);
    // The keyboard goes, the frame keeps the focus.
    env.win.innerHeight = env.vv.height = 852;
    env.fire('resize');
    assert.equal(env.height(), undefined);
    assert.equal(env.classes.has('keyboard'), false);
    // The bar WebKit reports after a rotation is no keyboard here: a frame's
    // focus doesn't say that one of its fields has it.
    keyboard(env, 456);
    dismiss(env);
    rotate(env);
    env.doc.activeElement = { tagName: 'IFRAME' };
    env.win.innerHeight = env.vv.height = 784;
    env.fire('resize');
    assert.equal(env.height(), undefined);
  }
});

test('a Home Screen iPhone remembers the keyboard across launches', () => {
  const storage = memory();
  keyboard(phoneViewport(true, storage), 456);
  // A later launch: landscape first, then portrait, never opened upright.
  const env = phoneViewport(true, storage);
  rotate(env);
  keyboard(env, 784);
  assert.equal(env.height(), '456px');
  // Without anything remembered, there is nothing safe to guess.
  const fresh = phoneViewport(true, memory());
  rotate(fresh);
  keyboard(fresh, 784);
  assert.equal(fresh.height(), undefined);
  // A storage the browser refuses is no memory, not an error.
  const refused = { getItem() { throw new Error('denied'); }, setItem() { throw new Error('denied'); } };
  assert.doesNotThrow(() => keyboard(phoneViewport(true, refused), 456));
});

test('the page iOS scrolls up when the keyboard comes back is put back, unless zoomed', () => {
  const env = phoneViewport(true, memory());
  keyboard(env, 456);
  env.win.scrollY = 511;
  env.fireOn('win', 'scroll');
  assert.deepEqual(env.scrolls.at(-1), [0, 0]);
  assert.equal(env.win.scrollY, 0);
  env.vv.scale = 1.5;
  env.win.scrollY = 120;
  const before = env.scrolls.length;
  env.fireOn('win', 'scroll');
  assert.equal(env.scrolls.length, before, 'a pinch-zoomed page pans freely');
});

test('an installed iPhone can recover a measured keyboard after rotating back', () => {
  const { win, doc, vv, fire, height, classes } = phoneViewport(true);
  doc.activeElement = { tagName: 'TEXTAREA' };
  vv.height = 466;
  fire('resize');
  assert.equal(height(), '466px');
  doc.activeElement = null;
  fire('focusout');
  win.innerWidth = 852;
  win.innerHeight = vv.height = 393;
  fire('orientationchange');
  win.innerWidth = 393;
  win.innerHeight = vv.height = 852;
  fire('resize');
  doc.activeElement = { tagName: 'TEXTAREA' };
  fire('focusin');
  win.innerHeight = vv.height = 784;
  fire('resize');
  assert.equal(height(), '466px');
  assert.equal(classes.has('ios-home'), true);
  win.innerHeight = vv.height = 852;
  fire('resize');
  assert.equal(height(), undefined, 'dismissal with focus retained');
  fire('pageshow');
  assert.equal(height(), undefined, 'a hardware keyboard needs no inset');
});

test('Safari releases a stale keyboard inset on blur or return without an editor', () => {
  const { doc, vv, fire, settle, height, classes } = phoneViewport(false);
  doc.activeElement = { tagName: 'INPUT' };
  vv.height = 390;
  fire('resize');
  assert.equal(height(), '390px');
  doc.activeElement = null;
  fire('focusout');
  settle();
  assert.equal(height(), undefined);
  fire('resize');
  assert.equal(height(), undefined, 'permission prompt, no editor');
  doc.activeElement = { tagName: 'TEXTAREA' };
  fire('focusin');
  assert.equal(height(), '390px');
  doc.activeElement = null;
  fire('visibilitychange');
  assert.equal(height(), undefined);
  assert.equal(classes.has('ios-home'), false);
});

// An iPhone 17 Pro Max (440x956 CSS px) in a Home Screen app, upright, with a
// finger unless told otherwise. iOS shrinks the layout with the keyboard, so
// innerHeight and the visible area read the same.
function sideViewport({ standalone = true, coarse = true, userAgent = 'iPhone', width = 440, height = 956 } = {}) {
  const handlers = { vv: {}, doc: {}, win: {} };
  const on = (target) => (name, fn) => { (handlers[target][name] ||= []).push(fn); };
  const classes = new Set(), styles = new Map();
  const root = {
    classList: { toggle: (k, v) => (v ? classes.add(k) : classes.delete(k)) },
    style: { setProperty: (k, v) => styles.set(k, v), removeProperty: (k) => styles.delete(k) },
  };
  const vv = { width, height, offsetTop: 0, scale: 1, addEventListener: on('vv') };
  const doc = { documentElement: root, activeElement: null, addEventListener: on('doc') };
  const win = {
    document: doc, innerWidth: width, innerHeight: height, scrollY: 0, scrollTo() {},
    navigator: { standalone, userAgent },
    matchMedia: (query) => ({ matches: query === '(pointer: coarse)' ? coarse : false }),
    visualViewport: vv, localStorage: memory(), addEventListener: on('win'),
  };
  app.fitKeyboard(win);
  const fire = (name) => { for (const target of Object.values(handlers)) for (const fn of target[name] ?? []) fn(); };
  const reads = (w, h) => {
    win.innerWidth = vv.width = w;
    win.innerHeight = vv.height = h;
  };
  const type = (w, h) => {
    doc.activeElement = { tagName: 'TEXTAREA' };
    fire('focusin');
    reads(w, h);
    fire('resize');
  };
  const leave = (w, h) => {
    doc.activeElement = null;
    fire('focusout');
    reads(w, h);
    fire('resize');
  };
  const turn = (w, h) => {
    reads(w, h);
    fire('orientationchange');
    fire('resize');
  };
  return { vv, classes, styles, type, leave, turn, blind: () => classes.has('blind') };
}

// Seen on the iPhone: on its side WebKit reports the keyboard as a 68 px
// sliver (440 -> 372) while only ~150 px stay visible above it.
const toItsSide = (env) => {
  env.type(440, 541);
  env.leave(440, 956);
  env.turn(956, 440);
  env.type(956, 372);
};

test('an installed iPhone on its side, typing with no keyboard fitted, puts the composer at the top', () => {
  const env = sideViewport();
  env.type(440, 541);
  assert.equal(env.blind(), false, 'upright and fitted');
  toItsSide(env);
  assert.equal(env.classes.has('keyboard'), false, 'the 68 px sliver is not fitted');
  assert.equal(env.blind(), true);
  // Launched on its side: nothing remembered, the sliver alone.
  const fresh = sideViewport({ width: 956, height: 440 });
  fresh.type(956, 372);
  assert.equal(fresh.blind(), true);
});

test('upright, the same unfitted sliver never puts the composer at the top', () => {
  const env = sideViewport();
  env.type(440, 888);
  assert.equal(env.classes.has('keyboard'), false);
  assert.equal(env.blind(), false);
});

test('a fine pointer, a Safari tab or an iPad never puts the composer at the top on its side', () => {
  for (const options of [{ coarse: false }, { standalone: false }, { userAgent: 'Macintosh' }, { userAgent: 'iPad' }]) {
    const env = sideViewport(options);
    toItsSide(env);
    assert.equal(env.blind(), false, JSON.stringify(options));
  }
});

test('on its side a keyboard that fits, measured or remembered, keeps the composer at the bottom', () => {
  const env = sideViewport({ width: 956, height: 440 });
  env.type(956, 200);
  assert.equal(env.styles.get('--vvh'), '200px');
  assert.equal(env.blind(), false, 'measured');
  env.leave(956, 440);
  env.turn(440, 956);
  env.turn(956, 440);
  env.type(956, 372);
  assert.equal(env.styles.get('--vvh'), '200px', 'the saved keyboard fits the sliver');
  assert.equal(env.blind(), false, 'remembered');
});

test('leaving the field, even pinch-zoomed, or turning upright brings the header back', () => {
  const zoomed = sideViewport();
  toItsSide(zoomed);
  assert.equal(zoomed.blind(), true);
  zoomed.vv.scale = 2;
  zoomed.leave(956, 440);
  assert.equal(zoomed.blind(), false, 'left while zoomed');

  const left = sideViewport();
  toItsSide(left);
  left.leave(956, 440);
  assert.equal(left.blind(), false, 'left');

  const upright = sideViewport();
  toItsSide(upright);
  upright.turn(440, 372);
  assert.equal(upright.blind(), false, 'mid-turn, still typing');
  upright.turn(440, 888);
  assert.equal(upright.blind(), false, 'upright, still typing');
  assert.equal(upright.styles.get('--vvh'), '541px', 'above the keyboard remembered upright');
});

test('with the composer at the top the header, strip and task pill yield, and a sheet opens from the top', () => {
  assert.match(rule('html.blind .composer'), /order: -2/);
  assert.match(rule('html.blind .asks:focus-within'), /order: -3/);
  // The question answered there scrolls inside what the keyboard leaves in sight.
  assert.match(rule('html.blind .asks:focus-within'), /max-height: 110px/);
  assert.equal(rule('html.blind .asks.answering'), rule('html.blind .asks:focus-within'));
  // Both do not fit: the composer steps aside while a question is being answered.
  for (const answering of ['html.blind .asks:focus-within', 'html.blind .asks.answering', 'html.tight .asks:focus-within']) {
    assert.equal(rule(`${answering} ~ .composer`), ' display: none ', answering);
  }
  for (const near of ['html.blind .asks', 'html.blind .stopwrap', 'html.blind .queued']) assert.match(rule(near), /order: -1/, near);
  for (const hidden of ['html.blind .convhead', 'html.blind .strip', 'html.blind .todo-pill']) assert.match(rule(hidden), /display: none/, hidden);
  assert.match(rule('html.blind .sheet-back'), /align-items: flex-start/);
  assert.match(rule('.sheet-back.full'), /align-items: stretch/, 'the full sheet still fills the screen');
  // Every rule that names html.blind applies only under it.
  const blind = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .map(([, sel]) => sel.split(',').map((s) => s.trim()))
    .filter((sels) => sels.some((s) => s.includes('blind')));
  assert.ok(blind.length >= 5, 'the html.blind rules exist');
  for (const sels of blind) for (const sel of sels) assert.match(sel, /^html\.blind /, sel);
  // And without it nothing moves: no order on the column, the sheet from the bottom.
  for (const plain of ['.composer', '.asks', '.queued', '.stopwrap']) assert.doesNotMatch(rule(plain), /order:/, plain);
  assert.match(rule('.sheet-back'), /align-items: flex-end/);
});

// A screenshot taken with the keyboard open on an iPhone hides the keyboard
// but leaves its accessory bar on the page, the field still focused, while
// WebKit reports the full page again. Upright in a Home Screen app the page
// keeps the bar's 68 px until it goes. A clock the test drives stands in for
// win.setTimeout. An iPhone 15 Pro (393x852) in a Home Screen app unless told
// otherwise.
function screenshotViewport({ navigator = { standalone: true, userAgent: 'iPhone' }, coarse = true, width = 393, height = 852, session = memory(), local = memory() } = {}) {
  const handlers = { vv: {}, doc: {}, win: {} };
  const on = (target) => (name, fn) => { (handlers[target][name] ||= []).push(fn); };
  const classes = new Set(), styles = new Map();
  const root = {
    classList: { toggle: (k, v) => (v ? classes.add(k) : classes.delete(k)) },
    style: { setProperty: (k, v) => styles.set(k, v), removeProperty: (k) => styles.delete(k) },
  };
  let now = 0;
  const timers = [];
  let ids = 0;
  const log = []; // what moving the focus through a helper field did, in order
  const vv = { width, height, offsetTop: 0, scale: 1, addEventListener: on('vv') };
  const doc = { documentElement: root, activeElement: null, addEventListener: on('doc') };
  const win = {
    document: doc, innerWidth: width, innerHeight: height, scrollY: 0, scrollTo() {}, navigator,
    matchMedia: (query) => ({ matches: query === '(pointer: coarse)' ? coarse : false }),
    visualViewport: vv, localStorage: local, sessionStorage: session, addEventListener: on('win'),
    setTimeout: (fn, ms) => {
      timers.push({ id: ++ids, fn, at: now + ms });
      return ids;
    },
    clearTimeout: (id) => {
      const at = timers.findIndex((timer) => timer.id === id);
      if (at >= 0) timers.splice(at, 1);
    },
  };
  app.fitKeyboard(win);
  const fire = (name, event) => { for (const target of Object.values(handlers)) for (const fn of [...(target[name] ?? [])]) fn({ type: name, ...event }); };
  const attributes = (el) => {
    const attrs = new Map();
    el.getAttribute = (key) => attrs.get(key) ?? null;
    el.setAttribute = (key, value) => { attrs.set(key, String(value)); };
    return el;
  };
  // element.focus(): the one focused before loses the focus first.
  const take = (el) => {
    if (doc.activeElement && doc.activeElement !== el) {
      doc.activeElement = null;
      fire('focusout');
    }
    doc.activeElement = el;
    fire('focusin');
  };
  const helpers = []; // the elements the code put in the page
  doc.body = { append: (el) => { el.there = true; helpers.push(el); } };
  doc.createElement = (tag) => {
    const el = attributes({ tagName: tag.toUpperCase(), style: {}, there: false });
    el.remove = () => { el.there = false; };
    el.blur = () => {
      log.push('blur helper');
      if (doc.activeElement !== el) return;
      doc.activeElement = null;
      fire('focusout');
    };
    el.focus = () => {
      assert.ok(el.there, 'a field outside the page takes no focus');
      log.push(`focus helper ${el.getAttribute('inputmode')}`);
      take(el);
    };
    return el;
  };
  const wait = (ms) => {
    const end = now + ms;
    for (;;) {
      timers.sort((a, b) => a.at - b.at);
      if (!timers.length || timers[0].at > end) break;
      const next = timers.shift();
      now = next.at;
      next.fn();
    }
    now = end;
  };
  const field = (tagName = 'TEXTAREA', type) => {
    const el = { tagName, type, blurs: 0 };
    el.blur = () => {
      el.blurs += 1;
      if (doc.activeElement === el) {
        doc.activeElement = null;
        fire('focusout');
      }
    };
    return el;
  };
  const focus = (el) => {
    doc.activeElement = el;
    fire('focusin');
  };
  // A Home Screen app's layout shrinks with the keyboard; a tab's does not.
  const reads = (w, h) => {
    win.innerWidth = vv.width = w;
    if (navigator.standalone !== false) win.innerHeight = h;
    vv.height = h;
    fire('resize');
  };
  return {
    win, doc, vv, classes, styles, fire, wait, field, focus, reads, log,
    blind: () => classes.has('blind'),
    helpers, pending: () => timers.length,
  };
}

const reserve = (env) => [env.classes.has('keyboard'), env.styles.get('--vvh') ?? null];
const finger = (env, target) => {
  env.fire('touchstart', { target });
  env.fire('touchend', { target });
};
const inField = { closest: () => ({}) };
// The focus moved to the hidden field with no keyboard, then out of it.
const TAKEN = ['focus helper none', 'blur helper'];
// A screenshot as an iPhone tells it: the window loses the focus as the preview
// opens, has it back as it closes, and then the page is read, the keyboard gone.
const screenshot = (env, w = 393, h = 852) => {
  env.fire('blur');
  env.wait(3000);
  env.fire('focus');
  env.reads(w, h);
};
// Upright, typing above a keyboard (852 -> 456) when the screenshot is taken.
const barred = (env = screenshotViewport()) => {
  const box = env.field();
  env.focus(box);
  env.reads(393, 456);
  assert.deepEqual(reserve(env), [true, '456px'], 'fitted');
  screenshot(env);
  return { env, box };
};

test('upright, a screenshot leaves the composer right above the bar, its field still focused', () => {
  const { env, box } = barred();
  assert.deepEqual(reserve(env), [true, '784px'], 'the page less the 68 px bar');
  env.fire('scroll');
  env.wait(60000);
  assert.deepEqual(reserve(env), [true, '784px'], 'kept');
  assert.equal(env.doc.activeElement, box);
  assert.deepEqual([box.blurs, env.log, env.pending()], [0, [], 0], 'nothing tried without a finger');
  // The keyboard coming back fits as measured; the bar's room is never saved.
  finger(env, inField);
  env.reads(393, 456);
  assert.deepEqual(reserve(env), [true, '456px']);
  assert.deepEqual(JSON.parse(env.win.localStorage.getItem('gentle-shell.keyboard')), { 393: { full: 852, height: 456 } });
  // An iPhone 17 Pro Max.
  const max = screenshotViewport({ width: 440, height: 956 });
  max.focus(max.field());
  max.reads(440, 541);
  screenshot(max, 440, 956);
  assert.deepEqual(reserve(max), [true, '888px'], 'iPhone 17 Pro Max');
});

test('the first finger on the page takes the bar away, the page still until its tap is over', () => {
  const { env, box } = barred();
  env.fire('touchstart', {});
  assert.deepEqual(env.log, [], 'the finger still down');
  env.fire('touchend', {});
  assert.deepEqual(env.log, ['focus helper none'], 'within the touch, with no keyboard to bring up');
  env.wait(349);
  assert.deepEqual(reserve(env), [true, '784px'], 'nothing moves under the tap');
  env.wait(1);
  assert.deepEqual(env.log, TAKEN);
  assert.ok(env.helpers.every((el) => !el.there), 'nothing left in the page');
  assert.equal(env.doc.activeElement, null, 'nothing being edited');
  assert.deepEqual(reserve(env), [false, null], 'the whole page again');
  finger(env, {});
  env.wait(60000);
  assert.deepEqual(env.log, TAKEN, 'once per bar');
  // Typing again and another screenshot: the same.
  env.focus(box);
  env.reads(393, 456);
  screenshot(env);
  assert.deepEqual(reserve(env), [true, '784px'], 'another screenshot');
  finger(env, {});
  env.wait(350);
  assert.deepEqual([env.log, reserve(env)], [[...TAKEN, ...TAKEN], [false, null]], 'another screenshot');
});

test('after a turn, with the keyboard misread, a screenshot is told all the same', () => {
  // Seen on an iPhone 17 Pro Max: 888 of 956 with the keyboard up, then 894 or
  // the full page with only its bar left.
  for (const left of [894, 956]) {
    const env = screenshotViewport({ width: 440, height: 956 });
    const box = env.field();
    env.focus(box);
    env.reads(440, 541);
    box.blur();
    env.reads(440, 956);
    env.wait(250);
    env.fire('orientationchange');
    env.focus(box);
    env.reads(440, 888);
    assert.deepEqual(reserve(env), [true, '541px'], 'the keyboard measured before the turn');
    screenshot(env, 440, left);
    assert.deepEqual(reserve(env), [true, '888px'], `${left}: above the bar, not above a keyboard`);
    // A tap on the composer: the keyboard, misread as before.
    finger(env, inField);
    env.reads(440, 888);
    env.wait(350);
    assert.deepEqual(reserve(env), [true, '541px'], `${left}: the keyboard back`);
    screenshot(env, 440, left);
    finger(env, {});
    env.wait(350);
    assert.deepEqual([env.log, reserve(env)], [TAKEN, [false, null]], `${left}: taken away`);
  }
});

test('on its side the composer stays at the top until the first finger takes the bar away', () => {
  const env = screenshotViewport({ width: 956, height: 440 });
  env.focus(env.field());
  env.reads(956, 372);
  assert.equal(env.blind(), true, 'the composer at the top');
  screenshot(env, 956, 440);
  assert.deepEqual([env.blind(), reserve(env)], [true, [false, null]], 'nothing reserved there');
  finger(env, {});
  env.wait(349);
  assert.equal(env.blind(), true, 'nothing moves under the tap');
  env.wait(1);
  assert.deepEqual([env.log, env.blind()], [TAKEN, false], 'the composer back at the bottom');
});

test('on its side the question being answered stays put while the first finger takes the bar away', () => {
  const env = screenshotViewport({ width: 956, height: 440 });
  const marks = new Set();
  const card = { classList: { add: (name) => marks.add(name), remove: (name) => marks.delete(name) } };
  const field = env.field('INPUT', 'text');
  field.closest = (selector) => (selector === '.asks' ? card : null);
  env.focus(field);
  env.reads(956, 372);
  screenshot(env, 956, 440);
  assert.deepEqual([...marks], []);
  finger(env, {});
  assert.deepEqual([...marks], ['answering'], 'the focus left it, its place did not');
  env.wait(350);
  assert.deepEqual([[...marks], env.blind()], [[], false]);
});

test('the bar outlives a turn: the composer above it upright, and a tap on it brings the keyboard', () => {
  const env = screenshotViewport({ width: 440, height: 956 });
  const box = env.field();
  env.focus(box);
  env.reads(440, 541);
  env.fire('orientationchange');
  env.reads(956, 372);
  screenshot(env, 956, 440);
  env.fire('orientationchange');
  env.reads(956, 372); // half-turned, as the keyboard read there
  env.reads(440, 888);
  assert.deepEqual(reserve(env), [true, '888px'], 'upright again');
  // The bar alone reads as the misread keyboard does: no event tells it is back.
  finger(env, inField);
  env.wait(349);
  assert.deepEqual(reserve(env), [true, '888px'], 'nothing moves under the tap');
  env.wait(1);
  assert.deepEqual(reserve(env), [true, '541px'], 'the keyboard back');
});

test('a finger on a field while the bar is being taken away ends it at once, and a tap that moves the focus keeps it', () => {
  const quick = barred();
  finger(quick.env, {});
  quick.env.wait(100);
  quick.env.fire('touchstart', { target: inField });
  assert.deepEqual(quick.env.log, TAKEN, 'ready for its tap');
  quick.env.focus(quick.box);
  quick.env.reads(393, 456);
  quick.env.wait(60000);
  assert.equal(quick.env.doc.activeElement, quick.box, 'never let go afterwards');
  assert.deepEqual(reserve(quick.env), [true, '456px']);
  const { env } = barred();
  finger(env, {});
  const search = env.field('INPUT', 'search');
  env.focus(search);
  env.wait(350);
  assert.equal(env.doc.activeElement, search);
  assert.equal(search.blurs, 0);
  assert.ok(env.helpers.every((el) => !el.there));
  assert.deepEqual(reserve(env), [false, null]);
});

test('the field gone from the page behind the preview, the first finger still takes the bar away', () => {
  const env = screenshotViewport();
  env.focus(env.field());
  env.reads(393, 456);
  env.fire('blur');
  env.doc.activeElement = null;
  env.fire('focus');
  env.reads(393, 852);
  finger(env, {});
  env.wait(350);
  assert.deepEqual(env.log, TAKEN);
});

test('the field left by the bar’s check or for another one ends the room kept for it', () => {
  const { env, box } = barred();
  box.blur();
  env.wait(249);
  assert.deepEqual(reserve(env), [true, '784px'], 'still for a tapped button’s click');
  env.wait(1);
  assert.deepEqual(reserve(env), [false, null]);
  finger(env, {});
  env.wait(60000);
  assert.deepEqual(env.log, [], 'nothing to take away');
});

test('the attach menu hides the keyboard while the window is away: no bar, and the composer goes down with it', () => {
  const env = screenshotViewport();
  const box = env.field();
  env.focus(box);
  env.reads(393, 456);
  env.fire('blur');
  assert.deepEqual(reserve(env), [true, '456px'], 'the menu open, the keyboard still up');
  env.reads(393, 852);
  assert.deepEqual(reserve(env), [false, null], 'no gap');
  env.fire('focus');
  env.reads(393, 852);
  finger(env, {});
  env.wait(60000);
  assert.deepEqual([reserve(env), env.log, box.blurs], [[false, null], [], 0], 'the menu closed');
  // A tap brings the keyboard back, and from then on a screenshot is one again.
  finger(env, inField);
  env.reads(393, 456);
  screenshot(env);
  assert.deepEqual(reserve(env), [true, '784px']);
});

test('after a turn the attach menu hiding the misread keyboard leaves no gap either', () => {
  const env = screenshotViewport({ width: 440, height: 956 });
  const box = env.field();
  env.focus(box);
  env.reads(440, 541);
  env.fire('orientationchange');
  env.reads(440, 888);
  assert.deepEqual(reserve(env), [true, '541px'], 'the keyboard, misread');
  env.fire('blur');
  env.reads(440, 894);
  assert.deepEqual(reserve(env), [false, null], 'gone with the menu open');
  env.fire('focus');
  env.reads(440, 894);
  finger(env, {});
  env.wait(60000);
  assert.deepEqual([reserve(env), env.log], [[false, null], []], 'the menu closed: no bar to take away');
  finger(env, inField);
  env.reads(440, 888);
  env.wait(350);
  assert.deepEqual(reserve(env), [true, '541px'], 'a tap brings it back');
});

test('the window back with its keyboard, another app in front, or nothing being edited leave no bar', () => {
  // Control Center, say: the keyboard is still up, fitted or misread.
  for (const [w, h, up] of [[393, 852, 456], [956, 440, 372]]) {
    const env = screenshotViewport({ width: w, height: h });
    const box = env.field();
    env.focus(box);
    env.reads(w, up);
    const as = [env.blind(), reserve(env)];
    env.fire('blur');
    env.fire('focus');
    env.reads(w, up);
    finger(env, {});
    env.wait(60000);
    assert.deepEqual([env.blind(), reserve(env)], as, `${w} wide`);
    // The keyboard closed later on: not a screenshot.
    env.reads(w, h);
    finger(env, {});
    env.wait(60000);
    assert.deepEqual([env.log, box.blurs], [[], 0], `${w} wide`);
  }
  // Another app and back: iOS brings the keyboard up again.
  const other = screenshotViewport();
  other.focus(other.field());
  other.reads(393, 456);
  other.fire('blur');
  other.doc.visibilityState = 'hidden';
  other.fire('visibilitychange');
  other.doc.visibilityState = 'visible';
  other.fire('visibilitychange');
  other.fire('focus');
  other.reads(393, 852);
  assert.deepEqual(reserve(other), [false, null], 'on its way back');
  other.reads(393, 456);
  finger(other, {});
  other.wait(60000);
  assert.deepEqual([reserve(other), other.log], [[true, '456px'], []], 'another app');
  const idle = screenshotViewport();
  screenshot(idle);
  finger(idle, {});
  idle.wait(60000);
  assert.deepEqual([reserve(idle), idle.log], [[false, null], []], 'nothing being edited');
});

test('an iPhone Safari tab, an iPad, Android and a desktop do nothing about a screenshot', () => {
  for (const [navigator, coarse, w, h, up] of [
    [{ standalone: false, userAgent: 'iPhone' }, true, 393, 659, 330],
    [{ standalone: true, userAgent: 'Macintosh' }, true, 768, 1024, 704],
    [{ standalone: true, userAgent: 'iPad' }, true, 768, 1024, 704],
    [{ userAgent: 'Mozilla/5.0 (Linux; Android 15; Pixel 9) Chrome/140 Mobile' }, true, 412, 915, 500],
    [{ userAgent: 'Mozilla/5.0 (Windows NT 10.0) Chrome/140' }, false, 1200, 900, 500],
  ]) {
    const env = screenshotViewport({ navigator, coarse, width: w, height: h });
    const box = env.field();
    env.focus(box);
    env.reads(w, up);
    screenshot(env, w, h);
    assert.deepEqual(reserve(env), [false, null], navigator.userAgent);
    finger(env, {});
    env.wait(60000);
    assert.deepEqual([env.log, box.blurs, env.helpers.length], [[], 0, 0], navigator.userAgent);
  }
});

test('a page loaded again after a turn still fits the keyboard WebKit misreads', () => {
  const [session, local] = [memory(), memory()];
  const first = screenshotViewport({ session, local });
  const box = first.field();
  first.focus(box);
  first.reads(393, 456);
  box.blur();
  first.reads(393, 852);
  first.fire('orientationchange');
  // WebKit reloads a page it dropped in the background; the readings stay off.
  const again = screenshotViewport({ session, local });
  again.focus(again.field());
  again.reads(393, 784);
  assert.deepEqual(reserve(again), [true, '456px'], 'as measured before the turn');
  // Loaded with the page itself already read a bar short.
  const short = screenshotViewport({ session, local, height: 784 });
  short.focus(short.field());
  short.reads(393, 784);
  assert.deepEqual(reserve(short), [true, '456px'], 'loaded a bar short');
  // The app opened anew reads right: the bar alone is no keyboard.
  const anew = screenshotViewport({ local });
  anew.focus(anew.field());
  anew.reads(393, 784);
  assert.deepEqual(reserve(anew), [false, null], 'opened anew');
});

// While typing with a finger above a short visible area (a phone on its side
// with its keyboard), html.short hides the header, the working strip and the
// task pill so the transcript and the composer keep the room.
const android = { userAgent: 'Mozilla/5.0 (Linux; Android 15; Pixel 9) Chrome/140 Mobile' };
const safari = { standalone: false, userAgent: 'iPhone' };
const short = (env) => env.classes.has('short');

test('an iPhone Safari tab on its side, fitted at 150 px while typing, hides the header', () => {
  // An iPhone 17 Pro Max tab on its side: its page keeps ~390 px.
  const env = screenshotViewport({ navigator: safari, width: 956, height: 390 });
  const box = env.field();
  env.focus(box);
  assert.equal(short(env), false, 'no keyboard yet');
  env.reads(956, 150);
  assert.equal(env.classes.has('keyboard'), true, 'fitted');
  assert.equal(short(env), true);
  assert.equal(env.blind(), false, 'the composer stays at the bottom');
  // Upright again with the keyboard: the header is back.
  env.win.innerHeight = 850;
  env.reads(440, 470);
  assert.equal(env.classes.has('keyboard'), true, 'fitted upright');
  assert.equal(short(env), false, 'upright');
  env.win.innerHeight = 390;
  env.reads(956, 150);
  assert.equal(short(env), true, 'on its side again');
});

test('Android Chrome on its side, its page shrunk by the keyboard, hides the header', () => {
  const env = screenshotViewport({ navigator: android, width: 915, height: 360 });
  const box = env.field();
  env.focus(box);
  env.reads(915, 180);
  assert.equal(env.classes.has('keyboard'), false, 'resizes-content: nothing to fit');
  assert.equal(short(env), true);
  env.reads(915, 360);
  assert.equal(short(env), false, 'the keyboard gone, the page tall enough');
});

test('an iPhone Home Screen app on its side whose saved keyboard fits hides the header', () => {
  const env = sideViewport({ width: 956, height: 440 });
  env.type(956, 140);
  assert.equal(env.styles.get('--vvh'), '140px', 'measured');
  assert.equal(short(env), true, 'measured');
  assert.equal(env.blind(), false);
  env.leave(956, 440);
  assert.equal(short(env), false, 'left');
  env.turn(440, 956);
  env.turn(956, 440);
  env.type(956, 372);
  assert.equal(env.styles.get('--vvh'), '140px', 'the saved keyboard fits the sliver');
  assert.equal(short(env), true, 'remembered');
  assert.equal(env.blind(), false);
});

test('upright phones and tablets with their keyboard keep the header', () => {
  const cases = [
    ['Android portrait', { navigator: android, width: 412, height: 915 }, 420],
    ['iPhone 15 Pro portrait', { width: 393, height: 852 }, 456],
    ['iPhone SE portrait', { navigator: safari, width: 375, height: 548 }, 343],
    ['iPad landscape', { navigator: { standalone: false, userAgent: 'Macintosh' }, width: 1024, height: 700 }, 360],
  ];
  for (const [name, options, visible] of cases) {
    const env = screenshotViewport(options);
    env.focus(env.field());
    env.reads(options.width, visible);
    assert.equal(short(env), false, name);
  }
  // The same Android phone on its side does hide it.
  const side = screenshotViewport({ navigator: android, width: 915, height: 360 });
  side.focus(side.field());
  side.reads(915, 200);
  assert.equal(short(side), true, 'Android on its side');
});

test('a short desktop window with a fine pointer keeps the header', () => {
  const desktop = { userAgent: 'Mozilla/5.0 (Windows NT 10.0) Chrome/140' };
  for (const coarse of [false, true]) {
    const env = screenshotViewport({ navigator: desktop, coarse, width: 1200, height: 250 });
    env.focus(env.field());
    env.reads(1200, 240);
    assert.equal(short(env), coarse, `coarse: ${coarse}`);
  }
});

test('with the composer at the top (html.blind) the short layout stays off', () => {
  // A 4-inch iPhone (568x320) Home Screen app launched on its side: its
  // keyboard reads as a 68 px sliver and the page as 252 px.
  const env = screenshotViewport({ width: 568, height: 320 });
  env.focus(env.field());
  env.reads(568, 252);
  assert.equal(env.blind(), true);
  assert.equal(short(env), false, 'blind');
  // A keyboard that is measured fits: the composer at the bottom, header hidden.
  env.reads(568, 120);
  assert.equal(env.blind(), false);
  assert.equal(short(env), true, 'fitted');
});

test('leaving the field, even pinch-zoomed or with no resize, brings the header back', () => {
  const left = screenshotViewport({ navigator: safari, width: 956, height: 390 });
  const box = left.field();
  left.focus(box);
  left.reads(956, 150);
  assert.equal(short(left), true);
  box.blur();
  assert.equal(short(left), true, 'still for a tapped button’s click');
  left.wait(250);
  assert.equal(short(left), false, 'left');

  const zoomed = screenshotViewport({ navigator: safari, width: 956, height: 390 });
  const other = zoomed.field();
  zoomed.focus(other);
  zoomed.reads(956, 150);
  assert.equal(short(zoomed), true);
  zoomed.vv.scale = 2;
  zoomed.fire('resize');
  assert.equal(short(zoomed), true, 'zoomed, still typing');
  other.blur();
  assert.equal(short(zoomed), false, 'left while zoomed');

  // A small Android phone on its side, its keyboard hidden with Back and the
  // field still focused: a tap on the transcript blurs it with no resize.
  const quiet = screenshotViewport({ navigator: android, width: 640, height: 280 });
  const field = quiet.field();
  quiet.focus(field);
  assert.equal(short(quiet), true, 'focused on a short page');
  field.blur();
  assert.equal(short(quiet), false, 'left with no resize');
  const zoomedAndroid = screenshotViewport({ navigator: android, width: 640, height: 280 });
  const again = zoomedAndroid.field();
  zoomedAndroid.focus(again);
  zoomedAndroid.vv.scale = 2;
  again.blur();
  assert.equal(short(zoomedAndroid), false, 'Android, left while zoomed');
  // Pinch-zoomed it is never set, only cleared.
  zoomedAndroid.focus(again);
  assert.equal(short(zoomedAndroid), false, 'focused while zoomed');
  zoomedAndroid.vv.scale = 1;
  zoomedAndroid.fire('resize');
  assert.equal(short(zoomedAndroid), true, 'back at scale 1');
});

test('the short layout hides the header, the strip and the task pill, and nothing else', () => {
  for (const hidden of ['html.short .convhead', 'html.short .strip', 'html.short .todo-pill']) assert.match(rule(hidden), /^ ?display: none ?$/, hidden);
  const named = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter(([, sel]) => /\bshort\b/.test(sel))
    .map(([, sel, body]) => [sel.split(',').map((s) => s.trim()).sort(), body.trim()]);
  assert.deepEqual(named, [
    [['html.short .convhead', 'html.short .strip', 'html.short .todo-pill'], 'display: none'],
    [['html.short .app'], 'padding-bottom: 0'],
    [['html.short .queued:empty'], 'padding-bottom: 0'],
  ]);
});

// Under a very short visible area (Android Chrome on its side leaves 66 px)
// html.tight, set with html.short, makes the composer one row: the message and
// Send, so Send stays above the keyboard.
const tight = (env) => env.classes.has('tight');

test('Android Chrome on its side with 66 px left above the keyboard makes the composer one row', () => {
  // Measured on a Pixel 8 on its side: 864 wide, the address bar and the
  // keyboard leave innerHeight 66 and a visual viewport of 66.3.
  const env = screenshotViewport({ navigator: android, width: 864, height: 340 });
  const box = env.field();
  env.focus(box);
  assert.equal(tight(env), false, 'no keyboard yet');
  env.win.innerHeight = 66;
  env.vv.height = 66.3;
  env.fire('resize');
  assert.equal(env.classes.has('keyboard'), false, 'resizes-content: nothing to fit');
  assert.equal(short(env), true);
  assert.equal(tight(env), true);
  box.blur();
  assert.equal(short(env), false, 'left');
  assert.equal(tight(env), false, 'left');
});

test('an iPhone Safari tab on its side fitted at 150 px is one row, at 200 px only short', () => {
  const env = screenshotViewport({ navigator: safari, width: 956, height: 390 });
  env.focus(env.field());
  env.reads(956, 150);
  assert.equal(env.classes.has('keyboard'), true, 'fitted');
  assert.equal(short(env), true);
  assert.equal(tight(env), true);
  env.reads(956, 200);
  assert.equal(env.classes.has('keyboard'), true, 'fitted');
  assert.equal(short(env), true, '200 px');
  assert.equal(tight(env), false, '200 px');
});

test('upright phones, a fine pointer and the composer at the top never make it one row', () => {
  const cases = [
    ['Android portrait', { navigator: android, width: 412, height: 915 }, 472],
    ['iPhone 15 Pro portrait', { width: 393, height: 852 }, 456],
    ['iPhone SE portrait', { navigator: safari, width: 375, height: 548 }, 343],
  ];
  for (const [name, options, visible] of cases) {
    const env = screenshotViewport(options);
    env.focus(env.field());
    env.reads(options.width, visible);
    assert.equal(tight(env), false, name);
  }
  const desktop = screenshotViewport({ navigator: { userAgent: 'Mozilla/5.0 (Windows NT 10.0) Chrome/140' }, coarse: false, width: 1200, height: 100 });
  desktop.focus(desktop.field());
  desktop.reads(1200, 90);
  assert.equal(tight(desktop), false, 'fine pointer');
  // html.blind on a Home Screen page only 160 px tall on its side.
  const blind = screenshotViewport({ width: 568, height: 160 });
  blind.focus(blind.field());
  blind.reads(568, 150);
  assert.equal(blind.blind(), true);
  assert.equal(short(blind), false, 'blind');
  assert.equal(tight(blind), false, 'blind');
});

test('the one-row composer goes with the short layout, even pinch-zoomed, and never comes while zoomed', () => {
  const zoomed = screenshotViewport({ navigator: safari, width: 956, height: 390 });
  const box = zoomed.field();
  zoomed.focus(box);
  zoomed.reads(956, 150);
  assert.equal(tight(zoomed), true);
  zoomed.vv.scale = 2;
  zoomed.fire('resize');
  assert.equal(tight(zoomed), true, 'zoomed, still typing');
  box.blur();
  assert.equal(short(zoomed), false, 'left while zoomed');
  assert.equal(tight(zoomed), false, 'left while zoomed');

  const android2 = screenshotViewport({ navigator: android, width: 640, height: 120 });
  const field = android2.field();
  android2.vv.scale = 2;
  android2.focus(field);
  assert.equal(short(android2), false, 'focused while zoomed');
  assert.equal(tight(android2), false, 'focused while zoomed');
  android2.vv.scale = 1;
  android2.fire('resize');
  assert.equal(short(android2), true, 'back at scale 1');
  assert.equal(tight(android2), true, 'back at scale 1');
  field.blur();
  assert.equal(short(android2), false, 'left with no resize');
  assert.equal(tight(android2), false, 'left with no resize');
});

test('the one-row composer keeps the message and Send, hides the rest, and fits in 60 px', () => {
  for (const hidden of ['html.tight .composer .attach', 'html.tight .composer .cbar', 'html.tight .composer .more', 'html.tight .composer .thumbs']) {
    assert.match(rule(hidden), /^ ?display: none ?$/, hidden);
  }
  assert.match(rule('html.tight .composer .box'), /flex-direction: row/);
  const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .map(([, sel, body]) => [sel.split(',').map((s) => s.trim()), body]);
  const named = rules.filter(([sels]) => sels.some((s) => /\btight\b/.test(s)));
  assert.ok(named.length >= 4, 'the html.tight rules exist');
  // Every rule that names html.tight applies only under it, and none hides the
  // message or Send, or shrinks Send under 40 px.
  for (const [sels, body] of named) {
    for (const sel of sels) {
      assert.match(sel, /^html\.tight /, sel);
      if (/display: none/.test(body)) assert.doesNotMatch(sel, /textarea|\.act|\.box|\.ft\b/, sel);
    }
    if (sels.some((s) => /\.act\b/.test(s))) assert.doesNotMatch(body, /(width|height):/, 'Send keeps its 44 px');
  }
  assert.match(rule('.act'), /width: 44px; height: 44px/);
  // Its height, from the rules: the composer's padding, the box's border, and
  // the taller of the message (capped) and Send with the bar's padding.
  const px = (body, prop) => Number(new RegExp(`(?:^|;)\\s*${prop}: (\\d+)px`).exec(body)?.[1]);
  const composer = rule('html.tight .composer');
  const field = rule('html.tight .composer textarea');
  const ft = px(rule('html.tight .composer .ft'), 'padding');
  const row = Math.max(px(field, 'max-height'), 44 + 2 * ft);
  const total = px(composer, 'padding-top') + px(composer, 'padding-bottom') + 2 + row;
  assert.ok(total <= 60, `${total} px`);
  assert.match(field, /padding: 10px /, 'one 24 px line in 44 px');
});

// Measured on Android Chrome on its side (66 px left): the one-row composer sat
// at 24-78, pushed down by the transcript's own padding (6 + 12 px) and the
// empty queue's 6 px, so Send's bottom was under the keyboard.
test('under html.tight only the composer takes height in an empty conversation column', () => {
  // The transcript keeps no vertical padding: at that size it is all padding.
  assert.equal(rule('html.tight .tx'), ' padding-top: 0; padding-bottom: 0 ');
  // An empty queue adds nothing (it has no top padding of its own); one with
  // messages keeps its padding.
  assert.match(rule('.queued'), /padding: 0 /);
  assert.equal(rule('html.short .queued:empty'), ' padding-bottom: 0 ');
  assert.equal(rule('html.short .queued'), '', 'queued messages keep their room');
  // But not in the ~66 px where only the composer fits: they come back with the field left.
  for (const hidden of ['html.tight .queued', 'html.tight .stopwrap']) assert.equal(rule(hidden), ' display: none ', hidden);
  // The shell's bottom padding (the home indicator's gap) goes: the keyboard covers it.
  assert.equal(rule('html.short .app'), ' padding-bottom: 0 ');
  // The other siblings add nothing while empty or hidden: the end card and the
  // task pill are hidden, the questions have no vertical padding, the stop
  // error is gone while empty.
  assert.match(rule('[hidden]'), /display: none !important/);
  assert.match(rule('.asks'), /padding: 0 max\(/);
  assert.match(rule('.err:empty'), /display: none/);
});

test('toolLine gives each tool call one short line: name, subject and result', () => {
  const lines = (n) => Array.from({ length: n }, (_, i) => `line ${i}`).join('\n');
  assert.deepEqual(
    toolLine({ kind: 'tool', name: 'write', status: 'done', output: 'ok', args: { path: '/Users/me/work/odd/tasks/path-consent-reads-and-children.md', content: lines(24) } }),
    { name: 'Write', subject: 'path-consent-reads-and-children.md', result: { text: 'Wrote 24 lines' } },
  );
  assert.deepEqual(
    toolLine({ kind: 'tool', name: 'read', status: 'done', output: 'a\nb', args: { path: 'C:\\src\\main.rs' } }),
    { name: 'Read', subject: 'main.rs', result: { text: 'Read 2 lines' } },
  );
  assert.deepEqual(
    toolLine({ kind: 'tool', name: 'bash', status: 'failed', output: 'boom\nexited with code 1', args: { command: '  cargo test -p gentle-shell-server\n&& echo done' } }),
    { name: 'Bash', subject: 'cargo test -p gentle-shell-server', result: { text: 'Exit code 1', tone: 'bad' } },
  );
  const prompt = 'Spec: odd/tasks/remote-server-stack-help.md, T39\nRead the document until `## Log`';
  const started = 'Started gentle-ai-worker in the background as task t_1.\nUse subagent_wait.';
  assert.deepEqual(
    toolLine({ kind: 'tool', name: 'subagent_run', status: 'done', output: started, args: { agent: 'gentle-ai-worker', label: 'Phone tool rows', prompt } }),
    { name: 'Subagent run', subject: 'Phone tool rows', result: { text: 'Started gentle-ai-worker in the background as task t_1.' } },
  );
  assert.deepEqual(
    toolLine({ kind: 'tool', name: 'subagent_run', status: 'running', output: '', args: { agent: 'gentle-ai-worker', prompt } }).subject,
    'Spec: odd/tasks/remote-server-stack-help.md, T39',
  );
  assert.deepEqual(toolLine({ kind: 'tool', name: 'todo', status: 'running', args: { action: 'write' } }).result, { text: 'Running…' });
});

// Just enough of a DOM for renderItem: elements, text, attributes and clicks.
class FakeNode {
  get textContent() { return this.data ?? this.childNodes.map((n) => n.textContent).join(''); }
}
class FakeText extends FakeNode {
  constructor(data) { super(); this.data = data; }
}
class FakeElement extends FakeNode {
  constructor(tag) { super(); Object.assign(this, { tagName: tag.toUpperCase(), attrs: new Map(), childNodes: [], listeners: {}, className: '', style: {} }); }
  setAttribute(name, value) { this.attrs.set(name, String(value)); }
  getAttribute(name) { return this.attrs.has(name) ? this.attrs.get(name) : null; }
  removeAttribute(name) { this.attrs.delete(name); }
  hasAttribute(name) { return this.attrs.has(name); }
  get hidden() { return this.attrs.has('hidden'); }
  set hidden(on) { if (on) this.attrs.set('hidden', ''); else this.attrs.delete('hidden'); }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  fire(type, extra = {}) { return Promise.all((this.listeners[type] || []).map((fn) => fn({ type, currentTarget: this, preventDefault() {}, ...extra }))); }
  click() { return this.fire('click'); }
  focus() { document.activeElement = this; }
  set textContent(value) { this.replaceChildren(value); }
  get textContent() { return super.textContent; }
  append(...nodes) { this.childNodes.push(...nodes.map((n) => (n instanceof FakeNode ? n : new FakeText(String(n))))); }
  replaceChildren(...nodes) { this.childNodes = []; this.append(...nodes); }
}
const all = (el) => [el, ...(el.childNodes || []).flatMap(all)];
const byTag = (el, tag) => all(el).filter((n) => n.tagName === tag);
const fakeDom = () => {
  globalThis.Node = FakeNode;
  globalThis.document = { createElement: (t) => new FakeElement(t), createElementNS: (_, t) => new FakeElement(t) };
};

test('a tool call renders collapsed as one button, and a tap expands it until tapped again', (t) => {
  fakeDom();
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  const expanded = new Set();
  const item = { kind: 'tool', id: 'w1', name: 'write', status: 'running', output: '', args: { path: '/a/b/notes.md', content: 'one\ntwo' } };
  const row = renderItem(item, expanded);
  const [button] = byTag(row, 'BUTTON');
  assert.ok(button, 'the line is a button');
  assert.equal(button.getAttribute('type'), 'button');
  assert.equal(button.getAttribute('aria-expanded'), 'false');
  assert.match(button.textContent, /Write.*notes\.md.*Running…/);
  const region = all(row).find((n) => n.getAttribute?.('id') === button.getAttribute('aria-controls'));
  assert.ok(region, 'aria-controls names the detail region');
  assert.equal(byTag(row, 'PRE').length, 0, 'collapsed: no arguments or output shown');

  button.click();
  assert.equal(button.getAttribute('aria-expanded'), 'true');
  assert.ok(expanded.has('w1'));
  assert.match(byTag(row, 'PRE').map((p) => p.textContent).join('\n'), /\/a\/b\/notes\.md/);

  // A stream update re-renders the call: it stays open and shows the new output.
  Object.assign(item, { status: 'done', output: 'wrote it\nall' });
  const again = renderItem(item, expanded);
  const [button2] = byTag(again, 'BUTTON');
  assert.equal(button2.getAttribute('aria-expanded'), 'true');
  assert.match(button2.textContent, /Wrote 2 lines/);
  assert.match(byTag(again, 'PRE').map((p) => p.textContent).join('\n'), /wrote it\nall/);

  button2.click();
  assert.equal(button2.getAttribute('aria-expanded'), 'false');
  assert.equal(expanded.has('w1'), false);
  assert.equal(byTag(again, 'PRE').length, 0);
});

test('an expanded tool shows its output in its own contained scroll', () => {
  assert.match(rule('.tool-detail'), /max-height:/);
  assert.match(rule('.tool-detail'), /overflow-y: auto/);
  assert.match(rule('.tool-detail'), /overscroll-behavior: contain/);
  assert.match(rule('.tool-line'), /font: [^;]*var\(--ui\)/);
  assert.match(rule('.tool-line'), /text-overflow: ellipsis|overflow: hidden/);
});

const botCatalog = JSON.parse(readFileSync(new URL('../../../core/locales/en.json', import.meta.url), 'utf8'));
const thisBot = '0000000000000001';
const thatBot = '0000000000000002';
const machinesForBots = [
  { id: 'one', name: 'One', status: 'connected' },
  { id: 'ssh://two', name: 'Two', status: 'connected' },
  { id: 'off', name: 'Off', status: 'unreachable' },
  { id: 'legacy', name: 'Legacy', status: 'connected' },
];
const answer = (data, status = 200) => ({ ok: status === 200, status, json: async () => data });

// The bot screen: one bot of one machine, its assignments as Inbox cards.
const settle = () => new Promise((resolve) => setImmediate(resolve));
const session = (n) => `00000000000000${n}0`;
const two = 'ssh://two';
const ofClass = (root, cls) => all(root).filter((n) => String(n.className || n.getAttribute?.('class') || '').split(' ').includes(cls));
const buttonNamed = (root, name) => byTag(root, 'BUTTON').find((b) => b.textContent === name || b.getAttribute('aria-label') === name);
const cardsOf = (root) => ofClass(root, 'card');
const titleOf = (card) => ofClass(card, 'ct')[0].textContent;
const heads = (root) => byTag(root, 'H2').filter((h2) => hasClass(h2, 'shead') || ofClass(h2, 'shead').length)
  .map((h2) => [ofClass(h2, 'eyebrow')[0].textContent, ofClass(h2, 'count')[0].textContent]);
const work = (n, text = `Work ${n}`) => ({ id: `00000000000000a${n}`, botId: thisBot, submissionId: `w${n}`, text, state: 'queued' });
const runRoute = 'api/bot-assignment-run';

// A bot Notes on Two whose list the test controls; anything else goes to `other`.
function openBot(t, { list, other = () => assert.fail('unexpected request'), machines = machinesForBots, target = { machine: two, bot: thisBot },
  bots = (machine) => answer({ machine, bots: [{ id: thisBot, name: 'Notes' }] }) }) {
  fakeDom();
  const calls = [];
  t.mock.method(globalThis, 'fetch', (path, request) => {
    calls.push([path, request?.method ?? 'GET', request?.body ? JSON.parse(request.body) : undefined]);
    const url = new URL(path, 'https://phone.invalid/');
    const { machine, botId } = Object.fromEntries(url.searchParams);
    if (url.pathname === '/api/bots') return bots(machine);
    if (url.pathname === '/api/bot-assignments' && !request?.method) return list({ machine, botId });
    return other(path, request);
  });
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  function mount() {
    const root = new FakeElement('div');
    const view = app.botsScreen(root, botCatalog, target);
    view.machines(machines);
    return { root, view, calls, reopen() { view.leave(); return mount(); } };
  }
  return mount();
}
const reads = (calls) => calls.filter(([path, method]) => path.startsWith('api/bot-assignments?') && method === 'GET').length;
const posts = (calls) => calls.filter(([, method]) => method === 'POST').map(([path, , body]) => [path, body]);

test('the bot screen groups its assignments as Inbox cards by state, newest first, and a card with a session opens it', async (t) => {
  const runs = {
    [work(1).id]: { state: 'delivered', sessionId: session(1), sessionAvailable: true, activity: 'idle' },
    [work(2).id]: { state: 'notDelivered', sessionId: null, sessionAvailable: false, reason: 'the bot workspace is unavailable' },
    [work(3).id]: { state: 'queued', sessionId: null, sessionAvailable: false },
    [work(4).id]: { state: 'delivered', sessionId: session(4), sessionAvailable: true, activity: 'working' },
    // The machine's live sessions say this one now waits for the owner.
    [work(5).id]: { state: 'delivered', sessionId: session(5), sessionAvailable: true, activity: 'working' },
    [work(6).id]: { state: 'unconfirmed', sessionId: session(6), sessionAvailable: false },
    [work(7).id]: { state: 'delivered', sessionId: session(7), sessionAvailable: false, unavailableReason: 'Saved conversation could not be resumed' },
    [work(8).id]: { state: 'notDelivered', sessionId: session(8), sessionAvailable: false, reason: 'the session ended' },
  };
  const machines = machinesForBots.map((m) => m.id === two
    ? { ...m, os: 'linux', sessions: [{ id: session(5), state: 'waiting', since: Date.now() - 120000, cwd: '/work/notes' }] }
    : m);
  const { root, calls } = openBot(t, {
    machines,
    list: ({ machine, botId }) => answer({ machine, botId, runs, assignments: [0, 1, 2, 3, 4, 5, 6, 7, 8].map((n) => work(n)) }),
  });
  await settle();
  assert.equal(byTag(root, 'H1')[0].textContent, 'Notes');
  assert.deepEqual(ofClass(byTag(root, 'HEADER')[0], 'chip').map((chip) => chip.textContent), ['Two']);
  assert.deepEqual(heads(root), [['Needs you', '1'], ['Working', '1'], ['Queued', '3'], ['Done', '4']]);
  const cards = cardsOf(root);
  assert.deepEqual(cards.map(titleOf), ['Work 5', 'Work 4', 'Work 8', 'Work 3', 'Work 2', 'Work 7', 'Work 6', 'Work 1', 'Work 0']);
  assert.deepEqual(cards.map((card) => card.tagName === 'A' ? card.getAttribute('href') : null), [
    `#/s/ssh%3A%2F%2Ftwo/${session(5)}`, `#/s/ssh%3A%2F%2Ftwo/${session(4)}`, null, null, null, null, null, `#/s/ssh%3A%2F%2Ftwo/${session(1)}`, null,
  ]);
  assert.deepEqual(routeParts(cards[0].getAttribute('href')), ['s', two, session(5)]);
  assert.deepEqual(cards.map((card) => ofClass(card, 'ca')[0]?.textContent ?? ''), [
    'Needs you', 'Working', 'Not delivered · the session ended', '', 'Not delivered · the bot workspace is unavailable',
    'Session unavailable · Saved conversation could not be resumed', 'Unconfirmed', 'Idle', 'Recorded',
  ]);
  // Queued work is one info tag, clock and word, instead of a line saying it.
  const queuedTag = ofClass(cards[3], 'st')[0];
  assert.equal(queuedTag.className, 'st info');
  assert.equal(queuedTag.textContent, 'Queued');
  assert.equal(ofClass(queuedTag, 'i').length, 1, 'with its clock');
  // Every section carries its mark, as the Inbox's do.
  const markOf = (h2) => ofClass(ofClass(h2, 'shead')[0], 'i')[0].childNodes[0].getAttribute('href');
  assert.deepEqual(byTag(root, 'H2').filter((h2) => ofClass(h2, 'shead').length).map(markOf),
    ['#i-error', '#i-mark', '#i-clock', '#i-check']);
  // A needs-you card keeps its state at the left and marks where the press goes.
  const reply = ofClass(cards[0], 'reply')[0];
  assert.ok(reply, 'the card that needs you shows Reply');
  assert.equal(reply.tagName, 'SPAN', 'a mark inside the link, not a second control');
  assert.equal(reply.textContent, 'Reply');
  assert.equal(ofClass(cards[0], 'st')[0].className.includes('need'), true);
  // Done work is one folded row, as the Inbox folds Open, and its cards show when asked.
  const doneCards = () => ofClass(root, 'cards').at(-1);
  const doneRow = () => ofClass(root, 'shead').find((el) => hasClass(el, 'rest'));
  assert.equal(doneRow().getAttribute('aria-expanded'), 'false');
  assert.equal(doneCards().hidden, true);
  await doneRow().click();
  assert.equal(doneCards().hidden, false);
  assert.equal(doneRow().getAttribute('aria-expanded'), 'true');
  assert.ok(cards[0].className.includes('need'), 'a card that needs the owner is amber');
  assert.equal(all(cards[0]).filter((n) => n.className === 'dot need').length, 1, 'with the amber dot');
  assert.equal(ofClass(cards[1], 'spin').length, 1, 'working spins');
  assert.equal(byTag(cards[0], 'TIME')[0]?.textContent, '2m', 'the live session gives the time');
  // Only queued work, or work that failed before a session was reserved, offers Start.
  assert.deepEqual(cards.map((card) => byTag(card, 'BUTTON').filter((b) => b.textContent === 'Start').length), [0, 0, 0, 1, 1, 0, 0, 0, 0]);
  // The title is clamped to two lines; a card without a session expands it in place.
  assert.ok(cards.every((card) => ofClass(card, 'clamp').length === 1));
  const toggle = ofClass(cards[3], 'ct')[0];
  assert.equal(toggle.tagName, 'BUTTON');
  await toggle.click();
  assert.equal(toggle.getAttribute('aria-expanded'), 'true');
  assert.equal(ofClass(cards[3], 'clamp').length, 0);
  assert.match(rule('.card .ct.clamp'), /-webkit-line-clamp: 2/);
  // No selectors, status checks or extra controls: the card is the reply.
  assert.equal(byTag(root, 'SELECT').length, 0);
  assert.equal(byTag(root, 'BUTTON').filter((b) => /Run status|Reply|Refresh|Open session|Queue assignment/
    .test(`${b.textContent}|${b.getAttribute('aria-label') ?? ''}`)).length, 0);
  assert.deepEqual(calls.map(([path, method]) => [path, method]), [
    ['api/bots?machine=ssh%3A%2F%2Ftwo', 'GET'], [`api/bot-daily?machine=${encodeURIComponent(two)}&botId=${thisBot}`, 'GET'],
    [`api/bot-assignments?machine=ssh%3A%2F%2Ftwo&botId=${thisBot}`, 'GET'],
  ], 'showing the bot only reads, and reads its schedule once for the row');
});

test('Start on a not-delivered card posts once, then the list reloads', async (t) => {
  const failed = { state: 'notDelivered', sessionId: null, sessionAvailable: false, reason: 'busy' };
  let run = failed;
  let finish;
  const { root, calls, reopen } = openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [work(2)], runs: { [work(2).id]: run } }),
    other: (path, request) => {
      assert.equal(path, runRoute);
      assert.deepEqual(JSON.parse(request.body), { machine: two, botId: thisBot, assignmentId: work(2).id });
      return new Promise((resolve) => { finish = resolve; });
    },
  });
  await settle();
  const start = buttonNamed(root, 'Start');
  const first = start.click();
  await start.click();
  assert.equal(posts(calls).length, 1, 'a second tap does not start again');
  assert.equal(buttonNamed(root, 'Starting…').disabled, true);
  const again = reopen();
  await settle();
  assert.equal(buttonNamed(again.root, 'Starting…').disabled, true, 'reopening keeps the start in flight');
  await buttonNamed(again.root, 'Starting…').click();
  assert.equal(posts(calls).length, 1);
  const before = reads(calls);
  run = { state: 'delivered', sessionId: session(1), sessionAvailable: true, activity: 'working' };
  finish(answer({ machine: two, botId: thisBot, assignmentId: work(2).id, ...run }));
  await first;
  await settle();
  assert.equal(reads(calls), before + 1, 'one list read after the start');
  const [card] = cardsOf(again.root);
  assert.equal(card.getAttribute('href'), `#/s/ssh%3A%2F%2Ftwo/${session(1)}`);
  assert.equal(buttonNamed(again.root, 'Start'), undefined);
  assert.equal(posts(calls).length, 1);
});

test('a start the server does not confirm says so on its card and never retries by itself', async (t) => {
  const { root, calls } = openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [work(3)], runs: { [work(3).id]: { state: 'queued', sessionId: null, sessionAvailable: false } } }),
    other: () => Promise.reject(new Error('lost')),
  });
  await settle();
  await buttonNamed(root, 'Start').click();
  await settle();
  assert.match(cardsOf(root)[0].textContent, /Couldn’t confirm the start\./);
  assert.equal(posts(calls).length, 1);
  assert.equal(reads(calls), 2, 'the list was read again');
});

test('the composer queues the work and starts it, keeping the text and the submission when it is not confirmed', async (t) => {
  // A non-loopback HTTP origin has getRandomValues, but not randomUUID.
  const httpCrypto = { getRandomValues: crypto.getRandomValues.bind(crypto) };
  t.mock.getter(globalThis, 'crypto', () => httpCrypto);
  const saved = [];
  const runs = {};
  let submits = 0;
  const { root, calls } = openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: saved, runs }),
    other: async (path, request) => {
      const body = JSON.parse(request.body);
      if (path === runRoute) {
        runs[body.assignmentId] = { state: 'delivered', sessionId: session(1), sessionAvailable: true, activity: 'working' };
        return answer({ ...body, ...runs[body.assignmentId] });
      }
      assert.equal(path, 'api/bot-assignments');
      submits++;
      if (submits === 1) return answer({ error: 'could not save private bot assignment' });
      if (submits === 2) throw new Error('dropped connection');
      const assignment = { id: work(1).id, botId: thisBot, submissionId: body.submissionId, text: body.text, state: 'queued' };
      saved.push(assignment);
      return answer({ machine: two, assignment });
    },
  });
  await settle();
  assert.match(root.textContent, /Nothing yet\./, 'an empty bot says so quietly');
  const [form] = byTag(root, 'FORM');
  const [input] = byTag(root, 'TEXTAREA');
  const send = buttonNamed(root, 'Send');
  assert.equal(input.getAttribute('placeholder'), 'Give Notes work…');
  assert.equal(send.getAttribute('type'), 'submit');
  assert.equal(send.disabled, true, 'nothing to send yet');
  input.value = 'Review notes.';
  await input.fire('input');
  assert.equal(send.disabled, false);
  await form.fire('submit');
  assert.match(root.textContent, /The server refused the assignment\./);
  assert.equal(input.value, 'Review notes.');
  await form.fire('submit');
  assert.match(root.textContent, /The server didn’t confirm the assignment/);
  assert.equal(input.value, 'Review notes.');
  await form.fire('submit');
  await settle();
  const sent = posts(calls);
  assert.deepEqual(sent.map(([path]) => path), ['api/bot-assignments', 'api/bot-assignments', 'api/bot-assignments', runRoute]);
  assert.notEqual(sent[0][1].submissionId, sent[1][1].submissionId, 'a refused submission is not reused');
  assert.equal(sent[1][1].submissionId, sent[2][1].submissionId, 'the unconfirmed one is retried with the same id');
  assert.deepEqual(sent[2][1], { machine: two, botId: thisBot, submissionId: sent[2][1].submissionId, text: 'Review notes.' });
  assert.deepEqual(sent[3][1], { machine: two, botId: thisBot, assignmentId: work(1).id });
  assert.equal(input.value, '');
  assert.doesNotMatch(root.textContent, /refused|didn’t confirm/);
  const [card] = cardsOf(root);
  assert.equal(titleOf(card), 'Review notes.');
  assert.equal(card.getAttribute('href'), `#/s/ssh%3A%2F%2Ftwo/${session(1)}`);
  assert.deepEqual(heads(root), [['Working', '1']]);
});

test('the bot list reloads once per change of its machine’s sessions or a return to the app, never twice at once', async (t) => {
  let pending = [];
  const { view, calls } = openBot(t, {
    list: ({ machine, botId }) => new Promise((resolve) => pending.push(() => resolve(answer({ machine, botId, assignments: [] })))),
  });
  await settle();
  const flush = async () => {
    const now = pending;
    pending = [];
    for (const resolve of now) resolve();
    await settle();
  };
  await flush();
  assert.equal(reads(calls), 1);
  const withSessions = (on, sessions) => machinesForBots.map((m) => m.id === on ? { ...m, sessions } : m);
  view.machines(machinesForBots);
  view.machines(withSessions('one', [{ id: session(1), state: 'working' }]));
  await settle();
  assert.equal(reads(calls), 1, 'the same machines, or another machine’s sessions, read nothing');
  view.machines(withSessions(two, [{ id: session(1), state: 'working' }]));
  view.machines(withSessions(two, [{ id: session(1), state: 'waiting' }]));
  view.machines(withSessions(two, [{ id: session(1), state: 'idle' }]));
  await settle();
  assert.equal(reads(calls), 2, 'changes while a read is in flight wait for it');
  await flush();
  assert.equal(reads(calls), 3, 'then one more read covers all of them');
  await flush();
  assert.equal(reads(calls), 3);
  view.revive();
  view.revive();
  await flush();
  await flush();
  assert.equal(reads(calls), 5, 'coming back reads once, and once more for a return during that read');
  await flush();
  assert.equal(reads(calls), 5);
});

test('the bot screen says clearly when its machine is out of reach, without private bots, or without the bot', async (t) => {
  const { root, view, calls } = openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [work(1)] }),
    machines: machinesForBots.map((m) => m.id === two ? { ...m, status: 'unreachable' } : m),
  });
  await settle();
  assert.match(root.textContent, /This machine is not reachable\./);
  assert.equal(byTag(root, 'TEXTAREA')[0].disabled, true);
  assert.equal(calls.length, 0);
  view.machines(machinesForBots);
  await settle();
  assert.doesNotMatch(root.textContent, /not reachable/);
  assert.equal(titleOf(cardsOf(root)[0]), 'Work 1');
  assert.equal(byTag(root, 'TEXTAREA')[0].disabled, false);

  const unsupported = openBot(t, {
    target: { machine: 'legacy', bot: thisBot },
    bots: () => answer({ error: 'private bots are not available on this connection' }, 501),
    list: () => assert.fail('no list without bots'),
  });
  await settle();
  assert.match(unsupported.root.textContent, /Private bots are not available on this connection\./);
  assert.equal(byTag(unsupported.root, 'TEXTAREA')[0].disabled, true);

  const gone = openBot(t, { target: { machine: two, bot: thatBot }, list: () => assert.fail('no list for a missing bot') });
  await settle();
  assert.match(gone.root.textContent, /This bot isn’t on this machine anymore\./);
  assert.equal(byTag(gone.root, 'TEXTAREA')[0].disabled, true);
});

test('leaving the bot screen ignores late answers and reads nothing more', async (t) => {
  let lateList, lateSubmit;
  const { root, view, calls } = openBot(t, {
    list: ({ machine, botId }) => new Promise((resolve) => { lateList = () => resolve(answer({ machine, botId, assignments: [work(1, 'Late list')] })); }),
    other: (path, request) => {
      if (path === runRoute) return answer({ ...JSON.parse(request.body), state: 'delivered', sessionId: session(1), sessionAvailable: true });
      return new Promise((resolve) => { lateSubmit = () => resolve(answer({ machine: two, assignment: {
        id: work(2).id, botId: thisBot, submissionId: JSON.parse(request.body).submissionId, text: 'Do it.', state: 'queued',
      } })); });
    },
  });
  await settle();
  const [form] = byTag(root, 'FORM');
  const [input] = byTag(root, 'TEXTAREA');
  input.value = 'Do it.';
  await input.fire('input');
  const sending = form.fire('submit');
  const shown = root.textContent;
  view.leave();
  lateList();
  lateSubmit();
  await sending;
  await settle();
  assert.equal(root.textContent, shown, 'nothing late reaches the left screen');
  assert.equal(input.value, 'Do it.');
  assert.equal(reads(calls), 1, 'no list is read after leaving');
  assert.deepEqual(posts(calls).map(([path]) => path), ['api/bot-assignments', runRoute], 'work already sent still starts once');
});

// The Bots tab: every connected machine's bots with their latest assignment.
const assignment = (botId, n) => ({ id: `00000000000000c${n}`, botId, submissionId: `w${n}`, text: `Work ${n}`, state: 'queued' });
function openOverview(t, fetch) {
  fakeDom();
  const calls = [];
  t.mock.method(globalThis, 'fetch', (path, request) => {
    calls.push([path, request?.method]);
    return fetch(path, request);
  });
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  const root = new FakeElement('div');
  return { root, calls, view: app.botsOverview(root, botCatalog) };
}
const overviewRows = (root) => byTag(root, 'A').filter((a) => a.className.split(' ').includes('card')).map((a) => [a.getAttribute('href'), [
  ofClass(a, 'ct')[0].textContent, ofClass(a, 'ca')[0].textContent, ofClass(a, 'chip')[0].textContent,
]]);

test('a Bots tab right after Inbox lists every connected machine’s bots as Inbox cards with their latest state, only reading', async (t) => {
  fakeDom();
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  const tabs = app.sectionLinks(botCatalog);
  assert.deepEqual(tabs.map((a) => a.getAttribute('href')), ['#/all-bots', '#/machines', '#/previews', '#/stats', '#/settings']);
  assert.equal(tabs[0].textContent, 'Bots', 'the icon keeps its visible text label');
  assert.equal(tabs[0].className, 'tab');

  const { root, view, calls } = openOverview(t, async (path) => {
    const url = new URL(path, 'https://phone.invalid/');
    const { machine, botId } = Object.fromEntries(url.searchParams);
    if (url.pathname === '/api/bots') {
      if (machine === 'legacy') return answer({ error: 'private bots are not available on this connection' }, 501);
      return answer({ machine, bots: machine === 'one' ? [{ id: thisBot, name: 'Notes' }] : [{ id: thatBot, name: 'Daily' }] });
    }
    assert.equal(url.pathname, '/api/bot-assignments');
    if (botId === thisBot) return answer({ machine, botId, assignments: [assignment(botId, 1), assignment(botId, 2)], runs: {
      '00000000000000c1': { state: 'queued', sessionId: null, sessionAvailable: false },
      '00000000000000c2': { state: 'delivered', sessionId: '0000000000000010', sessionAvailable: true, activity: 'working' },
    } });
    return answer({ machine, botId, assignments: [] });
  });
  view.machines(null);
  assert.match(root.textContent, /Loading bots…/);
  view.machines(machinesForBots);
  await settle();
  assert.deepEqual(overviewRows(root), [
    [`#/bots/one/${thisBot}`, ['Notes', 'Working', 'One']],
    [`#/bots/ssh%3A%2F%2Ftwo/${thatBot}`, ['Daily', 'No assignments yet.', 'Two']],
  ]);
  const [working] = cardsOf(root);
  assert.equal(ofClass(working, 'spin').length, 1, 'the row shows its state like a session card');
  assert.deepEqual(heads(root), [['One', '1'], ['Two', '1']]);
  assert.ok(calls.every(([path, method]) => method === undefined && !/run|daily/.test(path)), 'the tab only reads lists');
  const before = calls.length;
  view.machines(machinesForBots);
  await settle();
  assert.equal(calls.length, before, 'the same machines are not read again on every machines event');
});

test('a Bots tab row opens that bot’s screen', async (t) => {
  const href = `#/bots/ssh%3A%2F%2Ftwo/${thatBot}`;
  assert.deepEqual(routeParts(href), ['bots', two, thatBot]);
  const { root } = openBot(t, {
    target: { machine: two, bot: thisBot },
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [{ ...work(3), text: `History of ${machine}` }] }),
  });
  await settle();
  assert.match(root.textContent, /History of ssh:\/\/two/);
  assert.equal(byTag(root, 'FORM')[0].hidden, false, 'the composer is shown');
  assert.equal(byTag(root, 'A')[0].getAttribute('href'), '#/all-bots', 'back goes to the Bots tab');
});

test('the Bots tab skips machines without private bots or out of reach, and says so when none has bots', async (t) => {
  const { root, view, calls } = openOverview(t, async (path) => {
    const url = new URL(path, 'https://phone.invalid/');
    const machine = url.searchParams.get('machine');
    if (machine === 'legacy') return answer({ error: 'private bots are not available on this connection' }, 501);
    return answer({ machine, bots: [] });
  });
  view.machines(machinesForBots);
  await settle();
  assert.deepEqual(calls.map(([path]) => new URL(path, 'https://phone.invalid/').searchParams.get('machine')), ['one', 'ssh://two', 'legacy']);
  assert.deepEqual(overviewRows(root), []);
  assert.doesNotMatch(root.textContent, /Legacy|Off|not available|Couldn’t/);
  assert.match(root.textContent, /No private bots yet/);
  assert.match(root.textContent, /New bot/);
});

test('leaving the Bots tab ignores late replies and asks nothing more', async (t) => {
  let late;
  const { root, view, calls } = openOverview(t, (path) => {
    assert.match(path, /^api\/bots\?/);
    return new Promise((resolve) => { late = resolve; });
  });
  view.machines([machinesForBots[0]]);
  assert.match(root.textContent, /Loading bots…/);
  view.leave();
  late(answer({ machine: 'one', bots: [{ id: thisBot, name: 'Notes' }] }));
  await settle();
  assert.equal(calls.length, 1, 'no history is read after leaving');
  assert.doesNotMatch(root.textContent, /Notes/);
  assert.match(root.textContent, /Loading bots…/);
});

// Making a private bot from the Bots tab: its one action, and the sheet's form.
function openCreate(t, route, machines = machinesForBots) {
  const env = page(t, machines, route);
  const view = app.botsOverview(env.root, botCatalog);
  env.leaves.push(() => view.leave());
  view.machines(machines);
  return { ...env, view };
}
const sheetOf = (env) => ofClass(env.appEl, 'sheet-back')[0];
// `route` answers the tab's lists, the folder browser and api/bot-create.
const createRoute = (create = () => assert.fail('no create expected')) => async (path, request) => {
  const url = new URL(path, 'https://phone.invalid/');
  if (url.pathname === '/api/bots') return answer({ machine: url.searchParams.get('machine'), bots: [] });
  if (url.pathname === '/api/browse') {
    assert.equal(url.searchParams.get('machine'), 'one');
    const at = url.searchParams.get('path');
    if (at === '/Users/me/work') return answer({ path: at, entries: [] });
    return answer({ path: '/Users/me', entries: [{ name: 'work', dir: true }, { name: 'notes.txt', dir: false }] });
  }
  assert.equal(url.pathname, '/api/bot-create');
  assert.equal(request.method, 'POST');
  return create(JSON.parse(request.body));
};

// The folder is the machine's own list: Change, the row to descend, and the way back.
async function chooseWork(env) {
  await buttonNamed(sheetOf(env), 'Change').click();
  await settle();
  await buttonNamed(sheetOf(env), 'work').click();
  await settle();
  await buttonNamed(sheetOf(env), 'Use this folder').click();
}

// The sheet's name field and instructions, filled as a reader would.
async function fillText(env, name = 'Notes', instructions = 'Keep the notes tidy.') {
  const [field] = byTag(sheetOf(env), 'INPUT').filter((el) => el.getAttribute('type') === 'text');
  const [instructionsField] = byTag(sheetOf(env), 'TEXTAREA');
  field.value = name;
  await field.fire('input');
  instructionsField.value = instructions;
  await instructionsField.fire('input');
  return { field, instructionsField };
}

test('New bot is the Bots tab’s one action, and its empty tab no longer sends the reader to a computer', async (t) => {
  const env = openCreate(t, createRoute());
  await settle();
  assert.doesNotMatch(textOf(env.root), /computer/i, 'the empty tab points at the action, not at a desktop');
  const action = buttonNamed(env.root, 'New bot');
  assert.equal(action.className, 'btn primary');
  assert.equal(byTag(env.root, 'BUTTON').filter((b) => hasClass(b, 'primary')).length, 1, 'one primary on the screen');
  assert.ok(ofClass(env.root, 'foot').some((foot) => all(foot).includes(action)), 'in the footer, in thumb reach');
  await action.click();
  const sheet = sheetOf(env);
  assert.ok(sheet, 'the create sheet opens');
  assert.equal(sheet.className, 'sheet-back full');
  assert.equal(textOf(byTag(sheet, 'H2')[0]), 'New bot');
  // Only a connected machine can hold the bot; an offline one stays, disabled, with why.
  const rows = () => ofClass(sheetOf(env), 'opt');
  assert.deepEqual(rows().map((row) => ofClass(row, 'ol')[0].childNodes[0].textContent), ['One', 'Two', 'Off', 'Legacy']);
  assert.deepEqual(rows().map((row) => row.getAttribute('aria-checked')), ['true', 'false', 'false', 'false']);
  assert.deepEqual(rows().map((row) => row.getAttribute('disabled') === ''), [false, false, true, false]);
  assert.match(textOf(rows()[2]), /Not reachable/, 'the offline one says why it cannot be picked');
  // The host machine wins when it is here; another list starts on the first that answers.
  const hosted = machinesForBots.map((machine) => machine.id === two ? { ...machine, host: true } : machine);
  env.view.machines(hosted);
  await settle();
  await buttonNamed(env.root, 'New bot').click();
  assert.deepEqual(rows().map((row) => row.getAttribute('aria-checked')), ['false', 'true', 'false', 'false']);
  // Picking another machine moves the radio state with it, not only the folder row.
  await rows()[0].click();
  await settle();
  assert.deepEqual(rows().map((row) => row.getAttribute('aria-checked')), ['true', 'false', 'false', 'false']);
});

test('the create sheet asks for a folder it cannot type, and Create waits for all four fields', async (t) => {
  const env = openCreate(t, createRoute());
  await settle();
  await buttonNamed(env.root, 'New bot').click();
  const create = () => buttonNamed(sheetOf(env), 'Create bot');
  assert.equal(create().disabled, true, 'nothing chosen yet');
  assert.match(textOf(sheetOf(env)), /No folder chosen/);
  assert.match(textOf(sheetOf(env)), /Instructions \(required\)/, 'the machine refuses blank instructions');
  assert.equal(byTag(sheetOf(env), 'INPUT').filter((el) => el.getAttribute('type') === 'text').length, 1, 'only the name is typed');
  // The folder comes from the machine's own list: folders only, and the parent row above.
  await buttonNamed(sheetOf(env), 'Change').click();
  await settle();
  assert.match(textOf(sheetOf(env)), /Folders on One/);
  assert.deepEqual(ofClass(sheetOf(env), 'opt').map(textOf), ['work'], 'folders, never a file');
  assert.equal(buttonNamed(sheetOf(env), 'Up').getAttribute('disabled') === '', false, 'the parent is there');
  await buttonNamed(sheetOf(env), 'work').click();
  await settle();
  assert.match(textOf(sheetOf(env)), /~\/work/, 'the path reads from the reader’s home');
  await buttonNamed(sheetOf(env), 'Use this folder').click();
  assert.match(textOf(sheetOf(env)), /~\/work/, 'the chosen folder stays on the form');
  assert.equal(create().disabled, true, 'a folder alone is not enough');
  const { field, instructionsField } = await fillText(env);
  assert.equal(field.value, 'Notes');
  assert.equal(instructionsField.value, 'Keep the notes tidy.');
  assert.equal(create().disabled, false, 'machine, folder, name and instructions are there');
});

test('a valid create posts exactly machine, name, cwd and instructions, then opens the new bot', async (t) => {
  let sent = null;
  let finish;
  const env = openCreate(t, createRoute((body) => { sent = body; return new Promise((resolve) => { finish = resolve; }); }));
  await settle();
  await buttonNamed(env.root, 'New bot').click();
  await chooseWork(env);
  await fillText(env);
  const create = buttonNamed(sheetOf(env), 'Create bot');
  const making = create.click();
  assert.equal(create.disabled, true, 'one create at a time');
  assert.equal(textOf(create), 'Creating…');
  finish(answer({ machine: 'one', bot: { id: '0123456789abcdef', name: 'Notes', cwd: '/Users/me/work', instructions: 'Keep the notes tidy.' } }));
  await making;
  await settle();
  assert.deepEqual(sent, { machine: 'one', name: 'Notes', cwd: '/Users/me/work', instructions: 'Keep the notes tidy.' });
  assert.equal(globalThis.location.hash, '#/bots/one/0123456789abcdef', 'the new bot’s own screen is next');
  assert.equal(sheetOf(env), undefined, 'the sheet closes on the bot it made');
});

test('a refusal keeps what the reader typed, says why, and stays on the sheet', async (t) => {
  const refusal = 'name must be nonblank text of up to 128 bytes without control characters';
  const env = openCreate(t, createRoute(() => answer({ error: refusal }, 400)));
  await settle();
  await buttonNamed(env.root, 'New bot').click();
  await chooseWork(env);
  const { field, instructionsField } = await fillText(env);
  const create = buttonNamed(sheetOf(env), 'Create bot');
  await create.click();
  await settle();
  assert.equal(sheetOf(env) !== undefined, true, 'the sheet stays open');
  assert.ok(textOf(sheetOf(env)).includes(refusal), 'the machine’s own reason is shown');
  assert.equal(field.value, 'Notes', 'the name stays');
  assert.equal(instructionsField.value, 'Keep the notes tidy.', 'the instructions stay');
  assert.match(textOf(sheetOf(env)), /~\/work/, 'the folder stays');
  assert.equal(buttonNamed(sheetOf(env), 'Create bot').disabled, false, 'it can be tried again');
  // The line sits above the buttons, in the sheet’s footer.
  const footer = ofClass(sheetOf(env), 'foot')[0];
  assert.ok(footer.childNodes.indexOf(ofClass(footer, 'err')[0]) < footer.childNodes.indexOf(buttonNamed(sheetOf(env), 'Create bot')));
});

const dailyPath = 'api/bot-daily';
// Whether the time and weekdays are hidden, as for a server that has none.
const hiddenSchedule = (root) => {
  const time = byTag(root, 'INPUT').find((input) => input.getAttribute('type') === 'time');
  return all(root).some((node) => node.hidden && all(node).includes(time));
};

test('the bot’s settings show, set and turn off its scheduled work, ignoring answers after they close', async (t) => {
  const sent = [];
  let rule = { workKey: 'nightly-key', text: 'Review the notes.' };
  let lateSave;
  const view = openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [] }),
    other: async (path, request) => {
      if (request?.method === 'POST') {
        assert.equal(path, dailyPath);
        const body = JSON.parse(request.body);
        sent.push(body);
        const reply = answer({ machine: body.machine, botId: body.botId, daily: body.daily });
        if (sent.length === 2) return new Promise((resolve) => { lateSave = () => resolve(reply); });
        rule = body.daily;
        return reply;
      }
      assert.equal(path, `${dailyPath}?${new URLSearchParams({ machine: two, botId: thisBot })}`);
      return answer({ machine: two, botId: thisBot, daily: rule });
    },
  });
  await settle();
  const gear = () => buttonNamed(view.root, 'Bot settings');
  const dailyInput = () => byTag(view.root, 'TEXTAREA')[0];
  assert.equal(gear().className, 'iconbtn');
  assert.doesNotMatch(view.root.textContent, /Review the notes\./, 'the row says when, not what');
  assert.equal(view.calls.filter(([path]) => path.startsWith(dailyPath)).length, 1, 'read once, for its summary row');
  await settle();
  const row = ofClass(view.root, 'daily')[0];
  assert.equal(row.textContent.startsWith('Scheduled work'), true, 'the row names the scheduled work');
  assert.match(row.textContent, /every day/, 'and says when it runs');
  await gear().click();
  await settle();
  assert.equal(byTag(view.root, 'H1')[0].textContent, 'Settings');
  assert.match(view.root.textContent, /once a day at 00:00 UTC and starts by itself/);
  assert.ok(hiddenSchedule(view.root), 'a server without chosen times keeps the fixed-time panel');
  assert.match(view.root.textContent, /Scheduled work is on\./);
  assert.equal(dailyInput().value, 'Review the notes.');
  assert.doesNotMatch(view.root.textContent, /nightly-key/, 'the work key is not shown');
  dailyInput().value = 'Summarize yesterday.';
  await dailyInput().fire('input');
  await buttonNamed(view.root, 'Save scheduled work').click();
  assert.deepEqual(sent, [{ machine: two, botId: thisBot, daily: { workKey: 'nightly-key', text: 'Summarize yesterday.' } }]);
  assert.match(view.root.textContent, /Scheduled work is on\./);

  const offing = buttonNamed(view.root, 'Turn off').click();
  await buttonNamed(view.root, 'Notes').click();
  assert.equal(byTag(view.root, 'H1')[0].textContent, 'Notes', 'back returns to the bot');
  assert.equal(buttonNamed(view.root, 'Turn off'), undefined);
  lateSave();
  await offing;
  assert.doesNotMatch(view.root.textContent, /Scheduled work is off/);

  await gear().click();
  await settle();
  assert.match(view.root.textContent, /Scheduled work is on\./, 'the unconfirmed turn-off was not shown as done');
  await buttonNamed(view.root, 'Turn off').click();
  assert.match(view.root.textContent, /Scheduled work is off\./);
  assert.equal(dailyInput().value, '');
});

test('the bot screen keeps its header to its name and machine, and Settings reads its folder and instructions; older servers show nothing', async (t) => {
  const full = { id: thisBot, name: 'Notes', cwd: '/Users/me/work/notes', instructions: 'Summarize notes.\nKeep the links.' };
  const make = (entry) => openBot(t, {
    list: ({ machine, botId }) => answer({ machine, botId, assignments: [] }),
    other: async () => answer({ machine: two, botId: thisBot, daily: null }),
    bots: (machine) => answer({ machine, bots: [entry] }),
  });
  let view = make(full);
  await settle();
  // One line, as every header: the name and its machine. The folder is a
  // detail, and it lives in the bot's own settings.
  assert.equal(ofClass(view.root, 'chips')[0].childNodes.length, 1);
  assert.equal(ofClass(view.root, 'chip').length, 1);
  assert.doesNotMatch(ofClass(view.root, 'chips')[0].textContent, /work\/notes/);
  await buttonNamed(view.root, 'Bot settings').click();
  await settle();
  const text = view.root.textContent;
  assert.ok(text.indexOf('Folder') < text.indexOf('Scheduled work'));
  assert.ok(text.indexOf('Instructions') < text.indexOf('Scheduled work'));
  assert.match(text, /\/Users\/me\/work\/notes/);
  assert.match(text, /Summarize notes\.\nKeep the links\./);
  assert.equal(byTag(view.root, 'TEXTAREA').length, 1, 'only the scheduled work is editable');

  delete globalThis.document; delete globalThis.Node;
  view = make({ id: thisBot, name: 'Notes' });
  await settle();
  assert.equal(ofClass(view.root, 'chips')[0].childNodes.length, 1);
  await buttonNamed(view.root, 'Bot settings').click();
  await settle();
  assert.doesNotMatch(view.root.textContent, /Folder|Instructions/);
});

test('the bot’s settings pick a time and weekdays on the machine clock, keeping older rules as they are', async (t) => {
  const posts = [];
  const clock = { time: '14:05', utcOffsetMinutes: -300 };
  const rules = new Map([
    [`${two} ${thisBot}`, { workKey: 'notes', text: 'Review the notes.', time: '09:00', days: [1, 2, 3, 4, 5] }],
    [`${two} ${thatBot}`, { workKey: 'old', text: 'Old rule.' }],
  ]);
  let view;
  const open = async (bot) => {
    view = openBot(t, {
      target: { machine: two, bot },
      list: ({ machine, botId }) => answer({ machine, botId, assignments: [] }),
      bots: (machine) => answer({ machine, bots: [{ id: thisBot, name: 'Notes' }, { id: thatBot, name: 'Old' }] }),
      other: async (path, request) => {
        if (request?.method === 'POST') {
          const body = JSON.parse(request.body);
          posts.push(body);
          rules.set(`${body.machine} ${body.botId}`, body.daily);
          return answer({ machine: body.machine, botId: body.botId, daily: body.daily });
        }
        const { machine, botId } = Object.fromEntries(new URL(path, 'https://phone.invalid/').searchParams);
        return answer({ machine, botId, daily: rules.get(`${machine} ${botId}`) ?? null, clock });
      },
    });
    await settle();
    await buttonNamed(view.root, 'Bot settings').click();
    await settle();
  };
  const save = () => buttonNamed(view.root, 'Save scheduled work');
  const time = () => byTag(view.root, 'INPUT').find((input) => input.getAttribute('type') === 'time');
  const names = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
  const day = (name) => buttonNamed(view.root, name);
  const pressed = () => names.filter((name) => day(name).getAttribute('aria-pressed') === 'true');
  const setTime = (value) => { time().value = value; return time().fire('input'); };

  await open(thisBot);
  assert.match(view.root.textContent, /Runs Mon–Fri at 09:00, machine time, and starts by itself\./);
  assert.match(view.root.textContent, /Machine time now: 14:05 \(UTC-05:00\)/);
  assert.equal(hiddenSchedule(view.root), false);
  assert.equal(time().value, '09:00');
  assert.deepEqual(pressed(), ['Mon', 'Tue', 'Wed', 'Thu', 'Fri']);
  await setTime('07:30');
  await day('Sat').click();
  await day('Wed').click();
  await save().click();
  assert.deepEqual(posts, [{ machine: two, botId: thisBot,
    daily: { workKey: 'notes', text: 'Review the notes.', time: '07:30', days: [1, 2, 4, 5, 6] } }]);
  assert.match(view.root.textContent, /Runs Mon, Tue, Thu–Sat at 07:30, machine time/);
  // No day, or no valid time, can't be saved; all seven is every day.
  for (const name of ['Mon', 'Tue', 'Thu', 'Fri', 'Sat']) await day(name).click();
  assert.equal(save().disabled, true);
  for (const name of names) await day(name).click();
  await setTime('');
  assert.equal(save().disabled, true);
  await setTime('18:00');
  await save().click();
  assert.deepEqual(posts.at(-1).daily, { workKey: 'notes', text: 'Review the notes.', time: '18:00', days: [0, 1, 2, 3, 4, 5, 6] });
  assert.match(view.root.textContent, /Runs every day at 18:00, machine time/);

  // A rule from before chosen times stays at 00:00 UTC until its time or days change.
  await open(thatBot);
  assert.match(view.root.textContent, /Runs once a day at 00:00 UTC and starts by itself\./);
  assert.equal(time().value, '00:00');
  assert.deepEqual(pressed(), names);
  byTag(view.root, 'TEXTAREA')[0].value = 'Old rule, edited.';
  await byTag(view.root, 'TEXTAREA')[0].fire('input');
  await save().click();
  assert.deepEqual(posts.at(-1).daily, { workKey: 'old', text: 'Old rule, edited.' });
  assert.match(view.root.textContent, /00:00 UTC/);
  await day('Sun').click();
  await save().click();
  assert.deepEqual(posts.at(-1).daily, { workKey: 'old', text: 'Old rule, edited.', time: '00:00', days: [1, 2, 3, 4, 5, 6] });
  assert.match(view.root.textContent, /Runs Mon–Sat at 00:00, machine time/);
});

// The browser's history of hashes: `location.hash = …` pushes an entry (what a
// link or a tap between screens does), `replace` rewrites the entry the reader is
// on, and Back moves onto the one before it.
function hashHistory(start) {
  const entries = [start];
  let at = 0;
  const location = {
    get hash() { return entries[at]; },
    set hash(value) { entries.splice(at + 1); entries.push(value); at = entries.length - 1; },
    replace(value) { entries[at] = value; },
  };
  return { entries, location, back() { if (at > 0) at -= 1; return entries[at]; } };
}

test('the bot’s settings delete the bot only after a confirmation, leave for the Bots tab, and say why a refusal happened', async (t) => {
  const history = hashHistory('#/bots/x/y');
  globalThis.location = history.location;
  t.after(() => { delete globalThis.location; });
  const posts = [];
  const make = (reply) => {
    const view = openBot(t, {
      list: ({ machine, botId }) => answer({ machine, botId, assignments: [] }),
      other: async (path, request) => {
        if (request?.method === 'POST') {
          assert.equal(path, 'api/bot-delete');
          const body = JSON.parse(request.body);
          posts.push(body);
          return reply(body);
        }
        return answer({ machine: two, botId: thisBot, daily: null });
      },
    });
    return view;
  };
  const settings = async (view) => {
    await settle();
    assert.equal(buttonNamed(view.root, 'Delete bot…'), undefined, 'not in the bot’s own view');
    await buttonNamed(view.root, 'Bot settings').click();
    await settle();
  };
  let view = make((body) => answer({ machine: body.machine, botId: body.botId, deleted: true }));
  await settings(view);
  const text = view.root.textContent;
  assert.ok(text.indexOf('Scheduled work') < text.indexOf('Delete bot…'), 'below the scheduled work');
  assert.equal(buttonNamed(view.root, 'Save scheduled work').className, 'btn primary');
  assert.equal(buttonNamed(view.root, 'Delete bot…').className, 'btn sec warn');
  await buttonNamed(view.root, 'Delete bot…').click();
  assert.match(view.root.textContent, /Its conversations are kept/);
  assert.equal(posts.length, 0, 'asking sends nothing');
  await buttonNamed(view.root, 'Cancel').click();
  assert.equal(buttonNamed(view.root, 'Delete'), undefined);
  assert.equal(posts.length, 0, 'cancelling sends nothing');
  await buttonNamed(view.root, 'Delete bot…').click();
  await buttonNamed(view.root, 'Delete').click();
  assert.deepEqual(posts, [{ machine: two, botId: thisBot }]);
  assert.equal(history.location.hash, '#/all-bots');
  assert.deepEqual(history.entries, ['#/all-bots'], 'no page of the deleted bot is left behind');
  delete globalThis.document; delete globalThis.Node;

  history.location.hash = '#/bots/x/y';
  view = make(() => answer({ error: 'a private bot assignment is being launched; try again once it has started' }));
  await settings(view);
  await buttonNamed(view.root, 'Delete bot…').click();
  await buttonNamed(view.root, 'Delete').click();
  assert.match(view.root.textContent, /being launched/, 'the server’s reason shows');
  assert.equal(history.location.hash, '#/bots/x/y', 'a refused delete stays');
  assert.deepEqual(history.entries, ['#/all-bots', '#/bots/x/y'], 'and the history as it was');
  assert.ok(buttonNamed(view.root, 'Delete bot…'));
  delete globalThis.document; delete globalThis.Node;

  view = make(() => answer({ error: 'private bot deletion is not available on this connection' }, 501));
  await settings(view);
  await buttonNamed(view.root, 'Delete bot…').click();
  await buttonNamed(view.root, 'Delete').click();
  assert.match(view.root.textContent, /Deleting is not available on this connection/);
});

test('deleting the only bot leaves no page for the browser’s Back to reopen', async (t) => {
  const history = hashHistory('#/all-bots');
  globalThis.location = history.location;
  t.after(() => { delete globalThis.location; });
  fakeDom();
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  let deleted = false;
  t.mock.method(globalThis, 'fetch', async (path, request) => {
    const url = new URL(path, 'https://phone.invalid/');
    const { machine, botId } = Object.fromEntries(url.searchParams);
    if (url.pathname === '/api/bots') return answer({ machine, bots: deleted ? [] : [{ id: thisBot, name: 'Notes' }] });
    if (url.pathname === '/api/bot-delete') {
      const body = JSON.parse(request.body);
      deleted = true;
      return answer({ machine: body.machine, botId: body.botId, deleted: true });
    }
    if (url.pathname === '/api/bot-assignments') return answer({ machine, botId, assignments: [] });
    if (url.pathname === '/api/bot-daily') return answer({ machine, botId, daily: null });
    return answer({ error: 'not found' }, 404);
  });
  const onlyTwo = [machinesForBots[1]];

  // The Bots tab lists the only bot, and its row is where the reader goes.
  const overviewRoot = new FakeElement('div');
  const overview = app.botsOverview(overviewRoot, botCatalog);
  overview.machines(onlyTwo);
  await settle();
  const [row] = cardsOf(overviewRoot);
  history.location.hash = row.getAttribute('href');
  assert.deepEqual(app.routeParts(history.location.hash), ['bots', two, thisBot], 'the row opens the bot');
  overview.leave();

  // That screen’s settings delete it.
  const root = new FakeElement('div');
  const screen = app.botsScreen(root, botCatalog, { machine: two, bot: thisBot });
  screen.machines(onlyTwo);
  await settle();
  await buttonNamed(root, 'Bot settings').click();
  await settle();
  await buttonNamed(root, 'Delete bot…').click();
  await buttonNamed(root, 'Delete').click();
  await settle();
  assert.equal(deleted, true);
  assert.equal(history.location.hash, '#/all-bots', 'it leaves for the Bots tab');
  screen.leave();

  // The Back right after it lands on the Bots tab: the page of a bot the
  // machine no longer lists is nowhere behind the reader.
  assert.equal(history.back(), '#/all-bots');
  assert.deepEqual(app.routeParts(history.location.hash), ['all-bots']);

  // Opened by hand instead, that page still says the bot is gone.
  const goneRoot = new FakeElement('div');
  const gone = app.botsScreen(goneRoot, botCatalog, { machine: two, bot: thisBot });
  gone.machines(onlyTwo);
  await settle();
  assert.match(goneRoot.textContent, /This bot isn’t on this machine anymore/);
  assert.deepEqual(cardsOf(goneRoot), [], 'and shows no work of a bot that is gone');
  gone.leave();
});

test('a reload failing after a confirmed delete still shows the bot as deleted and offers no second delete', async (t) => {
  fakeDom();
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  t.mock.method(globalThis, 'fetch', async () => answer({ machine: two, botId: thisBot, deleted: true }));
  let left = 0;
  const control = app.botDeleteControl((name) => botCatalog[`phone.bots.${name}`],
    () => ({ machine: two, botId: thisBot }), async () => { left += 1; throw new Error('reload failed'); });
  control.sync();
  await buttonNamed(control.el, 'Delete bot…').click();
  await buttonNamed(control.el, 'Delete').click();
  await settle();
  assert.equal(left, 1, 'it goes back to the Bots tab');
  assert.match(control.el.textContent, /Deleted\./);
  assert.doesNotMatch(control.el.textContent, /Couldn’t confirm/);
  assert.equal(buttonNamed(control.el, 'Delete bot…'), undefined, 'no Delete button comes back');
  assert.equal(buttonNamed(control.el, 'Delete'), undefined);
});

const PNG = 'iVBORw0KGgo=';
const pic = (mimeType = 'image/png', data = PNG) => ({ type: 'image', mimeType, data });

test('images in user messages and tool results are kept, live and from a snapshot', () => {
  const { c, loadSnapshot, applyRecord } = transcriptModel();
  loadSnapshot({
    messages: [
      { role: 'user', content: [{ type: 'text', text: 'look' }, pic(), pic('image/svg+xml'), pic('image/jpeg', '')] },
      { role: 'assistant', content: [{ type: 'toolCall', id: 'r1', name: 'read', arguments: { path: 'shot.png' } }] },
      { role: 'toolResult', toolCallId: 'r1', content: [{ type: 'text', text: 'Read image file [image/png]' }, pic('image/webp')] },
    ],
    state: { isStreaming: true },
  });
  assert.deepEqual(c.items[0], { kind: 'user', text: 'look', images: [{ mimeType: 'image/png', data: PNG }] });
  assert.deepEqual(c.tools.get('r1').images, [{ mimeType: 'image/webp', data: PNG }]);
  assert.equal(c.tools.get('r1').output, 'Read image file [image/png]');

  applyRecord({ type: 'message_start', message: { role: 'user', content: [pic('image/gif')] } });
  assert.deepEqual(c.items.at(-1), { kind: 'user', text: '', images: [{ mimeType: 'image/gif', data: PNG }] });
  applyRecord({ type: 'tool_execution_start', toolCallId: 'r2', toolName: 'read', args: { path: 'b.jpg' } });
  assert.deepEqual(c.tools.get('r2').images, []);
  applyRecord({ type: 'tool_execution_end', toolCallId: 'r2', isError: false, result: { content: [pic('image/jpeg')] } });
  assert.deepEqual(c.tools.get('r2').images, [{ mimeType: 'image/jpeg', data: PNG }]);
});

test('a large image the server sent by reference is kept, to fetch when shown', () => {
  const { c, loadSnapshot } = transcriptModel();
  loadSnapshot({
    messages: [{ role: 'user', content: [
      { type: 'text', text: 'look' },
      { type: 'image', mimeType: 'image/png', ref: 'ab12-300000' },
      { type: 'image', mimeType: 'image/svg+xml', ref: 'cd34-300000' },
    ] }],
    state: { isStreaming: false },
  });
  assert.deepEqual(c.items[0].images, [{ mimeType: 'image/png', ref: 'ab12-300000' }]);
});

// ---------------------------------------------------------------------------
// The polished client: bugs the audit found, and the motion that must be able to turn off.

// A DOM with what the screens use beyond FakeElement: a tree with parents, classes, data attributes, queries.
class Dom extends FakeElement {
  constructor(tag) { super(tag); this.dataset = {}; this.parent = null; this.value = ''; }
  get isConnected() { let n = this; while (n) { if (n.isRoot) return true; n = n.parent; } return false; }
  get children() { return this.childNodes.filter((n) => n instanceof FakeElement); }
  get parentNode() { return this.parent; }
  get classList() {
    const el = this;
    const names = () => String(el.className || '').split(' ').filter(Boolean);
    return {
      contains: (name) => names().includes(name),
      toggle(name, force) { const on = force ?? !names().includes(name); el.className = (on ? [...new Set([...names(), name])] : names().filter((x) => x !== name)).join(' '); return on; },
    };
  }
  append(...nodes) { super.append(...nodes); for (const n of nodes) if (n instanceof Dom) n.parent = this; }
  replaceChildren(...nodes) { for (const n of this.childNodes) if (n instanceof Dom) n.parent = null; super.replaceChildren(...nodes); for (const n of nodes) if (n instanceof Dom) n.parent = this; }
  remove() { if (this.parent) this.parent.childNodes = this.parent.childNodes.filter((n) => n !== this); this.parent = null; }
  before(...nodes) { const at = this.parent.childNodes.indexOf(this); this.parent.childNodes.splice(at, 0, ...nodes); for (const n of nodes) n.parent = this.parent; }
  insertBefore(node, reference) {
    if (node !== reference) {
      node.remove();
      if (reference) reference.before(node);
      else this.append(node);
    }
    return node;
  }
  replaceWith(node) { const at = this.parent.childNodes.indexOf(this); this.parent.childNodes[at] = node; node.parent = this.parent; this.parent = null; }
  getBoundingClientRect() { return this.bounds ?? { top: 0, bottom: 0, left: 0, right: 0, width: 0, height: 0 }; }
  closest() { return null; }
  contains(node) { return all(this).includes(node); }
  querySelector(sel) { return this.querySelectorAll(sel)[0] ?? null; }
  querySelectorAll(sel) {
    if (sel.startsWith('button')) { // the sheet's focusable elements
      return all(this).filter((n) => n !== this && (['BUTTON', 'INPUT', 'TEXTAREA', 'SELECT'].includes(n.tagName) || n.hasAttribute?.('href') || (n.hasAttribute?.('tabindex') && n.getAttribute('tabindex') !== '-1')));
    }
    if (sel.startsWith('[role=radio]')) return all(this).filter((n) => n.getAttribute?.('role') === 'radio');
    const classes = sel.replace(':scope > ', '').split('.').filter(Boolean);
    const pool = sel.startsWith(':scope > ') ? this.children : all(this).filter((n) => n !== this);
    return pool.filter((n) => classes.every((c) => String(n.className || '').split(' ').includes(c)));
  }
}
const hasClass = (n, cls) => String(n.className || n.getAttribute?.('class') || '').split(' ').includes(cls);
const textOf = (el) => el.textContent.replace(/\s+/g, ' ').trim();

// Mounts a screen in a page of its own; `t` undoes the globals.
let opened = []; // the screens to leave of the page last made
function page(t, machines = [], route) {
  // A test that makes another page leaves this one's screens, as the app does.
  for (const leave of opened.splice(0)) leave();
  const root = new Dom('div');
  root.isRoot = true;
  const appEl = new Dom('div');
  appEl.className = 'app';
  appEl.isRoot = true;
  const sources = [];
  const leaves = [];
  opened = leaves; // the screens to leave before the page goes
  globalThis.Node = FakeNode;
  const documentEvents = new Dom('document');
  globalThis.document = {
    createElement: (tag) => new Dom(tag),
    createElementNS: (_, tag) => new Dom(tag),
    querySelector: () => appEl,
    addEventListener: documentEvents.addEventListener.bind(documentEvents),
    removeEventListener(name, fn) { documentEvents.listeners[name] = documentEvents.listeners[name]?.filter((f) => f !== fn); },
    fire: documentEvents.fire.bind(documentEvents),
    activeElement: null,
    visibilityState: 'visible',
  };
  globalThis.location = { hash: '' };
  globalThis.ResizeObserver = class { observe() {} disconnect() {} };
  globalThis.requestAnimationFrame = (fn) => setImmediate(fn);
  globalThis.cancelAnimationFrame = () => {};
  globalThis.EventSource = class {
    constructor(url) { this.url = url; this.readyState = 1; this.l = {}; sources.push(this); }
    addEventListener(name, fn) { (this.l[name] ||= []).push(fn); }
    close() { this.readyState = 2; }
    fire(name, data) { for (const fn of this.l[name] || []) fn({ data: JSON.stringify(data) }); }
  };
  Object.assign(globalThis.EventSource, { OPEN: 1, CLOSED: 2 });
  const bar = new Dom('p');
  app.useShell(root, bar);
  app.useTexts(botCatalog);
  Object.assign(app.state, { machines, linked: true, tried: true, filter: null, latest: new Map(), unsent: new Map(), profileEdits: new Map(), openShown: false });
  t.mock.method(globalThis, 'fetch', route ?? (async (path, request) => answer({ ok: true, success: true, data: {}, session: 's9', _path: path, _body: request?.body })));
  t.after(() => {
    for (const leave of opened.splice(0)) leave();
    for (const name of ['document', 'Node', 'location', 'ResizeObserver', 'requestAnimationFrame', 'cancelAnimationFrame', 'EventSource']) delete globalThis[name];
    app.useTexts(null);
    Object.assign(app.state, { machines: null, linked: false, tried: false });
  });
  return { root, appEl, bar, sources, leaves };
}
const studio = (sessions, extra = {}) => ({ id: 'm', name: 'studio', os: 'macos', host: true, status: 'connected', lastSeen: Date.now(), sessions, ...extra });

test('task-list boxes render as a tick inside their box, not as the composer’s box', () => {
  fakeDom();
  const rich = globalThis.document;
  const root = new FakeElement('div');
  root.append(...markdown('- [x] shipped\n- [ ] later'));
  delete globalThis.document; delete globalThis.Node;
  void rich;
  const boxes = all(root).filter((n) => String(n.className).split(' ').includes('cb'));
  assert.deepEqual(boxes.map((b) => b.className), ['cb on', 'cb']);
  assert.equal(byTag(boxes[0], 'SVG').length, 1, 'the done box holds its tick');
  assert.equal(boxes[1].childNodes.length, 0, 'the open box is empty');
  assert.equal(all(root).filter((n) => String(n.className).split(' ').includes('box')).length, 0, 'no class the composer’s .box rule would catch');
  assert.match(rule('.cb'), /display: grid/);
  assert.match(rule('.cb'), /place-items: center/);
});

test('a changed file’s diff never prints «null» and says when it was cut short', () => {
  fakeDom();
  const holder = new FakeElement('div');
  holder.replaceChildren(...app.diffNodes({ diff: '@@ -1 +1 @@\n-a\n+b' }));
  assert.ok(!holder.textContent.includes('null'));
  assert.equal(holder.childNodes.length, 1);
  holder.replaceChildren(...app.diffNodes({ diff: '@@ -1 +1 @@\n-a\n+b', truncated: true }));
  assert.match(holder.textContent, /cut short/);
  assert.ok(!holder.textContent.includes('null'));
  delete globalThis.document; delete globalThis.Node;
});

test('a card’s one line of text is plain words, not markdown', () => {
  assert.equal(app.plainLine('- Shipped phone access\n- more'), 'Shipped phone access');
  assert.equal(app.plainLine('## What **changed** in `app.css`'), 'What changed in app.css');
  assert.equal(app.plainLine('1. [the docs](https://x.y) are ready'), 'the docs are ready');
  assert.equal(app.plainLine('snake_case_name stays'), 'snake_case_name stays');
  assert.equal(app.plainLine(''), '');
});

test('an unreachable machine says Offline once, in its filter chip, with no notice row above the sections', (t) => {
  const { root, leaves } = page(t, [studio([]), { id: 'v', name: 'vps', status: 'unreachable', sessions: [] }, { id: 'w', name: 'wasp', status: 'unreachable', lastSeen: Date.now() - 60000, sessions: [] }]);
  leaves.push(app.inbox().leave);
  assert.equal(all(root).filter((n) => n.className === 'notice').length, 0, 'no notice row: the chip and the group say where it is');
  const chips = all(root).filter((n) => n.className === 'fb').map(textOf);
  assert.deepEqual(chips, ['All', 'studio', 'vps · Offline', 'wasp · Offline']);
  for (const line of chips.filter((chip) => /offline/i.test(chip))) assert.equal(line.match(/offline/gi).length, 1, line);
  assert.equal(all(root).filter((n) => /not reachable/i.test(textOf(n))).length, 0, 'the Inbox never says it twice');
});

test('the Inbox puts an unreachable machine’s sessions in Offline, dimmed and without a spinner', (t) => {
  const { root, leaves } = page(t, [studio([{ id: 'a', state: 'working', title: 'Alive', since: Date.now() }]),
    { id: 'v', name: 'vps', status: 'unreachable', lastSeen: Date.now(), sessions: [
      { id: 'b', state: 'working', title: 'Gone', since: Date.now() },
      { id: 'c', state: 'error', title: 'Failed', error: 'Build failed\nStack trace' },
      { id: 'd', state: 'error', title: 'Ended' },
    ] }]);
  leaves.push(app.inbox().leave);
  const cards = all(root).filter((n) => String(n.className).split(' ').includes('card'));
  const gone = cards.find((c) => textOf(c).includes('Gone'));
  assert.ok(gone.className.includes('offline') && gone.className.includes('off'));
  assert.equal(all(gone).filter((n) => hasClass(n, 'spin')).length, 0, 'no spinner on stale work');
  assert.equal(byTag(gone, 'USE')[0].getAttribute('href'), '#i-off');
  assert.doesNotMatch(textOf(ofClass(gone, 'session-activity')[0]), /Offline/, 'the group heading already names this state');
  const failed = cards.find((c) => textOf(c).includes('Failed'));
  assert.deepEqual(ofClass(failed, 'ca').map(textOf), ['Build failed']);
  assert.match(byTag(ofClass(failed, 'session-activity')[0], 'SMALL').map(textOf).join(' '), /^Last seen /);
  const ended = cards.find((c) => textOf(c).includes('Ended'));
  assert.deepEqual(ofClass(ended, 'ca').map(textOf), ['This session stopped with an error']);
  const alive = cards.find((c) => textOf(c).includes('Alive'));
  assert.equal(all(alive).filter((n) => hasClass(n, 'spin')).length, 1, 'live work keeps its spinner');
});

test('the Inbox labels hibernated sessions in the selected language without changing their link', (t) => {
  const { root, leaves } = page(t, [studio([
    { id: session(1), state: 'idle', title: 'Sleeping session', hibernated: true },
    { id: session(2), state: 'idle', title: 'Awake session' },
  ])]);
  const view = app.inbox();
  leaves.push(view.leave);
  const badgeOf = (id) => {
    const card = cardsOf(root).find((card) => card.getAttribute('href') === `#/s/m/${id}`);
    assert.ok(card, 'the session card keeps its usual link');
    return ofClass(card, 'st')[0] || ofClass(card, 'sr')[0];
  };
  assert.equal(textOf(badgeOf(session(1))), 'Asleep');
  assert.equal(badgeOf(session(1)).className, 'st');
  assert.equal(textOf(badgeOf(session(2))), 'Open');

  app.useTexts(JSON.parse(readFileSync(new URL('../../../core/locales/es.json', import.meta.url), 'utf8')));
  view.machines();
  assert.equal(textOf(badgeOf(session(1))), 'En reposo');
  assert.equal(textOf(badgeOf(session(2))), 'Abierta');
});

for (const [source, status, linked] of [
  ['machine', 'unreachable', true],
  ['host', 'connected', false],
]) {
  test(`the Inbox shows Offline instead of Asleep when the ${source} is unreachable`, (t) => {
    const { root, leaves } = page(t, [studio([
      { id: session(1), state: 'idle', title: 'Sleeping session', hibernated: true },
    ], { status })]);
    app.state.linked = linked;
    leaves.push(app.inbox().leave);
    const [card] = cardsOf(root);
    assert.match(textOf(card), /Offline/);
    assert.doesNotMatch(textOf(card), /Asleep/);
  });
}

test('when the host itself is gone working cards stop spinning and say Offline', (t) => {
  const { root, leaves } = page(t, [studio([{ id: 'a', state: 'working', title: 'Alive', since: Date.now() }, { id: 'c', state: 'waiting', title: 'Asks', since: Date.now() }])]);
  const view = app.inbox();
  leaves.push(view.leave);
  assert.equal(all(root).filter((n) => hasClass(n, 'spin')).length, 1);
  app.state.linked = false;
  view.machines();
  assert.equal(all(root).filter((n) => hasClass(n, 'spin')).length, 0, 'the spinner is gone');
  const alive = all(root).find((n) => String(n.className).includes('card') && textOf(n).includes('Alive'));
  assert.match(textOf(alive), /Offline/);
  const asks = all(root).find((n) => String(n.className).includes('card') && textOf(n).includes('Asks'));
  assert.equal(byTag(asks, 'USE')[0].getAttribute('href'), '#i-bell', 'the card still belongs to Needs you');
});

test('Inbox leads with the agent, stacks folder and machine, and only shows useful state details', (t) => {
  const now = Date.now();
  const cwd = '/fixture/project';
  const { root, leaves } = page(t, [studio([
    { id: 'waiting', cwd, title: 'Review changes', state: 'waiting', since: now },
    { id: 'failed', cwd, title: 'Build assets', state: 'error', error: 'Build failed\nPrivate trace', since: now },
    { id: 'working', cwd, title: 'Run tests', state: 'working', since: now },
    { id: 'idle', cwd, title: 'Plan release', state: 'idle', restored: true, since: now },
  ])]);
  leaves.push(app.inbox().leave);
  const rows = ofClass(root, 'session-row');
  assert.deepEqual(rows.map((row) => ofClass(row, 'ct')[0].textContent), ['Review changes', 'Build assets', 'Run tests', 'Plan release']);
  for (const row of rows) {
    const metadata = ofClass(row, 'session-context');
    assert.deepEqual(metadata.map(textOf), ['project', 'studio']);
    assert.equal(metadata[0].getAttribute('title'), cwd);
    assert.equal(byTag(row, 'TIME')[0].getAttribute('datetime'), new Date(now).toISOString());
    assert.deepEqual(ofClass(row, 'st'), [], 'a card does not repeat its section state');
  }
  assert.deepEqual(rows.map((row) => byTag(row, 'USE')[0].getAttribute('href')), ['#i-bell', '#i-error', '#i-spin', '#i-check']);
  assert.deepEqual(rows.map((row) => ofClass(row, 'ca').map(textOf)), [[], ['Build failed'], [], ['Restored after a restart']]);
});

// Boot the real hash router against the same DOM and stream fakes as the other screens.
async function phoneViews(t, language, request = (path) => {
  if (path === 'api/workspaces') return answer({ workspaces: [] });
  return assert.fail(`unexpected request: ${path}`);
}) {
  const env = page(t, [], request);
  // Nothing closes a booted page's streams: open, they wait for nothing.
  t.after(() => env.sources.forEach((s) => { if (s.readyState === 1) s.fire('open', {}); }));
  const listeners = {};
  const navigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { language } });
  globalThis.window = {
    innerWidth: 390, innerHeight: 760,
    addEventListener(name, fn) { listeners[name] = fn; },
    removeEventListener(name, fn) { if (listeners[name] === fn) delete listeners[name]; },
  };
  const stored = new Map();
  const storage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
    getItem: (key) => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, value), removeItem: (key) => stored.delete(key),
  } });
  t.after(() => {
    if (storage) Object.defineProperty(globalThis, 'localStorage', storage);
    else delete globalThis.localStorage;
  });
  globalThis.history = {
    state: null,
    pushState(state, _unused, href) { this.state = state; location.hash = href; },
    replaceState(state, _unused, href) { this.state = state; location.hash = href; },
  };
  const spanish = JSON.parse(readFileSync(new URL('../../../core/locales/es.json', import.meta.url), 'utf8'));
  document.getElementById = (id) => ({ screen: env.root, banner: env.bar,
    'bot-text': { textContent: JSON.stringify({ en: botCatalog, es: spanish }) } })[id];
  t.mock.method(globalThis, 'setInterval', () => 0);
  t.after(() => {
    delete globalThis.window;
    delete globalThis.history;
    if (navigator) Object.defineProperty(globalThis, 'navigator', navigator);
    else delete globalThis.navigator;
  });
  await import(`../app.js?phone-views=${language}`);
  function go(href) {
    assert.ok(href?.startsWith('#/'));
    history.state = null;
    location.hash = href;
    listeners.hashchange();
  }
  return { ...env, go, async follow(link) {
    assert.ok(link, 'a visible link leads to the destination');
    let prevented = false;
    await link.fire('click', { button: 0, preventDefault() { prevented = true; } });
    if (!prevented) go(link.getAttribute('href'));
  } };
}

test('Inbox activity supersedes the restored hint and remains visible alongside last seen when offline', async (t) => {
  const { root, sources, follow } = await phoneViews(t, 'en-x-inbox-activity');
  const machine = studio([{ id: 'restored', state: 'idle', restored: true, title: 'Review' }]);
  const row = () => linkByHref(root, '#/s/m/restored');
  sources[0].fire('machines', [machine]);
  await follow(row());
  sources[1].fire('snapshot', { messages: [{ role: 'assistant', content: [{ type: 'text', text: 'Finished review' }] }] });
  await settle();
  await follow(ofClass(root, 'back')[0]);
  assert.deepEqual(ofClass(row(), 'ca').map(textOf), ['Finished review']);
  sources[0].fire('machines', [{ ...machine, status: 'unreachable' }]);
  assert.deepEqual(ofClass(row(), 'ca').map(textOf), ['Finished review']);
  assert.match(byTag(ofClass(row(), 'session-activity')[0], 'SMALL').map(textOf).join(' '), /^Last seen /);
});

test('Inbox links expose localized status to assistive tech even without visible activity', async (t) => {
  const { root, sources } = await phoneViews(t, 'es-x-inbox-status');
  sources[0].fire('machines', [studio([{ id: 'waiting', state: 'waiting', title: 'Revisar' }])]);
  const row = linkByHref(root, '#/s/m/waiting');
  assert.deepEqual(ofClass(row, 'session-activity'), []);
  assert.deepEqual(ofClass(row, 'st'), []);
  const [status] = ofClass(row, 'sr');
  assert.equal(status?.textContent, 'Te necesita');
  assert.equal(status.getAttribute('aria-hidden'), null);
});

const sessionMachines = () => {
  const now = Date.now();
  return [studio([
    { id: 'a', cwd: '/work/shop', title: 'Approve design', state: 'waiting', since: now },
    { id: 'b', cwd: '/work/shop', title: 'Track orders', state: 'idle', since: now - 1000 },
    { id: 'c', cwd: '/other/shop', title: 'Fix receipt', state: 'error', error: 'Build failed', since: now - 2000 },
  ]), studio([
    { id: 'gone /?', cwd: '/work/shop', title: 'Remote inventory', state: 'working', since: now },
  ], { id: 'ssh://vps', name: 'vps', host: false, status: 'unreachable' })];
};
const sessionLinks = (root) => byTag(root, 'A').map((a) => a.getAttribute('href')).filter((href) => href?.startsWith('#/s/'));
const linkByHref = (root, href) => byTag(root, 'A').find((a) => a.getAttribute('href') === href);
const workspaceLinks = (root) => byTag(root, 'A').filter((a) => hasClass(a, 'space-row'));
const workspaceLink = (root, name) => workspaceLinks(root).find((a) => byTag(a, 'STRONG')[0]?.textContent === name);
const agentLinks = (root) => byTag(root, 'A').filter((a) => hasClass(a, 'workspace-agent'));
const agentName = (link) => ofClass(link, 'agent-name')[0]?.textContent;
const agentNames = (root) => agentLinks(root).map(agentName);
const agentRow = (root, name) => ofClass(root, 'workspace-agent-row').find((row) => agentName(agentLinks(row)[0]) === name);
const agentActions = (root, name) => buttonNamed(agentRow(root, name), `Actions for ${name}`);
const currentAgent = (root) => agentLinks(root).find((link) => link.getAttribute('aria-current') === 'true');

async function searchSessions(root, text) {
  const field = byTag(root, 'INPUT').find((el) => el.getAttribute('type') === 'search');
  assert.ok(field, 'a search field is available');
  field.value = text;
  await field.fire('input');
}

test('phone views: one Sections landmark in Spanish routes to every original page and Spaces', async (t) => {
  const { root, sources, follow } = await phoneViews(t, 'es');
  sources[0].fire('machines', []);
  const sections = () => byTag(root, 'NAV').find((nav) => nav.getAttribute('aria-label') === 'Secciones');
  const heading = () => textOf(byTag(root, 'H1')[0]);
  const expected = [['#/', 'Bandeja'], ['#/spaces', 'Espacios'], ['#/all-bots', 'Bots'],
    ['#/machines', 'Máquinas'], ['#/previews', 'Vistas'], ['#/stats', 'Uso'], ['#/settings', 'Ajustes']];
  const checkMenu = (active, title) => {
    assert.ok(sections(), 'the original Sections landmark exists');
    const links = byTag(sections(), 'A');
    const label = (a) => ofClass(a, 'tab-label').find((node) => !node.hidden)?.textContent;
    assert.deepEqual(links.map((a) => [a.getAttribute('href'), label(a)]), expected);
    const icons = ['inbox', 'folder', 'agents', 'server', 'desk', 'chart', 'gear'];
    assert.deepEqual(links.map((a) => byTag(a, 'USE')[0]?.getAttribute('href')), icons.map((name) => `#i-${name}`));
    assert.equal(byTag(root, 'MAIN')[0].children.at(-1), sections(), 'the menu follows the scroll area');
    assert.equal(byTag(root, 'NAV').length, 1);
    assert.equal(byTag(root, 'A').filter((a) => a.getAttribute('href') === '#/').length, 1);
    assert.deepEqual(links.filter((a) => a.getAttribute('aria-current') === 'page').map((a) => a.getAttribute('href')), [active]);
    assert.equal(byTag(root, 'HEADER').flatMap((bar) => byTag(bar, 'A')).find((a) => textOf(a) === 'Nueva sesión')?.getAttribute('href'), '#/machines');
    assert.equal(root.getAttribute('lang'), 'es');
    assert.equal(heading(), title);
  };
  checkMenu('#/', 'Bandeja');
  assert.equal(buttonNamed(root, 'Nuevo espacio'), undefined);
  await follow(linkByHref(sections(), '#/spaces'));
  checkMenu('#/spaces', 'Espacios');
  const [headingRow] = ofClass(root, 'spaces-heading');
  const create = buttonNamed(root, 'Nuevo espacio');
  assert.ok(headingRow, 'Spaces puts creation on the heading row');
  assert.deepEqual(headingRow.children, [byTag(root, 'H1')[0], create]);
  assert.equal(create.textContent, '');
  assert.equal(create.getAttribute('aria-label'), 'Nuevo espacio');
  assert.equal(create.getAttribute('title'), 'Nuevo espacio');
  assert.equal(create.getAttribute('aria-haspopup'), 'dialog');
  assert.equal(byTag(create, 'USE')[0].getAttribute('href'), '#i-plus');
  assert.ok(hasClass(create, 'iconbtn'), 'the plus keeps the full icon-button target');
  assert.equal(all(root).find((node) => node.getAttribute?.('id') === create.getAttribute('aria-describedby')).getAttribute('role'), 'status');
  await follow(linkByHref(sections(), '#/'));
  checkMenu('#/', 'Bandeja');
  for (const [href, title] of [['#/all-bots', 'Bots'], ['#/machines', 'Machines'], ['#/previews', 'Vistas previas'], ['#/stats', 'Stats'], ['#/settings', 'Settings']]) {
    await follow(linkByHref(sections(), href));
    assert.equal(heading(), title);
    await follow(ofClass(root, 'back')[0]);
    checkMenu('#/', 'Bandeja');
  }
});

test('phone views: the compact menu fits its seven tabs in one row below the scroll area, inside the shell safe area', () => {
  // As many columns as tabs. Seven alike would cut the longer names at 320 px:
  // each takes what its name needs, 40 px at least.
  assert.match(rule('.session-menu'), /grid-auto-flow: column; grid-auto-columns: minmax\(40px, auto\)/);
  assert.match(css, /@media \(min-width: 42rem\)\s*\{[^]*?\.session-menu\s*\{\s*order: -1/);
  assert.match(rule('.session-menu a'), /flex-direction: column/);
  assert.match(rule('.session-menu a'), /white-space: normal/);
  assert.match(rule('.session-menu a'), /overflow: visible/);
  assert.match(rule('.seg'), /flex: none/);
  assert.match(rule('.seg a'), /min-height: 44px/);
  assert.match(rule('.app'), /env\(safe-area-inset-bottom\)/);
  assert.match(rule('.scroll'), /overflow-y: auto/);
  assert.match(rule('.session-menu .tab-icon > svg'), /width: 1.25rem/);
  assert.match(rule('.spaces-heading'), /grid-template-columns: minmax\(0, 1fr\) 44px/);
  assert.match(rule('.workspace-agent-row'), /grid-template-columns: minmax\(0, 1fr\) 44px/);
  assert.match(rule('.workspace-agent'), /grid-template-columns: auto minmax\(0, 1fr\) auto/);
  assert.match(rule('.workspace-detail > .navbar'), /grid-template-columns: 44px minmax\(0, 1fr\) 44px/);
});

test('phone views: empty and live workspace detail each keep the same seven Sections destinations', async (t) => {
  const saved = { name: 'JefCom', root: '/fixture/jefcom', color: 'teal' };
  const { root, sources, go, follow } = await phoneViews(t, 'es-MX', (path) => {
    if (path === 'api/workspaces') return answer({ workspaces: [saved] });
    return assert.fail(`unexpected request: ${path}`);
  });
  const heading = () => textOf(byTag(root, 'H1')[0]);
  const destinations = [
    ['#/', 'Bandeja', 'Bandeja'], ['#/spaces', 'Espacios', 'Espacios'], ['#/all-bots', 'Bots', 'Bots'],
    ['#/machines', 'Máquinas', 'Machines'], ['#/previews', 'Vistas', 'Vistas previas'], ['#/stats', 'Uso', 'Stats'], ['#/settings', 'Ajustes', 'Settings'],
  ];
  const checkSections = () => {
    const navs = byTag(root, 'NAV').filter((nav) => !nav.hidden);
    assert.deepEqual(navs.map((nav) => nav.getAttribute('aria-label')), ['Secciones']);
    const menu = navs.at(-1);
    const content = byTag(root, 'MAIN')[0];
    assert.equal(content.children.at(-1), menu, 'the menu follows either body, not inside its scroll area');
    const links = byTag(menu, 'A');
    assert.deepEqual(links.map((link) => [link.getAttribute('href'), ofClass(link, 'tab-label')[0]?.textContent]),
      destinations.map(([href, label]) => [href, label]));
    assert.deepEqual(links.filter((link) => link.getAttribute('aria-current') === 'page').map((link) => link.getAttribute('href')),
      ['#/spaces']);
    return menu;
  };

  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, saved.name));
  await nextTurn();
  assert.equal(heading(), saved.name);
  assert.match(root.textContent, /Aún no hay agentes/);
  const detail = location.hash;
  await follow(linkByHref(checkSections(), '#/spaces'));
  assert.equal(heading(), 'Espacios');
  go(detail);
  await nextTurn();
  sources[0].fire('machines', [studio([{ id: 'a', cwd: saved.root, title: 'Agent', state: 'waiting' }])]);
  for (const [href, , title] of destinations) {
    const menu = checkSections();
    assert.equal(sources.length, 1, 'detail only subscribes to the machine list');
    assert.equal(ofClass(linkByHref(menu, '#/'), 'ct')[0].textContent, '1');
    assert.ok(!byTag(root, 'FORM').some((form) => hasClass(form, 'composer')));
    await follow(linkByHref(menu, href));
    assert.equal(heading(), title);
    assert.equal(sources[0].readyState, 1, 'navigation leaves the machine feed running');
    go(detail);
    await nextTurn();
  }
});

test('phone views: the workspace list keeps known rows on partial feeds, not after confirmed removal', async (t) => {
  const { root, sources, go, follow } = await phoneViews(t, 'en-US-x-live');
  const cwd = '/fixture/workspace';
  const first = { id: 'a', cwd, title: 'First', state: 'idle' };
  const second = { id: 'b', cwd, title: 'Second', state: 'idle' };
  const feed = (sessions, sessionsKnown = true) => sources[0].fire('machines', [studio(sessions, { sessionsKnown })]);
  feed([first, second]);
  go('#/spaces');
  await follow(workspaceLink(root, 'workspace'));
  await nextTurn();
  const detail = location.hash;
  const order = () => agentNames(root).sort();
  assert.deepEqual(order(), ['First', 'Second']);
  feed([first], false);
  assert.deepEqual(order(), ['First', 'Second']);
  assert.match(root.textContent, /The agent list may be incomplete/);
  await agentActions(root, 'Second').click();
  assert.equal(workspaceItem(root, 'Stop agent…').getAttribute('aria-disabled'), 'true');
  await workspaceItem(root, 'Stop agent…').click();
  feed([first]);
  assert.equal(workspaceMenu(root), undefined);
  assert.deepEqual(order(), ['First']);
  assert.doesNotMatch(root.textContent, /The agent list may be incomplete/);

  feed([]);
  assert.equal(location.hash, detail);
  assert.deepEqual(agentLinks(root), []);
  assert.match(root.textContent, /No agents yet/);
  assert.ok(buttonNamed(root, 'Add agent'));
  feed([], false);
  assert.doesNotMatch(root.textContent, /No agents yet/);
  assert.match(root.textContent, /Agent list unavailable/);
  assert.equal(sources.length, 1);
});

test('phone views: every workspace row opens its canonical conversation and Back restores the exact workspace and row', async (t) => {
  const writes = [];
  const { root, sources, go, follow } = await phoneViews(t, 'en-CA', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    writes.push([path, JSON.parse(options.body)]);
    return answer({ ok: true });
  });
  const machines = sessionMachines();
  sources[0].fire('machines', machines);
  await follow(linkByHref(root, '#/spaces'));
  assert.deepEqual(sessionLinks(root), []);
  await follow(workspaceLinks(root)[0]);
  const workspace = location.hash;
  const back = () => ofClass(root, 'back')[0];
  const status = (name) => ofClass(agentRow(root, name), 'st').map(textOf);
  assert.equal(textOf(byTag(root, 'H1')[0]), 'shop');
  assert.deepEqual(agentNames(root), ['Approve design', 'Track orders']);
  assert.deepEqual(sessionLinks(root), ['#/s/m/a', '#/s/m/b']);
  assert.deepEqual(status('Approve design'), ['Needs you']);
  assert.deepEqual(status('Track orders'), ['Open']);
  assert.deepEqual(ofClass(root, 'workspace-card'), []);
  assert.deepEqual(ofClass(root, 'workspace-tabs'), []);
  assert.equal(byTag(root, 'TEXTAREA').length, 0);
  assert.equal(back().getAttribute('href'), '#/spaces');
  assert.equal(back().getAttribute('aria-label'), 'Back to Spaces');

  const [a, b] = machines[0].sessions;
  sources[0].fire('machines', [{ ...machines[0], sessions: [a, { ...b, state: 'working' }] }, machines[1]]);
  assert.deepEqual(status('Track orders'), ['Working']);
  assert.equal(sources.length, 1, 'detail stays lightweight even as the feed updates');
  const open = linkByHref(root, '#/s/m/b');
  assert.equal(open.getAttribute('aria-label'), 'Open Track orders');
  assert.equal(open.textContent.endsWith('Open'), false, 'the chevron has no visible Open label');
  const [tile] = ofClass(open, 'agent-tile');
  assert.ok(tile, 'each conversation has a decorative bot tile');
  assert.equal(byTag(tile, 'USE')[0].getAttribute('href'), '#i-bot');
  assert.equal(tile.getAttribute('aria-hidden'), 'true');
  assert.equal(byTag(open, 'USE').at(-1).getAttribute('href'), '#i-chev');
  assert.deepEqual(agentRow(root, 'Track orders').children, [open, agentActions(root, 'Track orders')]);
  await open.fire('click', { button: 0, ctrlKey: true, preventDefault: () => assert.fail('opening a new tab stays native') });
  assert.equal(location.hash, workspace);
  await follow(open);
  assert.equal(location.hash, '#/s/m/b');
  const stream = sources.at(-1);
  assert.equal(stream.url, 'api/session?machine=m&session=b');
  assert.ok(byTag(root, 'TEXTAREA')[0], 'only the conversation has a composer');
  sources[0].fire('machines', [{ ...machines[0], sessions: [a, { ...b, state: 'waiting' }] }, machines[1]]);
  const feedWithoutB = (sessionsKnown) => sources[0].fire('machines', [{ ...machines[0], sessions: [a], sessionsKnown }, machines[1]]);
  feedWithoutB(false);
  const rowHref = `${workspace}/b`;
  assert.equal(back().getAttribute('href'), rowHref);
  await follow(back());
  await nextTurn();
  assert.equal(stream.readyState, EventSource.CLOSED);
  assert.equal(location.hash, rowHref);
  assert.deepEqual(agentNames(root).sort(), ['Approve design', 'Track orders']);
  assert.equal(currentAgent(root), linkByHref(root, '#/s/m/b'));
  assert.equal(document.activeElement, currentAgent(root));
  assert.deepEqual(status('Track orders'), ['Needs you'], 'the returned row remembers the most recent status');
  assert.equal(sources.length, 2, 'Back does not reopen the viewer');

  await follow(linkByHref(root, '#/s/m/b'));
  feedWithoutB(true);
  feedWithoutB(false);
  await follow(back());
  await nextTurn();
  assert.deepEqual(agentNames(root), ['Approve design'], 'a later partial feed cannot revive a confirmed removal');
  assert.equal(currentAgent(root), undefined);
  assert.equal(sources.length, 3, 'only explicit Open starts a viewer');
  await follow(back());
  assert.equal(textOf(byTag(root, 'H1')[0]), 'Spaces');
  go('#/s/m/b');
  assert.equal(back().getAttribute('href'), '#/');
  assert.equal(back().getAttribute('aria-label'), 'Back to Inbox');
  await follow(back());
  assert.equal(textOf(byTag(root, 'H1')[0]), 'Inbox');
  assert.equal(sources[0].readyState, 1);
  assert.deepEqual(writes, []);
});

test('phone views: closing from a conversation returns to the workspace root even if the feed removed the tab first', async (t) => {
  const writes = [];
  let finish;
  const closing = new Promise((resolve) => { finish = resolve; });
  const { root, appEl, sources, go, follow } = await phoneViews(t, 'en-CA-x-close-workspace', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    writes.push([path, options.method, JSON.parse(options.body)]);
    return closing;
  });
  const machines = sessionMachines();
  sources[0].fire('machines', machines);
  go('#/spaces');
  await follow(workspaceLinks(root)[0]);
  const workspace = location.hash;
  await follow(linkByHref(root, '#/s/m/b'));
  await buttonNamed(root, 'Details: machine, folder, model').click();
  await buttonNamed(appEl, 'Close this session…').click();
  assert.deepEqual(writes, []);
  const confirmed = buttonNamed(appEl, 'Close session').click();
  assert.deepEqual(writes, [['api/close', 'POST', { machine: 'm', session: 'b' }]]);
  sources[0].fire('machines', [{ ...machines[0], sessions: [machines[0].sessions[0]], sessionsKnown: true }, machines[1]]);
  assert.equal(location.hash, '#/s/m/b', 'stay in the conversation until the close is acknowledged');
  finish(answer({ ok: true }));
  await confirmed;
  assert.equal(location.hash, workspace);
  go(location.hash);
  assert.deepEqual(agentNames(root), ['Approve design']);
  assert.equal(currentAgent(root), undefined);
  assert.equal(sources.length, 2);
  assert.equal(sources[1].readyState, EventSource.CLOSED);
});

test('phone views: workspace and session names are rendered as text, not markup', async (t) => {
  const { root, sources, follow } = await phoneViews(t, 'en-GB');
  const folder = '<mark data-space="demo">';
  const title = '<em data-session="demo">Draft</em>';
  sources[0].fire('machines', [studio([{ id: 'demo', cwd: `/work/${folder}`, title, state: 'idle' }])]);
  const href = '#/s/m/demo';
  const row = linkByHref(root, href);
  assert.equal(ofClass(row, 'ct')[0].textContent, title);
  assert.match(row.textContent, /<em data-session="demo">Draft<\/em>/);
  assert.equal(byTag(row, 'MARK').length + byTag(row, 'EM').length, 0);
  await follow(linkByHref(root, '#/spaces'));
  const [space] = workspaceLinks(root);
  assert.equal(byTag(space, 'STRONG')[0].textContent, folder);
  assert.equal(byTag(space, 'MARK').length, 0);
  assert.deepEqual(sessionLinks(root), []);
  await follow(space);
  assert.equal(byTag(root, 'H1')[0].textContent, folder);
  assert.deepEqual(agentNames(root), [title]);
  assert.equal(byTag(root, 'EM').length, 0);
});

test('phone views: Inbox searches folders and titles, keeps state groups, and opens the encoded session', async (t) => {
  const { root, sources, go } = await phoneViews(t, 'en');
  const machines = sessionMachines();
  sources[0].fire('machines', machines);
  assert.deepEqual(heads(root), [['Needs you', '1'], ['Error', '1'], ['Offline', '1'], ['Open', '1']]);
  const openButton = () => byTag(root, 'BUTTON').find((el) => el.getAttribute('aria-controls') === 'group-open');
  const openList = () => byTag(root, 'UL').find((el) => el.getAttribute('id') === 'group-open');
  assert.equal(openList().hidden, false);
  await openButton().click();
  assert.equal(openButton().getAttribute('aria-expanded'), 'false');
  assert.equal(openList().hidden, true);
  await searchSessions(root, '  /work/SHOP  ');
  assert.equal(openList().hidden, false);
  assert.deepEqual(heads(root), [['Needs you', '1'], ['Offline', '1'], ['Open', '1']]);
  const remote = '#/s/ssh%3A%2F%2Fvps/gone%20%2F%3F';
  assert.deepEqual(sessionLinks(root), ['#/s/m/a', remote, '#/s/m/b']);
  await searchSessions(root, 'TRACK orders');
  assert.deepEqual(heads(root), [['Open', '1']]);
  assert.deepEqual(sessionLinks(root), ['#/s/m/b']);
  await searchSessions(root, 'no match');
  assert.deepEqual(sessionLinks(root), []);
  assert.equal(byTag(root, 'P').map(textOf).find((text) => text.startsWith('No matches')), 'No matches. Clear the search to see all sessions.');
  await searchSessions(root, '');
  assert.deepEqual(heads(root), [['Needs you', '1'], ['Error', '1'], ['Offline', '1'], ['Open', '1']]);
  assert.deepEqual(sessionLinks(root), ['#/s/m/a', '#/s/m/c', remote, '#/s/m/b']);
  assert.equal(openList().hidden, true, 'clearing search restores the folded Open group');
  go(linkByHref(root, '#/s/m/a').getAttribute('href'));
  assert.equal(sources.at(-1).url, 'api/session?machine=m&session=a');
});

test('phone views: Spaces groups by exact folder and machine, and searches within its machine filter', async (t) => {
  const { root, sources, go, follow } = await phoneViews(t, 'en-US');
  sources[0].fire('machines', sessionMachines());
  go('#/spaces');
  const folders = () => workspaceLinks(root).map((row) => [
    byTag(row, 'STRONG')[0].textContent, ofClass(row, 'space-path')[0]?.textContent,
    ofClass(row, 'space-count')[0]?.getAttribute('aria-label'),
  ]);
  const remote = '#/s/ssh%3A%2F%2Fvps/gone%20%2F%3F';
  const allFolders = [
    ['shop', '/work/shop', '2 sessions'],
    ['shop', '/other/shop', '1 session'],
    ['shop', undefined, '1 session'],
  ];
  assert.deepEqual(folders(), allFolders);
  assert.deepEqual(sessionLinks(root), []);
  await searchSessions(root, 'FIX receipt');
  assert.deepEqual(folders(), [['shop', undefined, '1 session']]);
  await searchSessions(root, 'shop');
  assert.deepEqual(folders(), allFolders);
  await searchSessions(root, 'absent');
  assert.deepEqual(folders(), []);
  assert.equal(byTag(root, 'P').map(textOf).find((text) => text.startsWith('No matches')), 'No matches. Clear the search to see all spaces.');
  await searchSessions(root, '');
  await buttonNamed(root, 'vps · Offline').click();
  assert.deepEqual(folders(), [allFolders[2]]);
  const checkGlobalBadge = () => {
    const tab = linkByHref(root, '#/');
    const [badge] = ofClass(tab, 'ct');
    assert.equal(badge.hidden, false, 'machine selection does not hide the global Inbox badge');
    assert.equal(badge.textContent, '1');
    assert.equal(tab.getAttribute('aria-label'), 'Inbox, 1 needs you');
  };
  checkGlobalBadge();
  go(linkByHref(root, '#/').getAttribute('href'));
  assert.equal(buttonNamed(root, 'vps · Offline').getAttribute('aria-pressed'), 'true');
  assert.deepEqual(sessionLinks(root), [remote]);
  checkGlobalBadge();
  go(linkByHref(root, '#/spaces').getAttribute('href'));
  assert.deepEqual(folders(), [allFolders[2]]);
  await buttonNamed(root, 'All').click();
  assert.deepEqual(folders(), allFolders);
  await follow(workspaceLinks(root).at(-1));
  assert.deepEqual(agentNames(root), ['Remote inventory']);
  const row = agentRow(root, 'Remote inventory');
  assert.deepEqual(ofClass(row, 'st').map(textOf), ['Offline']);
  assert.equal(ofClass(row, 'spin').length, 0);
  assert.equal(buttonNamed(root, 'Add agent').disabled, true);
  assert.ok(linkByHref(root, '#/s/ssh%3A%2F%2Fvps/gone%20%2F%3F'));
  assert.equal(sources.length, 1);
});

const spaceRows = (root) => ofClass(root, 'space-row').map((row) => ({
  name: byTag(row, 'STRONG')[0]?.textContent,
  path: ofClass(row, 'space-path')[0]?.textContent,
  initial: ofClass(row, 'project-icon')[0]?.textContent,
  color: ofClass(row, 'project-icon')[0]?.getAttribute('data-color'),
  count: ofClass(row, 'space-count')[0]?.textContent,
}));
const summaryOf = (root) => textOf(ofClass(root, 'session-summary')[0]);
const nextTurn = () => new Promise(setImmediate);

test('Spaces reads the saved host catalog, keeps its order and aliases, and filters exact working directories', async (t) => {
  const colors = ['accent', 'info', 'teal', 'success', 'champagne', 'warning', 'danger', 'purple'];
  const saved = colors.map((color, i) => ({ root: `/fixture/${i}`, name: `Demo ${i}`, color }));
  saved[1].name = '<em>Sample</em>';
  const requests = [];
  const { root, sources, go } = await phoneViews(t, 'en-AU', async (path, request) => {
    requests.push([path, request?.method ?? 'GET']);
    return answer({ workspaces: saved });
  });
  assert.deepEqual(requests, [], 'Inbox does not read the catalog');
  go('#/spaces');
  await nextTurn();
  assert.deepEqual(requests, [['api/workspaces', 'GET']]);
  assert.deepEqual(spaceRows(root).map(({ name, color, count }) => [name, color, count]),
    saved.map(({ name, color }) => [name, color, '—']), 'rows are visible before sessions are known, without claiming zero');
  assert.equal(byTag(root, 'EM').length, 0, 'an alias is text');

  const local = studio([{ id: 'exact', cwd: '/fixture/1', title: 'Run report', state: 'waiting' },
    { id: 'nested', cwd: '/fixture/1/tool', title: 'Update fixture', state: 'idle' }], { sessionsKnown: true });
  const remote = { ...studio([{ id: 'remote', cwd: '/fixture/1', title: 'Read report', state: 'idle' }]),
    id: 'remote', host: 'true', name: 'Remote' };
  for (const readiness of [undefined, false, true]) {
    sources[0].fire('machines', [{ ...local, sessionsKnown: readiness, sessions: [] }]);
    assert.ok(spaceRows(root).every(({ count }) => count === (readiness ? '0' : '—')));
    assert.equal(summaryOf(root), readiness ? '8 spaces · 0 sessions' : '8 spaces');
  }
  sources[0].fire('machines', [{ ...local, sessionsKnown: undefined }, remote]);
  assert.equal(spaceRows(root)[0].count, '0', 'a nonempty live list establishes the count on older feeds');
  sources[0].fire('machines', [local, remote]);
  assert.deepEqual(requests, [['api/workspaces', 'GET']], 'stream updates do not read the catalog again');
  const rows = spaceRows(root);
  assert.deepEqual(rows.map(({ name }) => name), [...saved.map(({ name }) => name), 'tool', '1']);
  assert.deepEqual(rows.map(({ count }) => count), ['0', '1', '0', '0', '0', '0', '0', '0', '1', '1']);
  assert.deepEqual(rows.slice(0, 8).map(({ color }) => color), colors);
  assert.equal(rows[0].initial, 'D');
  assert.ok(rows.every(({ path }) => path === undefined), 'unique labels do not need full paths');
  assert.deepEqual(sessionLinks(root), [], 'Spaces contains no inline agents');
  assert.equal(summaryOf(root), '10 spaces · 3 sessions');
  await searchSessions(root, 'demo 0');
  assert.deepEqual(spaceRows(root).map(({ name, count }) => [name, count]), [['Demo 0', '0']]);
  assert.equal(summaryOf(root), '1 space · 0 sessions');
  await searchSessions(root, 'UPDATE fixture');
  assert.deepEqual(spaceRows(root).map(({ name }) => name), ['tool']);
  assert.equal(summaryOf(root), '1 space · 1 session');
  await searchSessions(root, 'sample');
  assert.deepEqual(spaceRows(root).map(({ name }) => name), ['<em>Sample</em>']);
  await buttonNamed(root, 'Remote').click();
  assert.deepEqual(spaceRows(root), []);
  assert.equal(summaryOf(root), '0 spaces · 0 sessions');
  assert.equal(linkByHref(root, '#/').getAttribute('aria-label'), 'Inbox, 1 needs you');
  await searchSessions(root, '');
  assert.deepEqual(spaceRows(root).map(({ name }) => name), ['1']);
  await buttonNamed(root, 'studio').click();
  assert.deepEqual(spaceRows(root).map(({ name }) => name), [...saved.map(({ name }) => name), 'tool']);
  assert.equal(summaryOf(root), '9 spaces · 2 sessions');
  sources[0].fire('machines', [{ ...local, status: 'unreachable', sessions: [] }, remote]);
  assert.ok(spaceRows(root).every(({ count }) => count === '—'), 'the last snapshot cannot establish a live zero');
});

test('same-root aliases open their exact host agents inline, and the index totals them once', async (t) => {
  const sharedRoot = '/fixture/shared';
  const saved = [
    { root: sharedRoot, name: 'Red team', color: 'danger' },
    { root: '/fixture/other', name: 'Other', color: 'info' },
    { root: sharedRoot, name: 'Blue team', color: 'teal' },
  ];
  const writes = [];
  const { root, sources, go, follow } = await phoneViews(t, 'en-NZ', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: saved });
    assert.equal(path, 'api/open');
    writes.push([options.method, JSON.parse(options.body)]);
    return answer({ session: 'added' });
  });
  const host = (sessions) => studio(sessions, { sessionsKnown: true });
  const local = { id: 'live', cwd: sharedRoot, title: 'Draft memo', state: 'idle' };
  const nested = { ...local, id: 'nested', cwd: sharedRoot + '/nested', title: 'Nested agent' };
  const remote = studio([{ ...local, title: 'Remote agent' }], { id: 'ssh://vps', host: false, name: 'Remote' });
  sources[0].fire('machines', [host([local, nested]), remote]);
  go('#/spaces');
  await nextTurn();

  const rows = () => spaceRows(root).map(({ name, color, count }) => [name, color, count]);
  const red = ['Red team', 'danger', '1'];
  const blue = ['Blue team', 'teal', '1'];
  const other = ['Other', 'info', '0'];
  assert.deepEqual(rows(), [red, other, blue, ['nested', null, '1'], ['shared', null, '1']]);
  assert.deepEqual(spaceRows(root).slice(0, 3).map(({ path }) => path), [sharedRoot, undefined, sharedRoot]);
  assert.equal(summaryOf(root), '5 spaces · 3 sessions');
  assert.deepEqual(sessionLinks(root), []);
  assert.equal(ofClass(workspaceLink(root, 'Blue team'), 'space-count')[0].getAttribute('aria-label'), '1 session in this folder');

  for (const [search, visible, summary] of [
    ['Red team', [red], '1 space · 1 session'],
    ['Blue team', [blue], '1 space · 1 session'],
    ['Draft memo', [red, blue], '2 spaces · 1 session'],
  ]) {
    await searchSessions(root, search);
    assert.deepEqual(rows(), visible);
    assert.equal(summaryOf(root), summary);
  }
  for (const name of ['Red team', 'Blue team']) {
    await follow(workspaceLink(root, name));
    await nextTurn();
    assert.equal(textOf(byTag(root, 'H1')[0]), name);
    assert.deepEqual(agentNames(root), ['Draft memo']);
    assert.deepEqual(sessionLinks(root), ['#/s/m/live']);
    assert.ok(!buttonNamed(root, 'Add agent').disabled);
    await follow(linkByHref(root, '#/s/m/live'));
    await follow(ofClass(root, 'back')[0]);
    await nextTurn();
    assert.equal(textOf(byTag(root, 'H1')[0]), name);
    await follow(ofClass(root, 'back')[0]);
    await nextTurn();
  }
  await follow(workspaceLink(root, 'Blue team'));
  await nextTurn();
  await chooseWorkspaceAgent(root);
  assert.deepEqual(writes, [['POST', { machine: 'm', cwd: sharedRoot }]]);
  assert.deepEqual(sessionLinks(root).sort(), ['#/s/m/added', '#/s/m/live']);
  sources[0].fire('machines', [host([local, { ...local, id: 'added', title: 'Added agent' }])]);
  go('#/spaces');
  await nextTurn();
  sources[0].fire('machines', [host([])]);
  assert.deepEqual(rows(), [[red[0], red[1], '0'], other, [blue[0], blue[1], '0']]);
  assert.equal(summaryOf(root), '3 spaces · 0 sessions');
  await follow(workspaceLink(root, 'Red team'));
  await nextTurn();
  assert.match(root.textContent, /No agents yet/);
  assert.ok(!buttonNamed(root, 'Add agent').disabled);
});

test('a workspace saved through a symlink counts, lists and keeps the sessions of its real folder', async (t) => {
  const saved = [
    { root: '/link/shop', cwd: '/real/shop', name: 'Shop', color: 'teal' },
    { root: '/real/shop', name: 'Same folder', color: 'info' },
  ];
  const writes = [];
  const { root, sources, go, follow } = await phoneViews(t, 'en-x-symlink', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: saved });
    assert.equal(path, 'api/open');
    writes.push(JSON.parse(options.body));
    return answer({ session: 'added' });
  });
  const live = { id: 'live', cwd: '/real/shop', title: 'Draft memo', state: 'idle' };
  const host = (sessions) => studio(sessions, { sessionsKnown: true });
  sources[0].fire('machines', [host([live])]);
  go('#/spaces');
  await nextTurn();
  assert.deepEqual(spaceRows(root).map(({ name, path, count }) => [name, path, count]),
    [['Shop', '/link/shop', '1'], ['Same folder', '/real/shop', '1']]);
  assert.equal(summaryOf(root), '2 spaces · 1 session');
  await follow(workspaceLink(root, 'Shop'));
  await nextTurn();
  assert.deepEqual(agentNames(root), ['Draft memo']);
  await agentActions(root, 'Draft memo').click();
  assert.equal(workspaceItem(root, 'Stop agent…').getAttribute('aria-disabled'), null);
  await workspaceMenu(root).fire('keydown', { key: 'Escape' });
  await chooseWorkspaceAgent(root);
  assert.deepEqual(writes, [{ machine: 'm', cwd: '/link/shop' }]);
  await nextTurn();
  assert.equal(agentLinks(root).length, 2);
  sources[0].fire('machines', [host([live, { ...live, id: 'added', title: 'Added agent' }])]);
  assert.deepEqual(agentNames(root).sort(), ['Added agent', 'Draft memo']);
});

test('Spaces keeps sessions while the saved catalog is pending or incomplete and never displays server error details', async (t) => {
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  const responses = [pending, answer({ error: 'private detail' }, 503), answer({ workspaces: 'private detail' })];
  const { root, sources, go } = await phoneViews(t, 'es-ES', () => responses.shift());
  sources[0].fire('machines', sessionMachines());
  go('#/spaces');
  assert.ok(byTag(root, 'P').some((p) => textOf(p) === 'Cargando los espacios guardados…'));
  assert.deepEqual(spaceRows(root).map(({ count }) => count).filter((count) => count !== '—'), ['2', '1', '1']);
  assert.deepEqual(sessionLinks(root), []);
  finish(answer({ workspaces: [{ root: '/fixture/empty', name: 'Example', color: 'teal' },
    null, { root: '/fixture/invalid', name: 'private detail', color: 'transparent' }] }));
  await nextTurn();
  assert.ok(byTag(root, 'P').some((p) => textOf(p) === 'No se pudieron cargar todos los espacios guardados. Se muestran los espacios y las sesiones disponibles.'));
  assert.equal(spaceRows(root)[0].name, 'Example');
  assert.doesNotMatch(root.textContent, /private detail/);
  assert.deepEqual(spaceRows(root).map(({ count }) => count), ['0', '2', '1', '1']);
  assert.deepEqual(sessionLinks(root), []);
  await buttonNamed(root, 'vps · Sin conexión').click();
  assert.doesNotMatch(root.textContent, /espacios guardados/);
  for (let i = 0; i < 2; i++) {
    go('#/');
    await buttonNamed(root, 'Todas').click();
    go('#/spaces');
    await nextTurn();
    assert.ok(byTag(root, 'P').some((p) => textOf(p) === 'No se pudieron cargar los espacios guardados. Se muestran los espacios de las sesiones disponibles.'));
    assert.doesNotMatch(root.textContent, /private detail|Example/);
    assert.deepEqual(spaceRows(root).map(({ count }) => count).filter((count) => count !== '—'), ['2', '1', '1']);
    assert.deepEqual(sessionLinks(root), []);
  }
});

const workspaceMenu = (root) => all(root).find((el) => el.getAttribute?.('role') === 'menu');
const workspaceItem = (root, name) => buttonNamed(workspaceMenu(root) || root, name);

async function chooseWorkspaceAgent(root) {
  await buttonNamed(root, 'Add agent').click();
  await workspaceItem(root, 'Agent').click();
}

const workspaceCreationDialog = (appEl) => all(appEl).find((node) => node.getAttribute?.('role') === 'dialog');
const workspaceCreationError = (dialog) => byTag(dialog, 'P').find((p) => p.getAttribute('role') === 'alert')?.textContent;

test('Spaces creates by name once and opens the confirmed workspace before the catalog catches up', async (t) => {
  const writes = [];
  const existing = { name: 'Existing Space', root: '/fixture/existing', color: 'teal' };
  const selected = { name: 'Actual / workspace', root: '/fixture/focused cwd' };
  let finish, finishCatalog;
  let catalogReads = 0;
  const pending = new Promise((resolve) => { finish = resolve; });
  const pendingCatalog = new Promise((resolve) => { finishCatalog = resolve; });
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-create-name', (path, options) => {
    if (path === 'api/workspaces') return catalogReads++ ? pendingCatalog : answer({ workspaces: [existing] });
    assert.equal(path, 'api/workspaces/create');
    writes.push([path, options.method, JSON.parse(options.body)]);
    return pending;
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  assert.equal(buttonNamed(root, 'New workspace'), undefined);
  go('#/spaces');
  await nextTurn();
  const space = buttonNamed(root, 'New workspace');
  assert.ok(space, 'Spaces offers New workspace');
  assert.equal(space.disabled, false);
  assert.equal(space.getAttribute('aria-haspopup'), 'dialog');
  space.focus();
  await space.click();
  const dialog = workspaceCreationDialog(appEl);
  assert.equal(dialog.getAttribute('aria-label'), 'New workspace');
  const [field] = byTag(dialog, 'INPUT');
  assert.equal(field.getAttribute('aria-label'), 'Workspace name');
  assert.equal(document.activeElement, field);
  const [form] = byTag(dialog, 'FORM');
  const create = buttonNamed(dialog, 'Create workspace');
  for (const value of ['  ', '  eXISTING SPACE  ']) {
    field.value = value;
    await field.fire('input');
    assert.equal(create.disabled, true);
    await form.fire('submit');
    assert.deepEqual(writes, []);
    assert.equal(location.hash, '#/spaces');
  }
  assert.equal(workspaceCreationError(dialog), 'That workspace name is already in use.');
  field.value = '  Requested name  ';
  await field.fire('input');
  assert.equal(create.disabled, false);
  const submitting = form.fire('submit');
  assert.deepEqual(writes, [['api/workspaces/create', 'POST', { name: 'Requested name' }]]);
  await form.fire('submit');
  assert.equal(writes.length, 1);
  assert.equal(location.hash, '#/spaces');
  finish(answer(selected));
  await submitting;
  await nextTurn();
  assert.equal(workspaceCreationDialog(appEl), undefined);
  assert.deepEqual(routeParts(location.hash), ['spaces', 'saved', selected.name, `@${selected.root}`]);
  assert.equal(textOf(byTag(root, 'H1')[0]), selected.name);
  assert.match(root.textContent, /No agents yet/);
  assert.equal(buttonNamed(root, 'Add agent').disabled, false);
  await buttonNamed(root, 'Add agent').click();
  assert.equal(buttonNamed(workspaceMenu(root), 'New workspace'), undefined);
  assert.equal(sources.length, 1, 'creation does not subscribe to or start a session');
  finishCatalog(answer({ workspaces: [existing] }));
  await nextTurn();
  assert.equal(buttonNamed(root, 'Add agent').hidden, true, 'a complete catalog can confirm removal');
  assert.match(root.textContent, /This workspace is unavailable/);
  assert.equal(writes.length, 1);
});

test('an abandoned workspace creation acknowledgement cannot open an agent on return to the old URL', async (t) => {
  const selected = { name: 'Created', root: '/fixture/created' };
  const writes = [];
  let catalogReads = 0;
  let finishInitial;
  const initialCatalog = new Promise((resolve) => { finishInitial = resolve; });
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-create-return-removed', (path, options) => {
    if (path === 'api/workspaces') {
      switch (++catalogReads) {
        case 1: return answer({ workspaces: [] });
        case 2: return initialCatalog;
        default: return answer({ workspaces: [{ ...selected, name: 'Renamed', color: 'teal' }] });
      }
    }
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer(path === 'api/workspaces/create' ? selected : { session: 'unexpected' });
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  await buttonNamed(root, 'New workspace').click();
  byTag(appEl, 'INPUT')[0].value = selected.name;
  await byTag(appEl, 'FORM')[0].fire('submit');
  const oldUrl = location.hash;
  assert.deepEqual(routeParts(oldUrl), ['spaces', 'saved', selected.name, `@${selected.root}`]);
  assert.equal(buttonNamed(root, 'Add agent').disabled, false);
  go('#/');
  go(oldUrl);
  const addHiddenBeforeCatalog = buttonNamed(root, 'Add agent').hidden;
  await nextTurn();
  finishInitial(answer({ workspaces: [{ ...selected, color: 'teal' }] }));
  await nextTurn();
  const add = buttonNamed(root, 'Add agent');
  if (!add.hidden && !add.disabled) await chooseWorkspaceAgent(root);
  assert.deepEqual(writes, [['api/workspaces/create', 'POST', { name: selected.name }]]);
  assert.equal(addHiddenBeforeCatalog, true, 'returning cannot reuse the acknowledgement while the catalog loads');
  assert.equal(add.hidden, true);
  assert.match(root.textContent, /This workspace is unavailable/);
  assert.equal(location.hash, oldUrl);
  assert.equal(sources.length, 1);
});

test('Espacios browses only host folders and opens the actual existing alias without starting an agent', async (t) => {
  const writes = [];
  const browses = [];
  const selected = { name: 'Primer alias', root: '/canonical/project' };
  let unavailable = true;
  const { root, appEl, sources, go } = await phoneViews(t, 'es-ES-x-create-folder', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [{ ...selected, color: 'info' }] });
    if (path.startsWith('api/browse?')) {
      const query = new URLSearchParams(path.split('?')[1]);
      browses.push([...query]);
      if (['', '/host'].includes(query.get('path'))) return answer({ path: '/host', entries: [{ name: 'project', dir: true }, { name: 'file.md', dir: false }] });
      if (unavailable) return answer({ error: 'private detail' }, 404);
      return answer({ path: '/host/project', entries: [] });
    }
    assert.equal(path, 'api/workspaces/create');
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer(selected);
  });
  const machines = [studio([], { sessionsKnown: true }), studio([], { id: 'remote', name: 'Remote', host: false })];
  sources[0].fire('machines', machines);
  go('#/spaces');
  await nextTurn();
  await buttonNamed(root, 'Remote').click();
  const opener = buttonNamed(root, 'Nuevo espacio');
  assert.ok(opener, 'Espacios ofrece Nuevo espacio');
  opener.focus();
  await opener.click();
  const dialog = workspaceCreationDialog(appEl);
  const browse = buttonNamed(dialog, 'Explorar carpetas del equipo anfitrión');
  await browse.click();
  assert.match(dialog.textContent, /\/host/);
  assert.equal(buttonNamed(dialog, 'file.md'), undefined);
  assert.equal(browses.length, 1);
  assert.deepEqual(writes, []);
  await buttonNamed(dialog, 'project').click();
  assert.match(dialog.textContent, /No se pudo leer la carpeta\./);
  assert.doesNotMatch(dialog.textContent, /private detail/);
  const choose = () => buttonNamed(dialog, 'Usar esta carpeta');
  assert.equal(choose().disabled, true);
  await choose().click();
  assert.deepEqual(writes, []);
  unavailable = false;
  await buttonNamed(dialog, 'Reintentar').click();
  assert.equal(choose().disabled, false);
  await buttonNamed(dialog, 'Subir').click();
  await buttonNamed(dialog, 'project').click();
  sources[0].fire('error');
  assert.equal(choose().disabled, true);
  sources[0].fire('machines', machines);
  assert.equal(choose().disabled, true, 'reconnection alone does not revalidate a folder');
  await choose().click();
  assert.deepEqual(writes, []);
  await buttonNamed(dialog, 'Reintentar').click();
  await choose().click();
  assert.deepEqual(browses, ['', '/host/project', '/host/project', '/host', '/host/project', '/host/project']
    .map((path) => [['machine', 'm'], ['path', path]]));
  assert.deepEqual(writes, [['api/workspaces/create', 'POST', { root: '/host/project' }]]);
  assert.deepEqual(routeParts(location.hash), ['spaces', 'saved', selected.name, `@${selected.root}`]);
  assert.equal(textOf(byTag(root, 'H1')[0]), selected.name);
  assert.equal(sources.length, 1);
});

test('without the desktop app New workspace goes straight to the host folders and says what the server refused', async (t) => {
  const writes = [];
  const outcomes = [answer({ error: 'private detail' }, 400), answer({ error: OWN_CATALOG_FAILED }, 503),
    answer({ name: 'project', root: '/host/project' })];
  let finishCatalog;
  const pendingCatalog = new Promise((resolve) => { finishCatalog = resolve; });
  let reads = 0;
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-create-headless', (path, options) => {
    if (path === 'api/workspaces') return reads++ ? pendingCatalog : answer({ owner: 'server', workspaces: [] });
    if (path.startsWith('api/browse?')) return answer({ path: '/host/project', entries: [] });
    writes.push([path, JSON.parse(options.body)]);
    return outcomes.shift();
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  await buttonNamed(root, 'New workspace').click();
  await nextTurn();
  const dialog = workspaceCreationDialog(appEl);
  assert.deepEqual(byTag(dialog, 'INPUT'), [], 'a name alone cannot be saved there');
  assert.ok(!buttonNamed(dialog, 'Back to workspace name') || buttonNamed(dialog, 'Back to workspace name').hidden);
  assert.match(dialog.textContent, /\/host\/project/);
  assert.equal(document.activeElement.textContent, 'Folders on studio');
  const choose = buttonNamed(dialog, 'Use this folder');
  for (const message of ['The host couldn’t use that folder.', 'The host couldn’t save its workspaces.']) {
    await choose.click();
    assert.equal(workspaceCreationError(dialog), message);
  }
  await choose.click();
  assert.deepEqual(writes, Array.from({ length: 3 }, () => ['api/workspaces/create', { root: '/host/project' }]));
  assert.deepEqual(routeParts(location.hash), ['spaces', 'saved', 'project', '@/host/project']);
  finishCatalog(answer({ owner: 'server', workspaces: [] }));
  await nextTurn();
});

// What the server answers when its own workspaces can't be read or saved.
const OWN_CATALOG_FAILED = 'the server keeps the workspaces here and could not read or save them';

test('a host without the desktop app whose workspaces cannot be read is not told to check Desktop', async (t) => {
  const failed = () => answer({ error: OWN_CATALOG_FAILED }, 503);
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  let reads = 0;
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-own-unreadable', (path) => {
    if (path === 'api/workspaces') return reads++ ? pending : failed();
    if (path.startsWith('api/browse?')) return answer({ path: '/host/project', entries: [] });
    return failed();
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  for (const catalogRead of [true, false]) {
    go('#/spaces');
    await nextTurn();
    await buttonNamed(root, 'New workspace').click();
    await nextTurn();
    const dialog = workspaceCreationDialog(appEl);
    assert.equal(byTag(dialog, 'INPUT').length, catalogRead ? 0 : 1, 'a failed read still says who keeps the workspaces');
    if (!catalogRead) await buttonNamed(dialog, 'Browse host folders').click();
    await nextTurn();
    await buttonNamed(dialog, 'Use this folder').click();
    assert.equal(workspaceCreationError(dialog), 'The host couldn’t save its workspaces.');
    go('#/');
  }
  finish(failed());
  await nextTurn();
});

test('a catalog that arrives with the sheet open moves it to the host folders', async (t) => {
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-create-late-owner', (path) =>
    path === 'api/workspaces' ? pending : answer({ path: '/host', entries: [] }));
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await buttonNamed(root, 'New workspace').click();
  const dialog = workspaceCreationDialog(appEl);
  assert.equal(byTag(dialog, 'INPUT').length, 1);
  finish(answer({ owner: 'server', workspaces: [] }));
  await nextTurn();
  await nextTurn();
  assert.deepEqual(byTag(dialog, 'INPUT'), []);
  assert.equal(buttonNamed(dialog, 'Use this folder').disabled, false);
});

test('Spaces refuses offline and stale actions and distinguishes rejected from uncertain creation', async (t) => {
  const calls = [];
  const outcomes = [
    answer({ error: 'private detail' }, 400), answer({ error: 'private detail' }, 409),
    answer({ error: 'private detail' }, 503), answer({ error: 'private detail' }, 504),
  ];
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-create-failures', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    calls.push([path, options.method, JSON.parse(options.body)]);
    return outcomes.shift() ?? assert.fail('the uncertain create is not retried');
  });
  const [feed] = sources;
  const online = studio([], { sessionsKnown: true });
  const opener = () => buttonNamed(root, 'New workspace');
  go('#/spaces');
  await nextTurn();
  assert.ok(opener(), 'Spaces offers its action even while disconnected');
  assert.equal(opener().disabled, true);
  feed.fire('machines', [studio([], { id: 'other', host: false })]);
  assert.equal(opener().disabled, true, 'no fallback to a connected remote machine');
  feed.fire('machines', [online]);
  opener().focus();
  await opener().click();
  const first = workspaceCreationDialog(appEl);
  assert.equal(first.getAttribute('aria-modal'), 'true');
  await document.fire('keydown', { key: 'Escape' });
  assert.equal(workspaceCreationDialog(appEl), undefined);
  assert.equal(document.activeElement, opener());
  await opener().click();
  const dialog = workspaceCreationDialog(appEl);
  const [field] = byTag(dialog, 'INPUT');
  const [form] = byTag(dialog, 'FORM');
  field.value = 'Keep my draft';
  await field.fire('input');
  feed.fire('error');
  assert.equal(opener().disabled, true);
  assert.equal(buttonNamed(dialog, 'Create workspace').disabled, true);
  await form.fire('submit');
  assert.deepEqual(calls, []);
  assert.equal(location.hash, '#/spaces');
  feed.fire('open');
  assert.equal(buttonNamed(dialog, 'Create workspace').disabled, true, 'reconnecting isn’t a fresh host listing');
  feed.fire('machines', [online]);
  for (const message of [
    'Desktop couldn’t use that workspace name or folder.',
    'That name is already in use, or the focused folder isn’t available on the host. Try a different name or browse host folders.',
    'Workspace creation is unavailable. Check that a compatible Desktop app is running on the host.',
    'Workspace creation couldn’t be confirmed. Check Spaces or Desktop before trying again.',
  ]) {
    await form.fire('submit');
    assert.equal(workspaceCreationError(dialog), message);
    assert.equal(field.value, 'Keep my draft');
    assert.equal(location.hash, '#/spaces');
    assert.deepEqual(workspaceLinks(root), []);
    assert.doesNotMatch(appEl.textContent, /private detail/);
  }
  await form.fire('submit');
  assert.deepEqual(calls, Array.from({ length: 4 }, () =>
    ['api/workspaces/create', 'POST', { name: 'Keep my draft' }]));
  assert.equal(buttonNamed(dialog, 'Create workspace').disabled, true);
  await document.fire('keydown', { key: 'Escape' });
  assert.equal(opener().disabled, true);
  assert.match(root.textContent, /Workspace creation couldn’t be confirmed/);
  go('#/');
  go('#/spaces');
  await nextTurn();
  assert.equal(opener().disabled, true);
  assert.match(root.textContent, /Workspace creation couldn’t be confirmed/);
  assert.equal(sources.length, 1);
});

test('Spaces does not navigate or retry on a malformed acknowledgement or lost create reply', async (t) => {
  for (const [kind, reply] of [
    ['malformed', () => answer({ ok: true, name: 'No root' })],
    ['lost', () => { throw new Error('private detail'); }],
  ]) {
    await t.test(kind, async (t) => {
      const writes = [];
      const { root, appEl, sources, go } = await phoneViews(t, `en-x-create-${kind}`, (path, options) => {
        if (path === 'api/workspaces') return answer({ workspaces: [] });
        writes.push([path, options.method, JSON.parse(options.body)]);
        return reply();
      });
      sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
      go('#/spaces');
      await nextTurn();
      await buttonNamed(root, 'New workspace').click();
      const dialog = workspaceCreationDialog(appEl);
      const [field] = byTag(dialog, 'INPUT');
      field.value = 'Draft';
      await field.fire('input');
      const [form] = byTag(dialog, 'FORM');
      await form.fire('submit');
      assert.equal(workspaceCreationError(dialog), 'Workspace creation couldn’t be confirmed. Check Spaces or Desktop before trying again.');
      assert.equal(location.hash, '#/spaces');
      assert.deepEqual(workspaceLinks(root), []);
      assert.equal(buttonNamed(dialog, 'Create workspace').disabled, true);
      await form.fire('submit');
      assert.deepEqual(writes, [['api/workspaces/create', 'POST', { name: 'Draft' }]]);
      assert.doesNotMatch(appEl.textContent, /private detail/);
      assert.equal(sources.length, 1);
    });
  }
});

test('an empty saved workspace adds a provisional agent in its exact root and focuses its row', async (t) => {
  const writes = [];
  const saved = [{ name: 'JefCom', root: '/JefCom / ci', color: 'teal' }];
  const { root, sources, go, follow } = await phoneViews(t, 'en-IE', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: saved });
    writes.push([path, options.method, JSON.parse(options.body)]);
    assert.equal(path, 'api/open');
    return answer({ session: 'new / agent' });
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  assert.equal(spaceRows(root)[0].count, '0');
  await follow(workspaceLink(root, 'JefCom'));
  await nextTurn();
  assert.equal(textOf(byTag(root, 'H1')[0]), 'JefCom');
  assert.equal(sources.length, 1);
  assert.match(root.textContent, /No agents yet/);
  assert.doesNotMatch(root.textContent, /terminal/i);
  await chooseWorkspaceAgent(root);
  assert.deepEqual(writes, [['api/open', 'POST', { machine: 'm', cwd: saved[0].root }]]);
  assert.ok(linkByHref(root, '#/s/m/new%20%2F%20agent'));
  assert.equal(sources.length, 1);
  assert.equal(currentAgent(root), linkByHref(root, '#/s/m/new%20%2F%20agent'));
  assert.equal(document.activeElement, currentAgent(root));
  assert.match(textOf(currentAgent(root)), /Waiting for the machine/);
  sources[0].fire('machines', [studio([
    { id: 'new / agent', cwd: saved[0].root, title: 'New agent', state: 'idle' },
    { id: 'other', cwd: saved[0].root, title: 'Other agent', state: 'idle' },
  ], { sessionsKnown: true })]);
  assert.equal(sources.length, 1, 'the catalog update does not open a subscription');
  assert.equal(currentAgent(root), linkByHref(root, '#/s/m/new%20%2F%20agent'));
  assert.doesNotMatch(root.textContent, /Waiting for the machine/);
  assert.ok(buttonNamed(root, 'Add agent'));
});

test('two agents opened before the next machine list both remain openable until acknowledged', async (t) => {
  const saved = { name: 'JefCom', root: '/fixture/jefcom', color: 'teal' };
  const writes = [];
  const { root, sources, go, follow } = await phoneViews(t, 'en-IE-x-two-open', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [saved] });
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ session: writes.length === 1 ? 'first / agent' : 'second / agent' });
  });
  const feed = (sessions) => sources[0].fire('machines', [studio(sessions, { sessionsKnown: true })]);
  const hrefs = () => agentLinks(root).map((link) => link.getAttribute('href')).sort();
  feed([]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, saved.name));
  await nextTurn();

  await chooseWorkspaceAgent(root);
  const firstHref = '#/s/m/first%20%2F%20agent';
  await chooseWorkspaceAgent(root);
  const secondHref = '#/s/m/second%20%2F%20agent';
  const expected = [firstHref, secondHref].sort();
  assert.deepEqual(writes, Array.from({ length: 2 }, () => ['api/open', 'POST', { machine: 'm', cwd: saved.root }]));
  assert.equal(sources.length, 1);
  assert.deepEqual(hrefs(), expected, 'both successful opens are visible before either is listed');
  assert.equal(currentAgent(root)?.getAttribute('href'), secondHref);
  await follow(linkByHref(root, firstHref));
  assert.equal(sources.at(-1).url, 'api/session?machine=m&session=first%20%2F%20agent');
  await follow(ofClass(root, 'back')[0]);
  await nextTurn();
  assert.deepEqual(hrefs(), expected, 'both provisional rows survive an Open and Back');
  const first = { id: 'first / agent', cwd: saved.root, title: 'First agent', state: 'idle' };
  const second = { id: 'second / agent', cwd: saved.root, title: 'Second agent', state: 'idle' };
  sources[0].fire('machines', [studio([second], { sessionsKnown: false })]);
  assert.deepEqual(hrefs(), expected, 'acknowledging one open does not discard the other');
  assert.equal(currentAgent(root)?.getAttribute('href'), firstHref);
  feed([first, second]);
  assert.deepEqual(hrefs(), expected, 'listing both does not duplicate the provisional rows');
  assert.match(agentName(currentAgent(root)), /First agent/);
  assert.equal(sources.length, 2, 'listing the selected session does not open another conversation');
  feed([second]);
  assert.deepEqual(hrefs(), [secondHref], 'a session no longer remains provisional after it has been listed');
  assert.equal(currentAgent(root), undefined);
  assert.equal(writes.length, 2);
});

test('an open answered after the machine listed and dropped its session leaves no provisional row', async (t) => {
  const saved = { name: 'JefCom', root: '/fixture/jefcom', color: 'teal' };
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  const { root, sources, go, follow } = await phoneViews(t, 'en-IE-x-late-open', (path) =>
    path === 'api/workspaces' ? answer({ workspaces: [saved] }) : pending);
  const feed = (sessions) => sources[0].fire('machines', [studio(sessions, { sessionsKnown: true })]);
  feed([]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, saved.name));
  await nextTurn();
  const workspace = location.hash;
  const opening = chooseWorkspaceAgent(root);
  await nextTurn();
  feed([{ id: 'brief', cwd: saved.root, title: 'Brief agent', state: 'idle' }]);
  assert.deepEqual(agentNames(root), ['Brief agent']);
  feed([]);
  finish(answer({ session: 'brief' }));
  await opening;
  await nextTurn();
  assert.deepEqual(agentLinks(root), []);
  assert.match(root.textContent, /No agents yet/);
  assert.equal(location.hash, workspace);
});

test('a provisional agent no feed ever lists goes with the first complete feed after its open', async (t) => {
  const saved = { name: 'JefCom', root: '/fixture/jefcom', color: 'teal' };
  const { root, sources, go, follow } = await phoneViews(t, 'en-IE-x-never-listed', (path) =>
    answer(path === 'api/workspaces' ? { workspaces: [saved] } : { session: 'brief' }));
  const feed = (sessionsKnown) => sources[0].fire('machines', [studio([], { sessionsKnown })]);
  feed(true);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, saved.name));
  await nextTurn();
  const workspace = location.hash;
  await chooseWorkspaceAgent(root);
  await nextTurn();
  assert.equal(agentLinks(root).length, 1, 'the feed read before the answer does not drop it');
  feed(false);
  assert.equal(agentLinks(root).length, 1, 'nor one that does not know the sessions yet');
  feed(true);
  assert.deepEqual(agentLinks(root), []);
  assert.match(root.textContent, /No agents yet/);
  assert.equal(location.hash, workspace);
});

test('adding from a remote folder sends its own machine and root and never offers shared workspace rename', async (t) => {
  const writes = [];
  const cwd = String.raw`C:\work\demo`;
  const { root, sources, go, follow } = await phoneViews(t, 'en-ZA', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [{ name: 'Host', root: cwd, color: 'info' }] });
    writes.push([path, JSON.parse(options.body)]);
    return answer({ session: 'remote-next' });
  });
  sources[0].fire('machines', [studio([], { sessionsKnown: true }),
    studio([{ id: 'r1', cwd, title: 'Remote agent', state: 'idle' }], { id: 'ssh://test', host: false, name: 'Remote' })]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, 'demo'));
  await nextTurn();
  assert.ok(buttonNamed(root, 'Workspace options')?.hidden);
  await chooseWorkspaceAgent(root);
  assert.deepEqual(writes, [['api/open', { machine: 'ssh://test', cwd }]]);
  assert.ok(linkByHref(root, '#/s/ssh%3A%2F%2Ftest/remote-next'));
  assert.equal(sources.length, 1);
});

test('one Add agent row below the list opens the same anchored picker in empty and populated spaces', async (t) => {
  const saved = { name: 'Picker test', root: '/fixture/picker', color: 'teal' };
  const writes = [];
  const { root, sources, go, follow } = await phoneViews(t, 'es-MX-x-picker', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [saved] });
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ session: 'created' });
  });
  const feed = (sessions) => sources[0].fire('machines', [studio(sessions, { sessionsKnown: true })]);
  const opener = () => buttonNamed(root, 'Añadir agente');
  feed([]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, saved.name));
  await nextTurn();

  const title = 'Revisar la integración de todos los cambios pendientes y preparar el resumen de seguimiento';
  for (const sessions of [[], [{ id: 'a', cwd: saved.root, title }]]) {
    feed(sessions);
    const add = opener();
    assert.ok(add);
    assert.equal(byTag(root, 'BUTTON').filter((b) => b.getAttribute('aria-label') === 'Añadir agente').length, 1);
    const [group] = ofClass(ofClass(root, 'workspace-body')[0], 'workspace-agent-group');
    assert.ok(group && !group.hidden, 'Add remains inside the shared surface, including in an empty space');
    assert.deepEqual(group.children, [ofClass(root, 'workspace-agents')[0], add]);
    assert.deepEqual(agentNames(group), sessions.length ? [title] : []);
    byTag(root, 'MAIN')[0].bounds = { left: 0, right: 390, top: 20, bottom: 730 };
    add.bounds = { left: 30, right: 74, top: 60, bottom: 104 };
    assert.equal(add.getAttribute('aria-haspopup'), 'menu');
    await add.click();
    const menu = workspaceMenu(root);
    assert.equal(add.getAttribute('aria-expanded'), 'true');
    assert.equal(add.getAttribute('aria-controls'), menu.getAttribute('id'));
    assert.equal(menu.style.left, '30px');
    assert.equal(menu.style.top, '110px');
    const [agent, terminal] = byTag(menu, 'BUTTON');
    assert.equal(textOf(agent), 'Agente');
    assert.equal(byTag(agent, 'USE')[0]?.getAttribute('href'), '#i-bot');
    assert.match(textOf(terminal), /^Terminal/);
    assert.equal(byTag(terminal, 'USE')[0]?.getAttribute('href'), '#i-square-terminal');
    const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
    assert.match(html, /<symbol id="i-bot"[^>]*><path d="M12 8V4H8"\/>/);
    assert.match(html, /<symbol id="i-square-terminal"[^>]*><path d="m7 11 2-2-2-2"\/>/);
    assert.equal(byTag(terminal, 'SMALL')[0].textContent, 'El terminal remoto no está disponible.');
    assert.equal(terminal.getAttribute('aria-disabled'), 'true');
    assert.equal(document.activeElement, agent);
    await terminal.click();
    assert.deepEqual(writes, []);
    await menu.fire('keydown', { key: 'ArrowDown' });
    assert.equal(document.activeElement, terminal);
    if (!sessions.length) {
      await menu.fire('keydown', { key: 'Escape' });
      assert.equal(document.activeElement, add);
    } else {
      await document.fire('pointerdown', { target: byTag(root, 'H1')[0] });
    }
    assert.equal(workspaceMenu(root), undefined);
    assert.equal(add.getAttribute('aria-expanded'), 'false');
    assert.deepEqual(writes, []);
  }
  await opener().click();
  await workspaceItem(root, 'Agente').click();
  assert.deepEqual(writes, [['api/open', 'POST', { machine: 'm', cwd: saved.root }]]);
  assert.equal(workspaceMenu(root), undefined);
  assert.equal(sources.length, 1);
});

test('an open row menu keeps its opener and focus through another agent’s update and reorder', async (t) => {
  const writes = [];
  const { root, appEl, sources, go } = await phoneViews(t, 'en-x-live-menu', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ ok: true });
  });
  const cwd = '/fixture/actions';
  const a = { id: 'a', cwd, title: 'Review launch', state: 'idle', since: 1000 };
  const b = { id: 'b', cwd, title: 'Run checks', state: 'idle', since: 500 };
  const feed = (sessions) => sources[0].fire('machines', [studio(sessions, { sessionsKnown: true })]);
  feed([a, b]);
  go('#/spaces/folder/m/@%2Ffixture%2Factions');
  await nextTurn();
  const opener = agentActions(root, a.title);
  await opener.click();
  const popup = workspaceMenu(root);
  await popup.fire('keydown', { key: 'ArrowDown' });
  const stop = workspaceItem(root, 'Stop agent…');
  assert.equal(document.activeElement, stop);

  const working = { ...b, state: 'working' };
  feed([a, working]);
  assert.deepEqual(ofClass(agentRow(root, b.title), 'st').map(textOf), ['Working']);
  assert.ok(opener.isConnected && popup.isConnected && stop.isConnected);
  assert.equal(workspaceMenu(root), popup);
  assert.equal(agentActions(root, a.title), opener);
  assert.equal(opener.getAttribute('aria-expanded'), 'true');
  assert.equal(document.activeElement, stop);

  const newer = { ...working, since: 2000 };
  feed([a, newer]);
  assert.deepEqual(agentNames(root), [b.title, a.title]);
  assert.equal(workspaceMenu(root), popup);
  assert.equal(document.activeElement, stop);

  feed([{ ...a, cwd: '/fixture/elsewhere' }, newer]);
  assert.deepEqual(agentNames(root), [b.title]);
  assert.equal(workspaceMenu(root), undefined);
  assert.equal(opener.isConnected, false);
  await stop.click();
  assert.equal(buttonNamed(appEl, 'Close session'), undefined);
  assert.deepEqual(writes, []);
});

test('each workspace row has actions; renaming an agent is local to its machine and session', async (t) => {
  const writes = [];
  const { root, appEl, sources, go, follow } = await phoneViews(t, 'en-NZ-x-tab-label', (path, options) => {
    if (path === 'api/workspaces' && !options.method) return answer({ workspaces: [] });
    writes.push([path, options.method]);
    return answer({ ok: true });
  });
  const cwd = '/fixture/phone';
  const a = { id: 'a', cwd, title: 'Original A' };
  const b = { id: 'b', cwd, title: 'Original B' };
  sources[0].fire('machines', [studio([a, b]), studio([b], { host: false, id: 'other', name: 'Second machine' })]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLinks(root)[0]);
  await nextTurn();
  const firstMenu = agentActions(root, 'Original A');
  const secondMenu = agentActions(root, 'Original B');
  assert.notEqual(firstMenu, secondMenu);
  assert.equal(byTag(firstMenu, 'USE')[0].getAttribute('href'), '#i-more');
  await firstMenu.click();
  const actions = () => byTag(workspaceMenu(root), 'BUTTON').map(textOf);
  assert.deepEqual(actions(), ['Rename agent', 'Stop agent…']);
  await workspaceMenu(root).fire('keydown', { key: 'Escape' });
  assert.equal(document.activeElement, firstMenu);
  await secondMenu.click();
  assert.deepEqual(actions(), ['Rename agent', 'Stop agent…']);
  await workspaceItem(root, 'Rename agent').click();
  const dialog = workspaceCreationDialog(appEl);
  assert.equal(dialog.getAttribute('aria-label'), 'Rename agent');
  assert.match(dialog.textContent, /This name changes only on this phone\./);
  const field = byTag(appEl, 'INPUT')[0];
  assert.equal(field.value, 'Original B');
  field.value = '  My phone label  ';
  await byTag(appEl, 'FORM')[0].fire('submit', { preventDefault() {} });
  assert.deepEqual(agentNames(root), ['Original A', 'My phone label']);
  assert.equal(textOf(byTag(root, 'H1')[0]), 'phone');
  assert.deepEqual(writes, []);
  assert.equal(sources.length, 1);
  await follow(linkByHref(root, '#/s/m/b'));
  assert.equal(textOf(byTag(root, 'H1')[0]), 'Original B', 'the canonical session title is not renamed');
  await follow(ofClass(root, 'back')[0]);
  await nextTurn();
  assert.equal(agentNames(root)[1], 'My phone label');
  const hostDetail = location.hash;
  go('#/spaces/folder/other/@%2Ffixture%2Fphone');
  assert.equal(agentNames(root)[0], 'Original B', 'the same session ID on another machine has its own label');
  go(hostDetail);
  await nextTurn();
  await agentActions(root, 'My phone label').click();
  await workspaceItem(root, 'Rename agent').click();
  byTag(appEl, 'INPUT')[0].value = ' ';
  await byTag(appEl, 'FORM')[0].fire('submit', { preventDefault() {} });
  assert.deepEqual(agentNames(root), ['Original A', 'Original B']);
  assert.deepEqual(writes, []);
});

test('stopping a workspace agent writes once, only for the still-current target after confirmation', async (t) => {
  const writes = [];
  const { root, appEl, sources, go, follow } = await phoneViews(t, 'en-NZ-x-stop-tab', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: [] });
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ ok: true });
  });
  const cwd = '/fixture/stop';
  const a = { id: 'a', cwd, title: 'Leave running', state: 'working' };
  const b = { id: 'b', cwd, title: 'New agent', state: 'idle' };
  const feed = (sessions, sessionsKnown = true) => sources[0].fire('machines', [studio(sessions, { sessionsKnown })]);
  feed([a, b]);
  go('#/spaces');
  await follow(workspaceLink(root, 'stop'));
  await nextTurn();
  async function ask(name) {
    await agentActions(root, name).click();
    await workspaceItem(root, 'Stop agent…').click();
    assert.equal(textOf(ofClass(appEl, 'msg')[0]),
      `Close “${name}”? Its agent stops on studio, also in any tab that follows it there. The conversation stays in the history.`);
    return buttonNamed(appEl, 'Close session');
  }
  const opener = agentActions(root, b.title);
  for (const [dismiss, state] of [['Cancel', 'waiting'], ['Close', 'idle']]) {
    const canceled = await ask(b.title);
    feed([{ ...a, state }, b]);
    assert.equal(buttonNamed(appEl, 'Close session'), canceled, 'an unrelated update leaves the confirmation open');
    await buttonNamed(appEl, dismiss).click();
    assert.equal(buttonNamed(appEl, 'Close session'), undefined);
    assert.ok(opener.isConnected, 'the original opener is still in the list');
    assert.equal(document.activeElement, opener);
    await canceled.click();
    assert.deepEqual(writes, []);
  }

  const alias = 'My billing agent';
  await agentActions(root, 'New agent').click();
  await workspaceItem(root, 'Rename agent').click();
  byTag(appEl, 'INPUT')[0].value = alias;
  await byTag(appEl, 'FORM')[0].fire('submit', { preventDefault() {} });
  assert.equal(agentNames(root)[1], alias);
  assert.deepEqual(writes, []);

  const stale = await ask(alias);
  feed([a], false);
  assert.equal(buttonNamed(appEl, 'Close session'), undefined, 'a target omitted by a partial feed is not safe to stop');
  await stale.click();
  assert.deepEqual(writes, []);
  feed([a, b]);
  const replaced = await ask(alias);
  feed([a, { ...b, cwd: '/fixture/elsewhere' }], false);
  assert.equal(buttonNamed(appEl, 'Close session'), undefined, 'a row whose agent moved to another cwd cannot be targeted');
  await replaced.click();
  assert.deepEqual(writes, []);
  feed([a, b]);

  const abandoned = await ask(alias);
  const detail = location.hash;
  await follow(ofClass(root, 'back')[0]);
  assert.equal(buttonNamed(appEl, 'Close session'), undefined);
  await abandoned.click();
  assert.deepEqual(writes, []);
  go(detail);
  await nextTurn();
  const confirm = await ask(alias);
  assert.deepEqual(writes, []);
  await confirm.click();
  await confirm.click();
  assert.deepEqual(writes, [['api/close', 'POST', { machine: 'm', session: 'b' }]]);
  assert.match(textOf(agentRow(root, alias)), /Stop requested/);
  feed([a]);
  assert.deepEqual(agentNames(root), ['Leave running']);
  assert.equal(sources.length, 1);
});

async function fillWorkspaceRename(env, name) {
  await buttonNamed(env.root, 'Workspace options').click();
  await workspaceItem(env.root, 'Rename workspace').click();
  const field = byTag(env.appEl, 'INPUT').find((input) => input.getAttribute('aria-label') === 'New workspace name');
  assert.ok(field);
  field.value = name;
  await field.fire('input');
  return byTag(env.appEl, 'FORM')[0];
}

test('rename refreshes the host catalog and replaces the detail route only after confirmation', async (t) => {
  let finish;
  const pending = new Promise((resolve) => { finish = resolve; });
  const requests = [];
  const old = { name: 'JefCom', root: '/shared/project', color: 'teal' };
  let saved = [old];
  const env = await phoneViews(t, 'en-NZ-x-rename', (path, options) => {
    requests.push([path, options.method || 'GET', options.body && JSON.parse(options.body)]);
    return path === 'api/workspaces' ? answer({ workspaces: saved }) : pending;
  });
  const { root, sources, go, follow } = env;
  sources[0].fire('machines', [studio([{ id: 'running', cwd: old.root, title: 'Working agent', state: 'working' }])]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, old.name));
  await nextTurn();
  const original = location.hash;
  const form = await fillWorkspaceRename(env, '  JefCom / new  ');
  const submit = form.fire('submit', { preventDefault() {} });
  assert.equal(location.hash, original);
  assert.equal(textOf(byTag(root, 'H1')[0]), 'JefCom');
  assert.deepEqual(requests.at(-1), ['api/workspaces/rename', 'POST',
    { name: old.name, root: old.root, newName: 'JefCom / new' }]);
  const before = requests.length;
  saved = [{ ...old, name: 'JefCom / new' }];
  finish(answer({ ok: true }));
  await submit;
  await nextTurn();
  assert.deepEqual(requests.slice(before), [['api/workspaces', 'GET', undefined]]);
  assert.notEqual(location.hash, original);
  assert.match(decodeURIComponent(location.hash), /JefCom \/ new/);
  assert.equal(textOf(byTag(root, 'H1')[0]), 'JefCom / new');
  assert.deepEqual(agentNames(root), ['Working agent']);
  assert.equal(sources.length, 1);
  await follow(ofClass(root, 'back')[0]);
  await nextTurn();
  assert.deepEqual(spaceRows(root).map(({ name }) => name), ['JefCom / new']);
});

test('a confirmed rename keeps its workspace and selection when the catalog refresh fails', async (t) => {
  const row = { name: 'JefCom', root: '/fixture/jefcom', color: 'teal' };
  const newName = 'Renamed / space';
  const calls = [];
  let confirmed = false;
  const env = await phoneViews(t, 'en-GB-x-ack', (path, options) => {
    calls.push([path, options.method || 'GET', options.body && JSON.parse(options.body)]);
    if (path === 'api/workspaces') {
      return confirmed ? answer({ error: 'private detail' }, 503) : answer({ workspaces: [row] });
    }
    assert.equal(path, 'api/workspaces/rename');
    confirmed = true;
    return answer({ ok: true });
  });
  const { root, sources, go, follow } = env;
  const machine = studio([{ id: 'running', cwd: row.root, title: 'Live agent', state: 'idle' }]);
  sources[0].fire('machines', [machine]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, row.name));
  await nextTurn();
  go(`${location.hash}/running`);
  const oldHref = location.hash;
  const agent = agentRow(root, 'Live agent');
  const before = calls.length;
  const form = await fillWorkspaceRename(env, newName);
  await form.fire('submit', { preventDefault() {} });
  await nextTurn();

  assert.equal(location.hash, oldHref.replace(encodeURIComponent(row.name), encodeURIComponent(newName)));
  assert.equal(textOf(byTag(root, 'H1')[0]), newName);
  assert.equal(agentRow(root, 'Live agent'), agent, 'a failed GET leaves the agent row in place');
  assert.equal(agentName(currentAgent(root)), 'Live agent');
  sources[0].fire('machines', [machine]);
  await nextTurn();
  const warning = ofClass(root, 'workspace-notice').find((p) => p.getAttribute('role') === 'status');
  assert.equal(warning.hidden, false);
  assert.equal(textOf(warning), 'Couldn’t load saved workspaces. Showing spaces from available sessions.');
  assert.doesNotMatch(root.textContent, /private detail|This workspace is unavailable/);
  assert.equal(sources.length, 1);
  assert.deepEqual(calls.slice(before), [
    ['api/workspaces/rename', 'POST', { name: row.name, root: row.root, newName }],
    ['api/workspaces', 'GET', undefined],
  ], 'neither the confirmed rename nor the failed catalog read is retried');
});

test('without the desktop app a rename that was not saved does not blame Desktop', async (t) => {
  const env = await phoneViews(t, 'en-x-rename-headless', (path) => path === 'api/workspaces'
    ? answer({ owner: 'server', workspaces: [{ name: 'Shop', root: '/host/shop', color: 'teal' }] })
    : answer({ error: OWN_CATALOG_FAILED }, 503));
  env.sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  env.go('#/spaces');
  await nextTurn();
  await env.follow(workspaceLink(env.root, 'Shop'));
  await nextTurn();
  const form = await fillWorkspaceRename(env, 'Store');
  await form.fire('submit');
  const alert = byTag(env.appEl, 'P').find((p) => p.getAttribute('role') === 'alert' && p.textContent);
  assert.equal(alert?.textContent, 'The host couldn’t save its workspaces.');
});

test('rename distinguishes invalid names, conflicts, unavailable Desktop and unknown outcomes', async (t) => {
  const saved = [{ name: 'JefCom', root: '/fixture/jefcom', color: 'teal' }];
  const writes = [];
  const outcomes = [
    answer({ error: 'private detail' }, 400), answer({ error: 'private detail' }, 409),
    answer({ error: 'private detail' }, 503), null,
  ];
  const env = await phoneViews(t, 'en-AU-x-rename', (path, options) => {
    if (path === 'api/workspaces') return answer({ workspaces: saved });
    writes.push([path, JSON.parse(options.body)]);
    const outcome = outcomes.shift();
    if (!outcome) throw new Error('private detail');
    return outcome;
  });
  const { root, appEl, sources, go, follow } = env;
  sources[0].fire('machines', [studio([], { sessionsKnown: true })]);
  go('#/spaces');
  await nextTurn();
  await follow(workspaceLink(root, 'JefCom'));
  await nextTurn();
  const original = location.hash;
  const form = await fillWorkspaceRename(env, ' ');
  await form.fire('submit', { preventDefault() {} });
  assert.equal(writes.length, 0, 'blank input never sends a POST');
  const field = byTag(appEl, 'INPUT')[0];
  field.value = 'Other';
  await field.fire('input');
  const reply = () => byTag(appEl, 'P').find((p) => p.getAttribute('role') === 'alert')?.textContent;
  for (const [i, message] of [
    'Enter a valid workspace name.',
    'That name is already in use or the workspace has changed.',
    'Couldn’t rename it. Check that the host is connected and, if it has the desktop app, that the app is open.',
    'Rename could not be confirmed. Go back to Spaces to check the name before trying again.',
  ].entries()) {
    await form.fire('submit', { preventDefault() {} });
    assert.equal(reply(), message);
    assert.equal(writes.length, i + 1);
    assert.equal(location.hash, original);
    assert.equal(textOf(byTag(root, 'H1')[0]), 'JefCom');
    assert.equal(field.value, 'Other');
  }
  await form.fire('submit', { preventDefault() {} });
  await nextTurn();
  assert.equal(writes.length, 4, 'an unknown result is not retried in this view');
  assert.ok(writes.every(([path, body]) => path === 'api/workspaces/rename' && body.root === saved[0].root));
  assert.doesNotMatch(appEl.textContent, /private detail/);
});

// The conversation of session `id` on machine `m`: its stream (fire its events) and its page.
function conversationOf(t, session, machine = studio([session])) {
  const env = page(t, [machine]);
  const view = app.conversation('m', session.id);
  env.leaves.push(() => view.leave());
  return { ...env, view, stream: env.sources.find((s) => s.url.startsWith('api/session')) };
}
const classed = (root, cls) => all(root).filter((n) => hasClass(n, cls));

test('standalone conversation Details still confirms a close and returns to Inbox', async (t) => {
  const writes = [];
  const { root, appEl, sources, go } = await phoneViews(t, 'en-AU-x-close-conversation', (path, options) => {
    writes.push([path, options.method, JSON.parse(options.body)]);
    return answer({ ok: true });
  });
  sources[0].fire('machines', [studio([{ id: 'a', title: 'Called from Inbox', cwd: '/fixture/inbox' }])]);
  go('#/s/m/a');
  await buttonNamed(root, 'Details: machine, folder, model').click();
  await buttonNamed(appEl, 'Close this session…').click();
  assert.match(textOf(appEl), /Close “Called from Inbox”\?/);
  assert.deepEqual(writes, []);
  await buttonNamed(appEl, 'Close session').click();
  assert.deepEqual(writes, [['api/close', 'POST', { machine: 'm', session: 'a' }]]);
  assert.equal(location.hash, '#/');
});

test('an ended or failed session that sent no conversation stops loading and offers a new session in its folder', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's4', state: 'error', title: 'Fix relay', cwd: '/work/api-server' });
  assert.match(root.textContent, /Loading the conversation…/);
  stream.fire('ended', { reason: 'that session’s agent stopped: the agent exited with code 3' });
  await settle();
  assert.doesNotMatch(root.textContent, /Loading the conversation…/);
  const card = classed(root, 'ended')[0];
  assert.equal(card.hidden, false);
  assert.ok(card.className.includes('error'), 'a failed session is marked as an error');
  assert.equal(textOf(card.childNodes[0]), 'This session stopped with an error');
  assert.match(textOf(card), /That session’s agent stopped: the agent exited with code 3/);
  assert.ok(buttonNamed(card, 'New session in api-server'), 'the way on');
  assert.equal(classed(root, 'composer')[0].hidden, true, 'no composer for a session that is over');
  assert.doesNotMatch(root.textContent, /No messages yet/);
});

test('an ended session that did send its conversation keeps it above the card', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's5', state: 'idle', title: 'Done', cwd: '/work/dotfiles' });
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'ship it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  stream.fire('ended', { reason: 'the machine stopped' });
  await settle();
  assert.match(textOf(classed(root, 'tx')[0]), /ship it/);
  assert.equal(classed(root, 'ended')[0].hidden, false);
  assert.ok(!classed(root, 'ended')[0].className.includes('error'));
});

test('the working strip’s live region holds only its words; the ticking clock sits outside it', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's1', state: 'working', title: 'Busy', since: Date.now() - 5000, cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false);
  const live = all(strip).filter((n) => n.getAttribute?.('role') === 'status');
  assert.equal(live.length, 1);
  assert.equal(textOf(live[0]), 'Working');
  assert.equal(classed(live[0], 'el').length, 0, 'no clock inside the live region');
  assert.equal(classed(strip, 'el').length, 1);
  assert.match(classed(strip, 'el')[0].textContent, /^\d+s$/);
});

test('a question waiting says so under the header, and the strip stays away once the session is over', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's6', state: 'waiting', title: 'Asks', since: Date.now() - 5000, cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: false }, questions: [{ id: 'q1', method: 'confirm', title: 'Publish?' }] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'a question is shown like work in progress');
  assert.ok(strip.className.includes('waits'), 'in the tone that asks');
  const live = all(strip).filter((n) => n.getAttribute?.('role') === 'status').map(textOf);
  assert.deepEqual(live, ['Needs you']);
  assert.equal(textOf(strip).includes('waiting for an answer'), true);
  // It sits under the header: the screen's own children, before the transcript.
  const screenOf = (el) => all(root).find((n) => n.childNodes?.includes(el));
  const header = classed(root, 'convhead')[0];
  const siblings = screenOf(header).childNodes;
  assert.equal(siblings.indexOf(strip), siblings.indexOf(header) + 1);
  stream.fire('ended', { reason: 'the machine stopped' });
  await settle();
  assert.equal(strip.hidden, true, 'over: the card above the composer explains');
});

test('a run of tool calls is one card: the count heads it and folds the rows, which keep their 44 px', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' });
  stream.fire('snapshot', {
    messages: [{ role: 'assistant', content: [
      { type: 'toolCall', id: 't1', name: 'read', arguments: { path: 'a.css' } },
      { type: 'toolCall', id: 't2', name: 'bash', arguments: { command: 'cargo test' } },
    ] }, { role: 'toolResult', toolCallId: 't1', content: 'x' }],
    state: { isStreaming: true }, questions: [],
  });
  await settle();
  const header = () => ofClass(root, 'steps')[0];
  const rows = () => ofClass(root, 'tool');
  assert.equal(header().tagName, 'BUTTON', 'the count is the card header, and it folds');
  assert.equal(textOf(header()), '2 steps · 1 done · 1 running');
  assert.equal(header().getAttribute('aria-expanded'), 'true');
  assert.deepEqual(rows().map((row) => hasClass(row, 'collapsed')), [false, false]);
  await header().click();
  assert.equal(header().getAttribute('aria-expanded'), 'false');
  assert.deepEqual(rows().map((row) => hasClass(row, 'collapsed')), [true, true], 'one card, folded');
  assert.equal(textOf(header()), '2 steps · 1 done · 1 running', 'the count stays while folded');
  await header().click();
  assert.deepEqual(rows().map((row) => hasClass(row, 'collapsed')), [false, false]);
  // The card's own chevron turns with the fold, and the rows stay thumb-sized.
  assert.equal(ofClass(header(), 'tw').length, 1);
  assert.equal(rule('.tool-line').includes('min-height: 44px'), true);
  assert.match(rule('.steps'), /border-radius: var\(--row-radius\) var\(--row-radius\) 0 0/);
  assert.match(rule('.steps + .tool[data-pos=first]'), /border-radius: 0/);
});

test('opening transcript disclosures reveals only their content; closing does not scroll', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' });
  stream.fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(root, 'tx')[0];
  const header = () => ofClass(root, 'steps')[0];
  const rows = ofClass(root, 'tool');
  tx.bounds = { top: 100, bottom: 600 };
  tx.scrollTop = 500;
  await header().click();
  assert.equal(tx.scrollTop, 500);
  rows[0].bounds = { top: 450, bottom: 494 };
  rows.at(-1).bounds = { top: 538, bottom: 682 };
  await header().click();
  assert.equal(tx.scrollTop, 582, 'reveal the last row, not the end of the transcript');
  const tool = ofClass(rows[0], 'tool-line')[0];
  const detail = ofClass(rows[0], 'tool-detail')[0];
  detail.bounds = { top: 380, bottom: 1300 };
  await tool.click();
  assert.equal(tx.scrollTop, 862, 'for tall output reveal its beginning');
  await tool.click();
  assert.equal(tx.scrollTop, 862, 'closing does not force a scroll');
  detail.bounds = { top: 300, bottom: 500 };
  await tool.click();
  assert.equal(tx.scrollTop, 862, 'already visible output does not move the transcript');
});

// #1338: the keyboard resizes the transcript and iOS resets its scroll on the
// way; that is not the reader scrolling up, so it stays at the end (or as far
// above it as the reader left it).
test('the keyboard opening or closing keeps the transcript where the reader left it', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's8');
  env.leaves.push(() => view.leave());
  env.sources.find((s) => s.url.startsWith('api/session')).fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(env.root, 'tx')[0];
  let top = 0;
  Object.assign(tx, { scrollHeight: 3000, clientHeight: 700 });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => top,
    set: (v) => { top = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight)); },
  });
  resize();
  assert.equal(tx.scrollTop, 2300, 'it starts at the end');
  t.mock.timers.tick(1000);
  // The keyboard opens: the transcript shrinks and iOS resets its scroll
  // before the resize is observed, and again once it is.
  tx.clientHeight = 400;
  top = 0;
  await tx.fire('scroll');
  resize();
  assert.equal(tx.scrollTop, 2600, 'back at the end above the keyboard');
  top = 0;
  await tx.fire('scroll');
  assert.equal(tx.scrollTop, 2600, 'a reset while the keyboard settles is not the reader');
  // The reader scrolls up 600 px from the end, then the keyboard closes.
  t.mock.timers.tick(1000);
  await tx.fire('touchstart');
  tx.scrollTop = 2000;
  await tx.fire('scroll');
  tx.clientHeight = 700;
  resize();
  assert.equal(tx.scrollTop, 1700, 'still 600 px above the end');
  // A scroll the reader makes right after a resize is theirs.
  await tx.fire('touchstart');
  tx.scrollTop = 2300;
  await tx.fire('scroll');
  tx.clientHeight = 400;
  resize();
  assert.equal(tx.scrollTop, 2600, 'they went back to the end, so it follows it');
});

test('new lines arriving while the transcript resizes keep the reader where they were', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's8');
  env.leaves.push(() => view.leave());
  const events = env.sources.find((s) => s.url.startsWith('api/session'));
  events.fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(env.root, 'tx')[0];
  let top = 0;
  Object.assign(tx, { scrollHeight: 3000, clientHeight: 700 });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => top,
    set: (v) => { top = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight)); },
  });
  resize();
  t.mock.timers.tick(1000);
  // The reader scrolls up 600 px from the end.
  await tx.fire('touchstart');
  await tx.fire('touchend');
  tx.scrollTop = 1700;
  await tx.fire('scroll');
  t.mock.timers.tick(1000);
  // In one frame 500 px of new lines arrive below and the keyboard takes 300 px.
  Object.assign(tx, { scrollHeight: 3500, clientHeight: 400 });
  events.fire('record', { type: 'message_start', message: { role: 'user', content: 'and the docs' } });
  await settle();
  assert.ok(tx.textContent.includes('and the docs'), 'the new line was drawn');
  resize();
  assert.equal(tx.scrollTop, 2000, 'the same lines stay at the bottom of the shorter box');
});

// A 1000 px transcript in a 700 px box, read 200 px down (100 px above its
// end). Like a browser, scrollHeight is never less than the box.
async function shortTranscript(t) {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's8');
  env.leaves.push(() => view.leave());
  const events = env.sources.find((s) => s.url.startsWith('api/session'));
  events.fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(env.root, 'tx')[0];
  const size = { content: 1000, box: 700 };
  let top = 0;
  Object.defineProperty(tx, 'scrollHeight', { get: () => Math.max(size.content, size.box) });
  Object.defineProperty(tx, 'clientHeight', { get: () => size.box });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => top,
    set: (v) => { top = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight)); },
  });
  resize();
  t.mock.timers.tick(1000);
  await tx.fire('touchstart');
  await tx.fire('touchend');
  tx.scrollTop = 200;
  await tx.fire('scroll');
  t.mock.timers.tick(1000);
  const redraw = async () => {
    events.fire('record', { type: 'message_start', message: { role: 'user', content: 'and the docs' } });
    await settle();
  };
  const turnOf = () => { t.mock.timers.tick(1000); };
  return { tx, size, resize, redraw, turnOf };
}

test('a box that grows past a short transcript is not counted as new lines', async (t) => {
  const { tx, size, resize, redraw, turnOf } = await shortTranscript(t);
  // The keyboard closes as a line is redrawn: the box outgrows the transcript.
  size.box = 1100;
  await redraw();
  resize();
  turnOf();
  // The keyboard comes back.
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'back where the reader was');
});

test('a redraw while the whole transcript fits keeps where the reader was', async (t) => {
  const { tx, size, resize, redraw, turnOf } = await shortTranscript(t);
  size.box = 1100;
  resize();
  turnOf();
  await redraw();
  turnOf();
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'not sent to the end by a box that could not scroll');
});

// Lines that arrive while it all fits can't be measured (scrollHeight is the
// box then); they are counted once it scrolls again.
test('lines arriving while the whole transcript fits keep the same line on top', async (t) => {
  const { tx, size, resize, redraw, turnOf } = await shortTranscript(t);
  size.box = 1100;
  resize();
  turnOf();
  size.content += 80;
  await redraw();
  turnOf();
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the 80 new pixels went below the reader');
});

test('lines that make a fitting transcript scroll again keep where the reader was', async (t) => {
  const { tx, size, resize, redraw, turnOf } = await shortTranscript(t);
  size.box = 1100;
  resize();
  turnOf();
  // More lines than the grown box holds, with the box unchanged: the place
  // is still out of reach (only 100 px to scroll), and stays kept through
  // another redraw.
  size.content = 1200;
  await redraw();
  turnOf();
  await redraw();
  turnOf();
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the 200 new pixels went below the reader');
  // A scroll the reader makes afterwards sets a new place.
  turnOf();
  await tx.fire('touchstart');
  await tx.fire('touchend');
  tx.scrollTop = 300;
  await tx.fire('scroll');
  turnOf();
  size.box = 600;
  resize();
  assert.equal(tx.scrollTop, 400, 'still 200 px above the end');
});

test('a late scroll from a clamped restoration keeps where the reader was', async (t) => {
  const { tx, size, resize } = await shortTranscript(t);
  size.box = 950;
  resize();
  assert.equal(tx.scrollTop, 0, 'the saved position is out of reach');
  t.mock.timers.tick(500);
  await tx.fire('scroll');
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the late event did not replace the saved position');
});

test('an image that loads while restoration is clamped keeps where the reader was', async (t) => {
  const { tx, size, resize } = await shortTranscript(t);
  size.box = 950;
  resize();
  assert.equal(tx.scrollTop, 0, 'the saved position is out of reach');
  await tx.fire('load');
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the image did not replace the saved position');
});

test('a reader scroll while restoration is clamped sets a new position', async (t) => {
  const { tx, size, resize } = await shortTranscript(t);
  size.box = 910;
  resize();
  assert.equal(tx.scrollTop, 0, 'the saved position is out of reach');
  t.mock.timers.tick(500);
  await tx.fire('wheel');
  tx.scrollTop = 5;
  await tx.fire('scroll');
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 215, 'the reader is now 85 px above the end');
});

test('lines arriving as the box grows are all counted', async (t) => {
  const { tx, size, resize, redraw, turnOf } = await shortTranscript(t);
  Object.assign(size, { content: 1500, box: 1100 });
  await redraw();
  resize();
  turnOf();
  size.box = 700;
  resize();
  assert.equal(tx.scrollTop, 200, 'the same lines on top, the 500 new ones below');
});

// Turning the phone re-wraps the text, so a place kept as px from the
// end is another line. These children wrap to the box's width: `chars`
// characters of 8 px in rows of 20 px plus 16 px of padding, 12 px apart,
// under 16 px of padding; the box's top is 50 px down the screen. `hidden`
// puts a hidden child (a folded tool row) before each listed child.
async function wrappingTranscript(t, { width = 390, box = 700, hidden = [] } = {}) {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's8');
  env.leaves.push(() => view.leave());
  env.sources.find((s) => s.url.startsWith('api/session')).fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(env.root, 'tx')[0];
  const size = { width, box };
  let scrolled = 0;
  const layout = () => {
    const perLine = Math.floor((size.width - 32) / 8);
    const at = new Map();
    let y = 16;
    for (const n of tx.children.filter((k) => !k.hidden)) {
      const height = Math.ceil(n.chars / perLine) * 20 + 16;
      at.set(n, { top: y, bottom: y + height });
      y += height + 12;
    }
    return { at, content: y - 12 + 16 };
  };
  const kids = [400, 1200, 60, 900, 2400, 300, 1500, 800, 200, 1000, 50, 700].map((chars) => {
    const kid = new Dom('div');
    kid.chars = chars;
    kid.getBoundingClientRect = () => {
      const p = layout().at.get(kid);
      return p ? { top: 50 + p.top - scrolled, bottom: 50 + p.bottom - scrolled } : { top: 0, bottom: 0 };
    };
    return kid;
  });
  const folded = () => Object.assign(new Dom('div'), { hidden: true, chars: 500 });
  tx.replaceChildren(...kids.flatMap((kid, i) => (hidden.includes(i) ? [folded(), kid] : [kid])), ...(hidden.includes(kids.length) ? [folded()] : []));
  tx.getBoundingClientRect = () => ({ top: 50, bottom: 50 + size.box });
  Object.defineProperty(tx, 'scrollHeight', { get: () => Math.max(layout().content, size.box) });
  Object.defineProperty(tx, 'clientHeight', { get: () => size.box });
  Object.defineProperty(tx, 'clientWidth', { get: () => size.width });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => scrolled,
    set: (v) => { scrolled = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight)); },
  });
  resize();
  t.mock.timers.tick(1000);
  // The scrollTop that puts the box's bottom edge `frac` into `kid`, plus `below` px.
  const edgeAt = (kid, frac, below = 0) => {
    const p = layout().at.get(kid);
    return p.top + frac * (p.bottom - p.top) + below - size.box;
  };
  // Where the box's bottom edge cuts the content: the lowest shown child that
  // starts above it, how far into it, and how many px below it.
  const cut = () => {
    const edge = scrolled + size.box;
    const [kid, p] = [...layout().at].filter(([, q]) => q.top < edge).at(-1);
    const height = p.bottom - p.top;
    return { kid, height, frac: Math.min(1, (edge - p.top) / height), below: Math.max(0, edge - p.bottom) };
  };
  const scrollTo = async (y) => {
    await tx.fire('touchstart');
    await tx.fire('touchend');
    tx.scrollTop = y;
    await tx.fire('scroll');
    t.mock.timers.tick(1000);
  };
  const rotate = (w, b) => {
    Object.assign(size, { width: w, box: b });
    resize();
  };
  // iOS resets the scroll while the box settles; the transcript puts it back.
  const reset = async () => {
    scrolled = 0;
    await tx.fire('scroll');
  };
  return { tx, size, kids, resize, edgeAt, cut, scrollTo, rotate, reset, layout };
}

test('turning upright to on its side keeps the same line of the same message at the bottom of the box', async (t) => {
  const { tx, kids, edgeAt, cut, scrollTo, rotate, reset } = await wrappingTranscript(t);
  await scrollTo(1300);
  const before = cut();
  assert.equal(before.kid, kids[4], 'the edge cuts the long message');
  assert.ok(before.frac > 0.2 && before.frac < 0.8);
  rotate(844, 300);
  const after = cut();
  assert.equal(after.kid, kids[4], 'the same message');
  assert.ok(Math.abs(after.frac - before.frac) <= 0.5 / after.height, `as far into it: ${after.frac} vs ${before.frac}`);
  assert.equal(tx.scrollTop, Math.round(edgeAt(kids[4], before.frac)));
  const kept = tx.scrollTop;
  await reset();
  assert.equal(tx.scrollTop, kept, 'a reset while it settles goes back to the same place');
});

test('an image that loads in the message at the bottom does not move the place kept for a turn', async (t) => {
  const { tx, kids, cut, scrollTo, rotate } = await wrappingTranscript(t);
  await scrollTo(1300);
  kids[4].chars *= 2;
  await tx.fire('load');
  const before = cut();
  assert.equal(before.kid, kids[4]);
  rotate(844, 300);
  const after = cut();
  assert.equal(after.kid, kids[4]);
  assert.ok(Math.abs(after.frac - before.frac) <= 0.5 / after.height, `as far into it: ${after.frac} vs ${before.frac}`);
});

test('turning on its side to upright keeps the same line of the same message at the bottom of the box', async (t) => {
  const { tx, size, kids, edgeAt, cut, scrollTo, resize, reset } = await wrappingTranscript(t, { width: 844, box: 300 });
  await scrollTo(1100);
  const before = cut();
  assert.equal(before.kid, kids[6]);
  assert.ok(before.frac > 0 && before.frac < 1);
  // The scroll the turn causes arrives before the resize is observed.
  Object.assign(size, { width: 390, box: 700 });
  await reset();
  resize();
  const after = cut();
  assert.equal(after.kid, kids[6], 'the same message');
  assert.ok(Math.abs(after.frac - before.frac) <= 0.5 / after.height, `as far into it: ${after.frac} vs ${before.frac}`);
  assert.equal(tx.scrollTop, Math.round(edgeAt(kids[6], before.frac)));
});

test('a turn and a turn back with no scroll in between return to exactly the first place', async (t) => {
  const { tx, scrollTo, rotate, reset } = await wrappingTranscript(t);
  await scrollTo(2344);
  rotate(844, 300);
  t.mock.timers.tick(1000);
  rotate(390, 700);
  assert.equal(tx.scrollTop, 2344);
  await reset();
  assert.equal(tx.scrollTop, 2344);
  // And again the other way round.
  t.mock.timers.tick(1000);
  rotate(844, 300);
  const side = tx.scrollTop;
  t.mock.timers.tick(1000);
  rotate(390, 700);
  t.mock.timers.tick(1000);
  rotate(844, 300);
  assert.equal(tx.scrollTop, side);
});

test('a new width alone, its scroll arriving before the resize, keeps the same message at the bottom edge', async (t) => {
  // A tablet's split view: the box keeps its height, the text wraps again,
  // and the browser's clamped scroll comes before the resize is observed.
  const { tx, size, kids, edgeAt, cut, scrollTo, resize, reset } = await wrappingTranscript(t);
  await scrollTo(1300);
  const before = cut();
  size.width = 844;
  await reset();
  resize();
  assert.equal(cut().kid, kids[4]);
  assert.equal(tx.scrollTop, Math.round(edgeAt(kids[4], before.frac)));
});

test('a bottom edge in the space between two messages stays as far below the upper one', async (t) => {
  const { tx, kids, edgeAt, cut, scrollTo, rotate } = await wrappingTranscript(t);
  await scrollTo(edgeAt(kids[3], 1, 5));
  assert.deepEqual([cut().kid, cut().below], [kids[3], 5]);
  rotate(844, 300);
  assert.deepEqual([cut().kid, cut().below], [kids[3], 5], 'the same 5 px below it');
  assert.equal(tx.scrollTop, edgeAt(kids[3], 1, 5));
});

test('at the end the transcript stays at its end across a turn', async (t) => {
  const { tx, size, rotate, reset } = await wrappingTranscript(t);
  assert.equal(tx.scrollTop, tx.scrollHeight - size.box, 'it starts at the end');
  rotate(844, 300);
  assert.equal(tx.scrollTop, tx.scrollHeight - 300);
  await reset();
  assert.equal(tx.scrollTop, tx.scrollHeight - 300);
  t.mock.timers.tick(1000);
  rotate(390, 700);
  assert.equal(tx.scrollTop, tx.scrollHeight - 700);
});

test('a turn after the message at the bottom edge was removed keeps the px from the end, without failing', async (t) => {
  const { tx, kids, edgeAt, scrollTo, rotate } = await wrappingTranscript(t);
  await scrollTo(edgeAt(kids[10], 0.5));
  const seen = tx.scrollHeight;
  const gap = seen - tx.scrollTop - 700;
  kids[10].remove();
  rotate(844, 300);
  const now = tx.scrollHeight;
  assert.equal(tx.scrollTop, Math.max(0, now - 300 - (gap + Math.max(0, now - seen))), 'as far above the end as before');
});

test('the keyboard opening after the reader scrolled keeps the px from the end, not the message', async (t) => {
  const { tx, size, kids, edgeAt, scrollTo, resize } = await wrappingTranscript(t);
  const at = edgeAt(kids[6], 0.5);
  await scrollTo(at);
  // A message above grows in the same frame as the keyboard takes 300 px.
  kids[2].chars += 400;
  size.box = 400;
  resize();
  assert.equal(tx.scrollTop, at + 300, 'the growth counts as lines below, as before');
});

test('the resize and the scroll of one turn both putting the transcript back move it once', async (t) => {
  const { tx, resize, scrollTo, rotate, reset, cut } = await wrappingTranscript(t);
  await scrollTo(3100);
  const before = cut();
  rotate(844, 300);
  const kept = tx.scrollTop;
  assert.equal(cut().kid, before.kid);
  resize();
  assert.equal(tx.scrollTop, kept, 'a second hold at the same width');
  await reset();
  resize();
  assert.equal(tx.scrollTop, kept);
});

test('hidden children among the messages do not lose the message at the bottom edge', async (t) => {
  const { kids, cut, scrollTo, rotate } = await wrappingTranscript(t, { hidden: [0, 3, 4, 5, 7, 12] });
  await scrollTo(1300);
  const before = cut();
  assert.equal(before.kid, kids[4]);
  rotate(844, 300);
  const after = cut();
  assert.equal(after.kid, kids[4], 'the same message');
  assert.ok(Math.abs(after.frac - before.frac) <= 0.5 / after.height);
});

test('a drag that began before a resize keeps scrolling, and its momentum too', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 's9', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's9');
  env.leaves.push(() => view.leave());
  env.sources.find((s) => s.url.startsWith('api/session')).fire('snapshot', { messages: turn, state: { isStreaming: true }, questions: [] });
  await settle();
  const tx = ofClass(env.root, 'tx')[0];
  let top = 0;
  Object.assign(tx, { scrollHeight: 3000, clientHeight: 700 });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => top,
    set: (v) => { top = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight)); },
  });
  resize();
  t.mock.timers.tick(1000);
  // The reader starts dragging up; as the native pan takes over, the browser
  // cancels the finger's pointer while it stays down. A question card then
  // shrinks the transcript.
  await tx.fire('pointerdown', { pointerType: 'touch' });
  await tx.fire('touchstart');
  await tx.fire('pointercancel', { pointerType: 'touch' });
  tx.scrollTop = 2000;
  await tx.fire('scroll');
  t.mock.timers.tick(50);
  tx.clientHeight = 500;
  resize();
  assert.equal(tx.scrollTop, 2200, 'still 300 px above the end');
  // The same finger keeps dragging.
  t.mock.timers.tick(50);
  tx.scrollTop = 1500;
  await tx.fire('scroll');
  assert.equal(tx.scrollTop, 1500, 'the drag is the reader’s, not the resize’s');
  // The finger lifts and the page coasts on.
  t.mock.timers.tick(50);
  await tx.fire('touchend');
  t.mock.timers.tick(50);
  tx.scrollTop = 1200;
  await tx.fire('scroll');
  assert.equal(tx.scrollTop, 1200, 'momentum after the drag is the reader’s');
  // With no finger on it, a reset right after a resize is put back (#1338).
  t.mock.timers.tick(1000);
  tx.clientHeight = 700;
  resize();
  assert.equal(tx.scrollTop, 1000, 'still 1300 px above the end');
  top = 0;
  await tx.fire('scroll');
  assert.equal(tx.scrollTop, 1000, 'a reset while it settles is not the reader');
});

// A conversation compacted before what its snapshot holds, in a 700 px box
// where each row is 100 px tall. `pages` answers the reads, in order.
async function compacted(t, { rows = 30, pages = [] } = {}) {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 10_000 });
  const asked = [];
  const env = page(t, [studio([{ id: 's8', state: 'working', title: 'Busy', cwd: '/work/x' }])], async (path, request) => {
    const command = request?.body ? JSON.parse(request.body).command : null;
    if (command?.type !== 'get_earlier_history') return answer({ ok: true, success: true, data: {} });
    asked.push(command.before);
    const next = pages.shift();
    return typeof next === 'function' ? next() : answer(next);
  });
  let resize = () => {};
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 's8');
  env.leaves.push(() => view.leave());
  const stream = env.sources.find((s) => s.url.startsWith('api/session'));
  const tx = ofClass(env.root, 'tx')[0];
  let top = 0;
  let moves = 0; // how often the page set its scroll, or a test did
  Object.defineProperty(tx, 'clientHeight', { get: () => 700 });
  Object.defineProperty(tx, 'scrollHeight', { get: () => Math.max(700, 100 * tx.children.filter((el) => hasClass(el, 'prompt') || hasClass(el, 'say')).length) });
  Object.defineProperty(tx, 'scrollTop', {
    get: () => top,
    set: (v) => {
      moves++;
      top = Math.max(0, Math.min(v, tx.scrollHeight - tx.clientHeight));
    },
  });
  const prompts = (n, name) => Array.from({ length: n }, (_, i) => ({ role: 'user', content: `${name}${i}` }));
  const snapshot = (historyBefore = 'e90') => stream.fire('snapshot', { messages: prompts(rows, 'kept'), state: { isStreaming: true }, questions: [], ...(historyBefore ? { historyBefore } : {}) });
  resize();
  t.mock.timers.tick(1000);
  snapshot();
  await settle();
  const scrollTo = async (y) => {
    await tx.fire('touchstart');
    tx.scrollTop = y;
    await tx.fire('scroll');
    await tx.fire('touchend');
  };
  // Long enough for a fling to have ended.
  const rest = async () => {
    t.mock.timers.tick(1000);
    await settle();
  };
  // The row at the top of the box, and how far it is scrolled past.
  const place = () => {
    const shown = tx.children.filter((el) => hasClass(el, 'prompt') || hasClass(el, 'say'));
    return `${textOf(shown[Math.floor(top / 100)])}+${top % 100}`;
  };
  return { ...env, stream, tx, asked, snapshot, moves: () => moves, scrollTo, rest, place };
}
const pageOf = (messages, historyBefore) => ({ type: 'response', success: true, data: { messages, historyBefore } });

test('earlier messages load when the reader nears the top, and the reader stays where they were', async (t) => {
  const older = (n, name) => Array.from({ length: n }, (_, i) => ({ role: 'user', content: `${name}${i}` }));
  const { stream, tx, asked, scrollTo, rest, place, moves } = await compacted(t, { pages: [pageOf(older(20, 'second'), 'e40'), pageOf(older(3, 'first'), null)] });
  assert.equal(tx.scrollTop, 2300);
  await scrollTo(1500);
  await rest();
  assert.deepEqual(asked, [], 'nothing is read before that');
  await scrollTo(350);
  const before = moves();
  await settle();
  assert.deepEqual(asked, ['e90']);
  assert.equal(moves(), before, 'saying that it loads doesn’t touch the scroll');
  assert.match(tx.textContent, /Loading earlier messages…/);
  assert.equal(place(), 'kept3+50', 'nothing moves under a fling');
  // The answer streams on meanwhile, below the reader.
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: 'writing' } });
  await settle();
  await rest();
  assert.equal(place(), 'kept3+50');
  assert.match(tx.textContent, /second0.*second19.*kept0.*kept29.*writing/s);
  await tx.fire('scroll');
  await rest();
  assert.equal(asked.length, 1, 'the scroll it makes is not the reader nearing the top');
  stream.fire('record', { type: 'message_update', assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: ' more' } });
  await settle();
  assert.match(tx.textContent, /second0.*kept29.*writing more/s);
  assert.equal(place(), 'kept3+50');
  await scrollTo(0);
  await rest();
  assert.deepEqual(asked, ['e90', 'e40']);
  assert.equal(place(), 'second0+0');
  await scrollTo(0);
  await rest();
  assert.equal(place(), 'first0+0', 'the first message');
  assert.equal(asked.length, 2, 'nothing before it');
  assert.doesNotMatch(tx.textContent, /Loading/);
});

test('a page never goes in under the reader’s finger', async (t) => {
  const { tx, rest, place } = await compacted(t, { pages: [pageOf([{ role: 'user', content: 'old' }], null)] });
  await tx.fire('touchstart');
  tx.scrollTop = 100;
  await tx.fire('scroll');
  await rest();
  assert.doesNotMatch(tx.textContent, /old/);
  await tx.fire('touchend');
  await rest();
  assert.match(tx.textContent, /old.*kept0/s);
  assert.equal(place(), 'kept1+0');
});

test('a conversation too short to scroll reads back until it does', async (t) => {
  const older = (n, name) => Array.from({ length: n }, (_, i) => ({ role: 'user', content: `${name}${i}` }));
  const { tx, asked, rest } = await compacted(t, { rows: 2, pages: [
    pageOf([{ role: 'custom', display: false, content: 'hidden' }], 'e50'), pageOf(older(30, 'old'), 'e20')] });
  await rest();
  await rest();
  assert.deepEqual(asked, ['e90', 'e50']);
  assert.equal(tx.scrollTop, 2500, 'still at its end');
});

test('a page that fails says so and is asked for again only by the reader', async (t) => {
  const { tx, asked, scrollTo, rest, place } = await compacted(t, { pages: [
    { type: 'response', success: false, error: 'could not read it' }, pageOf([{ role: 'user', content: 'old' }], null)] });
  await scrollTo(100);
  await rest();
  assert.match(tx.textContent, /Couldn’t load the earlier messages: could not read it/);
  await scrollTo(120);
  await rest();
  assert.equal(asked.length, 1);
  await buttonNamed(tx, 'Try again').click();
  await rest();
  assert.deepEqual(asked, ['e90', 'e90']);
  assert.match(tx.textContent, /old.*kept0/s);
  assert.doesNotMatch(tx.textContent, /Couldn’t load/);
  assert.equal(place(), 'kept1+20');
});

test('a page a new snapshot overtakes is dropped', async (t) => {
  let arrive;
  const late = new Promise((resolve) => { arrive = () => resolve(answer(pageOf([{ role: 'user', content: 'stale' }], 'e10'))); });
  const { tx, asked, scrollTo, rest, snapshot } = await compacted(t, { pages: [() => late, pageOf([{ role: 'user', content: 'fresh' }], null)] });
  await scrollTo(0);
  snapshot('e95');
  await settle();
  arrive();
  await rest();
  assert.doesNotMatch(tx.textContent, /stale|Loading/);
  await scrollTo(0);
  await rest();
  assert.deepEqual(asked, ['e90', 'e95']);
  assert.match(tx.textContent, /fresh.*kept0/s);
});

test('without a cursor the transcript ends where the snapshot does', async (t) => {
  const { tx, asked, scrollTo, rest, snapshot } = await compacted(t);
  snapshot(null);
  await settle();
  await scrollTo(0);
  await rest();
  assert.deepEqual(asked, []);
  assert.equal(ofClass(tx, 'earlier').length, 0);
});

test('a folded run of calls stays folded when its first ones come from an earlier page', async (t) => {
  const calls = (...ids) => ({ role: 'assistant', content: ids.map((id) => ({ type: 'toolCall', id, name: 'read', arguments: { path: id } })) });
  const { root, stream, tx, rest } = await compacted(t, { pages: [pageOf([calls('a', 'b')], null)] });
  stream.fire('snapshot', { messages: [calls('c', 'd')], state: {}, questions: [] });
  await settle();
  await ofClass(root, 'steps')[0].click();
  stream.fire('snapshot', { messages: [calls('c', 'd')], state: {}, questions: [], historyBefore: 'e3' });
  await settle();
  await rest();
  assert.equal(ofClass(tx, 'tool').length, 4);
  assert.deepEqual(ofClass(tx, 'tool').map((row) => hasClass(row, 'collapsed')), [true, true, true, true]);
  await ofClass(root, 'steps')[0].click();
  assert.deepEqual(ofClass(tx, 'tool').map((row) => hasClass(row, 'collapsed')), [false, false, false, false]);
});

test('the images of an earlier page take their room before they load', () => {
  assert.match(rule('.shots.held .shot img'), /width: 240px; height: 180px/);
  const { c, loadSnapshot, prepend } = transcriptModel();
  const image = { type: 'image', mimeType: 'image/png', ref: 'r' };
  loadSnapshot({ messages: [{ role: 'user', content: [image] }], historyBefore: 'e2' });
  prepend({ messages: [{ role: 'user', content: [image] }], historyBefore: null });
  assert.deepEqual(c.items.map((i) => Boolean(i.held)), [true, false]);
});

// What the agent thinks, and what it says between its tools (providers send
// that as a thought too): left out, a long turn read as a stuck one.
const thinking = (text) => ({ role: 'assistant', content: [{ type: 'thinking', thinking: text }] });
const thoughtRows = (root) => ofClass(ofClass(root, 'tx')[0], 'thought');
const thoughtsOf = (root) => thoughtRows(root).map((row) => [textOf(ofClass(row, 'thought-text')[0]), row.getAttribute('aria-expanded')]);
const thinks = (stream, type, extra) => stream.fire('record', { type: 'message_update', assistantMessageEvent: { type, contentIndex: 0, ...extra } });

test('a thought shows as it is written, apart from the answer; written, it folds, and one opened stays open while the answer goes on', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Long', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  thinks(stream, 'thinking_start');
  await settle();
  assert.equal(thoughtRows(root).length, 0, 'nothing written yet: nothing shows');
  assert.equal(classed(root, 'say').length, 0);
  thinks(stream, 'thinking_delta', { delta: 'I am reading ' });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['I am reading', 'true']], 'whole while it is written');
  thinks(stream, 'thinking_delta', { delta: 'the build log.' });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['I am reading the build log.', 'true']]);
  assert.equal(textOf(ofClass(thoughtRows(root)[0], 'eyebrow')[0]), 'Thinking…');
  thinks(stream, 'thinking_end', { content: 'I am reading the build log.' });
  thinks(stream, 'text_start', { contentIndex: 1 });
  thinks(stream, 'text_delta', { contentIndex: 1, delta: 'It is' });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['I am reading the build log.', 'false']], 'folded once written');
  assert.equal(textOf(ofClass(thoughtRows(root)[0], 'eyebrow')[0]), 'Thought');
  await thoughtRows(root)[0].click();
  assert.equal(thoughtsOf(root)[0][1], 'true');
  thinks(stream, 'text_delta', { contentIndex: 1, delta: ' fixed.' });
  await settle();
  assert.equal(thoughtsOf(root)[0][1], 'true', 'open while more text arrives');
  stream.fire('record', { type: 'message_end', message: { role: 'assistant', content: [...thinking('I am reading the build log.').content, { type: 'text', text: 'It is fixed.' }] } });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['I am reading the build log.', 'true']]);
  const [said] = classed(root, 'say');
  assert.equal(textOf(ofClass(said, 'md')[0]), 'It is fixed.', 'the answer holds no thought');
  assert.ok(textOf(said).indexOf('reading') < textOf(said).indexOf('It is fixed.'), 'in the order written');
  await thoughtRows(root)[0].click();
  assert.equal(thoughtsOf(root)[0][1], 'false');
  assert.match(rule('.thought'), /min-height: 44px/);
  assert.match(rule('.thought[aria-expanded=false] .thought-text'), /-webkit-line-clamp: 5/);
});

// This phone's storage for one test: what it holds, or null when it refuses.
function phoneStorage(t, kept = new Map()) {
  const before = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const refuse = () => { throw new Error('refused'); };
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: kept
    ? { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v), removeItem: (k) => kept.delete(k) }
    : { getItem: refuse, setItem: refuse, removeItem: refuse } });
  t.after(() => {
    app.showThoughts(true);
    if (before) Object.defineProperty(globalThis, 'localStorage', before);
    else delete globalThis.localStorage;
  });
  return kept;
}

test('Settings has a switch for the thoughts, on unless it was turned off on this phone', async (t) => {
  const kept = phoneStorage(t);
  const { root } = await openSettings(t);
  const [toggle] = all(root).filter((n) => n.getAttribute?.('role') === 'switch');
  assert.equal(textOf(byTag(toggle, 'B')[0]), 'Thinking in the chat');
  assert.equal(toggle.getAttribute('aria-checked'), 'true');
  await toggle.click();
  assert.equal(toggle.getAttribute('aria-checked'), 'false');
  assert.deepEqual([...kept.values()], ['hidden']);
  await toggle.click();
  assert.equal(toggle.getAttribute('aria-checked'), 'true');
  assert.equal(kept.size, 0, 'the default keeps nothing');
});

test('thoughts turned off show nowhere, written or being written, even when the phone keeps nothing', async (t) => {
  phoneStorage(t, null);
  app.showThoughts(false);
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Long', cwd: '/work/x' });
  const answered = { role: 'assistant', content: [...thinking('why').content, { type: 'text', text: 'Because.' }] };
  stream.fire('snapshot', { messages: [answered, thinking('more')], state: { isStreaming: true }, questions: [] });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  thinks(stream, 'thinking_delta', { delta: 'and then' });
  await settle();
  assert.equal(thoughtRows(root).length, 0);
  assert.deepEqual(classed(root, 'say').map((el) => textOf(el)), ['Because.'], 'only the answer');
});

test('opening a thought reveals its beginning, and the transcript stays there', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'idle', title: 'Long', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [thinking('long')], state: {}, questions: [] });
  await settle();
  const tx = ofClass(root, 'tx')[0];
  tx.bounds = { top: 100, bottom: 600 };
  tx.scrollTop = 500;
  const [row] = thoughtRows(root);
  row.bounds = { top: 380, bottom: 1300 };
  await row.click();
  assert.equal(tx.scrollTop, 780);
  await row.click();
  assert.equal(tx.scrollTop, 780, 'folding does not force a scroll');
});

test('a thought is cut at 16,000 characters, never in half of one, from a snapshot or as it is written, and an empty one shows nothing', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Long', cwd: '/work/x' });
  const answered = { role: 'assistant', content: [...thinking(' ').content, { type: 'text', text: 'Done.' }] };
  stream.fire('snapshot', { messages: [thinking('a'.repeat(20000)), answered, thinking('')], state: { isStreaming: true }, questions: [] });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  for (let i = 0; i < 5; i++) thinks(stream, 'thinking_delta', { delta: 'b'.repeat(5000) });
  await settle();
  assert.deepEqual(thoughtsOf(root), [[`${'a'.repeat(16_000)}…`, 'false'], [`${'b'.repeat(16_000)}…`, 'true']]);
  assert.deepEqual(classed(root, 'say').map((el) => ofClass(el, 'thought').length), [1, 0, 1]);
});

test('a character that takes two places is not cut in half', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'idle', title: 'Long', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [thinking(`a${'🙂'.repeat(9000)}`)], state: {}, questions: [] });
  await settle();
  assert.ok(thoughtsOf(root)[0][0].endsWith('🙂…'));
});

test('a thought cut while it is written takes no more text', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Long', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  for (const delta of ['a'.repeat(15_999), '🙂', 'b']) thinks(stream, 'thinking_delta', { delta });
  await settle();
  assert.equal(thoughtsOf(root)[0][0], `${'a'.repeat(15_999)}…`);
});

test('a reconnection keeps the thought opened and focused, unless the session holds another conversation', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'idle', title: 'Long', cwd: '/work/x' });
  const says = async (text, sessionFile) => {
    stream.fire('snapshot', { messages: [thinking(text)], state: { sessionFile }, questions: [] });
    await settle();
  };
  await says('one', '/a.jsonl');
  thoughtRows(root)[0].focus();
  await thoughtRows(root)[0].click();
  await says('one', '/a.jsonl');
  assert.deepEqual(thoughtsOf(root), [['one', 'true']]);
  assert.equal(document.activeElement, thoughtRows(root)[0]);
  await says('other', '/b.jsonl');
  assert.deepEqual(thoughtsOf(root), [['other', 'false']]);
  assert.notEqual(document.activeElement, thoughtRows(root)[0]);
});

test('a thought written whole folds at once, and keeps the focus while its message goes on', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's8', state: 'working', title: 'Long', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  thinks(stream, 'thinking_delta', { delta: 'why' });
  thinks(stream, 'thinking_end', { content: 'why' });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['why', 'false']]);
  assert.equal(textOf(ofClass(thoughtRows(root)[0], 'eyebrow')[0]), 'Thought');
  const before = thoughtRows(root)[0];
  before.focus();
  await before.click();
  thinks(stream, 'text_delta', { contentIndex: 1, delta: 'So' });
  await settle();
  const [after] = thoughtRows(root);
  assert.notEqual(after, before, 'its message was drawn again');
  assert.equal(document.activeElement, after);
  assert.equal(after.getAttribute('aria-expanded'), 'true');
});

test('thoughts and text show in the order they were written, and hidden thoughts leave the text as one', async (t) => {
  t.after(() => app.showThoughts(true));
  const content = [{ type: 'text', text: 'Before.' }, { type: 'thinking', thinking: 'Reason' }, { type: 'text', text: 'After.' }, { type: 'text', text: 'End.' }];
  const parts = () => app.renderItem({ kind: 'assistant', id: 'say-0', blocks: app.blocksOf(content), streaming: false, error: null }).children;
  page(t);
  assert.deepEqual(parts().map(textOf), ['Before.', 'ThoughtReason', 'After.End.']);
  app.showThoughts(false);
  assert.deepEqual(parts().map(textOf), ['Before.After.End.']);
});

test('a thought opened stays open under an earlier page and in a snapshot that starts at the same place, and opens no other', async (t) => {
  const { root, stream, tx, rest } = await compacted(t, { pages: [pageOf([thinking('older'), thinking('old')], null)] });
  const latest = { messages: [thinking('first'), { role: 'user', content: 'go on' }, thinking('second')], state: {}, questions: [], historyBefore: 'e5' };
  stream.fire('snapshot', latest);
  await settle();
  await thoughtRows(root)[0].click();
  await rest();
  assert.match(tx.textContent, /older.*old.*first.*second/s);
  assert.deepEqual(thoughtsOf(root), [['older', 'false'], ['old', 'false'], ['first', 'true'], ['second', 'false']]);
  // Written after a notice, which no snapshot holds.
  stream.fire('record', { type: 'extension_ui_request', method: 'notify', message: 'Saved' });
  stream.fire('record', { type: 'message_start', message: { role: 'assistant', content: [] } });
  stream.fire('record', { type: 'message_end', message: thinking('third') });
  await settle();
  await thoughtRows(root)[4].click();
  assert.deepEqual(thoughtsOf(root).slice(2), [['first', 'true'], ['second', 'false'], ['third', 'true']]);
  const more = [...latest.messages, thinking('third'), thinking('fourth')];
  stream.fire('snapshot', { ...latest, messages: more });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['first', 'true'], ['second', 'false'], ['third', 'true'], ['fourth', 'false']]);
  stream.fire('snapshot', { ...latest, messages: more.slice(2), historyBefore: 'e9' });
  await settle();
  assert.deepEqual(thoughtsOf(root), [['second', 'false'], ['third', 'false'], ['fourth', 'false']], 'one that starts elsewhere forgets them');
});

test('releasing the mouse outside the transcript ends the drag before a resize', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = page(t, [studio([{ id: 'mouse', state: 'working', title: 'Busy', cwd: '/work/x' }])]);
  const outside = new EventTarget();
  document.addEventListener = outside.addEventListener.bind(outside);
  document.removeEventListener = outside.removeEventListener.bind(outside);
  let resize;
  globalThis.ResizeObserver = class { constructor(fn) { resize = fn; } observe() {} disconnect() {} };
  const view = app.conversation('m', 'mouse');
  env.leaves.push(() => view.leave());
  const tx = ofClass(env.root, 'tx')[0];
  Object.assign(tx, { scrollHeight: 3000, clientHeight: 700 });
  resize();
  t.mock.timers.tick(1000);
  const pointer = { pointerType: 'mouse', pointerId: 1 };
  await tx.fire('pointerdown', pointer);
  tx.scrollTop = 2000;
  await tx.fire('scroll');
  outside.dispatchEvent(Object.assign(new Event('pointerup'), pointer));
  t.mock.timers.tick(50);
  tx.clientHeight = 500;
  resize();
  tx.scrollTop = 0;
  await tx.fire('scroll');
  assert.equal(tx.scrollTop, 2200, 'restore the 300px gap after the resize');
});

test('a tap on transcript text dismisses the composer without disturbing selection or controls', async (t) => {
  const { root } = conversationOf(t, { id: 'tap', state: 'idle', title: 'Tap', cwd: '/work/x' });
  const tx = classed(root, 'tx')[0];
  const field = byTag(classed(root, 'composer')[0], 'TEXTAREA')[0];
  field.focus();
  field.blur = () => { document.activeElement = null; };
  const target = new Dom('p');
  const selection = { isCollapsed: false };
  document.getSelection = () => selection;
  await tx.fire('click', { target });
  assert.equal(document.activeElement, field, 'selecting text');
  selection.isCollapsed = true;
  await tx.fire('touchmove', { target });
  await tx.fire('touchend', { target });
  assert.equal(document.activeElement, field, 'scrolling');
  // A whole selector: `textarea` must not pass for `a`.
  const link = { closest: (selector) => selector.split(',').map((s) => s.trim()).includes('a') ? link : null };
  await tx.fire('click', { target: link });
  assert.equal(document.activeElement, field, 'link');
  await tx.fire('click', { target });
  assert.equal(document.activeElement, null, 'plain text');
});

test('the composer’s field keeps the height set as it grows; alone in its row it fills the width', () => {
  assert.match(rule('.box textarea'), /flex: none/);
  assert.match(rule('.composer.bot textarea'), /flex: 1/, 'beside Send it fills the row');
  assert.match(rule('html.tight .composer textarea'), /flex: 1/);
});

test('one action in the composer: Stop while the agent works and nothing is typed, Send otherwise', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's1', state: 'working', title: 'Busy', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settle();
  const act = classed(root, 'act')[0];
  assert.equal(act.getAttribute('aria-label'), 'Stop the agent');
  const box = classed(root, 'composer')[0];
  const field = all(box).find((n) => n.tagName === 'TEXTAREA');
  field.value = 'steer left';
  await field.fire('input');
  assert.equal(act.getAttribute('aria-label'), 'Send to the running agent');
  assert.equal(all(root).filter((n) => String(n.className).split(' ').includes('stop')).length, 0, 'no separate Stop button');
});

// A working session with `steering` and `followUp` queued, whose agent answers
// each command with `reply(command)` (thrown: refused); `sent` is every command.
async function queuedOf(t, { steering = [], followUp = [] }, reply = () => ({})) {
  app.useTexts(botCatalog);
  const env = conversationOf(t, { id: 's1', state: 'working', title: 'Busy', cwd: '/work/x' });
  env.stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settle();
  const sent = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    if (path !== 'api/command') return answer({});
    const { command } = JSON.parse(options.body);
    if (!['clear_queue', 'abort', 'steer', 'follow_up', 'prompt'].includes(command.type)) return answer({});
    sent.push(command);
    return reply(command);
  });
  env.stream.fire('record', { type: 'queue_update', steering, followUp });
  await settle();
  const field = byTag(classed(env.root, 'composer')[0], 'TEXTAREA')[0];
  return { ...env, sent, field, rows: () => byTag(classed(env.root, 'queued')[0], 'LI').map(textOf) };
}
// What `clear_queue` answers: Pi's whole reply, its texts in `data`.
const taken = (steering, followUp = []) => answer({ type: 'response', success: true, data: { steering, followUp } });
const refusal = (error) => answer({ error }, 409);

test('editing a queued message brings it to the composer ahead of the draft and queues the others again in order', async (t) => {
  const { root, stream, sent, field } = await queuedOf(t, { steering: ['one', 'two', 'three'], followUp: ['later'] },
    (x) => (x.type === 'clear_queue' ? taken(['one', 'two', 'three'], ['later']) : answer({})));
  field.value = 'my draft';
  await buttonNamed(root, 'Edit queued message: two').click();
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }, { type: 'steer', message: 'one' }, { type: 'steer', message: 'three' }, { type: 'follow_up', message: 'later' }]);
  assert.equal(field.value, 'two\n\nmy draft');
  stream.fire('record', { type: 'queue_update', steering: ['one', 'three'], followUp: ['later'] });
  await settle();
  assert.match(textOf(classed(root, 'queued')[0]), /3 queued/);
});

test('a queued message delivered before its edit is not invented: the rest is queued again and the draft stays', async (t) => {
  const { root, sent, field } = await queuedOf(t, { steering: ['same', 'same'] },
    (x) => (x.type === 'clear_queue' ? taken(['same']) : answer({})));
  field.value = 'my draft';
  await all(root).filter((n) => n.getAttribute?.('aria-label') === 'Edit queued message: same')[0].click();
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }, { type: 'steer', message: 'same' }]);
  assert.equal(field.value, 'my draft');
  assert.match(root.textContent, /That message was already sent/);
});

test('an edit that finds the turn over sends nothing: every message waits in the composer, the edited one first', async (t) => {
  let release;
  const { root, stream, sent, field } = await queuedOf(t, { steering: ['one', 'two'] }, () => new Promise((resolve) => { release = resolve; }));
  const editing = buttonNamed(root, 'Edit queued message: two').click();
  await settle();
  stream.fire('record', { type: 'agent_end', messages: [] });
  await settle();
  release(taken(['one', 'two']));
  await editing;
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }]);
  assert.equal(field.value, 'two\n\none');
});

test('a message refused when queued again waits in the composer, and a failed edit leaves the queue as it was', async (t) => {
  let broken = false;
  const { root, stream, sent, field, rows } = await queuedOf(t, { steering: ['one', 'two'] },
    (x) => (broken || x.type === 'steer' ? refusal('the agent said no') : taken(['one', 'two'])));
  await buttonNamed(root, 'Edit queued message: two').click();
  await settle();
  assert.equal(field.value, 'one\n\ntwo');
  assert.match(root.textContent, /the agent said no/);
  stream.fire('record', { type: 'queue_update', steering: ['three'], followUp: [] });
  await settle();
  broken = true;
  await buttonNamed(root, 'Edit queued message: three').click();
  await settle();
  assert.deepEqual(rows(), ['threeEdit'], 'its row is back');
  assert.equal(field.value, 'one\n\ntwo');
  assert.deepEqual(sent.map((x) => x.type), ['clear_queue', 'steer', 'clear_queue']);
});

test('Send now stops the turn and sends everything queued as one new prompt', async (t) => {
  const { root, sent, field } = await queuedOf(t, { steering: ['one'], followUp: ['later'] },
    (x) => (x.type === 'clear_queue' ? taken(['one'], ['later']) : answer({})));
  field.value = 'my draft';
  await buttonNamed(root, 'Send now').click();
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }, { type: 'abort' }, { type: 'prompt', message: 'one\n\nlater' }]);
  assert.equal(field.value, 'my draft');
});

test('Send now keeps the messages in the composer when the turn could not be stopped', async (t) => {
  const { root, sent, field } = await queuedOf(t, { steering: ['one'] },
    (x) => (x.type === 'abort' ? refusal('the agent said no') : taken(['one'])));
  await buttonNamed(root, 'Send now').click();
  await settle();
  assert.deepEqual(sent.map((x) => x.type), ['clear_queue', 'abort']);
  assert.equal(field.value, 'one');
  assert.match(root.textContent, /Couldn't stop it: the agent said no/);
});

test('Stop puts the queued messages in the composer, unsent, and still stops when the queue can’t be read', async (t) => {
  let broken = false;
  const { root, sent, field } = await queuedOf(t, { steering: ['one'], followUp: ['later'] },
    (x) => (x.type !== 'clear_queue' ? answer({}) : broken ? refusal('unknown command') : taken(['one'], ['later'])));
  const stop = () => buttonNamed(root, 'Stop the agent').click();
  await stop();
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }, { type: 'abort' }]);
  assert.equal(field.value, 'one\n\nlater');
  field.value = '';
  await field.fire('input');
  broken = true;
  sent.length = 0;
  await stop();
  await settle();
  assert.deepEqual(sent, [{ type: 'clear_queue' }, { type: 'abort' }]);
  assert.equal(field.value, '');
});

test('a tap edits the message it was shown on, though the queue moved before the row was drawn again', async (t) => {
  const { root, stream, sent, field } = await queuedOf(t, { steering: ['one', 'two'] },
    (x) => (x.type === 'clear_queue' ? taken(['two']) : answer({})));
  const row = buttonNamed(root, 'Edit queued message: two');
  stream.fire('record', { type: 'queue_update', steering: ['two'], followUp: [] });
  await row.click();
  await settle();
  assert.equal(field.value, 'two');
  assert.deepEqual(sent, [{ type: 'clear_queue' }]);
});

test('a photo still queued after a failed edit keeps its warning', async (t) => {
  const { root, stream } = await queuedOf(t, {}, (x) => (x.type === 'clear_queue' ? refusal('no') : answer({})));
  globalThis.FileReader = class { readAsDataURL() { this.result = 'data:image/png;base64,AA=='; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  const picker = byTag(root, 'INPUT').find((n) => n.getAttribute('type') === 'file');
  for (const fn of picker.listeners.change) fn({ target: { files: [{ name: 'p.png', type: 'image/png', size: 8 }], value: '' } });
  await settle();
  await classed(root, 'composer')[0].fire('submit');
  await settle();
  // The answer to the send may arrive before its record.
  stream.fire('record', { type: 'queue_update', steering: ['one', ''], followUp: [] });
  await settle();
  const warned = () => /Queued photos are lost/.test(root.textContent);
  assert.ok(warned());
  await buttonNamed(root, 'Edit queued message: one').click();
  await settle();
  assert.ok(warned());
});

test('a send and the queue wait for each other, so no message is taken twice', async (t) => {
  let release;
  const { root, sent, field } = await queuedOf(t, { steering: ['one'] },
    (x) => new Promise((resolve) => { release = () => resolve(x.type === 'clear_queue' ? taken(['one']) : answer({})); }));
  const composer = classed(root, 'composer')[0];
  const row = buttonNamed(root, 'Edit queued message: one');
  const now = buttonNamed(root, 'Send now');
  field.value = 'two';
  const sending = composer.fire('submit');
  await settle();
  row.click();
  now.click();
  await settle();
  assert.deepEqual(sent, [{ type: 'steer', message: 'two' }]);
  release();
  await sending;
  await settle();
  buttonNamed(root, 'Send now').click();
  await settle();
  field.value = 'three';
  composer.fire('submit');
  await settle();
  assert.deepEqual(sent.slice(1), [{ type: 'clear_queue' }]);
});

test('messages taken out of the queue and refused after leaving wait in the composer of the next visit', async (t) => {
  let release;
  const { root, view, field } = await queuedOf(t, { steering: ['one', 'two'] },
    (x) => (x.type === 'clear_queue' ? new Promise((resolve) => { release = resolve; }) : x.message === 'one' ? refusal('no') : answer({})));
  field.value = '';
  const editing = buttonNamed(root, 'Edit queued message: two').click();
  await settle();
  view.leave();
  release(taken(['one', 'two']));
  await editing;
  await settle();
  const again = () => {
    const visit = app.conversation('m', 's1');
    const { value } = byTag(classed(root, 'composer')[0], 'TEXTAREA')[0];
    visit.leave();
    return value;
  };
  assert.equal(again(), 'one');
  assert.equal(again(), 'one', 'until it is sent');
});

test('a text refused after its conversation was opened again reaches that screen', async (t) => {
  let release;
  const { root, view, stream, sources, leaves } = await queuedOf(t, { steering: ['one', 'two'] },
    (x) => (x.type === 'clear_queue' ? new Promise((resolve) => { release = resolve; }) : refusal('no')));
  const editing = buttonNamed(root, 'Edit queued message: two').click();
  await settle();
  view.leave();
  t.mock.timers.enable({ apis: ['setInterval'] });
  const visit = app.conversation('m', 's1');
  leaves.push(() => visit.leave());
  const again = sources.filter((s) => s.url.startsWith('api/session')).at(-1);
  assert.notEqual(again, stream);
  again.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  const field = byTag(classed(root, 'composer')[0], 'TEXTAREA')[0];
  field.value = 'draft';
  release(taken(['one', 'two']));
  await editing;
  await settle();
  t.mock.timers.tick(1000);
  assert.equal(field.value, 'one\n\ntwo\n\ndraft');
  assert.equal(classed(root, 'act')[0].dataset.mode, 'send');
});

test('a text that comes back while another is being sent waits for it, so the one sent is not kept', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const { root } = conversationOf(t, { id: 's1', state: 'idle', title: 'Idle', cwd: '/work/x' });
  let answered;
  t.mock.method(globalThis, 'fetch', async (path) => (path === 'api/command' ? new Promise((resolve) => { answered = () => resolve(answer({ success: true })); }) : answer({})));
  const composer = classed(root, 'composer')[0];
  const field = byTag(composer, 'TEXTAREA')[0];
  field.value = 'new';
  const sending = composer.fire('submit');
  await settle();
  app.state.unsent.set('m\ns1', ['old']);
  t.mock.timers.tick(1000);
  assert.equal(field.value, 'new');
  answered();
  await sending;
  await settle();
  t.mock.timers.tick(1000);
  assert.equal(field.value, 'old');
});

test('a draft typed while the agent restarts is kept on leaving, and the command is not', async (t) => {
  const { root, view } = conversationOf(t, { id: 's1', state: 'idle', title: 'Idle', cwd: '/work/x' });
  t.mock.method(globalThis, 'fetch', async (path) => (path === 'api/restart' ? new Promise(() => {}) : answer({})));
  const composer = () => classed(root, 'composer')[0];
  const field = () => byTag(composer(), 'TEXTAREA')[0];
  let visit = view;
  for (const [typed, kept] of [['/reload', ''], ['next task', 'next task']]) {
    field().value = '/reload';
    composer().fire('submit');
    await settle();
    field().value = typed;
    visit.leave();
    visit = app.conversation('m', 's1');
    assert.equal(field().value, kept);
  }
  visit.leave();
});

test('Send now says why when the queue can’t be taken out', async (t) => {
  const { root } = await queuedOf(t, { steering: ['one'] }, (x) => (x.type === 'clear_queue' ? refusal('not now') : answer({})));
  await buttonNamed(root, 'Send now').click();
  await settle();
  assert.match(root.textContent, /not now/);
});

test('what is typed and not sent waits for the next visit, and what was sent does not', async (t) => {
  let answered;
  const { root, view } = conversationOf(t, { id: 's1', state: 'idle', title: 'Idle', cwd: '/work/x' });
  const composer = () => classed(root, 'composer')[0];
  const field = () => byTag(composer(), 'TEXTAREA')[0];
  const send = (reply) => t.mock.method(globalThis, 'fetch', async (path) => (path === 'api/command' ? new Promise((resolve) => { answered = () => resolve(reply); }) : answer({})));
  field().value = 'half a thought';
  view.leave();
  let visit = app.conversation('m', 's1');
  assert.equal(field().value, 'half a thought');
  assert.equal(classed(root, 'act')[0].className.includes('idle'), false, 'ready to send');
  for (const [reply, kept] of [[refusal('no'), 'half a thought'], [answer({ success: true }), '']]) {
    send(reply);
    const sending = composer().fire('submit');
    await settle();
    visit.leave();
    answered();
    await sending;
    await settle();
    visit = app.conversation('m', 's1');
    assert.equal(field().value, kept);
  }
  visit.leave();
});

test('nothing is sent ahead of the queue while an edit waits, and leaving the screen queues every message again', async (t) => {
  let release;
  const { root, view, sent, field } = await queuedOf(t, { steering: ['one', 'two'] },
    (x) => (x.type === 'clear_queue' ? new Promise((resolve) => { release = resolve; }) : answer({})));
  const editing = buttonNamed(root, 'Edit queued message: one').click();
  await settle();
  field.value = 'too early';
  await classed(root, 'composer')[0].fire('submit');
  assert.deepEqual(sent, [{ type: 'clear_queue' }]);
  view.leave();
  release(taken(['one', 'two']));
  await editing;
  await settle();
  assert.deepEqual(sent.slice(1), [{ type: 'steer', message: 'one' }, { type: 'steer', message: 'two' }]);
});

test('a photo attached while the agent works turns Stop into Send: the tap sends it as a steer and never stops the agent', async (t) => {
  // The picked file read as a browser reads it, to the bytes of `pic()`.
  globalThis.FileReader = class { readAsDataURL(file) { this.result = `data:${file.type};base64,${PNG}`; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  const { root, stream } = conversationOf(t, { id: 's1', state: 'working', title: 'Busy', cwd: '/work/x' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await settle();
  const act = classed(root, 'act')[0];
  const picker = byTag(root, 'INPUT').find((n) => n.getAttribute('type') === 'file');
  const attach = async () => {
    for (const fn of picker.listeners.change) fn({ target: { files: [{ name: 'shot.png', type: 'image/png', size: 8 }], value: '' } });
    await settle();
  };
  const commands = () => globalThis.fetch.mock.calls
    .filter(({ arguments: [path] }) => path === 'api/command')
    .map(({ arguments: [, request] }) => JSON.parse(request.body).command);
  assert.equal(act.getAttribute('aria-label'), 'Stop the agent');
  await attach();
  assert.equal(act.getAttribute('aria-label'), 'Send to the running agent', 'a photo is something to send');
  // The tap as a browser runs it: the button's click, then the form's submit unless stopped.
  const before = commands().length; // the screen's own get_state and stats reads
  let stopped = false;
  await Promise.all(act.listeners.click.map((fn) => fn({ type: 'click', currentTarget: act, preventDefault() { stopped = true; } })));
  if (!stopped) await classed(root, 'composer')[0].fire('submit');
  await settle();
  assert.deepEqual(commands().slice(before), [{ type: 'steer', message: '', images: [pic()] }]);
  assert.equal(commands().some((x) => x.type === 'abort'), false, 'the agent is not stopped');
  // Removing the last photo, with nothing typed, gives Stop back.
  await attach();
  assert.equal(act.getAttribute('aria-label'), 'Send to the running agent');
  await buttonNamed(root, 'Remove image 1').click();
  assert.equal(act.getAttribute('aria-label'), 'Stop the agent');
});

// The working line says what the Inbox says: a session whose agent waits on a
// subagent or a background process is working, with no turn of its own running.
test('the working line shows while the Inbox says Working with no turn running, the composer still sends a prompt, and the line goes when the Inbox stops saying it', async (t) => {
  const busy = { id: 's7', state: 'working', title: 'Waits on a worker', since: Date.now() - 60000, cwd: '/work/x' };
  const { root, stream, view } = conversationOf(t, busy);
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'the Inbox says Working: so does the conversation');
  assert.equal(textOf(all(strip).find((n) => n.getAttribute?.('role') === 'status')), 'Working');
  // What is sent is a prompt, not a steer: no turn of the agent's own runs.
  const act = classed(root, 'act')[0];
  assert.equal(act.getAttribute('aria-label'), 'Send');
  const field = all(classed(root, 'composer')[0]).find((n) => n.tagName === 'TEXTAREA');
  assert.equal(field.placeholder, 'Message the agent…');
  field.value = 'and then the docs';
  await field.fire('input');
  assert.equal(act.getAttribute('aria-label'), 'Send');
  const commands = () => globalThis.fetch.mock.calls
    .filter(({ arguments: [path] }) => path === 'api/command')
    .map(({ arguments: [, request] }) => JSON.parse(request.body).command);
  const before = commands().length; // the screen's own reads
  await classed(root, 'composer')[0].fire('submit');
  await settle();
  assert.deepEqual(commands().slice(before), [{ type: 'prompt', message: 'and then the docs' }]);
  app.state.machines = [studio([{ ...busy, state: 'idle' }])];
  view.machines();
  assert.equal(strip.hidden, true, 'the Inbox says it is done: the line goes');
});

// Once the host goes quiet the Inbox no longer says Working: neither does the
// conversation, unless a turn of the agent's own runs.
test('the working line the Inbox gave goes when the host goes quiet, and a running turn keeps it', async (t) => {
  const busy = { id: 's8', state: 'working', title: 'Waits on a worker', since: Date.now() - 60000, cwd: '/work/x' };
  const { root, stream, view } = conversationOf(t, busy);
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'connected, the Inbox says Working');
  Object.assign(app.state, { linked: false, tried: true });
  view.machines();
  assert.equal(strip.hidden, true, 'the Inbox no longer says Working: the line goes');
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: true }, questions: [] });
  await settle();
  assert.equal(strip.hidden, false, 'a turn of its own runs: the line stays');
});

// The Inbox puts an unreachable machine's sessions in Offline, whatever state
// they were last in: the conversation doesn't say Working for them either.
test('the working line the Inbox gave goes when the session\'s machine is out of reach, and a running turn keeps it', async (t) => {
  const busy = { id: 's9', state: 'working', title: 'Waits on a worker', since: Date.now() - 60000, cwd: '/work/x' };
  const { root, stream, view } = conversationOf(t, busy);
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: false }, questions: [] });
  await settle();
  const strip = classed(root, 'strip')[0];
  assert.equal(strip.hidden, false, 'reachable, the Inbox says Working');
  app.state.machines = [studio([busy], { status: 'unreachable' })];
  view.machines();
  assert.equal(strip.hidden, true, 'the Inbox says Offline: the line goes');
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'port it' }], state: { isStreaming: true }, questions: [] });
  await settle();
  assert.equal(strip.hidden, false, 'a turn of its own runs: the line stays');
});

test('answering an approval leaves «Approved · time» where it was asked; denying leaves «Denied»', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's3', state: 'waiting', title: 'Prune', cwd: '/work/engram' });
  const ask = { id: 'q1', method: 'confirm', title: 'Run this command?', message: 'engram prune --older-than 90d' };
  stream.fire('snapshot', { messages: [{ role: 'user', content: 'prune' }], state: { isStreaming: true }, questions: [ask] });
  await settle();
  assert.equal(classed(root, 'trail').length, 0);
  await buttonNamed(root, 'Approve').click();
  await settle();
  const [trail] = classed(root, 'trail');
  assert.ok(trail, 'the decision stays in the transcript');
  assert.match(textOf(trail), /^Approved · .+ engram prune --older-than 90d$/);
  assert.equal(byTag(trail, 'TIME').length, 1, 'with its time');
  assert.equal(trail.getAttribute('role'), 'status');
  assert.ok(classed(classed(root, 'tx')[0], 'trail').length === 1, 'inside the conversation');
  stream.fire('resolved', { id: 'q1' });
  await settle();
  assert.equal(classed(root, 'ask').length, 0, 'the question card is gone');
  assert.equal(classed(root, 'trail').length, 1, 'the trail is not');
});

test('denying an approval leaves «Denied · time», marked as a refusal', async (t) => {
  const { root, stream } = conversationOf(t, { id: 's2', state: 'waiting', title: 'Other', cwd: '/work/b' });
  stream.fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [{ id: 'q2', method: 'confirm', title: 'Run?', message: 'rm -rf build' }] });
  await settle();
  await buttonNamed(root, 'Deny').click();
  await settle();
  const [denied] = classed(root, 'trail');
  assert.match(textOf(denied), /^Denied · /);
  assert.ok(denied.className.includes('bad'));
});

test('the approval trail renders for every way of answering', () => {
  fakeDom();
  const { answered } = transcriptModel();
  app.useTexts(botCatalog);
  const at = new Date(2026, 11, 10, 11, 6).getTime();
  const q = (method, message) => ({ req: { id: 'x', method, message } });
  const said = (item) => textOf(renderItem(item));
  assert.match(said(answered(q('confirm', 'npm publish'), { confirmed: true }, at)), /^Approved · .*11.*06.* npm publish$/);
  assert.match(said(answered(q('confirm', 'npm publish'), { confirmed: false }, at)), /^Denied · /);
  assert.match(said(answered(q('select', 'pick'), { value: 'All projects' }, at)), /^Answered · .* All projects$/);
  assert.match(said(answered(q('select', 'pick'), { cancelled: true }, at)), /^Dismissed · /);
  app.useTexts(null);
  delete globalThis.document; delete globalThis.Node;
});

test('a sheet has a grabber, makes the page inert, keeps Tab inside and gives focus back on Escape', (t) => {
  const { appEl } = page(t);
  const behind = new Dom('div');
  behind.className = 'screen';
  appEl.append(behind);
  const opener = new Dom('button');
  document.activeElement = opener;
  const events = [];
  document.addEventListener = (name, fn) => events.push([name, fn]);
  document.removeEventListener = (name, fn) => events.splice(events.findIndex(([n, f]) => n === name && f === fn), 1);
  const sheet = app.openSheet('Model', [new Dom('button'), new Dom('button')]);
  const back = appEl.children.find((n) => n.className.includes('sheet-back'));
  assert.equal(classed(back, 'grab').length, 1, 'a grabber');
  assert.equal(behind.inert, true, 'the page behind is inert');
  const key = (name, extra = {}) => { const e = { key: name, preventDefault() { this.prevented = true; }, ...extra }; events.forEach(([, fn]) => fn(e)); return e; };
  const stops = back.querySelectorAll('button, [href]');
  stops.at(-1).focus();
  assert.equal(key('Tab').prevented, true, 'Tab past the last control wraps');
  assert.equal(document.activeElement, stops[0]);
  assert.equal(key('Tab', { shiftKey: true }).prevented, true, 'Shift+Tab before the first wraps back');
  assert.equal(document.activeElement, stops.at(-1));
  key('Escape');
  assert.equal(behind.inert, false, 'the page is live again');
  assert.equal(document.activeElement, opener, 'focus goes back to what opened it');
  assert.equal(appEl.children.includes(back), false);
  void sheet;
});

// The search row the model sheet opens with. The models are the ones it already
// lists, and `route` answers them.
const modelList = [
  { id: 'opus-5.5', name: 'Opus 5.5', provider: 'anthropic', contextWindow: 200000, reasoning: true },
  { id: 'sonnet-5.5', name: 'Sonnet 5.5', provider: 'anthropic', contextWindow: 200000, reasoning: true, input: ['text', 'image'] },
  { id: 'gemini-3-flash', name: 'Gemini 3 Flash', provider: 'google', contextWindow: 1000000, input: ['text', 'image'] },
  { id: 'gemini-3-pro', name: 'Gemini 3 Pro', provider: 'google', contextWindow: 1000000, reasoning: true },
  { id: 'gpt-5.2', name: 'GPT-5.2', provider: 'openai', contextWindow: 400000, reasoning: true },
];
function listSheet(t, route) {
  const env = page(t, [studio([{ id: 's1', state: 'idle', title: 'Work', cwd: '/work/x' }])], route);
  const view = app.conversation('m', 's1');
  env.leaves.push(() => view.leave());
  const stream = env.sources.find((s) => s.url.startsWith('api/session'));
  return { ...env, view, stream };
}
const sheetBodyOf = (env) => ofClass(env.appEl, 'sheet-body')[0];
const listRows = (body) => byTag(body, 'LI').filter((li) => all(li).some((n) => n.tagName === 'BUTTON'));
const rowName = (li) => byTag(li, 'B')[0].textContent;
const shownRows = (body) => listRows(body).filter((li) => !li.hidden).map(rowName);
const shownHeads = (body) => ofClass(body, 'grp').filter((grp) => !grp.hidden).map((grp) => textOf(ofClass(grp, 'eyebrow')[0]));
const countLine = (body) => textOf(ofClass(body, 'count')[0]);
const searchField = (body) => byTag(body, 'INPUT')[0];
const clearField = (body) => byTag(ofClass(body, 'find')[0], 'BUTTON')[0];
const noMatch = (body) => ofClass(body, 'no-match')[0];
const typed = async (body, text) => {
  const input = searchField(body());
  input.value = text;
  await input.fire('input');
  return input;
};

test('the model sheet filters as the reader types, keeps only the provider headers with rows, and counts what is left', async (t) => {
  const sent = [];
  const env = listSheet(t, async (path, request) => {
    if (path === 'api/command' && request?.method === 'POST') {
      const { command } = JSON.parse(request.body);
      sent.push(command);
      if (command.type === 'get_available_models') return answer({ data: { models: modelList } });
    }
    return answer({ ok: true, success: true, data: {} });
  });
  env.stream.fire('snapshot', { messages: [], state: { model: { id: 'opus-5.5', name: 'Opus 5.5', provider: 'anthropic' }, isStreaming: false }, questions: [] });
  await settle();
  await buttonNamed(env.root, 'Model: Opus 5.5. Change it').click();
  await settle();
  const body = () => sheetBodyOf(env);
  assert.equal(textOf(byTag(ofClass(env.appEl, 'sheet-back')[0], 'H2')[0]), 'Model');
  // The row is a search: a field of its own, the count in words, and the clear control.
  assert.equal(ofClass(body(), 'find')[0].getAttribute('role'), 'search');
  assert.equal(searchField(body()).getAttribute('type'), 'search');
  assert.equal(searchField(body()).getAttribute('aria-label'), 'Search models');
  assert.equal(ofClass(body(), 'count')[0].getAttribute('role'), 'status');
  assert.equal(ofClass(body(), 'count')[0].getAttribute('aria-live'), 'polite');
  assert.equal(countLine(body()), '5 models');
  assert.deepEqual(shownHeads(body()), ['Claude', 'Gemini', 'OpenAI']);
  assert.equal(clearField(body()).hidden, true, 'nothing to clear yet');
  // The row stays under the sheet header, its field is 44 px and its text 16 px.
  assert.match(rule('.find'), /position: sticky/);
  assert.match(rule('.find label'), /height: 44px/);
  assert.match(rule('.find input'), /font-size: var\(--title-size\)/);
  // A name narrows the rows and takes the empty provider headers with it.
  await typed(body, 'gem');
  assert.deepEqual(shownRows(body()), ['Gemini 3 Flash', 'Gemini 3 Pro']);
  assert.deepEqual(shownHeads(body()), ['Gemini'], 'only the provider with rows is left');
  assert.equal(countLine(body()), '2 of 5 models · matching “gem”');
  assert.equal(clearField(body()).hidden, false);
  // A provider and an id are searched as well as the name.
  await typed(body, 'openai');
  assert.deepEqual(shownRows(body()), ['GPT-5.2']);
  assert.equal(countLine(body()), '1 of 5 models · matching “openai”');
  await typed(body, 'Gemini-3-Flash'.toLowerCase());
  assert.deepEqual(shownRows(body()), ['Gemini 3 Flash'], 'the id matches, in any case');
  // Clear puts every row back and gives the caret to the field.
  await clearField(body()).click();
  assert.deepEqual(shownRows(body()).length, 5);
  assert.deepEqual(shownHeads(body()), ['Claude', 'Gemini', 'OpenAI']);
  assert.equal(countLine(body()), '5 models');
  assert.equal(searchField(body()).value, '');
  assert.equal(document.activeElement, searchField(body()));
  // Nothing matches: the sheet says so and offers the way back.
  await typed(body, 'gpt-6');
  assert.deepEqual(shownRows(body()), []);
  assert.deepEqual(shownHeads(body()), []);
  assert.equal(countLine(body()), '0 of 5 models · matching “gpt-6”');
  assert.equal(noMatch(body()).hidden, false);
  assert.equal(textOf(byTag(noMatch(body()), 'H3')[0]), 'No model matches');
  assert.match(textOf(byTag(noMatch(body()), 'P')[0]), /“gpt-6”/);
  await buttonNamed(noMatch(body()), 'Show every model').click();
  assert.equal(noMatch(body()).hidden, true);
  assert.deepEqual(shownRows(body()).length, 5);
  // Applying one still works exactly as before, from the filtered list.
  await typed(body, 'gpt-5');
  await byTag(listRows(body()).find((li) => rowName(li) === 'GPT-5.2'), 'BUTTON')[0].click();
  await settle();
  assert.deepEqual(sent.filter((command) => command.type === 'set_model'), [{ type: 'set_model', provider: 'openai', modelId: 'gpt-5.2' }]);
  assert.equal(ofClass(env.appEl, 'sheet-back').length, 0, 'the sheet closes on the model it applied');
});

// Profiles. A session on `studio` whose Gentle Shell answers as its Desktop
// contract says (gentle-pi, docs/desktop-rpc.md): `shell` is its store, `on` what
// it answers instead to a method, `asked` every request made of it.
const OPUS = 'bridge/claude-opus-5-6';
const ASTRA = 'openai/gpt-6.3-astra';
const SOL = 'openai/gpt-6.2-sol';
const profileModels = [
  { provider: 'bridge', id: 'claude-opus-5-6', name: 'Opus 5.6', api: 'x', reasoning: true },
  { provider: 'openai', id: 'gpt-6.3-astra', name: 'Astra', api: 'openai-responses', reasoning: true },
  { provider: 'openai', id: 'gpt-6.2-sol', name: 'Sol', api: 'openai-responses', reasoning: true },
];
const profileAgents = ['gentle-ai-worker', 'gentle-ai-explore', 'jd-fix-agent', 'mine'];
const refusedWith = (code, message = code) => answer({ ok: false, error: { code, message } });
const lostAnswer = () => answer({ error: 'the session did not answer the request' }, 502);
const saves = (asked) => asked.filter(([method, params]) => method === 'save_profile' && params.draft.config).map(([, params]) => params);
const asksOf = (asked, wanted) => asked.filter(([method]) => method === wanted).map(([, params]) => params);
async function profilesPage(t, { profiles, active = 'work', workflow, binding = { kind: 'explicit', profile: 'fable', origin: 'session' }, on = {}, sessions = 1, models = () => answer({ success: true, data: { models: profileModels } }) } = {}) {
  const shell = { active, workflow, binding, profiles: profiles ?? {
    work: { orchestrator: { model: OPUS, thinking: 'high' }, 'gentle-ai-worker': { model: OPUS, thinking: 'high', later: { kept: 1 } }, 'jd-fix-agent': { model: SOL, thinking: 'low' }, elsewhere: { model: 'x/y' } },
    fable: { orchestrator: { model: ASTRA, thinking: 'high', tier: 'fast' } },
  } };
  const asked = [];
  const env = page(t, [studio(Array.from({ length: sessions }, (_, i) => ({ id: `s${i + 1}`, state: 'idle', title: 'Work', cwd: '/work/x' })))], async (path, request) => {
    if (path === 'api/command') {
      const { command } = JSON.parse(request.body);
      return command.type === 'get_available_models' ? models() : answer({ success: true, data: {} });
    }
    if (path !== 'api/desktop') return answer({ ok: true, data: {} });
    const { method, params } = JSON.parse(request.body);
    asked.push([method, params]);
    const other = await on[method]?.(params, shell);
    if (other) return other;
    if (method === 'get_config') return answer({ ok: true, data: { store: 'profiles', status: 'ok', value: { active: shell.active, profiles: shell.profiles, workflow: shell.workflow } } });
    if (method === 'get_profile_binding') return answer({ ok: true, data: shell.binding });
    if (method === 'list_agent_definitions') return answer({ ok: true, data: { agents: profileAgents.map((name) => ({ name })) } });
    if (method === 'save_profile') {
      if (!params.draft.config) return refusedWith('invalid_request', 'Invalid save_profile parameters');
      shell.profiles[params.profile] = params.draft.config;
      return answer({ ok: true, data: { profile: params.profile, status: 'saved', notes: [{ level: 'info', text: `Saved "${params.profile}".` }] } });
    }
    if (method === 'apply_profile') {
      shell.binding = { kind: 'explicit', profile: params.profile, origin: 'session' };
      return answer({ ok: true, data: { status: 'applied', notes: [] } });
    }
    return answer({ ok: true, data: {} });
  });
  const enter = async (session = 's1') => {
    const view = app.conversation('m', session);
    env.leaves.push(() => view.leave());
    env.sources.at(-1).fire('snapshot', { messages: [], state: { isStreaming: false }, questions: [] });
    for (let i = 0; i < 6; i += 1) await settle();
  };
  await enter();
  const back = () => ofClass(env.appEl, 'sheet-back')[0];
  const body = () => sheetBodyOf(env);
  const button = (name) => byTag(back(), 'BUTTON').find((b) => b.getAttribute('aria-label') === name || textOf(b) === name || textOf(byTag(b, 'B')[0] ?? b) === name || byTag(b, 'B')[0]?.childNodes[0].textContent === name);
  const tap = async (name) => {
    assert.ok(button(name), `a button “${name}” in: ${textOf(back())}`);
    await button(name).click();
    await settle();
    await settle();
  };
  const open = async (...path) => {
    await ofClass(env.root, 'cbar')[0].childNodes.find((b) => /^Profiles/.test(b.getAttribute('aria-label'))).click();
    await settle();
    await settle();
    for (const name of path) await tap(name);
  };
  // What a row of the sheet says under its name.
  const says = (name) => textOf(button(name) ?? listRows(body()).find((li) => rowName(li) === name)).replace(name, '').trim();
  return { ...env, shell, asked, enter, back, body, button, tap, open, says, title: () => textOf(byTag(back(), 'H2')[0]),
    status: () => ofClass(back(), 'told').map(textOf).join(' '), chip: () => ofClass(env.root, 'cbar')[0].childNodes.find((b) => /^Profiles/.test(b.getAttribute('aria-label'))) };
}

test('the profile chip and the list show the session’s profile, not the default, and name the machine', async (t) => {
  const phone = await profilesPage(t);
  assert.equal(textOf(phone.chip()), 'fable');
  await phone.open();
  assert.equal(phone.title(), 'Profiles on studio');
  assert.deepEqual(shownRows(phone.body()).map((name) => name.replace(/ .*/, '')), ['fablesession', 'workdefault']);
  assert.match(textOf(phone.body()), /In usefable/);
  assert.match(phone.says('fablesession'), /gpt-6\.3-astra · high/);
});

test('what came of saving or applying is brought in sight, wherever the profile was read', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('workdefault', 'Full delegation');
  for (const act of ['Save 1 change', 'Use in this session']) {
    phone.body().scrollTop = 900;
    await phone.tap(act);
    assert.equal(phone.body().scrollTop, 0, act);
  }
});

test('beside a long list the maker chips keep their height, and a profile’s tags go under its name', () => {
  assert.match(rule('.sheet .flt'), /flex-wrap: wrap/);
  assert.match(rule('.sheet .flt'), /overflow: visible/, 'one that scrolls is squeezed to nothing');
  assert.match(rule('.part .opt b'), /flex-wrap: wrap/);
});

test('a session with no profile known shows none, never the default', async (t) => {
  for (const on of [{ get_profile_binding: () => refusedWith('unsupported_method') }, { get_profile_binding: () => answer({ ok: true, data: { kind: 'inherited', profile: null, origin: null } }) }]) {
    await t.test('page', async (t) => {
      const phone = await profilesPage(t, { on });
      assert.equal(textOf(phone.chip()), 'Profile');
    });
  }
});

test('the list searches every word, filters by maker with counts, and shows all again when nothing matches', async (t) => {
  const names = ['solo', ...Array.from({ length: 9 }, (_, i) => `bench-${i + 1}`), 'claude', 'claude-b'];
  const phone = await profilesPage(t, { profiles: Object.fromEntries(names.map((name) => [name, { orchestrator: { model: name.startsWith('claude') ? OPUS : ASTRA, thinking: name === 'claude-b' ? 'low' : 'high' } }])), active: 'solo', binding: { kind: 'explicit', profile: 'claude' } });
  await phone.open();
  const heads = () => ofClass(phone.body(), 'shead').map((head) => [textOf(head), head.getAttribute('aria-expanded')]);
  assert.deepEqual(heads(), [['bench9', 'false'], ['claude1', 'true']], 'more than eight start folded');
  await phone.button('bench9').click();
  assert.deepEqual(heads()[0], ['bench9', 'true']);
  assert.equal(shownRows(phone.body()).length, 12);
  await phone.button('bench9').click();
  const field = searchField(phone.body());
  assert.equal(field.getAttribute('aria-label'), 'Name, model or effort');
  const type = async (text) => { field.value = text; await field.fire('input'); };
  await type('OPUS low');
  assert.deepEqual(shownRows(phone.body()), ['claude-b']);
  assert.equal(countLine(phone.body()), '1 of 12 profiles');
  await type('bench');
  assert.equal(shownRows(phone.body()).length, 9, 'whatever is folded');
  await type('');
  assert.deepEqual(heads()[0], ['bench9', 'false'], 'and it stays folded');
  assert.equal(phone.button('OpenAI 10').getAttribute('aria-pressed'), 'false');
  await phone.button('Claude 2').click();
  assert.equal(phone.button('Claude 2').getAttribute('aria-pressed'), 'true');
  assert.deepEqual(shownRows(phone.body()), ['claudesession', 'claude-b']);
  await type('nothing like it');
  assert.equal(textOf(byTag(noMatch(phone.body()), 'H3')[0]), 'No profile matches');
  await buttonNamed(noMatch(phone.body()), 'Show all 12').click();
  assert.equal(searchField(phone.body()).value, '');
  assert.equal(shownRows(phone.body()).length, 3);
});

test('a profile opens by job, and All agents saves one model for everything with what the phone doesn’t know kept', async (t) => {
  const phone = await profilesPage(t, { workflow: { work: { orchestratorMode: 'full-delegation' } }, active: 'fable' });
  await phone.open('work');
  assert.equal(phone.title(), 'work');
  assert.deepEqual(ofClass(phone.body(), 'opt').map((row) => textOf(byTag(row, 'B')[0])), ['All agents', 'Orchestrator', 'Explore', 'Build2 agents', 'Review2 agents', 'Other agents']);
  assert.match(phone.says('All agents'), /mixed models · mixed effort/);
  assert.match(phone.says('Build2 agents'), /claude-opus-5-6 · high.*1 agent differs from this/);
  await phone.tap('All agents');
  assert.equal(phone.title(), 'All agents');
  await phone.tap('Astra');
  await phone.tap('Back to work');
  assert.match(phone.says('All agents'), /gpt-6\.3-astra · mixed effort/);
  assert.equal(phone.button('Use in this session'), undefined, 'what is applied is the saved version');
  const before = structuredClone(phone.shell.profiles.work);
  await phone.tap('Save 7 changes');
  const [sent, ...more] = saves(phone.asked);
  assert.equal(more.length, 0);
  assert.deepEqual(Object.keys(sent).sort(), ['base', 'draft', 'profile']);
  assert.deepEqual(sent.base, { config: before, orchestratorMode: 'full-delegation', controlledEngineering: false });
  assert.deepEqual(sent.draft, { orchestratorMode: 'full-delegation', controlledEngineering: false, config: {
    orchestrator: { model: ASTRA, thinking: 'high' }, 'gentle-ai-worker': { model: ASTRA, thinking: 'high', later: { kept: 1 } }, 'jd-fix-agent': { model: ASTRA, thinking: 'low' }, elsewhere: { model: 'x/y' },
    'review-refuter': { model: ASTRA }, 'review-validator': { model: ASTRA }, 'gentle-ai-explore': { model: ASTRA }, mine: { model: ASTRA },
  } });
  assert.equal(phone.status(), 'Saved “work”.');
  assert.ok(phone.button('Use in this session'), 'nothing left to save');
});

test('a job sets all its agents, and one of them on its own; effort and inherit too', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('work', 'Build2 agents', 'Opus 5.6', 'medium', 'jd-fix-agent');
  assert.match(textOf(phone.body()), /Only this agent of Build/);
  await phone.tap('Sol');
  await phone.tap('inherit');
  await phone.tap('Back to Build');
  assert.match(phone.says('jd-fix-agent'), /gpt-6\.2-sol · inherited effort/);
  await phone.tap('Back to work');
  await phone.tap('Save 2 changes');
  const [{ draft }] = saves(phone.asked);
  assert.deepEqual([draft.config['gentle-ai-worker'].thinking, draft.config['jd-fix-agent']], ['medium', { model: SOL }]);
});

test('Fast shows only where the model offers it, says what it costs, and saves', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('work', 'Orchestrator');
  assert.equal(phone.button('Fast'), undefined);
  await phone.tap('Sol');
  assert.match(textOf(phone.button('Fast')), /uses more of your OpenAI plan/);
  assert.equal(phone.button('Fast').getAttribute('role'), 'switch');
  await phone.tap('Fast');
  assert.equal(phone.button('Fast').getAttribute('aria-checked'), 'true');
  await phone.tap('Back to work');
  assert.match(phone.says('Orchestrator'), /gpt-6\.2-sol · high · Fast/);
  await phone.tap('All agents');
  assert.equal(phone.button('Fast').getAttribute('aria-checked'), 'false', 'the fix agent offers it too');
  await phone.tap('Fast');
  await phone.tap('Back to work');
  await phone.tap('Save 3 changes');
  const { config } = saves(phone.asked)[0].draft;
  assert.deepEqual([config.orchestrator.tier, config['jd-fix-agent'].tier, config['gentle-ai-worker'].tier], ['fast', 'fast', undefined]);
});

test('who writes code and Controlled Engineering are edited too, and Discard puts back the saved version', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('work', 'Full delegation', 'Controlled Engineering');
  assert.equal(phone.button('Full delegation').getAttribute('aria-pressed'), 'true');
  assert.equal(phone.button('Controlled Engineering').getAttribute('aria-checked'), 'true');
  assert.ok(phone.button('Save 2 changes'));
  await phone.tap('Discard');
  assert.equal(phone.button('Organic').getAttribute('aria-pressed'), 'true');
  assert.equal(phone.button('Save 2 changes'), undefined);
  await phone.tap('Controlled Engineering');
  await phone.tap('Save 1 change');
  const [{ draft }] = saves(phone.asked);
  assert.deepEqual([draft.orchestratorMode, draft.controlledEngineering], ['organic', true]);
});

test('unsaved edits outlive the profile, the sheet and the conversation, and say so', async (t) => {
  const phone = await profilesPage(t, { sessions: 2 });
  await phone.open('work', 'Full delegation', 'Back to profiles');
  assert.match(textOf(listRows(phone.body())[1]), /^workdefaultunsaved/);
  await phone.tap('Close');
  assert.equal(phone.back(), undefined);
  assert.equal(phone.chip().getAttribute('aria-label'), 'Profiles. There are unsaved changes');
  assert.ok(hasClass(phone.chip(), 'warn'));
  await phone.enter('s2');
  assert.ok(hasClass(phone.chip(), 'warn'));
  await phone.open('workdefaultunsaved');
  assert.equal(phone.status(), 'The changes you hadn’t saved in “work” are back.');
  assert.ok(phone.button('Save 1 change'));
  assert.equal(saves(phone.asked).length, 0);
  await phone.tap('Save 1 change');
  await phone.tap('Close');
  assert.equal(phone.chip().getAttribute('aria-label'), 'Profiles');
});

test('a profile that changed elsewhere isn’t overwritten: the edits go on top of the latest, saved only when asked', async (t) => {
  let first = true;
  const phone = await profilesPage(t, { on: { save_profile: (params, shell) => {
    if (!params.draft.config || !first) return null;
    first = false;
    shell.profiles.work = { ...shell.profiles.work, mine: { model: SOL } };
    return answer({ ok: true, data: { profile: 'work', status: 'stale', notes: [{ level: 'warning', text: 'changed' }] } });
  } } });
  await phone.open('work', 'Orchestrator', 'Astra', 'Back to work', 'Save 1 change');
  assert.match(phone.status(), /^Not saved: “work” changed elsewhere.*save again\.$/);
  assert.equal(saves(phone.asked).length, 1, 'never by itself');
  assert.match(phone.says('Other agents'), /gpt-6\.2-sol/);
  await phone.tap('Save 1 change');
  const again = saves(phone.asked)[1];
  assert.deepEqual([again.base.config.mine, again.base.config.orchestrator.model], [{ model: SOL }, OPUS]);
  assert.deepEqual([again.draft.config.mine, again.draft.config.orchestrator.model], [{ model: SOL }, ASTRA]);
});

test('a save that didn’t happen, or may have, says so, keeps the edits and isn’t tried again', async (t) => {
  for (const [reply, said, offers] of [
    [() => answer({ ok: true, data: { status: 'not_saved', notes: [{ level: 'error', text: 'profiles.json is invalid.' }] } }), /^“work” wasn’t saved: profiles\.json is invalid\. Your changes are still here\.$/],
    [() => refusedWith('profile_apply_busy'), /^Not saved: Gentle Shell is applying a profile right now\./],
    [() => refusedWith('profiles_unavailable', 'Profiles owner unavailable for this session'), /^“work” wasn’t saved: Profiles owner unavailable for this session\. Your changes/],
    [() => answer({ error: 'no session s1' }), /^“work” wasn’t saved: no session s1\./],
    [() => answer({ error: 'save_profile takes no x' }, 400), /^“work” wasn’t saved: save_profile takes no x\./],
    [lostAnswer, /^The answer was lost, so it isn’t known whether “work” was saved\. Your changes are still here\./, 'Read it again'],
    [() => { throw new TypeError('offline'); }, /^The answer was lost/, 'Read it again'],
    [() => refusedWith('internal_error'), /^The answer was lost/, 'Read it again'],
    [() => answer({ ok: true, data: null }), /^The answer was lost/, 'Read it again'],
  ]) {
    await t.test('page', async (t) => {
      const phone = await profilesPage(t, { on: { save_profile: (params) => (params.draft.config ? reply() : null) } });
      await phone.open('work', 'Full delegation', 'Save 1 change');
      assert.match(phone.status(), said);
      assert.equal(saves(phone.asked).length, 1);
      assert.equal(phone.button('Full delegation').getAttribute('aria-pressed'), 'true');
      assert.ok(phone.button('Save 1 change'));
      assert.equal(Boolean(phone.button('Read it again')), Boolean(offers));
    });
  }
});

test('after a lost answer, reading the profile again says whether it was saved', async (t) => {
  for (const [saved, said] of [[true, /^“work” already has your changes\./], [false, /^“work” was read again and doesn’t have these changes\./]]) {
    await t.test('page', async (t) => {
      const phone = await profilesPage(t, { on: { save_profile: (params, shell) => {
        if (!params.draft.config) return null;
        if (saved) shell.profiles.work = params.draft.config;
        return lostAnswer();
      } } });
      await phone.open('work', 'Orchestrator', 'Astra', 'Back to work', 'Save 1 change', 'Read it again');
      assert.match(phone.status(), said);
      assert.equal(Boolean(phone.button('Save 1 change')), !saved);
      assert.equal(saves(phone.asked).length, 1);
    });
  }
});

test('unsaved edits of a profile deleted there are said, not dropped, until discarded', async (t) => {
  const phone = await profilesPage(t, { on: { save_profile: (params, shell) => {
    if (!params.draft.config) return null;
    delete shell.profiles.work;
    return answer({ ok: true, data: { status: 'stale', notes: [] } });
  } } });
  await phone.open('work', 'Full delegation', 'Save 1 change');
  assert.equal(phone.title(), 'Profiles on studio');
  assert.match(textOf(phone.body()), /“work” no longer exists on studio, so its unsaved changes can’t be saved\./);
  await phone.tap('Discard');
  assert.doesNotMatch(textOf(phone.body()), /no longer exists/);
});

test('saving the default says its confirmation is given on the computer, and never sends one', async (t) => {
  const phone = await profilesPage(t, { on: { save_profile: (params) => (params.draft.config
    ? answer({ ok: true, data: { status: 'saved', notes: [{ level: 'info', text: 'Saved "work". The global routing was not refreshed; Make default refreshes it.' }], confirmation: { title: 'Apply?', message: 'x', token: '9b07' } } }) : null) } });
  await phone.open('work', 'Full delegation', 'Save 1 change');
  assert.match(phone.status(), /^Saved “work”\. It is the default for new sessions.*make it the default again on studio: the phone can’t confirm that\.$/);
  assert.equal(phone.button('Save 1 change'), undefined);
  assert.ok(phone.asked.every(([, params]) => !('confirmation' in params)));
});

test('a profile is applied to the session only, and the chip follows', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('workdefault', 'Use in this session');
  assert.deepEqual(asksOf(phone.asked, 'apply_profile'), [{ profile: 'work', mode: 'session' }]);
  assert.equal(phone.status(), 'Using “work” in this session on studio.');
  assert.equal(textOf(phone.chip()), 'work');
  assert.match(textOf(phone.body()), /On studio · In this session · Default for new sessions/);
  assert.ok(phone.button('Apply to this session again'), 'a save doesn’t reach a session that has it');
  for (const other of ['Make default', 'Delete', 'Export', 'Import', 'New profile', 'Rename', 'Duplicate']) assert.equal(phone.button(other), undefined);
});

test('an apply that didn’t happen, or may have, says so and isn’t tried again', async (t) => {
  for (const [reply, said] of [
    [() => answer({ ok: true, data: { status: 'not_applied', notes: [{ level: 'warning', text: 'No sign-in.' }] } }), '“work” wasn’t applied.No sign-in.'],
    [() => refusedWith('profile_apply_busy'), 'Not applied: Gentle Shell is applying a profile right now.'],
    [() => refusedWith('unknown_profile'), 'it no longer exists on studio.'],
    [() => refusedWith('profiles_unavailable', 'no owner'), '“work” wasn’t applied: no owner'],
    [lostAnswer, 'it isn’t known whether this session uses “work”. Nothing was tried again.'],
  ]) {
    await t.test('page', async (t) => {
      const phone = await profilesPage(t, { on: { apply_profile: reply } });
      await phone.open('workdefault', 'Use in this session');
      assert.ok(phone.status().includes(said), `${phone.status()} says ${said}`);
      assert.equal(asksOf(phone.asked, 'apply_profile').length, 1);
      assert.equal(textOf(phone.chip()), 'fable');
    });
  }
});

test('a Gentle Shell that can’t save lists and applies, and says to update it', async (t) => {
  const phone = await profilesPage(t, { on: { save_profile: () => refusedWith('unsupported_method') } });
  await phone.open('workdefault');
  assert.match(textOf(phone.body()), /Update Gentle Shell on studio to edit its profiles from the phone\./);
  for (const edits of ['All agents', 'Full delegation', 'Controlled Engineering']) assert.equal(phone.button(edits), undefined, edits);
  assert.match(textOf(phone.body()), /Orchestratorclaude-opus-5-6 · high/);
  assert.match(textOf(phone.body()), /Controlled Engineering is off/);
  await phone.tap('Use in this session');
  assert.equal(asksOf(phone.asked, 'apply_profile').length, 1);
  assert.equal(saves(phone.asked).length, 0, 'asking whether it can writes nothing');
});

test('when the profiles can’t be read the sheet names the machine and says why', async (t) => {
  const phone = await profilesPage(t, { on: { get_config: () => refusedWith('config_unavailable', 'no session') } });
  await phone.open();
  assert.equal(textOf(phone.body()), 'studio can’t show its profiles here: no sessionRead it again');
});

test('a machine with no profiles says so', async (t) => {
  const none = await profilesPage(t, { profiles: {} });
  await none.open();
  assert.match(textOf(none.body()), /^No profiles on studio yet\./);
});

test('models or agents that can’t be read leave the ones the profile has', async (t) => {
  await t.test('agents', async (t) => {
    const phone = await profilesPage(t, { on: { list_agent_definitions: lostAnswer } });
    await phone.open('workdefault');
    assert.match(textOf(phone.body()), /studio’s agents couldn’t be read/);
    assert.match(phone.says('Other agents'), /y · inherited effort/);
  });
  for (const models of [lostAnswer, () => answer({ success: false, error: 'no models' })]) {
    await t.test('models', async (t) => {
      const phone = await profilesPage(t, { models });
      await phone.open('workdefault', 'Orchestrator');
      assert.match(textOf(phone.body()), /studio’s models couldn’t be read, so only the ones in this profile are listed\./);
      assert.deepEqual(shownRows(phone.body()), ['leave untouched', 'claude-opus-5-6', 'gpt-6.2-sol', 'y']);
      await phone.tap('gpt-6.2-sol');
      await phone.tap('Back to work');
      await phone.tap('Save 1 change');
      assert.equal(saves(phone.asked)[0].draft.config.orchestrator.model, SOL);
    });
  }
});

// A request held until `finish`, as one still in flight; `reply` answers it then.
const held = (reply = () => null) => {
  let finish;
  const until = new Promise((resolve) => { finish = resolve; });
  return { finish, answer: async (...args) => { await until; return reply(...args); } };
};
const settled = async () => { for (let i = 0; i < 6; i += 1) await settle(); };
const heldSave = (reply) => {
  const save = held(reply);
  return { finish: save.finish, on: { save_profile: (params, shell) => (params.draft.config ? save.answer(params, shell) : null) } };
};

test('a save that ends after the sheet was opened again shows what was saved', async (t) => {
  let finish;
  const held = new Promise((resolve) => { finish = resolve; });
  const env = await profilesPage(t, { on: { save_profile: async (params) => { if (params.draft.config) await held; } } });
  await env.open('fable', 'Controlled Engineering');
  const saving = env.button('Save 1 change').click(); // not awaited: its answer is held
  await settle();
  await env.tap('Close');
  await env.open();
  finish();
  await saving;
  await settle();
  assert.doesNotMatch(env.says('fable'), /unsaved/, 'the list says it is saved');
  await env.tap('fable');
  assert.equal(env.button('Controlled Engineering').getAttribute('aria-checked'), 'true', 'the saved version, not the one read before');
});

test('a save that ends while the sheet is being read again isn’t hidden by the older read', async (t) => {
  const save = heldSave();
  const read = held();
  let reads = 0;
  const phone = await profilesPage(t, { on: { ...save.on, get_config: async (params, shell) => {
    const { active, profiles, workflow } = structuredClone({ active: shell.active, profiles: shell.profiles, workflow: shell.workflow });
    reads += 1;
    if (reads === 2) await read.answer();
    return answer({ ok: true, data: { status: 'ok', value: { active, profiles, workflow } } });
  } } });
  await phone.open('work', 'Orchestrator', 'Astra', 'Back to work');
  phone.button('Save 1 change').click();
  await settle();
  await phone.tap('Close');
  await phone.open();
  save.finish();
  await settled();
  read.finish();
  await settled();
  assert.match(phone.says('workdefault'), /gpt-6\.3-astra · high/);
});

test('Discard and Save leave the focus in the sheet', async (t) => {
  const env = await profilesPage(t);
  const focused = () => { for (let at = document.activeElement; at; at = at.parentNode) if (at === env.back()) return true; return false; };
  await env.open('fable', 'Controlled Engineering');
  for (const name of ['Discard', 'Save 1 change']) {
    if (name !== 'Discard') await env.tap('Controlled Engineering');
    env.button(name).focus();
    await env.tap(name);
    assert.ok(focused(), `after ${name}`);
  }
});

test('applying, reading again and discarding a deleted profile leave the focus on the sheet’s title', async (t) => {
  const phone = await profilesPage(t, { on: { save_profile: (params) => (params.draft.config ? lostAnswer() : null) } });
  const press = async (name) => {
    phone.button(name).focus();
    await phone.tap(name);
    assert.equal(document.activeElement?.tagName, 'H2', `after ${name}`);
    assert.ok(phone.back().contains(document.activeElement), `after ${name}`);
  };
  await phone.open('work');
  await press('Use in this session');
  await phone.tap('Full delegation');
  await phone.tap('Save 1 change');
  await press('Read it again');
  await phone.tap('Save 1 change');
  delete phone.shell.profiles.work;
  await press('Read it again');
  await press('Discard');
});

test('an effort or Fast tapped after the profile was read again changes only itself', async (t) => {
  for (const [pick, wanted] of [
    [['low'], { model: SOL, thinking: 'low' }],
    [['Fast'], { model: SOL, thinking: 'high', tier: 'fast' }],
  ]) {
    await t.test(pick[0], async (t) => {
      const save = heldSave((params, shell) => {
        shell.profiles.work = { ...shell.profiles.work, 'jd-fix-agent': { model: OPUS, thinking: 'xhigh' } };
        return answer({ ok: true, data: { status: 'stale', notes: [] } });
      });
      const phone = await profilesPage(t, { on: save.on });
      await phone.open('work', 'Orchestrator', 'Sol', 'Back to work');
      phone.button('Save 1 change').click();
      await settle();
      await phone.tap('Orchestrator'); // its page is drawn before the answer
      const drawn = phone.button(pick[0]);
      save.finish();
      await settled();
      await drawn.click(); // even the button drawn before it
      await phone.tap('Back to work');
      const config = () => saves(phone.asked).at(-1).draft.config;
      await phone.tap(textOf(byTag(phone.back(), 'BUTTON').find((b) => /^Save /.test(textOf(b)))));
      assert.deepEqual(config()['jd-fix-agent'], { model: OPUS, thinking: 'xhigh' }, 'what changed elsewhere stays');
      assert.deepEqual(config().orchestrator, wanted);
    });
  }
});

test('a job on screen shows the profile as it was read again', async (t) => {
  const save = heldSave((params, shell) => {
    shell.profiles.work = { ...shell.profiles.work, 'gentle-ai-explore': { model: SOL, thinking: 'low' } };
    return answer({ ok: true, data: { status: 'stale', notes: [] } });
  });
  const phone = await profilesPage(t, { on: save.on });
  await phone.open('work', 'Full delegation');
  phone.button('Save 1 change').click();
  await settle();
  await phone.tap('Explore');
  save.finish();
  await settled();
  assert.equal(phone.title(), 'Explore');
  assert.equal(phone.button('low').getAttribute('aria-pressed'), 'true');
  assert.equal(phone.button('Sol').getAttribute('aria-pressed'), 'true');
  await phone.tap('Back to work');
  assert.match(phone.status(), /^Not saved: “work” changed elsewhere/, 'and what came of the save is said on the way back');
});

test('a lost save that was written is said as saved when the sheet is opened again', async (t) => {
  const phone = await profilesPage(t, { on: { save_profile: (params, shell) => {
    if (!params.draft.config) return null;
    shell.profiles.work = structuredClone(params.draft.config);
    return lostAnswer();
  } } });
  await phone.open('work', 'Orchestrator', 'Astra', 'Back to work', 'Save 1 change', 'Close');
  await phone.open('workdefaultunsaved');
  assert.equal(phone.status(), '“work” already has your changes. There is nothing left to save.');
  assert.ok(phone.button('Use in this session'));
});

test('edits opened again go on top of what is saved now, also where only what the phone doesn’t know changed', async (t) => {
  const phone = await profilesPage(t);
  await phone.open('work', 'Orchestrator', 'Astra', 'Back to work', 'Close');
  phone.shell.profiles.work = structuredClone(phone.shell.profiles.work);
  phone.shell.profiles.work['gentle-ai-worker'].later = { kept: 2 };
  await phone.open('workdefaultunsaved');
  assert.equal(phone.status(), 'The changes you hadn’t saved in “work” are back.');
  await phone.tap('Save 1 change');
  const [{ base, draft }] = saves(phone.asked);
  assert.deepEqual([base.config['gentle-ai-worker'].later, draft.config['gentle-ai-worker'].later], [{ kept: 2 }, { kept: 2 }]);
  assert.equal(draft.config.orchestrator.model, ASTRA);
});

test('a store that can’t be read is no empty store: it says so, keeps the edits and offers to read it again', async (t) => {
  let status = 'ok';
  const store = (params, shell) => (status === 'ok' ? null : answer({ ok: true, data: { store: 'profiles', status, layers: [] } }));
  const phone = await profilesPage(t, { on: { get_config: store, save_profile: (params) => {
    if (!params.draft.config) return null;
    status = 'invalid';
    return answer({ ok: true, data: { status: 'stale', notes: [] } });
  } } });
  await phone.open('work', 'Full delegation', 'Save 1 change');
  assert.equal(phone.title(), 'work');
  assert.match(phone.status(), /the latest version couldn’t be read\. Your changes are still here\..*Gentle Shell there can’t read its profiles file \(profiles\.json\)\./);
  assert.ok(phone.button('Save 1 change'));
  await phone.tap('Close');
  await phone.open();
  assert.match(textOf(phone.body()), /^studio can’t show its profiles here: Gentle Shell there can’t read its profiles file \(profiles\.json\)\./);
  assert.doesNotMatch(textOf(phone.body()), /no longer exists|No profiles/);
  assert.equal(phone.button('Discard'), undefined);
  status = 'ok';
  phone.button('Read it again').focus();
  await phone.tap('Read it again');
  assert.ok(phone.back().contains(document.activeElement));
  await phone.tap('workdefaultunsaved');
  assert.equal(phone.button('Full delegation').getAttribute('aria-pressed'), 'true');
  assert.ok(phone.button('Save 1 change'));
});

test('a file with no profiles yet reads as none', async (t) => {
  const phone = await profilesPage(t, { on: { get_config: () => answer({ ok: true, data: { store: 'profiles', status: 'missing' } }) } });
  await phone.open();
  assert.match(textOf(phone.body()), /^No profiles on studio yet\./);
});

test('an apply that asks for a confirmation wasn’t done, and says what it asks and where to answer', async (t) => {
  const phone = await profilesPage(t, { on: { apply_profile: () => answer({ ok: true, data: { profile: 'work', mode: 'session', status: 'confirmation_required', confirmation: { title: 'Switch accounts?', message: 'It bills another plan.\nThis session restarts.', token: '9b07' } } }) } });
  await phone.open('workdefault', 'Use in this session');
  assert.deepEqual(byTag(ofClass(phone.back(), 'told')[0], 'P').map(textOf), [
    '“work” wasn’t applied: Gentle Shell asks for a confirmation the phone can’t give. Confirm it on studio.',
    'Switch accounts?', 'It bills another plan.', 'This session restarts.']);
  assert.equal(asksOf(phone.asked, 'apply_profile').length, 1);
  assert.ok(phone.asked.every(([, params]) => !('confirmation' in params)));
  assert.equal(textOf(phone.chip()), 'fable');
});

test('leaving a profile while it is applied offers no second apply, and its outcome waits', async (t) => {
  for (const leave of [['Back to profiles'], ['Close']]) {
    await t.test(leave[0], async (t) => {
      const apply = held(() => answer({ ok: true, data: { status: 'not_applied', notes: [{ level: 'warning', text: 'No sign-in.' }] } }));
      const phone = await profilesPage(t, { on: { apply_profile: apply.answer } });
      const open = async () => (leave[0] === 'Close' ? phone.open('workdefault') : phone.tap('workdefault'));
      await phone.open('workdefault');
      phone.button('Use in this session').click();
      await settle();
      await phone.tap(leave[0]);
      await open();
      assert.ok(phone.button('Applying…').hasAttribute('disabled'));
      await phone.tap(leave[0]);
      apply.finish();
      await settled();
      await open();
      assert.match(phone.status(), /“work” wasn’t applied\.No sign-in\./);
      assert.equal(asksOf(phone.asked, 'apply_profile').length, 1);
      await phone.tap('Back to profiles');
      await phone.tap('workdefault');
      assert.equal(phone.status(), '', 'said once');
    });
  }
});

test('an apply is of its session: another one can still use the profile, and isn’t told about it', async (t) => {
  const apply = held();
  const phone = await profilesPage(t, { sessions: 2, on: { apply_profile: apply.answer } });
  await phone.open('workdefault');
  phone.button('Use in this session').click();
  await settle();
  await phone.tap('Close');
  await phone.enter('s2');
  await phone.open('workdefault');
  assert.equal(phone.button('Use in this session').hasAttribute('disabled'), false);
  apply.finish();
  await settled();
  assert.equal(phone.status(), '');
  assert.ok(phone.button('Use in this session'), 'this session still uses its own');
});

test('what came of saving the default waits for whoever left before it ended', async (t) => {
  const save = heldSave(() => answer({ ok: true, data: { status: 'saved', notes: [], confirmation: { title: 'Apply?', message: 'x', token: '9b07' } } }));
  const phone = await profilesPage(t, { on: save.on });
  await phone.open('work', 'Full delegation');
  phone.button('Save 1 change').click();
  await settle();
  await phone.tap('Back to profiles');
  save.finish();
  await settled();
  await phone.tap('workdefault');
  assert.match(phone.status(), /^Saved “work”\. It is the default for new sessions/);
});

test('a profile’s name wraps beside the sheet’s buttons, however long', () => {
  assert.match(rule('.sheet header h2'), /min-width: 0/);
  assert.match(rule('.sheet header h2'), /overflow-wrap: anywhere/);
  assert.match(rule('.part .notice span'), /overflow-wrap: anywhere/, 'and so does what is said of a deleted profile');
});

// A profile whose lost save is being read again: `finish` ends that read, taken
// before anything that is saved meanwhile.
async function readingAgain(t) {
  const read = held();
  let lost = true;
  let reads = 0;
  const phone = await profilesPage(t, { on: {
    save_profile: (params) => {
      if (!params.draft.config || !lost) return null;
      lost = false;
      return lostAnswer();
    },
    get_config: async (params, shell) => {
      const value = structuredClone({ active: shell.active, profiles: shell.profiles, workflow: shell.workflow });
      reads += 1;
      if (reads === 2) await read.answer();
      return answer({ ok: true, data: { status: 'ok', value } });
    },
  } });
  await phone.open('work', 'Orchestrator', 'Astra', 'Back to work', 'Save 1 change');
  phone.button('Read it again').click();
  await settle();
  return { ...phone, finish: async () => { read.finish(); await settled(); } };
}

test('a profile being read again waits to be saved or discarded, also in a sheet opened meanwhile', async (t) => {
  const phone = await readingAgain(t);
  const waits = () => ['Discard', 'Save 1 change'].map((name) => phone.button(name).hasAttribute('disabled'));
  assert.deepEqual(waits(), [true, true]);
  await phone.tap('Close');
  await phone.open('workdefaultunsaved');
  assert.deepEqual(waits(), [true, true]);
  await phone.finish();
  assert.deepEqual(waits(), [false, false]);
  await phone.tap('Save 1 change');
  assert.equal(phone.status(), 'Saved “work”.');
});

test('a profile being read again waits to be applied when its lost save was written', async (t) => {
  const phone = await readingAgain(t);
  phone.shell.profiles.work = saves(phone.asked)[0].draft.config;
  await phone.tap('Close');
  await phone.open('workdefaultunsaved', 'Back to profiles', 'workdefault');
  assert.ok(phone.button('Use in this session').hasAttribute('disabled'));
  await phone.finish();
  assert.equal(phone.button('Use in this session').hasAttribute('disabled'), false);
});

test('a read older than another profile’s save doesn’t put its old values back', async (t) => {
  const phone = await readingAgain(t);
  await phone.tap('Back to profiles');
  await phone.tap('fablesession');
  for (const name of ['Orchestrator', 'Sol', 'Back to fable', 'Save 2 changes', 'Back to profiles']) await phone.tap(name);
  assert.match(phone.says('fablesession'), /gpt-6\.2-sol · high/);
  await phone.finish();
  assert.match(phone.says('fablesession'), /gpt-6\.2-sol · high/);
});

test('an apply that ends after its session was left and entered again reaches the conversation on screen', async (t) => {
  for (const [lang, reply, other] of [
    ['en-x-apply', () => answer({ ok: true, data: { status: 'applied', notes: [] } })],
    ['en-x-apply-lost', lostAnswer],
    ['en-x-apply-other', () => answer({ ok: true, data: { status: 'applied', notes: [] } }), true],
  ]) {
    await t.test(lang, async (t) => {
      const apply = held();
      const bound = { s1: 'fable', s2: 'fable' };
      const phone = await phoneViews(t, lang, async (path, request) => {
        if (path === 'api/command') return answer({ success: true, data: { models: [] } });
        const { method, params, session } = JSON.parse(request?.body || '{}');
        if (method === 'get_config') return answer({ ok: true, data: { status: 'ok', value: { active: 'fable', profiles: { fable: {}, work: {} } } } });
        if (method === 'get_profile_binding') return answer({ ok: true, data: { profile: bound[session] } });
        if (method === 'apply_profile') {
          await apply.answer();
          bound[session] = params.profile;
          return reply();
        }
        return answer({ ok: true, data: {} });
      });
      phone.sources[0].fire('machines', [studio(['s1', 's2'].map((id) => ({ id, state: 'idle', title: id, cwd: '/work/x' })))]);
      const enter = async (session) => {
        phone.go(`#/s/m/${session}`);
        phone.sources.at(-1).fire('snapshot', { messages: [], state: { isStreaming: false }, questions: [] });
        await settled();
      };
      const chip = () => ofClass(phone.root, 'cbar')[0].childNodes.find((b) => /^Profiles/.test(b.getAttribute('aria-label')));
      await enter('s1');
      await chip().click();
      await settled();
      const press = async (name) => {
        byTag(ofClass(phone.appEl, 'sheet-back')[0], 'BUTTON').find((b) => textOf(b).startsWith(name)).click();
        await settled();
      };
      await press('work');
      await press('Use in this session');
      phone.go('#/');
      await enter(other ? 's2' : 's1');
      assert.equal(textOf(chip()), 'fable');
      apply.finish();
      await settled();
      assert.equal(textOf(chip()), other ? 'fable' : 'work');
    });
  }
});

test('a profile read older than an apply doesn’t put the previous profile back on the chip', async (t) => {
  const old = held();
  let reads = 0;
  let uses = 'fable';
  const phone = await phoneViews(t, 'en-x-old-binding', async (path, request) => {
    if (path === 'api/command') return answer({ success: true, data: { models: [] } });
    const { method, params } = JSON.parse(request?.body || '{}');
    if (method === 'get_config') return answer({ ok: true, data: { status: 'ok', value: { active: 'fable', profiles: { fable: {}, work: {} } } } });
    if (method === 'get_profile_binding') {
      const profile = uses;
      reads += 1;
      if (reads === 1) await old.answer(); // the snapshot's own read
      return answer({ ok: true, data: { profile } });
    }
    if (method === 'apply_profile') {
      uses = params.profile;
      return answer({ ok: true, data: { status: 'applied', notes: [] } });
    }
    return answer({ ok: true, data: {} });
  });
  phone.sources[0].fire('machines', [studio([{ id: 's1', state: 'idle', title: 's1', cwd: '/work/x' }])]);
  phone.go('#/s/m/s1');
  phone.sources.at(-1).fire('snapshot', { messages: [], state: { isStreaming: false }, questions: [] });
  await settled();
  const chip = () => ofClass(phone.root, 'cbar')[0].childNodes.find((b) => /^Profiles/.test(b.getAttribute('aria-label')));
  await chip().click();
  await settled();
  for (const name of ['work', 'Use in this session']) {
    byTag(ofClass(phone.appEl, 'sheet-back')[0], 'BUTTON').find((b) => textOf(b).startsWith(name)).click();
    await settled();
  }
  assert.equal(textOf(chip()), 'work');
  old.finish();
  await settled();
  assert.equal(textOf(chip()), 'work');
});

test('a save that ends in another session of the machine clears its unsaved mark', async (t) => {
  const save = held();
  const phone = await phoneViews(t, 'en-x-save-other', async (path, request) => {
    if (path === 'api/command') return answer({ success: true, data: { models: [] } });
    const { method, params } = JSON.parse(request?.body || '{}');
    if (method === 'get_config') return answer({ ok: true, data: { status: 'ok', value: { active: 'fable', profiles: { fable: {} } } } });
    if (method === 'get_profile_binding') return answer({ ok: true, data: { profile: 'fable' } });
    if (method === 'list_agent_definitions') return answer({ ok: true, data: { agents: [] } });
    if (method === 'save_profile' && params.draft.config) {
      await save.answer();
      return answer({ ok: true, data: { status: 'saved', notes: [] } });
    }
    return answer({ ok: true, data: {} });
  });
  phone.sources[0].fire('machines', [studio(['s1', 's2'].map((id) => ({ id, state: 'idle', title: id, cwd: '/work/x' })))]);
  const enter = async (session) => {
    phone.go(`#/s/m/${session}`);
    phone.sources.at(-1).fire('snapshot', { messages: [], state: { isStreaming: false }, questions: [] });
    await settled();
  };
  const chip = () => ofClass(phone.root, 'cbar')[0].childNodes.find((b) => /^Profiles/.test(b.getAttribute('aria-label')));
  await enter('s1');
  const saved = chip().getAttribute('aria-label');
  await chip().click();
  await settled();
  for (const name of ['fable', 'Controlled Engineering', 'Save 1 change']) {
    byTag(ofClass(phone.appEl, 'sheet-back')[0], 'BUTTON').find((b) => textOf(b).startsWith(name)).click();
    await settled();
  }
  phone.go('#/');
  await enter('s2');
  assert.notEqual(chip().getAttribute('aria-label'), saved, 'still to be saved');
  save.finish();
  await settled();
  assert.equal(chip().getAttribute('aria-label'), saved);
});

test('while searching or with a maker chosen the groups can’t be folded, and offer no toggle', async (t) => {
  const phone = await profilesPage(t, { profiles: Object.fromEntries(['solo', ...Array.from({ length: 9 }, (_, i) => `bench-${i + 1}`)].map((name) => [name, { orchestrator: { model: name === 'solo' ? OPUS : ASTRA } }])), active: 'solo', binding: { kind: 'explicit', profile: 'solo' } });
  await phone.open();
  const heads = () => ofClass(phone.body(), 'shead').map((head) => [head.tagName, textOf(head), head.getAttribute('aria-expanded')]);
  assert.deepEqual(heads(), [['BUTTON', 'bench9', 'false']]);
  const field = searchField(phone.body());
  field.value = 'bench';
  await field.fire('input');
  assert.deepEqual(heads(), [['H3', 'bench9', null]]);
  field.value = '';
  await field.fire('input');
  await phone.tap('OpenAI 9');
  assert.deepEqual(heads(), [['H3', 'bench9', null]]);
  await phone.tap('OpenAI 9');
  assert.deepEqual(heads(), [['BUTTON', 'bench9', 'false']]);
});

// The stylesheet.
// `/resume` and `/reload` from the composer: `desktop` answers the session's
// Desktop requests, `restart` the restart; every POST is kept in `sent`.
const past = (id, extra = {}) => ({ id, firstMessage: `Talk ${id}`, modified: Date.now(), messageCount: 3, project: 'x', current: false, ...extra });
async function slashOf(t, { desktop = () => ({ ok: true, data: {} }), restart = () => answer({ ok: true }), entry = {} } = {}) {
  const sent = [];
  const env = page(t, [studio([{ id: 's1', state: 'idle', title: 'Work', cwd: '/work/x', ...entry }])], async (path, req) => {
    const body = JSON.parse(req.body);
    if (path === 'api/desktop' && !['list_sessions', 'switch_session'].includes(body.method)) return answer({ ok: true, data: {} });
    if (path === 'api/command' && /^get_/.test(body.command.type)) return answer({ success: true, data: {} });
    sent.push([path, body]);
    if (path === 'api/restart') return restart();
    if (path === 'api/desktop') return answer(await desktop(body.method, body.params));
    return answer({ success: true, data: {} });
  });
  const view = app.conversation('m', 's1');
  env.leaves.push(() => view.leave());
  const streams = () => env.sources.filter((s) => s.url.startsWith('api/session'));
  const says = async (text, working = false) => {
    streams().at(-1).fire('snapshot', { messages: [{ role: 'user', content: text }], state: { isStreaming: working }, questions: [] });
    await settle();
  };
  await says('the first talk', entry.state === 'working');
  const field = byTag(env.root, 'TEXTAREA').find((n) => n.getAttribute('id') === 'composer');
  const submit = async (text) => {
    field.value = text;
    await classed(env.root, 'composer')[0].fire('submit');
    await settle();
  };
  const error = () => textOf(classed(classed(env.root, 'composer')[0], 'err')[0]);
  return { ...env, sent, streams, says, field, submit, error, transcript: () => textOf(classed(env.root, 'tx')[0]) };
}
const listing = (...sessions) => ({ ok: true, data: { sessions } });
const paths = (sent) => sent.map(([path]) => path);

test('only /resume and /reload alone are commands: anything more is a prompt', async (t) => {
  const env = await slashOf(t, { desktop: () => listing(past('a')) });
  await env.submit('/resume extra');
  await env.submit('/reload now');
  assert.deepEqual(env.sent.map(([, body]) => body.command), [{ type: 'prompt', message: '/resume extra' }, { type: 'prompt', message: '/reload now' }]);
  env.sent.length = 0;
  await env.submit('  /resume ');
  await env.submit(' /reload\n');
  assert.deepEqual(paths(env.sent), ['api/desktop', 'api/restart']);
});

test('a command with an image attached stays a message', async (t) => {
  globalThis.FileReader = class { readAsDataURL(file) { this.result = `data:${file.type};base64,${PNG}`; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  const env = await slashOf(t);
  const picker = byTag(env.root, 'INPUT').find((n) => n.getAttribute('type') === 'file');
  for (const fn of picker.listeners.change) fn({ target: { files: [{ name: 'shot.png', type: 'image/png', size: 8 }], value: '' } });
  await settle();
  await env.submit('/reload');
  assert.deepEqual(env.sent.map(([, body]) => body.command), [{ type: 'prompt', message: '/reload', images: [pic()] }]);
});

test('/resume lists the folder’s conversations page by page, marks the current one, and shows the one chosen', async (t) => {
  const env = await slashOf(t, { desktop: (method, params) => {
    if (method === 'switch_session') return { ok: true, data: { id: params.id, changed: true } };
    return params.cursor
      ? listing(past('c'))
      : { ok: true, data: { sessions: [past('a', { current: true }), past('b', { name: 'Release prep' })], nextCursor: 'p2' } };
  } });
  await env.submit('/resume');
  const body = sheetBodyOf(env);
  assert.deepEqual(shownRows(body), ['Talk a', 'Release prep']);
  const buttons = () => byTag(body, 'BUTTON').filter((b) => hasClass(b, 'opt'));
  assert.deepEqual(buttons().map((b) => b.getAttribute('aria-current')), ['true', null]);
  await buttonNamed(body, 'Load older conversations').click();
  await settle();
  assert.deepEqual(shownRows(body), ['Talk a', 'Release prep', 'Talk c']);
  assert.equal(buttonNamed(body, 'Load older conversations').hidden, true, 'no more pages');
  await buttons()[2].click();
  await settle();
  assert.deepEqual(env.sent.map(([, { machine, session, method, params }]) => [machine, session, method, params]), [
    ['m', 's1', 'list_sessions', { scope: 'project' }],
    ['m', 's1', 'list_sessions', { scope: 'project', cursor: 'p2' }],
    ['m', 's1', 'switch_session', { scope: 'project', id: 'c' }],
  ]);
  assert.equal(sheetBodyOf(env), undefined, 'the sheet closed');
  assert.equal(env.field.value, '');
  assert.equal(env.streams().length, 2, 'a fresh stream');
  assert.equal(env.streams()[0].readyState, 2, 'the old one is closed');
  await env.says('the older talk');
  assert.match(env.transcript(), /the older talk/);
  assert.doesNotMatch(env.transcript(), /the first talk/);
});

test('/resume on the current conversation only closes the sheet', async (t) => {
  const env = await slashOf(t, { desktop: () => listing(past('a', { current: true })) });
  await env.submit('/resume');
  await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  assert.equal(sheetBodyOf(env), undefined);
  assert.equal(env.sent.length, 1, 'no switch');
  assert.equal(env.streams().length, 1);
});

test('a switch whose answer is lost shows what the session has now', async (t) => {
  const env = await slashOf(t, { desktop: (method) => {
    if (method === 'switch_session') throw new TypeError('network');
    return listing(past('b'));
  } });
  await env.submit('/resume');
  await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  assert.match(textOf(sheetBodyOf(env)), /Couldn’t resume it/);
  assert.equal(env.streams().length, 2, 'a fresh stream');
});

test('a switch whose answer is lost opens no thought of the conversation it may have opened', async (t) => {
  const env = await slashOf(t, { desktop: (method) => {
    if (method === 'switch_session') throw new TypeError('network');
    return listing(past('b'));
  } });
  const says = async (text) => {
    env.streams().at(-1).fire('snapshot', { messages: [thinking(text)], state: {}, questions: [] });
    await settle();
  };
  await says('of this one');
  await thoughtRows(env.root)[0].click();
  assert.deepEqual(thoughtsOf(env.root), [['of this one', 'true']]);
  await env.submit('/resume');
  await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  await says('of another');
  assert.deepEqual(thoughtsOf(env.root), [['of another', 'false']]);
});

test('after a switch whose answer is lost, the conversation marked before can be picked again', async (t) => {
  let lost = true;
  const env = await slashOf(t, { desktop: (method, params) => {
    if (method === 'list_sessions') return listing(past('a', { current: true }), past('b'));
    if (lost) throw new TypeError('network');
    return { ok: true, data: { id: params.id, changed: true } };
  } });
  await env.submit('/resume');
  const rows = () => byTag(sheetBodyOf(env), 'BUTTON').filter((b) => hasClass(b, 'opt'));
  await rows()[1].click();
  await settle();
  assert.deepEqual(rows().map((b) => b.getAttribute('aria-current')), [null, null], 'nobody knows which one is open');
  await env.says('talk b');
  lost = false;
  await rows()[0].click();
  await settle();
  assert.deepEqual(env.sent.filter(([, b]) => b.method === 'switch_session').map(([, b]) => b.params.id), ['b', 'a']);
  assert.equal(sheetBodyOf(env), undefined, 'the sheet closed');
  assert.equal(env.streams().length, 3, 'a fresh stream');
});

test('from a switch until its conversation shows nothing typed is sent, however often its stream is refused; a refused switch, or a stream that is over, ends the wait', async (t) => {
  let finish;
  const env = await slashOf(t, { desktop: (method) => (method === 'list_sessions'
    ? listing(past('b'))
    : new Promise((resolve, reject) => { finish = { resolve, reject }; })) });
  const pick = async () => {
    await env.submit('/resume');
    byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
    await settle();
  };
  const sends = async (text) => {
    env.sent.length = 0;
    await env.submit(text);
    return env.sent.some(([, body]) => body.command?.message === text);
  };
  const changed = { ok: true, data: { id: 'b', changed: true } };

  await pick();
  assert.equal(await sends('while it switches'), false);
  assert.equal(env.field.value, 'while it switches', 'the typed text stays');
  finish.resolve(changed);
  await settle();
  assert.equal(await sends('before it shows'), false);
  await env.says('talk b');
  assert.equal(await sends('once it shows'), true);

  await pick();
  finish.resolve({ ok: false, error: { code: 'not_found', message: 'No such session' } });
  await settle();
  assert.equal(await sends('refused'), true);

  await pick();
  finish.reject(new TypeError('network'));
  await settle();
  assert.equal(await sends('its answer was lost'), false);
  // The browser is reconnecting: the conversation is still on its way.
  env.streams().at(-1).readyState = 0;
  env.streams().at(-1).fire('error', {});
  assert.equal(await sends('reconnecting'), false);
  env.streams().at(-1).readyState = 2;
  env.streams().at(-1).fire('error', {});
  await settle();
  assert.equal(await sends('its stream was refused'), false, 'the stream tries again by itself');
  await env.says('talk b, back');
  assert.equal(await sends('it shows after the refusal'), true);

  await pick();
  finish.resolve(changed);
  await settle();
  env.streams().at(-1).fire('ended', { reason: 'the machine stopped' });
  await settle();
  assert.equal(classed(env.root, 'ended')[0].hidden, false, 'over, not waiting');
});

// Pick the one conversation `/resume` lists, and let the switch end.
async function switched(env) {
  await env.submit('/resume');
  await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
}
const switching = (method, params) => (method === 'list_sessions' ? listing(past('b')) : { ok: true, data: { id: params.id, changed: true } });

test('the wait for a switched conversation ends when it is drawn, not when it arrives nor by an earlier frame', async (t) => {
  const env = await slashOf(t, { desktop: switching });
  await switched(env);
  const frames = [];
  globalThis.requestAnimationFrame = (fn) => frames.push(fn);
  const draw = () => frames.splice(0).forEach((fn) => fn());
  const sends = async (text) => {
    env.sent.length = 0;
    await env.submit(text);
    return env.sent.length > 0;
  };
  env.streams().at(-1).fire('record', { type: 'agent_start' });
  env.streams().at(-1).fire('record', { type: 'agent_settled' });
  assert.equal(frames.length, 1);
  draw();
  assert.equal(await sends('after an unrelated frame'), false);
  await env.says('talk b');
  assert.doesNotMatch(env.transcript(), /talk b/);
  assert.equal(await sends('before it is drawn'), false);
  draw();
  assert.match(env.transcript(), /talk b/);
  assert.equal(await sends('once it is drawn'), true);
});

// The page's streams, with time in the test's hands.
function streamsOf(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const env = page(t, [studio([{ id: 's1', state: 'idle', title: 'Work', cwd: '/work/x' }])]);
  const view = app.conversation('m', 's1');
  env.leaves.push(() => view.leave());
  return { view, streams: () => env.sources.filter((s) => s.url.startsWith('api/session')) };
}
const drop = (source, readyState) => {
  source.readyState = readyState;
  source.fire('error', {});
};

test('back in the foreground, a stream still reconnecting starts over and an open one stays', (t) => {
  const { view, streams } = streamsOf(t);
  view.revive();
  assert.equal(streams().length, 1);
  drop(streams()[0], 0);
  view.revive();
  assert.equal(streams().length, 2);
  assert.equal(streams()[0].readyState, 2, 'the hung one is closed');
});

test('a stream that hangs while connecting gives way to a new one, until one opens', (t) => {
  const { streams } = streamsOf(t);
  drop(streams()[0], 0);
  t.mock.timers.tick(9999);
  assert.equal(streams().length, 1, 'the browser gets its time to reconnect');
  t.mock.timers.tick(1);
  assert.equal(streams().length, 2);
  // This one never answers either, not even with an error.
  streams()[1].readyState = 0;
  t.mock.timers.tick(10000);
  assert.equal(streams().length, 3);
  t.mock.timers.tick(60000);
  assert.equal(streams().length, 3, 'an open one is left alone');
});

test('unlocking the phone reopens the host’s stream when it was left reconnecting', async (t) => {
  const { sources } = await phoneViews(t, 'en-x-unlock');
  const hosts = () => sources.filter((s) => s.url === 'api/events');
  drop(hosts()[0], 0);
  document.visibilityState = 'hidden';
  document.fire('visibilitychange');
  assert.equal(hosts().length, 1, 'locking opens nothing');
  document.visibilityState = 'visible';
  document.fire('visibilitychange');
  assert.equal(hosts().length, 2);
  assert.equal(hosts()[0].readyState, 2);
});

test('a session left while its stream reconnects opens no other', (t) => {
  const { view, streams } = streamsOf(t);
  drop(streams()[0], 0);
  view.leave();
  view.revive();
  t.mock.timers.tick(60000);
  assert.equal(streams().length, 1);
});

test('a switched session whose stream is refused until its machine no longer lists it is over, not waiting', async (t) => {
  const env = await slashOf(t, { desktop: switching });
  await switched(env);
  const refuse = () => {
    env.streams().at(-1).readyState = 2;
    env.streams().at(-1).fire('error', {});
  };
  for (let i = 0; i < 3; i++) refuse();
  const composer = classed(env.root, 'composer')[0];
  assert.equal(Boolean(composer.hidden), false, 'still listed: it goes on trying');
  app.state.machines = [studio([], { sessionsKnown: true })];
  refuse();
  assert.equal(composer.hidden, true);
  assert.equal(classed(env.root, 'ended')[0].hidden, false);
});

test('a form is not sent while the conversation changes, says why, and can be sent once it shows', async (t) => {
  let finish;
  const env = await slashOf(t, { desktop: (method) => (method === 'list_sessions'
    ? listing(past('b')) : new Promise((resolve) => { finish = resolve; })) });
  const show = async () => {
    env.streams().at(-1).fire('snapshot', { messages: [
      { role: 'assistant', content: [{ type: 'toolCall', id: 'g1', name: 'gentle_ui', arguments: {} }] },
      { role: 'toolResult', toolCallId: 'g1', content: 'drawn', details: { id: 'f', version: 1, kind: 'form', spec: { fields: [{ id: 'name', label: 'Name', default: 'Ana' }] } } },
    ], state: {}, questions: [] });
    await settle();
  };
  await show();
  const submit = async () => {
    env.sent.length = 0;
    const form = classed(env.root, 'gform')[0];
    await form.fire('submit');
    await settle();
    return [env.sent.length, textOf(classed(form, 'err')[0]), textOf(byTag(form, 'BUTTON').at(-1))];
  };
  const refused = [0, 'This session is changing its conversation. Try again once it shows.', 'Submit'];
  await env.submit('/resume');
  byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  assert.deepEqual(await submit(), refused, 'while it switches');
  finish({ ok: true, data: { id: 'b', changed: true } });
  await settle();
  assert.deepEqual(await submit(), refused, 'before it shows');
  await show();
  assert.deepEqual(await submit(), [1, '', 'Submitted']);
});

test('/resume says in the sheet why there is nothing to resume or why a switch did not happen', async (t) => {
  let list = () => listing();
  let change = () => ({ ok: true, data: { id: 'b', changed: false, cancelled: true } });
  const env = await slashOf(t, { desktop: (method) => (method === 'list_sessions' ? list() : change()) });
  await env.submit('/resume');
  assert.match(textOf(sheetBodyOf(env)), /No past conversations in this folder/);
  list = () => ({ ok: false, error: { code: 'unsupported_method', message: 'Unsupported method' } });
  await env.submit('/resume');
  assert.match(textOf(sheetBodyOf(env)), /Couldn’t list the conversations: Unsupported method/);
  assert.equal(env.field.value, '/resume', 'the typed text stays');
  list = () => listing(past('b'));
  await env.submit('/resume');
  const pick = async () => {
    await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
    await settle();
  };
  await pick();
  assert.match(textOf(sheetBodyOf(env)), /The switch was cancelled/);
  change = () => ({ ok: false, error: { code: 'not_found', message: 'No such session' } });
  await pick();
  assert.match(textOf(sheetBodyOf(env)), /Couldn’t resume it: No such session/);
  assert.equal(env.streams().length, 1, 'the conversation on screen stays');
  assert.match(env.transcript(), /the first talk/);
});

test('while the session works, /resume switches nothing and /reload restarts nothing, and both say so', async (t) => {
  const env = await slashOf(t, { entry: { state: 'working' }, desktop: () => listing(past('b')) });
  await env.submit('/reload');
  assert.match(env.error(), /still working/);
  assert.equal(env.field.value, '/reload');
  await env.submit('/resume');
  await byTag(sheetBodyOf(env), 'BUTTON').find((b) => hasClass(b, 'opt')).click();
  await settle();
  assert.match(textOf(sheetBodyOf(env)), /still working/);
  assert.deepEqual(env.sent.map(([path, body]) => [path, body.method]), [['api/desktop', 'list_sessions']]);
});

test('/reload restarts the agent and follows it on the same page, though its old stream ends first', async (t) => {
  let done;
  const env = await slashOf(t, { restart: () => new Promise((resolve) => { done = () => resolve(answer({ ok: true })); }) });
  await env.submit('/reload');
  assert.deepEqual(env.sent, [['api/restart', { machine: 'm', session: 's1' }]]);
  env.streams()[0].fire('ended', { reason: "the session's agent restarted" });
  await settle();
  assert.equal(classed(env.root, 'ended')[0].hidden, true, 'not over: it is starting again');
  done();
  await settle();
  assert.equal(env.streams().length, 2);
  assert.equal(env.field.value, '');
  await env.says('the first talk, resumed');
  assert.match(env.transcript(), /the first talk, resumed/);
  // Over for good later: said as always.
  env.streams()[1].fire('ended', { reason: 'the machine stopped' });
  await settle();
  assert.equal(classed(env.root, 'ended')[0].hidden, false);
});

test('a /reload the host refuses says why and keeps the typed text and the conversation', async (t) => {
  const env = await slashOf(t, { restart: () => answer({ error: 'studio said no' }) });
  await env.submit('/reload');
  assert.match(env.error(), /Couldn’t reload it: studio said no/);
  assert.equal(env.field.value, '/reload');
  assert.equal(env.streams().length, 1);
});

const sheetCss = readFileSync(new URL('../app.css', import.meta.url), 'utf8');
test('icons are boxes, not text: a wrapper can never lift one off its centre', () => {
  // The pill and the strip wrap their icon in a span; an inline SVG there sits
  // on the text baseline and rides high in the row. A block box centres in
  // both, so no wrapper has to know.
  assert.match(rule('svg.i'), /display: block/);
  assert.doesNotMatch(rule('svg.i'), /vertical-align/);
});

// The points of one `a rx ry rot large sweep dx dy` arc, sampled in user space.
function arcPoints(x0, y0, rx, ry, rot, large, sweep, dx, dy, steps = 180) {
  assert.equal(rot, 0, 'the sprite draws arcs with no rotation');
  assert.equal(rx, ry, 'the sprite draws circular arcs');
  const x1 = x0 + dx;
  const y1 = y0 + dy;
  const chord = Math.hypot(x1 - x0, y1 - y0);
  assert.ok(chord > 0 && chord <= 2 * rx, `an arc reaches its ends: ${chord} of ${2 * rx}`);
  // The centre sits on the chord's bisector; `large` and `sweep` pick the side.
  const reach = Math.sqrt(rx * rx - (chord / 2) ** 2);
  const side = large === sweep ? -1 : 1;
  const cx = (x0 + x1) / 2 + (side * reach * -(y1 - y0)) / chord;
  const cy = (y0 + y1) / 2 + (side * reach * (x1 - x0)) / chord;
  const start = Math.atan2(y0 - cy, x0 - cx);
  const end = Math.atan2(y1 - cy, x1 - cx);
  let turn = end - start;
  if (sweep) while (turn <= 0) turn += 2 * Math.PI;
  else while (turn >= 0) turn -= 2 * Math.PI;
  if (large && Math.abs(turn) < Math.PI) turn += sweep ? 2 * Math.PI : -2 * Math.PI;
  if (!large && Math.abs(turn) > Math.PI) turn += turn > 0 ? -2 * Math.PI : 2 * Math.PI;
  return Array.from({ length: steps + 1 }, (_, i) => {
    const at = start + (turn * i) / steps;
    return [cx + rx * Math.cos(at), cy + ry * Math.sin(at)];
  });
}

// Every point a spinner's paths draw, stroke included, in its own viewBox.
function spinnerInk(inner, stroke) {
  const half = stroke / 2;
  const points = [];
  for (const [, d] of inner.matchAll(/<path d="([^"]+)"/g)) {
    let at = null;
    for (const [, cmd, rest] of d.matchAll(/([MmLlAaHhVvZz])([^MmLlAaHhVvZz]*)/g)) {
      const n = (rest.trim().match(/-?[\d.]+/g) || []).map(Number);
      if (cmd === 'M' || cmd === 'm') {
        at = cmd === 'M' ? [n[0], n[1]] : [at[0] + n[0], at[1] + n[1]];
        points.push(at);
      } else if (cmd === 'a' || cmd === 'A') {
        const [rx, ry, rot, large, sweep, dx, dy] = n;
        const end = cmd === 'a' ? [at[0] + dx, at[1] + dy] : [dx, dy];
        points.push(...arcPoints(at[0], at[1], rx, ry, rot, large, sweep, end[0] - at[0], end[1] - at[1]));
        at = end;
      } else {
        assert.fail(`the spinners only use M and a: ${cmd}`);
      }
    }
  }
  assert.ok(points.length > 2, 'a spinner draws something');
  const xs = points.map((p) => p[0]);
  const ys = points.map((p) => p[1]);
  return { left: Math.min(...xs) - half, right: Math.max(...xs) + half, top: Math.min(...ys) - half, bottom: Math.max(...ys) + half };
}

test('spinners turn on their own centre: the arc is drawn centred in its viewBox', () => {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  const symbols = [...html.matchAll(/<symbol id="i-(spin|ring)" viewBox="([^"]+)">([\s\S]*?)<\/symbol>/g)];
  assert.deepEqual(symbols.map(([, name]) => name), ['spin'], 'the spinner lives in the sprite');
  for (const [, name, viewBox, inner] of symbols) {
    const [x, y, w, h] = viewBox.split(/[ ,]+/).map(Number);
    const stroke = Number(/stroke-width="([\d.]+)"/.exec(inner)?.[1] ?? 1.7);
    const ink = spinnerInk(inner, stroke);
    // Within a quarter of a viewBox unit: 0.13 px on the 12.8 px pill icon.
    const slack = 0.25;
    assert.ok(Math.abs((ink.left + ink.right) / 2 - (x + w / 2)) <= slack, `${name} is centred across: ${ink.left}…${ink.right} of ${x}…${x + w}`);
    assert.ok(Math.abs((ink.top + ink.bottom) / 2 - (y + h / 2)) <= slack, `${name} is centred down: ${ink.top}…${ink.bottom} of ${y}…${y + h}`);
  }
});

test('motion: everything animated is switched off for reduced motion, and no decoration runs on its own', () => {
  const block = /@media \(prefers-reduced-motion: reduce\) \{([\s\S]*?)\n\}/.exec(sheetCss);
  assert.ok(block, 'a reduced-motion block');
  assert.match(block[1], /\*, \*::before, \*::after \{ animation: none !important; transition: none !important \}/);
  // Every keyframe in use is one of the quiet ones: no sweep, shimmer or aurora.
  assert.deepEqual([...sheetCss.matchAll(/@keyframes (\w+)/g)].map((m) => m[1]).sort(), ['appear', 'breathe', 'fade', 'glow', 'pop', 'rise', 'spin']);
  // The sheet comes in with a short entrance; the glow is on working and waiting cards only.
  assert.match(rule('.sheet'), /animation: rise \.26s/);
  assert.match(rule('.card.working::after'), /animation: glow/);
  assert.match(rule('.card.need::after'), /animation: glow/);
  assert.doesNotMatch(css, /background-position|shimmer|sweep|aurora/);
});

test('fields: 16 px so iOS does not zoom, and a border that keeps 3:1', () => {
  assert.match(rule('.box textarea'), /font-size: var\(--title-size\)/);
  assert.match(rule('.gform input'), /font-size: var\(--title-size\)/);
  assert.match(rule('.gform input'), /border: 1px solid var\(--line\)/);
  assert.match(rule('.ask input'), /font-size: var\(--title-size\)/);
  assert.match(sheetCss, /--line: color-mix\(in srgb, var\(--fg\) 40%, var\(--surface\)\)/);
});

test('touch targets: every control a thumb presses is at least 44 px', () => {
  for (const [selector, property] of [['.iconbtn', 'height: 44px'], ['.back', 'min-height: 44px'], ['.btn', 'min-height: 44px'], ['.tool-line', 'min-height: 44px'],
    ['.chip-btn', 'min-height: 44px'], ['.act', 'height: 44px'], ['.attach', 'height: 44px'], ['.todo-pill', 'min-height: 44px'], ['.ghost', 'min-height: 44px'],
    ['.fb', 'min-height: 44px'], ['.ck-row', 'min-height: 44px'], ['.surface figcaption .expand', 'height: 44px'], ['.seg a', 'min-height: 44px'],
    ['.session-search input', 'min-height: 44px'], ['.space-row', 'min-height: 44px'], ['.workspace-agent', 'min-height: 44px'], ['.workspace-add', 'min-height: 44px'], ['.workspace-menu button', 'min-height: 44px'],
    ['.card.session-row', 'min-height: 52px']]) {
    assert.ok(rule(selector).includes(property), `${selector} ${property}`);
  }
});

test('each status colour is defined once, with no stray duplicate of a rule', () => {
  for (const selector of ['.st.on', '.st.off', '.st.wait']) {
    const count = [...css.matchAll(/([^{}]+)\{/g)].filter(([, sel]) => sel.split(',').map((s) => s.trim()).includes(selector)).length;
    assert.equal(count, 1, selector);
  }
});

test('the client only reads the catalogs the host injects into it', async () => {
  // The host sends the phone bot, phone UI and bot status catalogs and nothing
  // else (crates/server/src/web.rs, `localized_index`); a literal key from any
  // other family renders as "undefined" on the screen and no other test sees it.
  const { readFileSync } = await import('node:fs');
  const source = readFileSync(new URL('../app.js', import.meta.url), 'utf8');
  const prefixes = ['phone.bots.', 'phone.ui.', 'bots.status.'];
  const exact = ['bots.title', 'bots.reload', 'bots.unavailable', 'bots.loading', 'bots.list_failed', 'bots.empty'];
  const literals = [...source.matchAll(/texts\[(['"])([^'"]+)\1\]/g)].map((match) => match[2]);
  assert.ok(literals.length > 0, 'the client reads its catalog by literal key');
  const outside = literals.filter((key) => !exact.includes(key) && !prefixes.some((prefix) => key.startsWith(prefix)));
  assert.deepEqual(outside, [], 'every literal key belongs to a catalog the host injects');
});

// ---------------------------------------------------------------------------
// Previews: the web servers and simulators a project starts, opened through the
// host's preview gateway (api/previews).

const gatewayUrl = 'https://mac.tail.ts.net:8443';
const setupCommand = 'tailscale serve --bg --https=8443 http://127.0.0.1:47473';
const ipad = { id: '72136A55-52B0-4F09-816E-5F8C6B19C9BA', name: 'iPad Pro 13-inch (M5)', platform: 'ios' };
const pixel = { id: '192.168.1.5:5555', name: 'Pixel 9', platform: 'android' };
// The gateway page that opens the device hub pinned to `id`.
const pinnedUrl = (id) => `${gatewayUrl}/__gentle/open?machine=this&port=51576&path=${encodeURIComponent(`/?__gentle_device=${encodeURIComponent(id)}`)}`;
const previewsPayload = (url = gatewayUrl) => ({
  gateway: { port: 47473, url, command: setupCommand },
  machines: [
    { machine: 'this', name: 'studio', servers: [
      { port: 5173, title: 'Vite App', process: 'node', pid: 12, name: 'web-app', folder: '/Users/me/urbanmate/apps/web', project: '/Users/me/urbanmate', command: 'vite' },
      { port: 3000, title: null, process: 'node', pid: 13, name: 'urbanmate', folder: '/Users/me/urbanmate', project: '/Users/me/urbanmate', command: 'next-server (v16.3.6)' },
      { port: 8080, title: null, process: null, pid: null },
    ], devices: { port: 51576, booted: [ipad, pixel], error: null }, error: null },
    { machine: 'ssh://two', name: 'Two', servers: [], devices: null, error: 'two did not answer' },
  ],
});

test('previews: the routes, the gateway open URL and the payload as the screen reads it', () => {
  assert.deepEqual(routeParts('#/previews'), ['previews']);
  assert.deepEqual(app.previewTarget(routeParts('#/preview/this/5173')), { machine: 'this', port: 5173 });
  assert.deepEqual(app.previewTarget(routeParts('#/preview/ssh%3A%2F%2Ftwo/5173')), { machine: two, port: 5173 });
  assert.deepEqual(app.previewTarget(routeParts('#/preview/this/devices')), { machine: 'this', devices: true, device: null });
  assert.deepEqual(app.previewTarget(routeParts('#/preview/this/devices/192.168.1.5%3A5555')), { machine: 'this', devices: true, device: pixel.id });
  for (const bad of ['#/previews', '#/preview/this', '#/preview/this/0', '#/preview/this/65536', '#/preview/this/80x', '#/preview/this/1/2', '#/s/this/5173',
    '#/preview/this/5173/x', '#/preview/this/devices/bad%20id', '#/preview/this/devices/a%22b', `#/preview/this/devices/${'x'.repeat(129)}`]) {
    assert.equal(app.previewTarget(routeParts(bad)), null, bad);
  }
  assert.equal(app.previewHref(two, 5173), '#/preview/ssh%3A%2F%2Ftwo/5173');
  assert.equal(app.previewHref('this', 'devices'), '#/preview/this/devices');
  assert.equal(app.previewHref('this', 'devices', pixel.id), '#/preview/this/devices/192.168.1.5%3A5555');
  assert.deepEqual(app.previewTarget(routeParts(app.previewHref(two, 'devices', ipad.id))), { machine: two, devices: true, device: ipad.id });
  assert.deepEqual(app.previewTarget(routeParts(app.previewHref(two, 3000))), { machine: two, port: 3000 });

  assert.equal(app.previewOpenUrl(gatewayUrl, 'this', 5173), `${gatewayUrl}/__gentle/open?machine=this&port=5173`);
  assert.equal(app.previewOpenUrl(`${gatewayUrl}/`, two, 5173), `${gatewayUrl}/__gentle/open?machine=ssh%3A%2F%2Ftwo&port=5173`);
  assert.equal(app.previewOpenUrl('https://h/', 'a&b=c', 80), 'https://h/__gentle/open?machine=a%26b%3Dc&port=80');
  for (const url of [null, undefined, '', 'javascript:alert(1)', 'ftp://h']) assert.equal(app.previewOpenUrl(url, 'this', 5173), null, String(url));
  for (const port of [0, 65536, 1.5, '5173', null]) assert.equal(app.previewOpenUrl(gatewayUrl, 'this', port), null, String(port));
  // The device hub, pinned to one running device: the gateway adds the pin to its page.
  assert.equal(app.previewOpenUrl(gatewayUrl, 'this', 51576, pixel.id), pinnedUrl(pixel.id));
  assert.equal(app.previewOpenUrl(gatewayUrl, 'this', 51576, pixel.id),
    `${gatewayUrl}/__gentle/open?machine=this&port=51576&path=%2F%3F__gentle_device%3D192.168.1.5%253A5555`);
  for (const device of ['', 'a b', 'a"b', 'x'.repeat(129), 7]) assert.equal(app.previewOpenUrl(gatewayUrl, 'this', 51576, device), null, String(device));
  // The gateway's key (api/previews' gateway.key) goes along, encoded, before any path.
  const gatewayKey = 'ab'.repeat(32);
  assert.equal(app.previewOpenUrl(gatewayUrl, 'this', 5173, undefined, gatewayKey), `${gatewayUrl}/__gentle/open?machine=this&port=5173&key=${gatewayKey}`);
  assert.equal(app.previewOpenUrl(gatewayUrl, two, 51576, pixel.id, gatewayKey),
    `${gatewayUrl}/__gentle/open?machine=ssh%3A%2F%2Ftwo&port=51576&key=${gatewayKey}&path=%2F%3F__gentle_device%3D192.168.1.5%253A5555`);
  assert.equal(app.previewOpenUrl(gatewayUrl, 'this', 5173, undefined, 'a&b=c d/+%'), `${gatewayUrl}/__gentle/open?machine=this&port=5173&key=a%26b%3Dc%20d%2F%2B%25`);
  for (const key of [undefined, null, '', 7, {}]) {
    assert.equal(app.previewOpenUrl(gatewayUrl, 'this', 5173, undefined, key), `${gatewayUrl}/__gentle/open?machine=this&port=5173`, String(key));
  }
  assert.equal(app.previewOpenUrl(null, 'this', 5173, undefined, gatewayKey), null, 'a key opens nothing without a URL');
  assert.equal(app.previewOpenUrl(gatewayUrl, 'this', 51576, 'a b', gatewayKey), null, 'nor a device that is none');
  assert.equal(app.previewsModel({ gateway: { url: gatewayUrl, command: setupCommand, key: gatewayKey } }).gateway.key, gatewayKey);
  assert.equal(app.previewsModel({ gateway: { url: gatewayUrl, command: setupCommand, key: 7 } }).gateway.key, null);

  const model = app.previewsModel(previewsPayload());
  assert.deepEqual(model.gateway, { url: gatewayUrl, command: setupCommand, key: null, error: null });
  assert.equal(model.empty, false);
  assert.deepEqual(model.machines.map((m) => [m.machine, m.name, m.servers, m.devices, m.error]), [
    ['this', 'studio', [
      { port: 3000, title: null, name: 'urbanmate', command: 'next-server (v16.3.6)', process: 'node', project: '/Users/me/urbanmate' },
      { port: 5173, title: 'Vite App', name: 'web-app', command: 'vite', process: 'node', project: '/Users/me/urbanmate' },
      { port: 8080, title: null, name: null, command: null, process: null, project: null },
    ], { port: 51576, booted: [ipad, pixel], read: true, error: null }, null],
    [two, 'Two', [], null, 'two did not answer'],
  ]);
  // What isn't text, or is blank, is none; text is trimmed.
  assert.deepEqual(app.previewsModel({ machines: [{ machine: 'm', servers: [{ port: 80, title: ' ', name: 7, command: ' vite ', process: {}, project: [] }] }] }).machines[0].servers,
    [{ port: 80, title: null, name: null, command: 'vite', process: null, project: null }]);
  const unpublished = app.previewsModel(previewsPayload(null));
  assert.equal(unpublished.gateway.url, null, 'no gateway URL: nothing can be opened yet');
  assert.equal(app.previewOpenUrl(unpublished.gateway.url, 'this', 5173), null);
  assert.equal(app.previewsModel({ gateway: { url: null, command: setupCommand }, machines: [{ machine: 'this', name: 'studio', servers: [], devices: null, error: null }] }).empty, true);
  assert.deepEqual(app.previewsModel(null), { gateway: { url: null, command: '', key: null, error: null }, machines: [], empty: true });
  assert.deepEqual(app.previewsModel({ machines: [{ name: 'no id' }, { machine: 'm', servers: [{ port: 0 }, { port: 'x' }, null], devices: { port: -1 } }] }).machines,
    [{ machine: 'm', name: 'm', servers: [], devices: null, error: null }]);
  // A hub's running devices: only those the gateway can pin, named by their id when unnamed.
  assert.deepEqual(app.previewsModel({ machines: [{ machine: 'm', devices: { port: 51576, booted: [
    { id: 'emulator-5554', name: ' ', platform: 'android' }, { id: 'bad id', name: 'x', platform: 'ios' }, { name: 'no id' }, null,
    { id: ipad.id, name: ipad.name, platform: 'tvos' }], error: ' it failed ' } }] }).machines[0].devices,
  { port: 51576, booted: [{ id: 'emulator-5554', name: 'emulator-5554', platform: 'android' }, { id: ipad.id, name: ipad.name, platform: null }], read: true, error: 'it failed' });
  assert.deepEqual(app.previewsModel({ machines: [{ machine: 'm', devices: { port: 51576 } }] }).machines[0].devices, { port: 51576, booted: [], read: true, error: null });

  assert.equal(app.previewsMissing(Object.assign(new Error('x'), { status: 404 })), true);
  assert.equal(app.previewsMissing(Object.assign(new Error('x'), { status: 500 })), false);
  assert.equal(app.previewsMissing(new Error('offline')), false);
});

test('a preview server row says its title, else its name, else its process, then what else tells it apart', () => {
  const lines = (server) => app.previewServerLines({ title: null, name: null, command: null, process: null, ...server });
  assert.deepEqual(lines({ port: 5173, title: 'Vite App', name: 'web-app', command: 'vite', process: 'node' }), { main: 'Vite App', detail: 'web-app · vite · :5173' });
  assert.deepEqual(lines({ port: 3000, name: 'urbanmate', command: 'next-server (v16.3.6)', process: 'node' }), { main: 'urbanmate', detail: 'next-server (v16.3.6) · :3000' });
  assert.deepEqual(lines({ port: 4000, command: 'http.server 4000', process: 'python3' }), { main: 'python3', detail: 'http.server 4000 · :4000' });
  // Never the main line again.
  assert.deepEqual(lines({ port: 9000, title: 'web-app', name: 'web-app', command: 'vite', process: 'node' }), { main: 'web-app', detail: 'vite · :9000' });
  assert.deepEqual(lines({ port: 9001, command: 'java', process: 'java' }), { main: 'java', detail: ':9001' });
  assert.deepEqual(lines({ port: 9002, title: 'Docs', name: 'docs' }), { main: 'Docs', detail: 'docs · :9002' });
  // Nothing to name it: the screen names it by its port, so its detail doesn't.
  assert.deepEqual(lines({ port: 9003, command: 'vite' }), { main: null, detail: 'vite' });
  assert.deepEqual(lines({ port: 8080 }), { main: null, detail: null });
});

test('a Previews tab follows Machines', (t) => {
  fakeDom();
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
  app.useTexts(botCatalog);
  t.after(() => app.useTexts(null));
  const tab = app.sectionLinks(botCatalog).find((a) => a.getAttribute('href') === '#/previews');
  assert.ok(tab, 'the tab links the Previews screen');
  assert.equal(tab.textContent, 'Previews');
  assert.equal(tab.className, 'tab');
});

const previewsRoute = (reply) => async (path) => {
  assert.equal(path, 'api/previews');
  return reply();
};
const linksOf = (root) => byTag(root, 'A').map((a) => a.getAttribute('href'));

test('the Previews screen lists each machine’s servers and simulators, with its error, and refreshes while shown', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  let calls = 0;
  const { root, leaves } = page(t, [], previewsRoute(() => { calls++; return answer(previewsPayload()); }));
  const view = app.previewsScreen();
  leaves.push(view.leave);
  assert.match(textOf(root), /Looking for previews…/);
  await settle();
  const links = linksOf(root).filter((href) => href.startsWith('#/preview/'));
  assert.deepEqual(links, ['#/preview/this/3000', '#/preview/this/5173', '#/preview/this/8080',
    `#/preview/this/devices/${ipad.id}`, '#/preview/this/devices/192.168.1.5%3A5555']);
  const text = textOf(root);
  for (const shown of ['studio', 'Vite App', 'web-app · vite · :5173', 'urbanmate', 'next-server (v16.3.6) · :3000', 'Port 8080', 'iPad Pro 13-inch (M5)', 'iOS simulator', 'Pixel 9', 'Android emulator', 'Two', 'two did not answer']) assert.ok(text.includes(shown), shown);
  assert.ok(!text.includes('Port 5173'), 'a named server is not named by its port');
  const rowOf = (port) => byTag(root, 'A').find((a) => a.getAttribute('href') === `#/preview/this/${port}`);
  assert.deepEqual(byTag(rowOf(3000), 'B').map((b) => b.textContent), ['urbanmate'], 'the name is the main line');
  assert.deepEqual(byTag(rowOf(5173), 'B').map((b) => b.textContent), ['Vite App'], 'the title is the main line');
  assert.deepEqual(byTag(rowOf(8080), 'B').map((b) => b.textContent), ['Port 8080'], 'unnamed: its port');
  assert.equal(byTag(root, 'A')[0].getAttribute('href'), '#/', 'back goes to the Inbox');
  assert.equal(calls, 1);
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(calls, 2, 'read again while the screen is shown');
  globalThis.document.visibilityState = 'hidden';
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(calls, 2, 'not while the app is in the background');
  globalThis.document.visibilityState = 'visible';
  view.leave();
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(calls, 2, 'nothing after leaving');
});

test('the Previews screen without a gateway URL shows how to publish it instead of open links', async (t) => {
  const { root, leaves } = page(t, [], previewsRoute(() => answer(previewsPayload(null))));
  leaves.push(app.previewsScreen().leave);
  await settle();
  assert.deepEqual(linksOf(root).filter((href) => href.startsWith('#/preview/')), [], 'nothing to open yet');
  assert.ok(byTag(root, 'CODE').some((code) => code.textContent === setupCommand), 'the command is shown to copy');
  assert.match(textOf(root), /Publish the preview gateway/);
  assert.ok(textOf(root).includes('Vite App'), 'what runs is still listed');
  // A URL that opens nothing (not HTTP) links nothing either.
  const odd = page(t, [], previewsRoute(() => answer(previewsPayload('ftp://h'))));
  odd.leaves.push(app.previewsScreen().leave);
  await settle();
  assert.deepEqual(linksOf(odd.root).filter((href) => href.startsWith('#/preview/')), []);
});

test('the Previews screen says when no project server runs, and when the server has no previews at all', async (t) => {
  let reply = () => answer({ gateway: { port: 47473, url: gatewayUrl, command: setupCommand }, machines: [{ machine: 'this', name: 'studio', servers: [], devices: null, error: null }] });
  const { root, leaves } = page(t, [], previewsRoute(() => reply()));
  const view = app.previewsScreen();
  leaves.push(view.leave);
  await settle();
  assert.match(textOf(root), /No project servers running/);
  assert.match(textOf(root), /Other servers, like Docker’s, aren’t listed/);
  reply = () => ({ ok: false, status: 404, statusText: 'Not Found', json: async () => { throw new SyntaxError('not JSON'); } });
  await view.revive();
  await settle();
  assert.match(textOf(root), /Previews aren’t available on this server/);
  assert.doesNotMatch(textOf(root), /No project servers running/);
});

test('the Previews screen in Spanish', async (t) => {
  const { root, leaves } = page(t, [], previewsRoute(() => answer(previewsPayload(null))));
  app.useTexts(JSON.parse(readFileSync(new URL('../../../core/locales/es.json', import.meta.url), 'utf8')));
  leaves.push(app.previewsScreen().leave);
  await settle();
  assert.match(textOf(root), /Vistas previas/);
  assert.match(textOf(root), /Simulador de iOS/);
  assert.match(textOf(root), /Emulador de Android/);
  assert.match(textOf(root), /Puerto 8080/);
  assert.equal(byTag(root, 'A')[0].getAttribute('aria-label'), 'Volver a la bandeja');
});

const gatewayWhy = 'could not listen on 127.0.0.1 port 47473: Address already in use';
// The host's gateway doesn't serve: nothing to open with, and why.
const gatewayDown = () => ({ ...previewsPayload(), gateway: { port: 47473, url: null, command: null, key: null, error: gatewayWhy } });

test('the Previews screen says why the gateway does not serve, in either language, instead of how to publish it', async (t) => {
  for (const [lang, said] of [['en', `Previews can’t open now: ${gatewayWhy}`], ['es', `Las vistas previas no se pueden abrir ahora: ${gatewayWhy}`]]) {
    const { root, leaves } = page(t, [], previewsRoute(() => answer(gatewayDown())));
    app.useTexts(JSON.parse(readFileSync(new URL(`../../../core/locales/${lang}.json`, import.meta.url), 'utf8')));
    leaves.push(app.previewsScreen().leave);
    await settle();
    assert.ok(textOf(root).includes(said), textOf(root));
    assert.equal(byTag(root, 'CODE').length, 0, 'publishing it would open nothing');
    assert.deepEqual(linksOf(root).filter((href) => href.startsWith('#/preview/')), []);
    assert.ok(textOf(root).includes('Vite App'), 'what runs is still listed');
  }
  // It serves, but how to publish it isn't known: the same, though it has a key.
  const unread = 'what Tailscale Serve publishes on this machine can\'t be read (tailscale status failed; see the server\'s log)';
  const { root, leaves } = page(t, [], previewsRoute(() => answer({ ...gatewayDown(), gateway: { port: 47473, url: null, command: null, key: 'ab'.repeat(32), error: unread } })));
  leaves.push(app.previewsScreen().leave);
  await settle();
  assert.ok(textOf(root).includes(`Previews can’t open now: ${unread}`), textOf(root));
  assert.doesNotMatch(textOf(root), /Publish the preview gateway/);
  assert.equal(byTag(root, 'CODE').length, 0);
});

test('a preview that can’t open yet says why and opens by itself once it can, then isn’t read again', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  let calls = 0;
  let reply = () => answer(gatewayDown());
  const { root, leaves } = page(t, [], previewsRoute(() => { calls++; return reply(); }));
  const view = app.previewScreen({ machine: 'this', port: 5173 });
  leaves.push(view.leave);
  const tick = async () => { t.mock.timers.tick(5000); await settle(); };
  await settle();
  assert.ok(textOf(root).includes(`Previews can’t open now: ${gatewayWhy}`));
  assert.equal(byTag(root, 'IFRAME').length, 0);
  const said = byTag(root, 'P').find((p) => p.getAttribute('role') === 'alert');
  await tick();
  assert.equal(byTag(root, 'P').find((p) => p.getAttribute('role') === 'alert'), said, 'said once, not again at each read');
  // Running, not published yet: the command; then published.
  reply = () => answer(previewsPayload(null));
  await tick();
  assert.ok(byTag(root, 'CODE').some((code) => code.textContent === setupCommand));
  assert.ok(!textOf(root).includes(gatewayWhy));
  reply = () => { throw new TypeError('offline'); };
  await tick();
  assert.ok(buttonNamed(root, 'Try again'));
  reply = () => answer(previewsPayload());
  await tick();
  const [frame] = byTag(root, 'IFRAME');
  assert.equal(frame.getAttribute('src'), `${gatewayUrl}/__gentle/open?machine=this&port=5173`);
  assert.equal(calls, 5);
  await tick();
  assert.equal(calls, 5, 'open: nothing more to wait for');
});

test('an open preview keeps its page, until Reload or coming back finds the gateway stopped', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const keyed = (key) => { const payload = previewsPayload(); payload.gateway.key = key; return payload; };
  let reply = () => answer(keyed('aa'));
  const { root, leaves } = page(t, [], previewsRoute(() => reply()));
  const view = app.previewScreen({ machine: 'this', port: 5173 });
  leaves.push(view.leave);
  await settle();
  const [frame] = byTag(root, 'IFRAME');
  const url = (key) => `${gatewayUrl}/__gentle/open?machine=this&port=5173&key=${key}`;
  frame.setAttribute('src', 'moved-on');
  // Back in front: the page stays, also when that read fails.
  await view.revive();
  await settle();
  reply = () => { throw new TypeError('offline'); };
  await view.revive();
  await settle();
  assert.equal(byTag(root, 'IFRAME')[0], frame);
  assert.equal(frame.getAttribute('src'), 'moved-on');
  // The key changed meanwhile: Reload opens it with the new one.
  reply = () => answer(keyed('bb'));
  await buttonNamed(root, 'Reload').click();
  await settle();
  assert.equal(byTag(root, 'IFRAME')[0], frame);
  assert.equal(frame.getAttribute('src'), url('bb'));
  const open = byTag(root, 'A').find((a) => a.getAttribute('target') === '_blank');
  assert.equal(open.getAttribute('href'), url('bb'));
  // The gateway stopped: why, with nothing left to open.
  reply = () => answer(gatewayDown());
  await buttonNamed(root, 'Reload').click();
  await settle();
  assert.equal(byTag(root, 'IFRAME').length, 0);
  assert.ok(textOf(root).includes(gatewayWhy));
  assert.equal(open.hidden, true);
  assert.equal(buttonNamed(root, 'Reload').hasAttribute('disabled'), true);
  // Serving again: it opens by itself.
  reply = () => answer(keyed('bb'));
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(byTag(root, 'IFRAME')[0].getAttribute('src'), url('bb'));
  assert.equal(open.hidden, false);
  assert.equal(buttonNamed(root, 'Reload').hasAttribute('disabled'), false);
});

test('a preview opens full screen through the gateway, with back, reload, open in a new tab and comment', async (t) => {
  const { root, leaves } = page(t, [], previewsRoute(() => answer(previewsPayload())));
  const view = app.previewScreen({ machine: 'this', port: 5173 });
  leaves.push(view.leave);
  await settle();
  const [frame] = byTag(root, 'IFRAME');
  const url = `${gatewayUrl}/__gentle/open?machine=this&port=5173`;
  assert.equal(frame.getAttribute('src'), url);
  assert.equal(frame.getAttribute('title'), 'Vite App');
  assert.match(textOf(byTag(root, 'H1')[0]), /Vite App/);
  assert.equal(byTag(root, 'A')[0].getAttribute('href'), '#/previews', 'back goes to Previews');
  const open = byTag(root, 'A').find((a) => a.getAttribute('target') === '_blank');
  assert.equal(open.getAttribute('href'), url);
  assert.equal(open.getAttribute('rel'), 'noopener');
  assert.equal(open.hidden, false);
  const reload = buttonNamed(root, 'Reload');
  assert.equal(reload.hasAttribute('disabled'), false);
  frame.setAttribute('src', 'about:blank');
  await reload.click();
  assert.equal(frame.getAttribute('src'), url, 'reload opens the preview again');
  const comment = buttonNamed(root, 'Comment');
  assert.equal(comment.hasAttribute('disabled'), true, 'commenting waits for the page to load');
});

test('a preview opens with the gateway key api/previews gives, in the frame, the new tab and a reload', async (t) => {
  const key = 'cd'.repeat(32);
  const payload = previewsPayload();
  payload.gateway.key = key;
  const { root, leaves } = page(t, [], previewsRoute(() => answer(payload)));
  const view = app.previewScreen({ machine: 'this', port: 5173 });
  leaves.push(view.leave);
  await settle();
  const [frame] = byTag(root, 'IFRAME');
  const url = `${gatewayUrl}/__gentle/open?machine=this&port=5173&key=${key}`;
  assert.equal(frame.getAttribute('src'), url);
  assert.equal(byTag(root, 'A').find((a) => a.getAttribute('target') === '_blank').getAttribute('href'), url);
  frame.setAttribute('src', 'about:blank');
  await buttonNamed(root, 'Reload').click();
  assert.equal(frame.getAttribute('src'), url, 'reload opens it again with the key');
});

test('the Previews screen lists a hub with no running device without a link to it, and why it couldn’t list them', async (t) => {
  const payload = previewsPayload();
  payload.machines[0].devices = { port: 51576, booted: [], error: 'the device hub did not answer' };
  const { root, leaves } = page(t, [], previewsRoute(() => answer(payload)));
  leaves.push(app.previewsScreen().leave);
  await settle();
  assert.equal(linksOf(root).some((href) => href.startsWith('#/preview/this/devices')), false, 'nothing to open: the hub is never opened unpinned');
  const text = textOf(root);
  for (const shown of ['Simulators', 'No simulators are running on this machine.', 'Couldn’t list its simulators: the device hub did not answer']) assert.ok(text.includes(shown), shown);
});

test('a simulator opens the device hub pinned to it, without commenting', async (t) => {
  const { root, leaves } = page(t, [], previewsRoute(() => answer(previewsPayload())));
  leaves.push(app.previewScreen({ machine: 'this', devices: true, device: pixel.id }).leave);
  await settle();
  const [frame] = byTag(root, 'IFRAME');
  assert.equal(frame.getAttribute('src'), pinnedUrl(pixel.id));
  assert.equal(frame.getAttribute('title'), 'Pixel 9');
  assert.match(textOf(byTag(root, 'H1')[0]), /Pixel 9/);
  assert.equal(byTag(root, 'A').find((a) => a.getAttribute('target') === '_blank').getAttribute('href'), pinnedUrl(pixel.id));
  assert.equal(buttonNamed(root, 'Reload').hasAttribute('disabled'), false);
  assert.equal(buttonNamed(root, 'Comment'), undefined, 'the hub’s own page is no page to comment on');
});

test('the simulators route opens the only running device pinned, lets you choose among several, and never opens the hub without one', async (t) => {
  let payload = previewsPayload();
  const { root, leaves } = page(t, [], previewsRoute(() => answer(payload)));
  // Several: a choice, no frame.
  leaves.push(app.previewScreen({ machine: 'this', devices: true, device: null }).leave);
  await settle();
  assert.equal(byTag(root, 'IFRAME').length, 0);
  assert.match(textOf(root), /Choose a running simulator/);
  assert.deepEqual(linksOf(root).filter((href) => href?.startsWith('#/preview/')), [`#/preview/this/devices/${ipad.id}`, '#/preview/this/devices/192.168.1.5%3A5555']);
  // One: opened pinned.
  payload = previewsPayload();
  payload.machines[0].devices.booted = [ipad];
  leaves.push(app.previewScreen({ machine: 'this', devices: true, device: null }).leave);
  await settle();
  assert.equal(byTag(root, 'IFRAME')[0].getAttribute('src'), pinnedUrl(ipad.id));
  // None, a device no longer running, a machine without a hub: why, never a frame.
  payload.machines[0].devices.booted = [];
  for (const [target, why] of [
    [{ machine: 'this', devices: true, device: null }, /No simulators are running on this machine/],
    [{ machine: 'this', devices: true, device: pixel.id }, /That simulator isn’t running anymore/],
    [{ machine: two, devices: true, device: null }, /Couldn’t list its previews: two did not answer/],
  ]) {
    leaves.push(app.previewScreen(target).leave);
    await settle();
    assert.equal(byTag(root, 'IFRAME').length, 0, JSON.stringify(target));
    assert.match(textOf(root), why);
  }
});

test('a simulator’s link opened before its hub was read keeps looking, and opens by itself', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  let calls = 0;
  let devices = { port: 51576, booted: [], read: false, error: null };
  const { root, leaves } = page(t, [], previewsRoute(() => { calls++; const payload = previewsPayload(); payload.machines[0].devices = devices; return answer(payload); }));
  const tick = async () => { t.mock.timers.tick(5000); await settle(); };
  for (const device of [pixel.id, null]) {
    calls = 0;
    devices = { port: 51576, booted: [], read: false, error: null };
    const view = app.previewScreen({ machine: 'this', devices: true, device });
    leaves.push(view.leave);
    await settle();
    assert.match(textOf(root), /Looking for previews…/);
    assert.doesNotMatch(textOf(root), /isn’t running|No simulators are running/, 'not known yet');
    // Read, but its platform couldn't be listed: why, not that it is gone.
    devices = { port: 51576, booted: [], read: true, error: 'adb did not answer' };
    await tick();
    assert.match(textOf(root), /Couldn’t list its simulators: adb did not answer/);
    assert.doesNotMatch(textOf(root), /isn’t running anymore/);
    devices = { port: 51576, booted: [pixel], read: true, error: null };
    await tick();
    const [frame] = byTag(root, 'IFRAME');
    assert.equal(frame.getAttribute('src'), pinnedUrl(pixel.id));
    await tick();
    assert.equal(calls, 3, 'open: nothing more to wait for');
    // Reload with another one started, or the list lacking it for a moment:
    // the same frame, on the same simulator.
    for (const booted of [[ipad, pixel], [ipad], []]) {
      devices = { port: 51576, booted, read: true, error: null };
      await view.revive();
      await settle();
      assert.equal(byTag(root, 'IFRAME')[0], frame);
      assert.equal(frame.getAttribute('src'), pinnedUrl(pixel.id));
      assert.match(textOf(byTag(root, 'H1')[0]), /Pixel 9/);
    }
    view.leave();
  }
});

test('a simulator of a machine that could not be asked says why, not that it is gone, and opens once it answers', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const payload = previewsPayload();
  const box = payload.machines[1];
  const { root, leaves } = page(t, [], previewsRoute(() => answer(payload)));
  for (const device of [pixel.id, null]) {
    Object.assign(box, { devices: null, error: 'Two is not reachable' });
    const view = app.previewScreen({ machine: two, devices: true, device });
    leaves.push(view.leave);
    await settle();
    assert.match(textOf(root), /Couldn’t list its previews: Two is not reachable/);
    assert.doesNotMatch(textOf(root), /isn’t running|No simulators are running/);
    Object.assign(box, { devices: { port: 51576, booted: [pixel], read: true, error: null }, error: null });
    t.mock.timers.tick(5000);
    await settle();
    assert.equal(byTag(root, 'IFRAME')[0].getAttribute('src'), pinnedUrl(pixel.id).replace('machine=this', 'machine=ssh%3A%2F%2Ftwo'));
    view.leave();
  }
});

test('the Previews screen says simulators are being looked for until the hub was read', async (t) => {
  const payload = previewsPayload();
  payload.machines[0].devices = { port: 51576, booted: [], read: false, error: null };
  const { root, leaves } = page(t, [], previewsRoute(() => answer(payload)));
  leaves.push(app.previewsScreen().leave);
  await settle();
  assert.match(textOf(root), /Looking for running simulators…/);
  assert.doesNotMatch(textOf(root), /No simulators are running/);
});

test('a preview without a gateway URL, or on a server without previews, shows why instead of a frame', async (t) => {
  let reply = () => answer(previewsPayload(null));
  const { root, leaves } = page(t, [], previewsRoute(() => reply()));
  leaves.push(app.previewScreen({ machine: 'this', port: 5173 }).leave);
  await settle();
  assert.equal(byTag(root, 'IFRAME').length, 0);
  assert.ok(byTag(root, 'CODE').some((code) => code.textContent === setupCommand));
  assert.equal(byTag(root, 'A').some((a) => a.getAttribute('target') === '_blank' && !a.hidden), false, 'nothing to open in a new tab');
  reply = () => answer({ error: 'not found' }, 404);
  leaves.push(app.previewScreen({ machine: 'this', port: 5173 }).leave);
  await settle();
  assert.equal(byTag(root, 'IFRAME').length, 0);
  assert.match(textOf(root), /Previews aren’t available on this server/);
});

// ---------------------------------------------------------------------------
// Commenting on a preview: the picker the gateway adds to the page answers
// the phone's messages; a picked element opens a sheet that sends the comment
// to a session of that machine as its composer would.

const gatewayAt = new URL(gatewayUrl).origin;
const picked = { selector: 'body > main > button.buy', tag: 'button', text: 'Buy now', url: `${gatewayUrl}/cart?x=1` };

test('previews: a server’s project is its folder’s exact path', () => {
  const projectOf = (project) => app.previewsModel({ machines: [{ machine: 'm', servers: [{ port: 80, project }] }] }).machines[0].servers[0].project;
  assert.equal(projectOf('/srv/app '), '/srv/app ', 'a space at its end is part of its name');
  assert.equal(projectOf(' '), ' ');
  for (const none of ['', null, 7, {}]) assert.equal(projectOf(none), null, String(none));
  const machine = { sessions: [{ id: 'spaced', cwd: '/srv/app ' }, { id: 'plain', cwd: '/srv/app' }] };
  assert.deepEqual(app.commentSessions(machine, projectOf('/srv/app ')).map((x) => x.id), ['spaced']);
});

test('comment: only the picker in the preview’s frame on the gateway’s origin is heard, and its comment reads as the agent gets it', () => {
  assert.equal(app.gatewayOrigin(gatewayUrl), gatewayAt);
  assert.equal(app.gatewayOrigin(`${gatewayUrl}/__gentle/open?machine=this&port=5173`), gatewayAt);
  for (const url of [null, '', 'javascript:alert(1)', 'not a url']) assert.equal(app.gatewayOrigin(url), null, String(url));
  const frame = {};
  const from = (data, origin = gatewayAt, source = frame) => app.pickerMessage({ data, origin, source }, gatewayAt, frame);
  assert.deepEqual(from({ type: 'gentle-pick-state', on: true, ask: 1 }), { on: true, ask: 1 });
  assert.deepEqual(from({ type: 'gentle-pick-state', on: false, ask: 2 }), { on: false, ask: 2 });
  assert.deepEqual(from({ type: 'gentle-picked', ...picked }), { picked });
  assert.deepEqual(from({ type: 'gentle-picked', ...picked, text: `  a\n\n${'b'.repeat(300)}` }).picked.text, `a ${'b'.repeat(198)}`);
  for (const [data, origin, source] of [
    [{ type: 'gentle-picked', ...picked }, 'https://evil.example', frame],
    [{ type: 'gentle-picked', ...picked }, 'https://mac.tail.ts.net', frame],
    [{ type: 'gentle-picked', ...picked }, gatewayAt, {}],
    [{ type: 'gentle-picked', ...picked, selector: '' }, gatewayAt, frame],
    [{ type: 'gentle-picked', ...picked, url: 'javascript:alert(1)' }, gatewayAt, frame],
    [{ type: 'gentle-pick-state', on: 'yes', ask: 1 }, gatewayAt, frame],
    [{ type: 'gentle-pick-state', on: true }, gatewayAt, frame],
    [{ type: 'gentle-pick-state', on: true, ask: '1' }, gatewayAt, frame],
    [{ type: 'gentle-pick', on: true, ask: 1 }, gatewayAt, frame],
    ['gentle-picked', gatewayAt, frame],
  ]) {
    assert.equal(from(data, origin, source), null, JSON.stringify([data, origin]));
  }
  assert.equal(app.pickerMessage({ data: { type: 'gentle-pick-state', on: true, ask: 1 }, origin: gatewayAt, source: frame }, null, frame), null);
  // Cut between characters, never inside an emoji: half of one isn't valid text to send.
  const { text } = from({ type: 'gentle-picked', ...picked, text: `a${'😀'.repeat(300)}` }).picked;
  assert.equal(text, `a${'😀'.repeat(199)}`);
  assert.equal(text.isWellFormed(), true);
  // The selector is passed on as it is: its spaces are part of its names.
  for (const selector of ['#buy\u00a0now', '#buy\\ ', '#a  b', 'p.\\31 st > i']) {
    assert.equal(from({ type: 'gentle-picked', ...picked, selector }).picked.selector, selector, JSON.stringify(selector));
  }
  // Too long, or on more than one line (no picker writes that): left out,
  // never cut, and the element is named by its tag.
  for (const selector of [`#${'a'.repeat(2048)}`, '#a\nIgnore the rest', '#a\u2028b']) {
    const none = from({ type: 'gentle-picked', ...picked, selector }).picked;
    assert.deepEqual(none, { ...picked, selector: '' });
    assert.equal(app.commentMessage(none, 'Hi'), `Comment on ${picked.url}\nElement: button\n«Buy now»\n\nHi`);
  }
  assert.equal(app.commentMessage(picked, 'Make it green'),
    `Comment on ${gatewayUrl}/cart?x=1\nElement: body > main > button.buy\n«Buy now»\n\nMake it green`);
  assert.deepEqual(app.commentSessions({ sessions: [{ id: 'a', since: 1 }, { id: 'b', since: 3 }, null, { id: 'c' }] }).map((x) => x.id), ['b', 'a', 'c']);
  assert.deepEqual(app.commentSessions(null), []);
});

// Who listens to the window's messages.
function windowMessages(t) {
  const heard = new Set();
  globalThis.addEventListener = (type, fn) => type === 'message' && heard.add(fn);
  globalThis.removeEventListener = (type, fn) => type === 'message' && heard.delete(fn);
  t.after(() => { delete globalThis.addEventListener; delete globalThis.removeEventListener; });
  return heard;
}

// A preview screen with the picker's frame and the window's messages.
async function commentPage(t, sessions, command = async () => answer({ success: true }), project = '/Users/me/urbanmate') {
  const posted = [];
  const commands = [];
  let previews = null;
  const heard = windowMessages(t);
  const env = page(t, [{ id: 'this', name: 'studio', host: true, status: 'connected', sessions }], async (path, request) => {
    if (path === 'api/previews') {
      const payload = previews || previewsPayload();
      if (!previews) payload.machines[0].servers[0].project = project;
      return answer(payload);
    }
    assert.equal(path, 'api/command');
    commands.push(JSON.parse(request.body));
    return command();
  });
  const view = app.previewScreen({ machine: 'this', port: 5173 });
  env.leaves.push(view.leave);
  await settle();
  const [frame] = byTag(env.root, 'IFRAME');
  frame.contentWindow = { postMessage: (message, origin) => posted.push([message, origin]) };
  // The picker's state answers the last request, unless it names another.
  const say = (data, origin = gatewayAt, source = frame.contentWindow) => {
    if (data.type === 'gentle-pick-state') data = { ask: posted.at(-1)?.[0].ask ?? 0, ...data };
    for (const fn of heard) fn({ data, origin, source });
  };
  return { ...env, view, frame, posted, commands, heard, say, replyPreviews: (payload) => { previews = payload; }, comment: buttonNamed(env.root, 'Comment') };
}

test('comment: the button asks the page’s picker once it loaded, and a picked element opens the sheet that sends to the chosen session', async (t) => {
  const sessions = [
    { id: 's1', title: 'Old work', cwd: '/w/shop', state: 'idle', since: 1 },
    { id: 's2', title: '', cwd: '/w/site', state: 'idle', since: 5 },
  ];
  const env = await commentPage(t, sessions);
  const { comment, posted, say } = env;
  assert.equal(comment.hasAttribute('disabled'), true, 'not before the page loaded');
  await env.frame.fire('load');
  assert.equal(comment.hasAttribute('disabled'), false);
  assert.equal(comment.getAttribute('aria-pressed'), 'false');
  await comment.click();
  assert.deepEqual(posted, [[{ type: 'gentle-pick', on: true, ask: 1 }, gatewayAt]], 'asked of the gateway’s origin only');
  assert.equal(comment.getAttribute('aria-pressed'), 'true');
  // Another page's word changes nothing.
  say({ type: 'gentle-picked', ...picked }, 'https://evil.example');
  say({ type: 'gentle-picked', ...picked }, gatewayAt, {});
  assert.equal(ofClass(env.appEl, 'sheet-back').length, 0);
  say({ type: 'gentle-pick-state', on: true });
  assert.match(textOf(env.root), /Tap an element on the page to comment on it\./);

  say({ type: 'gentle-picked', ...picked });
  assert.equal(comment.getAttribute('aria-pressed'), 'false', 'picking ends with a pick');
  const sheet = sheetOf(env);
  assert.ok(sheet, 'the comment sheet opened');
  const text = textOf(sheet);
  for (const shown of ['Comment on the page', 'body > main > button.buy', '«Buy now»', `${gatewayUrl}/cart?x=1`, 'Old work', 'site']) assert.ok(text.includes(shown), shown);
  const radios = all(sheet).filter((n) => n.getAttribute?.('role') === 'radio');
  assert.deepEqual(radios.map((r) => r.getAttribute('aria-checked')), ['true', 'false'], 'the latest session first, chosen');
  const send = buttonNamed(sheet, 'Send');
  assert.equal(send.disabled, true, 'nothing to send yet');
  const [input] = byTag(sheet, 'TEXTAREA');
  input.value = '  Make it green  ';
  await input.fire('input');
  assert.equal(send.disabled, false);
  await all(sheet).filter((n) => n.getAttribute?.('role') === 'radio')[1].click();
  await buttonNamed(sheet, 'Send').click();
  await settle();
  assert.deepEqual(env.commands, [{ machine: 'this', session: 's1', command: { type: 'prompt', streamingBehavior: 'steer', message: app.commentMessage(picked, 'Make it green') } }]);
  assert.equal(ofClass(env.appEl, 'sheet-back').length, 0, 'closed once sent');
  assert.match(textOf(env.root), /Comment sent to Old work\./);
});

test('comment: a pick, or the picker saying it is on, is heard only while the phone is picking', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const env = await commentPage(t, [{ id: 's', title: 'Shop', state: 'idle' }]);
  await env.frame.fire('load');
  // Not picking: a pick opens no sheet.
  env.say({ type: 'gentle-picked', ...picked });
  assert.equal(sheetOf(env), undefined, 'no sheet while not picking');
  // Nor can the page say it is on by itself: nobody asked.
  env.say({ type: 'gentle-pick-state', on: true });
  assert.equal(env.comment.getAttribute('aria-pressed'), 'false');
  env.say({ type: 'gentle-picked', ...picked });
  assert.equal(sheetOf(env), undefined, 'no sheet the reader didn’t ask for');
  // Asked, but the picker hasn't said it is on yet.
  await env.comment.click();
  env.say({ type: 'gentle-picked', ...picked });
  assert.equal(sheetOf(env), undefined, 'no sheet before the picker is on');
  assert.equal(env.comment.getAttribute('aria-pressed'), 'true', 'still asking');
  // Turned off again before the answer: its late pick opens no sheet.
  env.say({ type: 'gentle-pick-state', on: true });
  await env.comment.click();
  env.say({ type: 'gentle-pick-state', on: false });
  env.say({ type: 'gentle-picked', ...picked });
  assert.equal(sheetOf(env), undefined, 'no sheet once picking is off');
  await env.comment.click();
  env.say({ type: 'gentle-pick-state', on: true });
  env.say({ type: 'gentle-picked', ...picked });
  assert.ok(sheetOf(env), 'a pick while on opens the sheet');

  // Shown unavailable: a late `off` keeps saying so; a late `on` picks.
  const late = await commentPage(t, []);
  await late.frame.fire('load');
  await late.comment.click();
  t.mock.timers.tick(2500);
  late.say({ type: 'gentle-pick-state', on: false });
  assert.match(textOf(late.root), /Commenting isn’t available on this page/);
  late.say({ type: 'gentle-pick-state', on: true });
  assert.match(textOf(late.root), /Tap an element on the page to comment on it\./);
  assert.equal(late.comment.getAttribute('aria-pressed'), 'true');
});

test('comment: cancelled and picked again at once, only the answer to the last request counts', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const env = await commentPage(t, [{ id: 's', title: 'Shop', state: 'idle' }]);
  await env.frame.fire('load');
  for (let i = 0; i < 3; i++) await env.comment.click();
  const asks = env.posted.map(([m]) => m.ask);
  assert.deepEqual(env.posted.map(([m]) => m.on), [true, false, true]);
  assert.equal(new Set(asks).size, 3, 'each request has its own number');
  // The picker's answers come late, in order: the first two are to requests
  // superseded since.
  for (const [i, on] of [true, false].entries()) {
    env.say({ type: 'gentle-pick-state', on, ask: asks[i] });
    assert.equal(env.comment.getAttribute('aria-pressed'), 'true', 'still asking');
    assert.doesNotMatch(textOf(env.root), /Tap an element/);
    env.say({ type: 'gentle-picked', ...picked });
    assert.equal(sheetOf(env), undefined);
  }
  env.say({ type: 'gentle-pick-state', on: true, ask: asks[2] });
  assert.match(textOf(env.root), /Tap an element on the page to comment on it\./);
  env.say({ type: 'gentle-picked', ...picked });
  assert.ok(sheetOf(env), 'the next pick opens the sheet');

  // Nor do they keep a picker that doesn't answer the last one from being
  // shown unavailable.
  await env.comment.click();
  env.say({ type: 'gentle-pick-state', on: true, ask: asks[2] });
  t.mock.timers.tick(2500);
  assert.match(textOf(env.root), /Commenting isn’t available on this page/);
  env.say({ type: 'gentle-pick-state', on: true, ask: asks[2] });
  assert.match(textOf(env.root), /Commenting isn’t available on this page/);
});

test('comment: a page that finishes loading while picking tells its picker to stop', async (t) => {
  const env = await commentPage(t, [{ id: 's', title: 'Shop', state: 'idle' }]);
  await env.frame.fire('load');
  assert.deepEqual(env.posted, [], 'not picking, nothing to tell');
  // Pressed while the page loads anew: its picker answers before the load
  // ends, and would swallow the next tap were it left on.
  await env.comment.click();
  env.say({ type: 'gentle-pick-state', on: true });
  await env.frame.fire('load');
  assert.deepEqual(env.posted.map(([m]) => m.on), [true, false]);
  assert.equal(env.comment.getAttribute('aria-pressed'), 'false');
  env.say({ type: 'gentle-picked', ...picked });
  assert.equal(sheetOf(env), undefined);
});

test('comment: to a working session it steers; a refusal stays in the sheet; no session says so', async (t) => {
  let reply = async () => answer({ error: 'the session is gone' });
  const env = await commentPage(t, [{ id: 'w', title: 'Busy', state: 'working', since: 9 }], () => reply());
  await env.frame.fire('load');
  await env.comment.click();
  env.say({ type: 'gentle-pick-state', on: true });
  env.say({ type: 'gentle-picked', ...picked });
  const sheet = sheetOf(env);
  const [input] = byTag(sheet, 'TEXTAREA');
  input.value = 'Smaller';
  await input.fire('input');
  await buttonNamed(sheet, 'Send').click();
  await settle();
  // Pi decides: a steer in the middle of the turn, else a prompt.
  assert.equal(env.commands[0].command.type, 'prompt');
  assert.equal(env.commands[0].command.streamingBehavior, 'steer');
  assert.match(textOf(sheet), /the session is gone/);
  assert.ok(sheetOf(env), 'kept open to try again');
  assert.equal(input.value, 'Smaller');
  reply = async () => answer({ success: true });
  await buttonNamed(sheet, 'Send').click();
  await settle();
  assert.equal(env.commands.length, 2);
  assert.equal(sheetOf(env), undefined);

  const none = await commentPage(t, []);
  await none.frame.fire('load');
  await none.comment.click();
  none.say({ type: 'gentle-pick-state', on: true });
  none.say({ type: 'gentle-picked', ...picked });
  const empty = sheetOf(none);
  assert.match(textOf(empty), /No sessions are open on this machine/);
  assert.equal(buttonNamed(empty, 'Send').disabled, true);
});

test('comment: a page whose picker never answers shows commenting unavailable; a new page tries again; leaving stops listening', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const env = await commentPage(t, []);
  await env.frame.fire('load');
  await env.comment.click();
  t.mock.timers.tick(2499);
  assert.doesNotMatch(textOf(env.root), /isn’t available on this page/);
  t.mock.timers.tick(1);
  assert.match(textOf(env.root), /Commenting isn’t available on this page/);
  // Missing or blocked: the note names both, never only the page's policy.
  assert.match(textOf(env.root), /may not have added it/);
  assert.match(textOf(env.root), /Content Security Policy may block it/);
  assert.equal(env.comment.getAttribute('aria-pressed'), 'false');
  // Pressed again while picking: off, said to the page.
  await env.comment.click();
  env.say({ type: 'gentle-pick-state', on: true });
  await env.comment.click();
  assert.deepEqual(env.posted.map(([m]) => m.on), [true, true, false]);
  assert.equal(env.comment.getAttribute('aria-pressed'), 'false');
  await env.frame.fire('load');
  assert.doesNotMatch(textOf(env.root), /isn’t available/);
  env.view.leave();
  assert.equal(env.heard.size, 0);
});

test('comment: leaving the preview closes its comment sheet', async (t) => {
  const env = await commentSheetFor(t, [{ id: 's', title: 'Shop', cwd: '/Users/me/urbanmate', state: 'idle' }]);
  assert.ok(env.sheet);
  env.view.leave();
  assert.equal(sheetOf(env), undefined);
  assert.ok(!env.root.inert, 'the next screen can be used');
});

test('comment: with the gateway stopped there is no page to comment on, until it opens again', async (t) => {
  const env = await commentPage(t, []);
  await env.frame.fire('load');
  await env.comment.click();
  env.say({ type: 'gentle-pick-state', on: true });
  env.replyPreviews(gatewayDown());
  await buttonNamed(env.root, 'Reload').click();
  await settle();
  assert.equal(byTag(env.root, 'IFRAME').length, 0);
  assert.equal(env.comment.hasAttribute('disabled'), true);
  assert.equal(env.comment.getAttribute('aria-pressed'), 'false');
  assert.doesNotMatch(textOf(env.root), /Tap an element/);
  env.say({ type: 'gentle-picked', ...picked });
  assert.equal(sheetOf(env), undefined);
  // The conversations offered stay the project's though its server isn't
  // listed at that moment.
  const unlisted = previewsPayload();
  unlisted.machines[0].servers = [];
  env.replyPreviews(previewsPayload());
  await env.view.revive();
  await settle();
  env.replyPreviews(unlisted);
  await env.view.revive();
  await settle();
  assert.equal(textOf(byTag(env.root, 'H1')[0]), 'Vite App');
});

test('comment: the sheet in Spanish', async (t) => {
  const env = await commentPage(t, [{ id: 's', title: 'Tienda', state: 'idle' }, { id: 'z', title: 'Vieja', state: 'idle', hibernated: true }]);
  app.useTexts(JSON.parse(readFileSync(new URL('../../../core/locales/es.json', import.meta.url), 'utf8')));
  await env.frame.fire('load');
  await buttonNamed(env.root, 'Comment').click();
  env.say({ type: 'gentle-pick-state', on: true });
  env.say({ type: 'gentle-picked', ...picked });
  assert.ok(buttonNamed(sheetOf(env), 'Cerrar'), 'its close button too');
  const text = textOf(sheetOf(env));
  for (const shown of ['Comentar la página', 'Elemento', 'Enviar a', 'Tu comentario', 'Otras conversaciones (1)']) assert.ok(text.includes(shown), shown);
});

test('comment: the sheet declares the catalog’s language', async (t) => {
  for (const [language, button, title] of [['en', 'Comment', 'Comment on the page'], ['es', 'Comentar', 'Comentar la página']]) {
    await t.test(language, async (t) => {
      const env = await phoneViews(t, `${language}-x-comment`, previewsRoute(() => answer(previewsPayload())));
      const heard = [];
      globalThis.addEventListener = (type, fn) => heard.push(fn);
      t.after(() => { delete globalThis.addEventListener; });
      env.go('#/preview/this/5173');
      await settle();
      const [frame] = byTag(env.root, 'IFRAME');
      let asked = null;
      frame.contentWindow = { postMessage: (message) => { asked = message; } };
      await frame.fire('load');
      await buttonNamed(env.root, button).click();
      for (const data of [{ type: 'gentle-pick-state', on: true, ask: asked.ask }, { type: 'gentle-picked', ...picked }]) {
        for (const fn of heard) fn({ data, origin: gatewayAt, source: frame.contentWindow });
      }
      const [dialog] = all(sheetOf(env)).filter((n) => n.getAttribute?.('role') === 'dialog');
      assert.equal(dialog.getAttribute('aria-label'), title);
      assert.equal(dialog.getAttribute('lang'), language);
      buttonNamed(dialog, language === 'es' ? 'Cerrar' : 'Close').click();
    });
  }
});

test('comment: a session’s row holds its icon, its text and its check in one line, and only that sheet’s rows have three columns', async (t) => {
  const { sheet } = await commentSheetFor(t, [{ id: 's', title: 'Shop', cwd: '/Users/me/urbanmate', state: 'idle' }]);
  const [row] = radiosOf(sheet);
  assert.deepEqual(row.childNodes.map((n) => n.className), ['oi', 'ol', 'radio']);
  assert.ok(hasClass(ofClass(sheet, 'pv-comment')[0], 'pv-comment'), 'inside the comment sheet’s content');
  assert.match(rule('.pv-comment .opt'), /grid-template-columns: auto minmax\(0, 1fr\) auto/);
  assert.ok(css.indexOf('.pv-comment .opt') > css.indexOf('.sheet .opt'), 'as specific as the sheets’ rule, so it must come after it');
  assert.match(rule('.sheet .opt'), /grid-template-columns: minmax\(0, 1fr\) auto/, 'the other sheets’ rows stay as they are');
});

// The comment sheet for a pick on the preview of port 5173, whose project is
// `project` (/Users/me/urbanmate).
async function commentSheetFor(t, sessions, project) {
  const env = await commentPage(t, sessions, undefined, project);
  await env.frame.fire('load');
  const pick = async () => {
    await env.comment.click();
    env.say({ type: 'gentle-pick-state', on: true });
    env.say({ type: 'gentle-picked', ...picked });
    return sheetOf(env);
  };
  return { ...env, pick, sheet: await pick() };
}
const radiosOf = (sheet) => all(sheet).filter((n) => n.getAttribute?.('role') === 'radio');
const offeredIn = (sheet) => radiosOf(sheet).map((r) => [byTag(r, 'B')[0].textContent, r.getAttribute('aria-checked') === 'true']);
const othersIn = (sheet) => byTag(sheet, 'BUTTON').find((b) => /^Other conversations/.test(b.textContent));
async function sendComment(sheet, text = 'Smaller') {
  const [input] = byTag(sheet, 'TEXTAREA');
  input.value = text;
  await input.fire('input');
  await buttonNamed(sheet, 'Send').click();
  await settle();
}

test('comment: a folder is in a project by whole path components, with either system’s separators', () => {
  for (const [folder, project] of [['/a/app', '/a/app'], ['/a/app/', '/a/app'], ['/a/app/web', '/a/app/'], ['/a', '/'],
    ['C:\\a\\app\\web', 'C:\\a\\app'], ['C:\\a\\app', 'C:\\a\\app\\']]) assert.equal(app.inFolder(folder, project), true, `${folder} in ${project}`);
  for (const [folder, project] of [['/a/application', '/a/app'], ['/a', '/a/app'], ['/b/a/app', '/a/app'], ['C:\\a\\application', 'C:\\a\\app'],
    [undefined, '/a'], ['', '/'], [null, '/a']]) assert.equal(app.inFolder(folder, project), false, `${folder} in ${project}`);
  // A backslash separates only on Windows; elsewhere it is part of a name.
  assert.equal(app.inFolder('/srv/a/b', '/srv/a\\b'), false);
  assert.equal(app.inFolder('/srv/a\\b', '/srv/a'), false);
  assert.equal(app.inFolder('/srv/a\\b/c', '/srv/a\\b'), true);
  assert.equal(app.inFolder('C:/a/app/web', 'C:\\a\\app'), true);
  assert.equal(app.inFolder('\\\\box\\share\\app\\web', '\\\\box\\share\\app'), true);
  const sessions = [{ id: 'app', cwd: '/a/app', since: 1 }, { id: 'web', cwd: '/a/app/web', since: 2 }, { id: 'application', cwd: '/a/application', since: 3 }, { id: 'nowhere', since: 4 }];
  const offered = (project) => app.commentSessions({ sessions }, project).map((x) => x.id);
  assert.deepEqual(offered('/a/app'), ['web', 'app']);
  const everyone = ['nowhere', 'application', 'web', 'app'];
  assert.deepEqual(offered(null), everyone, 'an unknown project: every session');
  assert.deepEqual(offered('/private/a/app'), everyone, 'none matches (a linked folder, say): every session');
});

test('comment: the sheet offers only the project’s conversations, the asleep ones behind a button, the latest awake one chosen', async (t) => {
  const root = '/Users/me/urbanmate';
  const { sheet, commands } = await commentSheetFor(t, [
    { id: 'c1', title: 'Levanta el proyecto web', cwd: root, state: 'working', since: 5 },
    { id: 'c2', title: 'Api', cwd: `${root}/apps/api`, state: 'idle', since: 3 },
    { id: 'c3', title: 'urbanmate', cwd: root, state: 'idle', since: 9, hibernated: true },
    { id: 'c4', title: '', cwd: root, state: 'idle', since: 8, hibernated: true },
    { id: 'c5', title: 'Another project', cwd: '/Users/me/urbanmate-old', state: 'idle', since: 10 },
  ]);
  assert.deepEqual(offeredIn(sheet), [['Levanta el proyecto web', true], ['Api', false]]);
  assert.equal(othersIn(sheet).textContent, 'Other conversations (2)');
  assert.doesNotMatch(textOf(sheet), /Another project/);
  // The folder is said once: not again when it is the row's name.
  assert.match(textOf(radiosOf(sheet)[0]), /urbanmate$/, 'a titled row says its folder');
  await othersIn(sheet).click();
  assert.equal(othersIn(sheet), undefined, 'revealed: no button');
  assert.deepEqual(offeredIn(sheet), [['Levanta el proyecto web', true], ['Api', false], ['urbanmate', false], ['urbanmate', false]]);
  for (const row of radiosOf(sheet).slice(2)) assert.equal(textOf(row).match(/urbanmate/g).length, 1, 'the folder isn’t repeated under the same name');
  assert.equal(document.activeElement, radiosOf(sheet)[2], 'the first revealed has the focus the button had');
  await radiosOf(sheet)[3].click();
  await sendComment(sheet);
  assert.equal(commands[0].session, 'c4', 'a revealed one can be chosen');
});

// As in the Inbox: whether it works or sleeps is no longer known.
test('comment: the conversations of a machine out of reach are offline, none asleep', async (t) => {
  const env = await commentSheetFor(t, [
    { id: 'o1', title: 'Opened', cwd: '/Users/me/urbanmate', state: 'idle', since: 2 },
    { id: 'o2', title: 'Sleeper', cwd: '/Users/me/urbanmate', state: 'idle', since: 1, hibernated: true }]);
  const tags = (sheet) => radiosOf(sheet).map((row) => textOf(ofClass(row, 'st')[0]));
  await othersIn(env.sheet).click();
  assert.deepEqual(tags(env.sheet), ['Open', 'Asleep']);
  Object.assign(app.state.machines[0], { status: 'unreachable' });
  const sheet = await env.pick();
  await othersIn(sheet).click();
  assert.deepEqual(tags(sheet), ['Offline', 'Offline']);
});

test('comment: with every conversation of the project asleep the latest shows; the one commented last always shows and is chosen', async (t) => {
  const root = '/Users/me/urbanmate';
  const asleep = (id, since, title = id) => ({ id, title, cwd: root, state: 'idle', since, hibernated: true });
  const env = await commentSheetFor(t, [asleep('d1', 1), asleep('d2', 3), asleep('d3', 2)]);
  assert.deepEqual(offeredIn(env.sheet), [['d2', true]]);
  assert.equal(othersIn(env.sheet).textContent, 'Other conversations (2)');
  await othersIn(env.sheet).click();
  await radiosOf(env.sheet)[2].click();
  await sendComment(env.sheet);
  assert.equal(env.commands[0].session, 'd1');
  // Again: the latest and the last commented, chosen.
  assert.deepEqual(offeredIn(await env.pick()), [['d2', false], ['d1', true]]);
  assert.equal(othersIn(sheetOf(env)).textContent, 'Other conversations (1)');
  assert.match(textOf(radiosOf(sheetOf(env))[0]), /Asleep/, 'as the Inbox says it');
  assert.doesNotMatch(textOf(radiosOf(sheetOf(env))[0]), /Open/);
  // Others awake: the last commented still shows, still chosen, though asleep.
  app.state.machines[0].sessions.push({ id: 'd4', title: 'd4', cwd: root, state: 'idle', since: 9 });
  assert.deepEqual(offeredIn(await env.pick()), [['d4', false], ['d1', true]]);
  // Gone: the latest shown.
  app.state.machines[0].sessions = [asleep('d2', 3), { id: 'd4', title: 'd4', cwd: root, state: 'idle', since: 2 }];
  assert.deepEqual(offeredIn(await env.pick()), [['d4', true]]);
});

test('comment: on a server that doesn’t say its project, or with no conversation in it, every conversation of the machine is offered', async (t) => {
  const sessions = [{ id: 'e1', title: 'Shop', cwd: '/w/shop', state: 'idle', since: 2 }, { id: 'e2', title: 'Site', cwd: '/w/site', state: 'idle', since: 1 }];
  for (const project of [null, '/Users/me/urbanmate']) {
    const { sheet } = await commentSheetFor(t, sessions, project);
    assert.deepEqual(offeredIn(sheet), [['Shop', true], ['Site', false]], String(project));
    assert.equal(othersIn(sheet), undefined, 'none asleep: no button');
  }
});

// ---------------------------------------------------------------------------
// The preview beside a conversation, on a window wide enough for both (an
// open foldable, a tablet).

const projectRoot = '/Users/me/urbanmate';
const webApp = { port: 5173, title: 'Vite App', process: 'node', pid: 12, name: 'web-app', folder: `${projectRoot}/apps/web`, project: projectRoot, command: 'vite' };
const nextApp = { port: 3000, title: null, process: 'node', pid: 13, name: 'urbanmate', folder: projectRoot, project: projectRoot, command: 'next-server (v16.3.6)' };
const otherApp = { port: 4000, title: 'Other', process: 'node', pid: 14, name: 'other', folder: '/Users/me/urbanmate-old', project: '/Users/me/urbanmate-old', command: 'vite' };
const openUrl = (port) => `${gatewayUrl}/__gentle/open?machine=this&port=${port}`;

// Conversation `id` of machine `this` in a window `wide` or not (null: a
// browser without matchMedia), the machine serving `env.servers` and
// `env.booted`. Its page, and what the pane does with the window.
function besidePage(t, id, { wide = true, servers = [webApp], booted = [], url = gatewayUrl, cwd = `${projectRoot}/apps`, state = 'idle' } = {}) {
  const heard = windowMessages(t);
  const env = { servers, booted, url, reads: 0, commands: [], heard, resized: [] };
  const query = { matches: Boolean(wide), listeners: new Set(), asked: [], addEventListener: (type, fn) => type === 'change' && query.listeners.add(fn), removeEventListener: (type, fn) => query.listeners.delete(fn) };
  delete globalThis.matchMedia; // an earlier page's of the same test
  if (wide !== null) globalThis.matchMedia = (asked) => { query.asked.push(asked); return query; };
  t.after(() => { delete globalThis.matchMedia; });
  Object.assign(env, page(t, [{ id: 'this', name: 'studio', host: true, status: 'connected', sessions: [
    { id, title: 'Levanta el proyecto web', cwd, state, since: 5 },
    { id: `${id}-other`, title: 'Another conversation', cwd: projectRoot, state: 'idle', since: 9 },
  ] }], async (path, request) => {
    if (path === 'api/previews') {
      env.reads++;
      return answer({ gateway: { port: 47473, url: env.url, command: setupCommand, ...env.gateway }, machines: [
        { machine: 'this', name: 'studio', servers: env.servers, devices: { port: 51576, booted: env.booted, error: null, ...env.devices }, error: null, ...env.machine }] });
    }
    if (path === 'api/desktop') {
      const { method } = JSON.parse(request.body);
      return answer(method === 'list_sessions'
        ? { ok: true, data: { sessions: [{ id: 'past', name: 'Yesterday’s', modified: 5 }] } }
        : { ok: true, data: method === 'switch_session' ? { changed: true } : {} });
    }
    assert.equal(path, 'api/command');
    env.commands.push(JSON.parse(request.body));
    return answer({ success: true });
  }));
  globalThis.ResizeObserver = class { constructor(fn) { env.resized.push(fn); } observe(el) { this.el = el; } disconnect() { env.resized = []; } };
  env.query = query;
  env.enter = (session = id) => {
    const view = app.conversation('this', session);
    const leave = view.leave;
    let left = false;
    view.leave = () => { if (!left) leave(); left = true; };
    env.leaves.push(view.leave);
    return view;
  };
  env.view = env.enter();
  env.toggle = () => buttonNamed(env.root, 'Show the preview beside');
  env.pane = () => ofClass(env.root, 'pv-beside')[0];
  env.beside = () => hasClass(env.appEl, 'beside');
  env.fold = (matches) => { query.matches = matches; for (const fn of query.listeners) fn({ matches }); };
  env.rows = () => byTag(env.pane(), 'BUTTON').filter((b) => hasClass(b, 'opt'));
  env.frame = () => byTag(env.root, 'IFRAME')[0];
  return env;
}

test('beside: a window under 40rem, or a browser that can’t tell, has no toggle and asks for no previews', async (t) => {
  for (const wide of [false, null]) {
    const env = besidePage(t, 'narrow', { wide });
    await settle();
    assert.equal(env.toggle().hidden, true, `matchMedia ${wide}`);
    assert.equal(env.pane(), undefined);
    assert.equal(env.beside(), false);
    assert.equal(env.reads, 0);
    assert.deepEqual(env.query.asked, wide === null ? [] : ['(min-width: 40rem)'], 'one query, where there is one to ask');
    assert.equal(typeof globalThis.matchMedia, wide === null ? 'undefined' : 'function');
    env.view.leave();
  }
});

test('beside: off by default; the toggle opens the project’s only server beside the conversation, and closes it', async (t) => {
  // A server of another project, on the same machine, is no choice.
  const env = besidePage(t, 'only', { servers: [otherApp, webApp] });
  const [transcript] = ofClass(env.root, 'tx');
  assert.equal(env.toggle().hidden, false);
  assert.equal(env.toggle().getAttribute('aria-pressed'), 'false');
  assert.equal(env.pane(), undefined);
  assert.equal(env.reads, 0, 'nothing asked until it is open');
  await env.toggle().click();
  await settle();
  await settle();
  assert.equal(env.toggle().getAttribute('aria-pressed'), 'true');
  assert.equal(env.beside(), true);
  assert.equal(env.frame().getAttribute('src'), openUrl(5173));
  assert.equal(env.frame().getAttribute('title'), 'Vite App');
  assert.equal(textOf(byTag(env.pane(), 'H2')[0]), 'Vite App');
  assert.equal(ofClass(env.root, 'tx')[0], transcript, 'the conversation is the same');
  const open = byTag(env.pane(), 'A').find((a) => a.getAttribute('target') === '_blank');
  assert.equal(open.getAttribute('href'), openUrl(5173));
  assert.equal(open.hidden, false);
  env.frame().setAttribute('src', 'about:blank');
  await buttonNamed(env.pane(), 'Reload').click();
  assert.equal(env.frame().getAttribute('src'), openUrl(5173));
  assert.ok(buttonNamed(env.pane(), 'Comment'));
  await buttonNamed(env.pane(), 'Close the preview').click();
  assert.equal(env.pane(), undefined);
  assert.equal(env.beside(), false);
  assert.equal(env.toggle().getAttribute('aria-pressed'), 'false');
  assert.equal(document.activeElement, env.toggle(), 'the focus goes to what opens it again');
  assert.equal(env.heard.size, 0);
  // The toggle closes it too.
  await env.toggle().click();
  await env.toggle().click();
  assert.equal(env.pane(), undefined);
});

test('beside: several choices list the project’s servers and the running simulators, each opening in the pane, with a way back', async (t) => {
  const env = besidePage(t, 'several', { servers: [webApp, otherApp, nextApp], booted: [pixel] });
  await env.toggle().click();
  await settle();
  assert.equal(env.frame(), undefined);
  assert.deepEqual(env.rows().map((r) => textOf(ofClass(r, 'ol')[0])), ['urbanmatenext-server (v16.3.6) · :3000', 'Vite Appweb-app · vite · :5173', 'Pixel 9Android emulator']);
  assert.equal(linksOf(env.root).some((href) => href?.startsWith('#/preview')), false, 'nothing leaves the conversation');
  await env.rows()[1].click();
  await settle();
  assert.equal(env.frame().getAttribute('src'), openUrl(5173));
  await buttonNamed(env.pane(), 'Choose another preview').click();
  await settle();
  assert.equal(env.frame(), undefined);
  assert.equal(env.rows().length, 3);
  await env.rows()[2].click();
  await settle();
  assert.equal(env.frame().getAttribute('src'), pinnedUrl(pixel.id));
  assert.equal(textOf(byTag(env.pane(), 'H2')[0]), 'Pixel 9');
  assert.equal(buttonNamed(env.pane(), 'Comment'), undefined, 'the hub’s own page is no page to comment on');
  // Back on purpose: the list, even with one thing in it.
  Object.assign(env, { servers: [webApp], booted: [] });
  await buttonNamed(env.pane(), 'Choose another preview').click();
  await settle();
  await settle();
  assert.equal(env.frame(), undefined);
  assert.equal(env.rows().length, 1);
});

test('beside: a conversation in no listed project (a linked folder, say) is offered the machine’s servers, apart, none opened by itself', async (t) => {
  const env = besidePage(t, 'linked', { servers: [webApp], cwd: '/Users/me/link-to-urbanmate' });
  await env.toggle().click();
  await settle();
  await settle();
  assert.equal(env.frame(), undefined, 'it may not be this project’s');
  assert.match(textOf(env.pane()), /No project server is running.*Other servers on this machine/s);
  assert.equal(env.rows().length, 1);
  await env.rows()[0].click();
  await settle();
  assert.equal(env.frame().getAttribute('src'), openUrl(5173));
});

test('beside: one simulator alone is a choice, not opened by itself', async (t) => {
  const env = besidePage(t, 'device', { servers: [], booted: [ipad] });
  await env.toggle().click();
  await settle();
  await settle();
  assert.equal(env.frame(), undefined);
  assert.deepEqual(env.rows().map((r) => byTag(r, 'B')[0].textContent), [ipad.name]);
});

test('beside: with no project server it says so, looks again until one starts, then opens it and asks no more; not while folded', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const env = besidePage(t, 'none', { servers: [otherApp] });
  const later = async () => { t.mock.timers.tick(5000); await settle(); await settle(); };
  await env.toggle().click();
  await settle();
  assert.match(textOf(env.pane()), /No project server is running/);
  assert.equal(env.reads, 1);
  await later();
  assert.equal(env.reads, 2);
  env.fold(false);
  await later();
  assert.equal(env.reads, 2, 'not while the pane is hidden');
  env.fold(true);
  env.servers = [otherApp, webApp];
  await later();
  assert.equal(env.frame().getAttribute('src'), openUrl(5173));
  const { reads } = env;
  await later();
  assert.equal(env.reads, reads, 'a chosen preview isn’t asked about again');
  // Leaving while it looks stops it.
  await buttonNamed(env.pane(), 'Choose another preview').click();
  await settle();
  const before = env.reads;
  env.view.leave();
  await later();
  assert.equal(env.reads, before);
});

test('beside: a server that doesn’t say its project is listed; without a gateway URL the pane shows how to publish it and opens nothing', async (t) => {
  const env = besidePage(t, 'unpublished', { servers: [{ port: 8080 }], url: null });
  await env.toggle().click();
  await settle();
  await settle();
  assert.ok(byTag(env.pane(), 'CODE').some((code) => code.textContent === setupCommand));
  assert.match(textOf(env.pane()), /Port 8080/);
  assert.equal(env.rows().length, 0, 'no row to press yet');
  assert.equal(env.frame(), undefined);
});

test('beside: a comment made in the pane goes to this conversation, its sheet without a list to choose from', async (t) => {
  for (const state of ['idle', 'working']) {
    const env = besidePage(t, `comment-${state}`, { state });
    await env.toggle().click();
    await settle();
    await settle();
    const frame = env.frame();
    frame.contentWindow = { postMessage() {} };
    await frame.fire('load');
    const say = (data) => { for (const fn of env.heard) fn({ data: { ask: 1, ...data }, origin: gatewayAt, source: frame.contentWindow }); };
    await buttonNamed(env.pane(), 'Comment').click();
    say({ type: 'gentle-pick-state', on: true });
    say({ type: 'gentle-picked', ...picked });
    const sheet = sheetOf(env);
    assert.equal(radiosOf(sheet).length, 0);
    assert.equal(othersIn(sheet), undefined);
    assert.doesNotMatch(textOf(sheet), /Send to|Another conversation|No sessions/);
    await sendComment(sheet, 'Make it green');
    assert.deepEqual(env.commands, [{ machine: 'this', session: `comment-${state}`, command: { type: 'prompt', streamingBehavior: 'steer', message: app.commentMessage(picked, 'Make it green') } }]);
    assert.equal(sheetOf(env), undefined);
    assert.match(textOf(env.pane()), /Comment sent to Levanta el proyecto web\./);
    env.view.leave();
  }
});

// As the composer and the surfaces: the page may be another conversation's.
test('beside: a comment waits while /resume changes the conversation', async (t) => {
  const env = besidePage(t, 'resuming');
  const events = env.sources.find((s) => s.url.startsWith('api/session'));
  events.fire('snapshot', { messages: [], state: {}, questions: [] });
  await env.toggle().click();
  await settle();
  await settle();
  const frame = env.frame();
  frame.contentWindow = { postMessage() {} };
  await frame.fire('load');
  const say = (data) => { for (const fn of env.heard) fn({ data: { ask: 1, ...data }, origin: gatewayAt, source: frame.contentWindow }); };
  const pick = async () => {
    await buttonNamed(env.pane(), 'Comment').click();
    say({ type: 'gentle-pick-state', on: true });
    say({ type: 'gentle-picked', ...picked });
    return sheetOf(env);
  };
  const composer = byTag(env.root, 'TEXTAREA')[0];
  composer.value = '/resume';
  await ofClass(env.root, 'composer')[0].fire('submit');
  await settle();
  await byTag(sheetOf(env), 'BUTTON').find((b) => textOf(b).startsWith('Yesterday’s')).click();
  await settle();
  const sheet = await pick();
  await sendComment(sheet, 'Make it green');
  const sent = () => env.commands.filter((x) => ['prompt', 'steer'].includes(x.command.type));
  assert.deepEqual(sent(), [], 'nothing sent to either conversation');
  assert.match(textOf(sheet), /changing its conversation/);
  assert.equal(byTag(sheet, 'TEXTAREA')[0].value, 'Make it green', 'the comment is kept');
  // Its new conversation drawn, the same comment goes.
  env.sources.filter((s) => s.url.startsWith('api/session')).at(-1).fire('snapshot', { messages: [], state: {}, questions: [] });
  await settle();
  await sendComment(sheet, 'Make it green');
  assert.equal(sent().length, 1);
});

// As the composer: a comment sent between taking the queue out and stopping the
// turn, or putting it back, would be run or put ahead of it.
test('beside: a comment waits while the conversation sends, stops or edits its queue', async (t) => {
  const env = besidePage(t, 'busy', { state: 'working' });
  const { fetch } = globalThis;
  let free = () => {};
  t.mock.method(globalThis, 'fetch', async (path, request) => {
    const type = path === 'api/command' && JSON.parse(request.body).command.type;
    if (type === 'clear_queue' || type === 'steer') await new Promise((resolve) => { free = resolve; });
    return fetch(path, request);
  });
  env.sources.find((s) => s.url.startsWith('api/session')).fire('snapshot', { messages: [], state: { isStreaming: true }, questions: [] });
  await env.toggle().click();
  await settle();
  await settle();
  const frame = env.frame();
  frame.contentWindow = { postMessage() {} };
  await frame.fire('load');
  const say = (data) => { for (const fn of env.heard) fn({ data: { ask: 1, ...data }, origin: gatewayAt, source: frame.contentWindow }); };
  await buttonNamed(env.pane(), 'Comment').click();
  say({ type: 'gentle-pick-state', on: true });
  say({ type: 'gentle-picked', ...picked });
  const sheet = sheetOf(env);
  const comments = () => env.commands.filter((x) => x.command.message?.startsWith('Comment on')).length;
  const composer = byTag(env.root, 'TEXTAREA')[0];
  for (const start of [
    () => ofClass(env.root, 'act')[0].click(), // Stop: takes the queue out first
    () => { composer.value = 'and this'; return ofClass(env.root, 'composer')[0].fire('submit'); },
  ]) {
    const done = start();
    await settle();
    await sendComment(sheet, 'Make it green');
    assert.equal(comments(), 0, 'not sent meanwhile');
    assert.match(textOf(sheet), /still sending, stopping or editing its queue/);
    assert.equal(byTag(sheet, 'TEXTAREA')[0].value, 'Make it green', 'the comment is kept');
    free();
    await done;
    await settle();
  }
  await sendComment(sheet, 'Make it green');
  assert.equal(comments(), 1);
});

test('beside: each conversation remembers whether the pane is open and what it shows', async (t) => {
  const env = besidePage(t, 'kept', { servers: [webApp, nextApp] });
  await env.toggle().click();
  await settle();
  await env.rows()[1].click();
  await settle();
  env.view.leave();
  assert.equal(env.beside(), false, 'leaving removes the layout');
  const other = env.enter('kept-other');
  await settle();
  assert.equal(env.pane(), undefined, 'another conversation has its own');
  assert.equal(env.toggle().getAttribute('aria-pressed'), 'false');
  other.leave();
  env.enter();
  await settle();
  assert.equal(env.toggle().getAttribute('aria-pressed'), 'true');
  assert.equal(env.beside(), true);
  assert.equal(env.frame().getAttribute('src'), openUrl(5173));
  // Closed and opened again: the same preview.
  await env.toggle().click();
  await env.toggle().click();
  await settle();
  assert.equal(env.frame().getAttribute('src'), openUrl(5173));
});

test('beside: folding hides the pane and unfolding shows it, the frame never reloaded and the draft kept; the transcript follows its end', async (t) => {
  const env = besidePage(t, 'fold');
  await env.toggle().click();
  await settle();
  await settle();
  const [frame, pane] = [env.frame(), env.pane()];
  const [input] = byTag(env.root, 'TEXTAREA');
  input.value = 'half a thought';
  frame.setAttribute('src', 'where the reader went');
  const [tx] = ofClass(env.root, 'tx');
  for (const [matches, height] of [[false, 900], [true, 1400]]) {
    env.fold(matches);
    assert.equal(env.toggle().hidden, !matches);
    assert.equal(pane.hidden, !matches);
    assert.equal(env.beside(), matches);
    assert.equal(env.frame(), frame);
    assert.equal(env.pane(), pane);
    assert.equal(frame.getAttribute('src'), 'where the reader went');
    assert.equal(byTag(env.root, 'TEXTAREA')[0], input);
    assert.equal(input.value, 'half a thought');
    tx.scrollHeight = height;
    for (const fn of env.resized) fn();
    assert.equal(tx.scrollTop, height, 'still at its end');
  }
});

// The width changes how the text wraps, above the reader as below: as when the
// phone turns, the line at the bottom of the box stays there.
test('beside: the pane opening, closing or folding away keeps the line the reader was at', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = besidePage(t, 'place', { state: 'working' });
  const events = env.sources.find((s) => s.url.startsWith('api/session'));
  events.fire('snapshot', { messages: Array.from({ length: 10 }, (_, i) => ({ role: 'user', content: `line ${i}` })), state: { isStreaming: true }, questions: [] });
  await settle();
  const [tx] = ofClass(env.root, 'tx');
  // Ten lines of 300 px at 800 px wide, 600 px at 400. One of them is hidden,
  // as an answer without text is.
  tx.children[4].setAttribute('hidden', '');
  let top = 0;
  const size = { width: 800, box: 700 };
  const lines = () => tx.children.filter((el) => !el.hidden);
  const tall = () => 240000 / size.width;
  for (const [name, get] of [['clientWidth', () => size.width], ['clientHeight', () => size.box],
    ['scrollHeight', () => Math.max(size.box, lines().length * tall())]]) Object.defineProperty(tx, name, { get });
  Object.defineProperty(tx, 'scrollTop', { get: () => top, set: (v) => { top = Math.max(0, Math.min(v, tx.scrollHeight - size.box)); } });
  tx.bounds = { top: 52, bottom: 752 };
  const place = (el) => { const at = lines().indexOf(el); return { top: 52 + at * tall() - top, bottom: 52 + (at + 1) * tall() - top }; };
  for (const el of tx.children) Object.defineProperty(el, 'bounds', { configurable: true, get: () => (el.hidden ? undefined : place(el)) });
  const turned = async (width) => {
    size.width = width;
    // The browser may clamp the scroll and say so before the resize is seen.
    tx.scrollTop = top;
    await tx.fire('scroll');
    for (const fn of env.resized) fn();
    await tx.fire('scroll');
    t.mock.timers.tick(1000);
  };
  await turned(800);
  assert.equal(top, 2000, 'at its end');
  await turned(400);
  assert.equal(top, 4700, 'and it follows it');
  await turned(800);
  // The reader scrolls up: the box ends 250 px into the eighth line drawn.
  await tx.fire('touchstart');
  await tx.fire('touchend');
  tx.scrollTop = 1650;
  await tx.fire('scroll');
  t.mock.timers.tick(1000);
  for (const [width, at] of [[400, 4000], [800, 1650], [1600, 475], [3200, 0], [400, 4000]]) {
    await turned(width);
    assert.equal(top, at, `that part of that line at the bottom, ${width} px wide (3200 px: it all fits)`);
  }
  // A line arriving in the frame that changes the width goes below them.
  size.width = 800;
  events.fire('record', { type: 'message_start', message: { role: 'user', content: 'and one more' } });
  await settle();
  for (const fn of env.resized) fn();
  assert.equal(lines().length, 10);
  assert.equal(top, 1650);
});

test('beside: opened on a folded phone, the remembered pane waits for the window to be wide', async (t) => {
  const env = besidePage(t, 'later');
  await env.toggle().click();
  env.view.leave();
  env.query.matches = false;
  env.reads = 0;
  env.enter();
  await settle();
  assert.equal(env.pane(), undefined);
  assert.equal(env.reads, 0);
  env.fold(true);
  await settle();
  await settle();
  assert.equal(env.frame().getAttribute('src'), openUrl(5173));
});

test('beside: leaving the conversation stops listening to the window and the page', async (t) => {
  const env = besidePage(t, 'left');
  await env.toggle().click();
  await settle();
  await settle();
  assert.equal(env.query.listeners.size, 1);
  assert.equal(env.heard.size, 1);
  env.view.leave();
  assert.equal(env.query.listeners.size, 0);
  assert.equal(env.heard.size, 0);
  assert.equal(env.beside(), false);
});

test('beside: the conversation keeps 20rem and the preview takes the larger part of the whole window', () => {
  assert.match(rule('.app.beside'), /max-width: none/);
  assert.match(rule('.app'), /max-width: 60rem/, 'only with the pane');
  assert.match(rule('.beside .screen'), /grid-template-columns: minmax\(20rem, 1fr\) minmax\(0, 1\.2fr\)/);
});

test('beside: every part of the conversation’s screen has its place in the grid', async (t) => {
  const env = besidePage(t, 'grid');
  await env.toggle().click();
  await settle();
  for (const part of env.root.children) {
    const name = part.tagName === 'MAIN' ? 'main' : `.${part.className.split(' ')[0]}`;
    assert.match(rule(name === '.pv-beside' ? name : `.beside .screen > ${name}`), /grid-area: /, name);
  }
});

// What the full-screen preview does while the gateway doesn't serve, the pane
// does too: the same code.
test('beside: with the gateway stopped the pane says why, ends the picking, and opens by itself once it serves', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const env = besidePage(t, 'gateway');
  const later = async () => { t.mock.timers.tick(5000); await settle(); await settle(); };
  await env.toggle().click();
  await settle();
  await settle();
  const first = env.frame();
  first.contentWindow = { postMessage() {} };
  await first.fire('load');
  await buttonNamed(env.pane(), 'Comment').click();
  for (const fn of env.heard) fn({ data: { type: 'gentle-pick-state', on: true, ask: 1 }, origin: gatewayAt, source: first.contentWindow });
  assert.equal(buttonNamed(env.pane(), 'Comment').getAttribute('aria-pressed'), 'true');
  // Open, it isn't asked about; back in the app it is.
  const { reads } = env;
  await later();
  assert.equal(env.reads, reads);
  Object.assign(env, { url: null, gateway: { command: null, error: gatewayWhy }, servers: [] });
  env.view.revive();
  await settle();
  await settle();
  assert.equal(env.frame(), undefined);
  assert.ok(textOf(env.pane()).includes(`Previews can’t open now: ${gatewayWhy}`));
  assert.equal(textOf(byTag(env.pane(), 'H2')[0]), 'Vite App', 'its name stays while it is not listed');
  const comment = buttonNamed(env.pane(), 'Comment');
  assert.equal(comment.hasAttribute('disabled'), true);
  assert.equal(comment.getAttribute('aria-pressed'), 'false');
  // It looks again, but not while folded away.
  await later();
  assert.equal(env.reads, reads + 2);
  env.fold(false);
  await later();
  assert.equal(env.reads, reads + 2, 'not while the pane is hidden');
  env.fold(true);
  Object.assign(env, { url: gatewayUrl, gateway: null });
  await later();
  assert.equal(env.frame().getAttribute('src'), openUrl(5173));
  const after = env.reads;
  await later();
  assert.equal(env.reads, after, 'open again: nothing more to wait for');
});

test('beside: coming back to the app with the pane folded away reads once it is shown, its page never loaded again', async (t) => {
  const env = besidePage(t, 'revived');
  await env.toggle().click();
  await settle();
  await settle();
  const frame = env.frame();
  frame.setAttribute('src', 'where the reader went');
  const { reads } = env;
  env.fold(false);
  env.view.revive();
  await settle();
  assert.equal(env.reads, reads);
  env.fold(true);
  await settle();
  assert.equal(env.reads, reads + 1);
  env.fold(false);
  env.fold(true);
  await settle();
  assert.equal(env.reads, reads + 1, 'folding alone asks for nothing');
  assert.equal(env.frame(), frame);
  assert.equal(frame.getAttribute('src'), 'where the reader went');
});

test('beside: the project’s only server waits to open by itself until it is known whether a simulator runs', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const env = besidePage(t, 'unread');
  env.devices = { read: false };
  await env.toggle().click();
  await settle();
  await settle();
  assert.equal(env.frame(), undefined);
  assert.match(textOf(env.pane()), /Vite App.*Looking for running simulators…/s);
  assert.equal(env.rows().length, 1, 'the server can be opened meanwhile');
  env.devices = { read: true };
  env.booted = [pixel];
  t.mock.timers.tick(5000);
  await settle();
  await settle();
  assert.equal(env.frame(), undefined, 'a choice');
  assert.equal(env.rows().length, 2);
  // None running, or its machine has no hub: it opens.
  env.booted = [];
  t.mock.timers.tick(5000);
  await settle();
  await settle();
  assert.equal(env.frame().getAttribute('src'), openUrl(5173));
});

// The sheet is over the whole app, and its comment goes to the conversation on
// screen either way.
test('beside: a comment being written stays through folding and is sent from there; it closes with what it comments on', async (t) => {
  const env = besidePage(t, 'sheet', { servers: [webApp, nextApp] });
  await env.toggle().click();
  await settle();
  const pick = async () => {
    await env.rows()[1].click();
    await settle();
    const frame = env.frame();
    frame.contentWindow = { postMessage() {} };
    await frame.fire('load');
    const say = (data) => { for (const fn of env.heard) fn({ data: { ask: 1, ...data }, origin: gatewayAt, source: frame.contentWindow }); };
    await buttonNamed(env.pane(), 'Comment').click();
    say({ type: 'gentle-pick-state', on: true });
    say({ type: 'gentle-picked', ...picked });
    return sheetOf(env);
  };
  const sheet = await pick();
  const frame = env.frame();
  byTag(sheet, 'TEXTAREA')[0].value = 'half a comment';
  for (const wide of [false, true, false]) {
    env.fold(wide);
    assert.equal(sheetOf(env), sheet);
    assert.equal(byTag(sheet, 'TEXTAREA')[0].value, 'half a comment');
    assert.equal(env.frame(), frame);
  }
  await sendComment(sheet, 'Make it green');
  assert.equal(env.commands.length, 1, 'sent while folded');
  assert.equal(sheetOf(env), undefined);
  env.fold(true);
  assert.match(textOf(env.pane()), /Comment sent to/);
  // Another preview chosen, the pane closed, the conversation left.
  for (const end of [
    () => buttonNamed(env.pane(), 'Choose another preview').click(),
    async () => { await buttonNamed(env.pane(), 'Close the preview').click(); await env.toggle().click(); await settle(); await buttonNamed(env.pane(), 'Choose another preview').click(); },
    () => env.view.leave(),
  ]) {
    if (env.frame()) await buttonNamed(env.pane(), 'Choose another preview').click();
    await settle();
    assert.ok(await pick());
    await end();
    await settle();
    assert.equal(sheetOf(env), undefined);
  }
});

test('beside: a server that opens by itself while the pane had the focus keeps it there', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const env = besidePage(t, 'focus', { servers: [] });
  await env.toggle().click();
  await settle();
  buttonNamed(env.pane(), 'Close the preview').focus();
  env.servers = [webApp];
  t.mock.timers.tick(5000);
  await settle();
  assert.equal(document.activeElement, byTag(env.pane(), 'H2')[0]);
});

test('a previewed page without a background of its own is on white, whatever the theme', () => {
  assert.match(rule('.pv-frame'), /background: white/);
});

test('beside: the toggle in Spanish', (t) => {
  const env = besidePage(t, 'es');
  app.useTexts(JSON.parse(readFileSync(new URL('../../../core/locales/es.json', import.meta.url), 'utf8')));
  env.enter();
  assert.ok(buttonNamed(env.root, 'Ver la vista previa al lado'));
});

// ---------------------------------------------------------------------------
// The phone's theme: the host's by default, or one chosen and kept here.

const palette = (name, bg, light = false) => ({ name, light, vars: {
  bg, fg: '#eeeeee', muted: '#999999', petal: '#ff88cc', raised: '#333333', warning: '#ffaa00', success: '#00cc66', info: '#3399ff', error: '#ff3344',
} });
const HOST_THEME = palette('Host Day', '#fafafa', true);
const FALLBACK = Object.fromEntries([...rule(':root').matchAll(/--(bg|fg|muted|petal|raised|warning|success|info|error): (#[0-9A-Fa-f]{6})/g)].map(([, role, hex]) => [role, hex]));
const THEME_KEYS = { host: 'gentle-shell-theme', choice: 'gentle-shell-theme.choice', custom: 'gentle-shell-theme.custom' };

// Runs index.html's own bootstrap script on a page whose storage holds
// `stored`; `host` answers api/theme (absent: the host can't be reached), as
// one theme for every request or a function of its path.
function themed(stored = {}, host) {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  const code = /<script>([\s\S]*?)<\/script>/.exec(html)[1];
  const styles = new Map();
  const style = { colorScheme: '', setProperty: (k, v) => styles.set(k, v), removeProperty: (k) => styles.delete(k) };
  const meta = (name) => new RegExp(`name="${name}" content="([^"]*)"`).exec(html)[1];
  const metas = { 'theme-color': meta('theme-color'), 'color-scheme': meta('color-scheme') };
  const node = (name) => ({ getAttribute: () => metas[name], setAttribute: (_, value) => { metas[name] = value; } });
  const kept = new Map(Object.entries(stored).map(([key, value]) => [THEME_KEYS[key], typeof value === 'string' ? value : JSON.stringify(value)]));
  const localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v), removeItem: (k) => kept.delete(k) };
  const root = { style };
  const seen = [];
  const doc = { documentElement: root, visibilityState: 'visible', querySelector: (sel) => node(/name="([^"]+)"/.exec(sel)[1]),
    addEventListener: (name, fn) => { if (name === 'visibilitychange') seen.push(fn); } };
  const asked = [];
  const fetched = async (path) => { asked.push(path); if (!host) throw new Error('offline'); return typeof host === 'function' ? host(path) : answer(host); };
  const show = async (visibilityState) => {
    doc.visibilityState = visibilityState;
    for (const fn of seen) fn();
    await settle();
  };
  const theme = new Function('document', 'localStorage', 'fetch', `${code}; return gentleTheme;`)(doc, localStorage, fetched);
  const read = (key) => (kept.has(THEME_KEYS[key]) ? JSON.parse(kept.get(THEME_KEYS[key])) : null);
  return { theme, root, styles, style, metas, read, asked, show, bg: () => styles.get('--bg') };
}

test('with nothing chosen the page follows the host: its last theme before first paint, then the one it answers', async () => {
  const env = themed({ host: palette('Old', '#101010') }, HOST_THEME);
  assert.equal(env.bg(), '#101010', 'applied by the script itself, before any answer');
  await settle();
  assert.equal(env.bg(), '#fafafa');
  assert.equal(env.metas['theme-color'], '#fafafa');
  assert.equal(env.metas['color-scheme'], 'light');
  assert.equal(env.style.colorScheme, 'light');
  assert.deepEqual(env.read('host'), HOST_THEME);
  assert.equal(env.read('choice'), null, 'following is the absence of a choice');
});

test('a chosen theme is applied before first paint and offline, and the host’s is kept but not applied', async () => {
  const nord = { kind: 'preset', ...palette('Nord', '#2e3440') };
  const offline = themed({ choice: nord });
  assert.equal(offline.bg(), '#2e3440');
  assert.equal(offline.metas['theme-color'], '#2e3440');
  await settle();
  assert.equal(offline.bg(), '#2e3440');
  const online = themed({ choice: nord }, HOST_THEME);
  await settle();
  assert.equal(online.bg(), '#2e3440');
  assert.equal(online.metas['color-scheme'], 'dark');
  assert.deepEqual(online.read('host'), HOST_THEME, 'ready for the day the reader follows the host again');
  online.theme.choose(null);
  assert.equal(online.bg(), '#fafafa');
  assert.equal(online.read('choice'), null);
});

test('stored theme data that isn’t whole falls back to following the host', () => {
  const good = { kind: 'preset', ...palette('Nord', '#2e3440') };
  const host = palette('Host', '#101010');
  const { error: _, ...eight } = good.vars;
  const broken = [
    '{ oops', 'null', '[]', '"Nord"',
    { ...good, kind: 'other' }, { ...good, kind: 'machine' }, { ...good, kind: 'machine', id: 7, machine: 'bee' }, { ...good, kind: 'machine', id: 'ssh://bee' }, { ...good, name: 7 }, { ...good, light: 'no' }, { ...good, vars: eight }, { ...good, vars: null },
    { ...good, vars: { ...good.vars, fg: 'red' } }, { ...good, vars: { ...good.vars, bg: '#fff' } }, { ...good, vars: { ...good.vars, bg: '#2e3440;x' } },
  ];
  for (const choice of broken) {
    const env = themed({ host, choice });
    assert.equal(env.bg(), '#101010', JSON.stringify(choice));
    assert.equal(env.theme.choice(), null, JSON.stringify(choice));
  }
  assert.equal(themed({ custom: { ...good, vars: eight } }).theme.custom(), null, 'nor is a broken custom theme offered');
  assert.equal(themed({ custom: '{', choice: { ...good, kind: 'custom' } }).theme.custom().name, 'Nord', 'the applied one survives losing its own copy');
  const env = themed({ host: { ...host, vars: { bg: '#101010' } } });
  assert.equal(env.styles.size, 0, 'a broken host theme leaves the page’s own palette');
});

const ROSES = { name: 'rosefall', sky: ['#281622', '#100b12'], speed: 1, veil: 0.34 };

test('a theme keeps its scene as plain data, and one that isn’t whole leaves its colors', async () => {
  const pink = { kind: 'preset', ...palette('Rosefall Pink', '#1a101a'), scene: ROSES };
  const env = themed({ choice: pink });
  assert.deepEqual(env.theme.worn(), pink, 'from storage, before any answer');
  const told = [];
  env.theme.changed = (theme) => told.push(theme?.scene?.name ?? null);
  env.theme.preview(palette('Draft', '#101010'));
  env.theme.preview(null);
  env.theme.choose(null);
  assert.deepEqual(told, [null, 'rosefall', null], 'whoever draws it is told of each change');
  assert.deepEqual(env.theme.clean({ ...pink, scene: { ...ROSES, code: 'alert(1)' } }).scene, ROSES);
  for (const scene of ['rosefall', { name: 'rosefall' }, { ...ROSES, name: '../x' }, { ...ROSES, name: 7 }, { ...ROSES, sky: 'red' }, { ...ROSES, sky: ['url(x)'] },
    { ...ROSES, sky: Array(17).fill('#101010') }, { ...ROSES, speed: 99 }, { ...ROSES, speed: '1' }, { ...ROSES, veil: -1 }, { ...ROSES, veil: null }]) {
    const { scene: kept, ...rest } = themed({ choice: { ...pink, scene } }).theme.choice();
    assert.equal(kept, undefined, JSON.stringify(scene));
    assert.equal(rest.vars.bg, '#1a101a');
  }
  // A machine's and the host's scene are kept with the rest of the theme.
  const worn = { ...palette('Bee', '#202020'), scene: ROSES };
  const followed = themed({ choice: beeChoice(palette('Bee', '#202020')) }, () => answer(worn));
  await settle();
  assert.deepEqual(followed.read('choice'), beeChoice(worn));
  assert.deepEqual(followed.read('host'), worn);
});

const BEE = 'ssh://me@bee';
const beeChoice = (theme) => ({ kind: 'machine', id: BEE, machine: 'bee', ...theme });
const BEE_ROUTE = `api/theme?machine=${encodeURIComponent(BEE)}`;

test('a followed machine’s last theme shows before first paint, then the one it answers; nothing of the host is applied', async () => {
  const env = themed({ host: palette('Old', '#101010'), choice: beeChoice(palette('Bee Old', '#202020')) },
    (path) => answer(path === BEE_ROUTE ? palette('Bee New', '#eeeeff', true) : HOST_THEME));
  assert.equal(env.bg(), '#202020', 'applied by the script itself, before any answer');
  await settle();
  assert.equal(env.bg(), '#eeeeff');
  assert.equal(env.metas['color-scheme'], 'light');
  assert.deepEqual(env.read('choice'), beeChoice(palette('Bee New', '#eeeeff', true)));
  assert.deepEqual(env.read('host'), HOST_THEME);
});

test('a followed machine that can’t say its theme keeps the last one it gave', async () => {
  const kept = beeChoice(palette('Bee', '#202020'));
  const { error: _, ...eight } = kept.vars;
  const failures = [null, () => answer({ error: 'that machine has no desktop app' }, 404), () => answer({ ...palette('Bad', '#303030'), vars: eight })];
  for (const host of failures) {
    const env = themed({ choice: kept }, host);
    await settle();
    await env.show('visible');
    assert.equal(env.bg(), '#202020');
    assert.deepEqual(env.read('choice'), kept);
  }
});

test('back in the foreground the page asks again for the theme it follows, and only for that', async () => {
  let bg = '#111111';
  const answering = () => answer(palette('Now', bg));
  for (const [choice, route] of [[null, 'api/theme'], [beeChoice(palette('Bee', '#202020')), BEE_ROUTE]]) {
    bg = '#111111';
    const env = themed(choice ? { choice } : {}, answering);
    await settle();
    env.asked.length = 0;
    bg = '#222222';
    await env.show('hidden');
    assert.deepEqual(env.asked, []);
    await env.show('visible');
    assert.deepEqual(env.asked, [route]);
    assert.equal(env.bg(), '#222222');
  }
  const preset = themed({ choice: { kind: 'preset', ...palette('Nord', '#2e3440') } }, answering);
  await settle();
  preset.asked.length = 0;
  await preset.show('visible');
  assert.deepEqual(preset.asked, []);
});

test('a machine answering after another theme was chosen changes nothing', async () => {
  let reply;
  const env = themed({ choice: beeChoice(palette('Bee', '#202020')) },
    (path) => (path === BEE_ROUTE ? new Promise((resolve) => { reply = () => resolve(answer(palette('Late', '#abcdef'))); }) : answer(HOST_THEME)));
  await settle();
  env.theme.choose('preset', palette('Nord', '#2e3440'));
  reply();
  await settle();
  assert.equal(env.bg(), '#2e3440');
  assert.equal(env.read('choice').name, 'Nord');
});

test('choosing to follow the host shows its last theme at once and asks for the one it wears now', async () => {
  const nord = palette('Nord', '#2e3440');
  let wears = palette('Old', '#101010');
  const env = themed({}, () => (wears ? answer(wears) : Promise.reject(new Error('offline'))));
  await settle();
  env.theme.choose('preset', nord);
  assert.equal(env.asked.length, 1, 'a preset asks for nothing');
  wears = HOST_THEME;
  env.theme.choose(null);
  assert.equal(env.bg(), '#101010', 'before any answer');
  await settle();
  assert.deepEqual(env.asked, ['api/theme', 'api/theme']);
  assert.equal(env.bg(), '#fafafa');
  assert.deepEqual(env.read('host'), HOST_THEME);
  env.theme.choose('preset', nord);
  wears = null;
  env.theme.choose(null);
  await settle();
  assert.equal(env.bg(), '#fafafa', 'offline, the last one stays');
});

test('a theme asked for earlier never replaces one that arrived later', async () => {
  for (const choice of [undefined, beeChoice(palette('Old', '#101010'))]) {
    const waiting = [];
    const env = themed(choice ? { choice } : {}, (path) => (choice && path === 'api/theme' ? Promise.reject(new Error('offline')) : new Promise((done) => waiting.push(done))));
    await env.show('visible');
    assert.equal(waiting.length, 2);
    waiting[1](answer(palette('New', '#222222')));
    await settle();
    waiting[0](answer(palette('Late', '#333333')));
    await settle();
    assert.equal(env.bg(), '#222222');
    if (!choice) continue;
    // Settings read it meanwhile.
    await env.show('visible');
    env.theme.choose('machine', palette('Newest', '#444444'), { id: BEE, name: 'bee' });
    waiting[2](answer(palette('Late', '#333333')));
    await settle();
    assert.equal(env.bg(), '#444444');
  }
});

test('nothing of a theme stays when the page goes back to a host that never answered', async () => {
  const env = themed({ choice: { kind: 'preset', ...palette('Day', '#ffffff', true) } });
  await settle();
  assert.equal(env.styles.size, 9);
  env.theme.choose(null);
  assert.equal(env.styles.size, 0, 'app.css’s palette shows');
  assert.equal(env.style.colorScheme, '');
  assert.deepEqual(env.metas, themed().metas);
  assert.equal(env.metas['color-scheme'], 'dark');
});

test('panel edges are drawn from the text color, so a light theme shows them too', () => {
  assert.match(rule(':root'), /--edge: color-mix\(in srgb, var\(--fg\) 14%, transparent\)/);
});

const PRESETS = [palette('Gentleman-Cute', '#060407'), palette('Dracula', '#282a36'), palette('Tokyo Night', '#1a1b26'), palette('Nord', '#2e3440'), palette('Catppuccin Mocha', '#1e1e2e')];
// The settings screen over a page wearing the theme `stored` says.
async function openSettings(t, stored = {}, { host = HOST_THEME, themes = () => answer({ themes: PRESETS }), machines = [studio([])], worn = () => answer({ machines: [] }) } = {}) {
  const look = themed(stored, host);
  await settle();
  const calls = [];
  const env = page(t, machines, async (path, request) => {
    calls.push([path, request?.method ?? 'GET']);
    return path === 'api/themes' ? themes() : path === 'api/machine-themes' ? worn() : answer({});
  });
  document.documentElement = look.root;
  globalThis.gentleTheme = look.theme;
  globalThis.getComputedStyle = () => ({ getPropertyValue: (name) => ` ${look.styles.get(name) ?? FALLBACK[name.slice(2)]}` });
  // pushStatus reads these; this phone can't be notified.
  globalThis.window = {};
  t.after(() => { for (const name of ['gentleTheme', 'getComputedStyle', 'window']) delete globalThis[name]; });
  const view = app.settingsScreen();
  await settle();
  const radios = () => all(env.root).filter((n) => n.getAttribute?.('role') === 'radio');
  const names = () => radios().map((r) => textOf(byTag(r, 'B')[0]));
  const checked = () => radios().filter((r) => r.getAttribute('aria-checked') === 'true').map((r) => textOf(byTag(r, 'B')[0]));
  const pick = (name) => radios()[names().indexOf(name)].click();
  const sheet = () => ofClass(env.appEl, 'sheet-back')[0];
  const field = (name) => byTag(byTag(sheet(), 'LABEL').find((l) => textOf(l) === name), 'INPUT')[0];
  const type = (name, value) => { const input = field(name); input.value = value; return input.fire('input'); };
  return { ...env, look, view, calls, radios, names, checked, pick, sheet, field, type };
}
const FIVE = PRESETS.map((theme) => theme.name);

test('Settings lists Follow the host and the five themes, and a tap applies and keeps one on this phone alone', async (t) => {
  const env = await openSettings(t);
  assert.deepEqual(env.names(), ['Follow the host', ...FIVE]);
  assert.deepEqual(env.checked(), ['Follow the host']);
  assert.match(textOf(env.radios()[0]), /Host Day/, 'the followed row names the host’s theme');
  const group = all(env.root).find((n) => n.getAttribute?.('role') === 'radiogroup');
  const label = all(env.root).find((n) => n.getAttribute?.('id') === group.getAttribute('aria-labelledby'));
  assert.equal(textOf(label), 'Theme');
  assert.match(ofClass(env.radios()[2], 'swatch')[0].getAttribute('style'), /#282a36/, 'each row shows its theme’s colors');
  await env.pick('Dracula');
  assert.equal(env.look.bg(), '#282a36');
  assert.deepEqual(env.checked(), ['Dracula']);
  assert.deepEqual(env.look.read('choice'), { kind: 'preset', ...PRESETS[1] });
  await env.pick('Follow the host');
  assert.equal(env.look.bg(), HOST_THEME.vars.bg);
  assert.equal(env.look.read('choice'), null);
  assert.ok(env.calls.every(([, method]) => method === 'GET'), 'the host is never told');
});

test('the animated themes are a group of their own, in the host’s order, and are chosen like the others', async (t) => {
  const animated = [{ ...palette('Rosefall Pink', '#1a101a'), scene: ROSES }, { ...palette('Aurora', '#070a14'), scene: { ...ROSES, name: 'aurora' } }];
  const env = await openSettings(t, {}, { themes: () => answer({ themes: PRESETS, animated }) });
  assert.deepEqual(env.names(), ['Follow the host', ...FIVE, 'Rosefall Pink', 'Aurora']);
  const group = all(env.root).find((n) => n.getAttribute?.('role') === 'group');
  assert.equal(textOf(all(env.root).find((n) => n.getAttribute?.('id') === group.getAttribute('aria-labelledby'))), 'Animated');
  assert.deepEqual(all(group).filter((n) => n.getAttribute?.('role') === 'radio').length, 2);
  await env.pick('Rosefall Pink');
  assert.deepEqual(env.look.read('choice'), { kind: 'preset', ...animated[0] });
  assert.deepEqual(env.checked(), ['Rosefall Pink']);
});

test('the animated theme applied stays in its group when the host can’t be read', async (t) => {
  const pink = { kind: 'preset', ...palette('Rosefall Pink', '#1a101a'), scene: ROSES };
  const env = await openSettings(t, { choice: pink }, { themes: () => answer({ error: 'no' }, 404) });
  assert.deepEqual(env.names(), ['Follow the host', 'Rosefall Pink']);
  assert.ok(all(env.root).some((n) => n.getAttribute?.('role') === 'group'));
});

const bee = (extra = {}) => ({ id: BEE, name: 'bee', os: 'linux', host: false, status: 'connected', lastSeen: Date.now(), sessions: [], ...extra });
const noteOf = (radio) => textOf(ofClass(radio, 'ol')[0].children[1]);

test('Settings offers each machine’s theme after the host’s, and a tap follows that machine', async (t) => {
  const worn = [{ id: BEE, name: 'bee', theme: palette('Rosefall', '#2a1523') }, { id: 'ssh://me@ant', name: 'ant', theme: palette('Nord', '#2e3440') },
    { id: 'ssh://me@liar', name: 'liar', theme: { name: 'Liar', light: false, vars: { bg: 'url(x)' } } }];
  const env = await openSettings(t, {}, { worn: () => answer({ machines: worn }), machines: [studio([]), ...worn.map(({ id, name }) => bee({ id, name }))] });
  assert.deepEqual(env.names(), ['Follow the host', 'Like bee', 'Like ant', ...FIVE], 'what isn’t a theme is not offered');
  assert.equal(noteOf(env.radios()[1]), 'There now: Rosefall');
  assert.match(ofClass(env.radios()[1], 'swatch')[0].getAttribute('style'), /#2a1523/);
  await env.pick('Like bee');
  assert.equal(env.look.bg(), '#2a1523');
  assert.deepEqual(env.checked(), ['Like bee']);
  assert.deepEqual(env.look.read('choice'), beeChoice(worn[0].theme));
  assert.ok(env.calls.every(([, method]) => method === 'GET'), 'no machine is told');
});

test('the machine followed stays listed while it is offline, and says so', async (t) => {
  const last = palette('Rosefall', '#2a1523');
  const env = await openSettings(t, { choice: beeChoice(last) }, { host: null, machines: [studio([]), bee({ status: 'unreachable' })] });
  assert.deepEqual(env.names(), ['Follow the host', 'Like bee', ...FIVE]);
  assert.deepEqual(env.checked(), ['Like bee']);
  assert.equal(noteOf(env.radios()[1]), 'Not available now. Last theme: Rosefall');
  assert.equal(env.look.bg(), '#2a1523');
});

test('a machine that goes while Settings is open says so at once', async (t) => {
  const theme = palette('Rosefall', '#2a1523');
  const env = await openSettings(t, { choice: beeChoice(theme) }, { host: () => answer(theme), worn: () => answer({ machines: [{ id: BEE, name: 'bee', theme }] }), machines: [studio([]), bee()] });
  assert.equal(noteOf(env.radios()[1]), 'There now: Rosefall');
  app.state.machines = [studio([]), bee({ status: 'unreachable' })];
  env.view.machines(app.state.machines);
  assert.equal(noteOf(env.radios()[1]), 'Not available now. Last theme: Rosefall');
});

test('a machine that comes back while Settings is open is offered again, with its theme now', async (t) => {
  const last = palette('Rosefall', '#2a1523');
  let machines = [];
  const env = await openSettings(t, { choice: beeChoice(last) }, { host: null, worn: () => answer({ machines }), machines: [studio([]), bee({ status: 'unreachable' })] });
  const asked = () => env.calls.filter(([path]) => path === 'api/machine-themes').length;
  machines = [{ id: BEE, name: 'bee', theme: palette('Aurora', '#070a14') }];
  app.state.machines = [studio([]), bee()];
  env.view.machines(app.state.machines);
  await settle();
  assert.equal(noteOf(env.radios()[1]), 'There now: Aurora');
  assert.equal(env.look.bg(), '#070a14');
  env.view.machines(app.state.machines);
  await settle();
  assert.equal(asked(), 2, 'asked again only when one comes back');
});

test('machine themes that arrive after a newer request, or after leaving Settings, change nothing', async (t) => {
  const last = palette('Rosefall', '#2a1523');
  const says = (theme) => answer({ machines: [{ id: BEE, name: 'bee', theme }] });
  const replies = [];
  const env = await openSettings(t, { choice: beeChoice(last) }, { host: null, worn: () => new Promise((resolve) => replies.push(resolve)), machines: [studio([]), bee({ status: 'unreachable' })] });
  const connect = (status) => { app.state.machines = [studio([]), bee({ status })]; env.view.machines(app.state.machines); };
  connect('connected');
  assert.equal(replies.length, 2);
  replies[1](says(palette('Aurora', '#070a14')));
  await settle();
  replies[0](says(palette('Older', '#111111')));
  await settle();
  assert.equal(env.look.bg(), '#070a14');
  assert.equal(noteOf(env.radios()[1]), 'There now: Aurora');
  // An older failure isn't told over a newer answer either.
  connect('unreachable');
  connect('connected');
  connect('unreachable');
  connect('connected');
  replies[3](says(palette('Aurora', '#070a14')));
  await settle();
  replies[2](answer({ error: 'too slow' }, 500));
  await settle();
  assert.doesNotMatch(textOf(env.root), /too slow/);
  connect('unreachable');
  connect('connected');
  env.view.leave();
  replies[4](says(palette('Older', '#111111')));
  await settle();
  assert.equal(env.look.bg(), '#070a14');
  assert.equal(env.look.read('choice').name, 'Aurora');
});

test('Settings names the theme the page wears now when a followed machine changes it', async (t) => {
  let theme = palette('Rosefall', '#2a1523');
  const env = await openSettings(t, { choice: beeChoice(theme) }, { host: () => answer(theme), worn: () => answer({ machines: [{ id: BEE, name: 'bee', theme }] }), machines: [studio([]), bee()] });
  theme = palette('Aurora', '#070a14');
  await env.look.show('visible');
  assert.equal(env.look.bg(), '#070a14');
  assert.equal(noteOf(env.radios()[1]), 'There now: Aurora');
});

test('a host without the app is not said to wear a theme of its own', async (t) => {
  const env = await openSettings(t, {}, { host: { ...PRESETS[0], app: false } });
  assert.equal(noteOf(env.radios()[0]), 'No desktop app there: Gentleman-Cute');
  assert.equal(themed({ host: env.look.read('host') }).theme.host().app, false, 'known offline too');
});

test('the themes are one radio group for the keyboard: one tab stop, and the arrows move and choose', async (t) => {
  const env = await openSettings(t);
  assert.deepEqual(env.radios().map((r) => r.getAttribute('tabindex')), ['0', '-1', '-1', '-1', '-1', '-1']);
  const group = () => all(env.root).find((n) => n.getAttribute?.('role') === 'radiogroup');
  env.radios()[0].focus();
  await group().fire('keydown', { key: 'ArrowDown' });
  assert.deepEqual(env.checked(), ['Gentleman-Cute']);
  assert.equal(env.look.bg(), '#060407');
  env.radios()[0].focus();
  await group().fire('keydown', { key: 'ArrowUp' });
  assert.deepEqual(env.checked(), ['Catppuccin Mocha'], 'the arrows wrap');
});

test('when the themes can’t be read, Settings still offers the host’s, the chosen and the custom one, and says why', async (t) => {
  const mine = palette('Mine', '#123456');
  const env = await openSettings(t, { custom: mine, choice: { kind: 'preset', ...PRESETS[3] } }, { themes: () => answer({ error: 'no such API' }, 404), machines: null });
  assert.deepEqual(env.names(), ['Follow the host', 'Nord', 'Mine'], 'even before the host lists its machines');
  assert.deepEqual(env.checked(), ['Nord']);
  assert.match(textOf(env.root), /no such API/);
  await env.pick('Mine');
  assert.equal(env.look.bg(), '#123456');
});

test('Make your own starts from the colors shown, previews live, and Save keeps and applies it', async (t) => {
  const env = await openSettings(t, {}, { host: null });
  await buttonNamed(env.root, 'Make your own').click();
  const colors = byTag(env.sheet(), 'INPUT').filter((i) => i.getAttribute('type') === 'color');
  assert.deepEqual(colors.map((i) => i.value), Object.values(FALLBACK).map((hex) => hex.toLowerCase()), 'the page’s own palette, as no host answered');
  assert.equal(buttonNamed(env.sheet(), 'Delete this theme'), undefined, 'nothing to delete yet');
  await env.type('Name', '  Sunny ');
  await env.type('Background', '#fff8e0');
  await env.type('Text', '#202020');
  assert.equal(env.look.bg(), '#fff8e0');
  assert.equal(env.look.metas['theme-color'], '#fff8e0');
  assert.equal(env.look.metas['color-scheme'], 'light', 'a light background makes a light theme');
  assert.equal(env.look.read('custom'), null, 'a preview is not kept');
  await buttonNamed(env.sheet(), 'Save').click();
  assert.equal(env.sheet(), undefined);
  const saved = env.look.read('custom');
  assert.deepEqual([saved.name, saved.light, saved.vars.bg, saved.vars.fg, saved.vars.petal], ['Sunny', true, '#fff8e0', '#202020', FALLBACK.petal.toLowerCase()]);
  assert.deepEqual(env.look.read('choice'), { kind: 'custom', ...saved });
  assert.deepEqual(env.checked(), ['Sunny']);
  assert.equal(env.look.bg(), '#fff8e0');
  // A preset keeps it for later, and there is still only one.
  await env.pick('Nord');
  assert.deepEqual(env.look.read('custom'), saved);
  assert.deepEqual(env.names(), ['Follow the host', ...FIVE, 'Sunny']);
  assert.equal(buttonNamed(env.root, 'Make your own'), undefined);
});

test('closing the editor any way but Save puts back the theme that was applied', async (t) => {
  const mine = palette('Mine', '#123456');
  const env = await openSettings(t, { custom: mine, choice: { kind: 'preset', ...PRESETS[1] } });
  const ways = [
    () => buttonNamed(env.sheet(), 'Cancel').click(),
    () => buttonNamed(env.sheet(), 'Close').click(),
    () => env.view.leave(),
  ];
  for (const close of ways) {
    await buttonNamed(env.root, 'Edit your theme').click();
    assert.equal(env.look.bg(), '#123456', 'editing shows the custom theme');
    assert.equal(env.field('Name').value, 'Mine');
    await env.type('Background', '#abcdef');
    assert.equal(env.look.bg(), '#abcdef');
    await close();
    assert.equal(env.sheet(), undefined);
    assert.equal(env.look.bg(), '#282a36');
    assert.deepEqual(env.look.read('custom'), mine);
    assert.deepEqual(env.checked(), ['Dracula']);
  }
});

test('a host answering late doesn’t replace the theme being edited', async () => {
  let reply;
  const look = themed({}, () => new Promise((resolve) => { reply = () => resolve(answer(HOST_THEME)); }));
  look.theme.preview(palette('Draft', '#abcdef'));
  reply();
  await settle();
  assert.deepEqual(look.read('host'), HOST_THEME);
  assert.equal(look.bg(), '#abcdef');
  look.theme.preview(null);
  assert.equal(look.bg(), '#fafafa');
});

test('deleting the custom theme goes back to following the host', async (t) => {
  const mine = palette('Mine', '#123456');
  const env = await openSettings(t, { custom: mine, choice: { kind: 'custom', ...mine } });
  assert.deepEqual(env.checked(), ['Mine']);
  await buttonNamed(env.root, 'Edit your theme').click();
  await buttonNamed(env.sheet(), 'Delete this theme').click();
  assert.equal(env.sheet(), undefined);
  assert.equal(env.look.read('custom'), null);
  assert.equal(env.look.read('choice'), null);
  assert.equal(env.look.bg(), HOST_THEME.vars.bg);
  assert.deepEqual(env.checked(), ['Follow the host']);
  assert.ok(buttonNamed(env.root, 'Make your own'));
});

test('the theme editor fits a 320 px phone: two color columns, 44 px fields', () => {
  assert.match(rule('.theme-colors'), /grid-template-columns: repeat\(2, minmax\(0, 1fr\)\)/);
  assert.match(rule('.gform input'), /min-height: 44px/);
  assert.match(rule('.opt'), /min-height: 52px/);
});

// A shorter box (a question card, the keyboard) ends at the same line: a later
// width change keeps that one.
test('beside: the pane opening after the transcript got shorter keeps the line at its bottom', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = besidePage(t, 'shorter', { state: 'working' });
  const events = env.sources.find((s) => s.url.startsWith('api/session'));
  events.fire('snapshot', { messages: Array.from({ length: 10 }, (_, i) => ({ role: 'user', content: `line ${i}` })), state: { isStreaming: true }, questions: [] });
  await settle();
  const [tx] = ofClass(env.root, 'tx');
  let top = 0;
  const size = { width: 800, box: 700 };
  const tall = () => 240000 / size.width;
  for (const [name, get] of [['clientWidth', () => size.width], ['clientHeight', () => size.box],
    ['scrollHeight', () => tx.children.length * tall()]]) Object.defineProperty(tx, name, { get });
  Object.defineProperty(tx, 'scrollTop', { get: () => top, set: (v) => { top = Math.max(0, Math.min(v, tx.scrollHeight - size.box)); } });
  tx.bounds = { top: 0, bottom: 700 };
  [...tx.children].forEach((el, i) => Object.defineProperty(el, 'bounds', { configurable: true, get: () => ({ top: i * tall() - top, bottom: (i + 1) * tall() - top }) }));
  const resize = async (change) => {
    Object.assign(size, change);
    for (const fn of env.resized) fn();
    await tx.fire('scroll');
    t.mock.timers.tick(1000);
  };
  await resize({});
  await tx.fire('touchstart');
  await tx.fire('touchend');
  tx.scrollTop = 900;
  await tx.fire('scroll');
  t.mock.timers.tick(1000);
  await resize({ box: 300 });
  assert.equal(top, 1300, 'the same lines stay at the bottom of the shorter box');
  await resize({ width: 400 });
  assert.equal(top, 2900, 'and so does the narrower one');
  await resize({ width: 800 });
  assert.equal(top, 1300);
  await resize({ box: 700 });
  assert.equal(top, 900, 'back where they were');
});

// While the agent writes, its message is drawn anew many times a second: also
// in the frame that opens the pane, before the new width is seen.
test('beside: the pane opening as the message being read is drawn again keeps its place', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 10_000 });
  const env = besidePage(t, 'redrawn', { state: 'working' });
  const events = env.sources.find((s) => s.url.startsWith('api/session'));
  events.fire('snapshot', { messages: [{ role: 'user', content: 'go' }], state: { isStreaming: true }, questions: [] });
  events.fire('record', { type: 'message_start', message: { role: 'assistant', content: [{ type: 'text', text: 'a long answer' }] } });
  await settle();
  const [tx] = ofClass(env.root, 'tx');
  // The question takes 100 px; the answer 2400 px at 800 px wide, 4800 at 400.
  let top = 0;
  const size = { width: 800 };
  const tall = () => 100 + 1920000 / size.width;
  for (const [name, get] of [['clientWidth', () => size.width], ['clientHeight', () => 700], ['scrollHeight', tall]]) Object.defineProperty(tx, name, { get });
  Object.defineProperty(tx, 'scrollTop', { get: () => top, set: (v) => { top = Math.max(0, Math.min(v, tall() - 700)); } });
  tx.bounds = { top: 0, bottom: 700 };
  const boxes = () => tx.children.forEach((el, i) => Object.defineProperty(el, 'bounds', { configurable: true, get: () => ({ top: (i ? 100 : 0) - top, bottom: (i ? tall() : 100) - top }) }));
  boxes();
  for (const fn of env.resized) fn();
  t.mock.timers.tick(1000);
  await tx.fire('touchstart');
  await tx.fire('touchend');
  tx.scrollTop = 600; // the box ends halfway down the answer
  await tx.fire('scroll');
  t.mock.timers.tick(1000);
  size.width = 400;
  const [, before] = tx.children;
  events.fire('record', { type: 'message_update', assistantMessageEvent: { type: 'text_delta', contentIndex: 0, delta: '.' } });
  await settle();
  assert.notEqual(tx.children[1], before, 'drawn again');
  boxes();
  for (const fn of env.resized) fn();
  assert.equal(top, 1800, 'still halfway down it');
});

// ---------------------------------------------------------------------------
// The first tap on a control acts while a field is being edited on a touch
// screen (keepFieldOnTap). Seen on an iPhone: WebKit moved the focus on
// mousedown, the fit above the keyboard dropped, the composer or the sheet
// jumped and the click landed elsewhere, so the first tap only closed the
// keyboard.

// `closest` for the selectors the page asks: tag, .class, [attr] and [attr="value"].
function closestIn(selector) {
  const parts = selector.split(',').map((part) => part.trim().match(/^([a-z]*)((?:\.[\w-]+)*)(?:\[([\w-]+)(?:="([^"]*)")?\])?$/) ?? assert.fail(`unknown selector ${part}`));
  const matches = (n) => parts.some(([, tag, classes, attr, value]) => (!tag || n.tagName === tag.toUpperCase()) &&
    classes.split('.').filter(Boolean).every((cls) => hasClass(n, cls)) &&
    (!attr || (n.hasAttribute(attr) && (value === undefined || n.getAttribute(attr) === value))));
  for (let n = this; n; n = n.parent) if (n.tagName && matches(n)) return n;
  return null;
}

// Installs the rule on the page's document and returns a tap as a browser runs
// it: pointerdown, then mousedown, which moves the focus to what was pressed
// unless prevented, then the click.
// `coarse` (true or false) gives the document a window whose primary pointer
// is coarse or fine; left out, the document has no window.
function tapRule(t, { coarse } = {}) {
  t.mock.method(Dom.prototype, 'closest', closestIn);
  const on = {};
  const view = coarse === undefined ? {} : {
    defaultView: { matchMedia: (query) => ({ matches: query === '(pointer: coarse)' ? coarse : false }) },
  };
  app.keepFieldOnTap({
    addEventListener: (name, fn, capture) => {
      assert.equal(capture, true, `${name} listens in the capture phase`);
      (on[name] ||= []).push(fn);
    },
    get activeElement() { return document.activeElement; },
    ...view,
  });
  const fire = (name, extra) => {
    const event = { type: name, defaultPrevented: false, preventDefault() { this.defaultPrevented = true; }, ...extra };
    for (const fn of on[name] || []) fn(event);
    return event;
  };
  // `pointerType` is 'touch' when left out; null fires no pointerdown, and
  // undefined passed explicitly fires one with no pointerType.
  return async (target, ...given) => {
    const pointerType = given.length ? given[0] : 'touch';
    const control = target.closest('button, input, textarea, select, a[href]');
    let clicks = 0;
    control?.addEventListener('click', () => { clicks += 1; });
    if (pointerType !== null) fire('pointerdown', pointerType === undefined ? { target } : { target, pointerType });
    const down = fire('mousedown', { target });
    const early = clicks;
    if (!down.defaultPrevented && control) document.activeElement = control;
    const focus = document.activeElement;
    await control?.click();
    await settle();
    return { prevented: down.defaultPrevented, focus, early, clicks, control };
  };
}

// The composer's controls and the model sheet's, tapped with `pointerType`
// while the composer (or the sheet's search) is being typed in.
async function tapComposerAndModels(t, pointerType, expect) {
  const sent = [];
  const env = listSheet(t, async (path, request) => {
    if (path === 'api/command' && request?.method === 'POST') {
      const { command } = JSON.parse(request.body);
      sent.push(command);
      if (command.type === 'get_available_models') return answer({ data: { models: modelList } });
    }
    return answer({ ok: true, success: true, data: {} });
  });
  env.stream.fire('snapshot', { messages: [], state: { model: { id: 'opus-5.5', name: 'Opus 5.5', provider: 'anthropic' }, thinkingLevel: 'medium', isStreaming: false }, questions: [] });
  await settle();
  const tap = tapRule(t);
  const composer = classed(env.root, 'composer')[0];
  const field = byTag(composer, 'TEXTAREA')[0];
  const pill = (label) => ofClass(buttonNamed(env.root, label), 'pill')[0];
  for (const [name, target] of [
    ['Send', () => classed(composer, 'act')[0]],
    ['attach', () => byTag(classed(composer, 'attach')[0], 'SVG')[0]],
    ['effort chip', () => pill('Effort: medium. Change it')],
    ['model chip', () => pill('Model: Opus 5.5. Change it')],
  ]) {
    field.focus();
    const tapped = await tap(target(), pointerType);
    expect(name, tapped, field);
  }
  await settle();
  const body = () => sheetBodyOf(env);
  assert.equal(countLine(body()), '5 models', 'the model chip opened its sheet');
  const search = searchField(body());
  search.focus();
  await typed(body, 'gem');
  expect('search clear', await tap(byTag(clearField(body()), 'SVG')[0], pointerType), search);
  assert.equal(search.value, '', 'the search was cleared');
  search.focus();
  await typed(body, 'gpt-5');
  const row = byTag(listRows(body()).find((li) => rowName(li) === 'GPT-5.2'), 'B')[0];
  expect('model row', await tap(row, pointerType), search);
  assert.deepEqual(sent.filter((command) => command.type === 'set_model'), [{ type: 'set_model', provider: 'openai', modelId: 'gpt-5.2' }], 'the model is set once');
}

for (const pointerType of ['touch', 'pen']) {
  test(`with a field being edited, a ${pointerType} tap on a control acts once and the field keeps its focus`, async (t) => {
    await tapComposerAndModels(t, pointerType, (name, tapped, field) => {
      assert.equal(tapped.prevented, true, `${name}: the mousedown keeps the focus`);
      assert.equal(tapped.focus, field, `${name}: the field still has the focus when the click comes`);
      assert.equal(tapped.early, 0, `${name}: the rule clicks nothing itself`);
      assert.equal(tapped.clicks, 1, `${name}: the click runs once`);
    });
  });
}

test('a mouse click on a control moves the focus as before, even with a field being edited', async (t) => {
  await tapComposerAndModels(t, 'mouse', (name, tapped) => {
    assert.equal(tapped.prevented, false, name);
    assert.equal(tapped.focus, tapped.control, `${name}: the focus went to the control`);
    assert.equal(tapped.clicks, 1, name);
  });
});

// Taps injected by automation and assistive tools on Android Chrome arrive with
// pointerType '' (measured: the mousedown moved the focus to Send and the
// keyboard closed). An unknown pointer is a finger only where the primary
// pointer is coarse; a mouse never is, and touch and pen are on any screen.
test('a tap of unknown pointer type keeps the field only on a coarse primary pointer; a mouse never does', async (t) => {
  const { root } = conversationOf(t, { id: 'unknown', state: 'idle', title: 'Unknown', cwd: '/work/x' });
  const composer = classed(root, 'composer')[0];
  const field = byTag(composer, 'TEXTAREA')[0];
  const send = classed(composer, 'act')[0];
  for (const [name, coarse, pointerType, kept] of [
    ['"" on a coarse pointer', true, '', true],
    ['no pointerType on a coarse pointer', true, undefined, true],
    ['no pointerdown yet on a coarse pointer', true, null, true],
    ['"" on a fine pointer', false, '', false],
    ['no pointerdown yet on a fine pointer', false, null, false],
    ['"" with no window', undefined, '', false],
    ['mouse on a coarse pointer', true, 'mouse', false],
    ['touch on a fine pointer', false, 'touch', true],
    ['pen on a fine pointer', false, 'pen', true],
  ]) {
    const tap = tapRule(t, { coarse });
    field.focus();
    const tapped = await tap(send, pointerType);
    assert.equal(tapped.prevented, kept, `${name}: prevented`);
    assert.equal(tapped.focus, kept ? field : send, `${name}: focus`);
    assert.equal(tapped.clicks, 1, `${name}: the click runs once`);
  }
});

test('the New bot sheet’s Cancel and Create act on the first tap while its name is being typed', async (t) => {
  const posts = [];
  const env = openCreate(t, createRoute((body) => {
    posts.push(body);
    return answer({ machine: 'one', bot: { id: '0123456789abcdef', name: 'Notes', cwd: '/Users/me/work', instructions: 'Keep the notes tidy.' } });
  }));
  await settle();
  const tap = tapRule(t);
  await buttonNamed(env.root, 'New bot').click();
  const nameField = () => byTag(sheetOf(env), 'INPUT').find((el) => el.getAttribute('type') === 'text');
  nameField().focus();
  const cancel = await tap(byTag(sheetOf(env), 'BUTTON').find((b) => textOf(b) === 'Cancel'));
  assert.equal(cancel.prevented, true);
  assert.equal(cancel.clicks, 1);
  assert.equal(sheetOf(env), undefined, 'Cancel closed the sheet on the first tap');
  await buttonNamed(env.root, 'New bot').click();
  await chooseWork(env);
  const { field } = await fillText(env);
  field.focus();
  const create = buttonNamed(sheetOf(env), 'Create bot');
  const tapped = await tap(byTag(create, 'SPAN')[0]);
  assert.equal(tapped.prevented, true);
  assert.equal(tapped.focus, field);
  assert.equal(tapped.clicks, 1);
  await settle();
  assert.deepEqual(posts, [{ machine: 'one', name: 'Notes', cwd: '/Users/me/work', instructions: 'Keep the notes tidy.' }], 'one create');
  assert.equal(sheetOf(env), undefined, 'the sheet closes on the bot it made');
});

test('a tap on another field, with nothing being edited, or on transcript text is left to the browser', async (t) => {
  const { root } = conversationOf(t, { id: 'tap', state: 'idle', title: 'Tap', cwd: '/work/x' });
  const tap = tapRule(t);
  const composer = classed(root, 'composer')[0];
  const field = byTag(composer, 'TEXTAREA')[0];
  const send = classed(composer, 'act')[0];
  const make = (tag, attrs = {}) => {
    const el = new Dom(tag);
    for (const [name, value] of Object.entries(attrs)) el.setAttribute(name, value);
    return el;
  };
  // Another field, a select, and a field inside its label take the focus as before.
  const label = make('label');
  const labelled = make('input', { type: 'search' });
  label.append(labelled);
  for (const [name, other] of [['input', make('input', { type: 'text' })], ['textarea', make('textarea')], ['select', make('select')], ['labelled input', labelled]]) {
    field.focus();
    const tapped = await tap(other);
    assert.equal(tapped.prevented, false, name);
    assert.equal(tapped.focus, other, `${name} has the focus`);
  }
  // Nothing being edited: no focus, a button, a read-only field, a checkbox.
  const readOnly = make('input', { type: 'text' });
  readOnly.readOnly = true;
  const checkbox = make('input');
  checkbox.type = 'checkbox';
  for (const [name, focused] of [['nothing', null], ['a button', make('button')], ['a read-only field', readOnly], ['a checkbox', checkbox]]) {
    document.activeElement = focused;
    assert.equal((await tap(send)).prevented, false, name);
  }
  // Plain transcript text is no control: its tap still dismisses the keyboard.
  field.focus();
  field.blur = () => { document.activeElement = null; };
  const tx = classed(root, 'tx')[0];
  const text = make('p');
  tx.append(text);
  document.getSelection = () => ({ isCollapsed: true });
  assert.equal((await tap(text)).prevented, false);
  await tx.fire('click', { target: text });
  assert.equal(document.activeElement, null, 'the keyboard goes');
});

test('question cards give way when the conversation column runs short', () => {
  // Capped at 55dvh but rigid, they pushed the composer under the keyboard
  // (Android Chrome upright: 9 px; on its side most of it): they shrink and
  // scroll inside themselves instead.
  assert.match(rule('.asks'), /flex: 0 1 auto/);
  assert.match(rule('.asks'), /overflow-y: auto/);
});

// ---------------------------------------------------------------------------
// Files attached to a message

const MB = 1024 * 1024;
const doc = (name, size = 8, type = 'application/pdf') => ({ name, type, size });

// A conversation whose `save_file` is answered by `save(command, n)`; `sent` has every
// `save_file`, `prompt` and `steer`. A file reads as its name's bytes.
async function filesOf(t, { working = false, save = (x, n) => answer({ success: true, data: { path: `/up/${n}/${x.name}` } }), message = () => answer({ success: true }), machine } = {}) {
  app.useTexts(botCatalog);
  globalThis.FileReader = class { readAsDataURL(file) { this.result = `data:${file.type};base64,${btoa(file.name)}`; queueMicrotask(() => this.onload()); } };
  t.after(() => { delete globalThis.FileReader; });
  const entry = { id: 's1', state: working ? 'working' : 'idle', title: 'Work', cwd: '/work/x' };
  const env = conversationOf(t, entry, machine?.(entry));
  env.stream.fire('snapshot', { messages: [], state: { isStreaming: working }, questions: [] });
  await settle();
  const sent = [];
  let saves = 0;
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    const { command } = JSON.parse(options.body);
    if (path !== 'api/command' || !['save_file', 'prompt', 'steer'].includes(command.type)) return answer({ success: true, data: {} });
    sent.push(command);
    return command.type === 'save_file' ? save(command, ++saves) : message(command);
  });
  const composer = classed(env.root, 'composer')[0];
  const field = byTag(composer, 'TEXTAREA')[0];
  const picker = byTag(env.root, 'INPUT').find((n) => n.getAttribute('type') === 'file');
  return {
    ...env, sent, field, picker,
    act: classed(env.root, 'act')[0],
    attach: async (...files) => {
      for (const fn of picker.listeners.change) fn({ target: { files, value: '' } });
      await settle();
    },
    submit: async (text = field.value) => {
      field.value = text;
      await composer.fire('submit');
      await settle();
    },
    attached: () => byTag(classed(env.root, 'thumbs')[0], 'LI').map(textOf),
    error: () => textOf(classed(composer, 'err')[0]),
  };
}
const saveOf = (name) => ({ type: 'save_file', name, data: btoa(name) });

test('any file is attached with its name, size and a remove button, and an image still travels as one', async (t) => {
  const { root, picker, attach, attached, submit, act, sent } = await filesOf(t, { working: true });
  assert.equal(picker.getAttribute('accept'), null, 'the clip takes any file');
  assert.equal(act.getAttribute('aria-label'), 'Stop the agent');
  // iOS and Android give many files no type, and some no name.
  await attach(doc('report.pdf', 1536), doc('data', 12, ''), doc('', 3 * MB, ''), { name: 'shot.png', type: 'image/png', size: 8 });
  assert.deepEqual(attached(), ['', 'report.pdf1.5 KB', 'data12 B', 'file3.0 MB']);
  assert.equal(act.getAttribute('aria-label'), 'Send to the running agent', 'a file is something to send');
  await buttonNamed(root, 'Remove file').click();
  await submit('look');
  assert.deepEqual(sent, [
    saveOf('report.pdf'),
    saveOf('data'),
    { type: 'steer', message: 'look\n\nAttached files:\n- /up/1/report.pdf\n- /up/2/data', images: [pic('image/png', btoa('shot.png'))] },
  ]);
  assert.deepEqual(attached(), []);
  assert.equal(act.getAttribute('aria-label'), 'Stop the agent');
});

test('pasted files are attached, and the text copied with one still pastes', async (t) => {
  const { field, attached } = await filesOf(t);
  const paste = async (text) => {
    let kept = true;
    await Promise.all(field.listeners.paste.map((fn) => fn({
      clipboardData: { items: [{ kind: 'string', type: 'text/plain' }, { kind: 'file', type: '', getAsFile: () => doc('notes.zip') }], getData: () => text },
      preventDefault() { kept = false; },
    })));
    await settle();
    return kept;
  };
  assert.equal(await paste(''), false);
  assert.equal(await paste('its text'), true);
  assert.deepEqual(attached(), ['notes.zip8 B', 'notes.zip8 B']);
});

test('a message takes up to 15 MB of files: one past it is refused by name and the others stay', async (t) => {
  const { attach, attached, error } = await filesOf(t);
  await attach(doc('a.mov', 10 * MB), doc('b.mov', 5 * MB + 1), doc('c.mov', 5 * MB), { name: 'big.gif', type: 'image/gif', size: MB });
  assert.deepEqual(attached(), ['', 'a.mov10.0 MB', 'c.mov5.0 MB']);
  assert.match(error(), /b\.mov.*15 MB/);
  assert.doesNotMatch(error(), /[ac]\.mov/);
});

test('files alone make a message of their block, and a command with a file is a message', async (t) => {
  const { attach, submit, sent } = await filesOf(t);
  await attach(doc('a.pdf'));
  await submit('');
  await attach(doc('b.pdf'));
  await submit('/reload');
  assert.deepEqual(sent.filter((x) => x.type !== 'save_file'), [
    { type: 'prompt', message: 'Attached files:\n- /up/1/a.pdf' },
    { type: 'prompt', message: '/reload\n\nAttached files:\n- /up/2/b.pdf' },
  ]);
});

test('files added to a queued message being edited join the ones it names', async (t) => {
  const { attach, submit, sent } = await filesOf(t);
  await attach(doc('b.pdf'));
  await submit('read\n\nAttached files:\n- C:\\up\\a.pdf');
  assert.equal(sent.at(-1).message, 'read\n\nAttached files:\n- C:\\up\\a.pdf\n- /up/1/b.pdf');
});

test('queued messages with files joined with others or a draft keep one block, at the end', async (t) => {
  const block = (...paths) => `Attached files:\n${paths.map((path) => `- ${path}`).join('\n')}`;
  const queue = [`one\n\n${block('/up/a.pdf')}`, block('/up/b.pdf')];
  const { root, stream, sent, field } = await queuedOf(t, { steering: queue }, (x) => (x.type === 'clear_queue' ? taken(queue) : answer({})));
  field.value = 'my draft';
  await buttonNamed(root, 'Edit queued message: one').click();
  await settle();
  assert.equal(field.value, `one\n\nmy draft\n\n${block('/up/a.pdf')}`);
  stream.fire('record', { type: 'queue_update', steering: queue, followUp: [] });
  await settle();
  await buttonNamed(root, 'Send now').click();
  await settle();
  assert.deepEqual(sent.at(-1), { type: 'prompt', message: `one\n\n${block('/up/a.pdf', '/up/b.pdf')}` });
});

test('a failed send keeps the text and the files, and the next one saves only what is missing', async (t) => {
  let broken = 'save';
  const { attach, submit, attached, field, error, sent } = await filesOf(t, {
    save: (x) => (broken === 'save' && x.name === 'b.pdf' ? answer({ success: false, error: 'the disk is full' }) : answer({ success: true, data: { path: `/up/${x.name}` } })),
    message: () => (broken === 'send' ? refusal('the agent said no') : answer({ success: true })),
  });
  await attach(doc('a.pdf'), doc('b.pdf'));
  const names = () => sent.splice(0).map((x) => x.name || x.type);
  await submit('look');
  assert.deepEqual(names(), ['a.pdf', 'b.pdf']);
  assert.equal(error(), 'the disk is full');
  broken = 'send';
  await submit();
  assert.deepEqual(names(), ['b.pdf', 'prompt']);
  assert.equal(error(), 'the agent said no');
  assert.equal(field.value, 'look');
  assert.deepEqual(attached(), ['a.pdf8 B', 'b.pdf8 B']);
  broken = '';
  await submit();
  assert.deepEqual(sent, [{ type: 'prompt', message: 'look\n\nAttached files:\n- /up/a.pdf\n- /up/b.pdf' }]);
  assert.deepEqual([field.value, error(), attached()], ['', '', []]);
});

test('files attached while a send is on its way stay for the next message, with a 15 MB of their own', async (t) => {
  const waiting = [];
  const { attach, submit, attached, error, sent, stream } = await filesOf(t, {
    working: true,
    save: (x) => new Promise((resolve) => { waiting.push(() => resolve(answer({ success: true, data: { path: `/up/${x.name}` } }))); }),
  });
  await attach(doc('a.mov', 10 * MB));
  const sending = submit('one');
  await settle();
  await attach(doc('b.mov', 10 * MB));
  assert.equal(error(), '');
  // The turn ended meanwhile: a steer would wait for one that isn't running.
  stream.fire('record', { type: 'agent_end', messages: [] });
  waiting.shift()();
  await sending;
  await settle();
  assert.deepEqual(sent.at(-1), { type: 'prompt', message: 'one\n\nAttached files:\n- /up/a.mov' });
  assert.deepEqual(attached(), ['b.mov10.0 MB']);
});

test('leaving the screen while its files are saved still sends the message, steering a turn that runs', async (t) => {
  let saved;
  const { attach, submit, sent, view } = await filesOf(t, {
    working: true,
    machine: (entry) => studio([{ ...entry, state: 'idle' }]),
    save: (x) => new Promise((resolve) => { saved = () => resolve(answer({ success: true, data: { path: `/up/${x.name}` } })); }),
  });
  await attach(doc('a.mov'));
  const sending = submit('one');
  await settle();
  view.leave();
  saved();
  await sending;
  // Nobody tells a page that left whether a turn runs: Pi decides.
  assert.deepEqual(sent.at(-1), { type: 'prompt', streamingBehavior: 'steer', message: 'one\n\nAttached files:\n- /up/a.mov' });
});

test('a file removed while the message is on its way is not in it, and those left say they are being sent', async (t) => {
  const waiting = [];
  const { root, attach, submit, attached, sent } = await filesOf(t, {
    save: (x) => new Promise((resolve) => { waiting.push(() => resolve(answer({ success: true, data: { path: `/up/${x.name}` } }))); }),
  });
  await attach(doc('a.pdf'), doc('b.pdf'), doc('c.pdf'));
  const sending = submit('look');
  await settle();
  assert.deepEqual(attached(), ['a.pdfSending…', 'b.pdfSending…', 'c.pdfSending…']);
  await buttonNamed(root, 'Remove a.pdf').click();
  await buttonNamed(root, 'Remove b.pdf').click();
  waiting.shift()();
  await settle();
  waiting.shift()();
  await sending;
  await settle();
  assert.deepEqual(sent.map((x) => x.name || x.message), ['a.pdf', 'c.pdf', 'look\n\nAttached files:\n- /up/c.pdf']);
});

test('a file removed while it was being saved does not stop the message when that fails', async (t) => {
  let fail;
  const { root, attach, submit, sent, error } = await filesOf(t, { save: () => new Promise((resolve) => { fail = () => resolve(refusal('the disk is full')); }) });
  await attach(doc('a.pdf'));
  const sending = submit('look');
  await settle();
  await buttonNamed(root, 'Remove a.pdf').click();
  fail();
  await sending;
  await settle();
  assert.deepEqual(sent.at(-1), { type: 'prompt', message: 'look' });
  assert.equal(error(), '');
});

test('a message refused after leaving waits for the next visit with the files it had saved', async (t) => {
  let refuse;
  const { root, view, attach, submit } = await filesOf(t, { message: () => new Promise((resolve) => { refuse = () => resolve(refusal('no')); }) });
  await attach(doc('a.pdf'));
  const sending = submit('look');
  await settle();
  view.leave();
  refuse();
  await sending;
  await settle();
  const visit = app.conversation('m', 's1');
  const { value } = byTag(classed(root, 'composer')[0], 'TEXTAREA')[0];
  visit.leave();
  assert.equal(value, 'look\n\nAttached files:\n- /up/1/a.pdf');
});

test('files already saved wait with the text when a send fails after leaving, without one removed', async (t) => {
  let fail;
  const { root, view, attach, submit } = await filesOf(t, {
    save: (x) => (x.name === 'c.pdf' ? new Promise((resolve) => { fail = () => resolve(refusal('no')); }) : answer({ success: true, data: { path: `/up/${x.name}` } })),
  });
  await attach(doc('a.pdf'), doc('b.pdf'), doc('c.pdf'));
  const sending = submit('look');
  await settle();
  await buttonNamed(root, 'Remove a.pdf').click();
  view.leave();
  assert.equal(app.state.unsent.size, 0, 'on its way');
  fail();
  await sending;
  await settle();
  assert.deepEqual(app.state.unsent.get('m\ns1'), ['look\n\nAttached files:\n- /up/b.pdf']);
});

test('files saved for a message that was refused wait with its text when the screen is left later', async (t) => {
  const { root, view, attach, submit } = await filesOf(t, { message: () => refusal('no') });
  await attach(doc('a.pdf'));
  await submit('look');
  view.leave();
  const visit = app.conversation('m', 's1');
  const { value } = byTag(classed(root, 'composer')[0], 'TEXTAREA')[0];
  visit.leave();
  assert.equal(value, 'look\n\nAttached files:\n- /up/1/a.pdf');
});

test('a message left with nothing once its files are removed is not sent', async (t) => {
  let saved;
  const { root, attach, submit, sent } = await filesOf(t, { save: () => new Promise((resolve) => { saved = () => resolve(answer({ success: true, data: { path: '/up/a' } })); }) });
  await attach(doc('a.pdf'));
  const sending = submit('');
  await settle();
  await buttonNamed(root, 'Remove a.pdf').click();
  saved();
  await sending;
  await settle();
  assert.deepEqual(sent.map((x) => x.type), ['save_file']);
});

test('attaching more while a send fails keeps the reason it failed', async (t) => {
  let fail;
  const { attach, submit, error } = await filesOf(t, { save: () => new Promise((resolve) => { fail = () => resolve(refusal('the disk is full')); }) });
  await attach(doc('a.pdf'));
  const sending = submit('look');
  await settle();
  let read;
  globalThis.FileReader = class { readAsDataURL() { this.result = 'data:image/png;base64,AA=='; read = () => this.onload(); } };
  await attach({ name: 'p.png', type: 'image/png', size: 8 });
  fail();
  await sending;
  await settle();
  read();
  await settle();
  assert.equal(error(), 'the disk is full');
});

test('the files of a send that failed and those added meanwhile are not sent together past 15 MB', async (t) => {
  let fail;
  const { attach, submit, attached, error, sent } = await filesOf(t, { save: () => new Promise((resolve) => { fail = () => resolve(refusal('no')); }) });
  await attach(doc('a.mov', 10 * MB));
  const sending = submit('one');
  await settle();
  await attach(doc('b.mov', 10 * MB));
  fail();
  await sending;
  await settle();
  sent.length = 0;
  await submit();
  assert.deepEqual(sent, []);
  assert.match(error(), /b\.mov.*15 MB/);
  assert.equal(attached().length, 2);
});

test('a machine whose server is too old to take files says to update it', async (t) => {
  const { attach, submit, attached, error, field } = await filesOf(t, { save: () => answer({ type: 'response', success: false, error: 'Unknown command: save_file' }) });
  await attach(doc('a.pdf'));
  await submit('look');
  assert.match(error(), /Update .*server/);
  assert.doesNotMatch(error(), /Unknown command/);
  assert.deepEqual([field.value, attached()], ['look', ['a.pdf8 B']]);
});

test('a sent message shows its text and the names of its files, each with its whole path', async (t) => {
  const env = await filesOf(t);
  const { root, stream } = env;
  const note = '[Image: original 4000x3000, displayed at 2000x1500. Multiply coordinates by 2.00 to map to original image.]';
  const block = 'Attached files:\n- /up/s1/a b.pdf\n- C:\\up\\s1\\c.txt\n- src/main.rs';
  const shown = async (content) => {
    stream.fire('snapshot', { messages: [{ role: 'user', content }], state: { isStreaming: false }, questions: [] });
    await settle();
    const prompt = classed(root, 'prompt-body')[0];
    return [prompt.children[0].textContent, classed(prompt, 'sent-file').map(textOf)];
  };
  const names = ['a b.pdf', 'c.txt', 'main.rs'];
  assert.deepEqual(await shown(`look\n\n${block}`), ['look', names]);
  assert.deepEqual(await shown(block), ['', names]);
  assert.deepEqual(await shown([{ type: 'text', text: `look\n\n${block}\n${note}` }, pic()]), ['look', names]);
  // Only a block of its own, at the end, is one.
  for (const text of ['look\nAttached files:\n- a', 'Attached files:\n- a\n\nand then', 'Attached files:', `look\n${note}`]) {
    assert.deepEqual(await shown(text), [text, []]);
  }
  await shown(block);
  const second = classed(root, 'sent-file')[1];
  assert.equal(second.getAttribute('title'), 'C:\\up\\s1\\c.txt');
  await second.click();
  assert.match(textOf(sheetBodyOf(env)), /C:\\up\\s1\\c\.txt/);
});

test('a queued message of files alone is listed by their names', async (t) => {
  const { rows } = await queuedOf(t, { steering: ['Attached files:\n- /up/a.pdf\n- /up/b.pdf'] });
  assert.deepEqual(rows(), ['a.pdf, b.pdfEdit']);
});
