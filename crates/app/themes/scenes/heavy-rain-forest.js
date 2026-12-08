// Heavy Rain Forest: a downpour falling through a misty rainforest. Trunks at
// three depths fade into drifting fog; broad drip-tip leaves, vines and ferns
// frame the corners and nod when a drop hits them; the floor boils with
// splashes and, now and then, sheet lightning glows far behind the trees.
// A pixel scene: it draws with g.* in draw(g, t).

// ── Shapes, built once in unit size ─────────────────────────────────────

// The frame cost follows the number of points drawn, so curves are flattened
// here, once, into as few points as still look round. `arc` appends n points
// along a quadratic (three control points) or a cubic (four), after its start.
const arc = (out, c, n) => {
  for (let k = 1; k <= n; k++) {
    const t = k / n, s = 1 - t;
    if (c.length === 6) out.push(s * s * c[0] + 2 * s * t * c[2] + t * t * c[4], s * s * c[1] + 2 * s * t * c[3] + t * t * c[5]);
    else out.push(s * s * s * c[0] + 3 * s * s * t * c[2] + 3 * s * t * t * c[4] + t * t * t * c[6],
      s * s * s * c[1] + 3 * s * s * t * c[3] + 3 * s * t * t * c[5] + t * t * t * c[7]);
  }
  return out;
};
const closed = pts => {
  const p = path().moveTo(pts[0], pts[1]);
  for (let i = 2; i < pts.length; i += 2) p.lineTo(pts[i], pts[i + 1]);
  return p.close();
};

// A broad leaf 1 unit long: stem at the origin, drip tip pointing right; and
// its upper half, down to the midrib: the side that catches the light. Big
// leaves get the finer outline (n = 11), small ones the coarser (n = 5).
const leafOf = n => {
  const m = Math.ceil(n / 3), top = arc(arc([0, 0], [0, 0, .08, -.24, .46, -.36, .78, -.13], n), [.78, -.13, .9, -.04, 1, .05], m);
  const all = arc(arc(top.slice(), [1, .05, .88, .06, .77, .13], m), [.77, .13, .5, .32, .12, .22, 0, 0], n);
  const lit = arc(top.slice(), [1, .05, .5, -.03, 0, 0], m + 1);
  return { all: closed(all.slice(0, -2)), lit: closed(lit.slice(0, -2)) };
};
const LEAF = leafOf(11), LEAF_SMALL = leafOf(5);

// A fern frond 1 unit long that droops toward its tip. The stalk and every
// leaflet are one path, so a whole frond is one fill.
const FROND = (() => {
  const n = 12, droop = .22, w = .42 / n;
  const p = path().moveTo(0, -.012).lineTo(.35, .016).lineTo(.7, .099).lineTo(1, droop)
    .lineTo(.7, .117).lineTo(.35, .039).lineTo(0, .014).close();
  for (let k = 0; k < n; k++) {
    const u = (k + 1) / (n + 1), y = droop * u * u;
    const len = .02 + .27 * (u < .22 ? .5 + .5 * u / .22 : ((1 - u) / .78) ** .75);
    const lean = len * .5, tilt = 2 * droop * u * lean;
    for (let s = -1; s <= 1; s += 2) p.moveTo(u - w, y).lineTo(u + lean, y + s * len + tilt).lineTo(u + w, y).close();
  }
  return p;
})();

// Trunks in a box 1 wide and 1 tall (top at 0): one with flared roots, one
// leaner that bends a little, and a plain one for the far, thin ones.
const TRUNK_ROOTED = closed([].concat(
  arc(arc([-.34, 0], [-.34, 0, -.3, .3, -.42, .6, -.4, .82], 7), [-.4, .82, -.44, .94, -.82, 1], 4),
  arc(arc([.84, 1], [.84, 1, .47, .93, .42, .8], 4), [.42, .8, .36, .55, .44, .3, .36, 0], 7)));
