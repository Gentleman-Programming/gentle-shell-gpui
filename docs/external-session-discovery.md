# External session discovery — stage 8B

**Current desktop navigation (9A):** Machines is available only in Configuration → Machines. Use View sessions and Back to machines within that page. Machines no longer has a standalone overlay, a workspace-selector entry, a command-palette entry or a sidebar placement. The sections below record earlier stage implementations; their older navigation instructions are superseded by this entry point. Saved SSH settings, bridge installation and read-only session streaming remain available.

The desktop can poll metadata of sessions already running in a separate terminal.
It does not start, stop, attach to, prompt, or abort an agent. Native Pi RPC and
workspace persistence remain unchanged. No new Cargo dependency is required.

## Process boundary

Build the independent Rust bridge client's `gentle-bridge-discovery` binary with
`cargo build --manifest-path rust-client/Cargo.toml --locked --bin gentle-bridge-discovery`
in its own checkout. It uses the bridge's authenticated discovery and verified SSH
transport. GPUI does not fetch the private bridge repository or run Cargo at runtime.

The opt-in binary accepts `list` or `remote-list HOST REMOTE_CLI` and prints a single
JSON object with `version: 1` and `sessions`. GPUI validates schema/protocol versions,
instance IDs and duplicate IDs per source. Output is bounded to 8 MiB. Timeout is
40 s locally and 100 s remotely; the bridge itself has shorter request deadlines.
Each configured source has its own background task; it waits 10 s after each
completed attempt. A failed refresh keeps its last known metadata with an unavailable
state; a successful empty refresh clears it. Source IDs distinguish hosts even when
their working directories or instance IDs coincide. Only helper processes are
started; the desktop never sends mutation requests in this stage.

## Configuration (development only)

Set these environment variables before starting a fresh desktop process:

- `GENTLE_BRIDGE_DISCOVERY_BIN`: absolute path to the compiled helper executable.
  Without it, discovery is disabled and no helper is launched.
- `GENTLE_BRIDGE_CLI`: absolute path to the extension's local `src/cli.ts`.
- `GENTLE_BRIDGE_NODE`: optional Node executable; defaults to `node`.
- `GENTLE_BRIDGE_DISCOVERY_REMOTES`: optional JSON array of remote sources, e.g.
  `[{"id":"linux","host":"user@host","cli":"/home/user/bridge/src/cli.ts"}]`.
  An optional `node` sets the remote Node executable. Use unique IDs other than
  `local`. SSH must already work noninteractively with verified host keys.
- `GENTLE_BRIDGE_DISCOVERY_LOG=1`: prints source status and counts to stderr
  when the discovered result changes. No prompt or transcript is logged.

Only point these variables at your trusted local bridge binary and CLI. Stop a
previous desktop process before launching from a configured terminal, since a
second launch otherwise forwards to the existing instance.

## Validation

```sh
cargo test -p gentle-shell-gpui --locked external_discovery::tests
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo run -p gentle-shell-gpui --locked
```

Start and stop two disposable Gentle Shell/Pi terminal sessions with the extension
while the desktop runs. Confirm the configured source's reported session count
changes and that the desktop stays responsive. Configure an SSH source, confirm
both sources are reported independently, and simulate an unreachable remote.
Local polling must continue. Exit the desktop and confirm the original terminal
agent stays running. Without environment variables, no discovery helper should
start.

Stage 8C adds visual discovery controls. 8D/8E add workspace mapping and actual
attach/detach; stage 9 adds chat integration. No UI or automatic install is
claimed here. Platform compilation and the real smoke test must pass locally
before closing stage 8B.

## Stage 8C — discovery screen (first increment)

Open the title-bar Configuration menu and choose **External sessions**. The
read-only screen follows the global catalog and provides an All machines filter
and a filter per configured source. Each source shows its connection state and
the last known sessions (model, directory, PID, instance ID and agent state).
Unavailable sources show their previous rows as Last seen, never as live agents.

No attach button or workspace mutation is provided yet. The list is capped at
200 visible rows. Configure discovery as described below.

Run `cargo test -p gentle-shell-gpui --locked external_discovery` and smoke-test
the menu, the machine filters, changing agent activity and loss/recovery of SSH.

## Stage 8C.2 — persistent machine settings

Open **External sessions → Configure**. Enable external discovery, enter the
absolute local discovery executable and local CLI paths, and optionally a Node
executable. Add a remote by machine ID, SSH host, remote CLI path and optional
remote Node executable. The ID is the stable key: Edit then Add / update machine
replaces the entry with that ID. Remove deletes it from the draft. Save and apply
persists all changes and restarts the source tasks without restarting GPUI.
Disable and save to stop discovery while retaining the machine settings.

Settings are stored under the app data directory in `external-discovery.json`,
not in the agent session registry. The file is written through the existing
atomic settings writer. It stores paths and SSH aliases only; no authentication
secrets are requested. Saved settings take precedence over environment
configuration, including an explicit disabled setting. Environment variables
seed the form only when no settings file exists. Opening or editing the form
does not apply changes until Save and apply.

A catalog generation prevents late results from obsolete tasks from replacing
rows in a newly applied configuration. Agents themselves are not stopped.
Installation and attach remain separate stages.

Manual checks: save local and remote settings, restart the app from a fresh
terminal without bridge environment variables, edit and remove a remote, and
disable/re-enable discovery. Check that agents survive all changes.

## Stage 8D — external workspace navigation

An external workspace is a derived group keyed by the exact pair
`(source ID, remote cwd)`. Two machines with the same path remain separate.
No local filesystem lookup or path canonicalization occurs, even for Windows
paths reported by another host. The current snapshot supplies the members;
an unavailable source preserves groups as last seen, while a successful
empty refresh removes them. No external group is written as a native workspace.

In Configuration → Appearance → Tool placement, External workspaces is an
independent shortcut for Minimal and Expanded. Choose Right rail for a globe
button in the right activity bar, Left rail for a left activity button plus
external groups in the expanded vertical navigator, Title bar for a top
shortcut, or Commands only to keep the previous modal entry. It defaults to
Commands only in both presets so existing layouts do not change automatically.

Visible shortcuts open the shared resizable right sidebar, without covering
the active conversation. The navigator section lists up to 12 groups and the
existing sidebar search narrows them. The workspace chip menu in either tab
placement has an External workspaces shortcut and up to eight direct groups.
Selecting a group filters the discovery view. No entry starts a backend,
changes the native selection, or creates a local folder. The discovery view
groups rows by machine and directory and has path/machine search.

