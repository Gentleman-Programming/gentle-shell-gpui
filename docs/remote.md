# Remote work

How Gentle Shell Desktop runs agents in a `gentle-shell-server` that outlives the app: on this computer for its local tabs, and on another machine (a build box, a cloud VM, a Linux PC with no one at it), or in another computer's open app. This page is the overview, with diagrams. The exact messages, files and edge cases are in [`integrations.md`](integrations.md#remote-access-featuresremote); how to try it without touching your real app is in [`development.md`](development.md#isolated-testing).

## This computer's agents

Like Rex, one server per account owns the agents, and the app is only a client: a local agent tab asks this computer's server to start its agent (`open`) and follows it (`attach`). The server finds `gentle-shell` itself and adds only what the tab gives it: variables from a fixed list (`relay::LAUNCH_ENV`: the Agent UI mode, where design pages open, the canvas, the app's instance record; never others such as `NODE_OPTIONS`), and the app's instructions, Pi extensions and toolchain folders, which only a client on this machine may send. Quitting or closing the window doesn't stop it; the next app start reattaches each saved tab to the same session. **This machine** is first under Machines.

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
  Note over Tab,Server: Restart, /reload, a folder change: restart {session, launch, resume}
  Note over App,Agent: App quits: detach; the agent keeps running
```

- **Files, Git, Terminal and Browser** stay: the folder is on this computer. Only other machines' tabs are conversation-only.
- **Agent UI** events go through the server tagged per attachment (`reply`), like the Desktop channel: only the client that sent one gets its outcome.
- **Closing a tab** detaches; the agent goes on and is listed under This machine, where opening it gives a local tab again and × stops it. Quitting says how many agents keep working there, and where to stop them.
- **Without the server** (none beside the app nor on the PATH, or it doesn't answer within 15 s), a tab runs its agent inside the app as before.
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
| The server's pairing host | `crates/server/src/pairing.rs` | Listens for paired devices (TLS, pinned keys, one-time codes) when Remote access is on; this machine's app sets it. |
| Remote access settings | `crates/app/src/features/remote/mod.rs` | Sends the Host setting to this machine's server, asks it for pairing codes and devices, shows what it answers. |
| Addresses | `crates/core/src/remote_machines.rs` | Parses `ssh://` and `tailscale://`, pure and tested. |

## Three ways in

