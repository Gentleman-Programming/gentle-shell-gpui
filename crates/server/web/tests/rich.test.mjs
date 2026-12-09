import test from 'node:test';
import assert from 'node:assert/strict';

import { markdown, tableCells, safeUrl } from '../rich.js';
import { layered, mermaidDiagram, timelineRows, lineDiff, htmlDocument, snapshotOf, eventMessage, surface } from '../surfaces.js';
import { transcriptModel, renderItem, todoTasks, todoProgress, usageRows, profileList, unifiedRows, customLook } from '../app.js';

// Just enough of a DOM: elements (HTML and SVG), text, attributes, clicks.
class FakeNode {
  get textContent() { return this.data ?? this.childNodes.map((n) => n.textContent).join(''); }
  set textContent(value) { this.childNodes = value ? [new FakeText(value)] : []; }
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
  remove() {}
  focus() {}
  click() { for (const fn of this.listeners.click || []) fn({ type: 'click', currentTarget: this, preventDefault() {} }); }
  append(...nodes) { this.childNodes.push(...nodes.map((n) => (n instanceof FakeNode ? n : new FakeText(String(n))))); }
  replaceChildren(...nodes) { this.childNodes = []; this.append(...nodes); }
}
const all = (el) => [el, ...(el.childNodes || []).flatMap(all)];
const byTag = (el, tag) => all(el).filter((n) => n.tagName === tag);
const withDom = (t) => {
  globalThis.Node = FakeNode;
  globalThis.document = { createElement: (x) => new FakeElement(x), createElementNS: (_, x) => new FakeElement(x) };
  t.after(() => { delete globalThis.document; delete globalThis.Node; });
};
const md = (text) => {
  const root = new FakeElement('div');
  root.append(...markdown(text));
  return root;
};

test('a markdown table renders as a table, with its alignment and inline marks', (t) => {
  withDom(t);
  const root = md('| Del input | En el celular |\n|---|:--:|\n| Imágenes (📎 y pegar) | ✅ **lo sumo** |\n| Modelo \\| proveedor | ✅ |');
  const [table] = byTag(root, 'TABLE');
  assert.ok(table, 'a table');
  assert.deepEqual(byTag(table, 'TH').map((th) => th.textContent), ['Del input', 'En el celular']);
  const cells = byTag(table, 'TD');
  assert.deepEqual(cells.map((td) => td.textContent), ['Imágenes (📎 y pegar)', '✅ lo sumo', 'Modelo | proveedor', '✅']);
  assert.equal(cells[1].getAttribute('style'), 'text-align:center');
  assert.equal(byTag(cells[1], 'STRONG')[0].textContent, 'lo sumo');
  assert.ok(!root.textContent.includes('|---|'), 'no raw separator row');
});

test('lists nest by indent, number from their start, and show task boxes', (t) => {
  withDom(t);
  const root = md('No todo sale del mismo lado:\n- **Modelo** los maneja el agente.\n  - nested *one*\n  - nested two\n- Perfiles\n\n3. third\n4. fourth\n\n- [x] done task\n- [ ] open task');
  const lists = byTag(root, 'UL');
  assert.equal(lists[0].childNodes.length, 2, 'two top items');
  const nested = byTag(lists[0].childNodes[0], 'UL')[0];
  assert.deepEqual(nested.childNodes.map((li) => li.textContent), ['nested one', 'nested two']);
  assert.ok(!root.textContent.includes('- '), 'no literal dashes');
  const [ol] = byTag(root, 'OL');
  assert.equal(ol.getAttribute('start'), '3');
  const tasks = all(root).filter((n) => n.className?.startsWith?.('task'));
  assert.deepEqual(tasks.map((n) => n.className), ['task done', 'task']);
});

