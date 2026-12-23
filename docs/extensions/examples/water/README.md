# water

An example reminder: a center notice every 20 min to 2 hours and a three-second rain of drops on the canvas. It shows settings declared in the manifest, a repeating timer that follows them, and a canvas with a still frame.

**Separate from the built-in reminder.** Configuration → Water reminder is the app's own and keeps its own schedule. If both are on, both remind you; turn one off.

| Piece | Where |
| --- | --- |
| `enabled`, `every-minutes` settings | `extension.json`, drawn in Configuration → Extensions → Water reminder (example) |
| Rescheduling when a setting changes | `main.js`, the `settings` event |
| Center notice | `gentle.notify({ placement: 'center', … })` |
| Drops | `gentle.canvas.draw` and `gentle.overlay.play(3000)`; with reduced motion or the window in the background, one still frame |

Install: copy this folder to `<app data>/user-extensions/water/` and enable it in Configuration → Extensions. Palette → **Water reminder (example): Show the reminder now** tries it at once. See the [author guide](../../../extensions.md).
