# Bidirectional control (stage 5)

External control is enabled by default when a UI-enabled runtime loads the bridge, including after a session switch or reload. In the original TUI, run /gentle-session-bridge disable to revoke new requests for the current runtime or /gentle-session-bridge enable to restore control. Disabling does not cancel an already dispatched turn. All clients with access to the private same-user socket or authenticated Windows pipe can control an enabled runtime. There is no per-client permission grant yet. Never expose the transport beyond the trusted user boundary. Loading the extension with this default authorizes those clients; ordinary host approvals remain in effect.

After hello:
- send_prompt {id,text} -> control_result {id,action:"send_prompt",ok,code}
- abort {id} -> control_result {id,action:"abort",ok,code}

Codes: dispatched, abort_requested, busy, idle, disabled, invalid_prompt, id_conflict, receipt_limit, host_error, dispatch_uncertain. dispatched means handed to pi.sendUserMessage, not proof of input acceptance, message persistence, or model completion. Host events remain authoritative. abort_requested means ctx.abort was invoked, not that all tools stopped. No direct history edits, no external queue, no direct tool execution, no approval bypass. Text only, 16 KiB max, reject leading slash/bang and NUL. Slash commands, images and modal input are deferred.

External prompt admission checks ctx.isIdle(), ctx.hasPendingMessages(), agent lifecycle and a synchronous dispatch reservation. While busy, send requests are rejected, not queued. Local TUI input is not intercepted or locked; Pi decides races with local input. If Pi never emits an agent lifecycle event after a dispatch (including an input hook interception or a host error), new external prompts remain blocked. After 30 seconds a local operator may inspect the TUI and use /gentle-session-bridge reset-control if the host is idle and has no pending messages. This is intentionally fail-closed rather than automatically retrying an uncertain prompt.

Receipts are scoped to the runtime and retained for 10 minutes (max 2048 IDs; reject new IDs when full). Same ID and same action/payload returns the cached result without another host call; different action/payload returns id_conflict. Busy and disabled results are cached too; use a new ID for a deliberate new attempt. No persistence or exactly-once guarantee across expiry, host failure or restart. Never retry an uncertain action with a new ID without checking the transcript. An abort acts on the current run, not a historical run; never retry it after the receipt window.

## CLI

```sh
npm run --silent bridge -- send INSTANCE_ID "hello"
npm run --silent bridge -- send INSTANCE_ID "hello" --id request-123
npm run --silent bridge -- abort INSTANCE_ID
npm run --silent bridge -- chat INSTANCE_ID
```

Chat displays completed user/assistant messages from authoritative history and live message.end events, agent and tool status; watch remains available for token-level JSON streaming. Chat /abort requests cancellation and /quit disconnects only the client. On history.reset chat prints a replacement transcript. No local echo is added as a second stored message.

## Linux validation

1. Start a disposable Gentle Shell TUI with the extension, list the instance, and verify a deliberate prompt succeeds without an enable command.
2. Use chat plus a separate watch client. Send a prompt from the TUI, then from chat. Verify both appear once in the original TUI and the same history, not merely in the bridge.
3. Send two different prompts concurrently from external terminals while the agent is busy. Expect one admission at most, with busy for the other. Retry an identical request ID; verify a single user message. Use a new ID for a new deliberate prompt.
4. Start a long response and request abort from the CLI. Verify actual TUI stops and subsequent prompts work. Disconnect a client while the agent runs; verify the TUI continues.
5. Disable control and verify new requests fail. Switch conversation or restart; the new runtime must default to enabled. Check real Gentle Shell input hooks and local tool approvals are still honored. Record any TUI rendering discrepancy before stage 6.

Host API references: https://docs.pi.dev/latest/extensions (sendUserMessage, ExtensionContext). Exact Gentle Shell behavior must be tested in a real host; this is not a guarantee of custom modal integration.