test('headings, quotes, rules and code blocks; links open only http(s) and mailto', (t) => {
  withDom(t);
  const root = md('## Plan\n> quoted **text**\n\n---\n```js\nconst a = 1;\n```\n[ok](https://example.com) [bad](javascript:alert(1)) and ~~gone~~ _it_');
  assert.equal(byTag(root, 'H4')[0].textContent, 'Plan');
  assert.equal(byTag(root, 'BLOCKQUOTE')[0].textContent, 'quoted text');
  assert.equal(byTag(root, 'HR').length, 1);
  assert.equal(byTag(root, 'CODE').at(-1).textContent, 'const a = 1;');
  const links = byTag(root, 'A');
  assert.deepEqual(links.map((a) => a.getAttribute('href')), ['https://example.com']);
  assert.equal(links[0].getAttribute('rel'), 'noopener noreferrer');
  assert.equal(byTag(root, 'DEL')[0].textContent, 'gone');
  assert.equal(byTag(root, 'EM')[0].textContent, 'it');
  assert.equal(safeUrl('javascript:alert(1)'), null);
  assert.deepEqual(tableCells('| a | b \\| c |'), ['a', 'b | c']);
});

test('a mermaid flowchart becomes a diagram spec', () => {
  const spec = mermaidDiagram('graph LR\n  A[Phone] -->|HTTPS| B(Host)\n  B --> C{Agent}\n  B -.-> D');
  assert.equal(spec.direction, 'LR');
  assert.deepEqual(spec.nodes.map((n) => [n.id, n.label]), [['A', 'Phone'], ['B', 'Host'], ['C', 'Agent'], ['D', 'D']]);
  assert.deepEqual(spec.edges.map((e) => [e.from, e.to, e.label, e.style]), [['A', 'B', 'HTTPS', 'sync'], ['B', 'C', '', 'sync'], ['B', 'D', '', 'async']]);
  assert.equal(mermaidDiagram('sequenceDiagram\nA->>B: hi'), null);
});

test('the layered layout ranks along the edges, survives cycles and keeps boxes apart', () => {
  const nodes = ['a', 'b', 'c', 'd'].map((id) => ({ id, w: 100, h: 40 }));
  const { width, height, back } = layered(nodes, [{ from: 'a', to: 'b' }, { from: 'a', to: 'c' }, { from: 'b', to: 'd' }, { from: 'c', to: 'd' }, { from: 'd', to: 'a' }], 'TB');
  const at = Object.fromEntries(nodes.map((n) => [n.id, n]));
  assert.ok(at.a.y < at.b.y && at.b.y < at.d.y, 'ranks go down');
  assert.equal(at.b.y, at.c.y, 'siblings share a rank');
  assert.ok(Math.abs(at.b.x - at.c.x) >= 100, 'siblings do not overlap');
  assert.ok(back.has('d\na'), 'the cycle is broken at its back edge');
  assert.ok(width >= 200 && height > 0);
});

test('timelines, line diffs and html pages', () => {
  const rows = timelineRows({ tasks: [{ id: 'a', label: 'Build', start: '2026-12-01', duration: 3, progress: 50 }, { id: 'b', label: 'Ship', start: '2026-12-05', milestone: true }, { id: 'c', label: 'bad' }] });
  assert.equal(rows.length, 2);
  assert.equal((rows[0].end - rows[0].start) / 86400000, 2);
  assert.equal(rows[0].progress, 0.5);
  assert.deepEqual(lineDiff('a\nb\nc', 'a\nB\nc').map((l) => `${l.kind}:${l.text}`), ['ctx:a', 'add:B', 'del:b', 'ctx:c']);
  const page = htmlDocument({ html: '<p>hi</p>', data: { x: '</script>' } });
  assert.match(page, /Content-Security-Policy" content="default-src 'none'/);
  assert.ok(!page.includes('</script>"'), 'data cannot close its script');
});

test('a surface edit goes back as a /gentle-ui:event message', () => {
  const snap = snapshotOf({ id: 'f1', version: 3, kind: 'form', title: 'Deploy', spec: { fields: [] } });
  assert.equal(snapshotOf({ id: '' }), null);
  const message = eventMessage(snap, [{ op: 'submit', values: { env: 'prod' } }], ['Submitted the form'], { values: { env: 'prod' }, submitted: true });
  assert.ok(message.startsWith('/gentle-ui:event {'));
  assert.deepEqual(JSON.parse(message.slice(message.indexOf(' ') + 1)), {
    id: 'f1', version: 3, changes: [{ op: 'submit', values: { env: 'prod' } }], summary: ['Submitted the form'], spec: { values: { env: 'prod' }, submitted: true },
  });
});

