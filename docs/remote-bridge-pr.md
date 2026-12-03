# Remote session bridge — consolidated pull request

## Summary
Consolidates the remote-session development in a single feature branch: machine discovery, SSH authentication, native external agents, live transcript and control, remote project tools, model/effort/usage/profile/provider/agent/Engram integration, cooperative dialogs and forms, session history/resume/fork/tree/new/close/export.

The original runtime owns prompts, approvals and session changes. Local RPC remains supported.

## Bundled extension
All 83 files from the bridge repository at `0b3adf17f60e38d40832c4d203ae5d24afedf793` are imported under `bridge/` with matching Git blob hashes. The Desktop embeds runtime sources, sends a fixed payload over stdin to local/SSH installers, stages a verified managed installation, and preserves backups. No separate repository clone or npm install is required for the default path. Advanced pinned Git source remains optional. The existing runtime is not restarted; start a new agent after installation.

## Validation and limitations
- [x] Cumulative branch and standalone bridge sources integrated.
- [x] Imported blob hashes compared.
- [ ] Reconcile with latest upstream main (115 commits behind at review time; 36 paths changed on both sides).
- [ ] Run Rust fmt, Clippy, workspace tests and builds.
- [ ] Run Node 24+ bridge typecheck, tests and build.
- [ ] Verify bundled installation and managed upgrade locally and over SSH on Windows/Linux/macOS.
- [ ] Validate session lifecycle, replacement-tab navigation, native visual parity and Windows launcher.

The stage-11 owner adapter patch is included, not applied automatically. Arbitrary non-cooperative UI remains terminal-only. The default bundled installer requires a recognized agent layout; legacy/custom installations must be migrated manually unless verified as a supported managed Windows checkout. No merge is requested. Open as a draft.

Base: Gentleman-Programming/gentle-shell-gpui:main
Head: javijec/gentle-shell-gpui:feat/remote-session-bridge

The Unix installer and probe were syntax-checked and tested in four isolated temporary-directory fixtures (fresh install, clean managed update and backup, dirty-file refusal, invalid payload/custom registration/ambiguous layout refusal). The test harness simulates the Node 24 version check; this is not a live Gentle Shell or SSH smoke test. Run `node --test crates/app/src/features/external_discovery/bundled_bridge_install.test.cjs` on Unix.
