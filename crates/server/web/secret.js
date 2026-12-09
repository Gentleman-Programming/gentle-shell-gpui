// A `gentle-secret` request on the phone: a masked field (`ask`) or a yes/no
// on running a command with a stored secret (`confirm`), for the session the
// phone follows. The request is model-written: it reaches the page only as
// text nodes, with control, bidi and invisible characters spelled out as
// the desktop dialog does (gentle_core::secret::segments). The value typed
// is read once, when sent, and the field is emptied then; nothing keeps it.

import { h, s as svg } from './dom.js';

// The character `ch` spelled out (`\n`, `\x1b`, `\u{202e}`), or null when it
// is shown as it is: a copy of `spell` in crates/core/src/secret.rs (whose
// `model_text_is_shown_literally` test pins it). Change both together: the
// test "the escaping table is the desktop dialog's" in tests/secret.test.mjs
// compares the two up to U+E00FF, reading the Rust table out of its source
// text, and is run by hand (`node --test`), not in CI.
export function spell(ch) {
  const named = { '\n': '\\n', '\r': '\\r', '\t': '\\t', '\0': '\\0' }[ch];
  if (named) return named;
  const code = ch.codePointAt(0);
  if (code < 0x20 || code === 0x7f) return `\\x${code.toString(16).padStart(2, '0')}`;
  const hidden = (code >= 0x80 && code <= 0x9f) // C1 controls
    || [0x061c, 0x200e, 0x200f].includes(code) // bidi marks
    || (code >= 0x202a && code <= 0x202e) // bidi embeddings, overrides
    || (code >= 0x2066 && code <= 0x2069) // bidi isolates
    || (code >= 0x200b && code <= 0x200d) // zero-width space, joiners
    || [0x00ad, 0x034f, 0x115f, 0x1160, 0x17b4, 0x17b5, 0x180e, 0x2060, 0x3164, 0xfeff, 0xffa0].includes(code)
    || (code >= 0x2061 && code <= 0x2064)
    || code === 0x2028 || code === 0x2029 // line, paragraph separators
    || (code >= 0xfff9 && code <= 0xfffb) // interlinear annotations
    || (code >= 0xe0000 && code <= 0xe007f); // tags
  return hidden ? `\\u{${code.toString(16)}}` : null;
}

// `text` as pieces: `{text}` shown as it is, `{escaped}` spelled out.
export function segments(text) {
  const out = [];
  for (const ch of String(text ?? '')) {
    const escaped = spell(ch);
    const last = out.at(-1);
    if (escaped == null) {
      if (last && 'text' in last) last.text += ch;
      else out.push({ text: ch });
    } else if (last && 'escaped' in last) {
      last.escaped += escaped;
    } else {
      out.push({ escaped });
    }
  }
  return out;
}

// A `block` row's real lines (split at `\n` and `\r\n`, a trailing one
// adding no empty line), each as `segments`: gentle_core::secret's
// `block_lines`.
export function blockLines(text) {
  let rest = String(text ?? '');
  if (rest.endsWith('\r\n')) rest = rest.slice(0, -2);
  else if (rest.endsWith('\n')) rest = rest.slice(0, -1);
  return rest.split('\n').map((line, i, all) => segments(i < all.length - 1 && line.endsWith('\r') ? line.slice(0, -1) : line));
}

// Pieces as nodes: a spelled-out character drawn apart, so it can't pass
// for text the model typed.
function nodes(pieces) {
  return pieces.map((s) => ('text' in s ? s.text : h('span', { class: 'esc' }, s.escaped)));
}

function shown(text) {
  return nodes(segments(text));
}

// The eye on the field: an open eye while the secret is hidden (tap to
// show), a crossed one while it shows, as the desktop dialog's.
function eyes() {
  const draw = (cls, ...paths) => svg('svg', { class: `i ${cls}`, viewBox: '0 0 24 24', 'aria-hidden': 'true' }, paths);
  return [
    draw('eye',
      svg('path', { d: 'M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0' }),
      svg('circle', { cx: '12', cy: '12', r: '3' })),
    draw('eyeoff',
      svg('path', { d: 'M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49' }),
      svg('path', { d: 'M14.084 14.158a3 3 0 0 1-4.242-4.242' }),
      svg('path', { d: 'M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143' }),
      svg('path', { d: 'm2 2 20 20' })),
  ];
}

