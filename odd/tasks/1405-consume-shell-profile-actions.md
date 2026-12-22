# #1405: consume the Shell's profile actions instead of reimplementing them

Two chained PRs on `main`. PR 1: the Shell's actions (T1–T3). PR 2: screen state (T4–T5).
The Shell side is Gentleman-Programming/gentle-shell#3985 (merged): `apply_profile` with `draft`, and `save_profile`.

## Specs

S1. "Use, Make default and Save go through `apply_profile` with a `draft` and the new `save_profile`, and show the Shell's confirmations as they arrive (as the screen already does today)."

S2. "A stale refusal maps to the existing conflict notice and keeps the draft."

S3. "Screen state stays in gpui: one draft per profile kept while the screen is open, no prompt on switch, and a Revert button while there are unsaved changes."

S4. "Without the capability (older Shells, direct-file mode) nothing changes."

Terminal behavior the screen must match (from the issue):

- "Use in this session with unsaved edits | Binds a private snapshot, writes nothing shared"
- "Make default with unsaved edits | Asks: Save and make default, Make the saved version default, Cancel"
- "Save of the current default | Saves, then offers to refresh global routing"
- "Switch profile with unsaved edits | Draft stays on its profile, no prompt"
- "Revert | `r` drops the shown profile's draft"

Capability rule (gentle-shell `docs/desktop-rpc.md`): "A Shell that lists `save_profile` in `methods` also accepts `draft`; older Shells and the current `set_config` + `apply_profile` path are untouched."

## Tasks

| ID | Spec | Route | Commit | PR |
| --- | --- | --- | --- | --- |
| T1 | S1, S4 | `crates/pi-rpc/src/desktop_rpc.rs`: `save_profile` method, `draft`/`base`/`save` params, `stale` outcome, capability from `methods` | `5e1e73bf` (with T2, T3: one commit, the workspace compiles only as a unit) | 1 |
| T2 | S1, S4 | `crates/app/src/features/profiles/`: Use, Make default and Save through the Shell when capable | `5e1e73bf` | 1 |
| T3 | S2, S4 | `stale` maps to the existing conflict notice and keeps the draft; locales | `5e1e73bf` | 1 |
| T3b | S1, S2 | Review fixes: adopt a save fully or not at all (read-back failure vs absent profile); refresh `base` from the definition read back; screen-level tests for save answers (not written: no GPUI harness; covered by the isolated test) | `e1d1933f` | 1 |
| T4 | S3 | `crates/app/src/features/profiles/draft.rs`: one draft per profile, no prompt on switch | `feat(profiles): keep one draft per profile` | 2 |
| T5 | S3 | Revert button while there are unsaved changes; locales | `feat(profiles): revert the shown profile's draft` | 2 |

Risk: item 3 (T1 changes the `apply_profile` params the app already sends; unrequested behavior is the request without a draft).

## Log

- L1. User request: "revisa si el 1405" and then "dos pr's encadenados si." Issue #1405 opened by barbatdev; no PR or branch existed. The Shell side (#3985) was merged on 2026-12-19.
- L2. PR 1 committed as 5e1e73bf (one commit: pi-rpc alone does not compile the workspace). Independent verifier: S1, S2, S4 met, no blockers. `cargo test` needs `TMPDIR=/tmp` in this harness (long socket paths); three server tests are flaky on main too.
- L3. User: "corrije antes" (fix the review advisories before pushing). T3b in e1d1933f: adopt fully or keep edits; refresh base from the adopted definition. Not done: screen-level tests for save answers (no GPUI harness in profiles/tests.rs).
- L4. Isolated test on macOS against gentle-shell `main` (#3985): Make default with an unsaved edit shows the three choices (capture in docs/images/profiles-make-default-draft.png); Use in this session and Save on the default behave as specified; Shell 5.4.0 without `save_profile` behaves as before.
