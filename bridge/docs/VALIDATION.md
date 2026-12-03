# Local and remote validation

CI is intentionally disabled. Use Node.js 24+ and npm on Linux, Windows or macOS. Linux-specific tests are explicitly skipped on Windows and macOS; portable host, client and protocol tests still run. Local --live is available for experimental native hosts on Windows and macOS; real validation on these platforms is pending. Run from the checkout:

```sh
npm run validate -- --install  # first use or dependency changes
npm run validate               # normal regression run
npm run validate -- --audit    # additionally report vulnerabilities; no automatic fixes
```

The runner stops on the first failure, returns a nonzero exit code, and reports passing steps. It runs TypeScript typechecking (including scripts), all tests/*.test.ts files, and npm pack --dry-run. Existing automated tests cover lifecycle, discovery, stale PID/socket cleanup and SIGSTOP/SIGCONT suspend/resume (using a disposable child process), IPC, framing, concurrent clients, transcript, replay, compaction, prompt admission, duplicate IDs, abort and permission revocation using test fixtures. No real model request is made by the default suite.

## Real host smoke test

In another terminal start a fresh disposable TUI:
```sh
gentle-shell -e ./src/index.ts
```
Keep the session idle; do not enter other commands while the smoke test runs. Then:
```sh
npm run validate -- --live
# or select explicitly when several sessions are open:
npm run validate -- --live INSTANCE_ID
```
The script selects automatically only when exactly one non-suspended Unix session exists. Suspended sessions remain listed, are explicitly skipped and are never killed, resumed or deleted by the runner. Multiple non-suspended sessions still require an instance ID; choosing a suspended ID returns an explicit error. It checks real discovery, two concurrent clients, equal idle snapshots, unique row IDs, subscriptions, disconnect/reconnect and that the host remains registered. It prints no conversation content.

To additionally test a real prompt, use a disposable TUI with control enabled (the default), obtain its instanceId from npm run --silent sessions, and run:
```sh
npm run validate -- --live INSTANCE_ID --prompt
```
This sends one unique Unicode prompt to the selected agent, retries with the same ID (not a second model request), checks conflict rejection, compares live events and verifies the exact Unicode user message appears once in authoritative history, checks the expected assistant reply in events and history, and verifies replay on reconnect. This consumes model usage and changes the conversation; use a disposable session. The script waits up to 120 seconds for completion, never automatically resends on failure and never aborts or kills the real TUI. Disable external control in the TUI afterward if no longer needed.

Real TUI rendering, local TUI-to-client input, approval/modals, real busy/abort behavior and custom Gentle Shell hooks still need manual verification; mocked checks are not proof of those host behaviors. See CONTROL.md and TRANSCRIPT.md. Keep adding automated regression coverage to tests/*.test.ts in later stages. The runner does not install unless requested, update dependencies automatically, push changes, or enable CI.

## SSH smoke test

From Linux, Windows PowerShell or macOS Terminal, run `npm run validate -- --ssh HOST /absolute/remote/path/src/cli.ts --live` to run the cumulative tests plus real remote discovery, history and concurrent connections. For a disposable opted-in remote TUI, add an explicit ID after --live and --prompt. SSH tests in the default suite exercise a real stdio child relay and reconnect using a local transport substitute, not an actual SSH network connection. See [SSH](SSH.md).
