# Reference external player

A small [external player](../../integrations.md#external-player) for the ♪ button of Gentle Shell GPUI: a WebSocket on this computer in front of [mpv](https://mpv.io) (which plays) and [yt-dlp](https://github.com/yt-dlp/yt-dlp) (which searches YouTube and finds the streams). It is an example to try the protocol with and to start your own player from, not a product. MIT, like the rest of the repository. OnAir is another player implementing this protocol.

**This is also the app's Built-in player.** `player.mjs` and `websocket.mjs` are compiled into Gentle Shell GPUI, which writes them to its data folder and runs them itself ([details](../../integrations.md#built-in-player)): to listen to music you need none of the steps below, which are for running it yourself as an external player. A change here changes what every user runs, so keep it free of npm packages and of files beyond those two (or add them to `features/music/builtin.rs`).

## Prerequisites

- **Node.js 22 or newer**, which Gentle Shell already needs. There are no npm packages to install.
- **mpv** and a current **yt-dlp**. The app can install both: use **Player tools** in Configuration → Music, with the built-in or the external source chosen, ([details](../../integrations.md#player-tools)).

### Where the player finds them

The player runs `mpv` (`mpv.exe` on Windows) and `yt-dlp` from its `PATH`.

- **Run it with the ♪ [start command](#set-up-) (recommended).** It gets the app's `PATH`, which has the app's tools. A player that was already running needs a restart to see new ones.
- **Run it from a terminal.** A terminal may not find what the app installed, even a new one: the app's yt-dlp is in `toolchain/bin` in the app's data folder, which only the app's `PATH` has, and mpv installed with winget on Windows may not be on the `PATH` at all. Set `MPV` and `YTDLP` to the full path of each program. On Windows (PowerShell), where winget usually puts mpv in `MPV Player`:

  ```powershell
  $env:MPV = "$env:ProgramFiles\MPV Player\mpv.exe"
  $env:YTDLP = "$env:APPDATA\gentle-shell-gpui\toolchain\bin\yt-dlp.exe"
  node docs/examples/external-player/player.mjs
  ```

  On macOS the app's yt-dlp is `~/Library/Application Support/gentle-shell-gpui/toolchain/bin/yt-dlp`, and on Linux `~/.local/share/gentle-shell-gpui/toolchain/bin/yt-dlp`:

  ```bash
  YTDLP="$HOME/.local/share/gentle-shell-gpui/toolchain/bin/yt-dlp" node docs/examples/external-player/player.mjs
  ```

YouTube makes yt-dlp run JavaScript, and on its own yt-dlp only looks for [Deno](https://github.com/yt-dlp/yt-dlp/wiki/EJS). The player passes `--js-runtimes` with the Node it runs on, to its searches and to mpv, so Deno is not needed. The scripts that runtime runs come with the official yt-dlp binaries; other installs may need the `yt-dlp-ejs` package (see the same page).

## Run it

```bash
node docs/examples/external-player/player.mjs
```

It prints `Listening on ws://127.0.0.1:8765/ws`. `--port <n>` changes the port (`0` takes a free one) and `--volume <0-100>` the starting volume (50). `--exit-with-stdin` ends it when its standard input closes, which is how the app stops the one it runs. Ctrl+C stops it and its mpv.

## Set up ♪

In Configuration → Music:

| Field | Value |
| --- | --- |
| Source | External player |
| WebSocket address | `ws://127.0.0.1:8765/ws` (match `--port`) |
| Token (optional) | empty: this player asks for none |
| Start command (optional) | `node "<repository>/docs/examples/external-player/player.mjs"` |

For example, on Windows `node "C:\src\gentle-shell-gpui\docs\examples\external-player\player.mjs"`, and elsewhere `node "$HOME/src/gentle-shell-gpui/docs/examples/external-player/player.mjs"`.

The start command keeps running as the player, which ♪ allows: it connects as soon as the player answers. If the player is already on that port, a second one exits with code 0. The app never stops it, so end its `node` process when you want it gone. The app discards its output; run it in a terminal to read errors.

## What it does and doesn't

- Search, play, pause, next, previous, seek, volume, the queue (add, move, play, remove) and the video toggle, in mpv's own window. Closing that window hides the video.
- It listens on `127.0.0.1` only and refuses web pages from other sites (a non-loopback `Origin`). It has no token, so any program on your computer can control it.
- No autoplay or suggestions, no saved queue, and nothing is remembered between runs.
- The WebSocket code is the minimum for this: unfragmented text frames of at most 64 KiB from a client.
- On macOS and Linux, killing the player with `SIGKILL` leaves mpv running.

## Files

| File | Contents |
| --- | --- |
| `player.mjs` | The player: state, mpv's JSON IPC, the controls and the search. |
| `websocket.mjs` | The WebSocket handshake and frames. |
| `test.mjs` | Protocol test, `node test.mjs`: no audio and no network. |
| `fake-tools.mjs` | The stand-ins for mpv and yt-dlp that the test uses. |
