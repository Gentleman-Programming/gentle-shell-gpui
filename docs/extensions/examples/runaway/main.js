// Runaway: misbehaves on purpose. Every 2 s a timer loops forever. Each
// tick is interrupted past its 50 ms budget and counts as one overrun; the
// third within 60 s disables the extension, about 6 s after it starts.

gentle.log('started: the first tick in 2 s loops forever');

gentle.every(2_000, () => {
  gentle.log('tick: looping');
  for (;;) {}
});
