# PR 970: re-land the theme single-sourcing on main

PR #970 (`feat/pwa-theme-followups`) is 727 commits behind `main`; #1559 rewrote
`crates/server/src/theme.rs` (scenes, presets, `of_app`) and `crates/core/src/theme.rs`
(`hex_colors`, six example themes) after it branched. This re-lands what still adds value.

## Specs
S1 (Mayloparra24, PR 970) "Select a known theme in a temporary app data directory and check that the endpoint returns its expected name and colors. The current test could pass even if the server always returned Gentleman-Cute."
S2 (Mayloparra24, PR 970) "Check that the server is listening before treating it as ready. `web-prefix` is written before the port is bound, so a port collision could cause the test to fail without using the retries you added."
S3 (Mayloparra24, PR 970) "When updating the stack, please preserve the new Gentle Panda themes and the test isolation introduced on `main`."
S4 (user) "Re-aterrizar 970 sobre main": retarget PR 970 to `main`, keeping `gentle_core::data_dir`, `parse_colors`/`by_name`/`css_roles`/`standard_catalog`, the gentle-pi root heal, the HTTP theme test, and merging `main`; drop what `main` already has.

## Tasks
T1 S4 core `data_dir` module; app's `data_dir::app` delegates, test isolation kept. commit
T2 S3,S4 core theme: `parse_colors`, `by_name`, `css_roles`, `example_colors`, `standard_catalog`; app and server use them. commit
T3 S4 server: gentle-pi root failure retries after a cooldown. commit
T4 S1,S2 `crates/server/tests/theme.rs`: known theme, listen check, GET-only. commit
T5 S4 fmt/clippy/test, push, retarget PR, reply. commit

## Log
L1 user: "Revisa los comments a nuestros issues/pr's" (PRs 966, 968, 970) then "si" to fixing 970, then chose "Re-aterrizar 970 sobre main".
L2 968 is closed; its commits are in main through #1559. `.ask .cmd` on main still uses `var(--warning)` (contrast point not addressed); `docs/remote.md` on main now describes the stored own theme ("also shows offline") but still says "a phone that can't reach the endpoint keeps its built-in palette".
