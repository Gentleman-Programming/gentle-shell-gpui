# Local discovery (stage 2)

Linux is the validated host; macOS and Windows adapters are experimental. The registry lives at `$XDG_STATE_HOME/gentle-session-bridge/sessions` when XDG_STATE_HOME is absolute, otherwise `~/.local/state/gentle-session-bridge/sessions`. The extension and CLI must use the same OS account and environment. Use a trusted user-owned state directory.

Each active UI-enabled host publishes one JSON record per runtime instance. Files are created with mode 0600 inside a directory with mode 0700. Updates are atomic renames. No prompt text, history, credentials, or tool output is recorded. The registry is not a control channel.

Fields: schemaVersion, protocolVersion, instanceId (random UUID), pid, processIdentity (Linux boot ID and process start ticks), sessionId (Pi conversation ID), cwd, model (provider/id or null), status (idle/working), startedAt and updatedAt (ISO timestamps). The status is based on agent start/end events, not every internal host activity. Each listed record also includes a derived processState (running or suspended) from Linux /proc; it is not stored on disk. Running means not stopped, including normal sleep states, and is not a guarantee the IPC endpoint responds. T/t states are suspended; keep their registry and socket intact so they can resume with the same instanceId. CLI attachment rejects a suspended session before connecting. Existing records need no migration.

On shutdown the extension removes its record. On session startup or listing, records whose process is demonstrably gone, zombie, or has a different process identity are removed. Invalid/unreadable records are ignored; unknown process state is not treated as proof of death. No TTL is used, so idle sessions remain discoverable. A live process whose extension cannot complete cleanup may leave an entry until that process exits; abrupt termination during a write may leave an ignored temporary file.

From the checkout:

```sh
npm run --silent sessions
# or
node --experimental-strip-types src/cli.ts list
```

Returns a JSON array (empty when no sessions are registered). For smoke testing, start two independent Gentle Shell TUIs using `gentle-shell -e /absolute/path/to/src/index.ts`. Verify different instance IDs and PIDs, model/status updates, normal exit cleanup and forced-exit cleanup. Resume or start a new conversation and verify the old runtime record is replaced. Use a disposable session for forced-exit testing.

Stage 3 adds optional transport: unix (Linux/macOS) or pipe (Windows) after binding the listener. Windows uses a private LocalAppData directory with ACL verification; process identity and state come from Windows creation time and thread states, or macOS boot session and ps. See [platforms](PLATFORMS.md). See [IPC](IPC.md). History and prompts are implemented in stages 4–5; SSH is a future stage.
