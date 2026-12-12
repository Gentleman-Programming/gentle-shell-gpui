# Terminal unavailable hint

The disabled Terminal item in the Machines launcher says why it is unavailable and what to do, naming the machine.
Issue #954 (Gentleman-Programming/gentle-shell-gpui). Worktree `gs-terminal-hint`, branch `fix/terminal-unavailable-hint` from `origin/main` fc569000.

## Specs

S1 (approved issue #954 acceptance, verbatim):
- "Connected, hello without terminalSessions, unix os: the detail names the machine and the update action."
- "Connected, windows os: the detail states terminals run on Linux/macOS servers, no update hint."
- "Launcher visibility, the Agent item and the enabled Terminal behavior stay exactly as they are."
- "en.json and es.json change in the same commit (neutral Spanish), check-locales passes."
- "A test pins the detail selection for old-server, windows and enabled."

S2 (user, verbatim, context): "no me permite abrir un terminal ahí, solo agentes. Eso no me gusta nada. Tendría que abrir un terminal local y conectarme por ssh." (The core feature already shipped via #758; the user's blocker was old binaries. This task is the approved polish only.)

## Tasks

T1 — S1 — detail selection in the Machines launcher + new locale keys (en/es) + test pinning old-server/windows/enabled — gentle-ai-worker (parent reviewed diff + spot-check) — commit: pending

## Log

L1 (user, verbatim): "otro tema sobre las máquinas remotas ... no me permite abrir un terminal ahí, solo agentes. Eso no me gusta nada. Tendría que abrir un terminal local y conectarme por ssh. Hace lo mismo que hoy, fijate si hay issue sobre esto, fijate si esta previsto entrarle y si no hay nada en un nuevo worktree nos ponemos a trabajar"
L2: investigation (explorer + spot-check): #707 closed NOT_PLANNED, its work shipped via PR #758 (merged 2026-12-09T10:34Z, merge 64fa9030, Pablo's commits preserved). Launcher Terminal+Agent exists at sidebars/machines.rs:609-660; gated Connected && hello.terminalSessions; disabled detail generic (en.json:2233). Release v0.1.35 predates the merge → user's remote servers (0.1.35) disable Terminal. User's installed app (Dec 9 12:10 build) has the item (binary grep confirmed).
L3: user approved (UI): update remote servers now + polish PR. Issue #954 published once, read-back confirmed, label enhancement. Both remotes (agent-gentle, agent-dev-01, Linux x86_64, systemd user service, no cargo) had working sessions; user chose wait-until-idle auto-update; background wait jobs launched (rustup minimal + shallow clone main + release build + backup + replace + verify).
L4: T1 done by worker (attempt 1 stalled 30 min in foreground bash with zero edits; attempt 2 blocked correctly on surface boundary: machine.os private; parent approved shape-2 accessor and widened surfaces; attempt 3 completed). RED observed in two stages (missing-key panic, then detail-not-drawn assertions); GREEN 3/3 (the_launcher_terminal_detail_on_an_old_server_names_the_update / _on_a_windows_server_notes_the_platform / _on_a_fresh_server_keeps_its_home), each also asserts no other detail drawn; 2 pre-existing launcher tests preserved; machines filter 89/89; clippy -p gentle-shell-gpui clean (#[allow(too_many_arguments)] per repo convention); check-locales 3934 keys pass; fmt clean. Diff +153/-15 across 4 files: os() accessor (+6, sole remote/machines.rs change), Listed tuple + windows param + three-way terminal_detail + item() detail as resolved String with h_flex().w_full().debug_selector wrapper (layout-inert, matches file's debug_selector convention), en/es keys. terminal_unavailable kept (3 other call sites). Risk: none. Parent spot-check pending.