test('every surface kind draws without throwing', (t) => {
  withDom(t);
  globalThis.structuredClone ||= (v) => JSON.parse(JSON.stringify(v));
  const specs = {
    diagram: { nodes: [{ id: 'a', label: 'A', kind: 'database' }, { id: 'b', label: 'B', group: 'g' }], edges: [{ from: 'a', to: 'b', label: 'x' }], groups: [{ id: 'g', label: 'G' }] },
    state: { states: [{ id: 'i', kind: 'initial' }, { id: 's', label: 'S' }, { id: 'f', kind: 'final' }], transitions: [{ from: 'i', to: 's' }, { from: 's', to: 's', event: 'tick' }, { from: 's', to: 'f' }], current: 's' },
    sequence: { messages: [{ id: 'm1', from: 'a', to: 'b', label: 'hi' }, { from: 'b', to: 'a', kind: 'return' }], fragments: [{ kind: 'loop', from: 1, to: 2 }] },
    erd: { tables: [{ id: 'u', columns: [{ name: 'id', pk: true }, { name: 'org', fk: 'o.id' }] }, { id: 'o', columns: [{ name: 'id', pk: true }] }] },
    timeline: { tasks: [{ id: 'a', label: 'A', start: '2026-01-01', end: '2026-01-03' }] },
    table: { columns: [{ key: 'n', type: 'number' }, { key: 's', type: 'status' }], rows: [{ id: 'r', cells: { n: 2, s: 'done' } }], sort: { column: 'n' } },
    chart: { type: 'bar', labels: ['a', 'b'], series: [{ name: 's', values: [1, 2] }] },
    checklist: { items: [{ id: 'a', label: 'A', done: true, items: [{ id: 'b', label: 'B' }] }] },
    kanban: { columns: [{ id: 'todo', label: 'To do' }, { id: 'done', label: 'Done' }], cards: [{ id: 'c', title: 'C', column: 'todo' }] },
    form: { fields: [{ id: 'env', type: 'select', label: 'Env', options: ['dev', 'prod'] }, { id: 'n', type: 'number', label: 'N' }] },
    review: { files: [{ path: 'a.rs', hunks: [{ id: 'h', lines: ['+new', '-old', ' same'] }] }, { path: 'b.rs', before: 'x', after: 'y' }] },
    html: { html: '<b>hi</b>' },
  };
  for (const [kind, spec] of Object.entries(specs)) {
    const card = surface({ id: kind, version: 1, kind, title: kind, spec }, { send: async () => {}, expand() {} });
    assert.equal(card.tagName, 'FIGURE', kind);
    assert.ok(!card.textContent.includes('could not be drawn'), `${kind} drew`);
  }
  for (const type of ['line', 'area', 'pie', 'donut', 'scatter']) {
    surface({ id: type, version: 1, kind: 'chart', spec: { type, labels: ['a'], series: [{ name: 's', values: [3], points: [[1, 2]] }] } });
  }
});

test('the transcript draws a surface once, at its first call, with its latest version', (t) => {
  withDom(t);
  const { c, loadSnapshot, applyRecord } = transcriptModel();
  const call = (id, action, version, title) => ({ role: 'assistant', content: [{ type: 'toolCall', id, name: 'gentle_ui', arguments: { action, id: 'd1' } }] });
  const result = (id, version, title) => ({ role: 'toolResult', toolCallId: id, content: [{ type: 'text', text: 'ok' }], details: { id: 'd1', version, kind: 'diagram', title, spec: { nodes: [{ id: 'a', label: title }] } } });
  loadSnapshot({ messages: [call('t1', 'show'), result('t1', 1, 'First')], state: {} });
  const owner = c.tools.get('t1');
  assert.equal(owner.surface, 'd1');
  applyRecord({ type: 'tool_execution_start', toolCallId: 't2', toolName: 'gentle_ui', args: { action: 'update', id: 'd1' } });
  c.dirty.clear();
  applyRecord({ type: 'tool_execution_end', toolCallId: 't2', result: { content: [], details: result('t2', 2, 'Second').details } });
  assert.ok(c.dirty.has(owner), 'the first call redraws');
  const ctx = { surfaces: c.surfaces };
  assert.match(renderItem(owner, new Set(), ctx).textContent, /Second/);
  const update = renderItem(c.tools.get('t2'), new Set(), ctx);
  assert.equal(byTag(update, 'BUTTON')[0].getAttribute('aria-expanded'), 'false', 'the update is a quiet line');
  assert.match(update.textContent, /Diagram.*Second.*Updated/);
});

