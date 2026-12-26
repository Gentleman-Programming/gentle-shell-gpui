// Gentle Shell's element picker, which the preview gateway adds to every page
// it serves (`/__gentle/picker.js`) so the phone can comment on one of the
// page's elements. It does nothing until the phone app framing the page asks:
// `{type: 'gentle-pick', on, ask}` posted by the parent window from a page on
// this page's own host name (phone access and the gateway are this machine's
// name on two ports). While on, it outlines the element under the finger, keeps the
// tap from the page, and posts `{type: 'gentle-picked', selector, tag, text,
// url}` to that parent's origin only, then turns off. It answers every request
// with `{type: 'gentle-pick-state', on, ask}`, `ask` the request's own number.
// A page without it never answers, and the phone says so: the gateway didn't
// add it (it adds it only to a whole HTML answer it can read: not one too
// large, compressed, of another status or type) or the page's Content Security
// Policy keeps it from running.
(function () {
  'use strict';

  // An element's text in a message: at most this many characters.
  const TEXT_MAX = 200;
  // How many elements up a selector climbs before it stops.
  const DEPTH = 6;
  // How many of an element's classes a selector names.
  const CLASSES = 2;
  // The longest id or class a selector names, escaped, and the longest
  // selector: a longer name is passed over, and it climbs no further.
  const NAME_MAX = 200;
  const SELECTOR_MAX = 1000;

  // `value` as a CSS identifier (CSS.escape, the same everywhere).
  function cssIdent(value) {
    const text = String(value);
    let out = '';
    for (let i = 0; i < text.length; i++) {
      const char = text[i];
      const code = text.charCodeAt(i);
      const digit = code >= 0x30 && code <= 0x39;
      if (code === 0) out += '\uFFFD';
      else if ((code >= 1 && code <= 0x1f) || code === 0x7f || (i === 0 && digit) || (i === 1 && digit && text[0] === '-')) {
        out += `\\${code.toString(16)} `;
      } else if (i === 0 && char === '-' && text.length === 1) out += '\\-';
      else if (code >= 0x80 || char === '-' || char === '_' || /[0-9A-Za-z]/.test(char)) out += char;
      else out += `\\${char}`;
    }
    return out;
  }

  const tagOf = (el) => String(el?.tagName || '').toLowerCase();

  // Its place among its parent's children of its own tag (1 is the first),
  // or 0 when it is the only one.
  function nthOfType(el) {
    const siblings = [...(el.parentElement?.children || [])].filter((x) => x.tagName === el.tagName);
    return siblings.length > 1 ? siblings.indexOf(el) + 1 : 0;
  }

  // Whether `el`'s id names it alone in its document.
  function uniqueId(el) {
    const doc = el.ownerDocument;
    return typeof doc?.getElementById !== 'function' || doc.getElementById(el.id) === el;
  }

  // `name` after `mark` (`#` or `.`), when it isn't too long to name with.
  function marked(mark, name) {
    const ident = cssIdent(name);
    return ident.length <= NAME_MAX ? mark + ident : '';
  }

  // A CSS selector for `el`, from its nearest ancestor with an id of its own
  // (or `body`), at most DEPTH elements long: each one by its tag, its first
  // classes and its place among its kind.
  function selectorOf(el) {
    let selector = '';
    // `part` before what there is; whether to climb on.
    const add = (part) => {
      const longer = selector ? `${part} > ${selector}` : part;
      if (selector && longer.length > SELECTOR_MAX) return false;
      selector = longer;
      return true;
    };
    for (let node = el, depth = 0; node && tagOf(node) && depth < DEPTH; node = node.parentElement, depth++) {
      const tag = tagOf(node);
      const id = node.id && typeof node.id === 'string' && uniqueId(node) ? marked('#', node.id) : '';
      if (id || tag === 'body' || tag === 'html') {
        add(id || tag);
        break;
      }
      // Classes end at ASCII white space, as HTML splits them: any other
      // (a no-break space) is part of one.
      const classes = String(typeof node.className === 'string' ? node.className : node.getAttribute?.('class') || '')
        .split(/[ \t\n\f\r]+/).filter(Boolean).map((name) => marked('.', name)).filter(Boolean).slice(0, CLASSES);
      const nth = nthOfType(node);
      if (!add(`${cssIdent(tag)}${classes.join('')}${nth ? `:nth-of-type(${nth})` : ''}`)) break;
    }
    return selector;
  }

  // `text` on one line, cut to TEXT_MAX characters.
  function clipText(text) {
    const line = String(text ?? '').replace(/\s+/g, ' ').trim();
    const chars = [...line];
    return chars.length > TEXT_MAX ? `${chars.slice(0, TEXT_MAX - 1).join('')}…` : line;
  }

  // What `el` says to a reader: its text, else its label, its alt text or its
  // placeholder (never what was typed into it).
  function textOf(el) {
    const attr = (name) => el.getAttribute?.(name) || '';
    return clipText(el.innerText || el.textContent || attr('aria-label') || attr('alt') || attr('title') || attr('placeholder'));
  }

  // Whether a message from `origin` may switch the picker: a web page on this
  // page's own host name.
  function acceptsParent(origin, hostname) {
    if (typeof origin !== 'string' || !hostname) return false;
    try {
      const url = new URL(origin);
      return (url.protocol === 'https:' || url.protocol === 'http:') && url.origin === origin && url.hostname === hostname;
    } catch {
      return false;
    }
  }

  // Whether `data` asks to switch the picker on or off, and the request's
  // number; null when it isn't such a request.
  function pickRequest(data) {
    return data?.type === 'gentle-pick' && typeof data.on === 'boolean' && Number.isInteger(data.ask) ? { on: data.on, ask: data.ask } : null;
  }

  // The message that tells the phone `el` was picked on the page at `url`.
  function pickedMessage(el, url) {
    return { type: 'gentle-picked', selector: selectorOf(el), tag: tagOf(el), text: textOf(el), url: String(url) };
  }

  const helpers = { cssIdent, selectorOf, clipText, textOf, acceptsParent, pickRequest, pickedMessage };
  if (typeof window === 'undefined' || typeof document === 'undefined') {
    // Outside a page: the unit tests read the helpers.
    globalThis.gentlePicker = helpers;
    return;
  }

  const LOADED = Symbol.for('gentle-shell.picker');
  if (window[LOADED] || window.parent === window) return;
  window[LOADED] = true;

  // What a tap does to the page, kept from it while picking.
  const TAPS = ['pointerdown', 'pointerup', 'mousedown', 'mouseup', 'touchstart', 'touchend', 'click', 'dblclick', 'auxclick', 'contextmenu'];
  const CAPTURE = { capture: true, passive: false };
  let parentOrigin = null;
  let active = false;
  let box = null;

  // Outline `el` (none: hide the outline).
  function outline(el) {
    if (!el || el === box || !el.getBoundingClientRect) {
      if (box) box.style.display = 'none';
      return;
    }
    if (!box) {
      box = document.createElement('div');
      Object.assign(box.style, {
        position: 'fixed', zIndex: '2147483647', pointerEvents: 'none', boxSizing: 'border-box', margin: '0', padding: '0',
        border: '2px solid #e0a84f', borderRadius: '3px', background: 'rgba(224, 168, 79, 0.18)', display: 'none',
      });
      (document.body || document.documentElement).appendChild(box);
    }
    const r = el.getBoundingClientRect();
    Object.assign(box.style, { display: 'block', left: `${r.left}px`, top: `${r.top}px`, width: `${r.width}px`, height: `${r.height}px` });
  }

  const elementOf = (event) => {
    const node = event.target;
    return node?.nodeType === 1 ? node : node?.parentElement || null;
  };

  function onMove(event) {
    outline(document.elementFromPoint(event.clientX, event.clientY));
  }

  // What a browser still sends of the tap that picked, after its pointerup:
  // a touch's touchend (kept, so the browser makes no click of it), a
  // mouse's mouseup and click. Kept from the page for this long; a click
  // ends the tap.
  const TRAILING = ['touchend', 'mouseup', 'click'];
  const TRAILING_MS = 600;
  let swallowUntil = 0;

  function trailing(on) {
    for (const type of TRAILING) {
      if (on) window.addEventListener(type, onTrailing, CAPTURE);
      else window.removeEventListener(type, onTrailing, CAPTURE);
    }
  }

  function onTrailing(event) {
    if (Date.now() > swallowUntil) {
      trailing(false);
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.stopImmediatePropagation();
    if (event.type === 'click') trailing(false);
  }

  function onTap(event) {
    // Scrolling stays: a touch only ever outlines.
    if (event.type !== 'touchstart') event.preventDefault();
    event.stopPropagation();
    event.stopImmediatePropagation();
    if (event.type === 'pointerdown' || event.type === 'touchstart') outline(elementOf(event));
    // The pick is the tap's end (pointerup comes before a touch's touchend
    // and a mouse's mouseup and click), so a phone never needs a click; what
    // the browser still sends of that tap is kept from the page (`TRAILING`).
    if (event.type === 'pointerup' && (event.button === undefined || event.button === 0)) {
      const el = elementOf(event);
      if (!el) return;
      const message = pickedMessage(el, location.href);
      turn(false);
      swallowUntil = Date.now() + TRAILING_MS;
      trailing(true);
      post(message);
    }
  }

  function turn(on) {
    if (on === active) return;
    active = on;
    for (const type of TAPS) {
      if (on) window.addEventListener(type, onTap, CAPTURE);
      else window.removeEventListener(type, onTap, CAPTURE);
    }
    if (on) window.addEventListener('pointermove', onMove, true);
    else window.removeEventListener('pointermove', onMove, true);
    if (!on && box) {
      box.remove();
      box = null;
    }
  }

  function post(message) {
    if (parentOrigin) window.parent.postMessage(message, parentOrigin);
  }

  window.addEventListener('message', (event) => {
    const request = pickRequest(event.data);
    if (!request || event.source !== window.parent || !acceptsParent(event.origin, location.hostname)) return;
    parentOrigin = event.origin;
    turn(request.on);
    post({ type: 'gentle-pick-state', ...request });
  });
})();
