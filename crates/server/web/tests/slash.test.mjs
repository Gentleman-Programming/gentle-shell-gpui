// The phone's slash rules: `node --test crates/server/web/tests/slash.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  commandGroup,
  commandHighlight,
  commandItems,
  commandScore,
  commandSearch,
  slashToken,
} from '../app.js';

const RAW = [
  { name: 'gentle:jobs', description: 'Show background jobs', source: 'extension' },
  { name: 'gentle:agents', description: "Show this session's active subagents", source: 'extension' },
  { name: 'gentle:profiles', description: 'List profiles', source: 'extension' },
  { name: 'other:tool', description: 'Other extension tool', source: 'extension' },
  { name: 'skill:agents-sdk', description: 'Build agent SDK apps', source: 'skill' },
  { name: 'skill:gentle-ai', description: 'Gentle AI discipline', source: 'skill' },
  { name: 'skill:jobs-helper', description: 'Helper for jobs', source: 'skill' },
  { name: 'skill:skill-creator', description: 'Write a skill', source: 'skill' },
  { name: 'skill-creation', description: 'Create a skill', source: 'prompt' },
  { name: 'xagents', description: 'Loose match sample', source: 'skill' },
];
const ITEMS = commandItems(RAW);

test('commandGroup maps sources to Gentle, Extensions, Skills and Prompts', () => {
  assert.equal(commandGroup({ name: 'gentle:jobs', source: 'extension' }), 'Gentle');
  assert.equal(commandGroup({ name: 'gentle_mode', source: 'extension' }), 'Gentle');
  assert.equal(commandGroup({ name: 'reload', source: 'builtin' }), 'Gentle');
  assert.equal(commandGroup({ name: 'other:tool', source: 'extension' }), 'Extensions');
  assert.equal(commandGroup({ name: 'skill:agents-sdk', source: 'skill' }), 'Skills');
  assert.equal(commandGroup({ name: 'skill-creation', source: 'prompt' }), 'Prompts');
  assert.equal(commandGroup({ name: 'unknown', source: 'something' }), 'Extensions');
  assert.equal(commandGroup({ name: 'missing-source' }), 'Extensions');
});

test('commandItems drops invalid entries, strips skill: from labels and inserts the full name', () => {
  const items = commandItems([
    { name: 'skill:agents-sdk', description: 'Build agent SDK apps', source: 'skill' },
    { name: 'gentle:jobs', source: 'extension' },
    { name: 42, source: 'extension' },
    null,
    { source: 'skill' },
  ]);
  assert.deepEqual(items.map((item) => item.label), ['agents-sdk', 'gentle:jobs']);
  assert.deepEqual(items.map((item) => item.insert), ['/skill:agents-sdk ', '/gentle:jobs ']);
  assert.deepEqual(items.map((item) => item.group), ['Skills', 'Gentle']);
  assert.deepEqual(items.map((item) => item.desc), ['Build agent SDK apps', '']);
  assert.equal(items[0].lower, 'agents-sdk');
  assert.deepEqual(commandItems(null), []);
});

test('commandScore ranks prefix, segment prefix, substring and subsequence in order', () => {
  const item = (name) => commandItems([{ name, source: 'skill' }])[0];
  assert.equal(commandScore(item('gentle:jobs'), ''), 0);
  assert.equal(commandScore(item('gentle:jobs'), 'GEN'), 0);
  assert.equal(commandScore(item('gentle:jobs'), 'jobs'), 1);
  assert.equal(commandScore(item('gentle:jobs'), 'ent'), 2);
  assert.equal(commandScore(item('gentle:jobs'), 'gj'), 3);
  assert.equal(commandScore(item('gentle:jobs'), 'zzz'), -1);
  assert.equal(commandScore(item('agent-sdk'), 'sdk'), 1);
  assert.equal(commandScore(item('agent.sdk'), 'sdk'), 1);
  assert.equal(commandScore(item('agent_sdk'), 'sdk'), 1);
});

