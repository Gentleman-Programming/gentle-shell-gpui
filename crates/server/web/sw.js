// Caches the app shell only, so the installed app opens without the host.
// Everything under api/ goes straight to the network and is never stored.
const CACHE = 'gentle-shell-shell-v20';
const SHELL = ['./', 'app.js', 'dom.js', 'rich.js', 'surfaces.js', 'profiles.js', 'sky.js', 'scenes.js', 'app.css', 'manifest.webmanifest', 'icon.svg', 'icon-192.png', 'badge.png'];
const scope = new URL('./', self.location.href);
const shellUrls = new Set(SHELL.map((path) => new URL(path, scope).href));
const apiPath = new URL('api/', scope).pathname;
// How long the network gets before a cached shell file answers instead.
const NETWORK_TIMEOUT = 4000;

self.addEventListener('install', (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      .then((cache) => cache.addAll(SHELL.map((path) => new Request(new URL(path, scope), { cache: 'reload' }))))
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((key) => key !== CACHE && key !== LANGUAGE_CACHE).map((key) => caches.delete(key))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener('fetch', (event) => {
  const request = event.request;
  if (request.method !== 'GET') return;
  const url = new URL(request.url);
  if (url.origin !== scope.origin || url.pathname.startsWith(apiPath)) return;
  url.search = '';
  url.hash = '';
  // Only the shell files themselves; any other page goes to the network.
  const key = url.href;
  if (!shellUrls.has(key)) return;
  event.respondWith(networkFirst(request, key));
});

// Network first, so a new server version reaches the phone on the next open;
// the cached copy when the host can't be reached or takes too long.
function networkFirst(request, key) {
  return new Promise((resolve) => {
    let settled = false;
    const answer = (response) => {
      if (settled || !response) return;
      settled = true;
      clearTimeout(timer);
      resolve(response);
    };
    const timer = setTimeout(() => caches.match(key).then(answer), NETWORK_TIMEOUT);
    fetch(request)
      .then((response) => {
        if (response.ok) {
          const copy = response.clone();
          caches.open(CACHE).then((cache) => cache.put(key, copy));
        }
        answer(response);
      })
      .catch(() => caches.match(key).then((cached) => answer(cached || Response.error())));
  });
}

// ---------------------------------------------------------------------------
// Notifications: the host pushes a session's title and state; a yes/no
// question comes with Approve and Deny, answered without opening the app.

// A worker can't read the page's catalog nor `localStorage`, so its few texts
// are a copy of the catalog's `phone.ui.*` ones (`scripts/check-locales.mjs`
// keeps them equal), and the page leaves the language it reads in under
// LANGUAGE_CACHE (`app.js` `rememberForWorker`).
const LANGUAGE_CACHE = 'gentle-shell-language';
const TEXTS = {
  en: {
    push_waiting: 'Needs you',
    push_error: 'Stopped with an error',
    push_idle: 'Finished',
    push_test: 'Notifications work on this phone.',
    approve: 'Approve',
    deny: 'Deny',
    approved: 'Approved',
    denied: 'Denied',
    push_unreachable: 'the host could not be reached',
    push_not_answered: 'Not answered: {error}. Open it to answer.',
    push_question_gone: 'that question was already answered or replaced',
    push_machine_unreachable: '{name} is not reachable',
  },
  es: {
    push_waiting: 'Te necesita',
    push_error: 'Se detuvo con un error',
    push_idle: 'Terminó',
    push_test: 'Las notificaciones funcionan en este teléfono.',
    approve: 'Aprobar',
    deny: 'Denegar',
    approved: 'Aprobado',
    denied: 'Denegado',
    push_unreachable: 'no se pudo conectar con el anfitrión',
    push_not_answered: 'Sin responder: {error}. Ábrela para responder.',
    push_question_gone: 'esa pregunta ya se respondió o se reemplazó',
    push_machine_unreachable: '{name} no está disponible',
  },
};

// The texts to draw with: the language the page left, else the first of the
// phone's languages that has texts here, else English. No notification waits
// more than a second for it.
async function texts() {
  const left = async () => {
    const kept = await (await caches.open(LANGUAGE_CACHE)).match(new URL('language', scope).href);
    return kept ? (await kept.text()).trim() : '';
  };
  // No cache to read: follow the phone.
  let code = await Promise.race([left().catch(() => ''), new Promise((resolve) => setTimeout(resolve, 1000, ''))]);
  if (!Object.hasOwn(TEXTS, code)) {
    const phone = (self.navigator?.languages || []).map((tag) => String(tag).toLowerCase().split(/[-_]/)[0]);
    code = phone.find((primary) => Object.hasOwn(TEXTS, primary)) || 'en';
  }
  return TEXTS[code];
}

// The host writes a notification's body in English, its state first
// (`push.rs` `message`: "Needs you · <machine>"; the test `web.rs` sends is
// its own state). Those words in the phone's language; a body in any other
// words is shown as received.
function localBody(data, words) {
  const body = data.body || '';
  const name = `push_${data.state}`;
  const said = TEXTS.en[name];
  return said && body.startsWith(said) ? words[name] + body.slice(said.length) : body;
}

// The host's words for an answer that came too late (`hub.rs` `approve`).
const QUESTION_GONE = 'that question was answered or replaced; open the session';
// And for a machine it can't reach.
const MACHINE_UNREACHABLE = /^(.+) is not reachable$/;

const sessionUrl = (data) => new URL(`./#/s/${encodeURIComponent(data.machine)}/${encodeURIComponent(data.session)}`, scope).href;

self.addEventListener('push', (event) => {
  let data = {};
  try {
    data = event.data ? event.data.json() : {};
  } catch {
    data = { title: 'Gentle Shell', body: event.data?.text() || '' };
  }
  event.waitUntil((async () => {
    // Someone reading that session right now needs no notification.
    if (data.machine && data.session) {
      const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
      const url = sessionUrl(data);
      if (windows.some((w) => w.focused && w.visibilityState === 'visible' && w.url === url)) return;
    }
    const tag = data.machine && data.session ? `${data.machine}\n${data.session}` : 'gentle-shell';
    const words = await texts();
    await self.registration.showNotification(data.title || 'Gentle Shell', {
      body: localBody(data, words),
      tag,
      renotify: data.state === 'waiting',
      requireInteraction: data.state === 'waiting',
      icon: new URL('icon-192.png', scope).href,
      // Android draws the status bar icon from its alpha alone: a white
      // silhouette, never the SVG (a white square).
      badge: new URL('badge.png', scope).href,
      data,
      actions: data.confirm ? [{ action: 'approve', title: words.approve }, { action: 'deny', title: words.deny }] : [],
    });
  })());
});

self.addEventListener('notificationclick', (event) => {
  const data = event.notification.data || {};
  event.notification.close();
  if ((event.action === 'approve' || event.action === 'deny') && data.machine && data.session && data.question) {
    event.waitUntil((async () => {
      let failed = '';
      let unreachable = false;
      try {
        const response = await fetch(new URL('api/approve', scope), {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ machine: data.machine, session: data.session, id: data.question, confirmed: event.action === 'approve' }),
        });
        const answer = await response.json().catch(() => ({}));
        if (!response.ok || answer.error) failed = answer.error || `${response.status}`;
      } catch {
        unreachable = true;
      }
      // Read after the answer is sent: nothing may hold it back.
      const words = await texts();
      if (unreachable) failed = words.push_unreachable;
      else if (failed === QUESTION_GONE) failed = words.push_question_gone;
      else failed = String(failed).replace(MACHINE_UNREACHABLE, (_, name) => words.push_machine_unreachable.replace('{name}', () => name));
      await self.registration.showNotification(data.title || 'Gentle Shell', {
        body: failed ? words.push_not_answered.replace('{error}', () => failed) : event.action === 'approve' ? words.approved : words.denied,
        tag: `${data.machine}\n${data.session}`,
        icon: new URL('icon-192.png', scope).href,
        badge: new URL('badge.png', scope).href,
        data: { ...data, confirm: false },
      });
    })());
    return;
  }
  // Open the session, in a window already open when there is one.
  const url = data.machine && data.session ? sessionUrl(data) : scope.href;
  event.waitUntil((async () => {
    const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    const open = windows.find((w) => new URL(w.url).origin === scope.origin);
    if (open) {
      await open.focus();
      return open.navigate(url).catch(() => open.postMessage({ open: url }));
    }
    return self.clients.openWindow(url);
  })());
});
