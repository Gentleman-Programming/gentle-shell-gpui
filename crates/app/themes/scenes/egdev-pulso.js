// EGDEV Pulso: the egdev design system as a place. Graphite blocks stand on
// an isometric floor like a city of tokens and rise and settle with a spring;
// one red cube floats over them with its halo, the single red signature of
// the view. Beams cross the dark at 315 degrees and red rhombi drift along
// them, as in the system's own ambient background.
// Colors, angles and timings are the system's tokens (theme.css).
// A pixel scene: it draws with g.* in draw(g, t).

const HALO = '#b40a1e', BEAM = '#950e20';
const ROMBO = '#e6001a', ROMBO_GLOW = '#ff2244', NEON = '#FF0036';
const GRAPHITE = ['#2D2E33', '#232428', '#1B1C20']; // top, left, right: surface-3, -2, -1
const RED = ['#E91B35', '#B5142A', '#800C1D']; // the isotype's reds
const SQ = Math.SQRT1_2, ISO = Math.tan(Math.PI / 6); // 315 degrees; a true isometric floor

// The system's spring: cubic-bezier(.34, 1.56, .64, 1) is close to this overshoot.
const spring = x => 1 + 2.70158 * (x - 1) ** 3 + 1.70158 * (x - 1) ** 2;
const REVEAL = .56; // seconds, --duration-reveal

// Beams and rhombi: where each one is across the diagonal, and how it moves.
const BEAMS = Array.from({ length: 46 }, (_, i) => ({ b: hash(i, 1) - .5, o: hash(i, 2), v: 30 + 90 * hash(i, 3),
  len: 90 + 260 * hash(i, 4), a: .3 + .6 * hash(i, 5), w: 1.2 + 2 * hash(i, 6), hot: hash(i, 7) < .2 }));
const ROMBI = Array.from({ length: 60 }, (_, i) => ({ b: hash(i, 11) - .5, o: hash(i, 12), v: 7 + 24 * hash(i, 13),
  size: 6 + 22 * hash(i, 14) ** 2, tw: .4 + hash(i, 15), ph: hash(i, 16) * TAU }));

let LAY;
const layoutOf = (W, H) => {
  if (LAY && LAY.W === W && LAY.H === H) return LAY;
  const a = H * .05, b = a * ISO, L = a / Math.cos(Math.PI / 6), ox = W / 2, oy = H * .7;
  const reach = Math.round(W * .36 / a), blocks = [];
  // Two districts, left and right of the conversation, tallest at their hearts.
  for (let side = -1; side <= 1; side += 2) {
    for (let v = 1; v <= 11; v++) for (let u = reach - 5; u <= reach + 5; u++) {
      if ((u + v) % 2) continue;
      const id = (side + 2) * 1000 + u * 31 + v, heart = 1 - Math.hypot((u - reach) / 5, (v - 6) / 5.5);
      if (heart < .05 || hash(id, 21) > .55 + .5 * heart) continue;
      const low = .25 + 3.6 * heart * (.35 + .65 * hash(id, 22));
      blocks.push({ x: ox + side * u * a, y: oy + v * b, v, low, high: low + (.4 + 1.3 * hash(id, 23)) * (hash(id, 24) < .45 ? 1 : 0),
        period: 10 + 12 * hash(id, 25), start: hash(id, 26), live: hash(id, 27) < .16, id });
    }
  }
  blocks.sort((p, q) => p.v - q.v);
  // The floor: hairlines both ways across the bottom of the window.
  const floor = [], y0 = H * .6, dy = H + 10 - y0, dx = dy / ISO;
  for (let k = Math.floor(-(W / 2 + dx) / a); k * a < W / 2 + dx; k += 2) {
    const x = ox + k * a + ((oy - y0) / ISO) % (2 * a);
    // Each line in three pieces, fainter the farther back it is.
    for (let q = 0; q < 3; q++) for (let way = -1; way <= 1; way += 2)
      floor.push(x + way * dx * q / 3, y0 + dy * q / 3, x + way * dx * (q + 1) / 3, y0 + dy * (q + 1) / 3, .015 + .03 * q);
  }
  return LAY = { W, H, a, b, L, blocks, floor, y0 };
};

// A block of the given height: three tonal faces and a hairline of light on top.
const block = (g, x, y, a, b, h, tone, edge, edgeAlpha) => {
  const t = y - h;
  g.poly([x - a, t, x, t + b, x, y + b, x - a, y], tone[1]);
  g.poly([x, t + b, x + a, t, x + a, y, x, y + b], tone[2]);
  g.poly([x, t - b, x + a, t, x, t + b, x - a, t], tone[0]);
  g.polyline([x - a, t, x, t - b, x + a, t, x, t + b, x - a, t], edge, edgeAlpha, 1);
};

