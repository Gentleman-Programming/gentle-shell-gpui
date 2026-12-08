// Panda: the team's panda in his green hoodie, peeking up from the corner of
// the window in a bamboo grove at night. He breathes, blinks, looks around,
// twitches an ear and, every so often, lifts a paw and waves with a happy
// squint. Bamboo sways at three depths under shafts of moonlight, leaves
// fall and fireflies drift.
// A pixel scene: it draws with g.* in draw(g, t).

const LINE = '#2b2422', WHITE = '#fdfbf5', SHADE = '#e2d9c6', DEEP = '#bfb29c', BLACK = '#1c191a', SOFT = '#3d3739';
// Hoodie: highlight, collar, body light, body dark, deep shadow, outline.
const HOOD = ['#86c060', '#6aa64a', '#55883a', '#3d6a2c', '#2b4c20', '#213a19'];
const CREAM = '#efe6cc', MOON = '#d6ecb0';

// Shapes are built in pixels for the window (the panda's head radius is R),
// so their outlines keep an even width.
const oval = (R, cx, cy, rx, ry, rot = 0, n = 24) => {
  const p = path(), c = Math.cos(rot), s = Math.sin(rot);
  for (let i = 0; i < n; i++) {
    const a = i / n * TAU, x = rx * Math.cos(a), y = ry * Math.sin(a);
    const X = (cx + x * c - y * s) * R, Y = (cy + x * s + y * c) * R;
    if (i) p.lineTo(X, Y); else p.moveTo(X, Y);
  }
  return p.close();
};
const shapeOf = (R, pts) => {
  const p = path().moveTo(pts[0] * R, pts[1] * R);
  for (let i = 2; i < pts.length; i += 2) p.lineTo(pts[i] * R, pts[i + 1] * R);
  return p.close();
};
const curve = (out, c, n) => { // n points along a quadratic, after its start
  for (let k = 1; k <= n; k++) {
    const t = k / n, s = 1 - t;
    out.push(s * s * c[0] + 2 * s * t * c[2] + t * t * c[4], s * s * c[1] + 2 * s * t * c[3] + t * t * c[5]);
  }
  return out;
};
const scaled = (R, pts) => pts.map(v => v * R);

// The head's outline: round, a little wider at the cheeks than at the crown.
const headAt = (a, k) => [1.1 * Math.cos(a) * (1 + .07 * Math.sin(a)) * k, .96 * Math.sin(a) * k];
// A crescent inside the head between two angles, thickest in the middle:
// the shadow on the side away from the moon.
const crescent = (R, from, to, deep) => {
  const pts = [], n = 18;
  for (let i = 0; i <= n; i++) { const p = headAt(lerp(from, to, i / n), .985); pts.push(p[0], p[1]); }
  for (let i = n; i >= 0; i--) { const p = headAt(lerp(from, to, i / n), .985 - deep * Math.sin(Math.PI * i / n)); pts.push(p[0], p[1]); }
  return shapeOf(R, pts);
};
// The tuft of hair on his crown and the fluff on his cheeks, in head radii.
const TUFT = [-.11, -.91, -.07, -1.05, -.02, -.95, .015, -1.1, .055, -.95, .1, -1.04, .13, -.9];
const FLUFF = [1.1, .1, 1.2, .17, 1.12, .23, 1.21, .32, 1.1, .37, 1.15, .47, 1.02, .5];

