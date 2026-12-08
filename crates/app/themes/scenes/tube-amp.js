// Tube Amp: a valve guitar amplifier seen from the front, in the dark. Its
// tubes stand above the control panel and warm up, glow and cool down one
// after another; the pilot jewel breathes, the channel lamps swap, the clip
// lamp answers the playing and the VU needle swings with it. Stage lights
// come on and off far behind, and dust drifts up through the warm air.
// A pixel scene: it draws with g.* in draw(g, t).

// The frame cost follows the number of points drawn, so curves are flattened
// here, once. `arc` appends n points along a cubic, after its start.
const arc = (out, c, n) => {
  for (let k = 1; k <= n; k++) {
    const t = k / n, s = 1 - t;
    out.push(s * s * s * c[0] + 3 * s * s * t * c[2] + 3 * s * t * t * c[4] + t * t * t * c[6],
      s * s * s * c[1] + 3 * s * s * t * c[3] + 3 * s * t * t * c[5] + t * t * t * c[7]);
  }
  return out;
};

// A tube's glass, w wide and h widths tall, standing on (0, 0): straight
// sides, a domed top and, on the small ones, the pinched tip.
const glassOf = (w, h, tip) => {
  const pts = arc([-.5, -.4, -.5, -(h - .8)], [-.5, -(h - .8), -.5, -(h - .3), -.32, -h, tip ? -.08 : 0, -h], 7);
  if (tip) pts.push(-.04, -h - .16, .04, -h - .16, .08, -h);
  arc(pts, [tip ? .08 : 0, -h, .32, -h, .5, -(h - .3), .5, -(h - .8)], 7);
  pts.push(.5, -.4);
  const p = path().moveTo(pts[0] * w, pts[1] * w);
  for (let i = 2; i < pts.length; i += 2) p.lineTo(pts[i] * w, pts[i + 1] * w);
  return p.close();
};

// Tubes: [x (share of the width), power tube?, seconds per cycle, start].
const TUBES = [[.135, 1, 26, .05], [.215, 1, 31, .55], [.37, 0, 19, .3], [.5, 0, 23, .78],
  [.63, 0, 17, .12], [.785, 1, 29, .4], [.865, 1, 24, .66]];
// Knobs: [x, label, turn]; lamps and switches sit to their right.
const KNOBS = [[.09, 'GAIN', -.9], [.15, 'BASS', .4], [.21, 'MID', -.2], [.27, 'TREBLE', .8],
  [.64, 'REVERB', -1.3], [.7, 'PRESENCE', .3], [.76, 'MASTER', 1.1]];
// Stage lights far behind: [x, y, radius (share of the height), color].
const STAGE = [[.05, .1, .13, '#ff9a3c'], [.17, .22, .07, '#ff5a3c'], [.26, .07, .09, '#ffd27a'], [.1, .36, .05, '#6fd0c0'],
  [.95, .12, .14, '#ff7a3c'], [.83, .2, .08, '#ffd27a'], [.73, .08, .1, '#ff5a3c'], [.9, .38, .05, '#6fd0c0'], [.36, .05, .05, '#ff9a3c'], [.62, .06, .05, '#ffd27a']];
const COLD = rgb('#6e1404'), HOT = rgb('#ffb24a');

let LAY;
const layoutOf = (W, H) => {
  if (LAY && LAY.W === W && LAY.H === H) return LAY;
  const tubes = TUBES.map((u, i) => {
    const w = H * (u[1] ? .092 : .05), h = u[1] ? 3.7 : 2.6;
    return { x: W * u[0], w, h, power: !!u[1], glass: glassOf(w, h, !u[1]), period: u[2], start: u[3], i };
  });
  return LAY = { W, H, tubes };
};

// How warm a tube is, 0 to 1: it heats up, stays lit most of its cycle,
// then cools down more slowly than it lit.
const heatOf = (u, t) => {
  const p = (t / u.period + u.start) % 1;
  return smoothstep(0, .1, p) * (1 - smoothstep(.74, .9, p));
};