const TRUNK_LEAN = closed([].concat(
  arc([-.3, 0], [-.3, 0, -.44, .35, -.24, .65, -.46, 1], 8),
  arc([.52, 1], [.52, 1, .34, .7, .48, .35, .3, 0], 8)));
const TRUNK_FAR = closed([-.3, 0, -.38, .5, -.36, .92, -.7, 1, .74, 1, .42, .92, .34, .5, .3, 0]);

// ── What is where ───────────────────────────────────────────────────────

// Rain falls in sheets, far to near, two per depth:
// [streaks per megapixel, fall px/s, streak px, width, alpha, depth].
const SHEETS = [[170, 290, 16, 1, .28, 0], [140, 350, 21, 1.1, .36, 0],
  [95, 470, 32, 1.3, .42, 1], [75, 560, 42, 1.5, .5, 1],
  [28, 760, 70, 2, .5, 2], [20, 900, 92, 2.3, .58, 2]];

// Fog banks; the first five drift behind the mid trunks, the rest in front.
const MIST = Array.from({ length: 8 }, (_, i) => ({
  back: i < 5, x: hash(i, 61), y: .42 + .42 * hash(i, 62), r: .32 + .3 * hash(i, 63),
  v: 5 + 9 * hash(i, 64), a: .07 + .06 * hash(i, 65),
}));

// Mid trunks: [x, width, base (shares of the window), flared roots, tilt].
const MID = [[.165, .034, .93, 1, .02], [.262, .024, .9, 0, -.03], [.372, .017, .885, 0, .015],
  [.648, .019, .89, 0, -.02], [.752, .028, .91, 1, .03], [.842, .036, .935, 0, -.015]];
// Leaves: [x, y, angle, size (share of the height), depth]. Dark ones behind
// in the top corners, lit ones reaching in from the sides, and broad ones
// rising from the bottom corners.
const CORNER_LEAVES = [[-.01, .03, .5, .34, 1.5], [.06, -.03, 1.15, .3, 1.5], [.16, -.04, 1.7, .22, 1.5],
  [1.01, .03, 2.64, .34, 1.5], [.94, -.03, 2, .3, 1.5], [.84, -.04, 1.45, .22, 1.5]];
const SIDE_LEAVES = [[-.012, .1, .35, .26, 2], [-.012, .22, .55, .22, 2], [-.012, .34, .25, .2, 2],
  [1.012, .08, 2.8, .27, 2], [1.012, .2, 2.55, .24, 2], [1.012, .33, 2.9, .2, 2], [1.012, .45, 2.6, .17, 2]];
const LOW_LEAVES = [[.015, 1.01, -1.25, .3, 2], [.05, 1.02, -.75, .26, 2], [0, .9, -.35, .2, 2],
  [.985, 1.01, -1.9, .3, 2], [.955, 1.02, -2.4, .27, 2], [1, .88, -2.8, .2, 2]];
// Fern clumps: [root x, root y, fronds, angle from, angle to, size, depth].
const FERNS = [[.085, 1.02, 5, -2.75, -.55, .36, 2], [.9, 1.02, 6, -2.7, -.5, .4, 2],
  [.27, 1, 3, -2.4, -.75, .17, 1], [.7, 1, 3, -2.4, -.75, .19, 1]];
// Hanging vines: [x, length (shares), thickness].
const VINES = [[.115, .52, 2.6], [.158, .34, 2], [.868, .46, 2.4], [.905, .62, 2.8], [.935, .3, 1.8]];
// Lianas draped from the canopy to the big trunks: [from x, to x, to y, sag].
const LIANAS = [[.3, .075, .4, .16], [.66, .935, .5, .2]];

const STORM = 31; // seconds between distant lightning
const LEAN = .2, TURN = .05; // the rain's slope, and how far the gusts turn it (radians)
const pulse = q => (q < 0 ? 0 : smoothstep(0, .1, q) * Math.exp(-q * 3.5));

