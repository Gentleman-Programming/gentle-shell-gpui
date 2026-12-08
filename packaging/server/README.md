# gentle-shell-server

The headless Gentle Shell server: agent sessions on a machine without a desktop (a build box, a cloud VM, a home server) that keep running while no Gentle Shell Desktop is connected. Desktop reaches it over SSH or Tailscale, opens sessions there, and finds them again after you disconnect.

## Install

Linux (any distribution, x86-64 or ARM64) and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/Gentleman-Programming/gentle-shell-gpui/main/packaging/server/install.sh | sh
```

It downloads the latest release, checks its SHA-256 and installs `gentle-shell-server` into `~/.local/bin` (`--system` for `/usr/local/bin`, `--prefix DIR` elsewhere, `--version X.Y.Z` for another release, `--dry-run` to see what it would do). Pass options after `sh -s --`:

```sh
curl -fsSL …/install.sh | sh -s -- --service              # also start it with the machine
curl -fsSL …/install.sh | sh -s -- --service -- --tailnet # … listening on Tailscale too
```

Windows 10 or 11 (PowerShell):

```powershell
irm https://raw.githubusercontent.com/Gentleman-Programming/gentle-shell-gpui/main/packaging/server/install.ps1 | iex
```

It installs into `%LOCALAPPDATA%\Programs\gentle-shell-server` and adds it to your user PATH. For options: `& ([scriptblock]::Create((irm …/install.ps1))) -Service -ServiceArgs '--tailnet'`.

Or download the archive for your system from the [releases](https://github.com/Gentleman-Programming/gentle-shell-gpui/releases) and put `gentle-shell-server` on your PATH.

The machine also needs Gentle Shell itself (`gentle-shell`), signed in to a provider: the server starts it for each session.

## Run

| Command | What it does |
| --- | --- |
| `gentle-shell-server install [--tailnet]` | Start it now and with the machine: a systemd user service on Linux (with linger, so it keeps running logged out), a launchd agent on macOS, the account's Run key on Windows. Run it again after updating the binary: it replaces the running server, whose sessions stop |
| `gentle-shell-server start [--tailnet]` | Start it in the background now |
| `gentle-shell-server status` | Whether it runs, and its sessions |
| `gentle-shell-server stop` | Stop it and its sessions |
| `gentle-shell-server uninstall` | Undo `install` |

You don't have to start it: connecting over SSH starts it on demand.

How it all works, with diagrams: [`docs/remote.md`](../../docs/remote.md).

## Connect

In Gentle Shell Desktop: Configuration → Remote access → Machines → Server address:

- `ssh://user@host`: your own `ssh`, keys and `known_hosts`. Nothing listens on the network but sshd. On Windows the machine needs OpenSSH Server.
- `tailscale://host`: when the server runs with `--tailnet` and both machines are on your tailnet. Only the Tailscale user who owns the server machine gets in, unless it runs with `--tailnet-allow-identified`.

Then **New session** starts an agent in a folder of that machine.