test('commandScore finds a skill by the full name it inserts when its short label does not match', () => {
  const item = (name) => commandItems([{ name, source: 'skill' }])[0];
  assert.equal(item('skill:agents-sdk').label, 'agents-sdk');
  assert.equal(item('skill:agents-sdk').insert, '/skill:agents-sdk ');
  assert.equal(commandScore(item('skill:agents-sdk'), 'skill:agents'), 0);
  assert.equal(commandScore(item('skill:agents-sdk'), 'SKILL:AGENTS-SDK'), 0);
  assert.equal(commandScore(item('skill:agents-sdk'), 'agents'), 0, 'the short label still leads');
  assert.equal(commandScore(item('skill:agents-sdk'), 'zzz'), -1);
  const other = commandItems([{ name: 'other:tool', source: 'extension' }])[0];
  assert.equal(commandScore(other, 'skill:'), -1, 'an item without the prefix never matches it');
  const byName = commandSearch(ITEMS, 'skill:job', { expanded: new Set() });
  assert.deepEqual(byName.rows.map((row) => row.label), ['jobs-helper']);
  assert.equal(byName.rows[0].insert, '/skill:jobs-helper ');
  const allSkills = commandSearch(ITEMS, 'skill:', { expanded: new Set() });
  assert.deepEqual(allSkills.rows.map((row) => row.label), ['agents-sdk', 'gentle-ai', 'jobs-helper', 'skill-creator']);
  const agents = commandSearch(ITEMS, 'agents', { expanded: new Set() });
  assert.deepEqual(agents.rows.map((row) => row.label), ['agents-sdk', 'gentle:agents']);
});

test('commandSearch counts, tabs and groups for an empty query', () => {
  const view = commandSearch(ITEMS, '', { expanded: new Set() });
  assert.deepEqual(view.counts, { all: 10, Gentle: 3, Extensions: 1, Skills: 5, Prompts: 1 });
  assert.deepEqual(view.tabs, [
    { id: 'all', count: 10 },
    { id: 'Gentle', count: 3 },
    { id: 'Extensions', count: 1 },
    { id: 'Skills', count: 5 },
    { id: 'Prompts', count: 1 },
  ]);
  assert.equal(view.filter, 'all');
  assert.deepEqual(view.order, ['Gentle', 'Extensions', 'Skills', 'Prompts']);
  assert.deepEqual(view.sections.map((section) => section.group), ['Gentle', 'Extensions', 'Skills', 'Prompts']);
  assert.deepEqual(view.sections[0].shown.map((item) => item.label), [
    'gentle:agents',
    'gentle:jobs',
    'gentle:profiles',
  ]);
  assert.equal(view.matches, 10);
  assert.equal(view.empty, false);
});

test('commandSearch keeps only the best match tier and orders the winning group first', () => {
  const jobs = commandSearch(ITEMS, 'job', { expanded: new Set() });
  assert.deepEqual(jobs.counts, { all: 2, Gentle: 1, Extensions: 0, Skills: 1, Prompts: 0 });
  assert.deepEqual(jobs.tabs, [
    { id: 'all', count: 2 },
    { id: 'Gentle', count: 1 },
    { id: 'Skills', count: 1 },
  ]);
  assert.deepEqual(jobs.order, ['Skills', 'Gentle']);
  assert.deepEqual(jobs.rows.map((item) => item.label), ['jobs-helper', 'gentle:jobs']);

  const agents = commandSearch(ITEMS, 'agents', { expanded: new Set() });
  assert.deepEqual(agents.rows.map((item) => item.label), ['agents-sdk', 'gentle:agents']);

  const sk = commandSearch(ITEMS, 'sk', { expanded: new Set() });
  assert.deepEqual(sk.counts, { all: 2, Gentle: 0, Extensions: 0, Skills: 1, Prompts: 1 });
  assert.deepEqual(sk.tabs, [
    { id: 'all', count: 2 },
    { id: 'Skills', count: 1 },
    { id: 'Prompts', count: 1 },
  ]);
  assert.deepEqual(sk.order, ['Skills', 'Prompts']);
  assert.deepEqual(sk.rows.map((item) => item.label), ['skill-creator', 'skill-creation']);
});