// ── Palette, from the theme's own colors ────────────────────────────────

let COL, colKey;
const colorsOf = T => {
  const key = T.bg + T.accent + T.text;
  if (key === colKey) return COL;
  colKey = key;
  const bg = rgb(T.bg), ac = rgb(T.accent), tx = rgb(T.text);
  const mist = mix(mix(tx, ac, .3), bg, .3);
  const hazed = (c, k) => hex(mix(rgb(c), mist, k));
  const wood = shade(T.bg, -.5);
  const leafDark = shade(T.accent, -.84), leafMid = shade(T.accent, -.66), leafLight = shade(T.accent, -.42);
  return COL = {
    mist: hex(mist), clear: hex(mist) + '00', light: hex(mix(tx, ac, .35)), bolt: hex(mix(tx, ac, .12)),
    rain: [hex(mix(mist, tx, .2)), hex(mix(mist, tx, .6)), hex(mix(tx, ac, .1))],
    farWood: hazed(wood, .42), midWood: hazed(wood, .14), midLit: hazed(wood, .34),
    wood, woodLit: hazed(wood, .3), barkLit: hazed(wood, .45),
    farCanopy: hazed(leafDark, .42), midCanopy: hazed(leafDark, .16), farGround: hazed(wood, .22),
    floor: hex(mix(rgb(wood), rgb(leafDark), .45)),
    leafShade: shade(T.accent, -.87), leafDark, leafMid, leafLight,
    leaf1: hazed(leafDark, .16), leaf1Lit: hazed(leafMid, .2), leaf0: hazed(leafMid, .45), vine: shade(T.accent, -.88),
    fernDark: shade(T.accent, -.8), fernLight: shade(T.accent, -.48),
    fern1Dark: hazed(shade(T.accent, -.8), .22), fern1Light: hazed(shade(T.accent, -.55), .3),
  };
};

// ── Layout, rebuilt when the window changes size ────────────────────────

// A lumpy edge of n uneven clumps: foliage hanging from the top (dir 1) or
// the floor rising from the bottom (dir -1), deeper toward the corners.
const lumps = (W, H, seed, dir, mid, corner, wobble, bulge, n) => {
  const cuts = [0];
  for (let i = 0; i < n; i++) cuts.push(cuts[i] + .5 + hash(i, seed + 2));
  const edge = dir > 0 ? -20 : H + 20, at = i => cuts[i] / cuts[n] * (W + 40) - 20;
  const level = i => H * (mid + dir * corner * Math.abs(2 * clamp(at(i) / W, 0, 1) - 1) ** 1.5 + wobble * (hash(i, seed) - .5));
  const pts = [-20, edge, -20, level(0)];
  for (let i = 1; i <= n; i++) {
    const y0 = level(i - 1), y1 = level(i), far = dir > 0 ? Math.max(y0, y1) : Math.min(y0, y1);
    arc(pts, [at(i - 1), y0, (at(i - 1) + at(i)) / 2, far + dir * H * bulge * (.4 + hash(i, seed + 1)), at(i), y1], 4);
  }
  pts.push(W + 20, edge);
  return closed(pts);
};