The catalog avoids waking the workspace navigator on unchanged polls.
Tests verify isolation of identical directories across machines, grouping
multiple agents, stale groups on disconnect, and removal or replacement on a
successful refresh. Attachment and chat are still out of scope.

Manual validation: start two sessions in one directory and a third in a
different directory; repeat a directory on another machine; check navigation
in expanded, compact and horizontal modes. Stop a session, disconnect and
reconnect SSH, and confirm no native workspace or agent is created.

Verify that changing the Expanded placement does not change Minimal, the globe opens and closes the right panel, Files/Git can replace it, and moving the shortcut to Commands only leaves the command palette entry available and restores the Files dock.

## Stage 8E — explicit attachment (connection lifecycle)

Build the bridge helper from its feat/08e-session-attachment branch before
running the desktop branch of the same name. Existing saved paths still work.
The helper adds attach INSTANCE_ID and remote-attach HOST REMOTE_CLI INSTANCE_ID.
It verifies the protocol handshake and instance identity, pings every five
seconds, and reports a single versioned attached acknowledgement. EOF on
its stdin requests detach; no prompt, abort, or agent-process command is sent.

In External workspaces, Attach starts the client, Cancel cancels a pending
handshake, Detach closes the client, and Retry is available after a failure.
Agent activity and connection state are separate. Offline or suspended
sessions cannot start a new attachment. Multiple sessions may be attached.
Attachment identity is machine ID plus instance ID. Closing the panel does
not detach; saving discovery configuration clears attachments and requires
explicit reattachment. Attachments are never persisted across app restarts.
A successful catalog refresh removes connections to instances no longer
registered. SSH failure never triggers a prompt retry or starts another agent.

This stage does not yet display conversation history or provide a chat
composer; those belong to stage 9. Manual validation: attach local and SSH
sessions, cancel/detach, reopen the panel, stop an attached session, lose
SSH, recover and retry, then close GPUI while the external agents run.

## Stage 8F — integrated validation gate

Use the matching feat/08f-integral-validation branch in both repositories.
Run the bridge Rust tests including the desktop_attachment integration
suite, then rebuild the helper. The synthetic relay requires Node.js 24+ and
does not start an agent or send prompts. GPUI tests cover catalog generation,
workspace grouping, attachment eligibility, stale attempt tokens and
source-scoped removal. Run the entire desktop workspace test and Clippy suites
before merging.

Manual release gate (real agents, no model prompts required):
- [ ] Local and SSH discovery return independent groups.
- [ ] Expanded sidebar opens and closes, and Minimal is unchanged.
- [ ] Local and remote attachments can coexist and detach independently.
- [ ] Cancelling or retrying affects only that connection.
- [ ] Loss of SSH preserves last-known metadata, local discovery remains usable,
      and explicit retry works after reconnect.
- [ ] Closing GPUI leaves both original TUI agents running; reopening does not
      automatically attach them.
- [ ] Saved machine settings survive a fresh terminal without environment overrides.

Record the OS and result when testing. Windows-to-Linux is the initial manual
target; Linux desktop, reverse SSH and macOS should be reported separately
rather than inferred from the automated relay. Chat, history and prompt
control from GPUI remain outside this stage.

## Stage 8G.2 — automatic local discovery

Use feat/08g2-local-auto-discovery in both repositories. Build the extension
JavaScript distribution with npm run build and start a UI-enabled session with
the updated extension. In External sessions → Configure, choose Automatic
under Local discovery, enable discovery and Save and apply. No local paths,
PATH lookup for Node, or Rust discovery helper are required for the local
source. GPUI reads the account-private installation locator, checks the schema,
protocol and platform, and uses the registered absolute Node, CLI and registry
paths. It resolves again on the next poll so a session started later appears
without restarting GPUI. Attach/Detach uses the same existing desktop contract.

Fresh settings with no legacy environment helper use automatic local discovery.
Existing saved settings and explicit disabled settings are preserved; choose
Automatic to migrate a previously manual local setup. If legacy SSH machines
exist, retain their previous helper executable and local CLI values in
Advanced paths (legacy SSH). They are not used for the automatic local source.
Automatic remote alias discovery and password authentication are later stages.

If the locator is missing or the installation moved, the local source shows an
actionable error and retries. Start the updated extension again to register
its paths. The Windows state-root override must match between the TUI and GPUI.
No network connection, installation, or external agent starts automatically.

Manual checks: choose Automatic, clear the local paths when no legacy SSH
machines are configured, restart GPUI in a fresh terminal, start two local
sessions in different folders, attach/detach and close one session. Also check
that a missing locator recovers when the extension registers, and that an
explicitly disabled configuration survives restart.

## Stage 8G.3 — automatic SSH remote discovery

Use feat/08g3-remote-auto-discovery in GPUI. The bridge needs only the existing
feat/08g2-local-auto-discovery branch on each machine: build the JavaScript
distribution and start an agent with the updated extension so it registers the
installation. No additional Rust bridge binary or source path is required.

In External sessions → Configure, enter an SSH alias (or user@host) under
Remote machines, choose Add / update machine, then Save and apply. The
machine ID is generated from the alias, and adding the same alias updates
its saved entry. Existing manual machines can be edited and switched to
automatic mode; the manual fields are under Advanced remote settings.
An empty remote CLI represents automatic discovery in persisted settings.

GPUI uses the system OpenSSH client and existing ssh_config/known_hosts.
It probes the remote platform, verifies the per-account installation
locator's ownership and access permissions, validates the manifest and then
launches the registered Node and CLI with the advertised registry. Both list
and attach use the same desktop contract as automatic local discovery.
No password, remote executable path, project directory, installation, or
agent process is created automatically. Unknown host keys are rejected;
verify the host fingerprint independently and establish SSH trust before use.
On Windows the remote locator is verified using PowerShell; Linux and macOS
use POSIX commands. Each probe is time- and size-bounded. Errors are shown
per source and discovery retries periodically.

Manual checks: connect from Windows to the Linux SSH alias; check discovery
of sessions in multiple directories; attach/detach without stopping the TUI;
disconnect and restore SSH; restart GPUI and confirm the alias persists; remove
the machine and confirm local discovery remains available. Test remote Windows
and macOS separately before claiming support is validated. Password auth,
importing SSH config and automatic install/update remain later stages.