SCENES['tube-amp'] = {
  draw(g, t) {
    const W = g.width, H = g.height, Y = layoutOf(W, H), f = clamp(H / 800, .65, 1.4);
    const top = H * .875; // the top edge of the control panel
    // The playing: a signal that swells and falls, with a strum now and then.
    const sig = clamp(.42 + .5 * fbm(t * .9, 2.2) + .25 * Math.max(0, Math.sin(t * 1.7)) ** 6, 0, 1);

    // Far: stage lights coming on and going off, out of focus.
    for (let i = 0; i < STAGE.length; i++) {
      const s = STAGE[i], lit = smoothstep(-.2, .5, Math.sin(t * (.25 + .3 * hash(i, 1)) + i * 2.4));
      g.glow(W * s[0], H * s[1], H * s[2], s[3], .05 + .2 * lit);
      g.circle(W * s[0], H * s[1], H * s[2] * .42, s[3], .03 + .07 * lit);
    }

    // The warm light the tubes throw on the wall behind each bank.
    let left = 0, right = 0;
    for (let i = 0; i < Y.tubes.length; i++) {
      const u = Y.tubes[i];
      u.heat = heatOf(u, t) * (.8 + .2 * sig * (.6 + .4 * noise(i * 3.7, t * 2.3)));
      if (u.x < W * .45) left += u.heat; else if (u.x > W * .55) right += u.heat;
    }
    g.glow(W * .2, H * .72, H * .7, '#ff8a2a', .05 + .055 * left);
    g.glow(W * .8, H * .72, H * .7, '#ff8a2a', .05 + .055 * right);

    // Mid: the iron on the chassis, transformers at the ends and two filter cans.
    for (let i = 0; i < 2; i++) {
      const x = i ? W * .925 : -W * .01, w = W * .085, h = H * .2;
      g.rect(x, top - h, w, h + 4, '#17110e', 1, 6 * f);
      g.rect(x + w * .1, top - h * .82, w * .8, h * .5, '#241b16', 1, 3 * f);
      g.rect(x + w * .1, top - h * .82, w * .8, 2 * f, '#6a5646', .35 + .3 * (i ? right : left) / 2);
      const cx = W * (i ? .715 : .285), cw = H * .045, ch = H * .13;
      g.gradient(cx - cw / 2, top - ch, cw, ch + 2, 90, '#2c2a2c', '#121113');
      g.rect(cx - cw / 2, top - ch - cw * .12, cw, cw * .24, '#3e3b3d', 1, cw * .12);
      g.rect(cx - cw * .32, top - ch * .8, 2 * f, ch * .7, '#ffb060', .1 + .12 * (i ? right : left) / 2);
    }

    // The tubes, hero of the scene.
    for (let i = 0; i < Y.tubes.length; i++) {
      const u = Y.tubes[i], w = u.w, h = u.h * w, e = u.heat, hot = hex(mix(COLD, HOT, e));
      g.glow(u.x, top - h * .5, w * (u.power ? 2.6 : 2.2), hot, .34 * e);
      g.glow(u.x, top + 2, w * 1.2, hot, .22 * e); // on the chassis under it
      g.translate(u.x, top + 2);
      if (u.power) {
        g.rect(-w * .47, -w * .55, w * .94, w * .55, '#1d130d', 1, w * .06);
        g.rect(-w * .47, -w * .55, w * .94, w * .07, '#5a3d28', .7);
      }
      u.glass.fill('#0a0706', .62);
      u.glass.fill(hot, .1 * e);
      // The plate, its mica spacers, and the heater glowing inside it.
      const p0 = -(h - w * .95), ph = h - w * 1.8;
      g.rect(-w * .28, p0, w * .56, ph, '#2a2523', 1, w * .05);
      g.rect(-w * .28, p0, w * .1, ph, '#4a423d', .55, w * .05);
      g.rect(-w * .4, p0 - w * .1, w * .8, w * .05, '#9c9284', .4);
      g.rect(-w * .4, p0 + ph + w * .05, w * .8, w * .05, '#9c9284', .4);
      g.rect(-w * .05, p0 + w * .08, w * .1, ph - w * .16, '#ffd9a0', .9 * e, w * .05);
      g.rect(-w * .27, -(h - w * .42), w * .54, w * .2, '#b9bcc2', .32, w * .1); // getter flash
      g.rect(-w * .38, -(h - w * .9), w * .07, h - w * 1.6, '#ffffff', .1 + .05 * e, w * .04); // glass shine
      u.glass.stroke('#e9d6c0', .2 + .12 * e, 1.3);
      g.resetTransform();
      g.glow(u.x, top + 2 + p0, w * .55, '#ffc070', .75 * e);
      g.glow(u.x, top + 2 + p0 + ph, w * .5, '#ff9a40', .6 * e);
    }

    // Near: dust rising in the warm air, brighter beside the tubes.
    for (let i = 0; i < 40; i++) {
      const x = hash(i, 5) * W + 24 * noise(i * 2.1, t * .12), span = top + 20;
      const y = span - (hash(i, 6) * span + t * (5 + 12 * hash(i, 7))) % span - 10;
      const side = Math.abs(2 * x / W - 1), glow = .1 + .3 * side * (.4 + .6 * (y / top));
      g.circle(x, y, (.8 + 1.5 * hash(i, 8)) * f, '#ffd3a0', glow * (.5 + .5 * Math.sin(t * (.6 + hash(i, 9)) + i)));
    }

    // The control panel.
    g.gradient(0, top, W, H - top, 180, '#2c221c', '#0f0a08');
    g.rect(0, top, W, 2 * f, '#a8875e', .5);
    g.rect(0, top + 5 * f, W, 1, '#d8b070', .22);
    const ky = top + (H - top) * .44, kr = H * .026;
    for (let i = 0; i < KNOBS.length; i++) {
      const k = KNOBS[i], x = W * k[0], a = k[2] + (i === 6 ? .35 * noise(t * .15, 4.4) : 0) - Math.PI / 2;
      g.circle(x, ky + 2 * f, kr * 1.12, '#000000', .5);
      g.circle(x, ky, kr * 1.1, '#4a3c31');
      g.circle(x, ky, kr * .9, '#15100d');
      g.circle(x - kr * .2, ky - kr * .25, kr * .5, '#3a2f28', .5);
      g.line(x + Math.cos(a) * kr * .3, ky + Math.sin(a) * kr * .3, x + Math.cos(a) * kr * .95, ky + Math.sin(a) * kr * .95, '#f3e2c4', .95, 2.2 * f);
      g.text(x, ky + kr * 1.75, k[1], '#d9c3a0', .5, 9 * f);
    }
    // Input jack, VU meter, channel and clip lamps, switches, pilot jewel.
    g.circle(W * .035, ky, kr * .62, '#8d8478');
    g.circle(W * .035, ky, kr * .34, '#050403');
    g.text(W * .035, ky + kr * 1.75, 'INPUT', '#d9c3a0', .5, 9 * f);
    const mw = W * .062, mh = (H - top) * .56, mx = W * .355 - mw / 2, my = ky - mh / 2;
    g.rect(mx - 3 * f, my - 3 * f, mw + 6 * f, mh + 6 * f, '#0a0706', 1, 5 * f);
    g.glow(mx + mw / 2, my + mh / 2, mw * .9, '#ffc070', .18 + .1 * sig);
    g.gradient(mx, my, mw, mh, 180, '#f6dfa8', '#c99a4e', .78 + .14 * sig);
    for (let i = 0; i <= 6; i++) {
      const a = -Math.PI / 2 + (i / 6 - .5) * 1.5, r = mh * .95;
      g.line(mx + mw / 2 + Math.cos(a) * r * .8, my + mh * 1.05 + Math.sin(a) * r * .8, mx + mw / 2 + Math.cos(a) * r * .92,
        my + mh * 1.05 + Math.sin(a) * r * .92, i > 4 ? '#b3261a' : '#2a1d12', .85, 1.4 * f);
    }
    const na = -Math.PI / 2 + (sig * .85 + .1 * noise(t * 5, 1.1) - .45) * 1.5;
    g.line(mx + mw / 2, my + mh * .98, mx + mw / 2 + Math.cos(na) * mh * .86, my + mh * 1.05 + Math.sin(na) * mh * .86, '#1a0f08', .95, 1.6 * f);
    const swap = (t / 11) % 2, clean = swap < 1 ? 1 - smoothstep(.96, 1, swap) : smoothstep(1.96, 2, swap);
    const lamp = (x, color, a) => {
      g.glow(W * x, ky, kr * 1.25, color, .5 * a);
      g.circle(W * x, ky, kr * .26, '#0a0706');
      g.circle(W * x, ky, kr * .2, color, .15 + .85 * a);
    };
    lamp(.815, '#58e08a', clean);
    lamp(.84, '#ffb23c', 1 - clean);
    lamp(.865, '#ff3b2e', smoothstep(.7, .92, sig));
    for (let i = 0; i < 2; i++) {
      const x = W * (.9 + .027 * i);
      g.rect(x - kr * .28, ky - kr * .7, kr * .56, kr * 1.4, '#0a0706', 1, kr * .2);
      g.rect(x - kr * .16, ky - kr * .62, kr * .32, kr * .7, '#cfc6b8', .9, kr * .14);
    }
    const jx = W * .962, breath = .75 + .25 * Math.sin(t * .9);
    g.glow(jx, ky, kr * 3.2, '#ff2a1c', .5 * breath);
    g.circle(jx, ky, kr * .62, '#3a0806');
    g.circle(jx, ky, kr * .5, '#ff4030', .55 + .45 * breath);
    g.circle(jx - kr * .15, ky - kr * .17, kr * .16, '#ffd0c0', .7 * breath);
  },
};
