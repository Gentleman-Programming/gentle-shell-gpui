# Local title probe workdir

The app's local title probe runs in a fresh neutral directory instead of the tab's folder, so per-path state left by a previous agent run cannot break it.
Issue #982 (Gentleman-Programming/gentle-shell-gpui), upstream root cause Gentleman-Programming/gentle-shell#3850. Worktree `gs-local-title-probe`, branch `fix/local-title-probe-workdir` from origin/main 17c05573.

## Specs

S1 (issue #982 suggested fix, verbatim): "title_reply spawns in the tab cwd. Run the one-shot in a fresh neutral directory (the probe_workdir pattern proven in #945), keeping backend resolution in the tab cwd, and remove the directory afterwards. Optionally surface probe failures (log or notice) before considering any retry."
S2 (behavior to preserve): the tab takes a short model-written context title in a folder where an agent already ran; a failed or late probe leaves the first-prompt title; no other local title behavior changes.
S3 (user, verbatim): "encara los dos" (the local fix and the upstream report; the report is published as gentle-shell#3850, no code).

## Tasks

T1 — S1, S2 — probe_workdir helper + title_reply neutral cwd + removal + unit test, existing rpc tests preserved — gentle-ai-worker (parent reviewed diff + spot-check 20/20) — commit: 7125d5fe
T2 — S2 — full verification + isolated trial + screenshot + PR — parent — in progress

## Log

L1 (user, verbatim): "encara los dos"
L2: issues published once each with read-back: gentle-shell#3850 (bug, status:needs-review), gpui#982 (bug, /take commented). No duplicates found in either repo. Versions: gentle-pi 5.2.1-main.24f816cb64f8, pi 1.9.0, macOS 27.2.1, gpui main 17c05573.
L3: root cause evidence carried from #945 bisection: solo one-shot OK; same folder renamed OK; emptied folder still fails; concurrency, .atl content, env variants ruled out; failure follows the path. Server-side neutral-dir fix smoke PASS in #945.
L4: T1 worker done (RED E0432 unresolved import → GREEN a_local_title_probe_workdir_is_fresh_each_time; rpc filter 20/20 incl. 3 pre-existing). Parent diff review: minimal, cleanup on every path, backend resolution unchanged. Commit 7125d5fe pushed to fork. Full workspace --locked green (app 1453+3 ignored, server 61+9+97, pi-rpc 177, core 147, 0 failed); clippy --workspace clean; fmt clean (job-45).
L5: isolated GUI trial blocked by host: isolated app instances launch and render, but the virtual-display input path delivers hover only, no clicks/keys (two instances, restarts included). Headless regression proof attempt 1 (bare rpc agent contaminates F): INCONCLUSIVE (old cwd also passed) — the per-path state is written by the desktop/server harness extensions, not a bare rpc agent. Attempt 2 via server stdio spawn (job-47) pending.
L6: regression proof PASS (job-48): recreating an EMPTY folder with the same basename as a previously used project path reproduces the 400 with no agent run in it; a fresh neutral basename passes. The state is keyed by basename (project registration) in a store outside the directory. Upstream #3850 commented with the refinement. PR #985 opened as Draft with full evidence; Ready decision pending user (GUI isolated trial still blocked by host input path).