const pandaOf = (W, H) => {
  const R = Math.min(H * .17, W * .12), head = path();
  for (let i = 0; i < 48; i++) {
    const p = headAt(i / 48 * TAU, 1);
    if (i) head.lineTo(p[0] * R, p[1] * R); else head.moveTo(p[0] * R, p[1] * R);
  }
  head.close();
  const body = curve(curve(curve(curve([-1.8, 3.2, -1.62, 1.85],
    [-1.62, 1.85, -1.5, 1.2, -.92, 1.02], 6), [-.92, 1.02, 0, 1.3, .92, 1.02], 6),
    [.92, 1.02, 1.5, 1.2, 1.62, 1.85], 6), [1.62, 1.85, 1.7, 2.6, 1.8, 3.2], 3);
  const collar = curve(curve(curve(curve([-1.02, .86], [-1.02, .86, -.6, 1.24, 0, 1.2], 6), [0, 1.2, .6, 1.24, 1.02, .86], 6),
    [1.02, .86, .75, 1.52, 0, 1.46], 6), [0, 1.46, -.75, 1.52, -1.02, .86], 6);
  const fluffL = FLUFF.map((v, i) => (i % 2 ? v : -v));
  return {
    R, x: W * .835, y: H - R * 1.72,
    hood: oval(R, 0, .72, 1.12, .56), hoodIn: oval(R, 0, .84, .86, .34),
    head, shadow: crescent(R, -.3 * Math.PI, .82 * Math.PI, .2), shadow2: crescent(R, -.2 * Math.PI, .74 * Math.PI, .34),
    glow: oval(R, -.36, -.5, .44, .2, -.5), muzzle: oval(R, 0, .37, .42, .27),
    fluff: [shapeOf(R, fluffL), shapeOf(R, FLUFF)], fluffLine: [scaled(R, fluffL), scaled(R, FLUFF)],
    ear: oval(R, 0, 0, .37, .37), earIn: oval(R, 0, .03, .2, .2, 0, 16), earLit: oval(R, -.14, -.17, .15, .06, -.75, 12),
    tuft: shapeOf(R, TUFT), tuftLine: scaled(R, TUFT),
    patch: [oval(R, -.44, .01, .3, .385, .42), oval(R, .44, .01, .3, .385, -.42)],
    sheen: [oval(R, -.55, -.2, .11, .05, -.9, 12), oval(R, .33, -.24, .11, .05, -.2, 12)],
    rim: oval(R, 0, 0, .19, .19, 0, 20), eye: oval(R, 0, 0, .17, .17, 0, 20), iris: oval(R, 0, 0, .14, .14, 0, 18),
    pupil: oval(R, 0, 0, .095, .095, 0, 14), reflex: oval(R, 0, .1, .075, .028, 0, 10),
    spark: oval(R, .058, -.068, .06, .06, 0, 12), spark2: oval(R, -.06, .045, .026, .026, 0, 8),
    nose: oval(R, 0, .25, .115, .078, 0, 16), noseLit: oval(R, -.03, .222, .045, .02, 0, 8),
    mouth: scaled(R, [-.24, .41, -.19, .47, -.11, .49, -.04, .46, 0, .41, .04, .46, .11, .49, .19, .47, .24, .41]),
    tongue: oval(R, 0, .5, .075, .055, 0, 12), blush: [oval(R, -.7, .32, .15, .09, 0, 14), oval(R, .7, .32, .15, .09, 0, 14)],
    body: shapeOf(R, body), collar: shapeOf(R, collar),
    shoulder: oval(R, -1, 1.5, .46, .13, -.62, 16), shoulder2: oval(R, .98, 1.5, .4, .1, .62, 14), side: oval(R, 1.12, 2.3, .46, .8, 0, 16),
    collarLit: shapeOf(R, curve(curve([-.94, .96], [-.94, .96, -.55, 1.27, 0, 1.24], 6), [0, 1.24, -.5, 1.4, -.94, .96], 6)),
    folds: [scaled(R, curve([-.72, 1.5], [-.72, 1.5, -1.02, 1.9, -.98, 2.7], 6)), scaled(R, curve([.72, 1.5], [.72, 1.5, 1.0, 1.9, .96, 2.7], 6)),
      scaled(R, curve([-1.3, 1.7], [-1.3, 1.7, -1.18, 2.1, -1.3, 2.7], 5))],
    sleeve: shapeOf(R, [0, -.32, 1.05, -.32, 1.22, -.3, 1.3, -.18, 1.3, .18, 1.22, .3, 1.05, .32, 0, .32, -.2, .2, -.26, 0, -.2, -.2]),
    sleeveLit: shapeOf(R, [.05, -.27, 1, -.27, 1, -.12, .05, -.14]),
    cuff: shapeOf(R, [1.06, -.33, 1.24, -.31, 1.32, -.18, 1.32, .18, 1.24, .31, 1.06, .33]),
    paw: oval(R, 1.52, 0, .34, .33, 0, 22), pawLit: oval(R, 1.46, -.2, .16, .06, .25, 12), pad: oval(R, 1.5, .03, .15, .13, 0, 12),
    toes: [oval(R, 1.72, -.15, .055, .05, 0, 8), oval(R, 1.78, .02, .055, .05, 0, 8), oval(R, 1.72, .18, .055, .05, 0, 8)],
  };
};

