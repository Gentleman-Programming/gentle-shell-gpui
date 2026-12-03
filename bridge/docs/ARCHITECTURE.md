# Architecture

The existing Pi runtime owns all agent state and executes all actions. The extension is loaded in that runtime, not a second process. Clients attach to the runtime; closing a client never stops the agent.

Local transport: per-session Linux Unix-domain socket protected by same-user filesystem permissions. Windows named pipes and macOS support are deferred. Remote transport: an SSH command running a small stdio-to-IPC client under the authenticated OS account. No TCP listener or public endpoint by default. SSH host identity must be verified.

Discovery is separate from conversation history. A per-user registry may hold only minimal connection metadata, never prompts or credentials. Each running instance has a distinct identity, separate from Pi's persisted session ID. Stale entries, session switches and shutdown must be handled.

The runtime owns authoritative history and event order. Clients render confirmed events, not speculative independent histories. Snapshots and sequence numbers are needed for attach/reconnect. Prompt admission must respect the host's busy state and existing permission hooks. Do not bypass trust prompts or model/tool approvals. Multiple clients should not race to resolve the same interactive request.

Stage 3 adds a private Unix listener per session, concurrent clients and a versioned handshake/ping protocol. See [discovery](DISCOVERY.md) and [IPC](IPC.md). Stage 5 adds opt-in external agent control through Pi's public APIs.

Stage 4 projects the host's selected branch and live events into a read-only transcript with stable runtime IDs, immutable paged snapshots and bounded sequence replay. See [transcript](TRANSCRIPT.md).

Stage 5 serializes external prompt admission, preserves host input/approval hooks, and returns request receipts. The transcript is still fed only by host events. See [control](CONTROL.md).

Stage 6 uses OpenSSH with strict host-key verification and a raw stdio relay to the remote Unix socket. The same protocol client runs over either transport; remote watch reconnects by sequence or replaces its snapshot. No automatic mutation retry. See [SSH](SSH.md).

Native host adapters for Windows and macOS are experimental. Windows uses ACL-protected credentials and an authenticated Named Pipe; macOS uses a Unix socket. SSH chooses the remote command syntax from the absolute CLI path. See [platforms](PLATFORMS.md).
