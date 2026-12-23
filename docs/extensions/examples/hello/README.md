# hello

The smallest useful extension: a palette command, a corner notice with two actions, and a counter in private storage.

| Try | What happens |
| --- | --- |
| Palette (⌘K) → **Hello: Say hello** | A corner notice with **Click** and **Done**. |
| **Click** | The count goes up, is stored, and the notice shows it (same `id`, so it replaces itself). |
| **Done** | The notice closes. |
| Close it with × | The log gets a `dismissed` line (Configuration → Extensions → Hello). |

Install: copy this folder to `<app data>/user-extensions/hello/` and enable it in Configuration → Extensions. See the [author guide](../../../extensions.md).
