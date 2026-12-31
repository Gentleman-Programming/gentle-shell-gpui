# runaway

A broken extension on purpose: every 2 seconds a timer runs `for (;;) {}`.

| Time after enabling | What happens |
| --- | --- |
| 2 s | The tick passes its 50 ms CPU budget, is interrupted: overrun 1. |
| 4 s | Overrun 2. |
| 6 s | Overrun 3 within 60 s: the extension is **disabled**. |

The window keeps responding the whole time: the loop runs on the extension's own thread. Configuration → Extensions → Runaway shows it disabled, the reason (the handler budget, 50 ms, and the CPU time measured) and the log's `tick: looping` lines. It stays disabled after a restart until you enable it again.

Install: copy this folder to `<app data>/user-extensions/runaway/` and enable it in Configuration → Extensions. See [Budgets](../../../extensions.md#budgets-what-disables-an-extension).