## Stage 8G.4 — SSH password authentication

In External sessions → Configure → Remote machines, select Password and
enter the direct destination as username@host and the password. Add / update
machine, then Save and apply. This mode uses the default SSH port and does
not read ssh_config, use proxy/jump hosts, keyboard-interactive auth or SSH
keys. For those, keep SSH keys / alias mode. The direct host key must already
be verified in OpenSSH known_hosts; no unknown key is automatically accepted.

Remember password is off by default. With it off the credential is kept in
memory until GPUI exits. With it on, GPUI requests the operating-system
credential store. The JSON contains authentication-mode and remember flags
only, not the password. Removing a remembered machine requests deletion
from the credential store. The askpass helper uses a one-use loopback
capability; no password is passed in command arguments or environment.
OpenSSH must support SSH_ASKPASS_REQUIRE=force. One password attempt is
allowed per SSH invocation, and any failed discovery poll pauses that
password-authenticated source until Save and apply is used explicitly.

Manual validation on a trusted password-enabled test server:
1. Confirm direct SSH password authentication outside GPUI, without placing
   the password on the command line.
2. Add username@host in Password mode without Remember; verify discovery and
   Attach/Detach, then restart GPUI and check that the password is required.
3. Edit the machine, enter the password and enable Remember. Restart GPUI;
   verify discovery and attachment work without reentering the password.
4. Remove the machine and save; inspect the OS credential store and ensure
   its entry is removed. Inspect external-discovery.json for flags only.
5. If the test server's lockout policy permits it, try a wrong password once
   and verify that polling pauses. Restore the correct password explicitly.
6. Confirm existing SSH key aliases and local discovery are unaffected.

The automated broker tests use fake credentials only. Live Windows,
Linux and macOS password authentication and vault persistence must each be
verified; no extension update is required relative to 8G.2.

## Stage 8G.5 — Import SSH config

Open Configuration → Machines (or External → Configure) and click Import
from SSH config. Select literal aliases and click Import selected, then Save
and apply. The user config and nested Include files are read only; no SSH
command, Match exec, agent process or network connection is launched during
import. OpenSSH interprets the actual user, hostname, port, identity and jump
host on connection. Wildcard and negated Host tokens are not offered as machines.
Existing entries, including password authentication, are never overwritten.
Import follows absolute, ~/.ssh-relative and ~/ Include paths and bounded *
and ? filename matching. Character classes, environment/percent expansion,
and system-wide SSH config enumeration are not supported; such cases can still
be added manually. The scanner caps files, recursion, file sizes and aliases.

## Stage 8G.6 — Explicit package installation / update

Choose a saved machine in Install / update session bridge. Use installed
local bridge source suggests the registered standalone Git checkout's exact
HEAD if its tracked files are clean and origin is a supported, credential-free
GitHub URL. A source can instead be entered explicitly using the format
git:github.com/OWNER/gentle-session-bridge@FULL_COMMIT_SHA or
git:git@github.com:OWNER/gentle-session-bridge@FULL_COMMIT_SHA.
The SHA must be 40 hexadecimal characters; a floating branch, arbitrary shell
command or inline access token is rejected. Review the target and source,
authorize the operation, and click Install / update bridge. Only the chosen
machine is affected. Installation is never a side effect of discovery/import.

On Linux/macOS the installer calls Gentle Shell's per-user package installer
(`gentle-shell install <source>`), with Git terminal prompting disabled and
npm dev dependencies included for the bridge build. On Windows (local or SSH),
Desktop instead fetches the exact approved Git commit into a staging directory
under the agent home and deploys its dependency-free Pi package manifest to
`agent/extensions/gentle-session-bridge`. It does not run npm, package lifecycle
scripts or `gentle-shell install`. It verifies the commit and required entry
points, rejects runtime dependencies and conflicting existing registrations,
and keeps the prior Desktop-managed checkout outside the auto-discovery folder
as a backup on update. If publishing fails, it attempts to restore that checkout.
Windows support is limited to the default Separate launcher and the standard
per-user npm launcher with the default agent directory; unknown layouts are
rejected without falling back to npm. A damaged Separate runtime must first be
repaired using Gentle AI. Existing manual/package-manager registrations are not
silently removed. All targets require Gentle Shell and Git; the Unix installer
also requires a working npm environment.
A private source additionally requires Git access on the target account.
The desktop does not transfer GitHub credentials, publish a package, run sudo,
or update all extensions. It requests a new pinned source for updates instead
of following an unreviewed latest branch. Package-manager update/reconciliation
behavior and the installation from a private repository must be tested on
the target; installer exit success is not proof that an extension is loaded.
A new UI-enabled agent (or an appropriate reload) must register the new
installation. Existing running agents are not terminated or restarted by GPUI.
For Windows regression testing, compare the protected `prefix` files before and
after both install and update; confirm `gentle-shell --version` still works,
restart an agent and verify discovery. Also test a failed fetch, a damaged
runtime, a conflicting registration and both local and Windows SSH installation.
These live Windows tests are required before marking the fix validated.
Do not load the same extension both manually and as an installed package in
the test session. After an explicit install, use Save and apply to retry if
a password-authenticated discovery poll paused.

## Stage 8G.7 — Machine Manager

Configuration → Machines exposes the same machine configuration controls,
live source status, SSH import and authorized installer as External →
Configure. It has no nested modal or scroll area. Settings remains on the
Machines page after Save and apply. The two entry points share one persistent
catalog, and a stale draft must reload saved settings rather than overwriting
another view's configuration. Credentials are still handled separately by the
OS vault or the in-memory password session. Existing configuration stays valid.

## Stage 8G.8 — cumulative validation gate

This is a test plan, not a record of completed cross-platform testing.
Use feat/08g5-8g8-machines in GPUI and the existing
feat/08g2-local-auto-discovery in the bridge. No extension protocol changes.

GPUI:
```
cargo test -p gentle-shell-gpui --locked external_discovery
cargo test -p gentle-shell-gpui --locked features::settings::navigation
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all -- --check
```

Bridge, if testing a fresh package revision:
```
npm run validate -- --install
npm run build
cargo test --manifest-path rust-client/Cargo.toml --locked
```

Real-host matrix (record each direction independently):
- Windows desktop → Linux host, alias with known host and password.
- Linux desktop → Windows host (default OpenSSH shell).
- Linux desktop → Linux host, macOS desktop and host when available.
- Local automatic discovery on each available OS; no path environment
  variables, multiple project directories, attach/detach and app restart.
