const CARP_R = [1.8, 2.8, 3.4, 3.8, 3.9, 3.9, 3.7, 3.4, 3, 2.6, 2.2, 1.8, 1.4, 1.1, .9, .8], CARP_LEN = CARP_R.length + 5;
const CARP_PAL = (() => {
  const p = {
    w: { bg: '#f3eee5', fg: '#a59f94', a: .95 }, r: { bg: '#de3a2a', fg: '#6e140c', a: .95 }, k: { bg: '#1f1c1b', fg: '#6a6560', a: .95 },
    g: { bg: '#f2b52c', fg: '#7a5208', a: .95 }, l: { bg: '#f8d769', fg: '#8a6110', a: .95 }, e: { bg: '#120c0a', fg: '#5a504a', a: .97 },
    f: { bg: '#e6e2d8', fg: '#9a948a', a: .78 }, F: { bg: '#f5cc4f', fg: '#8a6110', a: .8 },
  };
  for (const k of 'wrkgl') p[k.toUpperCase() + '_'] = { ...p[k], bg: shade(p[k].bg, -.16) };
  return p;
})();
const CARP_KINDS = [
  { base: 'w', fin: 'f', spots: [[2, .6, 1.3, 'r'], [5.5, 1.6, 1.9, 'r'], [9.5, -1.3, 1.8, 'r'], [13, .8, 1.2, 'r']] },
  { base: 'w', fin: 'f', spots: [[1, 0, 1.5, 'r'], [3.5, -1.6, 1.9, 'k'], [6, 1.2, 2.2, 'r'], [8, 2, 1.6, 'k'], [10, -1, 2, 'r'], [12, -.6, 1.6, 'k'], [14.5, .4, 1.2, 'k']] },
  { base: 'g', fin: 'F', spots: [] },
];
const CARP_LOOPS = [[.74, .3, .15, .17, 1, 1], [.26, .42, .13, .24, 1, -1], [.56, .66, .2, .12, 1, -1]];
const carpPath = (cols, rows, i, s) => {
  const [mx, my, rx, ry, k, dir] = CARP_LOOPS[i];
  return [SIDE + (cols - SIDE) * (mx + rx * Math.cos(s * k * dir + i * 2)), rows * (my + ry * Math.sin(s * dir + i * 2))];
};
// (indexed loops over flat arrays and no closures or spreads per cell:
// QuickJS has no JIT, and the field runs for every cell of every carp)
const carp = (cols, rows, t, i) => {
  const z = Math.min(.75, Math.max(.5, (cols - SIDE) / 90));
  let s = t * (.06 + i * .01);
  const [mx, my, rx, ry, kk, dir] = CARP_LOOPS[i], W = cols - SIDE;
  const first = carpPath(cols, rows, i, s), xs = [first[0]], ys = [first[1]];
  for (let n = 0; xs.length < CARP_LEN && n < 20000; n++) {
    s -= .002;
    const qx = SIDE + W * (mx + rx * Math.cos(s * kk * dir + i * 2)), qy = rows * (my + ry * Math.sin(s * dir + i * 2));
    if (Math.hypot(qx - xs[xs.length - 1], qy - ys[ys.length - 1]) >= z) { xs.push(qx); ys.push(qy); }
  }
  const L = xs.length, nxs = [], nys = [];
  for (let k = 0; k < L; k++) {
    const a = Math.max(0, k - 1), b = Math.min(L - 1, k + 1);
    const ax = xs[a], ay = ys[a], bx = xs[b], by = ys[b], d = Math.hypot(ax - bx, ay - by) || 1;
    nxs.push(-(ay - by) / d); nys.push((ax - bx) / d);
  }
  const ox = Math.min(...xs) - 6, oy = Math.min(...ys) - 6;
  const kind = CARP_KINDS[i], P = CARP_PAL, spots = kind.spots;
  const wave = Math.sin(t * 3.2 + i * 2) * 1.3;
  const swish = u => wave * Math.max(0, u - 9) / 11;
  const paddle = 4.8 + .7 * Math.sin(t * 2.4 + i);
  const RL = CARP_R.length;
  const w = Math.ceil(Math.max(...xs) - ox + 7), h = Math.ceil(Math.max(...ys) - oy + 7);
  // The nearest spine point of each cell (the first, on a tie), found from
  // the points outward: nothing of the carp reaches 8 body units (z) from
  // its spine, so only cells that close are measured.
  const reach = 8.5 * z, near = new Array(w * h).fill(-1), dist = new Array(w * h).fill(Infinity);
  for (let j = 0; j < L; j++) {
    const gx0 = Math.max(0, Math.floor(xs[j] - reach - ox - .5)), gx1 = Math.min(w - 1, Math.ceil(xs[j] + reach - ox - .5));
    const gy0 = Math.max(0, Math.floor(ys[j] - reach - oy - .5)), gy1 = Math.min(h - 1, Math.ceil(ys[j] + reach - oy - .5));
    for (let gy = gy0; gy <= gy1; gy++)
      for (let gx = gx0; gx <= gx1; gx++) {
        const ex = ox + gx + .5 - xs[j], ey = oy + gy + .5 - ys[j], e = ex * ex + ey * ey, c = gy * w + gx;
        if (e < dist[c]) { dist[c] = e; near[c] = j; }
      }
  }
  return {
    x: ox, y: oy, w, h, key: i, shadow: '#0b3430',
    field: (gx, gy) => {
      const c = gy * w + gx, u = near[c], d2 = dist[c];
      if (u < 0 || d2 > reach * reach) return;
      const wx = ox + gx + .5, wy = oy + gy + .5;
      const d = Math.sqrt(d2) / z;
      const nx = nxs[u], ny = nys[u], dx = (wx - xs[u]) / z, dy = (wy - ys[u]) / z;
      const v = dx * nx + dy * ny - swish(u), av = Math.abs(v), sx = u + i * 40, sy = Math.round(v * 1.5);
      if (u < RL && av <= CARP_R[u] && d <= CARP_R[u] + 1) {
        if (u >= 1 && u <= 2 && Math.abs(av - 1.8) < .55) return { c: P.e, sx, sy };
        let key = kind.base;
        for (let k = 0; k < spots.length; k++) {
          const sp = spots[k];
          if (Math.hypot(u - sp[0], v - sp[1]) < sp[2]) { key = sp[3]; break; }
        }
        if (kind.base === 'g' && av < .9 && u > 1) key = 'l';
        return { c: av > CARP_R[u] - .8 ? P[key.toUpperCase() + '_'] : P[key], sx, sy };
      }
      if (u >= RL) {
        const a = u - RL + (u === L - 1 ? Math.max(0, dy * nx - dx * ny) : 0);
        if (av <= .7 + Math.min(a, 4.5) * .5 && a <= 4 + av * .8 && !(a > 4 && av < (a - 4) * 1.4 + .5)) return { c: P[kind.fin], sx, sy };
      }
      if (u >= 3 && u <= 8 && ((u - 5.5) / 2.2) ** 2 + ((av - paddle) / 1.6) ** 2 <= 1) return { c: P[kind.fin], sx, sy };
      if (u >= 9 && u <= 12 && ((u - 10.5) / 1.3) ** 2 + ((av - 3) / 1.1) ** 2 <= 1) return { c: P[kind.fin], sx, sy };
    },
  };
};
const LILIES = [[.8, .06, 4.2, 2.4], [.95, .14, 6.5, 2], [.99, .42, 5, 2.8], [.01, .55, 5.5, .2], [.2, .97, 4.8, -1.6], [.04, .95, 6.5, -.9], [.97, .95, 5.5, -2.2]];
const LOTUS = [[.82, .08, 3.2], [.18, .87, 3.2]];
const LILY_PAL = {
  pad: { bg: '#5c9a43', fg: '#2c5520', a: .93 }, rim: { bg: '#3f7a31', fg: '#1d3d15', a: .93 }, vein: { bg: '#86c066', fg: '#3a6a2a', a: .93 },
  petal: { bg: '#f28bb8', fg: '#8a2d55', a: .95 }, inner: { bg: '#f9c3da', fg: '#a2466e', a: .95 }, heart: { bg: '#f6d03f', fg: '#7a5a08', a: .97 },
  shadow: { bg: '#0b3430', fg: '#0b3430', ch: '', a: .35 },
};
const lilyAt = (x, y, cols, rows, t) => {
  const W = cols - SIDE, px = x + .5, py = y + .5;
  // (each shape is skipped by its box first: most cells are far from all of them)
  for (let k = 0; k < LOTUS.length; k++) {
    const fx = LOTUS[k][0], fy = LOTUS[k][1], r = LOTUS[k][2];
    const cx = SIDE + fx * W, cy = fy * rows, dx = px - cx, dy = py - cy;
    if (dx > r * 1.1 || dx < -r * 1.1 || dy > r * 1.1 || dy < -r * 1.1) continue;
    const d = Math.hypot(dx, dy), th = Math.atan2(dy, dx);
    const p = r * (.55 + .45 * Math.abs(Math.cos(4 * th + fx * 9))) * (1 + .07 * Math.sin(t * .8 + fx * 5));
    if (d < .9) return LILY_PAL.heart;
    if (d < p * .55) return LILY_PAL.inner;
    if (d < p) return LILY_PAL.petal;
  }
  for (let k = 0; k < LILIES.length; k++) {
    const fx = LILIES[k][0], fy = LILIES[k][1], r = LILIES[k][2], notch = LILIES[k][3];
    const cx = SIDE + fx * W, cy = fy * rows, dx = px - cx, dy = py - cy;
    if (dx > r || dx < -r || dy > r || dy < -r) continue;
    const d = Math.hypot(dx, dy);
    if (d > r) continue;
    const th = Math.atan2(dy, dx), off = Math.abs(((th - notch) % (Math.PI * 2) + Math.PI * 3) % (Math.PI * 2) - Math.PI);
    if (off < .3 && d > .4) continue;
    if (d > r - .8) return LILY_PAL.rim;
    const spoke = Math.abs(((((th - notch) * 11 / (Math.PI * 2)) % 1) + 1) % 1 - .5);
    return d < .8 || (d > 1.2 && spoke > .5 - .35 / d) ? LILY_PAL.vein : LILY_PAL.pad;
  }
};