let LAY;
const layoutOf = (W, H) => {
  if (LAY && LAY.W === W && LAY.H === H) return LAY;
  const f = clamp(H / 800, .65, 1.4);
  const far = [];
  for (let i = 0; i < 15; i++) {
    const d = hash(i, 12);
    far.push({ x: W * (i + .15 + .7 * hash(i, 11)) / 15, w: W * (.011 + .013 * d) * (hash(i, 13) < .5 ? -1 : 1),
      h: H * (.79 + .06 * d) + 10, a: .3 + .25 * d, tilt: .1 * (hash(i, 14) - .5) });
  }
  far.sort((a, b) => a.a - b.a);
  const mid = MID.map(m => ({ x: W * m[0], w: Math.max(W * m[1], 14), h: H * m[2] + 10, rooted: !!m[3], tilt: m[4], lit: m[0] < .6 }));
  const near = [
    { x: W * .05, w: Math.max(W * .085, 64), h: H * 1.03 + 10, left: true },
    { x: W * .965, w: Math.max(W * .11, 80), h: H * 1.04 + 10, left: false },
  ];
  const bark = [], sheen = [];
  near.forEach((s, ti) => {
    for (let j = 0; j < 5; j++) {
      const pts = [], bx = s.x + s.w * (-.28 + .14 * j + .06 * (hash(ti, j, 31) - .5));
      for (let q = 0; q <= 9; q++) pts.push(bx + s.w * .07 * (hash(ti, j * 16 + q, 32) - .5), -10 + s.h * .9 * q / 9);
      const lit = (j >= 3) === s.left;
      bark.push({ pts, lit, w: 1 + 1.5 * hash(ti, j, 33) });
      if (lit || j === 2) sheen.push({ x: bx, o: hash(ti, j, 34), v: .16 + .12 * hash(ti, j, 35) });
    }
  });

  const leaves = [], drips = [];
  const leaf = (id, x, y, size, angle, tone, hangs) => {
    // The lit half faces the gap in the canopy, up and a little right of centre.
    const lx = W * .6 - x, ly = -H * .1 - y;
    const s = { x, y, size, angle, tone, id, flip: Math.sin(angle) * lx - Math.cos(angle) * ly >= 0 ? 1 : -1,
      rate: .45 + .5 * hash(id, 26), phase: hash(id, 27), bright: hash(id, 28) < .35, shape: size > 110 ? LEAF : LEAF_SMALL,
      tx: x + size * Math.cos(angle), ty: y + size * Math.sin(angle) };
    leaves.push(s);
    if (hangs && tone === 2) drips.push(s);
  };
  for (let i = 0; i < 22; i++) {
    const u = (i + hash(i, 21)) / 22, edge = Math.abs(2 * u - 1) ** 1.6;
    const tone = edge > .42 ? (hash(i, 22) < .65 ? 2 : 1) : edge > .12 ? 1 : 0;
    const angle = Math.PI / 2 + (hash(i, 23) - .5) * 1.2 + (u < .5 ? -.3 : .3) * edge;
    leaf(i, u * W, H * (-.03 + .05 * edge * hash(i, 24)), H * (.07 + .2 * edge) * (.7 + .6 * hash(i, 25)), angle, tone, true);
  }
  [CORNER_LEAVES, SIDE_LEAVES, LOW_LEAVES].forEach((set, k) =>
    set.forEach((s, i) => leaf(40 + k * 20 + i, W * s[0], H * s[1], H * s[3], s[2], s[4], k === 1)));
  leaves.sort((a, b) => a.tone - b.tone);

  const fronds = [];
  FERNS.forEach((c, ci) => {
    for (let j = 0; j < c[2]; j++) {
      const id = 400 + ci * 16 + j, angle = lerp(c[3], c[4], (j + .2 + .6 * hash(id, 21)) / c[2]);
      fronds.push({ x: W * c[0] + H * .03 * (hash(id, 22) - .5), y: H * c[1], size: H * c[5] * (.7 + .5 * hash(id, 24)),
        angle, tone: c[6], id, flip: Math.cos(angle) < 0 ? -1 : 1, rate: .4 + .5 * hash(id, 26), phase: hash(id, 27) });
    }
  });
  fronds.sort((a, b) => a.tone - b.tone);

  // Rain sheets: every streak of a strip is one path. The strip is stacked
  // four times and slides down the wind's slope inside a frame that the
  // gusts turn a little; it is big enough to cover the window at any turn.
  const hw = W / 2 + TURN * H / 2 + 10, hh = H / 2 + TURN * W / 2 + 10;
  const sheets = SHEETS.map((s, i) => {
    const th = Math.ceil(2 * hh / (i % 2 ? 2.8 : 3)), len = s[2] * f, tw = 2 * hw + LEAN * (4 * th + len * 1.4);
    const n = Math.round(s[0] * tw * th / 1e6), p = path();
    for (let k = 0; k < n; k++) {
      const x = hash(k, i, 1) * tw, y = hash(k, i, 2) * th, l = len * (.6 + .8 * hash(k, i, 3));
      p.moveTo(x, y).lineTo(x - LEAN * l, y + l);
    }
    return { p, th, v: s[1] * f, w: s[3], a: s[4], depth: s[5], o: hash(i, 4) * th };
  });

  return LAY = { W, H, f, far, mid, near, bark, sheen, leaves, drips, fronds, sheets, hw, hh,
    farCanopy: lumps(W, H, 71, 1, .05, .08, .03, .045, 22), midCanopy: lumps(W, H, 73, 1, .03, .2, .05, .05, 16),
    farGround: lumps(W, H, 77, -1, .875, .055, .02, .025, 18), ground: lumps(W, H, 79, -1, .958, .05, .014, .016, 14) };
};

