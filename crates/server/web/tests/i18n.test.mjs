// The phone client in the phone's language: `node --test crates/server/web/tests/*.test.mjs`.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

import {
  useTexts, customLook, pickLanguage, pickLocale, savedLanguage, saveLanguage, serverError, toolResult, transcriptModel, ago,
  LANGUAGE_KEY, SYSTEM_LANGUAGE,
} from '../app.js';

const catalog = (language) => JSON.parse(readFileSync(new URL(`../../../core/locales/${language}.json`, import.meta.url), 'utf8'));
const english = catalog('en');
// What the page does for a Spanish phone: Spanish over English.
const spanish = { ...english, ...catalog('es') };

// A `localStorage` of one phone; `blocked` throws as a private window may.
function storage({ blocked = false } = {}) {
  const kept = new Map();
  const guard = () => { if (blocked) throw new Error('blocked'); };
  return {
    kept,
    getItem: (k) => (guard(), kept.has(k) ? kept.get(k) : null),
    setItem: (k, v) => (guard(), kept.set(k, String(v))),
    removeItem: (k) => (guard(), kept.delete(k)),
  };
}

test('a choice reads in its language; the phone\'s own picks by primary subtag, English otherwise', () => {
  const both = ['en', 'es'];
  assert.equal(pickLanguage('es', ['en-US'], both), 'es');
  assert.equal(pickLanguage(SYSTEM_LANGUAGE, ['es-MX', 'en'], both), 'es');
  assert.equal(pickLanguage(SYSTEM_LANGUAGE, ['fr-FR', 'es_AR'], both), 'es');
  assert.equal(pickLanguage(SYSTEM_LANGUAGE, ['fr-FR'], both), 'en');
  assert.equal(pickLanguage(SYSTEM_LANGUAGE, undefined, both), 'en');
  assert.equal(pickLanguage('de', ['es'], both), 'es', 'a choice the catalogs lack follows the phone');
});

test('the choice is kept on the phone; forgetting it or blocked storage follows the phone', () => {
  const phone = storage();
  assert.equal(savedLanguage(phone), SYSTEM_LANGUAGE);
  assert.equal(saveLanguage('es', phone), true);
  assert.equal(phone.kept.get(LANGUAGE_KEY), 'es');
  assert.equal(savedLanguage(phone), 'es');
  assert.equal(saveLanguage(SYSTEM_LANGUAGE, phone), true);
  assert.equal(phone.kept.has(LANGUAGE_KEY), false);
  const locked = storage({ blocked: true });
  assert.equal(saveLanguage('es', locked), false);
  assert.equal(savedLanguage(locked), SYSTEM_LANGUAGE);
  assert.equal(savedLanguage(undefined), SYSTEM_LANGUAGE);
  // Chrome with site data blocked: reading the property itself throws.
  const own = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, get() { throw new Error('denied'); } });
  try {
    assert.equal(savedLanguage(), SYSTEM_LANGUAGE);
    assert.equal(saveLanguage('es'), false);
  } finally {
    if (own) Object.defineProperty(globalThis, 'localStorage', own);
    else delete globalThis.localStorage;
  }
});

test('counts take the one or many form, with their placeholders, in both languages', () => {
  const edit = (diff) => toolResult({ name: 'edit', status: 'done', details: { diff } }).text;
  const wrote = (content) => toolResult({ name: 'write', status: 'done', args: { content } }).text;
  useTexts(english);
  assert.equal(edit('+1 a\n-2 b'), 'Added 1 line, removed 1');
  assert.equal(wrote('a\nb\nc'), 'Wrote 3 lines');
  useTexts(spanish);
  assert.equal(edit('+1 a\n+2 b\n-3 c'), 'Agregó 2 líneas, quitó 1');
  assert.equal(wrote('a'), 'Escribió 1 línea');
  assert.equal(toolResult({ name: 'bash', status: 'failed', output: '' }).text, 'Falló');
  assert.equal(customLook('gentle-agents.message', { gentleAgents: { agent: 'bee' } }).title, 'Mensaje de bee');
  assert.equal(ago(Date.now() - 120_000), '2 min');
  useTexts(english);
});