- SSH alias import with nested Include, wildcard Host ignored, duplicate
  alias ignored, persistence after restart; config file unchanged.
- Password session-only, remembered credential, remove machine, invalid
  password on a disposable host only; no automatic retries after failure.
- Installer on a disposable trusted target, first install then a different
  pinned revision of the same package; verify `gentle-shell list`, new agent
  registration, discovery, attach/detach, and existing runtime survival.
- Installer wrong/unavailable source, missing Git access, missing CLI,
  unknown SSH host key and timeout; report failure without changing other
  machines. Verify no install occurs merely by saving/importing.
- Configuration → Machines on narrow/wide windows, switch pages, reopen
  settings, edit from External, reject stale draft and reload.

Do not mark 8G.8 validated until the automated suite and applicable live
checks pass. A platform unavailable to the maintainer remains unvalidated.

## Stage 9A — external chat transport

Use feat/09a-external-chat-stream in both repositories. Build the bridge's
JavaScript distribution on each target and start an agent with the updated
extension. Existing 8G.5–8G.8 code is inherited; its compilation, installer
and cross-platform validation still need to be completed.

External sessions → Read chat starts a read-only subscription to the same
runtime (source ID + instance UUID) independently of Attach. The temporary
inline preview shows the last 30 rows and at most 4000 characters per text
row; the underlying transcript is bounded to 4096 rows and 32 MiB. It
applies complete snapshots atomically, replaces streaming messages by ID,
removes transient tools, detects sequence gaps and refreshes on history.reset.
The read-only preview is plain text, not the final native chat UI.
At most four readers are open, including failed entries. Close chat frees
a reader. Readers remain open when the external panel is hidden; close them
explicitly, disable/reapply discovery or close GPUI. A successful poll
removing a runtime or a config change stops the relevant reader.
Disconnect retains the last valid transcript as non-live; Reconnect starts a
new read-only watch with a fresh snapshot for that runtime. No native agent
tab, prompt, abort, model change or runtime termination is performed.
Automatic local and SSH alias/password sources use desktop-watch. Legacy
manual Rust discovery-helper sources still support Attach but not this preview.

Manual gate:
- Open a local agent containing prior history, click Read chat, verify existing
  messages, then send a prompt in the original terminal and watch updates.
- Repeat for a remote Linux agent; open local and remote readers simultaneously.
- Switch the TUI history branch or compact it; verify a fresh snapshot replaces
  the prior one, rather than appending duplicates.
- Close chat, verify the original agent keeps working and Attach remains usable.
- Drop SSH, confirm preview becomes disconnected, restore the network and
  Reconnect after discovery recovers. Verify no duplicate agent is started.
- Verify old bridge CLI fails visibly and new CLI succeeds after rebuild.

Automated:
```
cargo test -p gentle-shell-gpui --locked external_discovery
cargo clippy --workspace --all-targets --locked -- -D warnings
```
Native agent tabs belong to 9B, native rich rendering to 9C, and external
control remains a later stage (9D/9E). Do not claim platform validation
until real host tests and the inherited 8G gate pass.

## Stage 9B — native external agent tabs

GPUI branch: feat/09b-external-agent-tabs. Use the same bridge build from
feat/09a-external-chat-stream on the machine hosting each agent; no bridge
protocol changes or new dependency are required for 9B.

Configuration → Machines → View sessions → Open session opens a real native
pane and tab for automatic discovery sources.
A second click reveals the same pane by source ID + runtime UUID instead
of opening a duplicate. Native horizontal/vertical tabs and agent
navigation share the same pane model; the workspace group uses the exact
machine ID + opaque cwd. Identical paths on distinct machines are not
merged. This is still the plain-text, read-only transcript from 9A.
Markdown, full conversation rendering and the composer are later work.

External groups are intentionally ephemeral. Their paths are labels, not
local filesystem roots, and no external panes or groups are serialized to
workspaces.json or the local recently closed stack. Reopen existing agents
from Machines after restarting GPUI. New local panes and moving tabs
between external and native groups are disabled; there is no remote
filesystem mapping in this stage. Standard local workspaces retain their
normal persistence. Closing the final viewer removes its group if another
workspace exists; otherwise an empty external group remains with an
Machines action.

Closing a viewer (including batch close or deleting an external group)
releases only its stream. It does not stop, abort, resume or spawn an agent.
A busy external viewer does not participate in the local backend-stop
confirmation. Network failure remains read-only and reconnects explicitly
to the same runtime after discovery recovers. Maximum four external panes,
including disconnected panes, during this stage. Manual legacy discovery
sources retain attachment without native chat tabs.

Manual validation:
- Open a local and two remote sessions using Open session. Verify groups
  and native tabs appear in horizontal and vertical layouts.
- Open the same instance twice; verify no extra tab or process starts.
- Open two sessions in the same remote project, and one from another host
  with the same cwd; verify independent machine/project groups.
- Switch tabs during streaming. Close a working external tab; confirm the
  original TUI continues uninterrupted and can be reopened.
- Test closing multiple viewers and deleting an external workspace; local
  agents remain intact. Verify external groups do not enter workspaces.json.
- Disconnect SSH, restore it, reconnect in the same viewer; verify 9A history.
- Restart GPUI; local tabs restore, external agents are rediscovered rather
  than relaunched. Verify local Files/Git only in a native workspace.
- Run cargo test -p gentle-shell-gpui --locked external_discovery,
  cargo test -p gentle-shell-gpui --locked external_tabs,
  cargo test -p gentle-shell-gpui --locked external_tabs_cannot_be_transferred,
  and cargo clippy --workspace --all-targets --locked -- -D warnings.

The above checks are test gates, not claims of successful compilation or
cross-platform validation.

## Stages 9B–9D — external agent tabs, conversation and prompt control

This cumulative branch preserves the 9A machine configuration and incorporates native external agent tabs. Open Configuration → Machines → Sessions and select Open session. One temporary workspace per source and exact remote cwd holds the native agent tabs; repeated clicks reveal the same runtime. External workspaces and tabs are intentionally not serialized as local workspaces. Closing them disconnects readers, not agents. Native local backends are never constructed for these tabs.

The conversation uses the native GPUI Markdown renderer and prose styles, with user/assistant messages, tool calls/results, thinking and selectable text. The view pages through 40 transcript rows at a time. Follow live scrolls toward the newest output; pause it or navigate older pages to inspect history. Images from external content are placeholders, not loaded from the desktop filesystem or network. Full parity with local chat's specialized cards, attachment previews and path integrations is not part of this pass.