// A bamboo leaf 1 unit long, pointing right, and the half that catches the light.
const BLADE = path().moveTo(0, 0).lineTo(.28, -.085).lineTo(.62, -.07).lineTo(1, 0).lineTo(.62, .06).lineTo(.28, .075).close();
const BLADE_LIT = path().moveTo(0, 0).lineTo(.28, -.085).lineTo(.62, -.07).lineTo(1, 0).close();
// Bamboo: [x, width (share of the height), depth 0 far … 2 near].
const BAMBOO = [[.03, .012, 0], [.22, .011, 0], [.33, .013, 0], [.41, .01, 0], [.52, .012, 0], [.6, .011, 0], [.69, .013, 0], [.77, .012, 0], [.9, .011, 0],
  [.07, .022, 1], [.17, .026, 1], [.275, .02, 1], [.735, .021, 1], [.96, .027, 1],
  [-.005, .05, 2], [.115, .042, 2], [1.005, .05, 2]];
// Per depth: stalk, its lit strip, its shaded side, its joints, opacity.
const TONE = [['#22402c', '#2c5236', '#1b3323', '#18301f', .55], ['#2f5f33', '#4a8a47', '#234a29', '#1c3b21', .88], ['#3d7a3c', '#6aae58', '#2b5a2e', '#1f4423', 1]];
const LEAF_TONE = [['#28492f'], ['#2f5f35', '#377040'], ['#3c7a3d', '#4a8c44', '#346d38']];
const LEAF_LIT = ['#28492f', '#4f9450', '#74bb5c'];
// Grass at the foot of the grove: [x, blades, size (share of the height)].
const TUFTS = [[.2, 5, .07], [.31, 4, .05], [.46, 4, .04], [.61, 4, .045], [.7, 5, .06], [.05, 5, .08]];

let LAY;
const layoutOf = (W, H) => {
  if (LAY && LAY.W === W && LAY.H === H) return LAY;
  const stalks = BAMBOO.map((b, i) => {
    const w = H * b[1], seg = w * (5.2 + 1.6 * hash(i, 1)), d = b[2], nodes = [], leaves = [], far = d === 0 ? path() : null;
    for (let y = seg * (.3 + .6 * hash(i, 2)); y < H * 1.05; y += seg) {
      nodes.push(y);
      const n = d === 0 ? (hash(i, y, 3) < .3 ? 2 : 0) : hash(i, y, 3) < .62 ? 3 + Math.floor(hash(i, y, 4) * 3) : 0;
      const side = hash(i, y, 5) < .5 ? -1 : 1;
      for (let k = 0; k < n; k++) {
        const a = side * (.25 + .5 * (k / Math.max(1, n - 1)) + .2 * hash(i, y, 6 + k)) + (side < 0 ? Math.PI : 0);
        const size = H * (d === 0 ? .045 : d === 1 ? .075 : .11) * (.75 + .5 * hash(i, y, 12 + k));
        if (far) { // far leaves are part of their stalk: one path, one fill
          const c = Math.cos(a) * size, s = Math.sin(a) * size, x0 = side * w / 2;
          far.moveTo(x0, -y).lineTo(x0 + .3 * c + .08 * s, -y + .3 * s - .08 * c).lineTo(x0 + c, -y + s).lineTo(x0 + .3 * c - .07 * s, -y + .3 * s + .07 * c).close();
        } else leaves.push({ y, side, a, size, flip: side < 0 ? -1 : 1, c: Math.floor(hash(i, y, 20 + k) * LEAF_TONE[d].length), id: i * 97 + y + k });
      }
    }
    return { x: W * b[0], w, d, nodes, leaves, far, i };
  });
  const tufts = [];
  TUFTS.forEach((u, i) => {
    for (let k = 0; k < u[1]; k++) tufts.push({ x: W * u[0] + H * .012 * (k - u[1] / 2), a: -Math.PI / 2 + (k / (u[1] - 1) - .5) * 1.5,
      size: H * u[2] * (.7 + .6 * hash(i, k, 61)), id: i * 9 + k });
  });
  return LAY = { W, H, stalks, tufts, panda: pandaOf(W, H) };
};

