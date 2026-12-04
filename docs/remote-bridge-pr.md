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

## Bilingual interface — required before ready for review

Upstream main at `559ca884657be147e48ec3e7e0c3ce9b86f04936` includes the EN/ES interface localization and CI guard. Reconcile with this main revision (not the earlier 5597a78 candidate) before finalizing the remote UI. Keep the existing locale setting, fallback and live window refresh. Do not add a second localization mechanism or grow the hardcoded-text allowlist to hide new remote strings.

- [ ] Add paired dotted keys to `crates/core/locales/en.json` and `es.json`, reusing existing keys where meaning is identical.
- [ ] Translate the Machines navigation title/description, bilingual search keywords, configuration forms, SSH/authentication, connection/session state, bridge install/update review, status and diagnostics.
- [ ] Translate external chat/composer, model and effort pickers, usage/context/plan limits, Agents, Engram, Profiles, Providers, project panels, file/Git actions and session management, including form steps, selection controls, placeholders, empty/loading/read-only/error states, tooltips and confirmations.
- [ ] Translate Desktop-authored notices and formatted errors at the presentation boundary. Prefer stable error codes with parameters for bridge-generated messages; preserve raw host/CLI diagnostics as optional details. Do not translate protocol values, command names, filesystem paths, user/agent messages, model IDs or extension-provided question text.
- [ ] Reuse localized native widgets for local/external parity. Refresh cached input placeholders, menus and notices when InterfaceLanguage changes; keep selection, drafts and connection intact.
- [ ] Check locale parity, literals, Rust compile and both languages in actual Windows/Omarchy sessions, including switching language while connected.

Audit of head `421863f`: a limited regex scan of direct label/tooltip/child/placeholder/title/description string arguments found 27 distinct English-like strings in external_discovery/view.rs and 56 in external_discovery/agent_tab.rs; neither file calls language::text. This count is a lower-bound screening inventory, not an execution of the full upstream linter. Other files contain errors, formatted notices and conditional labels that also need review.

Validation commands after reconciliation:
```sh
node scripts/check-locales.mjs
node --test scripts/check-locales.test.mjs
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Status: bilingual audit complete; source translation and latest-main reconciliation not yet complete. Keep the PR in draft.