test('commandSearch filters by tab, falls back to all and hides empty tabs', () => {
  const skills = commandSearch(ITEMS, '', { filter: 'Skills', expanded: new Set() });
  assert.equal(skills.filter, 'Skills');
  assert.deepEqual(skills.sections.map((section) => section.group), ['Skills']);
  assert.deepEqual(skills.rows.map((item) => item.label), [
    'agents-sdk',
    'gentle-ai',
    'jobs-helper',
    'skill-creator',
    'xagents',
  ]);

  const none = commandSearch(ITEMS, 'zzz', { filter: 'Skills', expanded: new Set() });
  assert.equal(none.filter, 'all');
  assert.deepEqual(none.counts, { all: 0, Gentle: 0, Extensions: 0, Skills: 0, Prompts: 0 });
  assert.deepEqual(none.tabs, [{ id: 'all', count: 0 }]);
  assert.deepEqual(none.sections, []);
  assert.equal(none.matches, 0);
  assert.equal(none.empty, true);
});

test('commandSearch caps each section until Show all and keeps the full count', () => {
  const capped = commandSearch(ITEMS, '', { filter: 'Gentle', expanded: new Set(), cap: 2 });
  assert.deepEqual(capped.sections[0].shown.map((item) => item.label), ['gentle:agents', 'gentle:jobs']);
  assert.deepEqual(capped.sections[0].items.map((item) => item.label), [
    'gentle:agents',
    'gentle:jobs',
    'gentle:profiles',
  ]);
  assert.equal(capped.sections[0].more, 1);
  assert.deepEqual(capped.rows.map((item) => item.label), ['gentle:agents', 'gentle:jobs']);

  const open = commandSearch(ITEMS, '', { filter: 'Gentle', expanded: new Set(['Gentle']), cap: 2 });
  assert.deepEqual(open.rows.map((item) => item.label), ['gentle:agents', 'gentle:jobs', 'gentle:profiles']);
  assert.equal(open.sections[0].more, 0);
});

test('commandHighlight marks substring and subsequence matches', () => {
  assert.deepEqual(commandHighlight('gentle:jobs', ''), [{ text: 'gentle:jobs', match: false }]);
  assert.deepEqual(commandHighlight('gentle:jobs', 'gentle'), [
    { text: 'gentle', match: true },
    { text: ':jobs', match: false },
  ]);
  assert.deepEqual(commandHighlight('gentle:jobs', 'AGE'), [{ text: 'gentle:jobs', match: false }]);
  assert.deepEqual(commandHighlight('gentle:jobs', 'gj'), [
    { text: 'g', match: true },
    { text: 'entle:', match: false },
    { text: 'j', match: true },
    { text: 'obs', match: false },
  ]);
  assert.deepEqual(commandHighlight('gentle:agents', 'age'), [
    { text: 'gentle:', match: false },
    { text: 'age', match: true },
    { text: 'nts', match: false },
  ]);
});

test('slashToken finds the slash query under the caret', () => {
  assert.deepEqual(slashToken('/', 1), { q: '', start: 0, end: 1 });
  assert.deepEqual(slashToken('/sk', 3), { q: 'sk', start: 0, end: 3 });
  assert.deepEqual(slashToken('hi /gentle:jo', 13), { q: 'gentle:jo', start: 3, end: 13 });
  assert.deepEqual(slashToken('one /sk and /ge', 16), { q: 'ge', start: 12, end: 15 });
  assert.deepEqual(slashToken('email a/b', 9), null);
  assert.deepEqual(slashToken('/sk trailing', 3), { q: 'sk', start: 0, end: 3 });
  assert.deepEqual(slashToken('/jo', 2), { q: 'jo', start: 0, end: 3 }, 'the token under the caret is whole');
  assert.deepEqual(slashToken('one /jo and', 6), { q: 'jo', start: 4, end: 7 }, 'including what follows the caret');
  assert.equal(slashToken('plain text'), null);
  assert.equal(slashToken(''), null);
});
