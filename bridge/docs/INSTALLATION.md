# Installation discovery (stage 8G.1)

The extension and the CLI share protocol v1. Starting a UI-enabled session
with the extension automatically publishes a private installation locator
after successful session registration. The locator persists after all
sessions stop; it describes the last successfully registered installation,
not a running agent. A locator failure is reported without stopping IPC
or removing the session.

## Stable per-account locator

- Linux/macOS: `~/.local/state/gentle-session-bridge/installation.json`, using
  the OS account home (independent of XDG_STATE_HOME).
- Windows: the existing registered profile's
  `AppData/Local/gentle-session-bridge/installation.json`. The explicitly
  configured GENTLE_BRIDGE_WINDOWS_STATE_ROOT override remains supported.

Schema 1 contains `schemaVersion`, `protocolVersion`, `packageVersion`,
`platform`, `arch`, absolute `node`, absolute `cli`, and absolute
`registry` paths. The registry path is the actual directory chosen by the
extension, including an XDG override. It is metadata, not authorization
to execute or read arbitrary files. Clients must validate the manifest and
probe the CLI before use. The manifest contains no SSH credentials, prompts,
history or per-project directories. The latest registration wins if
multiple checkouts are used by one account. Reading an absent locator
returns null and creates no directories.

The locator is atomically replaced, limited to 16 KiB, and protected using
the existing account-private directory and permission checks. Symlinks,
incompatible versions, foreign ownership and unsafe permissions fail closed.

## CLI

For a development checkout:
```sh
npm install
npm run build
node src/bin.mjs version
node src/bin.mjs locate
node src/bin.mjs list
```

Launch the extension once and run locate from another terminal to see the
automatically registered installation. Use `node src/bin.mjs register` to
register this installation explicitly even before launching an agent.
The existing TypeScript development CLI remains available.

The package exposes an npm bin named `gentle-session-bridge`. npm package
builds ship emitted JavaScript in dist/ (Node does not strip TypeScript
from dependencies). For an optional global command from a development
checkout, use `npm link` after building, or `npm pack` and install the
resulting tarball with npm. The package remains private; this is not
a public npm release.

```sh
gentle-session-bridge version
gentle-session-bridge locate
gentle-session-bridge list
gentle-session-bridge relay INSTANCE_ID
```

The existing explicit CLI and Rust helper interface remains compatible.
Stage 8G.2 uses this locator for local discovery in GPUI. Stage 8G.3
will probe it remotely over SSH and handle noninteractive environments.
No SSH credentials or installation automation are included in 8G.1–8G.2.

## Stage 8G.2 — local desktop discovery

The CLI now supports desktop-list and desktop-attach INSTANCE_ID. These
commands use the optional GENTLE_BRIDGE_DESKTOP_REGISTRY environment variable
for the actual advertised registry, rather than guessing the TUI environment.
desktop-list emits the version-1 sessions envelope; desktop-attach emits
the same version-1 attachment acknowledgement as the Rust discovery helper
after verifying hello and ping, then pings every five seconds. EOF or a byte
on stdin closes the client; no agent prompt, abort or process control is sent.

The desktop can now launch the registered Node and CLI directly. Rebuild
the JavaScript distribution after updating the checkout, then start the
extension once to register it. Existing Rust helper commands remain unchanged.
The Linux extension lifecycle test also exercises the direct CLI and checks
that the original runtime survives detach. Remote automatic resolution is
not part of 8G.2.

## Stage 9A — read-only desktop transcript
The updated compiled CLI accepts desktop-watch INSTANCE_ID (local execution
on the agent machine). It uses the advertised registry and the same-user
IPC client; the desktop can invoke it through the verified SSH transport.
Keep stdin open; EOF or a byte detaches without terminating the runtime.
No prompt, abort, control enablement or second agent is started.

Stdout is versioned newline-delimited JSON. Each frame contains version: 1
and instanceId. A snapshot begins with type=snapshot_begin, seq, status,
count; snapshot_row carries index and row; snapshot_end repeats seq.
The receiver must commit only the complete matching snapshot. Subsequent
type=event frames carry seq, kind and data. Message and tool updates carry
the same full authoritative row as IPC; history.reset is followed by a
fresh snapshot. A replay overflow during subscription also reloads history.
On disconnect reopen the same instance for a fresh snapshot; automatic
network reconnect is not introduced by 9A. Limits: 64 KiB per line, 4096
history rows, 32 MiB of row data and 1 MiB pending event output. Excessive
history or a slow consumer fails explicitly rather than silently truncating.

Development validation: npm run validate; npm run build. Re-register the
updated CLI by opening a new Gentle Shell session and use the GPUI
feat/09a-external-chat-stream branch. Older desktop-list and desktop-attach
commands are unchanged. The extension lifecycle test covers read-only watch,
event order, history reset and detach on Linux.

## Stage 9D — desktop prompt

The desktop invokes desktop-prompt INSTANCE_ID on the same host as the runtime, with the registered registry environment. Stdin receives exactly one UTF-8 JSON object followed by EOF, with version=1, type=send_prompt, id (1–64 safe ASCII characters) and text. Maximum prompt size is 16 KiB; leading slash/bang commands, NUL and blank text are rejected. Prompts never appear in process arguments. The helper does not enable control, abort, start another agent or retry requests. The original runtime must authorize external control using /gentle-session-bridge enable. Its existing busy/receipt policy remains authoritative. Stdout returns one JSON control_result with the original request ID, action, ok and code plus version=1 and instanceId. A missing receipt is ambiguous; inspect the original terminal before another submission. Tests cover opt-in, malformed input, same-ID replay and a single dispatch. Run npm run validate and npm run build on the updated checkout.

## Stages 9E–9F — guarded desktop abort and heartbeat

The desktop-abort INSTANCE_ID operation consumes one JSON object via stdin:
version=1, type=abort_turn, id and turn (positive safe integer). It returns a control_result with action=abort_turn. An updated runtime advertises a monotonically increasing per-runtime turn number in working snapshots and agent.start events. It refuses an abort for any other turn (stale_turn), and repeated independent requests for an already stopping turn return already_stopping without invoking the host again. Same-ID replay returns the cached receipt. Control opt-in remains mandatory. Existing legacy abort still works; older runtimes reject the new action rather than performing an unguarded abort.

desktop-watch-live INSTANCE_ID emits the existing snapshot/event frames and an additional heartbeat frame after a successful IPC ping every five seconds once subscribed. Heartbeat frames do not advance the event sequence. The original desktop-watch command remains unchanged in framing except for optional turn identity. The GPUI reader reconnects by requesting a fresh snapshot; neither helper retries control operations. Update the extension and restart the original runtime before testing guarded stop. Tests cover stale turns, duplicate stop requests, runtime receipt and turn propagation.
