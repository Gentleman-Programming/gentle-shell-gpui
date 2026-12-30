// The service worker's notifications in the phone's language:
// `node --test crates/server/web/tests/*.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

import { LANGUAGE_CACHE, rememberForWorker } from '../app.js';

// The key the page and the worker share inside LANGUAGE_CACHE.
const LANGUAGE_KEY = 'language';

const SOURCE = readFileSync(new URL('../sw.js', import.meta.url), 'utf8');
const SCOPE = 'https://phone.example.test/prefix/';

// The worker with a phone around it: `remembered` is the language the page
// left for it, `languages` what the phone prefers, `answer` the host's reply
// to Approve or Deny (an Error when it can't be reached), `stuck` a cache that
// never answers.
function worker({ remembered, languages = ['en-US'], answer = { ok: true, body: {} }, stuck = false } = {}) {
  const handlers = {};
  const shown = [];
  const sent = [];
  const stored = new Map();
  if (remembered) stored.set(`${LANGUAGE_CACHE}\n${new URL(LANGUAGE_KEY, SCOPE).href}`, remembered);
  const caches = {
    open: async (name) => stuck ? new Promise(() => {}) : ({
      match: async (key) => {
        const text = stored.get(`${name}\n${new URL(key, SCOPE).href}`);
        return text === undefined ? undefined : { text: async () => text };
      },
    }),
    keys: async () => [],
    delete: async () => true,
    match: async () => undefined,
  };
  const self = {
    location: { href: `${SCOPE}sw.js` },
    navigator: { languages },
    addEventListener: (type, handler) => { handlers[type] = handler; },
    registration: { showNotification: async (title, options) => { shown.push({ title, ...options }); } },
    clients: { matchAll: async () => [], claim: async () => {}, openWindow: async () => {} },
    skipWaiting: async () => {},
  };
  const fetch = async (_url, options) => {
    sent.push(JSON.parse(options.body));
    if (answer instanceof Error) throw answer;
    return { ok: answer.ok, status: answer.status || 200, json: async () => answer.body };
  };
  vm.runInNewContext(SOURCE, { self, caches, fetch, URL, Request: class {}, Response: class {}, setTimeout, clearTimeout });
  const fire = async (type, event) => {
    let done;
    handlers[type]({ ...event, waitUntil: (promise) => { done = promise; } });
    await done;
  };
  return {
    shown,
    sent,
    push: (data) => fire('push', { data: { json: () => data, text: () => JSON.stringify(data) } }),
    click: (action, data) => fire('notificationclick', { action, notification: { data, close() {} } }),
  };
}

// A notification's buttons, as arrays of this realm (the worker runs in its own).
const titles = (notification) => Array.from(notification.actions, (a) => `${a.action} ${a.title}`);

const waiting = { title: 'gentle-pi', body: 'Needs you · mac', state: 'waiting', machine: 'm', session: 's', confirm: true, question: 'q1' };

test('a notification reads in the language the page left for the worker', async () => {
  const sw = worker({ remembered: 'es' });
  await sw.push(waiting);
  assert.equal(sw.shown[0].title, 'gentle-pi');
  assert.equal(sw.shown[0].body, 'Te necesita · mac');
  assert.deepEqual(titles(sw.shown[0]), ['approve Aprobar', 'deny Denegar']);
  await sw.push({ ...waiting, body: 'Stopped with an error · mac', state: 'error', confirm: false });
  assert.equal(sw.shown[1].body, 'Se detuvo con un error · mac');
  assert.deepEqual(titles(sw.shown[1]), []);
  await sw.push({ ...waiting, body: 'Finished · mac', state: 'idle', confirm: false });
  assert.equal(sw.shown[2].body, 'Terminó · mac');
  // The test the host sends from Settings.
  await sw.push({ title: 'Gentle Shell', body: 'Notifications work on this phone.', state: 'test' });
  assert.equal(sw.shown[3].body, 'Las notificaciones funcionan en este teléfono.');
});

test('with nothing remembered the worker follows the phone, and English is the fallback', async () => {
  const spanish = worker({ languages: ['es-MX', 'en'] });
  await spanish.push(waiting);
  assert.equal(spanish.shown[0].body, 'Te necesita · mac');
  const french = worker({ languages: ['fr-FR'] });
  await french.push(waiting);
  assert.equal(french.shown[0].body, 'Needs you · mac');
  assert.deepEqual(titles(french.shown[0]), ['approve Approve', 'deny Deny']);
  // A remembered language beats the phone's.
  const chosen = worker({ remembered: 'en', languages: ['es-MX'] });
  await chosen.push(waiting);
  assert.equal(chosen.shown[0].body, 'Needs you · mac');
});