SCENES['egdev-pulso'] = {
  draw(g, t) {
    const W = g.width, H = g.height, Y = layoutOf(W, H), f = clamp(H / 800, .65, 1.4);
    const a = Y.a, b = Y.b, L = Y.L, D = (W + H) * .8;

    // The halo at the centre and the red wash of the "show" sections; a vignette.
    g.glow(W * .5, H * .45, Math.max(W, H) * .6, HALO, .1 + .03 * Math.sin(t * TAU / 12));
    g.glow(W * .22, H * .5, H * .7, NEON, .05);
    g.gradient(0, 0, W, H * .3, 180, '#000000', '#00000000', .55);

    // Beams at 315 degrees, travelling up and to the left.
    for (let i = 0; i < BEAMS.length; i++) {
      const s = BEAMS[i], run = (s.o * D + t * s.v) % D - D / 2;
      const x = W / 2 - run * SQ + s.b * D * SQ, y = H / 2 - run * SQ - s.b * D * SQ;
      if (s.hot) {
        g.glow(x, y, 30 * f, NEON, .3);
        g.line(x, y, x + s.len * SQ, y + s.len * SQ, NEON, .75, 1.5);
      } else g.line(x, y, x + s.len * SQ, y + s.len * SQ, BEAM, s.a, s.w);
    }

    // The isometric floor, fading out toward the back.
    for (let i = 0; i < Y.floor.length; i += 5) g.line(Y.floor[i], Y.floor[i + 1], Y.floor[i + 2], Y.floor[i + 3], '#ffffff', Y.floor[i + 4], 1);

    // The districts: blocks rise and settle with the system's spring.
    for (let i = 0; i < Y.blocks.length; i++) {
      const s = Y.blocks[i], p = (t / s.period + s.start) % 1, half = p < .5 ? p : p - .5;
      const k = spring(clamp(half * s.period / REVEAL, 0, 1)), up = p < .5 ? k : 1 - k;
      const h = (s.low + (s.high - s.low) * up) * L;
      if (s.live) {
        const lit = smoothstep(-.1, .3, Math.sin(t * TAU / (s.period * 1.3) + s.id)) * (.75 + .25 * Math.sin(t * Math.PI));
        g.glow(s.x, s.y - h, a * 1.6, NEON, .3 * lit);
        block(g, s.x, s.y, a, b, h, GRAPHITE, NEON, .14 + .8 * lit);
      } else block(g, s.x, s.y, a, b, h, GRAPHITE, '#ffffff', .12);
    }

    // The red signature: one cube floating over the right district with its
    // halo, and a small one that pops out of it and falls back.
    const fl = .5 - .5 * Math.cos(t * TAU / 9), cx = W * .835 + 12 * f * fl, cy = H * .37 - 8 * f * fl, ca = H * .075;
    const cb = ca * ISO, cl = ca / Math.cos(Math.PI / 6), pulse = .8 + .2 * Math.sin(t * TAU / 5);
    g.glow(cx, cy - cl * .4, ca * 4.2, NEON, .2 * pulse);
    g.glow(cx, cy - cl * .4, ca * 2, NEON, .34 * pulse);
    g.glow(cx, H * .7 + 6 * b, ca * 2.4, NEON, .06 * pulse); // its light on the blocks below
    const pop = (t % 11) / 11, rise = pop < .12 ? spring(pop / .12) : 1 - smoothstep(.62, .78, pop);
    block(g, cx, cy - cl * (1.08 + .75 * rise), ca * .36, cb * .36, cl * .36, RED, '#ffffff', .5 * rise);
    block(g, cx, cy, ca, cb, cl, RED, '#ffffff', .3);
    g.line(cx - ca, cy - cl, cx, cy - cl - cb, '#ffffff', .55, 1.4);
    g.line(cx, cy - cl - cb, cx + ca, cy - cl, '#ffffff', .3, 1.4);

    // Rhombi drifting along the beams, the near ones glowing; sparser in the middle.
    for (let i = 0; i < ROMBI.length; i++) {
      const s = ROMBI[i], run = (s.o * D + t * s.v) % D - D / 2;
      const x = W / 2 - run * SQ + s.b * D * SQ, y = H / 2 - run * SQ - s.b * D * SQ + 6 * Math.sin(t * .4 + s.ph);
      const r = s.size * f * .5, near = s.size / 28, side = .3 + .7 * Math.abs(2 * x / W - 1);
      const al = (.4 + .6 * near) * side * (.55 + .45 * Math.sin(t * s.tw + s.ph));
      if (s.size > 19) g.glow(x, y, r * 3.2, ROMBO_GLOW, .3 * al);
      g.poly([x, y - r, x + r * .7, y, x, y + r, x - r * .7, y], ROMBO, al);
    }
  },
};