function rowsOf(request) {
  const rows = Array.isArray(request.rows) ? request.rows : [];
  if (!rows.length) return null;
  return h('dl', { class: 'srows' }, rows.map((row) => [
    h('dt', {}, shown(row?.label)),
    row?.block
      // Each real line numbered, never wrapped: a long line scrolls, so no
      // wrap can pass for a second command line.
      ? h('dd', { class: 'sblock', tabindex: '0' }, blockLines(row?.value).map((line, i) => h('div', { class: 'sl' },
        h('span', { class: 'sn', 'aria-hidden': 'true' }, String(i + 1)),
        h('span', { class: 'st' }, nodes(line)))))
      : h('dd', {}, shown(row?.value)),
  ]));
}

// What the host names this phone's answers: pi_rpc::remote::relay's
// `BY_PHONE` (tests/secret.test.mjs checks they match).
export const BY_PHONE = 'Phone';

// The line saying who answered a secret this phone showed, when another
// client did (`secret_answered`): the name made plain as the server makes
// it (pi_rpc::remote::relay::answer_label): no control, bidi or invisible
// characters, spaces collapsed, at most 40 characters. Shown as text.
export function answeredLine(by) {
  const kept = [...(typeof by === 'string' ? by : '')]
    .filter((ch) => /\s/.test(ch) || spell(ch) == null)
    .join('');
  const name = [...kept.split(/\s+/).filter(Boolean).join(' ')].slice(0, 40).join('').trimEnd();
  return name ? `Secret answered from ${name}` : 'Secret answered elsewhere';
}

// How long the answer buttons stay disabled after the page may have moved
// under the finger: the viewport resizing (the soft keyboard opening or
// closing) or the field losing focus. A tap meant for the vault checkbox
// that lands on Cancel then answers nothing.
export const SETTLE_MS = 500;

// How long after a finger goes down on Submit or Cancel the field losing
// focus is still that press's doing: a tap's pointerdown, the blur it
// causes and its click come within a few hundred milliseconds, even on a
// slow phone; a press held longer than this isn't taken for a tap.
export const OWN_PRESS_MS = 1000;