Sending defaults to enabled in the external pane and in the updated bridge. Sending stays disabled until a live idle transcript is available. The runtime independently enforces its control state, idempotency and its actual busy state. Either the Desktop read-only toggle or /gentle-session-bridge disable on the original terminal can revoke control. Plain-text prompts are sent as one bounded JSON frame over stdin; no prompt is interpolated into SSH arguments. Accepted prompts clear the draft and appear only via the authoritative transcript. Definite refusals keep the draft. Ambiguous transport/host errors block further sends until the operator checks the original conversation and acknowledges the uncertainty. No automatic prompt dispatch, retries, abort or agent restart are performed. Pending/uncertain state is in memory across tab closure; it is not persisted across GPUI restarts. Closing a viewer does not retract a prompt already submitted.

Build the bridge on every agent host from feat/09d-external-prompt; use GPUI feat/09b-09d-external-chat. Run cargo test -p gentle-shell-gpui --locked external_discovery, cargo test -p gentle-shell-gpui --locked external_tabs, cargo clippy --workspace --all-targets --locked -- -D warnings and cargo run -p gentle-shell-gpui --locked. Bridge: npm run validate; npm run build.

Manual gate: open two agents on one host/project and one on a different host; switch horizontal/vertical tabs; reopen an existing agent without duplication; close a tab while the original runtime is working; verify no local filesystem access for external workspaces. Verify Markdown/code, tool updates, history navigation and live scrolling. With control disabled, attempt a prompt and confirm refusal and retained draft; enable on the original TUI, send a multiline prompt, confirm exactly one user message and one answer; while working, verify send is unavailable. Disconnect during a submission and verify the unconfirmed result blocks retry until explicitly acknowledged. Stage 9E adds abort and 9F covers integral reconnection and cross-platform validation.

## Stages 9E–9F — Stop and recovery

The external pane must have sending enabled, a live transcript, a running source and a known positive turn identifier before Stop becomes available. The original agent must have control enabled (the default for the updated bridge). Stop submits a single guarded abort_turn request over stdin, bound to the exact turn rendered in the pane. The server rejects stale turns and deduplicates both identical request IDs and multiple clients stopping the same turn. A receipt indicates the request, not completion; the composer remains blocked until an authoritative idle status or a subsequent turn arrives. An ambiguous receipt is never retried automatically. If the selected turn is still active, inspect the original terminal before acknowledging the uncertainty.

Updated GPUI uses desktop-watch-live. The helper pings the original IPC runtime every five seconds once subscribed and emits a non-sequenced heartbeat; a live stream with no frames for 25 seconds is considered offline. Snapshot frames use a separate 120-second per-frame timeout. Old desktop-watch remains available for old desktop clients. Discovery may retry a failed reader at most twice for automatic local/key-authenticated sources, always for the same runtime UUID and with a fresh atomic snapshot. Password authentication requires explicit reconnect. A disappeared runtime retains its last known transcript marked offline. Reapplying machine configuration clears reader entries; reopen/reconnect manually. No prompt, abort or agent creation is retried. Existing four-viewer cap remains.

### Final stage 9 validation gate (not yet executed on all hosts)

Use the current heads of feat/09b-09d-external-chat (GPUI) and feat/09d-external-prompt (bridge). These branch names are retained to avoid generating more intermediate branches. Build the bridge on every target and restart the original agent to load the updated extension.
- Run npm run validate and npm run build on the bridge, and cargo test --workspace --locked, cargo clippy --workspace --all-targets --locked -- -D warnings, cargo fmt --all -- --check on GPUI.
- Local and remote: open an existing agent, verify history, streaming and tool output; enable control and send one prompt; verify one dispatch.
- Press Stop during a disposable long-running task. Verify the original turn ends, no process is killed, and the composer returns to Send only when the stream reports idle. Test disabled control, two viewers stopping the same turn, a delayed stop from an earlier turn, and an unconfirmed receipt.
- Leave the agent idle for at least 30 seconds: verify heartbeat keeps the reader connected. Interrupt SSH and restore it: verify the last transcript is marked offline, fresh history replaces it, and no prompt or cancellation is replayed.
- For password SSH, reconnect explicitly after discovery failure and reopen the reader. For key authentication, verify at most two recovery attempts and manual reconnect thereafter.
- Test independent local/remote workspaces, both tab layouts, closing a busy external tab, application restart, original agent termination, and session switch to a new runtime UUID. Never silently attach to the replacement.
- Repeat on Windows desktop, Linux desktop/host, Windows SSH host and macOS where available. Record actual results; mark unavailable platforms untested.


## Stage 10A — machine installer review and compatible bridge revision

The cumulative Desktop development branch is `fix/windows-bridge-install`,
based on stages 9A–9F. No upstream merge is implied. The final stage 9
validation gate above remains open until real-host checks pass.

The default bridge source is pinned to
`f67fd1490cbe633a5704052b2e0112a76430ed67`, which includes the stage 9E
abort and 9F live-watch commands. Windows source deployments use Node's
TypeScript CLI fallback when no compiled distribution exists. The Git
checkout retains its approved origin for subsequent source suggestions.

Every install entry point (machine row, action menu, Sessions missing-bridge
action, and advanced settings) now opens an inline review before starting
the installer. The review freezes the saved machine ID and exact Git source.
Cancel performs no installation. Confirm uses the displayed source, not an
edited input or newly suggested revision. A changed saved configuration or
target invalidates confirmation. Installation remains single-flight across
views. The result identifies the selected host and does not claim that an
agent has started or registered the extension.

Validation:
- Run the stage 9 automated gate and Windows installation regression checks.
- Review and cancel each entry point; verify no Git, SSH or npm installation
  starts. Review a custom pinned source and confirm only the displayed target
  and revision. Change target or saved configuration before confirming.
- Install on a disposable local Windows machine and a Windows SSH host,
  restart a new agent, verify discovery, live watch, prompt and Stop.
- Repeat on Linux/macOS with their existing package-manager path.
- Check the advanced source suggestion after a successful Windows install.
- Verify the success and failure messages identify the selected host.

Remaining stage 10 work: independent bridge installation/version diagnostics,
explicit upgrade state and cross-platform end-to-end validation. Stage 11
covers advanced Gentle Shell actions, permissions and modal compatibility.


