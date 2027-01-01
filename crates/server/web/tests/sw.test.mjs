// The offline shell worker: `node --test crates/server/web/tests/sw.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const src = readFileSync(new URL('../sw.js', import.meta.url), 'utf8');
const SCOPE = 'https://box.test/secret/';

function worker(t, { reply = () => 'net', fail = false } = {}) {
  const stores = new Map();
  const calls = [];
  const handlers = {};
  let network = reply;
  let offline = fail;
  async function fetchNow(request) {
    calls.push(request.url);
    if (offline) throw new Error('offline');
    const answer = network(request);
    const text = typeof answer?.then === 'function' ? await answer : answer;
    return new Response(text, { status: 200 });
  }
  const caches = {
    async open(name) {
      if (!stores.has(name)) stores.set(name, new Map());
      const store = stores.get(name);
      return {
        async addAll(requests) {
          for (const request of requests) store.set(request.url, (await fetchNow(request)).clone());
        },
        async put(key, response) {
          store.set(key, response);
        },
      };
    },
    async keys() {
      return [...stores.keys()];
    },
    async delete(name) {
      stores.delete(name);
    },
    async match(key) {
      for (const store of stores.values()) if (store.has(key)) return store.get(key).clone();
      return undefined;
    },
  };
  const self = {
    location: { href: `${SCOPE}sw.js` },
    addEventListener(name, fn) {
      (handlers[name] ||= []).push(fn);
    },
    skipWaiting: async () => {},
    clients: { claim: async () => {} },
  };
  new Function('self', 'caches', 'fetch', src)(self, caches, fetchNow);
  async function fire(name, extra = {}) {
    const waits = [];
    let response;
    const event = { ...extra, waitUntil: (p) => waits.push(p), respondWith: (p) => (response = p) };
    for (const fn of handlers[name] || []) fn(event);
    return { response, waits };
  }
  return {
    stores,
    calls,
    fire,
    setNetwork(fn) {
      network = fn;
      offline = false;
    },
    setOffline() {
      offline = true;
    },
    cacheNames: () => [...stores.keys()],
    stored(url) {
      for (const store of stores.values()) if (store.has(url)) return store.get(url);
      return undefined;
    },
  };
}

const app = { method: 'GET', url: `${SCOPE}app.js` };

test('a shell file answers from cache at once and refreshes in the background', async (t) => {
  const w = worker(t);
  const installed = await w.fire('install', {});
  await Promise.all(installed.waits);
  assert.equal(await w.stored(`${SCOPE}app.js`).clone().text(), 'net');
  let release;
  const pending = new Promise((resolve) => (release = resolve));
  w.setNetwork(() => pending);
  const fetched = await w.fire('fetch', { request: app });
  const stale = await fetched.response;
  assert.equal(await stale.text(), 'net');
  release('fresh');
  await Promise.all(fetched.waits);
  w.setOffline();
  const again = await w.fire('fetch', { request: app });
  assert.equal(await (await again.response).text(), 'fresh');
  await Promise.all(again.waits);
});

test('a shell file with no cache answers an error offline and the cached copy still answers', async (t) => {
  const empty = worker(t, { fail: true });
  const fetched = await empty.fire('fetch', { request: app });
  const response = await fetched.response;
  assert.equal(response.ok, false);
  assert.equal(response.type, 'error');
  await Promise.all(fetched.waits);

  const cached = worker(t);
  const installed = await cached.fire('install', {});
  await Promise.all(installed.waits);
  cached.setOffline();
  const offline = await cached.fire('fetch', { request: app });
  assert.equal(await (await offline.response).text(), 'net');
  await Promise.all(offline.waits);
});

test('api paths are never intercepted or cached', async (t) => {
  const w = worker(t);
  for (const path of ['api/events', 'api/session', 'api/command', 'api/machine-themes']) {
    const fetched = await w.fire('fetch', { request: { method: 'GET', url: `${SCOPE}${path}` } });
    assert.equal(fetched.response, undefined, path);
  }
  assert.deepEqual(w.calls, []);
  const installed = await w.fire('install', {});
  await Promise.all(installed.waits);
  const keys = w.cacheNames().flatMap((name) => [...w.stores.get(name).keys()]);
  assert.ok(keys.length > 0);
  assert.ok(keys.every((key) => !key.includes('/api/')), keys.join('\n'));
});

test('only shell files are answered by the worker', async (t) => {
  const w = worker(t);
  for (const request of [
    { method: 'GET', url: `${SCOPE}other.html` },
    { method: 'GET', url: 'https://other.test/secret/app.js' },
    { method: 'POST', url: `${SCOPE}app.js` },
  ]) {
    const fetched = await w.fire('fetch', { request });
    assert.equal(fetched.response, undefined, request.url);
  }
  assert.deepEqual(w.calls, []);
});

test('a new cache version replaces the previous shell cache', async (t) => {
  const w = worker(t, { fail: true });
  w.stores.set(
    'gentle-shell-shell-v20',
    new Map([[`${SCOPE}app.js`, new Response('old')]]),
  );
  const activated = await w.fire('activate', {});
  await Promise.all(activated.waits);
  const fetched = await w.fire('fetch', { request: app });
  const response = await fetched.response;
  assert.equal(response.ok, false);
  await Promise.all(fetched.waits);
});