test('a body in words the worker does not know is shown as received', async () => {
  const sw = worker({ remembered: 'es' });
  await sw.push({ ...waiting, body: 'Paused by its owner · mac' });
  assert.equal(sw.shown[0].body, 'Paused by its owner · mac');
  await sw.push({ title: 'Gentle Shell', body: 'A test from the host' });
  assert.equal(sw.shown[1].body, 'A test from the host');
});

test('Approve and Deny say what happened in the same language', async () => {
  const approved = worker({ remembered: 'es' });
  await approved.click('approve', waiting);
  assert.equal(approved.shown[0].body, 'Aprobado');
  const denied = worker({ remembered: 'es' });
  await denied.click('deny', waiting);
  assert.equal(denied.shown[0].body, 'Denegado');
  const offline = worker({ remembered: 'es', answer: new Error('offline') });
  await offline.click('approve', waiting);
  assert.equal(offline.shown[0].body, 'Sin responder: no se pudo conectar con el anfitrión. Ábrela para responder.');
  const refused = worker({ remembered: 'es', answer: { ok: false, status: 403, body: { error: 'that question was answered' } } });
  await refused.click('approve', waiting);
  assert.equal(refused.shown[0].body, 'Sin responder: that question was answered. Ábrela para responder.');
  // `$&` and the like in the host's words are no replacement patterns.
  const odd = worker({ remembered: 'es', answer: { ok: false, status: 502, body: { error: "cost $& or $' more" } } });
  await odd.click('approve', waiting);
  assert.equal(odd.shown[0].body, "Sin responder: cost $& or $' more. Ábrela para responder.");
  // What the host says of a notification that came too late (`hub.rs` `approve`).
  const late = worker({ remembered: 'es', answer: { ok: false, status: 409, body: { error: 'that question was answered or replaced; open the session' } } });
  await late.click('approve', waiting);
  assert.equal(late.shown[0].body, 'Sin responder: esa pregunta ya se respondió o se reemplazó. Ábrela para responder.');
  // And of a machine out of reach (`hub.rs`), whatever its name.
  const away = worker({ remembered: 'es', answer: { ok: false, status: 502, body: { error: 'mac $& is not reachable' } } });
  await away.click('approve', waiting);
  assert.equal(away.shown[0].body, 'Sin responder: mac $& no está disponible. Ábrela para responder.');
  const english = worker({ answer: new Error('offline') });
  await english.click('deny', waiting);
  assert.equal(english.shown[0].body, 'Not answered: the host could not be reached. Open it to answer.');
});

test('an answer is sent without waiting for the language', async () => {
  const sw = worker({ stuck: true });
  sw.click('approve', waiting);
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.deepEqual(sw.sent, [{ machine: 'm', session: 's', id: 'q1', confirmed: true }]);
});

test('a cache that never answers keeps no notification from showing', async () => {
  const sw = worker({ stuck: true, languages: ['es-MX'] });
  await Promise.race([
    Promise.all([sw.push(waiting), sw.click('approve', waiting)]),
    new Promise((resolve) => setTimeout(resolve, 3000)),
  ]);
  assert.deepEqual(sw.shown.map((n) => n.body), ['Te necesita · mac', 'Aprobado']);
});

test('the page leaves its language where the worker reads it', async () => {
  const puts = [];
  const caches = { open: async (name) => ({ put: async (key, response) => { puts.push([name, key, await response.text()]); } }) };
  assert.equal(await rememberForWorker('es', caches), true);
  assert.deepEqual(puts, [[LANGUAGE_CACHE, LANGUAGE_KEY, 'es']]);
  // A phone without the Cache API, or one that refuses it, changes nothing.
  assert.equal(await rememberForWorker('es', undefined), false);
  assert.equal(await rememberForWorker('es', { open: async () => { throw new Error('blocked'); } }), false);
});

test('the worker\'s texts are the catalogs\' own', () => {
  // `scripts/check-locales.mjs` fails when they drift; this pins the shape it reads.
  const catalog = (language) => JSON.parse(readFileSync(new URL(`../../../core/locales/${language}.json`, import.meta.url), 'utf8'));
  const table = vm.runInNewContext(`(${/^const TEXTS = (\{[\s\S]*?^\});/m.exec(SOURCE)[1]})`);
  for (const language of ['en', 'es']) {
    for (const [name, text] of Object.entries(table[language])) assert.equal(text, catalog(language)[`phone.ui.${name}`], `${language} ${name}`);
  }
});