test('known server-made messages read in the phone\'s language; any other is shown as received', () => {
  useTexts(spanish);
  assert.equal(serverError('the request took too long'), 'La solicitud tardó demasiado.');
  assert.equal(serverError('no such API'), 'El anfitrión no tiene nada ahí. Recarga la página.');
  assert.equal(serverError('mac is not reachable'), 'mac no está disponible.');
  assert.equal(serverError('get_config is not offered to the phone'), 'get_config no se ofrece al teléfono.');
  assert.equal(serverError('that session is working or waiting for an answer; try again once it finishes'), 'Esta sesión sigue trabajando o espera tu respuesta. Inténtalo de nuevo cuando termine.');
  assert.equal(serverError("that machine's server is too old to restart a session only while it is idle; update it"), 'El servidor de esa máquina es muy antiguo para esto. Actualízalo.');
  assert.equal(serverError('its machine did not say its folder and conversation, so it was not restarted'), 'La máquina no indicó la carpeta y la conversación de la sesión, así que no se reinició.');
  assert.equal(serverError('the agent exited with code 137'), 'el agente terminó con el código 137');
  assert.equal(serverError("that session's agent stopped: the agent exited with code 3"), 'El agente de esa sesión se detuvo: el agente terminó con el código 3');
  assert.equal(serverError('the session has no conversation file'), 'la sesión no tiene un archivo de conversación');
  assert.equal(serverError('the conversation file is not one this server reads'), 'este servidor no puede leer ese archivo de conversación');
  assert.equal(serverError('that place is not in this conversation'), 'ese punto ya no está en la conversación');
  assert.equal(serverError('could not read the conversation: Permission denied (os error 13)'), 'no se pudo leer la conversación: Permission denied (os error 13)');
  assert.equal(serverError('the file has no name'), 'el archivo no tiene nombre');
  assert.equal(serverError("the file's data is not valid base64"), 'los datos del archivo no son base64 válido');
  assert.equal(serverError('the file is larger than 15 MB'), 'el archivo supera los 15 MB');
  assert.equal(serverError('could not save the file: No space left on device (os error 28)'), 'no se pudo guardar el archivo: No space left on device (os error 28)');
  assert.equal(serverError("the server's folder has no UTF-8 path to give the agent"), 'la carpeta del servidor no tiene una ruta UTF-8 que se le pueda dar al agente');
  assert.equal(serverError("the default profile's routing is refreshed on the computer only"), 'El enrutamiento del perfil predeterminado solo se actualiza en la computadora.');
  assert.equal(serverError('The provider returned an error'), 'El proveedor devolvió un error');
  assert.equal(serverError('the server stopped'), 'el servidor se detuvo');
  assert.equal(serverError('Changes are unavailable for this session'), 'Los cambios no están disponibles en esta sesión');
  assert.equal(serverError('the provider is overloaded'), 'the provider is overloaded');
  assert.equal(serverError(undefined), '');
  useTexts(english);
  assert.equal(serverError('mac did not send the session'), 'mac didn’t send the session.');
});

test('a subagent\'s known states read in the phone\'s language; any other is shown as received', () => {
  const badge = (status) => customLook('gentle-agents.result', { gentleAgents: { status } }).badge;
  useTexts(spanish);
  assert.deepEqual(['completed', 'failed', 'cancelled', 'timed_out'].map(badge), ['completado', 'falló', 'cancelado', 'tiempo agotado']);
  assert.equal(badge('on_hold'), 'on hold');
  assert.equal(badge(undefined), '');
  useTexts(english);
});

test('a value that looks like a replacement pattern is shown as typed', () => {
  useTexts(english);
  assert.equal(serverError('echo "$&" is not reachable'), 'echo "$&" is not reachable.');
  assert.equal(serverError("it's $' is not reachable"), "it's $' is not reachable.");
});

test('a value that names another placeholder is shown as typed', () => {
  useTexts(english);
  const { c, loadSnapshot, applyRecord } = transcriptModel();
  loadSnapshot({ messages: [], state: {} });
  applyRecord({ type: 'extension_error', event: '{message}', error: 'no answer' });
  assert.equal(c.items.at(-1).text, english['phone.ui.extension_error'].replace('{message}', 'no answer').replace('{event}', '{message}'));
});

test('dates and numbers keep the region of a phone that reads in that language', () => {
  assert.equal(pickLocale('es', ['es-MX', 'en-US']), 'es-MX');
  assert.equal((1234.5).toLocaleString(pickLocale('es', ['en-US', 'es_MX'])), '1,234.5');
  assert.equal(pickLocale('es', ['en-US']), 'es');
  assert.equal(pickLocale('es', ['', null, 'es-not_a_language_tag', 'es-AR']), 'es-AR');
  assert.equal(pickLocale('en', undefined), 'en');
});
