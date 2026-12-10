# Remote session titles

The server asks a context-based title on its own machine, like the app does locally; open remote tabs follow renames.
Issue #941 (Gentleman-Programming/gentle-shell-gpui). Worktree `gs-remote-titles`, branch `feat/remote-session-titles` from `origin/main` 3f354658.

## Specs

S1 (user, verbatim): "solo funciona con los agentes de mi maquina local. En los de mis maquinas remotas eso no corre, siguen con el nombre base del proyecto/repo que estoy abriendo. Puedo renombrarlos manualmente pero ... no es la idea."

S2 (user, verbatim): "platforms: macos? por? si esto es para todos. De hecho mis maquinas remotas son linux"

S3 (approved issue #941 acceptance, verbatim):
- "A remote session with no name gets a short context-based title after its first prompt, in the Machines list, on the phone and in an open tab."
- "A name the agent or the user already set always wins. The probe never overwrites it."
- "An open remote tab follows the rename without reopening. Today SessionRef.title is a snapshot from open time (crates/app/src/features/remote/machines.rs:1897)."
- "A failed or timed-out probe leaves the current title untouched."

S4 (user, verbatim): "abri el issue primero, (antes mostrámelo), usando la skill para esto y mi perfil de voz de second-brain. Después si ponete a laburar"

## Tasks

T1 — S1, S3 — server-side context title ask: gentle-core dep on crates/server, probe on first user message_end while unnamed, parse, rename + announce, never overwrite an existing name, failure/timeout leaves title — inline — commit: 7b601481
T2 — S3 — open remote tab follows renames without reopening (SessionRef.title refresh) — gentle-ai-worker (parent reviewed diff + spot-check) — commit: 07b220fc
T3 — S2, S3 — docs + full verification (fmt, clippy -D warnings, cargo test, locale check) + RDD review close — inline — commit: 6ae4a873 (docs) + closing commit (this doc)

## Log

L1 (user, verbatim): "El otro día trabajamos en el renombrado de los agentes en base al contexto. No recuerdo si llegamos a hacer un pr por eso o no ... pero veo que esta andando. Ahora ... solo funciona con los agentes de mi maquina local. En los de mis maquinas remotas eso no corre, siguen con el nombre base del proyecto/repo que estoy abriendo. Puedo renombrarlos manualmente pero ... no es la idea. Te pido: 1. crea un worktree para esto 2. investigar el tema 3. verificar/validar si el PR que dejó este feature se puede extender para que cubra los casos de maquinas remotas."
L2 (user, verbatim): "abri el issue primero, (antes mostrámelo), usando la skill para esto y mi perfil de voz de second-brain. Después si ponete a laburar"
L3 (user, verbatim): "platforms: macos? por? si esto es para todos. De hecho mis maquinas remotas son linux"
L4: investigation (explorer + parent spot-check at 3f354658): local ask_title guard `|| self.remote.is_some()` at crates/app/src/features/session/rpc.rs:1379; title_reply spawns locally (rpc.rs:1686); server never asks a model (zero session_title/--print matches in crates/server), passive session_info_changed rename at host.rs:2693 and first-prompt fallback at host.rs:2698; crates/server has no gentle-core dependency; open remote tab title is an open-time SessionRef snapshot (machines.rs:1897, mod.rs:731). #852 merged (ea748755, Alan); #775 draft titling commit superseded by #852, its folder grouping is separate.
L5: issue #941 published once, read-back confirmed, label enhancement. Platforms: Windows, macOS, Linux (user correction L3; his remote machines run Linux). Publication approved by user via UI choice.
L6: T1 done test-first. RED: cargo check -p gentle-shell-server --tests failed (title_ask_text/probed_title absent, 10 errors). GREEN: host::tests::a_probed_title_never_replaces_a_name, a_title_is_asked_about_a_prompt_not_a_command, the_first_prompt_line_titles_an_unnamed_session ok; full server suite 97 passed 0 failed; fmt -p gentle-shell-server and clippy -p gentle-shell-server --all-targets --locked -D warnings clean. Commit 7b601481 (3 files, +131/-8; Cargo.lock carries the gentle-core path dep). Risk: none (workspace-internal dep, wire contract unchanged, prompt fallback behavior pinned by test). T2 delegated to gentle-ai-worker (task mxhji9jz-2-xz40) at context backstop; surfaces crates/app/src/features/{remote,session}/**.
L7: T2 done by worker, parent reviewed the full diff and spot-checked GREEN (remote_tabs 15/15 incl. an_open_remote_tab_follows_renames_without_reopening). Worker evidence: RED timeout at remote_tabs.rs:90 before fix; view_tests 188/188 incl. PRESERVE a_local_tabs_title_is_its_name_else_its_folder; features::remote::tests 41/41; fmt + clippy -p gentle-shell-gpui clean. Design: route() "sessions" arm forwards each follower's listed title as internal LISTED_TITLE event; title() remote arm prefers session_name over the refreshed SessionRef.title. Commit 07b220fc (6 files, +86/-2). Risk: none per worker; parent concurs (internal event, no wire change, local behavior pinned).
L8: docs commit 6ae4a873 (remote.md Titles bullet, features.md remote titling sentence, this doc). RDD assess over committed range origin/main..HEAD (3f354658 base, 12 paths, 264 lines): risk medium (executable_change Cargo.lock), reviewDue false (under_budget), plan writerSelfVerification true / independentVerifier false. No native review due; full workspace verification (locales, fmt, clippy, test) running as job-2.
L9: job-2 locales OK (3919 keys en/es in step, no new literals), fmt OK, clippy --workspace OK, but cargo test --workspace failed E0624: web.rs:921 calls wire::BotSpec::parse reported private at relay.rs:665. Diagnosis: line 665 matches the MAIN clone (d532c2b4, private fn parse), while this worktree (3f354658) has pub fn parse at 667; the shared CARGO_TARGET_DIR served a stale pi-rpc artifact from the main clone's older commit. Not a source defect of this branch. Fix: cargo clean -p pi-rpc -p gentle-shell-server + rebuild (job-4). CONFIRMED: job-4 BUILD_OK, full suite green.
L10: close. Full workspace verification green (job-4): locales in step, cargo fmt --all --check clean, clippy --workspace --all-targets --locked -D warnings clean, cargo test --workspace 0 failed (app 1447 + 3 ignored plus individual gpui tests, pi-rpc 177, gentle-core 147, server bin 64 + local 9 + e2e 97, remainder small suites). RDD assess: medium tier, reviewDue false, writerSelfVerification satisfied; no native review due. Differential-check judgment: shared helpers touched (prompt_title, title()) have their previous behavior pinned by tests (the_first_prompt_line_titles_an_unnamed_session, a_local_tabs_title_is_its_name_else_its_folder) and the full suite; no CLI command changes beyond the requested feature, so no scratch-copy differential run. Risk: none per rubric (native tier medium from Cargo.lock). Additions: none. Pending user decision: push to fork + PR (Closes #941, Code Owner review for Cargo.*); remote machines need an updated gentle-shell-server binary to get the feature.