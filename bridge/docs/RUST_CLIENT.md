# Stage 7: independent Rust client

The library at rust-client/ implements protocol v1 in Rust with asynchronous Tokio I/O.
It is independent of GPUI and never spawns an agent. The first implementation deliberately
uses the existing Node bridge CLI for discovery and a raw byte relay for authenticated local
IPC or SSH. This preserves the tested Windows TLS-PSK/ACL and Unix socket checks, SSH options,
and platform resolution without duplicating them in Rust. Node 24+ and the extension source
(or installed package) are required on the client; SSH also needs the bridge on the remote host.
There is one short-lived helper per list/connection, not a daemon. Each connection verifies
the protocol version and expected instance ID itself in Rust. A command connection and a
dedicated subscription may coexist without blocking each other.

## API
- Bridge::local(cli) / Bridge::remote(cli, Remote { host, cli, node }): list() and connect(id).
- Client: ping(), history(), send_prompt(request_id, text), abort(request_id), subscribe(cursor).
- Watcher: next() yields Update::Snapshot or Update::Event; reconnects to the same runtime
  only, resyncs from snapshot when replay is unavailable, and replaces history after a branch reset.
- Typed session metadata, statuses, rows, events, and receipts; provider-specific payloads
  remain JSON values. Protocol frames are limited to 64 KiB; discovery to 4 MiB; snapshots to
  50,000 rows and 64 MiB serialized rows. Oversized input fails explicitly, not silently truncated.
- Control calls are never retried automatically. A lost or invalid receipt returns Unconfirmed
  with its request ID. Inspect authoritative history before deciding whether to retry.
  Receipt admission is not model completion. Explicit per-runtime host opt-in is still mandatory.
- Dropping a client kills its helper, not the agent. A cancelled/timed-out request connection
  cannot be reused. Streaming waits indefinitely while idle and has cancellation-safe frame reads.
  Watcher retries transport failures with a bounded backoff (remote five retries by default,
  local zero). Protocol violations are not silently retried.

## Build and local validation
Run from the repository root (Rust edition 2024 toolchain; Node 24+).
```sh
npm run validate
cargo fmt --manifest-path rust-client/Cargo.toml
cargo test --manifest-path rust-client/Cargo.toml --all-targets
cargo clippy --manifest-path rust-client/Cargo.toml --all-targets -- -D warnings
```
The first Cargo run resolves dependencies and creates rust-client/Cargo.lock. It should be
committed after local validation, before GPUI integration. CI remains disabled. The integration fixtures require Node and exercise subprocess discovery, cursor-based reconnection, branch reset, and lost control receipts without a real model. Helper stderr is not exposed by the Rust API; run the matching Node CLI command directly for transport diagnostics.

Start a disposable TUI with the extension. In a separate shell:
```sh
cargo run --manifest-path rust-client/Cargo.toml --example bridge -- list
cargo run --manifest-path rust-client/Cargo.toml --example bridge -- ping INSTANCE_ID
cargo run --manifest-path rust-client/Cargo.toml --example bridge -- history INSTANCE_ID
cargo run --manifest-path rust-client/Cargo.toml --example bridge -- watch INSTANCE_ID
```
Enable control in the TUI with /gentle-session-bridge enable. From a third shell send a
real prompt with the Rust example:
```sh
cargo run --manifest-path rust-client/Cargo.toml --example bridge -- send INSTANCE_ID "Reply with RUST-BRIDGE-OK"
```
Verify the original TUI, watch stream and subsequent history agree; send a prompt in the TUI
and verify the Rust watcher also receives it. Abort only a disposable running request.
Stop the watcher and confirm the agent survives. Repeat on Windows and Linux.
Use the same prefix with remote HOST REMOTE_CLI before list/ping/history/watch/send/abort
to test SSH. GENTLE_BRIDGE_CLI can set an absolute local CLI path,
GENTLE_BRIDGE_NODE a local Node path and GENTLE_BRIDGE_REMOTE_NODE the remote Node path.

No GPUI changes in this stage. Stage 8 must integrate a background executor and map discovered
sessions to workspaces; stage 9 consumes the typed chat events. A pure Rust native transport
without Node on the client is deferred, not claimed implemented. Remote bidirectional and
macOS platform checks remain deferred from stage 6. The code is not considered validated
until Cargo and real-host smoke tests run locally.