test('the plan follows the latest todo call, and says where it is', () => {
  const { c, loadSnapshot, applyRecord } = transcriptModel();
  const tasks = [{ title: 'Read', status: 'done' }, { title: 'Write', status: 'in_progress', note: 'parser' }, { title: 'Drop', status: 'dropped' }, { title: 'Ship', status: 'odd' }];
  loadSnapshot({ messages: [], state: {} });
  applyRecord({ type: 'tool_execution_start', toolCallId: 'p', toolName: 'todo', args: { action: 'write' } });
  applyRecord({ type: 'tool_execution_end', toolCallId: 'p', result: { content: [], details: { gentleTodo: { tasks } } } });
  assert.deepEqual(c.todo.map((x) => x.status), ['done', 'in_progress', 'dropped', 'pending']);
  const progress = todoProgress(c.todo);
  assert.deepEqual([progress.done, progress.total, progress.current.title], [1, 3, 'Write']);
  assert.equal(todoTasks({ name: 'bash', details: {} }), null);
});

test('subscription usage and profiles read from the extension', () => {
  const rows = usageRows({ providers: [{ provider: 'anthropic', plan: 'max', status: 'ok', limits: [{ name: 'Weekly', limitReached: false, windows: [{ label: '7 days', usedPercent: 42.4, windowSeconds: 604800, resetAt: Date.now() / 1000 + 3 * 86400 + 60 }] }] }] });
  assert.equal(rows[0].limits[0].windows[0].percent, 42.4);
  assert.match(rows[0].limits[0].windows[0].reset, /^resets in 3d 0h$/);
  // As a Gentle Shell extension answers `get_config` of the profiles.
  const list = profileList({ store: 'profiles', scope: 'user', readOnly: false, status: 'ok', revision: 'r1', value: { kind: 'gentle-pi.agent_model_profiles', version: 1, active: 'openai', profiles: {
    openai: { orchestrator: { model: 'openai-codex/gpt-6.2-astra', thinking: 'high' }, 'gentle-ai-worker': { model: 'openai-codex/gpt-6.2-sol', thinking: 'high' } },
    claude: { 'gentle-ai-worker': { model: 'anthropic/claude-opus-5-5' } },
  } } });
  assert.deepEqual(list.names, ['claude', 'openai']);
  assert.equal(list.active, 'openai');
  assert.equal(list.summary('openai'), 'openai-codex/gpt-6.2-astra · high · 2 agents');
  assert.equal(list.summary('claude'), 'keeps the session’s model · 1 agent');
});

test('a unified diff drops only the header before its first hunk', () => {
  const rows = unifiedRows('diff --git a/q.sql b/q.sql\n--- a/q.sql\n+++ b/q.sql\n@@ -1,2 +1,2 @@\n--- old comment\n+++ new\n same\n');
  assert.deepEqual(rows.map((r) => `${r.kind}:${r.text}`), ['gap:@@ -1,2 +1,2 @@', 'del:-- old comment', 'add:++ new', 'ctx:same']);
});

