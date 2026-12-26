# Remote work

How Gentle Shell Desktop runs agents in a `gentle-shell-server` that outlives the app: on this computer for its local tabs, and on another machine (a build box, a cloud VM, a Linux PC with no one at it), or in another computer's open app. This page is the overview, with diagrams. The exact messages, files and edge cases are in [`integrations.md`](integrations.md#remote-access-featuresremote); how to try it without touching your real app is in [`development.md`](development.md#isolated-testing).

## Quick start: your phone in five minutes

Your phone talks to one machine, the **host**, which reaches every other machine for you. Pick an always-on one (a Linux mini PC, a home server, a Mac that stays awake); this computer works too. On Windows, it can be the first host only when no other host or server is configured and you stay signed in with the PC awake ([why](#windows-a-machine-to-reach-not-one-to-rely-on-while-youre-away)).

1. **Tailscale everywhere.** Install [Tailscale](https://tailscale.com/download) on the host, on each machine with agents and on the phone, all signed in to your account. In the admin console, turn on MagicDNS and HTTPS certificates.
2. **The server on the host** (Gentle Shell installed and signed in there):
   ```sh
   curl -fsSL https://raw.githubusercontent.com/Gentleman-Programming/gentle-shell-gpui/main/packaging/server/install.sh | sh
   gentle-shell-server install --tailnet --web   # starts with the machine, reachable on the tailnet, phone access on
   ```
   On Linux, keep it running while you're logged out: `sudo loginctl enable-linger $USER`.
   On Windows, skip this step: Gentle Shell Desktop runs the server on that PC (see step 4).
3. **Every other machine reachable**: in Gentle Shell Desktop, Configuration → Remote access → **Reachable from the tailnet**, or `gentle-shell-server install --tailnet` on a machine without the app.
4. **Make it the host**:
   - **macOS or Linux host**: Configuration → Remote access → Machines → **Add a machine** (`tailscale://<host>`), then **Make host** on its row, and switch **Phone access** on.
   - **Windows host**: Gentle Shell Desktop on that PC runs its server. In Configuration → Remote access → Machines, select **Make host** on **This machine** before adding any server. If you already added your own tailnet address, remove that entry first (the trash button on its row): an added server blocks first-host promotion on Windows. Then switch **Phone access** on under Tailnet. Keep the PC awake and stay signed in to Windows.
5. **Put it on HTTPS**: run, on the host, the command the page shows, `tailscale serve --bg http://127.0.0.1:47472/<secret>`; on a host without the app, `gentle-shell-server phone-url` prints it. If Tailscale answers *Access denied*, run `sudo tailscale set --operator=$USER` once and try again. For [previews](#previews) (your dev servers and simulators on the phone), also run `tailscale serve --bg --https=8444 http://127.0.0.1:47473` (with another port if 8444 already serves something).
6. **On the phone**: once step 5's `tailscale serve` runs, open `https://<host>.<tailnet>.ts.net/`, add it to the home screen, and in the **Settings** tab → Notifications switch **Notify this phone** on and **Send a test**. Not the Tailnet card's `tailscale://<host>.<tailnet>.ts.net:47471`: that address is for Gentle Shell on your other devices, and a browser can't open it.

<table>
  <tr>
    <td align="center"><img src="images/phone-inbox.jpg" width="190" alt="Inbox by state across machines"><br><sub>Inbox: what needs you first</sub></td>
    <td align="center"><img src="images/phone-conversation.jpg" width="190" alt="A conversation with a diagram, the plan and the composer bar"><br><sub>A session, live</sub></td>
    <td align="center"><img src="images/phone-machines.jpg" width="190" alt="Machines and a new session in a folder"><br><sub>New session anywhere</sub></td>
    <td align="center"><img src="images/phone-stats.jpg" width="190" alt="Subscription usage per machine"><br><sub>What's left of your plans</sub></td>
  </tr>
</table>

### Let an agent set it up

Paste this into Gentle Shell (or any coding agent with a shell) on the computer you use every day. It sets everything up as described above, asks before anything that needs `sudo`, and never prints the secret path.

```text
Set up Gentle Shell's remote and phone access for me, following
https://github.com/Gentleman-Programming/gentle-shell-gpui/blob/main/docs/remote.md
(read "Quick start", "Make host", "Phone access" and "Setting up a server" first).

1. Ask me which machine should be the host (always on) and how you reach it
   (ssh user@host, or Tailscale SSH). Check that Tailscale is installed and signed
   in to my account on the host, on this computer and on my phone
   (`tailscale status`), with MagicDNS and HTTPS certificates on. Confirm the
   host's SSH key fingerprint with me the first time you connect.
2. On the host: check `gentle-shell --version` (installed and signed in; if not,
   stop and tell me). Install the server with packaging/server/install.sh, or, if
   that build lacks phone access (`gentle-shell-server --help` has no --web),
   build it from source: `cargo build --release --locked -p gentle-shell-server`
   and put the binary in ~/.local/bin. Then run
   `gentle-shell-server install --tailnet --web` and check the service is active.
   On Linux, if `loginctl show-user $USER -p Linger` says no, ask me to run
   `sudo loginctl enable-linger $USER`.
3. On every other machine with agents, this computer included, make the server
   reachable on the tailnet (`gentle-shell-server install --tailnet`, or
   Configuration → Remote access → Reachable from the tailnet in the app).
4. Make the host the host with the other machines in its list: ask me to click
   Make host in Configuration → Remote access → Machines, or do it over
   `gentle-shell-server stdio` on the host with the relay's `make_host` and
   `web` messages (docs/integrations.md, "Remote access"). Phone access must
   say it serves.
   On a Windows host, click Make host on This machine before adding any server
   (remove an already-added own tailnet address entry first), and keep it awake
   and signed in.
5. On the host run `tailscale serve --bg http://127.0.0.1:47472/<prefix>`, the
   prefix read from the server's state folder (`web-prefix`; on Linux
   ~/.local/state/gentle-shell-server, on macOS ~/Library/Application
   Support/gentle-shell-server, on Windows
   %LOCALAPPDATA%\gentle-shell-server). Never print the prefix. If it says
   "Access denied", ask me to run `sudo tailscale set --operator=$USER`.
6. Check from this computer that https://<host>.<tailnet>.ts.net/ answers 200,
   then tell me to open it on my phone, add it to the home screen and turn on
   Settings → Notifications → Notify this phone → Send a test.

Rules: never run sudo yourself (give me the exact command); don't change my
Tailscale access rules without asking; report each step's result briefly.
```

## This computer's agents

One server per account owns the agents, and the app is only a client: a local agent tab asks this computer's server to start its agent (`open`) and follows it (`attach`). The server finds `gentle-shell` itself and adds only what the tab gives it: variables from a fixed list (`relay::LAUNCH_ENV`: the Agent UI mode, where design pages open, the canvas, the app's instance record; never others such as `NODE_OPTIONS`), and the app's instructions, Pi extensions and toolchain folders, which only a client on this machine may send. Quitting or closing the window doesn't stop it; the next app start reattaches each saved tab to the same session. Closing a tab ends its agent: the server keeps it running hidden for 5 minutes first, so ⇧⌘T brings it back as it was. This machine's sessions list under Workspaces, each once: as its tab, or, with no tab (left running in background), detached under the workspace whose folder holds its own; Machines lists only the other machines and isn't shown when there are none.

```mermaid
sequenceDiagram
  participant Tab as Local tab
  participant App as App (machines.rs)
  participant Bridge as gentle-shell-server stdio<br/>(beside the app)
  participant Server as gentle-shell-server run
  participant Agent as gentle-shell --mode rpc
  App->>Bridge: spawn, hello (older server? stop_server, start ours)
  Bridge->>Server: local socket (starts it when none runs)
  Tab->>App: start: variables, the app's options, resume file
  App->>Server: open {cwd, launch, resume}
  Server->>Agent: spawn
  Server-->>App: opened {session}
  Tab->>Server: attach → snapshot, events
  Note over Tab,Server: Restart on a stopped tab whose session is still listed and not failed: attach again (fresh snapshot)
  Note over Tab,Server: /reload, a folder change, Restart of a failed session: restart {session, launch, resume}
  Note over Tab,Server: Tab closed: close {session, undo: 300}, hidden, it stops in 5 min unless ⇧⌘T attaches again
  Note over App,Agent: App quits: detach, the agent keeps running
```

- **Files, Git, Terminal and Browser** stay: the folder is on this computer. Only other machines' tabs are conversation-only.
- **Agent UI** events go through the server tagged per attachment (`reply`), like the Desktop channel: only the client that sent one gets its outcome.
- **Closing a tab** (×, ⌘W, the tab menu's Close) ends its agent without asking, even mid-turn: the server keeps it running, hidden from every list, for 5 minutes (`close` with `undo`), and ⇧⌘T reopens the tab on the same session, its conversation and work as they were. After that, ⇧⌘T resumes the conversation in a new agent, as for any ended session. A server whose `hello` doesn't say `"closeUndo": true` (one from before this) would stop the agent at once, so it gets no `close`: closing the tab only detaches, and the session lists detached.
- **Leave running in background** (the tab's menu) detaches instead: the agent goes on and lists as a detached session under the workspace whose folder holds its own (`gentle_core::remote_machines::place_sessions`; the deepest when workspaces nest), or, in no workspace's folder, under **Other folders** after the workspaces. Opening it gives a local tab attached to it again, in that workspace (one in no workspace's folder adds the workspace of its folder), and its × stops it at once. Deleting a workspace leaves its tabs' agents running the same way. Quitting (⌘Q, or closing the window) closes nothing: it says how many agents keep working there, and that closing their tabs stops them.
- **Without the server** a local tab runs no agent: never inside the app. With the server off, opening the app starts it (the `stdio` bridge starts it when none runs). When it can't be reached (none beside the app nor on the PATH, it doesn't answer within 15 s, or it refuses to start the agent) the tab shows why, with **Try again**, which asks the server again (`gentle_core::remote_machines::local_agent_error`). A missing server says how to get it: reinstall or update the app, whose installers put it beside the app; a development build names `cargo build -p gentle-shell-server`.
- **Versions:** an app newer than the running server stops it (its sessions come back, restored) and starts its own. The installers and the updater put the server beside the app.
- **WSL and containers** (the `wsl` and command backends) still run their agents from the app for now. Where they are headed: a WSL distro or a container is just another machine, reached by the same transport as SSH with another prefix (`wsl.exe -d <distro> -- gentle-shell-server stdio`, `docker exec -i <container> gentle-shell-server stdio`), listed under Machines with its own server inside, which outlives the app like any other host. Nothing here should assume a machine is reached only by SSH or Tailscale.

## The pieces

```mermaid
flowchart LR
  subgraph Mac["This computer: the app"]
    UI["Sidebar · Machines<br/>Palette · Workspaces<br/>Configuration · Remote access"]
    Tab["Remote tab<br/>SessionView + RemoteSession"]
    Machines["features/remote/machines.rs<br/>one connection per machine"]
    UI --> Machines
    Tab --> Machines
  end
  subgraph Box["Other machine"]
    SSHD["sshd"]
    Bridge["gentle-shell-server stdio<br/>(bridge)"]
    Server["gentle-shell-server run<br/>sessions, relay"]
    Agents["gentle-shell --mode rpc<br/>one per session"]
    TS["tailscaled"]
    SSHD --> Bridge --> Server
    Server --> Agents
    Server -. "tailscale whois" .-> TS
    Pair["pairing host (in the server)<br/>crates/server/src/pairing.rs"]
    Pair --> Server
  end
  Machines -- "ssh://user@host<br/>system ssh, BatchMode" --> SSHD
  Machines -- "tailscale://host<br/>TCP 47471 inside WireGuard" --> Server
  Machines -- "pairing link<br/>TLS, pinned key" --> Pair
```

| Piece | Where | What it does |
| --- | --- | --- |
| `gentle-shell-server` | `crates/server` | Runs agents with no window; they keep running while nobody is connected. One per account. No GPUI. |
| The relay messages | `crates/pi-rpc/src/remote/relay.rs` | The protocol the server speaks to every client, one JSON object per line. |
| Connections | `crates/pi-rpc/src/remote/{connection,ssh,tailnet}.rs` | One `Connection` over a TCP stream, a Unix socket, or `ssh`'s pipes, with or without TLS. |
| A tab following a session | `crates/pi-rpc/src/remote/session.rs` (`RemoteSession`) | Gives the tab the same records a local backend would. |
| The machines this computer reaches | `crates/app/src/features/remote/machines.rs` | Saves them (`machines.json`), keeps each connected, lists their sessions, opens and closes sessions. |
| The server's pairing host | `crates/server/src/pairing.rs` | Listens for paired devices (TLS, pinned keys, one-time codes) when Remote access is on; this machine's app sets it. A device that presents a code is added only once the owner confirms it on this machine. |
| Remote access settings | `crates/app/src/features/remote/mod.rs` | Sends the Host setting to this machine's server, asks it for pairing codes and devices, shows what it answers: the device asking to pair, with Confirm and Deny, and the tailnet address as a QR. |
| Addresses | `crates/core/src/remote_machines.rs` | Parses `ssh://` and `tailscale://`, pure and tested. |

## Three ways in

| Address | How it connects | Who gets in | Needs |
| --- | --- | --- | --- |
| `ssh://user@host` (or `user@host:2222`, or a `~/.ssh/config` alias) | The system `ssh -T -o BatchMode=yes … <destination> gentle-shell-server stdio` | Whoever `sshd` lets in with their keys | sshd on the machine; a key that logs in without a prompt |
| `tailscale://host` (MagicDNS name or tailnet address; port 47471 by default) | Plain TCP to a Tailscale address (`100.64.0.0/10`, `fd7a:115c:a1e0::/48` only), inside WireGuard | The Tailscale user who owns the machine, from an untagged device (or anyone Tailscale identifies, with `--tailnet-allow-identified`) | Tailscale on both machines, the server installed with `--tailnet` |
| A pairing link from another machine's server | TLS with that server's key pinned | Devices paired with that server | The server running there with Remote access on (set from that machine's app) |

### Pairing a device

```mermaid
sequenceDiagram
  participant Device as Device (phone, other computer)
  participant Host as gentle-shell-server (pairing host)
  participant App as App on the server's machine
  App->>Host: {"type":"pair","id":"p1","reach":"studio.local"}
  Host-->>App: {"type":"pairing","id":"p1","link":"gentle-shell://pair?…"}
  Device->>Host: TLS (host key pinned from the link), {"type":"pair","code":"…","name":"Phone"}
  Host-->>Device: {"type":"confirming","code":"123 456"}
  Host-->>App: {"type":"hosting",…,"request":{"name":"Phone","key":"…","code":"123 456"}}
  Note over Device,App: the owner checks the device shows 123 456
  App->>Host: {"type":"confirm","key":"…"} (or "deny")
  Host-->>Device: {"type":"paired"} (or "refused")
```

The link works once and for 10 minutes: the first device that presents it spends it, and then waits up to 2 minutes for the owner. Its code is six random digits the host sends it over the pinned connection, so only the device that asked can show it. Making the link, confirming, denying and revoking work only through the server's local endpoint (this machine's app); a paired device or a tailnet client asking gets "only a client on this machine may change how devices pair". Switching the host off or changing its address refuses a device still waiting.

### Over SSH

```mermaid
sequenceDiagram
  participant App as App (this computer)
  participant SSH as ssh / sshd
  participant Bridge as gentle-shell-server stdio
  participant Server as gentle-shell-server run
  App->>SSH: ssh -T -o BatchMode=yes user@host gentle-shell-server stdio
  SSH->>Bridge: runs it as that account
  Bridge->>Server: connects to server.sock (starts the server if none answers)
  App->>Server: {"type":"hello","version":1}
  Server-->>App: {"type":"hello","version":1,"server":"0.1.30","closeUndo":true,"exec":true,"engram":true,"files":true,"login":true,"theme":true,"restartIfIdle":true,"terminalSessions":true}
  App->>Server: {"type":"list"}
  Server-->>App: {"type":"sessions","sessions":[…]}
```

Nothing listens on the network but sshd. The person's keys, agent, `~/.ssh/config` and `known_hosts` apply; batch mode means a login that would prompt fails with a reason instead. If the POSIX command can't run (a Windows host), the app tries `gentle-shell-server stdio` from the PATH and then the Windows install folder.

### Over Tailscale

```mermaid
sequenceDiagram
  participant App as App (this computer)
  participant Server as gentle-shell-server (--tailnet)
  participant TS as tailscaled (that machine)
  App->>Server: TCP to 100.x.y.z:47471
  Server->>TS: tailscale whois --json 100.a.b.c:port
  TS-->>Server: user, device, tags
  alt the machine's owner, untagged device
    App->>Server: hello
    Server-->>App: hello
  else anyone else
    Server-->>App: {"type":"refused","reason":"… is not this machine's owner in Tailscale"}
  end
```

The app only dials addresses in Tailscale's ranges, so a name that resolves elsewhere never gets the session. The server reads Tailscale through its CLI: `tailscale-rs` is unaudited, so there is no built-in Tailscale node and no Tailscale Serve.

The tailnet listener is switched on by `--tailnet` on the command line, or from the machine itself: Configuration → Remote access → Tailnet → **Reachable from the tailnet** sends `tailnet` to this machine's server, which starts or stops the listener at once with the same owner-only policy (a tagged machine refuses, saying why) and keeps the switch in `<server state>/tailnet.json`, so it listens again when it restarts. Switched off, whoever came in over the tailnet is let go. `--tailnet` still wins at start: a server started with it listens whatever the switch says, and `--tailnet=PORT` keeps its port in the switch, so turning it on later listens there. Switched on but unable to listen when the server starts (Tailscale not running yet), the server keeps trying in the background, every 5 s for 3 minutes and then every minute, until it listens or the switch is turned off; this machine's app shows why meanwhile.

Like `rex server tailscale pair`, the server's machine shows its tailnet address as a QR: while it listens there with MagicDNS on, the server puts `tailscale://<MagicDNS name>:<port>` (from `tailscale status`'s `Self.DNSName`) in the `hosting` it sends this machine's clients, and Configuration → Remote access shows it as a QR and text. It holds only the address, no code or key: the device that scans it must be on the same tailnet and signed in as the machine's owner, and adds it under Machines like a typed `tailscale://` address.

## Make host

One machine keeps the machine list every computer of the owner shares: the host. Any machine in Remote access → Machines whose server is reached as its owner (this machine, or one added by its SSH or tailnet address) offers **Make host**; a machine paired from a link doesn't (this computer is one of its paired devices there, which may not). A remote Windows machine cannot be promoted. This Windows PC can become the first host only if no other host or server is configured: make it the host before adding any server, and remove an already-added own tailnet address entry first.

```mermaid
sequenceDiagram
  participant App as App (any computer)
  participant New as Server made host
  participant Old as Previous host
  App->>New: {"type":"make_host","machines":[…]}
  New-->>App: {"type":"machines","host":true,…}
  App->>Old: {"type":"step_down","host":"ssh://me@vps"}
  Old-->>App: {"type":"machines","host":false,"hostMoved":"ssh://me@vps"}
  Note over App,New: from then on: machines / put_machines through the host
```

Make host sends the chosen machine's server this computer's list (`name`, `host`, `port`, `fingerprint`, as `machines.json` holds it); the server keeps it owner-only in `<server state>/machines.json` and says `"host": true` in its `hello`. The previous host, when there is one and it is connected, is told to step down: it forgets the list and answers where the host moved. The app remembers the host (`<remote>/machines-host`), reads the list from it each time it connects (`machines`) and sends it every add, rename or removal (`put_machines`); every client of the host hears the new list. `machines.json` stays as the copy read at start and used while the host is unreachable. A list from the host never replaces what changed here: the app keeps the host's list as it last heard it (`<remote>/machines-shared.json`), merges what it sends with what was added, renamed or removed here since, and sends the host the result when it differs; so a change made while the host was unreachable reaches it once it is back, and a machine removed on another computer goes from this one's list too. A computer that knows no host takes the one whose `hello` says it is, its own machines joining the host's list. Making this machine the host tells the previous host to step down only when this machine has a tailnet address the other computers reach it at; without one, the page says so. A previous host that refuses or can't be told to step down is named on the page too. A **Host** chip marks the host's row. While it is the host, the server keeps the other machines connected and serves the phone ([Phone access](#phone-access)); notifications come next (#362).

## Phone access

The host serves a web client for the phone. **Inbox** lists sessions by state; **Spaces** lists the same sessions by machine and project folder, keeping folders with the same name separate. Search either view by project path or session title, filter by machine, or tap a session to open its conversation with its composer, Stop and questions. Back returns to Spaces when the session was opened there, or to Inbox when the session was opened from a direct link. A machine that goes offline keeps its last reported sessions, marked **Offline**. **New session** opens the machine and folder picker. The phone reaches the web client through `tailscale serve`, which puts HTTPS in front on the owner's tailnet; nothing new listens on the network.

```mermaid
flowchart LR
  Phone -->|HTTPS, tailnet| Serve["tailscale serve"]
  Serve -->|HTTP + Tailscale-User-Login| Web["host server, 127.0.0.1:47472"]
  Web --> Hub
  Hub -->|local endpoint| This["this machine's sessions"]
  Hub -->|ssh / tailnet relay| Others["other machines' servers"]
```

- **What runs where.** On the host, while Phone access is on (off, it connects to nothing, so a server stopped on purpose stays stopped), `gentle-shell-server` keeps one connection to each machine of its list (`hub.rs`): its own sessions through its local endpoint, the others the way the app reaches them (`ssh://`, `tailscale://`), each tried again with a growing wait up to a minute; a paired machine is skipped. A machine out of reach keeps the sessions it last listed and when it was last seen, none of them shown as working. The host lists itself by its Tailscale machine name (the first label of `tailscale status`'s `Self.DNSName`), or, without Tailscale or MagicDNS, by `hostname` without its domain; read once, when the phone first asks. The phone's client lives in `crates/server/web/` (`index.html`, `app.js`, `app.css`, `manifest.webmanifest`, `sw.js`, `icon.svg`), embedded into the binary at build time and served with its API on `127.0.0.1` (and `::1`), port 47472 by default (`web.rs`). Viewing a session attaches to it as one more client, on a connection of its own; leaving detaches. It never starts a second agent.
- **Saved workspaces.** Spaces also lists the host desktop’s saved workspaces in their saved order, with their aliases and badge colors, even when no session is open there. Phone access returns only each workspace’s folder, alias and color, from Desktop’s `workspaces.json` in its usual data folder (or `GENTLE_SHELL_GPUI_DATA_DIR` for an isolated app). A server started with `GENTLE_SHELL_SERVER_DIR` alone does not read the usual desktop folder. Workspaces saved through a symlink show the sessions of the folder it leads to: the reply adds that canonical folder as `cwd`. The reply’s `owner` says who keeps the workspaces: `desktop`, or `server` on a host without the app (below). If the catalog is unavailable, Spaces still groups sessions by machine and folder. Other machines’ saved workspaces are never listed; only folders reported by their sessions appear. Until a machine sends its first session list, the phone can’t tell whether it has zero sessions.
- **Renaming a saved workspace.** `POST /api/workspaces/rename` sends `{name, root, newName}` only to the host’s running Desktop. Desktop checks the exact current name and folder together, then saves the new name without moving the folder. Success returns `{ok:true}`. Invalid requests get 400, stale or conflicting names get 409, and unreachable Desktop gets 503. If Desktop may have received the rename but did not confirm it (504), reload Spaces to check the name. Phone access never launches Desktop, writes the catalog, forwards the rename to another machine, or retries it automatically.
- **Creating a workspace.** `POST /api/workspaces/create` accepts exactly `{"name":"My workspace"}` or `{"root":"/existing/host/folder"}`, with no query parameters or machine selector. Browse folders on the host, not on another machine. For a typed name, Desktop uses the focused pane’s host working directory, or the active workspace’s root when there is no focused pane. A duplicate name (ignoring case) or a focused context without a known host directory is refused. For a folder, Desktop selects the first saved alias with the same canonical root, or saves a new workspace using the folder’s basename and Desktop’s usual unique naming. The reply is the actual selected workspace’s `{name, root}`, including its saved alias and root if it already existed.
  - The same Phone access guards and Desktop instance token apply as for rename. Only the host’s running, compatible Desktop saves and selects the workspace; Phone access does not write the catalog itself. The operation never launches Desktop, starts an agent or terminal, or creates a project directory.
  - A malformed request, invalid name, or non-existing/non-absolute folder gets 400. A duplicate name or incompatible live state (such as no safe host directory or an inline rename in progress) gets 409. If Desktop cannot be reached before sending or cannot save, the request gets 503; a failed save leaves the prior Desktop selection and catalog intact. If Desktop may have received the operation but did not confirm it with a typed reply, the request gets 504. Reload Spaces to check what happened; the request is not retried automatically.
- **A host without the desktop app.** When Desktop’s data folder has neither `workspaces.json` nor `instance.json` (a VPS with only `gentle-shell-server`), the server keeps the host’s workspaces itself, in `<server state>/workspaces.json` (owner only, atomic write), and the same routes read and change that file, one change at a time. Nothing saved yet is an empty list.
  - A workspace is created from an existing folder only: **New workspace** goes straight to the host’s folders. It is saved with its canonical folder and takes the folder’s name, numbered when that name is taken; a folder already saved answers with its workspace. `{"name":…}` gets 409, since no desktop has a focused folder. Renaming checks the exact name and folder, and refuses names as Desktop does (400, 409).
  - An app that is installed but closed is not such a host: its `workspaces.json` is there, so creating and renaming keep answering 503 and the server’s file is not used. If the app appears later, its workspaces replace the server’s on the phone; the server’s file is left as it was, and the two are never merged.
  - A `workspaces.json` that can’t be read, Desktop’s or the server’s, answers 503. It is never taken as missing, nor replaced. When the server’s own can’t be read or saved, the 503’s `error` is `the server keeps the workspaces here and could not read or save them`, so the phone doesn’t ask to check a desktop app the host doesn’t have. The reason goes to stderr with `gentle-shell-server run`, and to `<server state>/server.log` with `start` or `install`.
- **Turning it on.** On the host, Configuration → Remote access → Tailnet → **Phone access**, or `gentle-shell-server run --web[=PORT]` (also `start` and `install`). The switch is kept in `<server state>/web.json`, so a restart keeps it; it serves only while the machine is the host. On another machine the page shows no switch but says why: only the host serves the phone, and Windows can serve only as the first host on this PC with no other server configured. A ready status means the local listener is ready, not that a phone can reach it. The page shows the command to run on that machine, `tailscale serve --bg http://127.0.0.1:<port>/<prefix>`, with **Copy command**. Keep the command and its secret path private. It maps the phone's `https://<machine>.<tailnet>.ts.net/` to the local listener; without Serve the page isn't on the tailnet, and a request without the path gets 404.
- **Finding the phone link.** After setting up Serve, select **Check Serve and show QR code**. Desktop reads Tailscale's local status and Serve configuration; it never configures Serve. It selects the current node's `Self.DNSName`, even when old node entries remain, and verifies a private HTTPS root proxy to the current listener. On success it shows the URL as a QR and under **Copy link**, without the internal prefix. This is the last local configuration check, not proof of reachability or phone authorization: test from the phone. Check again if Serve changes; Desktop hides the previous QR and link while checking.
- **When the check fails.** The page distinguishes a missing route for the current node, Tailscale not connected, a failed status check, and an ambiguous or unsafe configuration. Review the applicable Tailscale connection or Serve configuration, then manually select **Check Serve and show QR code** again. **Copy command** remains available for manual setup; the check makes no changes.
- **On a host without the app.** `gentle-shell-server phone-url` prints the same, or fails saying why (no server runs here, phone access is off, or phone access is not serving: the reason). It never starts a server.
  ```text
  Run this once on this machine:
    tailscale serve --bg http://127.0.0.1:<port>/<prefix>
  Then open https://<machine>.<tailnet>.ts.net/ on your phone, on the same tailnet, signed in to Tailscale as this machine's owner.
  ```
  `gentle-shell-server status` adds one line while phone access is on, `` phone access: serving; `gentle-shell-server phone-url` says how to reach it `` or `phone access: not serving (<reason>)`, and never prints the prefix, so its output can go in a bug report.
- **Not the tailnet address.** The server's tailnet listener (`tailscale://<machine>.<tailnet>.ts.net:47471`, the Tailnet card's address and QR) speaks the protocol Gentle Shell's own clients use, not HTTP: a phone's browser opening it gets nothing. The phone uses the `https://` address `tailscale serve` puts the page on.
- **Who can reach it.** Only connections from the host itself, naming it as `127.0.0.1`, `localhost`, `::1` or the host's own MagicDNS name (as `tailscale status` says it; another `*.ts.net` name gets 403). `tailscale serve` adds `Tailscale-User-Login`, which must be the host's owner in Tailscale (`tailscale status`, read again every 5 minutes, or 2 s after a failed read; requests arriving meanwhile wait for that one read); anyone else gets 403. A request without that header gets 403 too, unless the server runs with `--web-local`, for testing on the host itself. Any process on the host, another account's included, can connect to loopback and forge those headers, so everything is served only under a secret path prefix (32 random bytes in hex, owner-only in `<server state>/web-prefix`, made on first start) that only the owner and `tailscale serve` know; any other path gets 404. To rotate it, delete that file, switch Phone access off and on, and run the new command.
- **Pages of other sites.** Behind `tailscale serve` the prefix isn't in the phone's URL, and the browser on the owner's tailnet is the owner, so the server itself refuses what a page elsewhere could make that browser send: a `POST` must be `Content-Type: application/json` (415 otherwise; a form or a plain `fetch` from another site can't send that without CORS, and there are no CORS headers), and a request other than `GET` with `Sec-Fetch-Site: cross-site`, or with an `Origin` other than its own (`http://` or `https://` and the request's `Host`), gets 403 (a `GET` from a link elsewhere opens the app; another site can't read what it answers).
- **Limits.** Up to 64 connections at once, event streams included (one more is closed at once); a request's head and body must arrive within 10 seconds in all, however slowly they trickle (408 otherwise); the head is let in (prefix, `Host`, owner, origin) before its body is read; up to 64 headers (431 past them), a head up to 16 KiB and a body up to 1 MiB (a message to the agent, which may carry images, up to 24 MiB within 2 minutes, two such at once; a third gets 503), only with a `Content-Length` (`Transfer-Encoding` gets 411). A phone viewing a session that falls 256 records behind has its stream closed, and its page reconnects for a fresh snapshot.
- **The agent's thoughts.** What the agent thinks, and what it says between its tools when its provider sends that as a thought, shows on the phone as it is written, in a quieter color than an answer. Once written it keeps its first five lines, and a tap shows the rest (at most 16,000 characters of each) or folds it again. One left open stays open while the conversation goes on, when earlier messages load above it and after a reconnection, unless the conversation shown then starts at another place. Settings → **Thinking in the chat** on the phone hides them all, or shows them again (the default); the choice stays in that browser's storage, apart from the desktop app's own.
- **What the phone shows.** A session reads as it does on the computer: markdown with tables, nested and task lists, quotes and code (a mermaid flowchart drawn as a diagram), and the agent's generative UI (`gentle_ui`): diagrams and state machines laid out in layers, sequence diagrams, data models, timelines, tables, charts, checklists, boards, forms, change reviews, and html pages in a sandboxed iframe with an opaque origin: it can't reach the host's API, and its CSP blocks fetching anything, though its scripts could still navigate the frame itself away. A checklist tick, a card move, a form submission or a set of review decisions goes back to the agent as a `/gentle-ui:event` message. To accept changes in a review, select the hunks and tap **Send decisions**. Sending does not apply the changes; the next review update shows which hunks the agent has applied. Above the composer, the agent's plan (its latest `todo`); under it, the model and effort (`get_state`, `set_model`, `set_thinking_level`), the context used (`get_session_stats`, with Compact), and what the session's Gentle Shell extension reports: profiles, subagents, background processes and uncommitted changes with their diffs. Images can be attached or pasted; the phone shrinks them to at most 1600 px a side before sending them with the message. Any other file can be attached too (**Attached files** below). The working line under the header shows whenever the Inbox says the session is working: a turn running, or a subagent or background process the agent waits on with none. The images of a message and of a tool's result (a screenshot the agent read, one attached on the computer) show as thumbnails under it, even while the tool call is folded; a tap opens one full size. Only PNG, JPEG, WebP and GIF are drawn. **Stats** shows each machine's subscription usage (`get_subscription_usage`, with Refresh) and the project's last 7 days (`get_usage_stats`).
- **Earlier messages.** Opening a conversation shows what its agent holds, which after a compaction starts at what that compaction kept. Scrolling up near its first message reads what came before, back to the start of the conversation: a page at a time (at most 50 messages and 1 MiB; a message larger than that comes alone, its long texts cut with “…”), keeping the reader's place, and **Try again** when a page fails. The machine that runs the session reads its conversation file (`crates/server/src/earlier.rs`); the agent isn't asked. The snapshot of `GET /api/session` says where to start as `historyBefore`, left out when nothing came before (or by an older server), and `POST /api/command` with `{"type":"get_earlier_history","before":"…"}` answers `{messages, historyBefore}`, `null` at the first message. The page never names a file, and a compaction meanwhile neither repeats nor skips a message.
- **The host's theme.** Unless the phone chose its own, the page wears the host's active theme: `GET /api/theme` answers its name, whether it is light, and its base roles as CSS variables (`bg`, `fg`, `muted`, `petal`, `raised`, `warning`, `success`, `info`, `error`, as `#rrggbb`), resolved as the app resolves it (its `settings.json` choice, then Pi's, then Gentleman-Cute) over `gentle-pi`'s, the agent's and the app's theme folders. A host without the desktop app (no `settings.json` in the app's data folder) has no theme to follow and answers Gentleman-Cute, whatever Pi's own setting says; its `app` is then `false`, and the phone's **Follow the host** says there is no desktop app there. The phone asks again when it comes back to the foreground and when **Follow the host** is chosen. Anything missing falls back to the embedded Gentleman-Cute, and a phone that can't reach the endpoint keeps its built-in palette.
- **The phone's own theme.** Settings → **Theme** on the phone offers **Follow the host** (the default), the other machines' themes (below), Gentleman-Cute, Dracula, Tokyo Night, Nord and Catppuccin Mocha (`GET /api/themes`, `{themes}`, each as `/api/theme` answers one, always in the colors the server ships), an **Animated** group (below), and one theme of your own: **Make your own** starts from the colors on screen, takes a name and the nine base colors, and shows them live; **Save** keeps and applies it, closing the sheet any other way puts the applied theme back, and **Delete this theme** returns to following the host. A light background makes it a light theme. The choice stays in that browser's storage (the whole theme, so it also shows offline and before first paint) and never reaches the host or the desktop app; stored data that isn't whole counts as following the host.
- **Animated backgrounds.** A theme that uses one of the scenes the app ships (`crates/app/themes/scenes`) shows it behind the page: the **Animated** group (`animated` in `GET /api/themes`, Rosefall Pink first), and the host's or a followed machine's theme. The page runs the app's own files, unmodified, from one script built into the server (`/scenes.js`: the app's `kit.js`, the scenes and their license) and paints what they draw on a canvas behind everything (`sky.js`), over the theme's sky and calmed by its veil, and more where quiet text couldn't be read over it. Only those scenes ever run, chosen by name: the page has the phone's whole access, so a theme with a scene of the person's own, a picture, a video or shader layers shows its colors alone, and so does one naming a scene this server doesn't ship. It draws about 30 times a second at no more than twice the page's pixels, one still frame with the phone's reduced motion on, and nothing while the page is hidden; a scene that fails is stopped and the colors stay, and scenes that couldn't be downloaded are asked for again when the page comes back to the foreground. Heavy Rain Forest, Tube Amp and EGDEV Pulso cost a phone too much to be offered; the host or a followed machine wearing one shows it as a still picture (the server answers its `speed` as 0).
- **Another machine's theme.** Under **Follow the host**, the phone's **Theme** has a **Like <machine>** for each other connected machine that has the desktop app, with the theme it wears now (`GET /api/machine-themes`). Choosing one follows that machine instead of the host: the phone takes its current theme (`GET /api/theme?machine=<id>`) when the page opens and when it comes back to the foreground, and keeps the last one while the machine can't be asked, when its row says it isn't available now. It works with a host that has no app. The host asks with the relay's `{"type":"theme","id":"t1"}`, answered `{"type":"theme","id":"t1","theme":{"name":"Nord","light":false,"vars":{…}}}`: a name, nine colors and, when the theme uses one of the app's own scenes, `"scene":{"name":"rosefall","sky":["#281622",…],"speed":1,"veil":0.34}`, never a path, a setting, a picture or a scene's code; `"theme":null` without the app. A machine without the app, one whose server is too old (its `hello` doesn't say `"theme": true`) and one that doesn't answer within 5 s are not offered.
- **Notifications.** On the phone, Settings → Notifications → **Notify this phone** subscribes it to Web Push with the host's own VAPID key (P-256, made on first use, owner-only in `<server state>/web-push-key.json`; subscriptions in `<server state>/web-push.json`, at most 16, one the push service says is gone dropped). While Phone access serves, the host watches its machines (`push.rs`) and, when a session starts waiting for you, stops with an error or finishes working, pushes each subscribed phone its title and state alone, `Needs you · mac`: nothing of the conversation goes through the push service (Google's for Chrome, Apple's for Safari), and each message is encrypted for its phone (RFC 8291, `aes128gcm`). A yes/no question comes with **Approve** and **Deny**, answered from the notification (`POST /api/approve`) without opening the app; tapping it opens the session. A phone already showing that session isn't notified. **Send a test** checks the whole way. The phone must be on the tailnet to approve or open, not to be notified.
- **More channels.** On the host, Configuration → Remote access → **Notifications** lists the phones Web Push reaches and sets up **ntfy**: a topic URL (`https://ntfy.sh/<topic>` or one on your own server) and an optional access token, switched on and off there, kept owner-only in `<server state>/notify.json` (`notify.rs`). The same events go to every channel switched on, with the same privacy: the session's title as the `Title`, `Needs you · mac` as the body, `Priority: high` when a session needs you, and a `Click` link opening the session on the phone only when the host has a `*.ts.net` name; nothing of the conversation. A channel that fails is logged and the others still go. **Send a test** on each says why one didn't go (ntfy's own answer when it isn't 2xx). The token is never shown again: the page only says one is saved. Like Web Push, they go out while Phone access is on.
- **Moshi isn't offered.** Its end-to-end encryption keeps the key in `moshi-hook` on the machine that sends and the phone fetches it over SSH, and its public webhook takes plaintext; so the host can't send an end-to-end encrypted Moshi notification through Moshi's documented API.
- **Desktop requests.** `POST /api/desktop` (`{machine, session, method, params}`) asks a session's extension one Desktop request (`hub.rs` sends it as the relay's `desktop` message and waits for the widget that answers it), only among those offered to the phone: the usage and subscription reads and refresh, `list_subagents`, `cancel_subagent`, `list_jobs`, `get_job_output`, `cancel_job`, `get_changes`, `get_change_diff`, `get_status`, `get_config` of the profiles alone, `list_agent_definitions` and `get_profile_binding` (no parameters), `save_profile` (below), `apply_profile` to the session only (exactly `profile` and `mode: "session"`), and `list_sessions` and `switch_session` of the session's project only (`scope: "project"`, given; another scope gets 403, any other parameter or a switch without an `id` 400). A switch while the session works or waits for an answer is refused. Anything else gets 403: settings, telemetry, other projects' conversations and credentials stay with the computer.
- **What the phone writes in profiles.** `save_profile` takes exactly `profile`, `draft` and `base` (both JSON objects), so a phone edits a profile that exists, whose saved version Gentle Shell checks against `base` before it writes. A `confirmation` gets 403: with it, saving the default profile would also refresh that machine's global routing. `apply_profile` with any other key, a `draft` among them, gets 400: Gentle Shell may write that draft's options to `profiles.json`. Making a profile the default, creating, renaming, deleting, importing and exporting profiles, and the repository's pins stay with the computer (`apply_profile` with `mode: "default"`, `set_config`, `clear_profile_binding` and any other store of `get_config` get 403).
- **Queued messages.** What you send while the agent works waits over the composer, as on the desktop. Tap one to edit it: it goes to the composer ahead of the draft and the others are queued again in their order. **Send now** stops the turn and sends everything queued as a new message; Stop puts it in the composer, unsent. Pi gives back texts only, so photos in the queue are lost by any of the three; the phone says so when one sent from it may be waiting. Text typed and not sent, or refused after leaving the conversation, waits in its composer until the page is closed or reloaded.
- **Attached files.** The composer's clip and paste take any file. PNG, JPEG, WebP and GIF travel as images; every other file, up to 15 MB in all per message (images don't count), is kept on the machine that runs the session, for its agent to read by path. **Send** saves them one at a time with `POST /api/command` and `{"type":"save_file","name":"report.pdf","data":"<base64>"}`, which that machine's server answers itself with `{path}`, and then sends the message, naming them at its end as the desktop does (`Attached files:` and one `- <path>` per line). If one can't be saved or the message isn't sent, the text and the files stay in the composer, and trying again saves only what is missing; after leaving the conversation, the text and the files already saved wait in its composer. Another machine has 2 minutes to receive each file; past them the phone says it didn't answer, though the file may still arrive.
  - They are kept in `<server state>/uploads/<session id>/<random id>/<name>` (`crates/server/src/uploads.rs`), readable by the owner only, not in the project. The name is the same on every system: its last path part, without control characters, with what Windows refuses replaced or marked with `_`, and at most 100 bytes, keeping the extension. The path is the machine's own (`C:\…` on Windows).
  - A session's files are deleted when its server forgets it (closed, once it can't be undone) and, when the server starts, those of sessions it no longer has. A file Windows won't delete because a program has it open waits for the next start.
  - A machine whose server is from before this can't take files: the phone asks to update it. In the conversation, a message shows its text and, under it, the names of its files, the desktop's too; a tap shows the whole path.
