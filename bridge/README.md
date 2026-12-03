# Gentle Session Bridge

An independent Pi extension that lets multiple clients attach to the same
running Pi or Gentle Shell session, locally or over SSH. The original host owns
the agent, its history, and its approvals; disconnecting a client does not stop
the agent. The bridge does not depend on Pi RPC mode, Desktop Feed, Herdr Core,
or a standalone daemon.

## Current capabilities

- **Session discovery:** UI-enabled runtimes publish private, minimal connection
  metadata and a distinct runtime instance ID. Stale records are cleaned up
  when a process is known to have exited. A per-account installation locator
  and packaged CLI support desktop discovery.
- **Private transport:** protocol v1 uses a per-session Unix socket on Linux and
  macOS, or an authenticated Named Pipe on Windows. SSH access uses a
  short-lived stdio relay under the remote account, not a public TCP listener.
- **History and streaming:** clients can request snapshots of the bounded
  authoritative history projection and subscribe to ordered host events.
  Watchers can resume from retained sequence numbers or receive a replacement
  snapshot when replay is unavailable.
- **External control:** authenticated clients can send text prompts and request
  aborts through the original host API. Requests have IDs and receipts; a
  receipt confirms admission, not model completion. Desktop aborts can target a
  specific turn to avoid stopping a newer one.
- **Desktop integration interfaces:** the CLI exposes discovery, attachment,
  bounded transcript streaming, prompt, guarded abort, and advanced-operation
  helpers. The independent Rust client in `rust-client/` implements protocol v1
  and uses the Node CLI for discovery and transport; it is not a native-only
  transport.
- **Advanced operations (initial implementation):** subject to host capabilities and project trust,
  clients can inspect and select models or reasoning effort, rename or compact
  a session, browse and edit small project files with revision checks, and
  inspect Git status, history, diffs and branches or stage/unstage a file.
  An explicitly requested separate TUI launch is available on Unix with
  `tmux` and `gentle-shell`; attaching never starts another agent.

The bridge does not forward arbitrary shell or extension commands. Ordinary
host dialogs and approvals remain in the original TUI; only extensions that
explicitly cooperate with the bridge can delegate supported dialogs. See the
[roadmap](docs/ROADMAP.md) for details and remaining work.

## Security and control

**External control is enabled by default** when a UI-enabled runtime loads the
extension. Any client with access to its private same-user socket or
authenticated Windows pipe can send control requests while it is enabled;
there is no per-client grant. Do not expose the transport outside that trust
boundary. In the original TUI:

```text
/gentle-session-bridge disable
/gentle-session-bridge enable
```

Disabling revokes new control requests for the current runtime, not an already
dispatched turn or transcript access. A new runtime starts enabled again. Host input hooks and
approvals still apply. Busy prompts are rejected rather than queued, and
mutations are not automatically retried. If a receipt is lost, inspect the
authoritative transcript before deciding whether to retry. See
[control](docs/CONTROL.md) for request IDs, limits and recovery.

## Getting started

Use Node.js 24+ and npm. From a checkout:

```sh
npm run validate -- --install # first run or after dependency changes
npm run validate             # subsequent runs
```

Start a disposable session with the extension:

```sh
pi -e ./src/index.ts
# or
gentle-shell -e ./src/index.ts
```

Alternatively, install from the checkout with `pi install ./` or
`gentle-shell install ./`, then start a fresh session. Run
`/gentle-session-bridge` in the original TUI to check bridge status.

In another terminal, using the same OS account:

```sh
npm run --silent sessions
npm run --silent bridge -- ping INSTANCE_ID
npm run --silent bridge -- history INSTANCE_ID
npm run --silent bridge -- watch INSTANCE_ID
npm run --silent bridge -- chat INSTANCE_ID
# Or send one prompt or request an abort:
npm run --silent bridge -- send INSTANCE_ID "hello"
npm run --silent bridge -- abort INSTANCE_ID
```

`watch` emits a snapshot followed by JSON event lines; `chat` provides an
interactive client. The packaged `gentle-session-bridge` CLI and installation
locator are described in [installation discovery](docs/INSTALLATION.md).

## Remote access

SSH requires a verified host key, noninteractive authentication, Node.js 24+
and the bridge on the remote host. The remote TUI and SSH account must see the
same registry. For example:

```sh
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts list
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts watch INSTANCE_ID
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts send INSTANCE_ID "hello"
```

The same prefix supports `ping`, `history`, `chat`, and `abort`. Remote watch
can reconnect to the same instance; control requests are never automatically
retried. See [SSH](docs/SSH.md) for prerequisites, platform-specific paths and
validation.

## Rust and desktop clients

The Rust crate exposes discovery, connections, history, streaming and control
without spawning an agent. It requires Node.js and the bridge CLI for its
short-lived discovery and relay helpers. Build the desktop attachment helper
and run its integration tests with:

```sh
cargo build --manifest-path rust-client/Cargo.toml --locked --bin gentle-bridge-discovery
cargo test --manifest-path rust-client/Cargo.toml --locked --test desktop_attachment
```

The helper supports `attach INSTANCE_ID` and
`remote-attach HOST REMOTE_CLI INSTANCE_ID`. It acknowledges a successful
handshake and ping, keeps the connection alive, and detaches when stdin closes
or receives a byte. It does not send prompts, abort or terminate the agent.
Reconnection after failure is explicit. See [Rust client](docs/RUST_CLIENT.md)
and [installation discovery](docs/INSTALLATION.md) for the library and desktop
interfaces.

## Validation and project status

Development validation is local; GitHub Actions CI is disabled. The default
`npm run validate` checks TypeScript, runs the automated suite, builds the CLI
and performs an npm package dry-run. It does not require a real agent or send a
model prompt.

Optional real-host checks use an existing idle, disposable TUI:

```sh
npm run validate -- --live
# Explicitly opt in to one real model prompt:
npm run validate -- --live INSTANCE_ID --prompt
# Remote equivalent:
npm run validate -- --ssh HOST REMOTE_CLI --live INSTANCE_ID --prompt
```

The maintainer reports local Linux validation for stages 1–5, working local
operation on Windows, and Windows-to-Linux SSH discovery. Real remote prompts,
reverse SSH, network interruption and macOS validation remain pending. Desktop
and advanced-operation automated fixtures do not replace real-host, approval,
UI and cross-platform smoke tests. The Rust attachment tests above use a
synthetic relay; they do not exercise a real host or SSH connection. See [validation](docs/VALIDATION.md),
[platforms](docs/PLATFORMS.md) and the [roadmap](docs/ROADMAP.md) for the
current boundaries.

More details: [architecture](docs/ARCHITECTURE.md),
[discovery](docs/DISCOVERY.md), [IPC](docs/IPC.md),
[transcript](docs/TRANSCRIPT.md) and [protocol](docs/PROTOCOL.md).