| Address | How it connects | Who gets in | Needs |
| --- | --- | --- | --- |
| `ssh://user@host` (or `user@host:2222`, or a `~/.ssh/config` alias) | The system `ssh -T -o BatchMode=yes … <destination> gentle-shell-server stdio` | Whoever `sshd` lets in with their keys | sshd on the machine; a key that logs in without a prompt |
| `tailscale://host` (MagicDNS name or tailnet address; port 47471 by default) | Plain TCP to a Tailscale address (`100.64.0.0/10`, `fd7a:115c:a1e0::/48` only), inside WireGuard | The Tailscale user who owns the machine, from an untagged device (or anyone Tailscale identifies, with `--tailnet-allow-identified`) | Tailscale on both machines, the server installed with `--tailnet` |
| A pairing link from another machine's server | TLS with that server's key pinned | Devices paired with that server | The server running there with Remote access on (set from that machine's app) |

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
  Server-->>App: {"type":"hello","version":1,"server":"0.1.30"}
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

## Sessions

A session is one agent: a `gentle-shell --mode rpc` the server started. A tab on this computer *follows* it: closing the tab detaches and leaves the agent running.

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
  Tab->>Host: detach (tab closed): the agent keeps running
  Tab->>Host: {"type":"close","session":"19a…-7"} (× in the sidebar): the agent stops
```

- **Open.** The server starts an agent in the folder.
- **Close.** The server stops the agent.
- **Ids.** A session id is 64 random bits in hex and survives restarts. It is never reused, so a tab still following a session that is gone gets "there is no such session" and never picks up another session.
- **Restarts.** A server saves its sessions (folder, title, conversation file) and starts them again when it starts: same id, the conversation resumed, marked "restored" until the agent runs again. What was running at the restart, and its open questions, are lost; tabs following the session reattach to it.
- **Answers.** A question (confirm, select, input) goes to every client; the first fitting answer wins, from any client, and everyone sees it resolved.
- **Activity.** A server's list says what each agent does: `working`, `waiting` (a question is open), `idle`, or `error` (it exited failing; the session stays listed with why until it is closed), and since when. The sidebar shows a spinner, an amber dot or a red dot; while the machine is unreachable its sessions read "last seen <time>", never as still working.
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

## Where to find it in the app

| Place | What it shows |
| --- | --- |
| Sidebar → **Machines** (under Workspaces) | Each machine with its connection dot (green connected, amber unreachable, red refused, a spinner while connecting) and session count. A click selects the machine; **+** browses its folders to start a session; each session opens or shows its tab, and its **×** ends it there. |
| Palette (⌘K) → **Workspaces** | The same machines and sessions, and **New session on …**. In **All**, once something is typed. |
| Workspace menu (horizontal tabs) | The machines, their sessions and a new one. |
| ⌘O with a machine selected | Browses that machine's folders instead of this computer's. |
| Configuration → **Remote access** → Machines | Add a machine (pairing link) or a server (`ssh://…`, `tailscale://…`), rename, remove. The result of an add shows under the form it came from. |
| Configuration → **Remote access** (Host, Pair a device, Paired devices) | This machine's server as a pairing host: on/off, listen address and port, the address devices reach, a one-time code as QR and link, paired devices with Revoke. The app sends the setting to its server and shows what the server answers; the server keeps listening after the app quits. A **Host** chip in the title bar while it listens. |

A remote tab is conversation-only: Files, Git, Terminal and Browser read this computer, so they say so instead of showing the wrong machine. Providers still reads this computer's sign-ins; the models the picker lists are the remote agent's.

## Setting up a server

On the machine, as the account the agents should run as:

```sh
curl -fsSL https://raw.githubusercontent.com/Gentleman-Programming/gentle-shell-gpui/main/packaging/server/install.sh | sh
gentle-shell-server install                 # starts with the machine (systemd user unit, launchd agent or Run key)
gentle-shell-server install --tailnet       # same, also listening on Tailscale
gentle-shell-server status                  # lists its sessions
```

Windows: `irm https://raw.githubusercontent.com/Gentleman-Programming/gentle-shell-gpui/main/packaging/server/install.ps1 | iex`. Gentle Shell and its sign-ins must be set up on that machine: the server starts agents the way the app does (`$GENTLE_SHELL_BIN`, the self-contained install, else `gentle-shell` on the login PATH).

Then in the app: Configuration → Remote access → Machines → **Server address** → `ssh://user@host` or `tailscale://host` → **Add server**.

After updating the server to a version with new messages, restart it there: `gentle-shell-server install` restarts the service. It brings its sessions back with their conversations; what was running in them at that moment is interrupted.

## Security in one table

| Question | Answer |
| --- | --- |
| What listens on the network? | Over SSH, only sshd. With `--tailnet`, the server on its Tailscale addresses only. With Remote access on, the server's pairing host, on the address and port set in that machine's app (it keeps listening after the app quits). |
| Who can connect? | SSH: whoever sshd admits. Tailscale: the machine's owner (by `tailscale whois`). Pairing host: devices that paired with a one-time code and whose key it still lists; they can't change pairing, choose how an agent starts, or stop the server. |
| Locally, on the server's machine? | Unix: a socket in a 0700 folder. Windows: `127.0.0.1` plus a 256-bit token in the account's `%LOCALAPPDATA%`, compared in constant time. |
| What can a client do? | What the person could do at that machine's own app: run prompts, answer questions, open and close sessions, list folders. Nothing an account there couldn't. |
| Encryption | SSH, WireGuard (Tailscale), or TLS with a pinned key (pairing host). |

More in [`security.md`](security.md).