## Stage 9G — automatic external workspace navigation

This extends 9B and is included in the cumulative `fix/windows-bridge-install`
branch. Machines remains a configuration page; no new Machines/Externals
sidebar entry is added. The regular workspace model includes discovered
automatic-source agents even before opening their conversations. Both the
vertical navigator (including compact navigation) and the horizontal workspace
selector/tab strip read the same model. Groups are keyed by machine ID and
exact cwd; runtime identity is machine ID plus instance UUID. Tab titles show
the model and short runtime ID, and offline/disconnected state when applicable.

Catalog reconciliation occurs on the existing one-second workspace title
poll, following the discovery snapshots (the discovery interval is ten
seconds). Discovery does not switch the active workspace or start a reader or
a backend. Selecting an external tab opens its chat; the four-reader bound
applies only to connected/failed chat readers, not the number of visible
catalog entries. Existing failed readers require explicit reconnect or the
bounded stage 9F recovery. Closing a chat releases its reader without stopping
the original agent; if it is still discovered, its catalog tab reappears
without reopening the reader. Previously selected viewers remain available
offline until closed; unselected missing runtimes are removed. The current
empty workspace is retained to avoid stealing focus. External groups are
never persisted as local workspaces. Legacy/manual discovery sources still
require their previous attachment flow.

Tests added for more than four discovered agents, independent groups with
identical cwd, stable IDs across repeated discovery, changing layout without
losing the selected pane, stale unselected entries and closing/rediscovering
a runtime. They are not a record of executed tests.

Manual validation: enable discovery, run agents on local and SSH machines,
verify they appear without opening Machines, click each in vertical and
horizontal layouts, switch orientation mid-stream, verify no duplicate
view/backend, close and reopen a running agent, disconnect SSH, terminate an
unselected agent, verify offline selected history and local workspace
persistence. Check that adding agents does not expand an intentionally
collapsed group or switch the current workspace.


### Automatic discovery only (9G follow-up)

This supersedes earlier manual/legacy discovery instructions in this document.
All configured local and SSH machines use the installation locator and the
versioned desktop chat contract. Existing saved configurations and environment-
seeded remote entries are normalized at load: preserve discovery enabled/disabled,
machine IDs, host aliases, authentication mode and password-store preferences;
ignore obsolete helper, CLI and Node paths. The normalized configuration is
written on the next explicit settings save. No automatic install, agent restart,
password transfer or host-key trust change occurs during migration.

Machines no longer exposes a manual/automatic selector or executable path
inputs. SSH key/alias and direct password authentication remain available.
A previously manual host must have a compatible bridge registered by a running
Gentle Shell agent; if not, the normal installation/registration diagnostics
apply. There is no fallback to the legacy helper. The older Rust helper remains
in the source for compatibility tests, not as a selectable Desktop mode.

Regression checks: load a legacy configuration with a remote CLI path and
confirm the machine ID and SSH authentication survive, the source becomes
automatic, and the discovered runtime appears in both workspace layouts.
Check that disabled discovery remains disabled and that a missing locator
reports its normal error rather than invoking the manual helper.


### Workspace navigation by machine

The expanded and compact vertical navigation and the horizontal workspace
selector now group workspaces by stable machine ID. Native Desktop workspaces
and external local sessions are under This computer, followed by separate
groups for remote SSH machines. Remote headings use the configured host label,
and generated workspace names omit the redundant machine suffix inside the
group. The original model indices, tab IDs, workspace collapse state,
activation, and external runtime identity are unchanged. Machine headings are
navigation labels, not management controls; connection settings remain under
Settings > Machines. The horizontal quick selector retains its existing
recent-workspace limit; the full workspace search remains available.

Verify interleaved local and remote workspaces, identical paths on two hosts,
search by machine name, compact navigation, and orientation switching with an
active external chat. Group ordering has a unit regression test; visual
and platform validation remain manual.


## Stage 10B — installed bridge diagnostics

Machines has a per-host read-only **Check bridge** action and a diagnostic
after the first successful discovery or missing-locator result. Checks use
the same SSH authentication/host-key policy as discovery and do not start
an agent. Reconnect refreshes the result; a successful transition from an
unregistered source to Ready refreshes it as well. The bridge version and
exact clean Git source are derived from package metadata and Git, not from
the number of live sessions. The checked source is the installed checkout,
not evidence that already-running agents loaded that revision.

When a valid private locator exists, inspect its package root. Without a
locator, inspect only the documented conventional user-owned Gentle Shell
package paths. No search of arbitrary directories or implicit installation
occurs. A negative result means not found in supported locations, not proof
of absence everywhere. Multiple candidates, unsafe locators, incompatible
protocol metadata, and failed probes are reported as unverified. A package
can be installed but not registered; starting a new Gentle Shell agent
registers it. A non-Git or modified checkout has an unknown revision.

## Stage 10C — reviewed, pinned bridge updates

A clean, supported managed checkout of the same repository at a different
revision offers **Review update**. The target is Desktop's pinned compatible
commit, not an unverified "latest" release, and can be older than the
installed checkout. The review displays both current status and exact
requested source. Custom, dirty, other-origin and ambiguous installations
are rejected rather than overwritten; manual migration is required for
unsupported layouts. Windows supports Desktop-owned direct extensions;
old package-manager registrations are not automatically migrated. Windows
replacement retains its previous checkout and checks the ownership marker,
HEAD and dirty files before publishing. Unix retains the existing pinned
Gentle Shell package-manager installer, which is not a transactional rollback
implementation. The target is re-inspected before installation and after
a successful installer exit when discovery is enabled. An exit code alone
does not establish that the requested revision was installed. Existing
agent processes are not restarted; new agents must load the new code.
No background upgrades are performed.

Validation pending: Rust formatting, clippy and tests; Windows local and
SSH installation/upgrade, Unix local and SSH package-manager update, missing
locator with installed package, no active sessions, old locator, dirty
checkout, unsupported legacy layout, changed config during review, failed
fetch and confirmation cancellation. Test the four-reader limit and verify
other machines' active chats are not disconnected by diagnostics or updates.


## Stage 10E — shared native and external chat presentation (in progress)

Scheduled before stage 11; implementation has begun before the pending real-host
10D validation at the user's request. The goal is one shared presentation layer,
not a second imitation of the native UI. The initial implementation below still
requires compile, test and real-host validation.

