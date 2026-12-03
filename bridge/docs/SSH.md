# SSH transport (stage 6)

The existing TUI owns the runtime. On a remote Linux, Windows or macOS machine install or copy the bridge code and start Gentle Shell with the extension under the same SSH account. No daemon, TCP port forwarding, RPC agent or additional model process. The remote helper runs only during an attachment and copies bytes between stdin/stdout and the private native IPC channel with stream backpressure. The protocol remains v1.

Prerequisites: OpenSSH client and working server, a verified known_hosts entry, noninteractive SSH authentication (key or agent), Node 24+ on the remote noninteractive PATH, and an absolute path to the remote src/cli.ts from the same bridge revision. Verify the server fingerprint independently before adding it; the bridge never auto-accepts unknown keys. Use an SSH config alias for port, identity file or jump host. If Node is not on the remote PATH, set GENTLE_BRIDGE_REMOTE_NODE to its absolute remote executable path in the local environment. The remote environment must see the same registry as the TUI: XDG_STATE_HOME on POSIX; the registered Windows user profile's AppData/Local/gentle-session-bridge on Windows (independent of redirected launcher variables). If GENTLE_BRIDGE_WINDOWS_STATE_ROOT is explicitly set, it must match in the remote TUI and SSH helper. No remote install is automatic yet.

```sh
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts list
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts ping INSTANCE_ID
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts history INSTANCE_ID
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts watch INSTANCE_ID
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts watch INSTANCE_ID --after SEQ
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts chat INSTANCE_ID
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts send INSTANCE_ID "hello"
npm run --silent bridge -- remote HOST /absolute/remote/path/src/cli.ts abort INSTANCE_ID
```

Remote send/abort require the same explicit TUI opt-in as local control. Prompt text travels in protocol frames, not shell arguments on the remote host. Request IDs and receipt behavior are unchanged. No control request is automatically retried; use the same ID only within the documented receipt window and after checking history. Remote chat disconnects on transport loss; restart it explicitly. Remote watch retries connection loss up to five reconnect attempts with bounded exponential delay (the budget resets after a subscription survives 30 seconds) and resumes from its last emitted event; if replay is unavailable it emits a replacement snapshot. A branch reset always forces a new snapshot. The watch never attaches to a different instance ID automatically.

OpenSSH uses BatchMode, StrictHostKeyChecking=yes, no TTY, no forwarding, no agent forwarding and keepalives. POSIX remote commands use single-quoted shell arguments; destination must be a normal alias or user@host. Remote stderr is drained, stdout must be clean protocol data. A shell startup banner printed to stdout can invalidate the protocol. SSH discovery caps output at 4 MiB and has a timeout. The SSH client is designed to run on Linux, Windows and macOS with Node 24+ and OpenSSH on PATH. Windows-to-Linux discovery was confirmed by the maintainer; real prompt validation is pending. macOS client validation is pending physical access. Windows and macOS host adapters are experimental and not yet validated. Windows host paths use an absolute drive path (e.g. C:\\Users\\user\\bridge\\src\\cli.ts); the CLI detects this and uses encoded PowerShell without a text pipeline. macOS uses POSIX paths and the same SSH syntax as Linux.

## Validate
```sh
npm run validate
npm run validate -- --ssh HOST /absolute/remote/path/src/cli.ts --live
npm run validate -- --ssh HOST /absolute/remote/path/src/cli.ts --live INSTANCE_ID --prompt
```
The last command consumes a real model prompt and requires opt-in; use a disposable session. Tests exercise the real relay with a local child process substitute for SSH; actual network and host key verification require the real SSH smoke test. To test reconnect, temporarily interrupt the SSH connection while watch is running, restore it within the retry window, and compare sequence/replacement snapshot without changing runtime ID. Test rejection of an untrusted host key and ensure the remote TUI remains alive after disconnect. No production process is killed by the suite.

See [platforms](PLATFORMS.md) for security and validation requirements.