// The card for secret `s` ({id, request, busy, error}). `answer(reply)`
// sends `{value, toggle}`, `{approved}` or `{cancelled: true}`. Returns the
// card and `clear()`, which empties its field and hides it again: call it
// whenever the card goes. Nothing is focused; no key answers a confirm,
// and Enter in an ask's field submits it. The field starts hidden, and its
// eye shows it only until the request ends.
export function secretCard(s, answer) {
  const r = s.request || {};
  const id = `secret-${s.id}`;
  const disabled = s.busy;
  let field = null;
  let hide = () => {};
  let body;
  // The answer buttons, disabled for SETTLE_MS after each resize or blur
  // (a busy card's stay disabled).
  let answers = [];
  let settling = null;
  const settle = () => {
    if (disabled) return;
    clearTimeout(settling);
    for (const b of answers) b.setAttribute('disabled', '');
    settling = setTimeout(() => {
      settling = null;
      for (const b of answers) b.removeAttribute('disabled');
    }, SETTLE_MS);
  };
  // The press on an answer button under way, if any ({at, blurred}): the
  // focus leaving a field and the soft keyboard closing (a resize) are
  // then that press's own doing, and must not disable the tap it becomes.
  // Any other press forgets it (the page hears every press first, before
  // the button), and so does its click, a cancelled press, the finger
  // lifting off the button (a press that slid off makes no click, so it
  // keeps no exemption), or OWN_PRESS_MS. Lifting on the button forgets
  // nothing: on a touch screen the blur the tap causes may come after the
  // finger lifts, before the click.
  let pressed = null;
  const fresh = () => pressed != null && Date.now() - pressed.at < OWN_PRESS_MS;
  const forgetPress = () => {
    pressed = null;
  };
  // Where the finger lifted, if not on `button` (no point, or nothing hit,
  // counts as off it).
  const liftedOff = (button, e) => {
    const hit = Number.isFinite(e?.clientX) && Number.isFinite(e?.clientY)
      ? globalThis.document?.elementFromPoint?.(e.clientX, e.clientY)
      : null;
    return !hit || !button.contains(hit);
  };
  const resized = () => {
    if (!fresh()) settle();
  };
  const view = globalThis.visualViewport ?? (typeof globalThis.addEventListener === 'function' ? globalThis : null);
  view?.addEventListener('resize', resized);
  globalThis.document?.addEventListener?.('pointerdown', forgetPress, true);
  if (r.op === 'confirm') {
    answers = [
      h('button', { class: 'btn sec', type: 'button', disabled, onclick: () => answer({ approved: false }) }, r.rejectLabel ? shown(r.rejectLabel) : 'Reject'),
      h('button', { class: 'btn primary', type: 'button', disabled, onclick: () => answer({ approved: true }) }, r.approveLabel ? shown(r.approveLabel) : 'Approve'),
    ];
    body = [
      h('p', { class: 'msg' }, shown(r.question)),
      h('div', { class: 'acts' }, answers),
    ];
  } else {
    // Off, and the hints password managers read, so none offers to fill
    // or save it. Chromium may still offer "Save password?" for a password
    // field whose value leaves the page right after it was typed (its
    // formless-submission heuristic): `new-password` or `one-time-code`
    // would invite generating or filling a value instead, and making the
    // field read-only until focused breaks typing on some keyboards. So
    // `off` and the hints: no prompt came up on the owner's phone (Chrome
    // on HyperOS), and the page itself keeps nothing.
    field = h('input', {
      id: `${id}-v`, type: 'password', autocomplete: 'off', autocapitalize: 'off', autocorrect: 'off',
      spellcheck: 'false', enterkeyhint: 'send', disabled,
      'data-lpignore': 'true', 'data-1p-ignore': 'true', 'data-bwignore': 'true', 'data-form-type': 'other',
    });
    // Showing it only swaps the type: the hints above stay, and the value
    // never leaves the field. A shown field is a plain text field to the
    // soft keyboard, which may learn words typed there: a line says so
    // while it shows. (Making it read-only while shown would stop the user
    // fixing what they see, the reason to show it.)
    const reveal = h('button', { class: 'iconbtn sreveal', type: 'button', disabled }, eyes());
    const hint = h('p', { class: 'shint', role: 'status', hidden: true }, 'While it shows, your keyboard may learn what you type.');
    const show = (on) => {
      field.setAttribute('type', on ? 'text' : 'password');
      const name = on ? 'Hide password' : 'Show password';
      reveal.setAttribute('aria-pressed', String(on));
      reveal.setAttribute('aria-label', name);
      reveal.setAttribute('title', name);
      if (on) hint.removeAttribute('hidden');
      else hint.setAttribute('hidden', '');
    };
    show(false);
    hide = () => show(false);
    // Pressing the eye leaves the focus in the field; a browser that moves
    // it anyway gets it back with the caret where it was.
    let hadFocus = false;
    reveal.addEventListener('mousedown', (e) => e.preventDefault());
    reveal.addEventListener('pointerdown', () => {
      hadFocus = document.activeElement === field;
    });
    reveal.addEventListener('click', () => {
      const keep = hadFocus || document.activeElement === field;
      const { selectionStart: start, selectionEnd: end } = field;
      hadFocus = false;
      show(reveal.getAttribute('aria-pressed') !== 'true');
      if (!keep) return;
      field.focus({ preventScroll: true });
      if (start != null && end != null) field.setSelectionRange(start, end);
    });
    const toggle = r.toggle && typeof r.toggle === 'object'
      ? h('input', { id: `${id}-t`, type: 'checkbox', disabled })
      : null;
    const submit = () => {
      const value = field.value;
      field.value = '';
      hide();
      answer(value ? { value, toggle: Boolean(toggle?.checked) } : { cancelled: true });
    };
    field.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.isComposing) {
        e.preventDefault();
        submit();
      }
    });
    // Enter in the field (above) is the user's own act there, so it answers
    // at once; the buttons below wait out a resize or blur.
    const cancel = h('button', { class: 'btn sec', type: 'button', disabled, onclick: () => {
      field.value = '';
      hide();
      answer({ cancelled: true });
    } }, 'Cancel');
    const send = h('button', { class: 'btn primary', type: 'button', disabled, onclick: submit }, 'Submit');
    answers = [cancel, send];
    // Pressing Submit or Cancel is itself what takes the focus from the
    // field: that one blur leaves them on, or the tap would be lost.
    field.addEventListener('blur', (e) => {
      const own = answers.includes(e?.relatedTarget) || (fresh() && !pressed.blurred);
      if (own && pressed) pressed.blurred = true;
      if (own) return;
      pressed = null;
      settle();
    });
    body = [
      h('label', { class: 'slabel', for: `${id}-v` }, r.fieldLabel ? shown(r.fieldLabel) : 'Secret:'),
      h('div', { class: 'sfield' }, field, reveal),
      hint,
      toggle ? h('label', { class: 'stoggle', for: `${id}-t`, onpointerdown: forgetPress }, toggle,
        h('span', {}, shown(r.toggle.label)),
        r.toggle.suggested ? h('span', { class: 'snote' }, '(suggested by the model)') : null) : null,
      h('div', { class: 'acts' }, answers),
    ];
  }
  for (const b of answers) {
    b.addEventListener('pointerdown', () => {
      pressed = { at: Date.now(), blurred: false };
    });
    b.addEventListener('pointercancel', forgetPress);
    b.addEventListener('click', forgetPress);
    const lift = (e) => {
      if (liftedOff(b, e)) forgetPress();
    };
    // Only `pointerup` names where the finger lifted (a touch keeps the
    // button's capture, so it comes here even off it); the
    // `lostpointercapture` after it carries no point in Chromium.
    b.addEventListener('pointerup', lift);
  }
  const el = h('article', { class: 'ask secret', 'aria-labelledby': `${id}-q` },
    h('h2', { class: 'q', id: `${id}-q` }, shown(r.title || 'Secret requested')),
    rowsOf(r),
    body,
    h('p', { class: 'outcome', role: 'status' }, s.busy ? 'Sending…' : ''),
    h('p', { class: 'err', role: 'alert' }, s.error || ''));
  return {
    el,
    clear() {
      if (field) field.value = '';
      hide();
      view?.removeEventListener('resize', resized);
      globalThis.document?.removeEventListener?.('pointerdown', forgetPress, true);
      clearTimeout(settling);
    },
  };
}