Current boundary: native `SessionView` owns a `gentle_core::transcript::Transcript`,
native transcript list and composer, plus a backend tied to `PiProcess`.
External `ExternalAgentView` owns a separate textarea and renders the bridge's
bounded row-based transcript through `transcript_view.rs`. Both already use
native prose styles/Markdown components, but their remaining presentation,
actions and lifecycle are separate.

Target: shared transcript presentation model, row renderers, virtualized
scrolling, composer and interaction chrome, with separate local RPC and
external IPC/SSH adapters. Reuse the native components incrementally; do not
blindly instantiate SessionView for an external runtime or start a PiProcess
to view it. Keep ownership, capability availability and host trust explicit.
Whether to extract a shared view entity or eventually consolidate SessionView
is a design decision to settle after the dependency inventory.

- 10E.1 — inventory native rendering, event and composer dependencies;
  define the shared presentation contract and capability flags, preserving
  the native path and testing it before migrating external rendering.
- 10E.2 — adapt validated bridge snapshot/delta rows into shared transcript
  items. Preserve source/instance identity, ordering, stable message IDs,
  incremental streaming, reset/reconnect and truncation/unsupported-content
  markers. Cover tool calls/results, thinking, Markdown and fenced code;
  never fabricate missing information or tool state.
- 10E.3 — share the native message renderers and transcript list, including
  bubbles, spacing, fonts, theme, code copy, safe selection/search, folding,
  scrolling and streaming indicators. Preserve native performance and
  external transcript memory bounds.
- 10E.4 — share composer chrome and supported behavior (send, Stop, draft,
  keyboard shortcuts and status), routing only supported actions through
  the correct adapter. Unsupported model/effort, attachments, permissions,
  slash commands, session operations and modal actions remain hidden or
  clearly disabled until the bridge supports them. Stage 11 extends
  capabilities, rather than introducing a second presentation.
- 10E.5 — retire duplicated external-only presentation once equivalent
  behavior is covered. Validate native/external, local/SSH, Windows/Linux/
  macOS and both tab layouts. Compare equivalent transcript fixtures at
  the same theme, font scale and viewport; exercise streaming, reconnect,
  copy, folding, draft preservation and Stop. Closing an external view
  must only release its reader, never terminate or spawn the original agent.

Security boundary: do not inherit native local-file reads, image/URL loading,
path actions, shell execution or repository operations for remote content.
Such actions require host-aware capabilities and separate explicit design.
The bridge remains the source of truth for remote session state. Retain
offline history and draft, prevent duplicate messages/readers, and do not
regress native chats, workspace grouping, or the existing reader limit.

Acceptance: equivalent supported content and actions use the same shared
renderer and composer components with the same visual result. Differences
are limited to connection identity/status and genuinely unsupported
capabilities. Add automated adapter, UI regression and lifecycle tests,
plus real-host visual verification before closing the stage.


### Stage 10E implementation — first shared presentation pass

The external adapter converts validated bridge rows into
`gentle_core::transcript::Item` only for presentation, with separate transport
ownership and stable row IDs. It preserves known text, thoughts, tool
completion/error state and explicit unsupported/truncated content. Remote
images are not loaded; missing tool facts are not invented. The native and
external renderers now share the user-bubble frame, long-message folding,
answer typography, code-copy header, notice cards, thinking header and
tool-step header/summary, and responsive centered conversation width.
External tool bodies remain plain display-only output.

External views reuse the native TranscriptList's virtual list state with
incremental row remeasurement and tail following, replacing 40-row pages.
Snapshot epochs and per-row revisions invalidate stale row measurements;
fold controls identify rows by stable bridge IDs. A disconnected partial
answer remains visible with a warning. Existing bridge row/byte/reader
bounds remain unchanged.

The five native Appearance composer layouts (Card, Bar, Prompt, Pill,
Soft) and the send/stop action styles are shared. The native owner still
supplies RPC-specific model, attachment, usage and modal controls. The
external owner retains its read-only override, draft, pending/uncertain
submission state and turn-checked Stop. It uses the same Appearance setting
and does not spawn or terminate a local backend.

Still pending before calling 10E complete: compile and execute regression
tests, compare native/external screenshots and live streaming; share the
remaining full message rendering orchestration, advanced Markdown/code
preview layout, tool body and grouped-step rendering, live animations,
scroll rail/search and native Prompt status strip. Do not enable local
file/remote path actions, GenUI/modals, model/effort or unsupported
shortcuts simply for appearance parity. The two view owners still exist;
this pass shares substantial presentation primitives, not a fully unified
SessionView/backend abstraction. Tests added cover adapter semantics,
remote image placeholders, row revisions and changed-suffix detection.
No test execution is claimed.


### Stage 10E.5 — shared advanced presentation (implementation pass)

The native and external owners share assistant block ordering and visibility,
answer and bubble layout, code cards and preview folding (copy uses the full
source), copy controls, tool input/diff and output bodies, tool-run headings,
the five composer frames and action styles, and Prompt's edge-to-edge status
strip. External tool calls and persisted results are paired only by unique
protocol ID and matching name; unmatched calls remain visible. Completed
text-only tool runs fold across invisible matched call rows. Failed, unknown,
truncated and unsupported results remain outside runs. Search and navigation
expand collapsed runs as needed. The external virtual list uses native
row weight estimates, message marks and the latest-output button; all list
state access occurs outside virtual row callbacks. The animation overlay uses
native working indicators, live answer petal and composer orbit, with the
live layer drawn outside the cached workspace pane.

Native local-only file/URL loading, diagram execution, GenUI, permissions,
attachments, model/effort selection and slash actions are not inherited by
the external owner. The remote-send toggle and original agent
ownership remain unchanged. No bridge protocol changes or reinstall are
required for these presentation changes.

Regression tests cover tool pairing/summary grouping, search, and headless
GPUI expansion of a grouped external run, in addition to populated virtual
row rendering from the prior fix. Compilation and actual test execution on
the target remain pending. The remaining parity limitations are the native
rail's drag thumb/glide behavior, identical post-stream fade/elapsed timing,
native specialized surfaces, and consolidation of the transport-specific
view owners. External search is row-based and does not highlight individual
matches. The native chat still uses its own RPC lifecycle and the external
chat its own bridge lifecycle. These owners should not be merged by
constructing a local PiProcess for a remote agent. Treat the presentation
work as implemented to the scope above, not as proof of complete visual
parity or a closed validation gate.


### Shared composer layout and unavailable controls

