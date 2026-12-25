// Taking a "Needs you" back once it was answered elsewhere.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const SCOPE = 'https://box.example.test/prefix/';
const source = readFileSync(new URL('../sw.js', import.meta.url), 'utf8');

/// The worker, its notifications on screen in `shown` (one per tag, as the
/// browser keeps them) and how many it ever showed in `count`.
function worker({ windows = async () => [] } = {}) {
  const listeners = {};
  const shown = new Map();
  const phone = { shown, count: 0 };
  const showNotification = async (title, options) => {
    phone.count += 1;
    shown.set(options.tag, { title, ...options, close: () => shown.delete(options.tag) });
  };
  const getNotifications = async ({ tag }) => [...shown.values()].filter((n) => n.tag === tag);
  const self = {
    registration: { scope: SCOPE, showNotification, getNotifications },
    clients: { matchAll: windows },
    location: new URL('sw.js', SCOPE),
    addEventListener: (type, listener) => (listeners[type] = listener),
  };
  const fetch = async () => ({ ok: true, json: async () => ({}) });
  vm.runInNewContext(source, { self, URL, MessageChannel, setTimeout, fetch, console });
  const fire = async (type, event) => {
    let done;
    listeners[type]({ ...event, waitUntil: (work) => (done = work) });
    await done;
  };
  phone.push = (data) => fire('push', { data: { json: () => data } });
  phone.click = (action) => fire('notificationclick', { action, notification: [...shown.values()][0] });
  phone.bodies = () => [...shown.values()].map((n) => n.body);
  return phone;
}

const about = (state, body, asked, session = 's') => ({ title: 'Fix the build', body, state, asked, machine: 'm', session });
const waiting = about('waiting', 'Needs you · laptop', 7);
const answered = about('answered', 'Answered · laptop', 7);

test('a session answered elsewhere takes its "Needs you" back and shows nothing', async () => {
  const phone = worker();
  await phone.push(waiting);
  await phone.push(about('waiting', 'Needs you · mac', 8, 'other'));
  await phone.push(answered);
  assert.deepEqual(phone.bodies(), ['Needs you · mac'], 'only that session');
  assert.equal(phone.count, 2);
});

test('what replaced the "Needs you" stays', async () => {
  const phone = worker();
  await phone.push(waiting);
  await phone.push(about('idle', 'Finished · laptop'));
  await phone.push(answered);
  assert.deepEqual(phone.bodies(), ['Finished · laptop']);
});

test('a late answer leaves the alert of a newer question of that session', async () => {
  const phone = worker();
  await phone.push(waiting);
  await phone.push(about('waiting', 'Needs you · laptop', 9));
  await phone.push(answered);
  assert.deepEqual(phone.bodies(), ['Needs you · laptop']);
});

test('a question and its answer that arrive together leave nothing', async () => {
  // The phone was offline for both: the alert is still looking for an open
  // window when the answer comes.
  let found;
  const phone = worker({ windows: () => new Promise((resolve) => (found = resolve)) });
  const both = [phone.push(waiting), phone.push(answered)];
  await new Promise((resolve) => setTimeout(resolve, 20));
  found([]);
  await Promise.all(both);
  assert.deepEqual(phone.bodies(), []);
});

test('the outcome of Approve on the notification stays', async () => {
  const phone = worker();
  await phone.push({ ...waiting, confirm: true, question: 'q1' });
  await phone.click('approve');
  await phone.push(answered);
  assert.deepEqual(phone.bodies(), ['Approved']);
});