const stalk = (g, s, H, t, gust) => {
  const T = TONE[s.d], w = s.w, len = H * 1.12, al = T[4];
  g.translate(s.x, H + 12);
  g.rotate((.006 + .008 * s.d) * gust * noise(s.i * 3.1, t * .22));
  g.rect(-w / 2, -len, w, len, T[0], al);
  if (s.d) {
    g.rect(w * .18, -len, w * .32, len, T[2], al); // the side away from the moon
    g.rect(-w * .34, -len, w * .24, len, T[1], al * .75);
    g.rect(-w * .3, -len, Math.max(1, w * .06), len, MOON, al * .28);
  } else g.rect(-w * .28, -len, w * .2, len, T[1], al * .7);
  const nh = Math.max(2, w * .09);
  for (let k = 0; k < s.nodes.length; k++) {
    g.rect(-w / 2 - 1, -s.nodes[k], w + 2, nh, T[3], al);
    if (s.d) g.rect(-w / 2 - 1, -s.nodes[k] + nh, w + 2, nh * .7, T[1], al * .5);
  }
  if (s.far) s.far.fill(LEAF_TONE[0][0], al);
  for (let k = 0; k < s.leaves.length; k++) {
    const l = s.leaves[k];
    g.save();
    g.translate(l.side * w / 2, -l.y);
    g.rotate(l.a + .16 * gust * noise(l.id * .37, t * .45));
    g.scale(l.size, l.size * l.flip);
    BLADE.fill(LEAF_TONE[s.d][l.c], al);
    BLADE_LIT.fill(LEAF_LIT[s.d], al * .8);
    g.restore();
  }
  g.resetTransform();
};

