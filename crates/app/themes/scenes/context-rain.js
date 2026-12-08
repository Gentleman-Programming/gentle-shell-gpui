// Context Rain: characters rain down and pile up from the bottom of the
// window. The pile is the conversation's context window: its height is the
// share in use, and it turns from green to amber to red as it fills. When
// the context is compacted the pile boils, then pours out through the floor
// and settles at its new level.
//
// It reads g.app (context, compacting, compactions). An app that does not
// provide it yet gets a demo: the pile fills over a minute, then compacts.

const CHARS = '01{}[]()<>/=+-*;:.#$%&!?@^~|_abcdefx';
const pick = k => CHARS[Math.floor(k * CHARS.length) % CHARS.length];
const LOW = rgb('#3fe0a0'), MID = rgb('#ffc04a'), HIGH = rgb('#ff5a4a'), WHITE = rgb('#f2fff8');

// What the scene knows about the conversation, eased frame to frame.
const S = { t: NaN, shown: 0, seen: 0, drain: 0, boil: 0, hot: 0, color: '#3fe0a0', head: '#f2fff8', demo: false };
const demo = t => {
  const p = t % 64;
  return { context: p < 52 ? .1 + .84 * (p / 52) ** .85 : p < 55 ? .94 : .1, compacting: p >= 52 && p < 55,
    compactions: Math.floor((t + 9) / 64) };
};
const update = (app, t) => {
  const src = app || demo(t), target = src.context == null ? .05 : clamp(src.context, 0, 1), dt = t - S.t;
  S.t = t;
  S.demo = !app;
  if (!(dt >= 0 && dt < 1)) { // the first frame, or a jump in time: no easing
    S.shown = target; S.seen = src.compactions; S.drain = 0; S.boil = S.hot = src.compacting ? 1 : 0;
  } else {
    // The count is per conversation, so it also changes with the tab: pour
    // out only when a compaction was running a moment ago.
    S.hot = src.compacting ? 1 : Math.max(0, S.hot - dt / 1.5);
    if (src.compactions !== S.seen) { S.seen = src.compactions; if (S.hot > 0) S.drain = 1; }
    S.drain = Math.max(0, S.drain - dt / 3.2);
    S.boil += ((src.compacting ? 1 : 0) - S.boil) * (1 - Math.exp(-dt * 4));
    S.shown += (target - S.shown) * (1 - Math.exp(-dt * (S.drain > 0 ? 1.6 : .9)));
  }
  const k = S.shown, c = k < .6 ? mix(LOW, MID, smoothstep(.4, .6, k)) : mix(MID, HIGH, smoothstep(.72, .9, k));
  S.color = hex(mix(c, WHITE, .5 * S.drain + .25 * S.boil));
  S.head = hex(mix(c, WHITE, .75));
};

// Per column: its streams (fixed for a window size) and, each frame, the row
// where the pile's surface is.
let COLS = [], SURF = [], built = { cols: 0, rows: 0, t: NaN };
const build = (cols, rows, t) => {
  if (built.cols !== cols) {
    COLS = [];
    for (let x = 0; x < cols; x++) COLS.push({ on: hash(x, 1) < .86, v: 7 + 13 * hash(x, 2), o: hash(x, 3) * 97,
      p: 16 + Math.floor(hash(x, 4) * 26), len: 7 + Math.floor(hash(x, 5) * 14) });
  }
  const level = rows * (1 - S.shown), wave = .7 + 1.6 * S.boil + 1.2 * S.drain;
  for (let x = 0; x < cols; x++) SURF[x] = S.shown < .012 ? rows + 2 : level + wave * noise(x * .33, t * (.5 + 2.5 * S.boil));
  built = { cols, rows, t };
};

SCENES['context-rain'] = {
  size: 20,
  draw(g, t) {
    update(g.app, t);
    const W = g.width, H = g.height, y = H * (1 - S.shown), clear = S.color + '00';
    // The pile's body, and the light along its surface.
    g.gradient(0, y, W, H - y, 180, S.color, clear, .1 + .08 * S.boil);
    g.gradient(0, y - 46, W, 46, 180, clear, S.color, .16 + .2 * S.boil + .25 * S.drain);
    g.rect(0, y, W, 1.5, S.head, .45 + .3 * S.boil);
    g.text(W - 46, y - 16, Math.round(S.shown * 100) + '%' + (S.demo ? ' demo' : ''), S.color, .7, 12, true);
  },
  cell(x, y, cols, rows, t) {
    if (built.t !== t || built.cols !== cols || built.rows !== rows) build(cols, rows, t);
    const c = COLS[x], top = SURF[x];
    if (y >= top) {
      const depth = y - top, k = hash(x, y, 7);
      if (depth < 1) return { ch: S.boil > .3 && k < .4 ? '*' : pick(hash(x, 8, Math.floor(t * 2 + k * 5))), fg: S.head, a: .75 };
      if (S.drain > 0) { // pouring out: the pile turns back into fast streaks
        const d = ((t * (c.v * 3 + 20) + c.o - y) % 9 + 9) % 9;
        if (d < 6) return { ch: pick(hash(x, y, Math.floor(t * 9))), fg: S.color, a: (.25 + .5 * S.drain) * (1 - d / 6) };
      }
      if (k > .86) return;
      const quick = .35 + 7 * S.boil;
      return { ch: pick(hash(x, y, Math.floor(t * quick + k * 9))), fg: S.color,
        a: (.26 + .42 * k) * (1 - .45 * depth / rows) * (1 - .6 * S.drain) + .25 * S.boil * k };
    }
    if (!c.on || S.boil > .5) return;
    const d = ((t * c.v + c.o - y) % c.p + c.p) % c.p;
    if (d >= c.len) return;
    if (d < 1) return { ch: top - y < 1.5 ? '+' : pick(hash(x, y, Math.floor(t * 6))), fg: S.head, a: 1 - S.boil };
    return { ch: pick(hash(x, y, Math.floor(t * 1.5 + x))), fg: S.color, a: .85 * (1 - d / c.len) * (1 - S.boil) };
  },
};
