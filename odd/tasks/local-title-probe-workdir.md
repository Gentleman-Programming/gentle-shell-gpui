# Local title probe workdir

The app's local title probe runs in a fresh neutral directory instead of the tab's folder, so per-path state left by a previous agent run cannot break it.
Issue #982 (Gentleman-Programming/gentle-shell-gpui), upstream root cause Gentleman-Programming/gentle-shell#3850. Worktree `gs-local-title-probe`, branch `fix/local-title-probe-workdir` from origin/main 17c05573.

## Specs

S1 (issue #982 suggested fix, verbatim): "title_reply spawns in the tab cwd. Run the one-shot in a fresh neutral directory (the probe_workdir pattern proven in #945), keeping backend resolution in the tab cwd, and remove the directory afterwards. Optionally surface probe failures (log or notice) before considering any retry."
S2 (behavior to preserve): the tab takes a short model-written context title in a folder where an agent already ran; a failed or late probe leaves the first-prompt title; no other local title behavior changes.
S3 (user, verbatim): "encara los dos" (the local fix and the upstream report; the report is published as gentle-shell#3850, no code).

## Tasks

T1 — S1, S2 — probe_workdir helper + title_reply neutral cwd + removal + unit test, existing rpc tests preserved — gentle-ai-worker — commit: pending
T2 — S2 — full verification + isolated GUI trial (folder with a prior agent run renames correctly) + screenshot + PR — parent — commit: pending

## Log

L1 (user, verbatim): "encara los dos"
L2: issues published once each with read-back: gentle-shell#3850 (bug, status:needs-review), gpui#982 (bug, /take commented). No duplicates found in either repo. Versions: gentle-pi 5.2.1-main.24f816cb64f8, pi 1.9.0, macOS 27.2.1, gpui main 17c05573.
L3: root cause evidence carried from #945 bisection: solo one-shot OK; same folder renamed OK; emptied folder still fails; concurrency, .atl content, env variants ruled out; failure follows the path. Server-side neutral-dir fix smoke PASS in #945.