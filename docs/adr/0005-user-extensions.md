# ADR 0005: User extensions run as JavaScript on their own thread, over generic core surfaces

- **Status:** accepted for phase 1; later phases are proposals that need their own evidence.
- **Date:** 2026-12-17
- **Replaces:** the WASM runtime proposed in [#822](https://github.com/Gentleman-Programming/gentle-shell-gpui/issues/822) (branches `feat/822-*`).

## Context

People want integrations in Desktop (a water reminder, a PDF preview, Docker, a database explorer, a terminal tool, a graph view) without the maintainers writing and keeping each one. The core may grow, but only with **general** surfaces that every extension shares, never with code for one extension. And an extension must never freeze the window.

Four throwaway spikes measured the options on an Apple M4 (10 cores, 16 GB), release builds unless stated. They are **prototype evidence**: they guided this decision, and phase 1 must re-measure what it ships.

| Question | Result (prototype) |
| --- | --- |
| `gpui-shell` 1.0.0 as the runtime | Runs scripts on the UI thread by design: a loop in a timer froze the window 5.000 s, every tick. +26.5 MB binary; its QuickJS clashed with the app's (SIGSEGV). |
| WASM (#822) | ~33,000 lines and still no timers, events, notice actions or drawing; 212 lines of Rust to count glasses of water, plus a `wasm32` toolchain. The cost came from a declarative API per use case, not from WASM; JS wins on author friction and on reusing the QuickJS the app already ships (+0.1 MB, against +9 MB for Wasmtime). |
| One QuickJS thread per extension, 50 loaded | +22 MB, all loaded in ~20 ms; UI-thread work per tick (poll + frame + draw) p99 ≤ 0.30 ms; 52 threads. CPU added: idle 0 %, 10 timers 0.4 %, 5 drawing 6 % of a core. |
| Runaway extension (`while(true){}` in a timer or a draw) | Disabled by the supervisor in 0.3–0.7 s. Extension-attributable UI-thread time stayed ≤ 1.91 ms per tick; whole-window draws reached 10.3 ms in loaded runs and 17 ms twice in cold first runs that were never attributed. |
| Budget clock under a saturated CPU | The prototype's wall-clock supervisor disabled a healthy extension in 19 of 20 runs. A replica timing the same calls with the thread's CPU time counted 0 overruns in 20 runs (a replica, not the supervisor itself). |
| Water reminder rebuilt as an extension | Real app, 60 s of animation: 14.6 s of process CPU against 22.5 s for the native one (0.65×), idle equal; in a test window the extension's threads used 3.2× the native CPU. The gap is not explained (frame rates were not measured; the extension woke ~3× more often). Timing, settings, drawing and strings matched; the card layout was approximate, reduced motion and background behavior differed, and it needed settings declared in the manifest, an app clock, the language, theme colors, still frames and canvas text. |
| WebView panel (pdf.js, a 500-node graph, audio) | Isolation, memory (~14 MB per empty panel plus ~15–18 MB shared), cold open (~110–160 ms median; 2 of 84 cold opens never answered, cause unknown) and hidden cost (0.1 %) pass. **Fails**: creating the native view blocks the UI thread 49–154 ms cold (it must run there on macOS), and in the real app a corner notice sits behind the page, Escape does not return focus and the dock covers the layout. |
| `gpui-shell` without its engine, as a UI-tree renderer | Works only with an 843-line patch (a 500-line engine stub that panics if reached); the tree is not sendable across threads. The *design* it forced is what we keep. |

## Decision

1. **Runtime.** Each enabled extension is a package folder with `extension.json` and `main.js`. Its JavaScript runs in its own QuickJS runtime (the app's `rquickjs`) on its own thread: one runtime per extension per app, shared by every window. It never runs on the UI thread and never touches GPUI.
2. **Messages only, bounded.** The extension sends descriptions (notices, canvas frames, logs, storage changes) as messages; the core validates and draws them. Every channel is bounded: canvas frames are a latest-only slot (a new frame replaces an unread one), other messages go through a bounded queue, and the UI thread handles at most a fixed amount of extension work per frame. An extension that fills its queue waits on its own thread; the UI never waits for an extension. Events to the extension (timers, actions, commands, settings) are bounded too; repeated timer ticks coalesce.
3. **Budgets on thread CPU time.** Each call into the extension is billed together with the host work it causes on the extension thread (converting and checking its messages, running its promise jobs): 50 ms for a timer or event, 16 ms for a draw frame, 500 ms to load. The heap is limited to 32 MiB and the stack to 256 KiB. The clock is the extension thread's CPU time (`CLOCK_THREAD_CPUTIME_ID` on macOS and Linux, `GetThreadTimes` on Windows); a call overruns only when it exceeds its budget by more than the clock's resolution (about 15.6 ms on Windows). Three handler or draw overruns within 60 s disable the extension; a load that overruns disables it at once.
4. **Sustained use is throttled, not just strikes.** A call under its budget can still repeat often. When an extension's CPU over the last 5 s exceeds half a core, the host delays its next events and frames until it falls back under. Frames are paced like theme scenes: the next one comes no sooner than 4× the last draw's CPU time (between 16 ms and 1 s). At most 64 live timers, none with a period under 10 ms; a tick that runs late doesn't move the next one, which may then come sooner than a period later.
5. **Fatal failures disable at once.** A `main.js` that does not load, heap exhaustion or a panic in the extension thread disable the extension immediately with the reason. A package whose manifest is rejected cannot be enabled, and one that was enabled stays off, with the problems shown. The disabled state and its reason survive a restart. Enabling again starts a fresh runtime. Disabling discards the extension's queued notices, frames and timers; its thread is asked to stop and an interrupt ends any running call.
6. **Generic surfaces only.** The core keeps surfaces every extension shares. A need that does not fit gets a general primitive, reviewed as such; the core never contains code for one extension (no `docker`, no `pdf`, no `water` in Rust).
7. **Core-owned policy.** Notices: the same extension and id replace the previous one; one center notice at a time, the rest wait in order; at most three corner notices; at most 8 waiting per extension (one more drops that extension's oldest waiting notice); a freed slot goes to the waiting notice whose extension shows the fewest; closing without choosing emits `dismissed`; every notice shows which extension sent it and can be closed by the person. Canvas: one extension's overlay plays at a time (others wait), at most 12,000 shapes and 2^17 points per frame, every number finite, checked on the extension thread before the frame reaches the UI; it plays in the active window. While nobody can see it (the window is not focused and the person did not ask animations to keep running, or motion is reduced) it draws one still frame and then nothing, with the theme background's rule. Theme, language, focus, accessibility and layout stay with the core.
8. **Contract `api`.** The manifest declares the contract it was written for as an integer, `"api": 0` today. The app runs only packages whose `api` it supports and explains the mismatch otherwise. Every breaking change increments the number; the contract is experimental until the reference extensions in the phases below run on one number unchanged, and that number is then declared stable.

## Trust model

An extension is code written by someone else that runs inside the app's process.

- **Nothing runs until the person enables it.** A package found in the extensions folder starts disabled. Enabling shows what it declares. Consent is bound to the package's content: the app stores a digest of `extension.json` and every `.js` file at the moment the person enabled it, and a package whose content changed since then is not started until enabled again.
- **Identity.** The id is lowercase letters, digits and single hyphens, starts with a letter, is not a Windows device name, and must equal the package folder's name, so two packages can never share one. The entry point is always `main.js`. Packages that are symbolic links, or whose `extension.json`/`main.js` are links or too large (64 KiB / 1 MiB), are rejected; at most 100 packages are scanned.
- **Where things live.** Packages: `<app data>/user-extensions/<id>/`, written by the person. Host-owned state: storage in `<app data>/user-extension-data/<id>/`, the enabled digests and disable reasons in the app's `settings.json`; logs live in memory only. Neither is Gentle Shell's own extension folder, which the app already uses for its RPC extensions.
- **Phase 1 grants no ambient authority.** No files, network, processes, environment or other extensions' data: private storage, its declared settings, timers and the generic surfaces. `rquickjs` is built without QuickJS's `std`/`os` modules and the app installs no module loader, so `import` fails. `eval` stays; it adds no authority. The host knows which extension a thread belongs to; nothing the script sends can change it, and every message is parsed into a closed set of typed operations, with anything else counted as an error.
- **A thread is not a security boundary.** A memory-safety bug in QuickJS, or an abort, takes the process with it. That is acceptable while every surface is sandboxed and packages are installed by hand; it is **not** acceptable for an unreviewed catalog. Before a catalog, or before granting `process`, the protocol (plain JSON messages, no shared memory) lets the same extensions move to a separate process without changing their code.
- **`process` and the terminal surface wait for that process.** Whatever a package's origin (a catalog, a download installed by hand, a folder the person wrote), both stay disabled until extensions run out of process. A separate process contains crashes and keeps the app stable; it is **not** a security sandbox, and it does not reduce what `process` is shown as (*full access*).
- **Stopping is confirmed, never assumed.** A stop interrupts the extension's code, then the host waits for its thread to end (saving its storage) without blocking the UI thread. Only then may the same extension start again or its package and storage be deleted, and every output, result or surface of an earlier runtime of the same id is dropped by its generation. A thread that does not end within a bounded wait is shown as not stopped: it is not restarted and its storage is not deleted while it lives, until the app restarts (a thread can't be killed; a process can).
- **Capabilities are classes, shown before enabling** (phase 3): `fs` (paths the person picks), `net` (declared domains), `secrets` (the system keychain) and `process`. `process` is shown as *full access*: an extension that runs commands has the person's authority, and a domain list does not change that. `fs: read` with `net` is shown as able to send files out. Updates that add a capability ask again.

## Limits

| What | Limit |
| --- | --- |
| Storage | 1 MiB serialized per extension, 64 KiB per value, keys of 1–128 chars, nesting ≤ 32. Saved at most once per second, atomically (temporary file and rename), and on disable and exit. A file that isn't valid storage is kept aside as `storage.json.corrupt` and the extension starts empty, with a log line; one that can't be read, or a bad one that can't be set aside, stays in place and nothing is saved over it until the extension starts again. Removing an extension in Configuration deletes its package and its data. |
| Logs | The last 200 lines, ≤ 500 chars each, shown in the extension's details. |
| Commands, settings | ≤ 32 each per extension. Commands appear in the palette as "*Extension name*: *title*". |
| Notices | Title ≤ 120 chars, body ≤ 1,000, action labels ≤ 40 (longer text is cut with `…`); ≤ 3 actions; ≤ 8 waiting per extension. |
| Canvas | ≤ 12,000 shapes, ≤ 2^17 points, finite numbers; one overlay at a time. |

## Protocol `api: 0` (phase 1)

`main.js` runs as a script with a global `gentle`. Times are milliseconds except the canvas time `t`, which is seconds since the overlay started (the theme scenes' convention).

| Call | What it does |
| --- | --- |
| `every(ms, fn)`, `after(ms, fn)` → id; `cancel(id)` | Timers run by the host on the extension's thread. |
| `on(event, fn)` | `command` `{ id }`; `action` `{ notice, action }`; `dismissed` `{ notice }`; `settings` `{ values }`; `language` `{ language }`. `command`, `action` and `dismissed` arrive in the order they happened; `settings` and `language` keep only their latest value and run before the events still waiting; events for a notice that was replaced are dropped. |
| `storage.get(key)`, `storage.set(key, value)`, `storage.remove(key)` | Private JSON. Reads are local to the extension's thread; `set` throws when a limit is exceeded. |
| `settings` | Current values of the declared settings, resolved against their declarations. |
| `notify({ id, title, body, actions, placement, timeoutMs })` | A notice under the core policy. `placement` is `"corner"` (default) or `"center"`. |
| `canvas.draw((g, t) => …)`, `overlay.play(ms)` | Drawing commands in the theme scenes' format (`kit.js`); `g.moving` is false for the still frame. |
| `uptime()`, `language` | Milliseconds since the app started; the interface language code. |
| `log(...values)` | A line in the extension's log. |

The manifest:

```json
{
  "api": 0,
  "id": "water",
  "name": { "en": "Water reminder", "es": "Recordatorio de agua" },
  "version": "0.1.0",
  "description": "Reminds you to drink water.",
  "commands": [{ "id": "show", "title": "Show the reminder now" }],
  "settings": [
    { "id": "enabled", "type": "toggle", "title": "Remind me", "default": true },
    { "id": "every-minutes", "type": "choice", "title": "Every", "choices": [20, 30, 60], "labels": ["20 min", "30 min", "1 h"], "default": 60 }
  ]
}
```

Setting types: `toggle`, `choice` (`choices` and optional `labels`), `text` (`maxLength` ≤ 1,024) and `number` (`min`, `max`, `step`). A stored value that is missing or invalid falls back to its default, field by field. Every text the manifest declares for the person (names, descriptions, titles, labels) may be a string or a map from language to string that includes `"en"`. Notice text (`title`, `body`, action labels) is a plain string: the extension localizes what it builds at run time with `gentle.language`. Unknown fields are ignored; wrong types are errors. Configuration explains a rejected package in the person's language and shows the exact problems as the author wrote them (field names and limits, in English), like a compiler message.

## Phases

| Phase | Delivers | Proven by |
| --- | --- | --- |
| 1 (PRs 1–4 of this series) | Runtime, budgets and throttling, supervisor, notices, canvas overlay, commands in the palette, storage, declared settings with their page in Configuration, packages found in the extensions folder with content-bound consent | A runaway example disabled without affecting the window; the water reminder as an opt-in example (native Hydration stays and is scheduled independently) |
| 2 | Package manager (preview, permission diff on update, safe archive extraction — rescued from #822, which is free of Wasmtime), managed UI tree on gpui-kit mounted as a real pane (serializable tree, host-owned text input, virtual rows) | A 1,000-row list and a text field that never wait for the extension |
| 3 | Out-of-process runtime (required before `process` and the terminal surface); `fs`, `net`, `secrets`, `process`, terminal surface | Docker, a database explorer, a terminal tool; a crashing engine that leaves the app running |
| 4 | WebView panel, only once the notice stacking, Escape and layout failures are fixed and Windows and Linux are measured | PDF preview, an interactive graph |
| 5 | Declare a stable `api`, template | The reference extensions run unchanged |

Experimental TypeScript types for `api: 0` and a development mode (a folder watched and reloaded on change) come as soon as the host waits for a stopped runtime, before phase 5. The development mode has its own consent, separate from that of installed packages, and never applies to them.

## Consequences

- Maintainers stop owning integrations and start owning a **public contract**. That is why it stays experimental until real extensions have shaped it, and why every surface is general.
- Some things will never fit: direct GPUI access, native views, per-frame zero-latency interaction (a code editor, an action game). Measured prototype round trips: a notice action reached the extension and its storage in ~7 ms in the app; a click redrawing a managed tree took ~0.5–0.9 ms in a test window.
- The 32 MiB heap bounds QuickJS's allocations, not everything an extension costs (native buffers, frames, queues). The aggregate is bounded first by a maximum number of active extensions, then by a budget shared by all of them for CPU, memory and messages; until the host enforces the maximum, it is bounded only by how many extensions the person enables. Configuration shows each one's status so a heavy one can be found.
- Not yet proven: Windows and Linux numbers and clock behavior, many extensions drawing on slow hardware, the out-of-process path, the 3.2× vs 0.65× CPU gap of the water reminder.

## Alternatives rejected

- **gpui-shell, forked or patched:** single-threaded by design; the renderer is typed against its engine.
- **WASM:** viable technically, rejected on author friction and a second engine.
- **Two runtimes:** doubles SDK, manifest, permissions and lifecycle.
- **WebView for all UI:** fails the freeze rule on mount and integrates poorly today; kept as a gated phase-4 surface.