- **`/resume` and `/reload`.** Typed alone in the phone's composer they are commands, as on the desktop; with anything more, an image or a file, they are a message. `/resume` opens a sheet with the past conversations of the session's folder, newest first, a page at a time, the current one marked; the one chosen opens in the same session, and the composer sends nothing until it shows. When the answer to a switch is lost, the page reads the session again and the list marks none as current. `/reload` (`POST /api/restart` `{machine, session}`: `{"ok":true}` or `{"error"}`) starts the session's agent again with the relay's `restart`: the host names the conversation the agent has open and the folder the session is listed in, and the session's own server keeps its launch settings, which the phone never sends. The page then follows the new agent; when it can't start, `error` says why. While the session works or waits for an answer both are refused, saying so. For `/reload` the session's own server decides, as it restarts (`ifIdle`): work another client just gave it is never stopped, and a folder or conversation it no longer has is refused. The host sends it only to a server whose `hello` says `"restartIfIdle": true`; with an older one, which would restart a working session, the phone gets 501 and the request to update that machine.
- **If it can't listen.** With its port taken, Phone access says why on the page and its hub stays off (no machine is connected); it tries again every 30 seconds while it is switched on and the machine is the host, and serves once the port is free.
- **Shared machines.** Use a host that only you log in to. The prefix also lives in `tailscale serve`'s configuration, and on Linux `tailscaled` lets every local account read its status and that configuration (`tailscale serve status --json`) unless it is set up to restrict them; another account on the host can then read the prefix and reach Phone access as `tailscale serve` does, and through it the preview gateway's key ([Previews](#previews)). The server can't prevent that.

### Previews

Open from the phone what your projects serve on any machine of the host's list: a dev server (Vite, Next…) with its live reload, or a simulator the desktop app runs. The phone's **Previews** tab lists each machine's web servers and running simulators; one opens full screen with Back, Reload, Open in a new tab and **Comment**, which sends one of that machine's agents a comment on an element of the page.

```mermaid
flowchart LR
  Phone -->|"HTTPS :8444, tailnet"| Serve["tailscale serve --https=8444"]
  Serve -->|HTTP + Tailscale-User-Login| Gateway["preview gateway, 127.0.0.1:47473"]
  Gateway -->|loopback| Here["a dev server on the host"]
  Gateway -->|"tcp_open stream, through the hub"| There["another machine's server"]
  There -->|loopback| Dev["a dev server there"]
```

- **Setting it up.** The preview gateway (`gateway.rs`) is a second loopback listener that runs exactly while Phone access serves, on port 47473 (`--web-gateway=PORT` on `run`, `start` or `install` changes it, kept in `<server state>/gateway.json`; it can't be phone access's). Publish it once on the host, beside phone access's route:
  ```sh
  tailscale serve --bg --https=8444 http://127.0.0.1:47473
  ```
  Configuration → Remote access → Tailnet → Phone access → **Previews** says whether the gateway serves, shows that command with **Copy command**, and **Check previews route** reads Tailscale's Serve configuration (changing nothing) and asks the gateway's `/__gentle/health` through the HTTPS route: "Previews are reachable at https://<host>.<tailnet>.ts.net:8444." On a host without the app, `gentle-shell-server phone-url` prints the command after phone access's lines, or, once Serve publishes the gateway, `Previews open at https://<host>.<tailnet>.ts.net:8444 through the preview gateway.` The command replaces whatever its port serves, so both suggest 8444 only while nothing uses it in Serve's configuration, else the next free port up (8445, …); a gateway already published keeps its port, unless that is only 443: phone access's command publishes there and would replace it, so both give the command for another. When Tailscale or Serve's configuration can't be read, both say why and give no command, which could replace whatever already uses its port. Publish it on a port of its own: with another path there, plain HTTP, Funnel or a foreground `tailscale serve`, both say the route isn't safe, with no command, instead of giving an address. The phone's Previews tab says and suggests the same: until it's published, it shows the command instead of opening anything, or why when the route isn't safe, Tailscale can't be read or the gateway doesn't serve.
- **Taking it down.** Serve's route outlives the gateway: Phone access off, the server stopped or the gateway on another port leave it published, reaching whatever listens on the old port next. Turn it off with `tailscale serve --https=8444 off` (your port) when you stop using previews or change the gateway's port.
- **Who gets in.** The host's owner only: phone access's admission (a loopback connection naming the host, `Tailscale-User-Login` the owner, or `--web-local`) and the gateway's key. The key (32 random bytes in hex, owner-only in `<server state>/gateway-key`, made like phone access's prefix) reaches the phone only in phone access's `api/previews`, behind its prefix, and only while this server's own gateway runs: with its port held by another process, which a published Serve route would reach, the phone gets neither the key nor an address. If that file can't be read or written, Phone access serves all the same, without previews, and says why. The phone opens a preview with `/__gentle/open?…&key=<key>`, which keeps the key and the chosen preview, signed with the key, in `HttpOnly`, `SameSite=Lax` cookies (the key's also `Secure` over HTTPS). Without the key, or with another, opening a preview and every request to one (a WebSocket's too) get 404 and nothing reaches a dev server; only `/__gentle/health` and the picker script, which reveal nothing, need none. So another account on the host that forges those headers on loopback gets nowhere unless it can read phone access's prefix ([Shared machines](#phone-access) above), and a page you preview can't open another preview through `/__gentle/open`: it never sees the key. A request whose `Origin` isn't the gateway's own gets 403. To rotate the key, delete that file and switch Phone access off and on; the phone picks up the new one the next time it opens a preview. Cookies ignore ports, so the phone's browser also sends the key's cookie to any other HTTPS service published on the same MagicDNS name (another `tailscale serve --https=<port>`); that only matters if such a service runs under another account. The other way round too: the cookies those services set for that name without a path of their own reach the dev server you preview.
- **What previews share.** Every preview is served on the gateway's one origin, and the cookie names one preview at a time. The gateway signs that cookie with its key and passes over one it didn't sign, so a page's scripts can't name another preview, not even for paths of their own. Nor can they register a service worker, which at the gateway's root would see the key in the phone's next `/__gentle/open`: a request fetching one (it carries a `Service-Worker` header) gets 403. What remains is the shared origin: a page still open from an earlier preview (Open in a new tab, say) sends its requests to the preview opened since and can read the answers, and what a page leaves on that origin (its own cookies, which every later preview's dev server also gets, and its local storage) stays there for the previews opened after it. What the browser would store isn't shared: every answer goes out with `Cache-Control: no-store` in place of the dev server's own caching headers, so one preview's `/app.js` never shows up in another, and each load asks the dev server again, never whether something stored before still holds (`If-None-Match` and `If-Modified-Since` are dropped from a `GET` or `HEAD`: it could be another preview's; on any other method they say when to write, and reach the dev server). Close a preview's tab before opening another, and preview only projects you trust.
- **What it reaches.** Loopback ports only (`127.0.0.1`, else `::1`) of the machines in the host's list: the host's own directly, another machine's through a byte stream its server opens for the owner ([Opening its ports](#opening-its-ports-tcp_open-previews)). Never port 0, nor a machine's phone access or gateway port (403). Only the host's gateway serves the phone: whether another machine runs one of its own doesn't matter. The page is served at the gateway's root and reaches the dev server as a request made on its machine (`Host: localhost:<port>`, without the `X-Forwarded-*` and `Forwarded` headers that would name the public address), so its absolute URLs and its live reload WebSocket work without touching the project. A redirect to the dev server itself (`http://` or `https://` on `localhost:<port>`, `127.0.0.1` or `[::1]`) goes to that path on the gateway, another machine's own loopback names included; one to any other address is left as it is. A preview is a port, not a program: if the dev server stops and another process of yours takes its port, that is what the preview shows.
- **What it lists.** On each machine, the servers of your projects there listening on `127.0.0.1`, `::1` or every address (all the gateway reaches) that speak HTTP, titled by their page's `<title>` (phone access's, the gateway's, the device hub's and the server's own ports left out). A server is your project's when its process works in a project of that machine: the git repository (the nearest folder holding `.git`) of one of its sessions' folders, open or saved, else that folder itself, links resolved. So Docker's services and other tools' servers aren't listed, nor a dev server running in a container (its port belongs to Docker's process, which works elsewhere) or started outside every session's project; a server whose process or folder can't be read (another account's) isn't either. On Windows, which doesn't say what folder a process works in, every server is listed. Maestro's servers aren't listed even inside a project: a process whose command line mentions Maestro (in any case, its Java class path say) isn't asked anything, and a server whose page is titled *Maestro Viewer* drops out once its title is known (a project of yours whose folder or command line has "maestro" in it is left out too). Nor is Engram's, the memory, often started from a project's folder: a process whose own program is `engram` isn't asked anything (a project of yours named engram is listed as any other); on Windows, where a server's program isn't known, it stays listed. Each row says which server it is: its page's title, else its `name`, else its process, then `name · command · :port` below (without repeating the first line). `name` is the `name` of the nearest `package.json` from the folder the server's process works in up to its project (`web-app`), else that folder from the project's parent (`urbanmate/apps/web`); `command` is short: the title a process gave itself (`next-server (v16.3.6)`), an interpreter's script and the argument after it (`vite`, `next dev`, `http.server 8000` for node, bun, deno and python), else the program's name (`java`). On Windows a server has no `name` and its command is its process's name. A server is told HTTP by a request its HTTP layer refuses by itself (a request line with a word too many, answered 400 before the app sees it), so an app that takes seconds to render a page (`next-server` on a busy machine) is listed at once; its title is asked apart, in the background (`GET /`, up to 15 s), and shows once it comes: until then the server is listed untitled; a page with no title, or a redirect or error page, is asked again a minute later. And, while the desktop app's device hub runs there (Configuration → Devices → Use devices), the simulators and emulators running on it, read in the background: until they are, the phone says it is looking for them, and what the hub couldn't list (no `simctl`, say) shows beside those it could. If the server can't tell which folders servers work in (`lsof` doesn't answer), it says so and keeps showing the last list for a minute. A machine out of reach, or whose server is too old ("its gentle-shell-server is too old for previews"), says why instead; the list waits at most 8 s for the other machines.
- **Simulators.** The simulators and emulators running on each machine's desktop app's device hub, one at a time. One opens the hub's page pinned to that device, as the app's device tabs pin it. Through the gateway the hub only watches and touches: the phone sees the device's video and sends touches, keys, text and the buttons that travel with them (Home, app switcher and lock; back on Android; on iOS rotation and pasting a text too). Starting, shutting down, creating or erasing a device, installing apps, changing permissions, location or stream settings, logs, screenshots, copying from its clipboard, rotating an emulator, and any other device get `403` and never reach the hub, whoever asks; the hub's page may still draw buttons for some of them, which then do nothing. Start the simulator on the computer first: the hub never opens without a device, and one that stopped isn't started to be shown.
  - The hub's page gets its machine's whole list of simulators and emulators, names included: the hub sends it in one piece, and the gateway doesn't read it. None but the one opened can be seen or touched.
  - The gateway knows the hub by the port in the app's own record (`devices/hub.json`) on that machine: another machine's server says it each time a stream opens, before anything of the phone's request is sent. If that record is there but can't be read, nothing of that machine opens (`502`), since any port may be the hub's; the list then offers only the servers it had within the last minute, saying why. If the hub starts again on another port, open the simulator again from Previews. While that record names a port, a dev server of yours that took it isn't listed and doesn't open from the list; but a simulator already open on the phone still takes that port for the hub, so reloading it shows that server's page, only what the hub's own paths would let through, until the desktop app updates the record.
  - The gateway holds the hub's page until it has come whole and puts the pin in it; an answer the pin can't go in (not a 2xx HTML page in plain bytes, or larger than 8 MiB) gets `502` (*the page could not be pinned to device …*) rather than an unpinned hub. Video is MJPEG or H.264 over HTTP. A hub started with WebRTC would need UDP straight to the machine over the tailnet, which the gateway doesn't carry.
- **Commenting.** The gateway adds a small picker script to the HTML pages it serves (2xx `text/html` answers, uncompressed, not in UTF-16 or UTF-32, without a Content Security Policy in a `<meta>`, up to 8 MiB and whole within 2 seconds; larger ones pass untouched, and one that takes longer, a page rendered as it streams, is passed on as it comes, without the picker, so it shows while it renders). **Comment** turns it on: tap an element, choose one of the project's conversations, write, and it goes to the agent as a message (a steer while it works) with the page's URL, the element's selector and its text. The sheet offers the machine's sessions working in the previewed server's project (its repository, or a folder of it); all of the machine's when it can't tell (on Windows, with an older server, or with no session there). The ones asleep wait behind **Other conversations (N)**, except the one you commented to last, which is chosen first, and, when none is awake, the latest.
- **Beside a conversation.** On a window at least 40rem (640 px) wide, an open foldable or a tablet, a conversation's header has **Show the preview beside**: the conversation and a preview share the whole width. The pane offers the web servers of that conversation's project and the simulators running on its machine; the project's only server opens at once when no simulator runs there (it waits until that is known), and with nothing running it waits for one to start, offering meanwhile the machine's other servers apart (a conversation opened through a linked folder doesn't match its project). Its header goes back to the list, reloads, opens in a new tab, comments and closes; a comment made there goes to that conversation, with nothing to choose (while `/resume` changes it, the sheet keeps the comment and says to try again). Each conversation remembers its pane while the app stays loaded. Folding the phone hides the pane and unfolding shows it, neither the page nor the message you were writing lost (a comment being written stays open, folded too, and still goes to that conversation), and the line you were reading stays where it was, though the text wraps at another width. The browser still has one preview at a time (*What previews share*, above): two windows with different previews switch each other's.
- **Limits.** A project's service worker doesn't run in a preview: the gateway refuses the worker's script (403), so the page works without it (no offline cache, no push), as on a first visit. Up to 128 connections at once, apart from phone access's 64: one more gets `503 Service Unavailable` with `Retry-After: 1` and is closed, and the server's log says `preview gateway: busy` once per burst (until a connection is taken again), not once per connection; a burst ends only once the gateway is back to at most 112 connections. A connection carries one request after another (HTTP/1.1 keep-alive), so `tailscale serve` reuses its connections instead of opening one per request; every request on it is let in and checked anew (owner, `Origin`, key, chosen preview, port, service worker), and any refusal closes it, so a request sent behind another never skips a check. It closes after an answer whose end only its close tells, an HTTP/1.0 request or answer, `Connection: close`, an upgrade, the gateway's own answers, or 5 s with no request; each request gets a dev server connection of its own. A stream to another machine shares one of up to 4 connections of the hub's own to that machine's server, 32 streams each (an idle one closes after 60 s), and has a 1 MiB window each way, so a slow phone slows only its own page. A request's head within phone access's 10 s, 16 KiB and 64 headers. A request's body may take as long as it needs while it keeps coming; with nothing of it for 60 s while the gateway waits for more (a dev server slow to take what came doesn't count), the dev server's connection is closed and the request gets 408, or, when its answer already began, its connection is only closed. The dev server must begin its answer within 5 minutes of the request being all sent, body included (504 otherwise, also when it sent only an interim answer such as `103 Early Hints`); a request whose chunked body is malformed gets 400 and the dev server's connection is closed; until the answer is all sent, a phone that leaves (its connection closed, or saying it sends no more, which TCP doesn't tell apart: a client must not half-close its side, as `nc -N` does, before it has the whole answer) has the dev server's connection closed too and gets no more of it, so requests nobody waits for (a page left mid-load, a quiet event stream) don't hold the gateway's connections. Once the answer begins there is no deadline for it: its body or a WebSocket lasts as long as both sides keep it, however quiet. Once the phone closes a WebSocket, or says it sends no more on it, the dev server has 5 s to finish before its connection is cut.
- **When it doesn't work.** The phone's Previews tab, and a preview opened from it, say why as *Previews can't open now: …*, and work again by themselves once it is fixed.
  - *Previews are not available: could not listen on 127.0.0.1 port 47473: …* (Remote access, or `phone-url`): another program holds the port (*on ::1 port 47473*: on IPv6's loopback alone, which is enough for the gateway not to serve, since a route to `[::1]` would reach that program). Free it, or start the server with `--web-gateway=PORT` and publish that port instead; the server tries again every 30 s.
  - *No project server is running on this machine*, or a dev server you started isn't listed: start it from inside the project of one of that machine's sessions (in its folder, or anywhere in its git repository), not from elsewhere or in a container, or open a session in that project; the list is read again within 3 s.
  - *Previews are not available: port N is phone access's too: start the server with --web-gateway=PORT to give the preview gateway another*: do that.
  - *Tailscale Serve reaches the preview gateway by a route that isn't its alone…* (Remote access, `phone-url` or the phone): something else shares the gateway's HTTPS port, or it is public or not HTTPS. Look at `tailscale serve status`, turn that route off (`tailscale serve --https=<port> off`; stop a foreground `tailscale serve`), and check again (**Check previews route**, or `phone-url`) for the command.
  - *What Tailscale Serve publishes on this machine can't be read (…)* (`phone-url` or the phone): the reason is in the parentheses (the `tailscale` CLI isn't there, Tailscale isn't connected, a command failed). Remote access gives its own reason (*Tailscale is not connected…*, *Could not check Tailscale Serve…*), then *The command that publishes previews shows here once Serve’s configuration can be read…*. Once `tailscale status` and `tailscale serve status` answer on the host, check again (**Check previews route**, or `phone-url`) for the command.
  - *No preview is selected* (409): the cookie that picks the preview is missing, or isn't one the gateway signed with its current key; open it again from the phone's Previews tab.
  - *not found* (404) on a preview: the gateway's key is missing or old (its file was deleted, or the page was opened before the gateway's key changed); open it again from the phone's Previews tab.
  - *service workers don't run in previews* (403 on a worker's script; the page's registration fails): expected, see Limits above; the page runs without its worker.
  - *Commenting isn't available on this page*: the picker isn't running there. Either the gateway didn't add it to that page (larger than 8 MiB, compressed, in UTF-16 or UTF-32, not a 2xx `text/html` answer, with a Content Security Policy in a `<meta>` tag (one in or after a `<template>` or `<noscript>` before the `<body>` counts too), or not whole within 2 seconds, so passed on as it streamed), or the page's Content Security Policy blocks it (a nonce-only `script-src`, say). The gateway never weakens a page's policy.
  - *the page could not be pinned to device …* (502 on a simulator): the device hub answered with something the gateway can't put the device pin in (see Simulators above); check the hub on the computer (Configuration → Devices) and open it again.
  - *the device hub only shows, and passes touches to, … here* (403): something other than watching and touching that simulator was asked of the device hub (see Simulators above); do it on the computer.
  - *that machine can't tell whether port … is its device hub*, or *the device hub's record can't be read: …* (502): the desktop app's `devices/hub.json` on that machine is damaged or unreadable; open that machine's app and start a device, which writes it again.
  - *the device hub isn't on port … any more* or *the device hub opens only on a running device* (403): the hub started again or stopped since; open the simulator again from Previews.
  - A page that hydrates the whole document (Next.js, a React app that renders `<html>`) may warn about the picker's `<script>` in its `<head>` or drop it; the page still works, commenting on it may not.

## Sessions

A session is one agent: a `gentle-shell --mode rpc` the server started. A tab on this computer *follows* it: closing the tab ends its agent after a 5-minute undo window (⇧⌘T brings it back); **Leave running in background** only detaches. A paired machine's tab asks what to do the first time: **Leave it running** only detaches there, **End it** sends the same close (with `undo` when its pairing host answered `"closeUndo": true`, plain otherwise), and **Cancel** keeps the tab. Tick **Remember this answer for other machines** to skip the question next time; Configuration → Remote → **Closing a tab whose agent runs on another machine** puts it back to asking. A server whose `hello` does not offer `"closeUndo"` asks the same question, because its close can't be undone; a session this computer's server runs, or a server that offers the undo window, keeps its undoable close with no question. A machine's `hello` reports what its server does (`"closeUndo": true`, `"exec": true`, `"engram": true`, `"files": true`, `"login": true`…), as SSH and tailnet clients hear it.

```mermaid
sequenceDiagram
  participant Tab as Remote tab
  participant Host as Server
  participant Agent as gentle-shell --mode rpc
  Tab->>Host: {"type":"open","id":"o1","cwd":"~/code/app"}
  Host->>Agent: starts it in that folder
  Host-->>Tab: sessions (lists it), then {"type":"opened","id":"o1","session":"19a…-7"}
  Tab->>Host: {"type":"attach","session":"19a…-7"}
  Host->>Agent: get_messages, get_state
  Host-->>Tab: snapshot (conversation, state, open questions)
  loop while attached
    Agent-->>Host: events, UI requests
    Host-->>Tab: {"type":"event",…}
    Tab->>Host: {"type":"request","id":"d-3","command":{"type":"prompt",…}}
    Host->>Agent: the command, under the host's own id
    Agent-->>Host: response
    Host-->>Tab: {"type":"response","id":"d-3",…}
  end
  Tab->>Host: {"type":"close","session":"19a…-7","undo":300} (tab closed): hidden, the agent runs on for 5 min
  Tab->>Host: detach
  Tab->>Host: attach (⇧⌘T within the 5 min): the close is undone
  Tab->>Host: {"type":"close","session":"19a…-7"} (× of a detached row): the agent stops
```

- **Open.** The server starts an agent in the folder.
- **Close.** The server stops the agent; with `undo` (seconds, at most 600), it first keeps it running that long, listed `closed` (no client shows it) and no longer saved for a restart, and an `attach` meanwhile undoes the close. While another client is attached to it, a close with `undo` only detaches the closing client (answered `detached`): the agent runs on for the other.
- **Ids.** A session id is 64 random bits in hex and survives restarts. It is never reused, so a tab still following a session that is gone gets "there is no such session" and never picks up another session.
- **Restarts.** A server saves its sessions (folder, title, conversation file) and starts them again when it starts: same id, the conversation resumed, marked "restored" until the agent runs again. What was running at the restart, and its open questions, are lost; tabs following the session reattach to it.
- **Answers.** A question (confirm, select, input) goes to every client; the first fitting answer wins, from any client, and everyone sees it resolved.
- **Activity.** A server's list says what each agent does: `working`, `waiting` (a question is open), `idle`, or `error` (it exited failing; the session stays listed with why until it is closed), and since when. The sidebar shows a spinner, an amber dot or a red dot; while the machine is unreachable its sessions read "last seen <time>", never as still working.
- **When an agent stops.** Its tab shows the "gentle-shell stopped" card with its exit code (or `unknown` when it had none) and its last stderr lines (at most 12, each at most 240 characters); **Restart** attaches again, with a fresh snapshot, when the session is still listed. A client that may not run programs on that machine gets the exit code without the lines.
- **Back-pressure.** A client more than 256 records behind is dropped; the others never wait for it.

### What a machine's connection goes through

```mermaid
stateDiagram-v2
  [*] --> Connecting
  Connecting --> Connected: hello answered
  Connecting --> Unreachable: name, route or TCP failed
  Connecting --> Refused: login, owner check or protocol refused
  Connected --> Connecting: connection dropped
  Unreachable --> Connecting: every 5 s
  Refused --> Connecting: every 5 s
```

While a machine reconnects, its tabs say "Reconnecting to <machine>…" and attach again with a fresh snapshot once it is back.

## Terminals on a relay

In the desktop **Machines** sidebar, click **+** on a connected machine:

- **Agent** opens the remote folder picker. Choose a folder to start a Gentle Shell agent there.
- **Terminal** opens a shell in the remote account's home directory, without a folder picker. It is there when the machine's server has terminals: a Linux or macOS server of this version, reached over SSH, the tailnet or paired. Windows servers and older ones don't; they still offer **Agent**.

From a tab of that machine (one following its session, or one of its terminals), a new terminal (**New Terminal Tab**, or a terminal split beside the focused pane) opens there too, never on this computer: in the session's folder, or the focused terminal's, as a terminal here opens in a tab's folder; in the home folder (`~`) when the machine lists none. In a tab that mixes panes of this computer and of other machines, the focused pane decides: a terminal or agent of this computer opens the new terminal here, one of another machine opens it there; any other focused pane leaves it to the tab's panes of another machine. The Git history's **Open terminal** on another machine's repository opens a terminal there too, in the repository's folder. When it can't, it says why in terms of terminals: that machine's server doesn't offer them, or the machine isn't connected.

A terminal request the machine doesn't answer within 10 seconds (open, attach, list, close) fails with a warning instead of waiting for good; closing a detached terminal's pane then closes it anyway. A shell the machine opens after its open failed that way is closed there as soon as it answers, so no shell is left running with no pane to show or end it. When the machine's terminals can't be listed, a line under it says why (its tooltip has the whole reason) until a listing works; it isn't asked again by itself, only when the machine reconnects, a terminal opens or ends, or a focused shell of it writes (below).

The machine lists each shell's folder as it is now, read from the shell's process (Linux and macOS servers), so after a `cd` there it lists the new one; a server that can't tell (an older one, the process unreadable, its folder deleted) lists the folder the shell opened in. While one of its shells is focused, the app asks the machine for that listing again once one of its shells wrote since the last listing (a `cd` prints the prompt again), at most once a second (an ask within the second waits for it, so the last `cd` isn't missed), never while a listing of it is still unanswered (a slow machine never piles them up), and never while they write nothing. A shell that keeps writing in the same folder (`tail -f`, a build) has the machine asked less and less often: each listing that gives the same folders doubles the wait, up to 30 seconds, and one that gives another folder, or focusing a shell of that machine, brings it back to a second. The docked Files, Git and Memory then follow the folder it lists for the focused shell. A shell of this computer is followed the same way without asking anyone: its folder is read from its process when it writes (at most once a second, the last write never missed) and when its pane gains focus, never on a redraw, and the docked Files, Git and Memory then look again (Linux and macOS; on Windows, and for a WSL or command backend's shell, they keep the folder it opened in).

Terminals are for whoever may run a program there (`exec`, below): this machine's programs and SSH, a paired device, the owner over the tailnet. Someone let in only by `--tailnet-allow-identified` is refused, and phone access has no way to them.

Live relay terminals appear automatically under their owning machine in the expanded **Machines** sidebar when Desktop connects or reconnects, even if the machine isn't selected. A standalone relay terminal tab doesn't also appear under local **Workspaces**. Click a row to show its attached pane or to attach to a listed shell that isn't connected to a pane. Reattaching to a disconnected pane reuses it and shows the relay's recent output; if the attach fails, its old scrollback remains available. Only one connection at a time can control a shell.

The row's **×**, closing the terminal's pane or an individual terminal tab, **End Terminal** in the terminal's context menu, and typing `exit` all end the remote shell, as closing a local terminal window or typing `exit` there would: closing hangs up what it started, background jobs included, and a job started with `nohup` keeps running; after `exit`, the jobs it left in the background keep running. There is no undo. Quitting Desktop or losing the connection only detaches: the shell keeps running on the relay. A pane that loses its connection keeps its scrollback. Shells aren't restored when the relay restarts, and remote terminal tabs aren't restored with the workspace.

Copy and paste still work when you initiate them. A remote shell can't read or replace your desktop clipboard through terminal escape sequences.

## The Gentle Desktop channel through the relay

Profiles, the permission mode, subagents and jobs, review mode and the rest of Configuration's live state come from Gentle Shell's Desktop channel: the app sends `/gentle:desktop <json>` prompts and Gentle Shell answers with a widget record carrying the same `requestId`. On a remote tab those must come from the remote machine, and the session may be followed by several clients at once (this computer, another computer, a paired device), each numbering its requests `desktop-1`, `desktop-2`…

So a remote tab never sends that prompt as a `request`. `RemoteSession` sends a `desktop` message instead, and the host tags the request with the attachment before it reaches Gentle Shell:

```mermaid
sequenceDiagram
  participant A as This computer (attachment 4)
  participant B as Another device (attachment 9)
  participant Host as Host
  participant GS as Gentle Shell
  A->>Host: {"type":"desktop","id":"d-5","payload":"{…\"requestId\":\"desktop-1\"…}"}
  Host->>GS: /gentle:desktop {…"requestId":"relay-4-desktop-1"…}
  GS-->>Host: setWidget gentle-desktop-rpc {…"requestId":"relay-4-desktop-1"…}
  Host-->>A: event with "requestId":"desktop-1"
  Note over Host,B: B gets nothing for it: not its tag
  GS-->>Host: setWidget {…"seq":12,"event":"config_changed"…}
  Host-->>A: event (events reach everyone)
  Host-->>B: event
```

- The device's payload must be a JSON object of at most 64 KiB with a `requestId` of 1 to 64 bytes; the tag goes before it.
- A `/gentle:desktop` prompt is refused inside `request`, in any spelling: Desktop requests go as `desktop`. A `/gentle-ui:event` prompt is tagged per attachment, so its outcome reaches only the client that sent it.
- A host from before `desktop` answers "unknown message type"; the tab then says that machine's `gentle-shell-server` needs updating, and Profiles stays unavailable there.

### Profiles on a remote tab

Profiles on a tab of another machine shows and changes that machine's profiles only, through its Gentle Shell over this channel (`get_config`/`set_config`, `apply_profile`, `list_agent_definitions`): the list, Save, Make default, Use in this session, Use in this repo and Publish all act there, and the model picker offers that agent's models (its `get_available_models`). It never reads or writes this computer's `profiles.json`, routing, Pi settings, agent folders or Claude accounts for it, and never sends this computer's model to that session.

When that machine's Gentle Shell can't serve its configuration (no Desktop extension, a gentle-pi without `get_config`, the channel failed, or the session's connection is down), the screen says so, naming the machine, and shows nothing else. An older Gentle Shell there without `apply_profile` can't Make default from here either: run `/gentle:profiles` in a terminal on that machine.

The phone does the same: its Profiles sheet asks the session's own machine (`POST /api/desktop` goes through `hub.rs` to that machine's server and agent), and always names it, also when it can't show them.

- **The library.** The profile this session uses (`get_profile_binding`, never the default) and the default come first under In use, then the rest by the first word of their names. The search reads names, models and efforts, and the chips keep one model maker's.
- **One profile.** All agents, each job and one agent of a job take a model, an effort or inherit, and Fast where the model offers it (`offersFast` in `profiles.js`, gentle-pi's own list: no request reports it). Also who writes code and Controlled Engineering. The phone sends back everything `get_config` gave it. That is only what Gentle Shell recognizes: saving any profile, from the phone or not, rewrites `profiles.json` without the fields and the profiles it doesn't.
- **Unsaved edits** stay in the page when the profile, the sheet or the session is left, marked on the chip and in the list, until they are saved or discarded; closing the page asks first. They don't outlive it. What comes of a save or an apply waits there too for whoever left before it ended.
- **Saving** sends `save_profile` once. When the profile changed elsewhere (`stale`) nothing is overwritten: the edits go on top of what is saved now, to be reviewed and saved again. Another refusal says why and keeps the edits. A lost answer says it isn't known whether it was saved and offers to read the profile again. Nothing is sent again by itself. A `profiles.json` that Gentle Shell can't read (`status: "invalid"`) is never shown as an empty list: the edits stay, and it can be read again. An apply that needs a confirmation isn't done: the phone shows what Gentle Shell asks and says to confirm it on the computer. Saving the default leaves that machine's routing for new sessions as it was, and says to make it the default again on the computer.
- **An older Gentle Shell** without `save_profile` lists and applies its profiles, and says to update it to edit them.

### Past conversations (`/resume`) on a remote tab

`/resume` (and the sessions screen) on a tab of another machine lists that machine's saved conversations, through its Gentle Shell over this channel (`list_sessions`, paged): "This project" is the session's folder there, as that machine listed it (the header names the folder and the machine), and "All" every project there. Choosing one resumes it there, in the same tab (`switch_session` by id); the current one just closes the screen. It never reads this computer's session files for it, and never opens a tab here for one of them: a conversation of another folder there says it can't be resumed in this tab, naming the machine. Renaming and deleting a past conversation of that machine isn't offered from here (it says so); use `/resume` in a terminal there.

When that machine's Gentle Shell can't list or switch by id (no Desktop extension, a gentle-pi without `list_sessions`/`switch_session`, or it hasn't said yet), the session's connection is down, or a read fails, the screen says why, naming the machine, and lists nothing; Reload asks again. The phone's `/resume` lists and switches the same way, this folder's conversations only ([Phone access](#phone-access)).

## Running a program there (`exec`)

The base for git, Setup and Engram on another machine's sessions (#715): a client asks the server to run one program in a folder there and gets its exit code and output back. A remote tab's Git runs through it (Where to find it in the app, below); `pi_rpc::remote::Execs` is the client end.

```mermaid
sequenceDiagram
  participant App as App (the machine's owner)
  participant Server as gentle-shell-server
  participant Git as git (child of the server)
  App->>Server: {"type":"exec","id":"e1","cwd":"/home/me/app","argv":["git","status","--short"]}
  Server->>Git: started directly in /home/me/app, PATH = the login PATH
  App->>Server: {"type":"list"} (goes on meanwhile)
  Server-->>App: {"type":"sessions",…}
  Git-->>Server: exits 0, prints " M src/main.rs"
  Server-->>App: {"type":"exec_result","id":"e1","code":0,"stdout":" M src/main.rs\n","stderr":"","truncated":false}
```

- **Who may.** Only a client the server admits as the machine's owner: this machine's programs and SSH (both at its local endpoint), a paired device (the owner confirmed it), and the owner over the tailnet. Someone let in only by `--tailnet-allow-identified` gets `{"type":"exec_error","id":"e1","error":"only this machine's owner may run commands on it"}`. Phone access has no way to it. It is what the owner can already do through an agent's `bash`, without the agent.
- **How it runs.** `argv[0]` is found on the login PATH the server starts agents with and run directly, never through a shell (on Windows a `.cmd` or `.bat` runs through `cmd.exe`, as Rust starts batch files), with the rest as its arguments; `env` (optional) adds variables. Its stdin is empty. Several run at once, each on its own.
- **Limits.** `timeoutMs` 1 to 600000, 30000 when left out: past it, the program and what it started are stopped (on Unix asked first with SIGTERM, so a `git commit` can clean up, and killed 2 seconds later if still running) and the answer is `exec_error` "<program> took longer than <ms> ms and was stopped". They are stopped too when the client's connection closes (it left, or its device was revoked). Each of stdout and stderr is cut at 8 MiB as sent; `truncated: true` says the output isn't all the program printed: a stream was cut there, couldn't be read, or a process it left running still held it open 200 ms after it ended. Output that isn't UTF-8 has its invalid bytes replaced.
- **When it can't.** `exec_error` says why: the folder isn't there or isn't a folder, `program not found: <program>`, it couldn't start, it ran past its time, or the client isn't the owner. A malformed `exec` (a relative `cwd`, an empty `argv`…) gets `error` with its `id`, as any message does.
- **Older servers.** The server's `hello` says `"exec": true`; one that doesn't answers `exec` with `error` "unknown message type".

## Reading its memory (`engram`)

A remote tab's Memory (docked and the screen) shows that machine's Engram, read-only: the client asks the server for one of the five reads the app's Memory makes, and the server asks its own Engram and answers what it said.

```mermaid
sequenceDiagram
  participant App as App (the machine's owner)
  participant Server as gentle-shell-server
  participant Engram as Engram (that machine's)
  App->>Server: {"type":"engram","id":"m1","read":{"kind":"recent","project":"shop","limit":61}}
  Server->>Engram: GET /observations/recent?project=shop&limit=61
  Engram-->>Server: 200 [{"id":1,…}]
  Server-->>App: {"type":"engram_result","id":"m1","status":200,"body":[{"id":1,…}]}
```

- **Who may.** The same clients `exec` is for (the machine's owner: its programs and SSH, a paired device, the owner over the tailnet). Anyone else gets `{"type":"error","id":"m1","message":"only this machine's owner may read its memory"}`. Phone access has no way to it.
- **What it reads.** Only `project` (`cwd`: the project Engram assigns that folder), `recent` (`limit`, `project` or every project when left out), `search` (`q`, `limit`, `project`), `observation` (`id`) and `projects` (every project with its memory count, `GET /projects`, for Memory's project picker): each one `GET` on Engram's HTTP API. Nothing else, no writes, no other path; any other `read` gets `error`.
- **Where.** The server's own Engram, from the server's environment: `ENGRAM_URL` (trimmed), else `http://127.0.0.1:${ENGRAM_PORT:-7437}`, with `ENGRAM_HTTP_TOKEN` as a bearer token, straight there (`HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY` are ignored, so the token goes nowhere else), the system's root certificates for `https`, 8 s, no redirects. `engram_result` carries Engram's status and JSON body (no `body` when it isn't JSON), up to 8 MiB (one exec stream's); a larger answer is `error` "Engram's answer is larger than 8 MiB". When Engram can't be asked, `error` says why: "Engram is not running on this machine" (nothing listens), "Engram didn't answer in 8 s", "ENGRAM_URL on this machine is not an address Engram can be reached at", "could not make a secure (TLS) connection to Engram on this machine", else "could not reach Engram on this machine"; the server's log keeps the cause (`engram read failed: …`).
- **Older servers.** The server's `hello` says `"engram": true`; with one that doesn't, the remote tab's docked Memory says that its server doesn't read that machine's Engram (or, without `exec` either, that Memory reads this computer) and the Memory screen is refused.
- **Choosing the machine.** The docked Memory follows the focus (an agent, a shell, a diff or file of a machine: that machine; anything here: this computer). Its header's machine picker (a monitor button with a caret, its tooltip naming the machine read) offers **This computer** and every machine in the list whose server says `"engram": true`, the one read marked, and shows only when there is at least one such machine. A machine chosen there is read instead of the focused one until another tab is shown (focusing another pane of the same tab keeps it; showing another tab lets it go and the focus decides again); it is read for the shown tab's session folder when the tab follows one of that machine's sessions, else for the first folder the machine listed (a session's, else a shell's), else, with no folder there, for every project (**All projects**, back to This project once Memory reads a folder again). A chosen machine removed from the list, or no longer reading its Engram, lets the choice go. The picker also shows while the panel says why it reads nothing, so another machine's memory can be read from there.

## Reading its files (`fs_list`, `fs_read`)

A remote tab's Files shows that machine's folder, and a file opened from it shows read-only: the client asks the server to list one folder level or read a file there, and nothing else.

```mermaid
sequenceDiagram
  participant App as App (a remote tab's Files)
  participant Server as gentle-shell-server (that machine)
  App->>Server: {"type":"fs_list","id":"fs-1","path":"/home/me/app","showIgnored":false}
  Server-->>App: {"type":"fs_list_result","id":"fs-1","entries":[{"name":"src","isDir":true,"hidden":false,"ignored":false},…],"truncated":false}
  App->>Server: {"type":"fs_read","id":"fs-2","path":"/home/me/app/README.md","limit":8388608}
  Server-->>App: {"type":"fs_read_result","id":"fs-2","len":1234,"modified":1765000000000,"data":"<base64>","truncated":false}
```

- **Who may.** The same clients `exec` is for. Anyone else gets `error` "only this machine's owner may read its files", and nothing is read. Phone access has no way to it.
- **What it lists.** One level of an absolute folder, as the app's own tree lists one here (`pi_rpc::remote::relay::listing`, shared by both): folders first, then files, by name; `.gitignore` (also a parent folder's, up to the repository's root as git reads them, so a nested repository isn't hidden by an enclosing one's `*`; outside any repository, before `git init`, too), `.git/info/exclude`, the global git excludes and `.ignore` honored, ignored entries listed marked only with `showIgnored`, `.git` never; symlinked folders count as folders. At most 5,000 entries; `truncated` says the folder has more (the tree then says it shows only the first ones). A folder that is there but can't be read (permission denied) gets `error` with the reason, never an empty listing.
- **What it reads.** Up to `limit` bytes (at most 8 MiB) of an absolute file, with its size and when it was last written (Unix ms); `truncated` when that isn't all of it (a file whose size the system reports as 0 but that has content, as `/proc` files do, says the size it read, and `truncated` when the limit cut it). `limit: 0` reads only the size and time: the open pane asks that to notice a write there, and reads the file again only when they changed (also when what it read then couldn't be shown: it waits for the next write). A folder, a missing file or a relative path gets `error` with the reason, and so does anything that isn't a regular file (a FIFO, a device, a socket), refused before it is opened so a read never waits on it.
- **Paths.** The app sends that machine's paths with `/` between names, whatever it runs on (`gentle_core::remote_path`): a folder or file inside the session's folder, and a new worktree's folder, are joined with `/`, never with `\` on Windows, and a `\` there is part of a name.
- **Read-only.** No message writes, creates, renames, moves, copies or deletes there; changing a file is the job of that tab's agent or a terminal there.
- **Older servers.** The server's `hello` says `"files": true`; with one that doesn't, the remote tab's Files keeps saying why it shows nothing.

## Signing in there (`login_open`, `login_input`, `login_close`)

A remote tab's Sign in (the Providers screen, and its `/login` and `/logout`) is about that machine's credentials: it lists that machine's providers, and every sign-in (a sign-in page, a device code, the prompts and their answers, an API key) and sign-out runs there and writes that machine's Gentle Shell `auth.json`, never this computer's. The server runs its own sign-in helper, the same `login-helper.mjs` the app runs here (`pi_rpc::LoginHelper`), and relays it over a connection the screen opens for itself, as a terminal does.

```mermaid
sequenceDiagram
  participant App as App (a remote tab's Sign in)
  participant Server as gentle-shell-server (that machine)
  participant Helper as login-helper.mjs (that machine's)
  App->>Server: {"type":"login_open","id":"login"}
  Server->>Helper: starts it (its gentle-shell, its homes)
  Server-->>App: {"type":"login_opened","id":"login"}
  App->>Server: {"type":"login_input","id":"login","request":{"type":"list"}}
  Helper-->>Server: {"type":"providers","providers":[…]}
  Server-->>App: {"type":"login_message","id":"login","message":{"type":"providers",…}}
  App->>Server: {"type":"login_close","id":"login"}
  Server-->>App: {"type":"login_closed","id":"login"}
```

- **Who may.** The same clients `exec` is for (`Via::runs_programs`). Anyone else gets `error` "only this machine's owner may sign in to its providers", and no helper starts. Phone access has no way to it.
- **What it relays.** `login_input`'s `request` is one of the helper's own requests, checked before it reaches the helper: `list`, `login` (`provider`, `authType` `oauth` or `api_key`), `logout` (`provider`), `response` (the prompt's `id` and `value`, at most 64 KiB), `cancel_prompt` (`id`), `cancel`; a provider id is 1 to 256 bytes without NUL. Anything else gets `error`, which never repeats what it carried. Each `login_message` is one line the helper wrote, as it wrote it, and only the messages it is known to write; a line longer than 1 MiB isn't relayed.
- **Bounds.** One helper per `id`, at most 2 open per client; one that hears nothing from its client for 30 minutes is stopped; `login_close`, the client's connection closing (it left, or its device was revoked) or the helper exiting ends it, followed by `login_closed`. The screen closes it when it goes.
- **Where.** The helper runs as the server's agents do: in the account's home, with the Gentle Shell and Node the server resolves (`resolve_backend`), under the homes it resolves (`resolve_homes`), so credentials land where that machine's agents read them. After a sign-in or sign-out there, the tabs following that machine's sessions ask their agent to reload its credentials (`reload_credentials`, through the relay's Desktop channel); this computer's tabs are left alone.
- **Never logged.** The server logs no request and nothing the helper writes (keys, codes, sign-in links); only that a helper stopped for being idle.
- **The sign-in page opens here.** A sign-in page or device code opens in this computer's browser; a provider whose sign-in returns to a local address on that machine can't reach it from here, so paste the code or the address the browser ended on into the screen, as the helper asks.
- **Older servers.** The server's `hello` says `"login": true`; with one that doesn't, or a machine that isn't connected, the screen says so by the machine's name and offers a terminal there, to run `gentle-shell` and then `/login`. It never shows this computer's providers for that tab.

## Opening its ports (`tcp_open`, `previews`)

What the host's [preview gateway](#previews) uses to show another machine's dev servers: the host asks that machine's server what it serves (`previews`), and opens a byte stream to one of its loopback ports (`tcp_open`), carried over the relay.

```mermaid
sequenceDiagram
  participant Hub as Host's hub (for its gateway)
  participant Server as gentle-shell-server (that machine)
  participant Port as 127.0.0.1:5173 there
  Hub->>Server: {"type":"tcp_open","id":"t1","port":5173}
  Server->>Port: connect
  Server-->>Hub: {"type":"tcp_opened","id":"t1","stream":"s1","deviceHub":false}
  Hub->>Server: {"type":"tcp_data","stream":"s1","data":"…"} (the request, base64)
  Server-->>Hub: {"type":"tcp_ack","stream":"s1","bytes":65536}
  Port-->>Server: the answer
  Server-->>Hub: tcp_data, then {"type":"tcp_closed","stream":"s1","reason":"…"}
```

- **Who may.** The same clients `exec` is for (`Via::runs_programs`). Anyone else gets `error` "only this machine's owner may open its ports" (or "… may list its previews"). Phone access has no way to them: only the host's preview gateway opens them, through its hub, for the owner it let in.
- **What it opens.** `127.0.0.1`, else `::1`, on the port asked for, nowhere else; never port 0, nor the server's own phone access and gateway ports, so a stream can't get past their own admission (that refusal shows as 403 in the gateway). The desktop app's device hub opens as any port does, for clients that may run programs there anyway, and `tcp_opened` says it is that (`deviceHub`: `true`, `false`, or `null` when that machine can't tell): the host's gateway then lets the phone only watch and touch ([Simulators](#previews)).
- **Limits.** At most 32 streams per client connection, those still connecting included (a port slow to connect holds back only its own); each `tcp_data` carries at most 16 KiB; each direction of a stream has a 1 MiB window, acknowledged (`tcp_ack`) as its reader takes it, so a slow port or reader holds back only its own stream. A piece the port hasn't taken within 30 s ends its stream ("the port is not reading"). Every stream closes when its client's connection does.
- **Older servers.** The server's `hello` says `"tcp": true`; one that doesn't is asked nothing, and the phone's Previews says that machine's server is too old.

## Where to find it in the app

| Place | What it shows |
| --- | --- |
| Sidebar → **Workspaces** | This machine's sessions: each open tab with its agent's state (a spinner while it works, an amber dot while it waits for you, a red one once it stopped failing), then the sessions left running in background with no tab, detached; **Other folders** holds the detached ones in no workspace's folder. A detached session opens as a tab attached to it; its **×** stops it. |
| Tab menu (right click) → **Leave running in background** | On a tab whose agent a server runs: closes the tab and leaves the agent running, detached. |
| Sidebar → **Machines** (under Workspaces, only with another machine) | Each other machine with its connection dot (green connected, amber unreachable, red refused, a spinner while connecting) and session count. A click selects the machine; its chevron folds it down to that row, which then shows the most urgent state of its sessions and bots, and the button beside the section's **+** folds every machine, or unfolds them all (kept when the app starts again; a search shows them open). In **+**, **Agent** opens the remote folder picker, **Terminal**, when available, opens the remote home directly, and **Add workspace…** picks a folder there as a workspace under the machine and starts an agent in it: it stays there with no session and while the machine is away, its row shows a local workspace's badge (or the one chosen with **Badge…**), its **+** opens a local workspace's menu acting on that machine and folder (**New agent** starts a session in it, **New terminal**, when available, opens a terminal in it, **Continue last session** opens the latest session listed under it, greyed with none), the machine's sessions and terminals running inside it list under it (and count in its number), dragging one of the machine's sessions or terminals onto it lists it there (and onto the machine, back in the machine's own list; saved, it wins over the folder and never changes where it runs), dragging it or **Move up** / **Move down** in its right-click menu reorders it among that machine's, and its right-click menu is a local workspace's (**Rename**, **Badge…**, **Move up** / **Move down**, **New agent tab**, **New terminal tab** when available, **New workspace** on that machine, **Delete**; no project group, canvas or Tower), where **Delete** only forgets it here (removing the machine forgets its workspaces). Each agent session opens or shows its tab, and its **×** ends it there. The sessions no workspace holds group by the folder each one runs in, after the workspaces, with a row like theirs — the folder's name, how many of its sessions it holds, and a chevron that opens or closes them (open by default, and open while searching) — and the ones whose server didn't say where they run list flat after those. A folder's tooltip says its whole path. Live relay terminals also list under their owner without selecting it; each terminal's **×** ends that shell. |
| Palette (⌘K) → **Workspaces** | The same machines and sessions, and **New session on …**. In **All**, once something is typed. |
| Palette (⌘K) → **Tabs** | This machine's detached sessions too, after the tabs, marked detached: choosing one opens it. |
| Palette (⌘K) → **Add a machine** | Opens Configuration → Remote access, where machines are added. |
| Workspace menu (horizontal tabs) | The machines, their sessions and a new one. |
| ⌘O with a machine selected | Browses that machine's folders instead of this computer's. |
| ⌘O, or the Files header's folder name, with a pane of another machine focused (its agent, a shell there, a diff or file of it) | Browses that machine's folders, from the folder the tab's Files (else Git) show there. **Show in this tab** shows the folder browsed in that tab's Files (read-only) and Git (Changes, Branches, history) on that machine; **Open here** still starts a session there. A tab of this computer keeps this computer's picker. |
| Configuration → **Remote access** → Machines (first on the page) | The other machines, and This machine with how its own server stands (its sessions are under Workspaces); **Make host** on each that can be the host, a **Host** chip on the one that is. One **Add a machine** field takes a pairing link (`gentle-shell://pair…`), an SSH address (`ssh://user@host`, `user@host`) or a tailnet one (`tailscale://host`, `ts://host`), told apart by `gentle_core::remote_machines::NewMachine`; **This computer's name there** shows only while it holds a pairing link. **Add** (or Enter) adds it; rename, remove. While a pairing link is added, the code the other machine's owner confirms shows here. The last add's result shows under the field. |
| Configuration → **Remote access** → Share this machine (Host, Pair a device, Paired devices, Tailnet) | This machine's server as a pairing host: on/off, listen address and port, the address devices reach, a one-time code as QR and link, the device asking to pair with the code it shows and Confirm or Deny, paired devices with Revoke; **Reachable from the tailnet** on or off, and while it listens there, the tailnet address as a QR. The app sends the setting to its server and shows what the server answers; the server keeps listening after the app quits. A **Host** chip in the title bar while it listens. |

A remote tab shows its conversation, and its Git when that machine's server runs `exec` (its `hello` says `"exec": true`): the sidebar's Changes and Branches, the docked Git history and the tab's Git status read the session's folder on that machine, and their actions (stage, unstage, discard, commit, push, pull, fetch, switch, stash, branches, tags, worktrees…) run there, as the person's own, with the same `git` commands the app runs here (`git::Folder`, sent through `pi_rpc::remote::Execs`). A new terminal (tab or split) asked for that tab opens on that machine, in the session's folder (its home when none is listed), when its server has terminals (Terminals on a relay, above); otherwise it says that the server doesn't offer terminals or that the machine isn't connected. Its Memory, docked and the screen, reads that machine's Engram for the session's folder when its server says `"engram": true` (Reading its memory, above); what goes wrong there (Engram not running, the machine unreachable) shows in the panel naming the machine. Its Files, when its server says `"files": true` (Reading its files, above), lists the session's folder on that machine, polled there every 3 s while shown, one round of listings at a time (a slow machine never piles them up): open folders list there too, and Show Ignored Files works as here. A folder that can't be listed there says why: an open folder with a warning on its row (its tooltip has the reason), the root over the rows it showed before, or in their place when there were none; a folder of more than 5,000 entries says it shows only the first ones. The header's folder name (or ⌘O) opens that machine's folder explorer instead of this computer's picker, from the folder shown; **Show in this tab** there lists another of its folders in the tab's Files and points its Changes, Branches and docked history at it, on that machine, while the tab's focus is on that machine, until the tab closes or another folder is picked (it isn't kept when the app starts again); the tab's agent stays in its own folder. A server that offers `files` but not `exec` lists Files there and its Changes and Branches say why Git isn't available for the tab. Clicking a file (or Enter, Open to side, Open in new tab) opens it in the preview pane, read on that machine and read-only, marked **Read-only** with why: text with syntax colors, Markdown rendered, a binary or too-large file saying so as here (past 8 MiB it doesn't load), and a write there followed. Its images saved on that machine, and its links to files there, don't open here (the preview says so for images; images from the web and embedded ones show). The pane is that machine's: no Save, no Open with the default app, not kept to reopen when the app starts again, not split into a file here; while it is focused, Files, Git and Memory (docked and the screen) stay on that machine, until the machine is removed (Files and Memory on the tab's session folder, also for a diff of the repository above it, so the open folders stay as they were; the pane's own folder when the tab follows no session of that machine; with a server that doesn't read its Engram, Memory says why, docked, and the screen is refused). The tree's context menu keeps Open and the paths (insert, copy, copy relative), and says the files are read-only there; New file, New folder, Rename, Duplicate, Cut, Copy, Paste, Move to Trash, Reveal and Open with the default app aren't offered, and their shortcuts say why instead; a row can't be dragged onto a tab. The file finder searches this computer, so it isn't shown. Browser reads this computer, and so does Files with a server from before `files`: they say so instead of showing the wrong machine: the sidebar's Files tab says that machine's server doesn't read its files (naming Memory too when it doesn't read its Engram, and Browser, which shows this computer), and the Changes review and Tower, asked for that tab, are refused with a notification that says this reads this computer and that its conversation and Git (in the sidebar) are what it has. With a server from before `engram`, Memory does the same: docked it says why, and the screen is refused. With a server from before `exec`, Git says so too, as before. Paths git prints there stay that machine's: nothing opens them on this computer. Open terminal opens a terminal on that machine in the repository's folder (or says why it can't, as a new terminal does). Clicking a change (or Enter), staged, unstaged or untracked, and a commit's file in the history open its diff, read-only, as git prints it on that machine (an untracked file's content too, through `git diff --no-index`; a binary one shows as a binary change): the pane is that machine's, so it has no Open with the default app, isn't kept to reopen when the app starts again and isn't split into a file here; a diff the machine sends only part of, or can't send, says so. Clicking the change again reads it again. Changes' Open file opens the file in the preview pane read on that machine, read-only, as Files opens one, when its server says `"files": true`; with a server from before `files`, and always for Open in an editor and Explain, they stay in their place and, when used, say in a notification that this opens on this computer, where that machine's files aren't, and to use the tab's agent or a terminal there; the docked Git history has no button to the full Git pane. A worktree's agent starts as a session there. An action whose answer doesn't come (the connection dropped, or the machine didn't answer in time) says why and is never sent again by itself: it may have run there. Open a shell on a capable relay from its machine's **+ → Terminal**. Its Sign in (Providers, `/login`, `/logout`) signs in on that machine when its server says `"login": true` (Signing in there, above), its header naming whose credentials they are; otherwise it says why and offers a terminal there. The models the picker lists are the remote agent's.

## Setting up a server

On the machine, as the account the agents should run as:

```sh
curl -fsSL https://raw.githubusercontent.com/Gentleman-Programming/gentle-shell-gpui/main/packaging/server/install.sh | sh
gentle-shell-server install                 # starts with the machine (systemd user unit, launchd agent or Run key)
gentle-shell-server install --tailnet       # same, also listening on Tailscale
gentle-shell-server status                  # lists its sessions, and whether it serves the phone
```

Windows: `irm https://raw.githubusercontent.com/Gentleman-Programming/gentle-shell-gpui/main/packaging/server/install.ps1 | iex`. Gentle Shell and its sign-ins must be set up on that machine: the server starts agents the way the app does (`$GENTLE_SHELL_BIN`, the self-contained install, else `gentle-shell` on the login PATH).

Then in the app: Configuration → Remote access → Machines → **Add a machine** → `ssh://user@host` or `tailscale://host` → **Add**.

### Terminals on the server

A server on Linux or macOS opens interactive shells for whoever may run a program on it (`exec`): this machine's programs and SSH as that account, a paired device, the owner over the tailnet. There is no option to switch them on or off. Allowing other identified tailnet users to connect does not give them terminals, and phone access can't reach them. A server on Windows has none.

Disconnecting leaves the shell running on the relay, so a client can reattach and see recent output. Explicitly closing the terminal ends its shell as closing a local terminal window does: the server hangs up the shell's session (SIGHUP to every process group in it) and a second later kills (SIGKILL) the shell and its foreground job if they are still there; a background job that ignores the hangup (`nohup`) keeps running. A shell that exits by itself leaves its background jobs running, as a local one does. Listing the terminals gives the folder each shell works in now (after a `cd`), else the one it opened in. Stopping or restarting the server also ends its shells that way; unlike agent conversations, terminals are not restored. A server whose terminals can't start serves without them and doesn't offer them. See [the relay wire contract](integrations.md#headless-server-cratesserver-pi_rpcremotessh-pi_rpcremotetailnet).

### Windows: a machine to reach, not one to rely on while you're away

A Windows machine works as one more machine: the app, a phone or another server reach it and drive its sessions. It can also be the first host on this PC when no other host or server is configured. Keep these limits in mind:

- **Its server runs only while you're signed in to Windows.** `install` registers it under the account's Run key (no admin), so it starts at sign-in and stops at sign-out; its sessions come back restored at the next sign-in, but nothing reaches them in between. A Mac (launchd) or Linux (systemd user unit with linger) keeps running without anyone signed in. Running as a Windows service would need admin and isn't built.
- **Reaching it over SSH needs setup there.** Windows' OpenSSH Server is installed with admin, and its default shell should be PowerShell: with `cmd.exe`, remote commands fail. Over Tailscale (`install --tailnet`) it needs nothing more.
- **`rpc` stops without a clean detach.** Ctrl+C ends the process at once; the server lets go of the session when the connection drops and the agent runs on, but the exit code isn't 0.
- **Phone access was tested on a real Windows PC and phone:** the PC was the only configured server, and the phone could open and continue a GPUI session over the tailnet. This did not test native pairing from another computer.

For a machine that has to be there while you're out (a host the phone reaches, for example), use a Mac that doesn't sleep or a Linux box or VPS. Windows promotion does not replace an existing host or coordinate promotion across multiple servers.

After updating the server to a version with new messages, restart it there: `gentle-shell-server install` restarts the service. It brings its sessions back with their conversations; what was running in them at that moment is interrupted.

## From a terminal

The server's sessions without the app, on the machine itself or over SSH:

```sh
gentle-shell-server list                    # ID, STATE, TITLE, CWD of this machine's sessions
gentle-shell-server list --json             # [{"id":"…","state":"idle","title":"…","cwd":"…"}]
gentle-shell-server rpc <id>                # one session in Pi's RPC protocol, on stdin and stdout
ssh host gentle-shell-server rpc <id>       # the same from another machine
```

`list` fails when no server runs (it never starts one); with none it prints `no sessions`, or `[]` with `--json`. `rpc` starts the server if needed and attaches to the session as one more client, beside any tab following it. It speaks Pi's RPC protocol (the JSONL of `gentle-shell --mode rpc`): each stdin line is a command and its `response` comes back with the command's own `id`; the agent's events go out as it writes them; the questions open when it attaches come first, as `extension_ui_request`, and an `extension_ui_response` answers one (the first answer from any client wins). It doesn't print the conversation: ask with `get_messages` or `get_state`. A line that isn't JSON gets Pi's parse error and the bridge goes on.

```text
> {"id":"a","type":"get_state"}
< {"id":"a","type":"response","command":"get_state","success":true,"data":{…}}
> {"type":"extension_ui_response","id":"q1","confirmed":true}
```

End of input (once the commands sent have their responses), and on Unix Ctrl+C or SIGTERM, detach and exit with 0: the agent runs on (on Windows Ctrl+C ends it at once, see the Windows notes above). If the session ends (closed, its agent stopped, the server stopped), `rpc` says so on stderr and exits with 1. It never starts an agent of its own and never opens the session's file. Not done: Gentle Shell using the server by itself, or the server opening terminal panes (tmux, herdr).

## Security in one table

| Question | Answer |
| --- | --- |
| What listens on the network? | Over SSH, only sshd. With `--tailnet`, the server on its Tailscale addresses only. Phone access and its preview gateway listen on loopback only; `tailscale serve` puts each on the tailnet. With Remote access on, the server's pairing host, on the address and port set in that machine's app (it keeps listening after the app quits). |
| Who can connect? | Phone access and its preview gateway: the host's owner in Tailscale, through `tailscale serve` (its `Tailscale-User-Login`), under phone access's secret prefix or with the gateway's key, which phone access hands the phone. SSH: whoever sshd admits. Tailscale: the machine's owner (by `tailscale whois`); with `--tailnet-allow-identified` anyone Tailscale identifies, who can read the machine list but not change it or the host. Pairing host: devices that paired with a one-time code, confirmed by the owner on that machine, and whose key it still lists; they can't change pairing, choose how an agent starts, or stop the server. |
| Locally, on the server's machine? | Unix: a socket in a 0700 folder. Windows: `127.0.0.1` plus a 256-bit token in the account's `%LOCALAPPDATA%`, compared in constant time. |
| What can a client do? | What the person could do at that machine's own app: run prompts, answer questions, open and close sessions, list folders. The machine's owner (local, SSH, a paired device, the owner over the tailnet) may also run a program there directly (`exec`), read its Engram (`engram`, read-only), list and read its files (`fs_list`, `fs_read`, read-only), sign in to model providers there with its own helper (`login_open`, `login_input`, `login_close`), open byte streams to its loopback ports and list what they serve (`tcp_open`, `previews`) and, on Linux and macOS, open a terminal there. Nothing an account there couldn't. |
| Encryption | SSH, WireGuard (Tailscale), or TLS with a pinned key (pairing host). |

More in [`security.md`](security.md).