// The `gentle-secret` requests a conversation's stream shows: the oldest
// drawn in `box` (a card per request, redrawn only when it changes, so
// typing keeps its field while the conversation redraws), who answered
// one in `note`. `post(id, reply)` sends an answer and resolves once the
// host took it; `changed()` redraws what depends on a request waiting.
// Nothing is kept anywhere else, and every request goes with the stream
// that was shown it (`forget`).
export function secretRequests({ box, note, post, changed = () => {} }) {
  // By the stream's id for each: {id, request, busy, error}.
  const waiting = new Map();
  // The ones this phone answered (or is answering): a note naming the
  // phone itself about one of them is its own answer, never shown.
  const answeredHere = new Set();
  let drawn = null; // {key, clear} of the card drawn
  const requests = {
    get size() { return waiting.size; },
    draw() {
      const s = waiting.values().next().value;
      const key = s ? JSON.stringify([s.id, s.busy, s.error]) : '';
      if (key === (drawn?.key ?? '')) return;
      drawn?.clear();
      drawn = null;
      box.replaceChildren();
      if (!s) return;
      const card = secretCard(s, (reply) => send(s, reply));
      drawn = { key, clear: card.clear };
      box.append(card.el);
    },
    // A new attachment, the stream down, the session ended or left: what
    // was shown went with it.
    forget() {
      waiting.clear();
      answeredHere.clear();
      note.hidden = true;
      requests.draw();
    },
    secret(data) {
      const op = data?.request?.op;
      if (typeof data?.id !== 'string' || (op !== 'ask' && op !== 'confirm')) return;
      waiting.set(data.id, { id: data.id, request: data.request, busy: false, error: '' });
      note.hidden = true;
      update();
    },
    // Another client answered one this stream shows: say who, before its
    // card goes (`secret_gone` follows).
    answered(data) {
      const id = data?.id;
      if (!waiting.has(id) && !answeredHere.has(id)) return;
      if (answeredHere.has(id) && data?.by === BY_PHONE) return;
      note.textContent = answeredLine(data?.by);
      note.hidden = false;
    },
    // Answered elsewhere, or its command went: the card goes, its field
    // emptied.
    gone(data) {
      waiting.delete(data?.id);
      update();
    },
  };
  function update() {
    requests.draw();
    changed();
  }
  async function send(s, reply) {
    s.busy = true;
    s.error = '';
    answeredHere.add(s.id);
    update();
    try {
      await post(s.id, reply);
      waiting.delete(s.id);
    } catch (error) {
      answeredHere.delete(s.id);
      s.error = `${error.message} You can try again.`;
    }
    s.busy = false;
    update();
  }
  return requests;
}
