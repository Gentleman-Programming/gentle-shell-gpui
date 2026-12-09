// Unit tests for the phone client's pure helpers: `node --test crates/server/web/tests`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  ago,
  diffRows,
  groupOf,
  joinPath,
  parentPath,
  profilesOf,
  renderItem,
  routeParts,
  testSummary,
  toolLine,
  toolResult,
  transcriptModel,
  typesText,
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
  constructor(tag) { super(); Object.assign(this, { tagName: tag.toUpperCase(), attrs: new Map(), childNodes: [], listeners: {}, className: '' }); }
  setAttribute(name, value) { this.attrs.set(name, String(value)); }
  getAttribute(name) { return this.attrs.has(name) ? this.attrs.get(name) : null; }
  removeAttribute(name) { this.attrs.delete(name); }
  hasAttribute(name) { return this.attrs.has(name); }
  get hidden() { return this.attrs.has('hidden'); }
  set hidden(on) { if (on) this.attrs.set('hidden', ''); else this.attrs.delete('hidden'); }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  click() { for (const fn of this.listeners.click || []) fn({ type: 'click', currentTarget: this }); }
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

test('the Profiles sheet names the machine whose profiles it shows when it is not the host', () => {
  const there = profilesOf({ id: 'ssh://me@bee', name: 'bee', host: false });
  assert.equal(there.title, 'Profiles on bee');
  assert.equal(there.using('openai'), 'Using \u201copenai\u201d in this session on bee.');
  assert.equal(there.failed('the session did not answer the request'), 'bee can\u2019t show its profiles here: the session did not answer the request');
  assert.match(there.empty, /No profiles on bee yet/);
  const here = profilesOf({ id: 'this', name: 'mac', host: true });
  assert.equal(here.title, 'Profiles');
  assert.equal(here.using('openai'), 'Using \u201copenai\u201d in this session.');
  assert.equal(here.failed('nope'), 'nope');
  assert.equal(profilesOf(null).title, 'Profiles');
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

test('typesText counts fields that raise a keyboard, not pickers or buttons', () => {
  assert.equal(typesText({ tagName: 'TEXTAREA' }), true);
  assert.equal(typesText({ tagName: 'INPUT', type: 'text' }), true);
  assert.equal(typesText({ tagName: 'INPUT', type: 'search' }), true);
  assert.equal(typesText({ tagName: 'DIV', isContentEditable: true }), true);
  assert.equal(typesText({ tagName: 'INPUT', type: 'file' }), false);
  assert.equal(typesText({ tagName: 'INPUT', type: 'checkbox' }), false);
  assert.equal(typesText({ tagName: 'BUTTON' }), false);
  assert.equal(typesText(null), false);
});