test('a form sends its defaults, and a failed checklist tick can be tried again', async (t) => {
  withDom(t);
  globalThis.structuredClone ||= (v) => JSON.parse(JSON.stringify(v));
  const sent = [];
  const form = surface({ id: 'f', version: 1, kind: 'form', spec: { fields: [{ id: 'env', type: 'text', label: 'Env', required: true, default: 'prod' }] } }, { send: async (...args) => { sent.push(args); } });
  const [el] = byTag(form, 'FORM');
  for (const fn of el.listeners.submit) await fn({ preventDefault() {} });
  assert.deepEqual(sent[0][0], [{ op: 'submit', values: { env: 'prod' } }]);

  const list = surface({ id: 'c', version: 1, kind: 'checklist', spec: { items: [{ id: 'a', label: 'A' }] } }, { send: async () => { throw new Error('offline'); } });
  const box = byTag(list, 'BUTTON').find((b) => b.getAttribute('role') === 'checkbox');
  for (const fn of box.listeners.click) await fn({ currentTarget: box });
  assert.equal(box.disabled, false, 'given back');
  assert.match(list.textContent, /Not sent: offline/);
});

test('an extension message folds to one line, as the desktop shows it, and opens on tap', (t) => {
  withDom(t);
  const { c, loadSnapshot } = transcriptModel();
  const text = 'Background job job-3 ("install origin/main") exited with code 0 after 10s.\nCommand: set -e; node -e \'p.version.replace(/-.*/,"")+"-main."\'';
  loadSnapshot({ messages: [{ role: 'custom', customType: 'gentle-jobs.notice', content: text, details: { gentleJobs: { label: 'install origin/main', status: 'exited', exitCode: 0 } } }], state: {} });
  const [item] = c.items;
  assert.equal(item.id, 'custom-0');
  const expanded = new Set();
  const row = renderItem(item, expanded);
  const [button] = byTag(row, 'BUTTON');
  assert.equal(button.getAttribute('aria-expanded'), 'false');
  assert.match(button.textContent, /install origin\/main.*Background job job-3.*Exit code 0/);
  assert.equal(byTag(row, 'EM').length, 0, 'a command is never read as markdown');
  button.click();
  assert.equal(byTag(row, 'PRE')[0].textContent, text);
  assert.deepEqual(customLook('gentle-agents.result', { gentleAgents: { agent: 'gentle-ai-worker', status: 'failed' } }), { title: 'gentle-ai-worker', badge: 'failed', tone: 'bad', body: 'markdown' });
});

test('message and tool images show as thumbnails; a tap opens one full size', (t) => {
  withDom(t);
  const app = new FakeElement('div');
  Object.assign(globalThis.document, { querySelector: () => app, addEventListener() {}, removeEventListener() {}, activeElement: null });
  const png = { mimeType: 'image/png', data: 'iVBORw0KGgo=' };
  const prompt = renderItem({ kind: 'user', text: 'look', images: [png] });
  assert.match(prompt.textContent, /look/);
  const [thumb] = byTag(prompt, 'IMG');
  assert.equal(thumb.getAttribute('src'), 'data:image/png;base64,iVBORw0KGgo=');
  assert.equal(thumb.getAttribute('alt'), 'Image 1');

  const tool = { kind: 'tool', id: 'r1', name: 'read', args: { path: 'shot.png' }, status: 'done', output: 'Read image file [image/png]', details: null, images: [png, { mimeType: 'image/jpeg', data: 'AAAA' }] };
  const row = renderItem(tool, new Set());
  const imgs = byTag(row, 'IMG');
  assert.deepEqual(imgs.map((i) => i.getAttribute('src')), ['data:image/png;base64,iVBORw0KGgo=', 'data:image/jpeg;base64,AAAA'], 'shown while the call is collapsed');
  const open = byTag(row, 'BUTTON').find((b) => b.getAttribute('aria-label') === 'Open image 2');
  open.click();
  const sheet = byTag(app, 'SECTION')[0];
  assert.equal(sheet.getAttribute('aria-label'), 'Image 2');
  assert.equal(byTag(sheet, 'IMG')[0].getAttribute('src'), 'data:image/jpeg;base64,AAAA');

  assert.equal(byTag(renderItem({ kind: 'user', text: 'plain' }), 'IMG').length, 0);
});
