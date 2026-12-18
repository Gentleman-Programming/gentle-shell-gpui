// Water: an example reminder. A center notice every N minutes and a short
// rain of drops on the canvas. Kept small on purpose; the built-in water
// reminder in Configuration is separate and keeps its own schedule.

const TEXT = {
  en: { title: 'Time for some water', body: 'A glass now keeps the headache away.', done: 'Done' },
  es: { title: 'Hora de tomar agua', body: 'Un vaso ahora te evita el dolor de cabeza.', done: 'Listo' },
};
const DROPS = 24;
const FALL = 1.4; // seconds one drop takes to cross the window

let timer = null;

function schedule(values) {
  if (timer !== null) gentle.cancel(timer);
  timer = values.enabled ? gentle.every(values['every-minutes'] * 60_000, remind) : null;
}

function remind() {
  const t = TEXT[gentle.language] ?? TEXT.en;
  gentle.notify({
    id: 'drink',
    placement: 'center',
    title: t.title,
    body: t.body,
    actions: [{ id: 'done', label: t.done }],
    timeoutMs: 60_000,
  });
  gentle.overlay.play(3_000);
}

// Each drop's column and start, fixed so every frame agrees.
const drops = Array.from({ length: DROPS }, (_, i) => ({
  x: ((i * 37) % 100) / 100,
  delay: (((i * 53) % 100) / 100) * 1.2,
}));

gentle.canvas.draw((g, t) => {
  for (const d of drops) {
    // A still frame shows the drops half-way, without motion.
    const k = g.moving ? (t - d.delay) / FALL : 0.5;
    if (k < 0 || k > 1) continue;
    const x = d.x * g.width;
    const y = k * g.height;
    g.ellipse(x, y, 3, 6, '#5ab4ff', 0.8 * (1 - k * 0.5));
    g.glow(x, y, 14, '#5ab4ff', 0.25);
  }
});

gentle.on('command', ({ id }) => {
  if (id === 'show') remind();
});
gentle.on('settings', ({ values }) => schedule(values));

schedule(gentle.settings);
