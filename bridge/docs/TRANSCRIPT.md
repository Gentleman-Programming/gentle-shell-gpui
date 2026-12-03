# Read-only transcript (stage 4)

Pi is the source of truth. The extension initializes from sessionManager.getBranch(), observes message_start/update/end and tool_execution_start/update/end, and reconciles the selected persisted branch at agent_end, session_tree and session_compact. No second agent or writes to Pi history. Only message entries of the branch are projected (not custom renderers, UI widgets or all non-message session entries). Active tools appear in snapshots; completed tool results are represented by persisted messages and live tool events.

## Wire protocol v1

After hello, requests carry a unique ASCII id (same rules as ping).
- snapshot -> snapshot_ok {id,seq,count,status}; freezes the current rows and cursor together, replacing any previous snapshot/subscription.
- history_item {id,index} -> history_item_ok {id,index,row}; fetch each zero-based row from that snapshot.
- subscribe {id,after} -> subscribed {id,after}, followed by retained events with seq > after and live events. If the cursor is invalid, too old or replay exceeds 128 KiB, returns resync_required {id}. Fetch a new snapshot, replacing prior client state.
- event {instanceId,seq,kind,data}; seq starts at 1 and is monotonic per instance. Message data is an upsert row {kind:"message",id,phase,message}; every update replaces the same row rather than appending a new message. Tool data has kind:"tool", id (toolCallId), phase and event. Agent events carry status. history.reset invalidates the transcript; obtain a new snapshot. Runtime IDs are valid for the lifetime of one instance, not across restarts.

The client validates sequence and instance identity. Up to 256 events / 4 MiB are retained, with a replay transmission limit of 128 KiB. Slow clients are disconnected by bounded IPC buffers. Normal JSON frame limit is 64 KiB. Payloads above 40 KiB (for example images or very large tool results) use an explicitly truncated preview; this is not a lossless export. No persisted conversation data is copied into registry files.

CLI:
```sh
npm run --silent bridge -- history INSTANCE_ID
npm run --silent bridge -- watch INSTANCE_ID
npm run --silent bridge -- watch INSTANCE_ID --after LAST_CONSUMED_SEQ
```
watch outputs a snapshot then NDJSON events, not a rendered chat. Resume uses the same instance and last applied sequence; if replay is unavailable it prints a replacement snapshot. A history.reset causes watch to reconnect to the same runtime and print a replacement snapshot automatically. Reconnection after ordinary network/process loss is deferred; restart watch with --after to resume. Do not use raw event output as a second conversation. Stage 5 adds independent opt-in prompt/abort operations; see [control](CONTROL.md).

Test with a real TUI: send a prompt before connecting, verify history; open two watch clients, send another prompt that uses a tool, compare event IDs/order; disconnect one, record its last sequence, reconnect with --after while the same session is running. Test a new/resumed conversation and branch navigation. Large payload previews and extension-specific UI are known limitations.