// What never changes for a window size, per cell (y * cols + x): the deep
// water or a loose letter as the object to return, a twinkling star's seed
// as a number, or nothing; and the ripples' sparkle odds.
let still = { cols: 0, rows: 0, side: -1, rest: [], sparkle: [] };
const stillOf = (cols, rows) => {
  if (still.cols !== cols || still.rows !== rows || still.side !== SIDE) {
    const rest = [], sparkle = [];
    for (let y = 0; y < rows; y++)
      for (let x = 0; x < cols; x++) {
        const deep = ell(x, y, SIDE + (cols - SIDE) * .5, rows * .45, (cols - SIDE) * .2, rows * .28);
        if (deep < 1) rest.push({ bg: '#0d3a38', fg: '#0d3a38', ch: '', a: .45 * (1 - deep) });
        else if (hash(x, y, 71) < .03) rest.push({ ch: 'abcdeghkmnopqtu_.*'[Math.floor(hash(x, y, 72) * 18)], fg: '#cfeee6', a: .2 });
        else { const seed = hash(x, y, 9); rest.push(seed < .004 ? seed : undefined); }
        sparkle.push(hash(x, y, 63));
      }
    still = { cols, rows, side: SIDE, rest, sparkle };
  }
  return still;
};

// What changes every frame, worked out once per frame instead of per cell:
// lilyAt for every cell from (-1, -1) (only inside the flowers' and pads'
// boxes: everywhere else it's nothing), the ripples' cells and where the
// drifting petals are.
let pond = { t: NaN, cols: 0, rows: 0, side: -1 };
const pondAt = (cols, rows, t) => {
  if (pond.t !== t || pond.cols !== cols || pond.rows !== rows || pond.side !== SIDE) {
    const W = cols - SIDE, w = cols + 1, lilies = new Array(w * (rows + 1)).fill(undefined);
    const mark = (cx, cy, r) => {
      const x0 = Math.max(-1, Math.floor(cx - r - 1)), x1 = Math.min(cols - 1, Math.ceil(cx + r));
      const y0 = Math.max(-1, Math.floor(cy - r - 1)), y1 = Math.min(rows - 1, Math.ceil(cy + r));
      for (let y = y0; y <= y1; y++)
        for (let x = x0; x <= x1; x++) {
          const i = (y + 1) * w + x + 1;
          if (lilies[i] === undefined) lilies[i] = lilyAt(x, y, cols, rows, t) ?? null;
        }
    };
    for (const [fx, fy, r] of LOTUS) mark(SIDE + fx * W, fy * rows, r * 1.1);
    for (const [fx, fy, r] of LILIES) mark(SIDE + fx * W, fy * rows, r);
    // Each cell a ripple draws (the first ripple, where two do), by y * cols + x.
    const st = stillOf(cols, rows), rings = new Array(cols * rows).fill(undefined);
    for (let i = 0; i < 5; i++) {
      const rx = SIDE + hash(i, 61) * W, ry = hash(i, 62) * rows, rr = (t * 1.6 + i * 3.7) % 10;
      const ring = { ch: 'o', fg: '#d6f1e8', a: .4 * (1 - rr / 10) };
      const x0 = Math.max(0, Math.ceil(rx - rr - .5)), x1 = Math.min(cols - 1, Math.floor(rx + rr + .5));
      const y0 = Math.max(0, Math.ceil(ry - rr - .5)), y1 = Math.min(rows - 1, Math.floor(ry + rr + .5));
      for (let y = y0; y <= y1; y++)
        for (let x = x0; x <= x1; x++) {
          const here = y * cols + x;
          if (rings[here] !== undefined) continue;
          const d = Math.hypot(x - rx, y - ry);
          if ((Math.abs(d - rr) < .5 || Math.abs(d - rr + 2.2) < .5) && st.sparkle[here] < .7) rings[here] = ring;
        }
    }
    pond = { t, cols, rows, side: SIDE, lilies, rings, px: Math.floor(t * .3), py: Math.floor(t * .12), still: st };
  }
  return pond;
};
const PETAL = { bg: '#f4b6cc', fg: '#8a2d55', a: .85 };

SCENES['koi-pond'] = {
  cell: (x, y, cols, rows, t) => {
    const p = pondAt(cols, rows, t), w = cols + 1, at = p.lilies;
    const lily = at[(y + 1) * w + x + 1];
    if (lily) return lily;
    if (at[y * w + x]) return LILY_PAL.shadow;
    if (hash(x - p.px, y + p.py, 77) < .004) return PETAL;
    const here = y * cols + x, ring = p.rings[here];
    if (ring) return ring;
    const rest = p.still.rest[here];
    if (typeof rest !== 'number') return rest;
    // twinkle(x, y, t, '#e8fbf6', .004), its seed looked up
    return { ch: rest < .004 / 3 ? '+' : '.', fg: '#e8fbf6', a: .2 + .5 * (.5 + .5 * Math.sin(t * (1 + rest * 200) + rest * 1000)) };
  },
  sprites: (cols, rows, t) => [0, 1, 2].map(i => carp(cols, rows, t, i)),
};
