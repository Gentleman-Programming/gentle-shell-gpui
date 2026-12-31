// The `gentle` object an extension's main.js sees (docs/adr/0005-user-extensions.md,
// Protocol `api: 0`). It runs after kit.js, in the extension's own QuickJS
// (runtime/engine.rs), as one function the host calls once with `post`: the
// extension's only way to reach the host. `post` stays inside this closure,
// so main.js can neither call nor replace it, and the host checks everything
// it receives again on its side. What the host calls back (timers, events,
// drawing) is returned to it and never put where main.js can reach it.
(function (post, initialSettings, initialLanguage) {
  'use strict';
  const timers = new Map();
  const handlers = new Map(
    ['command', 'action', 'dismissed', 'settings', 'language'].map(name => [name, []]),
  );
  let drawing = null;
  let settings = Object.freeze(initialSettings);
  let language = initialLanguage;

  const text = value => {
    if (typeof value === 'string') return value;
    try {
      const json = JSON.stringify(value);
      return json === undefined ? String(value) : json;
    } catch {
      return String(value);
    }
  };
  const timer = (ms, fn, repeat) => {
    if (typeof fn !== 'function') throw new TypeError('a timer needs a function');
    const id = post('timer.add', ms, repeat);
    timers.set(id, { fn, repeat });
    return id;
  };
  // Freezes `object` and every function on it (accessors included).
  const frozen = object => {
    for (const d of Object.values(Object.getOwnPropertyDescriptors(object)))
      for (const fn of [d.value, d.get]) if (typeof fn === 'function') Object.freeze(fn);
    return Object.freeze(object);
  };

  const gentle = frozen({
    /** Calls `fn` every `ms` milliseconds (at least 10); returns its id. */
    every(ms, fn) { return timer(ms, fn, true); },
    /** Calls `fn` once after `ms` milliseconds (at least 10); returns its id. */
    after(ms, fn) { return timer(ms, fn, false); },
    cancel(id) { if (timers.delete(id)) post('timer.cancel', id); },
    /** `command` { id }, `action` { notice, action }, `dismissed` { notice },
     *  `settings` { values }, `language` { language }. */
    on(event, fn) {
      const list = handlers.get(event);
      if (!list) throw new TypeError(`unknown event "${event}"`);
      if (typeof fn !== 'function') throw new TypeError('a handler must be a function');
      list.push(fn);
    },
    /** { id, title, body, actions: [{ id, label }], placement, timeoutMs } */
    notify(notice) { post('notify', notice); },
    closeNotice(id) { post('closeNotice', id); },
    log(...values) { post('log', values.map(text).join(' ')); },
    /** Milliseconds since the app started. */
    uptime() { return post('uptime'); },
    /** The declared settings' current values, read-only. */
    get settings() { return settings; },
    /** The interface language's code. */
    get language() { return language; },
    storage: frozen({
      get(key) { return post('storage.get', key); },
      /** Throws when the key, the value or the whole storage is over its limit. */
      set(key, value) { post('storage.set', key, value); },
      remove(key) { post('storage.remove', key); },
    }),
    canvas: frozen({
      /** `fn(g, t)` draws one frame with kit.js; `g.moving` is false for a still one. */
      draw(fn) {
        if (typeof fn !== 'function') throw new TypeError('draw needs a function');
        drawing = fn;
      },
    }),
    overlay: frozen({ play(ms) { post('overlay', ms); } }),
  });
  Object.defineProperty(globalThis, 'gentle', { value: gentle, enumerable: true });

  const emit = (name, payload) => { for (const fn of handlers.get(name)) fn(payload); };
  return Object.freeze({
    fire(id) {
      const t = timers.get(id);
      if (!t) return;
      if (!t.repeat) timers.delete(id);
      t.fn();
    },
    emit,
    settings(values) {
      settings = Object.freeze(values);
      emit('settings', { values: settings });
    },
    language(code) {
      language = code;
      emit('language', { language: code });
    },
    /** The number of shapes drawn, or -1 without a draw function. */
    draw(width, height, t, moving) {
      if (!drawing) return -1;
      __scene = { draw: drawing };
      __g.moving = moving;
      return __frame(width, height, t, 22, null);
    },
    out: () => __buf,
    points: () => __pts,
    pointCount: () => __np / 2,
  });
})