SCENES.panda = {
  draw(g, t) {
    const W = g.width, H = g.height, Y = layoutOf(W, H), f = clamp(H / 800, .65, 1.4);
    const gust = .6 + .5 * noise(t * .08, 5.5);

    // Moonlight from the upper left: its glow, and shafts between the stalks.
    g.glow(W * .1, H * .06, H * .75, MOON, .13);
    for (let i = 0; i < Y.stalks.length; i++) if (Y.stalks[i].d === 0) stalk(g, Y.stalks[i], H, t, gust);
    for (let i = 0; i < 4; i++) {
      const x = W * (.02 + .17 * i + .03 * hash(i, 71)), w = W * (.035 + .03 * hash(i, 72)), lean = H * .5;
      g.poly([x, -10, x + w, -10, x + w * 1.9 + lean, H, x + lean - w * .4, H], MOON, (.035 + .02 * hash(i, 73)) * (.7 + .3 * Math.sin(t * .11 + i * 1.9)));
    }
    g.gradient(0, H * .55, W, H * .45, 180, '#8fbf8a00', '#8fbf8a', .12);
    for (let i = 0; i < Y.stalks.length; i++) if (Y.stalks[i].d === 1) stalk(g, Y.stalks[i], H, t, gust);

    // Fireflies, breathing light.
    for (let i = 0; i < 14; i++) {
      const x = hash(i, 31) * W + 40 * Math.sin(t * .17 * (1 + hash(i, 32)) + i), y = H * (.15 + .65 * hash(i, 33)) + 26 * Math.cos(t * .13 * (1 + hash(i, 34)) + i * 2);
      const b = clamp(Math.sin(t * (.5 + .5 * hash(i, 35)) + i * 3) * 1.3 - .1, 0, 1);
      g.glow(x, y, 16 * f, '#e6f58a', .1 + .4 * b);
      g.circle(x, y, 1.6 * f, '#f4ffc0', .2 + .8 * b);
    }

    // The floor of the grove: darker ground and grass swaying.
    g.gradient(0, H * .88, W, H * .12, 180, '#08100b00', '#08100b', .75);
    for (let i = 0; i < Y.tufts.length; i++) {
      const u = Y.tufts[i];
      g.translate(u.x, H + 4);
      g.rotate(u.a + .1 * gust * noise(u.id * .7, t * .5));
      g.scale(u.size, u.size);
      BLADE.fill('#1f4426', .95);
      BLADE_LIT.fill('#356b38', .8);
      g.resetTransform();
    }

    // ── The panda ──
    const P = Y.panda, R = P.R, pen = R * .024, breath = Math.sin(t * 1.5);
    // Waving: the paw comes up with a spring, swings, and goes back down.
    const wt = (t + 11) % 29, up = wt < .5 ? 1 + 2.70158 * (wt / .5 - 1) ** 3 + 1.70158 * (wt / .5 - 1) ** 2 : 1 - smoothstep(3.4, 4.1, wt);
    const happy = smoothstep(.5, .9, up), tilt = .05 * noise(t * .25, 9.1) + .07 * happy * Math.sin(wt * 5);
    // Eyes: a new place to look every few seconds, and a blink now and then.
    const lk = Math.floor(t / 3.1), lu = smoothstep(0, .12, t / 3.1 - lk);
    const lx = lerp(lerp(hash(lk - 1, 41), hash(lk, 41), lu) * 2 - 1, -.7, happy), ly = lerp(lerp(hash(lk - 1, 42), hash(lk, 42), lu) * 2 - 1, -.2, happy);
    const bk = Math.floor(t / 4.3), bp = (t / 4.3 - bk - .2 - .6 * hash(bk, 43)) * 4.3, open = bp < 0 || bp > .2 ? 1 : Math.abs(bp - .1) / .1;
    const ek = Math.floor(t / 7.7), ep = (t / 7.7 - ek - .5 * hash(ek, 44)) * 7.7, twitch = ep > 0 && ep < .5 ? Math.sin(ep * 38) * (1 - ep / .5) : 0;

    // The moon's rim of light around him, and the hood behind his head.
    g.glow(P.x - R * .3, P.y - R * .3, R * 2.6, MOON, .13);
    g.translate(P.x, P.y + breath * R * .012);
    g.rotate(tilt * .35);
    P.hood.fillGradient(180, HOOD[3], HOOD[4]);
    P.hood.stroke(HOOD[5], 1, pen);
    P.hoodIn.fill(HOOD[5], .7); // the dark inside of the hood, under the chin
    g.resetTransform();

    // Head: ears, face, features.
    g.translate(P.x, P.y + breath * R * .022);
    g.rotate(tilt);
    for (let side = -1; side <= 1; side += 2) {
      g.save();
      g.translate(side * R * .8, -R * .7);
      g.rotate(side * (.1 * twitch * (side < 0 ? 1 : .4) + .05 * happy));
      P.ear.fillGradient(180, '#2a2628', '#121011');
      P.ear.stroke(LINE, 1, pen);
      P.earIn.fill(SOFT, .9);
      P.earLit.fill('#6a6266', .55);
      g.restore();
    }
    for (let k = 0; k < 2; k++) {
      P.fluff[k].fill(k ? SHADE : WHITE);
      g.polyline(P.fluffLine[k], LINE, 1, pen * .8);
    }
    P.head.fillGradient(180, WHITE, SHADE);
    P.shadow2.fill(DEEP, .3);
    P.shadow.fill(DEEP, .5);
    P.glow.fill('#ffffff', .7);
    P.head.stroke(LINE, 1, pen);
    P.tuft.fill(WHITE);
    g.polyline(P.tuftLine, LINE, 1, pen * .8);
    P.muzzle.fill('#ffffff', .8);
    P.blush[0].fill('#f0a39a', .34 + .25 * happy);
    P.blush[1].fill('#f0a39a', .34 + .25 * happy);
    for (let k = 0; k < 2; k++) {
      const side = k ? 1 : -1, ex = side * R * .4, ey = -R * .03;
      P.patch[k].fillGradient(180, '#2b2729', '#0f0d0e');
      P.sheen[k].fill('#6a6266', .5);
      // Eyebrows lift a little when he is happy.
      g.line(side * R * .6, -R * (.46 + .05 * happy), side * R * .38, -R * (.54 + .06 * happy), LINE, .85, pen * 1.2);
      if (happy > .5) { // squinting with joy
        g.polyline(curve([ex - R * .14, ey + R * .05], [ex - R * .14, ey + R * .05, ex, ey - R * .16, ex + R * .14, ey + R * .05], 6), WHITE, .95, pen * 1.5);
        continue;
      }
      g.save();
      g.translate(ex, ey);
      g.scale(1, Math.max(.1, open));
      P.rim.fill('#75655a', .3);
      P.eye.fill('#120c0a');
      g.translate(lx * R * .03, ly * R * .022);
      P.iris.fillGradient(180, '#22130b', '#8a5a2e');
      P.pupil.fill('#050303');
      P.reflex.fill('#d9a066', .5);
      g.translate(-lx * R * .018, -ly * R * .012);
      P.spark.fill('#ffffff', .97);
      P.spark2.fill('#ffffff', .85);
      g.restore();
    }
    P.nose.fillGradient(180, '#3f393b', '#0d0b0c');
    P.noseLit.fill('#ffffff', .45);
    g.line(0, R * .32, 0, R * .41, LINE, 1, pen);
    if (happy > .5) P.tongue.fill('#e8857c');
    g.polyline(P.mouth, LINE, 1, pen);
    g.resetTransform();

    // Hoodie in front: shoulders with their light and folds, the collar
    // under the chin, the drawstrings.
    g.translate(P.x, P.y + breath * R * .012);
    g.rotate(tilt * .35);
    P.body.fillGradient(180, HOOD[2], HOOD[3]);
    P.side.fill(HOOD[4], .4);
    P.shoulder.fill(HOOD[0], .5);
    P.shoulder2.fill(HOOD[0], .22);
    for (let k = 0; k < 3; k++) g.polyline(P.folds[k], HOOD[5], .45, pen * 1.1);
    P.body.stroke(HOOD[5], 1, pen);
    P.collar.fillGradient(180, HOOD[1], HOOD[3]);
    P.collarLit.fill(HOOD[0], .55);
    P.collar.stroke(HOOD[5], 1, pen);
    for (let side = -1; side <= 1; side += 2) {
      const sx = side * R * (.2 + .02 * breath) + R * .05 * Math.sin(t * 1.1 + side);
      g.circle(side * R * .13, R * 1.44, pen * 1.6, HOOD[5]);
      g.line(side * R * .13, R * 1.44, sx, R * 2.02, CREAM, 1, pen * 1.5);
      g.line(side * R * .13 + pen * .5, R * 1.5, sx + pen * .5, R * 2.02, '#b9ad8c', .6, pen * .5);
      g.circle(sx, R * 2.05, pen * 1.6, CREAM);
    }
    // The waving arm, from the shoulder nearest the conversation.
    g.translate(-R * 1.42, R * 2.05);
    g.rotate(lerp(1.75, 4.3, up) + .3 * happy * Math.sin(wt * 9));
    P.sleeve.fillGradient(180, HOOD[2], HOOD[3]);
    P.sleeveLit.fill(HOOD[0], .4);
    P.sleeve.stroke(HOOD[5], 1, pen);
    P.paw.fillGradient(180, '#2e2a2c', '#0f0d0e');
    P.pawLit.fill('#6a6266', .5);
    P.paw.stroke(LINE, 1, pen);
    P.cuff.fillGradient(180, HOOD[1], HOOD[3]);
    P.cuff.stroke(HOOD[5], 1, pen);
    for (let k = -1; k <= 1; k++) g.line(R * 1.1, R * .17 * k, R * 1.29, R * .15 * k, HOOD[5], .5, pen * .7);
    P.pad.fill('#5d5356');
    for (let k = 0; k < 3; k++) P.toes[k].fill('#5d5356');
    g.resetTransform();

    // Near bamboo, framing the edges, and leaves falling through it all.
    for (let i = 0; i < Y.stalks.length; i++) if (Y.stalks[i].d === 2) stalk(g, Y.stalks[i], H, t, gust);
    for (let i = 0; i < 16; i++) {
      const near = hash(i, 51) > .7, size = (near ? 30 : 13 + 9 * hash(i, 52)) * f, fall = near ? 38 : 17 + 10 * hash(i, 53), span = H + 80;
      const y = (hash(i, 54) * span + t * fall) % span - 40;
      const x = (hash(i, 55) * (W + 80) + t * fall * .35 + 46 * noise(i * 1.3, t * .09)) % (W + 80) - 40;
      g.translate(x, y);
      g.rotate(t * (.3 + .7 * hash(i, 56)) + i);
      g.scale(size, size * (.3 + .7 * Math.abs(Math.sin(t * .8 + i))));
      BLADE.fill(near ? '#4a8c44' : '#3f7a40', near ? .88 : .5);
      if (near) BLADE_LIT.fill('#74bb5c', .7);
      g.resetTransform();
    }
  },
};
