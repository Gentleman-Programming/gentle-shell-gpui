const CABIN_LIT = ['............CC....', '.......NNNNNCC....', '.....NNNNNNNNNN...', '...NNNNNNNNNNNNNN.',
  '.NNNRRRRRRRRRRRNNN', '..LLLLLLLLLLLLLLL.', '..lYyYlLLLLLLDDDl.', '..LyyyLLLLLLLDDDL.', '..lYyYlLLLLLLDdDl.',
  '..lllllllllllDDDl.', 'NNNNNNNNNNNNNNNNNN'];
const CABIN_ARTS = [CABIN_LIT, CABIN_LIT.map((r, y) => (y > 5 && y < 9 ? r.replace(/Y/g, 'Z') : r))];
const CABIN_PAL = {
  N: { bg: '#e8f0fb', fg: '#9fb4d4', a: .95 }, C: { bg: '#3a2a24', fg: '#1a120e', a: .95 }, R: { bg: '#2a1c18', fg: '#120b08', a: .95 },
  L: { bg: '#5a3b26', fg: '#2e1e12', a: .95 }, l: { bg: '#4a2f1e', fg: '#24160c', a: .95 }, D: { bg: '#3a2516', fg: '#1a1008', a: .95 },
  d: { bg: '#e0a458', fg: '#5a3a10', a: .95 }, y: { bg: '#5a3b26', fg: '#2e1e12', a: .95 },
  Y: { bg: '#ffd38a', fg: '#c47a2a', a: 1 }, Z: { bg: '#f6b860', fg: '#a8601c', a: 1 },
};
const PINE = ['....N....', '...NGN...', '..GGGGG..', '...GNG...', '..NGGGN..', '.GGGGGGG.', '..GGNGG..', '.NGGGGGGN',
  'GGGGGGGGG', '....T....', '....T....'];
const sway = (art, k) => art.map((r, y) => (y < 4 ? (k > 0 ? '.' + r.slice(0, -1) : r.slice(1) + '.') : r));
const PINES = [PINE, sway(PINE, 1), PINE, sway(PINE, -1)];
const PINE_PAL = {
  G: { bg: '#1f3a35', fg: '#0d1e1b', a: .95 }, N: { bg: '#dbe6f6', fg: '#8ea2c4', a: .92 }, T: { bg: '#3a2516', fg: '#1a1008', a: .95 },
};
const TREES = [[.34, 1], [.78, .7], [.86, 1], [.94, .8]];
const GROUND = .84;
const groundAt = (x, rows) => Math.round(rows * GROUND + Math.sin(x * .09) * 1.2);
const cabinAt = (cols, rows) => ({ x: Math.round(cols * .05), y: groundAt(Math.round(cols * .05) + 9, rows) - 10 });
const peak = (x, cols, rows) => Math.max(0,
  rows * .34 - Math.abs(x - cols * .1) * .9, rows * .26 - Math.abs(x - cols * .24) * 1.1,
  rows * .38 - Math.abs(x - cols * .9) * .85, rows * .22 - Math.abs(x - cols * .74) * 1.2);

// What only the window size decides, per column: the ground's and the
// ridge's rows, and below which row a peak wears snow (Infinity: none).
let land = { cols: 0, rows: 0 };
const landOf = (cols, rows) => {
  if (land.cols !== cols || land.rows !== rows) {
    const ground = [], ridge = [], cap = [];
    for (let x = 0; x < cols; x++) {
      const p = peak(x, cols, rows), r = Math.round(rows * GROUND - p);
      ground.push(groundAt(x, rows)); ridge.push(r); cap.push(p > 6 ? r + 2 + hash(x, 13) * 2 : -Infinity);
    }
    land = { cols, rows, ground, ridge, cap, cabin: cabinAt(cols, rows) };
  }
  return land;
};
// What the frame's time decides, per row: where each snowfall's flakes
// sway to and which of their rows they're on; and the smoke's middle and
// half width by its height above the chimney.
let sky = { t: NaN, cols: 0, rows: 0 };
const skyAt = (cols, rows, t) => {
  if (sky.t !== t || sky.cols !== cols || sky.rows !== rows) {
    const sway31 = [], row31 = [], sway33 = [], row33 = [], smokeRow = [], mid = [];
    for (let y = 0; y < rows; y++) {
      sway31.push(Math.round(Math.sin(y * .3 + t * .5 + 31) * 1.5)); row31.push(Math.floor(y - t * 3.2));
      sway33.push(Math.round(Math.sin(y * .3 + t * .5 + 33) * 1.5)); row33.push(Math.floor(y - t * 1.6));
      smokeRow.push(Math.floor(y + t * 1.6));
    }
    const cx = landOf(cols, rows).cabin.x;
    for (let dy = 0; dy < 12; dy++) mid.push(cx + 12.5 + Math.sin(t * .8 - dy * .5) * 1.2 + dy * .45);
    sky = { t, cols, rows, sway31, row31, sway33, row33, smokeRow, mid };
  }
  return sky;
};
const SNOW = { bg: '#3d4d6e', fg: '#56688c', a: .85 }, CAP = { bg: '#b8c7df', fg: '#8195b8', a: .7 };
const ROCK = { bg: '#18233d', fg: '#222f4d', a: .9 };
const FLAKE = { ch: '*', fg: '#ffffff', a: .7 }, DUST = { ch: '.', fg: '#dfe8f6', a: .45 };

SCENES['snow-cabin'] = {
  cell: (x, y, cols, rows, t) => {
    const l = landOf(cols, rows);
    if (y >= l.ground[x]) {
      if (hash(x, y, 21) < .02) return { ch: '*', fg: '#ffffff', a: .3 + .5 * Math.sin(t * 2 + x * 7) ** 2 };
      return SNOW;
    }
    const ridge = l.ridge[x];
    if (y >= ridge) return y < l.cap[x] ? CAP : ROCK;
    const s = skyAt(cols, rows, t), dy = l.cabin.y + 1 - y;
    if (dy > 0 && dy < 12) {
      if (Math.abs(x - s.mid[dy]) <= 1 + dy * .12 && hash(x, s.smokeRow[y], 17) < .55)
        return { ch: dy < 4 ? 'o' : '~', fg: '#c9d3e6', a: .4 * (1 - dy / 12) };
    }
    if (hash(x + s.sway31[y], s.row31[y], 31) < .012) return FLAKE;
    if (hash(x + s.sway33[y], s.row33[y], 33) < .02) return DUST;
    if (y < rows * .45) return twinkle(x, y, t, '#e6edf8', .01);
  },
  sprites: (cols, rows, t) => {
    const c = cabinAt(cols, rows);
    return [
      { art: frame(CABIN_ARTS, t, 1.6), pal: CABIN_PAL, key: 1, x: c.x, y: c.y, shadow: '#0a1020',
        glow: { r: 7, color: '#ffb85c', a: .32 + .06 * Math.sin(t * 3) } },
      ...TREES.map(([fx, s], i) => ({ art: frame(PINES, t, .8, i * 1.3), pal: PINE_PAL, key: 10 + i, a: .6 + .4 * s,
        x: Math.round(cols * fx), y: groundAt(Math.round(cols * fx) + 4, rows) - 11 + Math.round((1 - s) * 3), halo: '#dfe8f6' })),
    ];
  },
};