Native and external chats now use the same composer layout and bottom dock
for Card, Bar, Prompt, Pill and Soft. External chat always shows the composer,
even in read-only mode; the text field and send action respect connection and
the local read-only override. Model and effort selectors, attachments, context
and compaction, usage/cost and plan limits occupy native control positions
but are grey, disabled and have no local picker/action handlers. Unknown
metrics are not displayed as zero or substituted from the local machine.
Responsive layout retains the native narrow-pane rules. Remote identity,
reconnect, search and send authorization remain compact additional chrome.
The updated bridge enables control by default; the original terminal can revoke it.
The view owners and remaining specialized native surfaces are not merged
by this change. Compile, clippy and actual GPUI visual testing are pending.


### Default external communication

Desktop's newly opened external chats now start with sending enabled. The
recommended bridge revision is `64af0b1cd29330d5ecb548c1be535937ebedda85`,
which enables control for each newly created UI-enabled runtime. Existing
machines need the updated extension and a fresh runtime to load the code.
The Desktop read-only switch and the original TUI's disable/enable commands
remain available. Both overrides are scoped to their current view/runtime;
new views and new runtimes default to enabled. Saved discovery settings and
SSH authentication are unchanged. This authorizes clients already able to
access the private same-user socket or authenticated Windows pipe; there is
no separate per-client grant. No prompt or Stop is dispatched just by opening
a chat. Host busy/turn guards, request deduplication, local permissions and
uncertain-outcome handling remain in force. Verification requires Desktop
build/tests and updated real-host smoke tests.


### Stage 10 checkpoint — 2026-12-02

The project operator reports the current implementation working on their
Windows PC and explicitly chooses to proceed without the separate stage 10D
multiplatform validation pass. Stage 10E is accepted for continued development
within its documented implementation scope. Stage 10D is deferred, not
passed; no additional test execution, Linux/macOS certification, or full
visual parity is claimed. Existing limitations remain tracked for hardening
before release. Next development stage: 11A, remote model and reasoning effort
selection, through the bridge and existing shared composer controls. Keep
normal regression tests for new changes and the original runtime as the
authority for capabilities and selected values.


## Stage 11 — advanced external capabilities (implementation pass)

Desktop is pinned to bridge revision `ec94aa8be6bada77b83c7e27a3833e3ba1080fe9`.
Update the bridge on each machine and start a fresh runtime. The older bridge
continues to support the stage 9 chat but advanced controls remain disabled.

- 11A: native-styled composer selectors use the original runtime model catalog
  and supported reasoning levels, with capability and idle guards. Selected
  views refresh state during discovery updates (throttled to 15 seconds),
  and after mutations. Current values are host-authoritative, not local
  defaults; the existing private IPC and SSH locator are reused.
- 11B: Actions → New agent (or the workspace New Agent action) opens an
  explicit confirmation. A trusted Unix project with tmux and gentle-shell
  on PATH can launch an independent persistent TUI in that project. The
  new agent appears only when discovery observes its bridge registration.
  The launch receipt contains the tmux session name. No local fallback and
  no Windows launcher yet.
- 11C: Actions includes the available host command names, typed rename and
  compaction, plus a read-only context metric when reported. Generic slash
  commands, third-party permission events and extension modals are not
  forwarded: those still require the original terminal. Never bypass the
  original runtime's approval policy.
- 11D: Actions includes a bounded project browser and UTF-8 preview/editor,
  revision-checked saves of complete files up to 12,000 bytes, and Git
  status, history, diff and explicit stage/unstage of selected files.
  Git requires the workspace to be the repository root. Symlinks, traversal,
  Git metadata and untrusted projects are rejected. Unsaved file drafts
  block file navigation until saved or discarded. No arbitrary Git arguments,
  commit, checkout, push, full native editor integration or new-file creation.
  The optimistic revision guard does not provide a transaction against all
  concurrent changes.

New operations are capability-aware and require a live target; mutations
require idle host admission and remain deduplicated within the original
runtime. No automatic retries. File/Git actions do not invoke desktop-local
filesystem tools. Normal host permissions, explicit remote disable and
transport authentication are unchanged. The user deferred the separate
stage 10D multiplatform validation, but regression and real-host tests for
stage 11 still need execution. This is an initial implementation across
all four sub-stages, not full feature parity or a passed validation gate.


### Stage 11E/G/H/K — workspace integration follow-up

The remote footer no longer displays "text only" or an ambiguous "Read only"
button. Read-only is a toggle in Actions, off by default; a warning is visible
only while read-only is enabled. Attachment controls remain disabled.

11E: Files, Changes and History are routed from the existing workspace
right-side rail to a dock tied to the selected external agent, never the
local tree. It shares native sidebar tabs, file row shell and file icons,
supports directory filtering, bounded remote file preview/edit and revision
checks, Git status/log/diff, branch listing and per-file stage/unstage.
Unsupported new-file, new-folder and commit controls are disabled. The full
native editor, Git graph, per-commit diff and recursive file search still
need a provider abstraction; the current project content remains a distinct
remote renderer inside the native dock.

11G: submit typed slash commands directly in the external composer:
 /model provider/model, /thinking level, /name or /rename title, /compact,
 /files [relative-folder], /git, /git-status, /git-history, /git-diff,
 /git-branches, /session and /help. Unsupported commands remain refused and
 drafts are retained. No arbitrary host command or shell forwarding.

11H: compatible extensions can delegate confirm/select/input dialogs through
the bridge's explicit event contract. Desktop displays only the actual
pending dialog and checks the runtime identity and dialog ID on response.
No automatic approval; denial, cancellation and expiry are distinct.
Ordinary host UI prompts are shown as waiting on the original terminal;
responding to those requires a host-side API or integration in the
permission extension. Do not intercept or bypass local permission policy.

11K: composer chips reuse native popovers for actual session tokens,
cache usage, reported costs and available context metrics. Plan windows
are populated from observed Codex/Anthropic response headers or a cooperating
provider extension; absent, expired or stale values remain unavailable.
These are observed usage estimates, not billing records or live account
polls. Other provider integrations remain pending.

Recommended bridge revision: `ad35a4350d374d4718bb9ee18bb69fd18bcb147c`. Install/update on each machine
and start a fresh agent runtime. Added tests but no full build or real-host
validation has been run in this environment. These are partial implementations
of 11E and 11H, and supported-subset implementations of 11G/K; do not claim
full native parity or unrestricted remote permissions.
