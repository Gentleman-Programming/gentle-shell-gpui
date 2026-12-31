# Interactive terminals from a phone (implemented)

The phone shows each machine's system battery and can open terminals on the machine it chooses through Phone access. Terminal access stays off until the host's owner allows that phone locally.

## What is implemented

- **Battery.** A machine's server reads its own system battery (`battery.rs`: Windows `GetSystemPowerStatus`, Linux `/sys/class/power_supply`, macOS `pmset`); the hub asks every connected server that says `"battery": true` on connect and every 60 seconds. `GET /api/events` machines carry `battery: {level, charging}` only while the OS reports one, and the phone shows it in Machines and in the conversation's machine chip.
- **Grants only on the host.** `gentle-shell-server phone-terminals allow <code> | list | revoke <id>` talks to the server's local endpoint (`phone_terminals` relay messages); other clients get "only a client on this machine may manage phone terminals". Grants live owner-only in `<server state>/phone-terminals.json` with id, creation time and token hash.
- **Pairing.** The phone's terminal screen (`#/terminal/<machine>`) asks for a one-time code (10 minutes, at most 8 waiting) shown to the owner, who runs `allow <code>`; the phone's next `GET /api/terminal-access?id=…` claims the token once in an `HttpOnly`, `Secure`, `SameSite=Strict` cookie.
- **Revocation.** `revoke <id>` removes the grant so its next request is 401, and closes that grant's open phone views at once; its shells keep running on their machine until closed.
- **Phone terminal.** Machines has a terminal button per machine. The screen names the machine, lists its running shells and attaches to a detached one, opens a new shell in `~`, shows output, sends input with Ctrl, Esc, Tab and the arrows, and asks before closing the named terminal; leaving or losing the connection only detaches. Every terminal goes over the relay's existing `terminal_*` messages, on a connection of its own to the chosen machine.
- **Never the relay host instead.** Unknown, offline, unsupported (including Windows) and refused machines say why.
- **Not a sandbox.** A phone that can talk to an agent can already ask it to run commands: the grant keeps a direct shell off by default and revocable per phone, with the same account access as `exec`. Terminal input and output are never logged, and phone access keeps listening only on its existing loopback/proxy listener.

## Proposal conditions

- Terminal unavailable until a separately reviewed opt-in exists: with no grant every terminal route answers 401 and no terminal exists.
- Separate, revocable grant for a device and host: per phone, managed only on the host, not shared with other phones.
- Revocation ends input and access immediately: `revoke` drops the hash and stops that grant's streams.
- Reconnect cannot attach to a different session: attach names the terminal id, and only one controller is accepted per shell.
- Stopping targets only the named terminal: `terminal_close` names it and leaves other shells alone.
- No input or output in logs; unreachable, unsupported and Windows machines say why.

## Out of scope for now

- A Desktop screen for listing, allowing or revoking phone terminals: the host CLI is the reviewed opt-in.
- Per-machine grant scoping beyond this host; terminal emulator features beyond output and the key row (the client stays dependency-free); restricted-account or lifetime policies beyond manual revoke and close; Windows hosts serving terminals (the relay's terminals stay Unix-only).
