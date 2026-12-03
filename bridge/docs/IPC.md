# Linux IPC (stage 3)

A UI-enabled session binds a Unix-domain stream socket inside /tmp/gentle-session-bridge-UID/INSTANCE_ID.sock. The directory must be a real directory owned by the current UID with mode 0700; the socket is mode 0600. The CLI verifies socket ownership/type/mode and the server's instance ID. Linux filesystem permissions provide access control; there is no additional application credential or peer-credential check. Other processes under the same UID and privileged users are trusted. No TCP port or daemon.

Discovery records advertise transport: "unix" only after the socket is bound. Older records may omit transport. On clean shutdown the listener and all clients close, then the record is removed. Listing reaps stale records and their owned sockets when process death or PID reuse is proven. A crash in the narrow interval between binding and publication may leave an unreferenced socket; it is never reused and can be removed manually once its owner is known to have exited. The shared private directory is intentionally retained.

Protocol: newline-delimited UTF-8 JSON, max 65536 bytes excluding newline. First send {"type":"hello","version":1}; expect {"type":"hello_ok","version":1,"instanceId":"..."} within 5 seconds. Then send {"type":"ping","id":"unique-id"}; expect {"type":"pong","id":"unique-id"}. IDs are 1–64 ASCII letters/digits/underscore/hyphen. Invalid frames, unsupported versions, and unknown requests yield an error and disconnect. At most 32 concurrent clients; bounded outgoing buffers. Clients can disconnect without affecting the host or other clients. Stage 4 adds read-only history and subscriptions (see [transcript](TRANSCRIPT.md)); Stage 5 adds opt-in control (see [control](CONTROL.md)).

## Smoke test on Linux
Start Gentle Shell with the extension. In a second terminal run:
```sh
npm run --silent sessions
npm run --silent bridge -- ping INSTANCE_ID
npm run --silent bridge -- connect INSTANCE_ID
```
Replace INSTANCE_ID with the full instanceId from the list. Open a second connect client to the same instance; type ping in each. Type quit in one; the other should still ping and the TUI should remain active. Close the TUI; clients should exit and discovery should no longer list it. Force-kill a disposable TUI, list again and verify its socket is removed. Restart a TUI to confirm a new instance ID. Run the unit/integration suite before declaring this stage validated.

Windows hosting is experimental: it uses a Named Pipe with a per-runtime, ACL-protected random PSK and a PSK-only TLS channel. macOS uses Unix sockets with the same per-user permissions as Linux. The protocol is unchanged after local transport authentication. See [platforms](PLATFORMS.md).