// ── Drawing ─────────────────────────────────────────────────────────────

const pour = (g, Y, depth, turn, t, color, gain) => {
  for (let i = 0; i < Y.sheets.length; i++) {
    const S = Y.sheets[i];
    if (S.depth !== depth) continue;
    const a = S.a * gain * (.85 + .15 * noise(t * .23, i * 3.1)), d = (t * S.v + S.o) % S.th;
    g.translate(Y.W / 2, Y.H / 2);
    g.rotate(turn);
    g.translate(-Y.hw - LEAN * d, d - Y.hh - S.th);
    for (let j = 0; j < 4; j++) {
      S.p.stroke(color, a, S.w);
      g.translate(-LEAN * S.th, S.th);
    }
    g.resetTransform();
  }
};

const mist = (g, t, W, H, back, color) => {
  for (let i = 0; i < MIST.length; i++) {
    const m = MIST[i];
    if (m.back !== back) continue;
    const r = m.r * H, span = W + 2 * r;
    const x = span - (m.x * span + t * m.v) % span - r; // drifting with the wind
    g.glow(x, m.y * H + 14 * noise(i * 5.1, t * .07), r, color, m.a * (.75 + .25 * Math.sin(t * .13 + i * 2.1)));
  }
};

SCENES['heavy-rain-forest'] = {
  draw(g, t) {
    const W = g.width, H = g.height, C = colorsOf(g.theme), Y = layoutOf(W, H), f = Y.f;
    // The wind: gusts lean the rain and shake the leaves harder.
    const gust = .5 + .5 * noise(t * .09, 7.7), turn = TURN * (2 * gust - 1), shake = .6 + .8 * gust;
    // Sheet lightning: two soft pulses, far away.
    const st = t + 11.1, strike = Math.floor(st / STORM), sp = st - strike * STORM;
    const flash = sp < 3 ? pulse(sp) + .7 * pulse(sp - .32) : 0, gain = 1 + .5 * flash;

    // Light falling through a gap in the canopy, and the lightning behind it all.
    g.glow(W * .6, -H * .06, H * .8, C.light, .2);
    if (flash > .01) {
      const side = hash(strike, 9) < .5 ? .12 + .22 * hash(strike, 10) : .66 + .22 * hash(strike, 10);
      g.glow(W * side, H * .18, Math.max(W, H) * .6, C.bolt, .34 * flash);
    }

    // Far: pale trunks rising into pale foliage, their feet lost in fog.
    for (let i = 0; i < Y.far.length; i++) {
      const s = Y.far[i];
      g.translate(s.x, -10);
      g.rotate(s.tilt);
      g.scale(s.w, s.h);
      TRUNK_FAR.fill(C.farWood, s.a);
      g.resetTransform();
    }
    Y.farCanopy.fill(C.farCanopy, .55);
    g.gradient(0, H * .55, W, H * .35, 180, C.clear, C.mist, .22);
    mist(g, t, W, H, true, C.mist);
    pour(g, Y, 0, turn, t, C.rain[0], gain);

    // Mid: darker trunks, rounder, lit from the gap.
    for (let i = 0; i < Y.mid.length; i++) {
      const s = Y.mid[i];
      g.translate(s.x, -10);
      g.rotate(s.tilt);
      g.scale(s.w, s.h);
      (s.rooted ? TRUNK_ROOTED : TRUNK_LEAN).fillGradient(90, s.lit ? C.midWood : C.midLit, s.lit ? C.midLit : C.midWood, .82);
      g.resetTransform();
    }
    Y.midCanopy.fill(C.midCanopy, .85);
    Y.farGround.fill(C.farGround, .8);
    g.gradient(0, H * .6, W, H * .32, 180, C.clear, C.mist, .12);
    mist(g, t, W, H, false, C.mist);
    pour(g, Y, 1, turn, t, C.rain[1], gain);

    // Near: the wet floor, the two big trunks with water running down them.
    Y.ground.fill(C.floor, .98);
    for (let i = 0; i < 7; i++) {
      const w = W * (.05 + .1 * hash(i, 37));
      g.rect(W * (.2 + .6 * hash(i, 38)) - w / 2, H * (.966 + .028 * hash(i, 39)), w, 2 * f, C.mist,
        .1 + .08 * noise(i * 3.3, t * .6), f);
    }
    for (let i = 0; i < Y.near.length; i++) {
      const s = Y.near[i];
      g.translate(s.x, -10);
      g.scale(s.w, s.h);
      TRUNK_ROOTED.fillGradient(90, s.left ? C.wood : C.woodLit, s.left ? C.woodLit : C.wood, .98);
      g.resetTransform();
    }
    for (let i = 0; i < Y.bark.length; i++) {
      const b = Y.bark[i];
      g.polyline(b.pts, b.lit ? C.barkLit : C.wood, b.lit ? .3 : .5, b.w);
    }
    for (let i = 0; i < Y.sheen.length; i++) {
      const s = Y.sheen[i], y = (s.o + t * s.v) % 1 * H * .9;
      g.line(s.x, y, s.x, y + 30 * f, C.rain[1], .3, 1.2);
    }

    // Lianas and vines, pushed by the gusts.
    const push = (.5 - gust) * 46 * f;
    for (let i = 0; i < LIANAS.length; i++) {
      const l = LIANAS[i], sway = 10 * f * shake * noise(i * 6.1, t * .25);
      g.polyline(arc([W * l[0], -10], [W * l[0], -10, W * (l[0] + l[1]) / 2 + push * .4 + sway,
        H * (l[2] * .5 + l[3]) + sway * .5, W * l[1], H * l[2]], 10), C.vine, .95, 3.2 * f);
    }
    for (let i = 0; i < VINES.length; i++) {
      const v = VINES[i], x0 = W * v[0], len = H * v[1], pts = [];
      for (let s = 0; s <= 8; s++) {
        const u = s / 8;
        pts.push(x0 + u ** 1.5 * (push + 20 * f * shake * noise(i * 4.3, u * 1.2 - t * .22)), len * u - 10);
      }
      g.polyline(pts, C.vine, .95, v[2] * f);
      for (let s = 3; s <= 7; s += 2) {
        const right = ((s - 1) / 2 + i) % 2 === 0, size = (17 + 10 * hash(i, s, 51)) * f;
        g.translate(pts[s * 2], pts[s * 2 + 1]);
        g.rotate((right ? .7 : 2.44) + .25 * shake * noise(i * 2.9 + s, t * .5));
        g.scale(size, right ? size : -size);
        LEAF_SMALL.all.fillGradient(180, C.leafMid, C.leafDark, .95);
        g.resetTransform();
      }
    }

    // Leaves, far to near: each sways, and nods when a drop hits it.
    for (let i = 0; i < Y.leaves.length; i++) {
      const s = Y.leaves[i], p = (t * s.rate + s.phase) % 1;
      const nod = Math.exp(-p * 6) * Math.sin(p * 26) * .09 * Math.cos(s.angle);
      g.translate(s.x, s.y);
      g.rotate(s.angle + nod + .05 * shake * noise(s.id * 1.7, t * .4));
      g.scale(s.size, s.size * s.flip);
      if (s.tone === 2) {
        s.shape.all.fill(C.leafDark, .97);
        s.shape.lit.fill(s.bright ? C.leafLight : C.leafMid, .9);
      } else if (s.tone === 1.5) s.shape.all.fill(C.leafShade, .97);
      else if (s.tone === 1) {
        s.shape.all.fill(C.leaf1, .9);
        s.shape.lit.fill(C.leaf1Lit, .7);
      } else s.shape.all.fill(C.leaf0, .55);
      g.resetTransform();
    }
    for (let i = 0; i < Y.fronds.length; i++) {
      const s = Y.fronds[i], p = (t * s.rate + s.phase) % 1;
      const nod = Math.exp(-p * 6) * Math.sin(p * 26) * .05 * Math.cos(s.angle);
      g.translate(s.x, s.y);
      g.rotate(s.angle + nod + .06 * shake * noise(s.id * 2.3, t * .3));
      g.scale(s.size, s.size * s.flip);
      if (s.tone === 2) FROND.fillGradient(90, C.fernDark, C.fernLight, .96);
      else FROND.fillGradient(90, C.fern1Dark, C.fern1Light, .8);
      g.resetTransform();
    }

    // Splashes all over the floor, and rings spreading where it is wettest.
    const wet = C.rain[2];
    for (let i = 0; i < 26; i++) {
      const c = t * (1.6 + 1.2 * hash(i, 41)) + hash(i, 42), n = Math.floor(c), p = c - n;
      const v = hash(i, n, 44), x = hash(i, n, 43) * W, y = H * (.9 + .095 * v);
      const s = (.7 + .9 * v) * f, a = (1 - p) * (1 - p), up = (18 * p - 28 * p * p) * s;
      const rx = (2.5 + 10 * p) * s, ry = (1 + 2.2 * p) * s;
      g.rect(x - rx, y - ry, rx * 2, ry * 2, wet, .55 * a, ry);
      g.line(x - (2 + 7 * p) * s, y - up, x - (3.5 + 9 * p) * s, y - up - 3 * s, wet, .7 * a, 1.2);
      g.line(x + (2 + 6 * p) * s, y - up * .8, x + (3.5 + 8 * p) * s, y - up * .8 - 3 * s, wet, .7 * a, 1.2);
    }
    for (let i = 0; i < 4; i++) {
      const c = t * (.45 + .2 * hash(i, 46)) + hash(i, 47), n = Math.floor(c), p = c - n;
      const rx = (6 + 44 * p) * f;
      g.path().ellipse(W * (.24 + .52 * hash(i, n, 48)), H * (.968 + .02 * hash(i, n, 49)), rx, rx * .24)
        .stroke(wet, .34 * (1 - p), 1);
    }

    // In front of everything: the nearest rain, and the drops the leaves let go.
    pour(g, Y, 2, turn, t, C.rain[2], gain);
    for (let i = 0; i < Y.drips.length; i++) {
      const s = Y.drips[i], p = (t * s.rate + s.phase) % 1;
      if (p < .1) continue;
      const q = (p - .1) / s.rate, y = s.ty + 430 * f * q * q;
      if (y < H) g.line(s.tx, y, s.tx, y - 5 - 30 * f * q, wet, .7, 1.6);
    }
  },
};
