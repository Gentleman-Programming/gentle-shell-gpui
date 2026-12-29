# Writing an extension

A user extension is a small JavaScript program the app runs for you: a reminder, a counter, a notice when something happens, a short animation over the window. This guide is for `"api": 0`, the first contract; the design and its evidence are in [ADR 0005](adr/0005-user-extensions.md). Ready-to-copy packages are in [`extensions/examples/`](extensions/examples/).

> **Partly there.** This version finds packages and runs the ones already enabled, with their notices, storage and overlay. Still to come: Configuration → Extensions, which enables, sets up and removes them and shows their log, and extension commands in the palette. Until then nothing in the app enables a new package; the steps below that use either describe how it will work.

> **Experimental.** `api: 0` may change: every breaking change raises the number, and the app explains a package written for another one.

User extensions are not Gentle Shell's (Pi's) extensions. Those run inside each agent's process and talk to the agent; these run in the app and talk only to the app.

## What an extension can and can't do

| Can (phase 1) | Can't (yet) |
| --- | --- |
| Run timers, react to its commands, notices, settings and the language | Read or write files outside its own storage |
| Show notices (corner or center) with up to three actions | Reach the network |
| Add commands to the palette | Start processes or read the environment |
| Declare settings, drawn for it in Configuration | See other extensions or their data |
| Keep private JSON storage | `import` modules or load other files: all code goes in `main.js` |
| Draw a short animation on an overlay canvas | Add panes, panels or its own UI |

