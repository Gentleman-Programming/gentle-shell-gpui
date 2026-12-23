// Hello: a palette command that shows a corner notice with two actions and
// counts the clicks in private storage.

const TEXT = {
  en: { title: 'Hello!', body: n => `You have clicked ${n} times.`, click: 'Click', done: 'Done' },
  es: { title: '¡Hola!', body: n => `Has hecho clic ${n} veces.`, click: 'Clic', done: 'Listo' },
};
const text = () => TEXT[gentle.language] ?? TEXT.en;
const clicks = () => gentle.storage.get('clicks') ?? 0;

function show() {
  const t = text();
  gentle.notify({
    id: 'hello',
    title: t.title,
    body: t.body(clicks()),
    actions: [
      { id: 'click', label: t.click },
      { id: 'done', label: t.done },
    ],
  });
}

gentle.on('command', ({ id }) => {
  if (id === 'say-hello') show();
});

gentle.on('action', ({ notice, action }) => {
  if (notice !== 'hello') return;
  if (action === 'click') {
    gentle.storage.set('clicks', clicks() + 1);
    show(); // the same id replaces the notice, now with the new count
  }
});

gentle.on('dismissed', ({ notice }) => gentle.log(`${notice} closed without a choice`));