Files, network, secrets and processes are phase 3; panes with their own UI are phase 2; web views are phase 4 ([phases](adr/0005-user-extensions.md#phases)). Some things will [never be possible](#what-will-never-be-possible).

## Your first extension in five minutes

**1. Find the extensions folder.** It lives in the app's data folder (`<app data>`):

| System | `<app data>/user-extensions/` |
| --- | --- |
| macOS | `~/Library/Application Support/gentle-shell-gpui/user-extensions/` |
| Windows | `%APPDATA%\gentle-shell-gpui\user-extensions\` |
| Linux | `$XDG_DATA_HOME/gentle-shell-gpui/user-extensions/` (default `~/.local/share/…`) |

An app started with `GENTLE_SHELL_GPUI_DATA_DIR=<dir>` uses `<dir>/user-extensions/` instead ([isolated testing](development.md#isolated-testing)).

**2. Make a folder named after the id**, with two files:

```text
user-extensions/
└── hello/
    ├── extension.json
    └── main.js
```

The names must be exactly these, in lower case, on every system: a package with `Main.js` or `main.JS` is rejected.

`extension.json`:

```json
{
  "api": 0,
  "id": "hello",
  "name": "Hello",
  "version": "0.1.0",
  "commands": [{ "id": "say-hello", "title": "Say hello" }]
}
```

`main.js`:

```js
gentle.on('command', ({ id }) => {
  if (id === 'say-hello') gentle.notify({ id: 'hi', title: 'Hello!', body: 'From my first extension.' });
});
```

**3. Enable it** in Configuration → Extensions. A new package always starts disabled: nothing of it runs until you enable it.

**4. Try it**: open the palette (⌘K) and run **Hello: Say hello**.

**5. Edit and enable again.** Enabling is bound to the package's content (a digest of `extension.json` and every `.js` file). After you change any of them, the next time the app reads the folder (when it starts, or when Configuration → Extensions reloads it) the extension stops and waits until you enable it again. Enabling reads the files afresh, so it runs what you just saved.

## The manifest: `extension.json`

| Field | Type | Rules |
| --- | --- | --- |
| `api` | number | Required. `0`. Another number is the only error reported ("needs a different version of Gentle Shell"). |
| `id` | string | Required. 1–64 characters of `a-z`, `0-9` and `-`, starts with a letter, no `--`, not a Windows device name (`con`, `nul`, `com1`…). Must equal the folder's name. |
| `name` | text | Required. 1–80 characters. |
| `version` | string | Required. 1–32 characters, any format. |
| `description` | text | Optional. Up to 500 characters. |
| `commands` | list | Optional. At most 32 of `{ "id", "title" }`: ids follow the id rule and are unique, titles are text of 1–80 characters. |
| `settings` | list | Optional. At most 32; see [Settings](#settings). |

- **Text** is a string, or an object of language code → string that must include `"en"`, the fallback for every other language: `{ "en": "Water reminder", "es": "Recordatorio de agua" }`.
- **Unknown fields are ignored**, so a newer manifest still loads; a known field with the wrong type is an error.
- **The entry point is always `main.js`** at the package root (a `"main"` field is ignored). `extension.json` and `main.js` must be named exactly so, in lower case, even where the system ignores case.
- **Package limits:** `extension.json` up to 64 KiB, `main.js` up to 1 MiB; the package folder and both files may not be symbolic links; at most 100 packages are looked at.

### Settings

Each setting has `id` (the id rule, unique), `type`, `title` (text, 1–80), an optional `description` (text, up to 500) and a required `default` that must be valid for its type.

```json
"settings": [
  { "id": "enabled", "type": "toggle", "title": "Remind me", "default": true },
  { "id": "every-minutes", "type": "choice", "title": "Every",
    "choices": [20, 30, 60], "labels": ["20 min", "30 min", { "en": "1 hour", "es": "1 hora" }], "default": 60 },
  { "id": "greeting", "type": "text", "title": "Greeting", "maxLength": 40, "default": "Hi" },
  { "id": "volume", "type": "number", "title": "Volume", "min": 0, "max": 100, "step": 5, "default": 50 }
]
```

| `type` | Value | Extra fields |
| --- | --- | --- |
| `toggle` | `true` or `false` | none |
| `choice` | one of `choices` | `choices`: 1–32 entries, all numbers or all strings (1–80 characters), no repeats. `labels`: optional, one text per choice. |
| `text` | a string | `maxLength`: whole number 1–1,024 (default 1,024). |
| `number` | any number in range | `min`, `max` (optional; `min` ≤ `max`), `step` (optional, > 0; only paces the control, any number in range is accepted). |

Every number (a `default`, a `min`, a `max`, a `step`, a choice, a stored value) must be one JavaScript holds exactly: a whole number past 2⁵³ that a JavaScript number would round, such as `9007199254740993`, is refused.

A stored value that is missing or no longer fits its declaration falls back to its default, setting by setting. Your code never sees a value its declaration doesn't allow.

### Errors

Configuration explains a rejected package in your language and lists the exact problems in English, each naming its field, all at once:

```text
api: needs a different version of Gentle Shell (extension api 1, this app supports 0)
id: must be 1-64 characters of a-z, 0-9 and -, start with a letter, not contain -- and not be a Windows device name
name: must include "en"
commands[2].title: must be at most 80 characters
commands: duplicate id "show"
settings[0].default: must be one of 20, 30, 60
settings[1].type: must be toggle, choice, text or number
extension.json is larger than 64 KiB
main.js must be in the package's folder, named exactly "main.js"
the folder "Hello" must be named after the extension id "hello"
```

## The `gentle` API

`main.js` runs once as a plain script with one global, `gentle`. Times are milliseconds, except the canvas time `t` (seconds).

| Call | What it does |
| --- | --- |
| `gentle.after(ms, fn)` → id | Calls `fn` once after `ms`. |
| `gentle.every(ms, fn)` → id | Calls `fn` every `ms`. Ticks missed while the extension was busy are not replayed; one that runs late doesn't move the next. |
| `gentle.cancel(id)` | Stops a timer. |
| `gentle.on(event, fn)` | Listens to an [event](#events). |
| `gentle.storage.get(key)` | The stored JSON value, or nothing. |
| `gentle.storage.set(key, value)` | Stores a JSON value. Throws when a [limit](#storage) would be exceeded. |
| `gentle.storage.remove(key)` | Removes a key. |
| `gentle.settings` | Current values of the declared settings: `{ "every-minutes": 60, … }`. |
| `gentle.notify(notice)` | Shows a [notice](#notices). |
| `gentle.canvas.draw((g, t) => …)` | The function that draws the [canvas](#canvas). |
| `gentle.overlay.play(ms)` | Shows the canvas over the window for `ms`. |
| `gentle.uptime()` | Milliseconds since the app started. |
| `gentle.language` | The interface language code (`"en"`, `"es"`). |
| `gentle.log(...values)` | A line in the extension's [log](#debugging). |

Timers: at most 64 live at once (one more fails); a delay under 10 ms becomes 10 ms (negative and `NaN` too), and one over 2³¹−1 ms (about 24.8 days) becomes that. The 10 ms minimum is on the period you ask for, not on the time between two calls: a repeating timer keeps its cadence, so after a late call the next may come sooner than `ms` later. There is no `setTimeout`, `fetch`, `require` or `import`. Promises work; their jobs run on the extension's thread and count toward the call that queued them.

### Events

| `event` | Payload | When |
| --- | --- | --- |
| `command` | `{ id }` | The person ran one of your commands from the palette. |
| `action` | `{ notice, action }` | The person chose an action of your notice (`notice` and `action` are their ids). |
| `dismissed` | `{ notice }` | The person closed your notice without choosing an action. |
| `settings` | `{ values }` | A setting changed in Configuration; `values` has every setting. |
| `language` | `{ language }` | The interface language changed. |

`command`, `action` and `dismissed` arrive in the order they happened. `settings` and `language` are state: changes that arrive while your code is busy become one event with the latest values, handled before the `command`, `action` and `dismissed` events still waiting. Events for a notice you have since replaced are dropped.

## Budgets: what disables an extension

Your code runs on its own thread, never on the window's: a slow extension never freezes the app. The supervisor measures the **CPU time of that thread** (not the clock on the wall, so a busy computer doesn't punish healthy code), including the host's work for the call (checking your notices and frames, running your promise jobs).

| Call | Budget |
| --- | --- |
| Running `main.js` | 500 ms |
| One timer callback or event handler | 50 ms |
| One canvas frame | 16 ms |
| Heap | 32 MiB |
| Stack | 256 KiB |

| What happens | Result |
| --- | --- |
| A handler or frame goes past its budget | It is interrupted and counts as one overrun. Only time beyond the budget plus the clock's resolution counts (about 15.6 ms on Windows). |
| 3 overruns within 60 s | **Disabled.** The reason names the budget, its limit and the time measured. |
| `main.js` throws, doesn't compile or runs past 500 ms | **Disabled at once.** |
| The heap reaches 32 MiB, or the extension's thread fails | **Disabled at once.** |
| More than half a core over the last 5 s | Not disabled: its next events and frames are **delayed** until it falls back under. |

A disabled extension stays disabled after a restart, with its reason, until you enable it again; enabling starts a fresh runtime. Disabling drops its notices, frames and timers. The [`runaway`](extensions/examples/runaway/) example shows it.

## Storage

One private JSON object per extension, kept in memory on its thread; `get` never waits on the disk.

| Limit | Value |
| --- | --- |
| Whole storage | 1 MiB serialized |
| One value | 64 KiB serialized |
| Key | 1–128 characters |
| Nesting | 32 levels of arrays and objects |

- **Saving:** at most once a second, atomically (temporary file, then rename), and when the extension is disabled and when the app quits. A change made less than a second before a crash can be lost.
- **Where:** `<app data>/user-extension-data/<id>/storage.json`, written only by the app. Don't edit it while the app runs.
- **Unreadable file:** one that isn't valid JSON or breaks these limits is kept aside as `storage.json.corrupt`; the extension starts with empty storage and a line in its log. One the app can't read at all (a permission, a disk error) stays where it is: the extension starts empty, with a line in its log, and its storage isn't saved over that file. The same holds for a bad file the app can't set aside (the log says so): nothing is saved while the extension runs, even if the problem goes away; restart it to try again.
- **Removing** the extension in Configuration deletes its package and its storage.

## Notices

```js
gentle.notify({
  id: 'drink',                        // required; the id rule (a-z, 0-9, -)
  title: 'Time for some water',       // required, cut at 120 characters
  body: 'Two hours since the last glass.', // optional, cut at 1,000
  actions: [{ id: 'done', label: 'Done' }, { id: 'later', label: 'Later' }], // up to 3, labels cut at 40
  placement: 'center',                // "corner" (default) or "center"
  timeoutMs: 60000,                   // optional: closes by itself this long after it shows (at most 2³¹−1 ms)
});
```

Too-long text is cut with `…`. A missing or bad id or title, more than three actions, two actions with one id, an unknown `placement`, a `timeoutMs` that isn't a positive whole number or a wrong type rejects the notice, with every problem in one message. A longer `timeoutMs` becomes 2³¹−1 ms (about 24.8 days), as a timer's delay does.

The app keeps notices calm, whatever extensions send:

| Rule | Effect |
| --- | --- |
| Same extension, same `id` | Replaces the earlier notice where it stands; with another `placement`, it moves there and may wait its turn. |
| Center | One visible at a time; the rest wait in order. |
| Corner | At most three visible; the rest wait. |
| A slot frees up | It goes to the waiting notice whose extension shows the fewest. |
| 8 waiting per extension | One more drops that extension's oldest waiting notice (no `dismissed` for it). |
| Closed without an action | Sends `dismissed`. |

Every notice shows which extension sent it and can always be closed by the person. A center notice takes the keyboard while it shows, so Escape closes it (as `dismissed`); a `timeoutMs` counts from when the notice shows, and running out also sends `dismissed`. Notices appear in the active window.

## Canvas

The canvas is an overlay over the active window for short animations (a celebration, drops of water). Register the drawing function once, then play it:

```js
gentle.canvas.draw((g, t) => {
  const y = g.moving ? (t % 1) * g.height : g.height / 2;
  g.circle(g.width / 2, y, 8, '#5ab4ff');
});
gentle.overlay.play(2000); // two seconds
```

`t` is seconds since the overlay started; `g.width` and `g.height` are its size in pixels; `g.moving` is `false` for a still frame. The calls are the theme scenes' kit ([`kit.js`](../crates/app/src/shared/backdrop/kit.js)):

| Call | Draws |
| --- | --- |
| `g.rect(x, y, w, h, color, alpha = 1, radius = 0)` | A filled rectangle, rounded by `radius`. |
| `g.circle(x, y, r, color, alpha = 1)` | A filled circle centered on (x, y). |
| `g.ellipse(x, y, rx, ry, color, alpha = 1)` | A filled ellipse. |
| `g.line(x1, y1, x2, y2, color, alpha = 1, width = 1)` | A line. |
| `g.poly([x0, y0, x1, y1, …], color, alpha = 1)` | A filled polygon (3 points or more). |
| `g.polyline([x0, y0, …], color, alpha = 1, width = 1)` | An open stroke (2 points or more). |
| `g.text(x, y, text, color, alpha = 1, size = 13, bold = false)` | Monospace text centered on (x, y). |
| `g.glow(x, y, r, color, alpha = 1)` | A soft radial glow fading out at `r`. |
| `g.gradient(x, y, w, h, angle, from, to, alpha = 1)` | A rectangle with a linear gradient; `angle` in degrees, 180 = top to bottom. |
| `g.path()` | A path: `moveTo(x, y)`, `lineTo(x, y)`, `quadTo(cx, cy, x, y)`, `curveTo(c1x, c1y, c2x, c2y, x, y)`, `arc(cx, cy, r, from, to)` (radians), `ellipse(cx, cy, rx, ry)`, `rect(x, y, w, h)`, `close()`, then `fill(color, alpha = 1)`, `stroke(color, alpha = 1, width = 1)` or `fillGradient(angle, from, to, alpha = 1)`. Build it once and draw it many times. |
| `g.save()`, `g.restore()`, `g.resetTransform()`, `g.translate(x, y)`, `g.scale(sx, sy = sx)`, `g.rotate(radians)` | The transform for the calls after them. |

Colors are `'#rgb'`, `'#rrggbb'`, `'#rrggbbaa'`, `'rgb(…)'`, `'rgba(…)'` or a number `0xRRGGBB`; anything else is white. `alpha` goes from 0 to 1.

| Rule | Effect |
| --- | --- |
| Per frame | At most 12,000 shapes and 131,072 (2¹⁷) points; every number finite. |
| Pace | The next frame comes no sooner than 4× the last frame's CPU time, between 16 ms and 1 s; playing again doesn't skip that wait. |
| One overlay at a time | Another extension's `play` waits until the current one ends. Its `ms`, and `t`, start when it shows. It plays in the active window. |
| Nobody can see it | When the window isn't focused (and the person didn't ask animations to keep running) or motion is reduced, the canvas draws one still frame (`g.moving` is `false`) and then nothing, as the theme backgrounds do. |

## Debugging

- **Log:** `gentle.log(...)` writes a line to the extension's log, shown in its details in Configuration → Extensions: the last 200 lines, each cut at 500 characters.
- **Why it was disabled:** the same details show the status and the reason (the budget and the time measured, the error `main.js` threw, out of memory). A package that never loaded shows its manifest problems there.
- **Iterate:** edit the files, then enable the extension again (its content changed). Keep the log on while developing; remove noisy lines before sharing.
- **Try without your real data:** start a separate app with `GENTLE_SHELL_GPUI_DATA_DIR=$(mktemp -d)` ([isolated testing](development.md#isolated-testing)).

## What will never be possible

Extensions describe what to show; the app draws it. These don't fit that model and won't be added ([ADR 0005, Consequences](adr/0005-user-extensions.md#consequences)):

- Direct access to GPUI, the app's internals or another extension.
- Native views inside the window.
- Per-frame, zero-latency interaction such as a code editor or an action game: a notice action reaches an extension in a few milliseconds, not within a frame.
- Running code on the window's thread, or code that runs before you enable it.
