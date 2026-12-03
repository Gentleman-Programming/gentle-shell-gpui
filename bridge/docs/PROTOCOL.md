# Protocol v1 (design draft)

Stage 4 adds snapshot, history_item and subscribe to the stage 3 hello/hello_ok and ping/pong protocol. See [transcript](TRANSCRIPT.md). See [IPC](IPC.md) for exact frames and errors.

Example: `{"type":"hello","version":1}`

Implemented wire framing: UTF-8 newline-delimited JSON, bounded frame size, strict validation, explicit error responses and correlation IDs. Version mismatches must fail closed before disclosure of any session content.

Stage 2 implements local list discovery through the registry (not a wire request). Implemented read-only operations: snapshot, history_item, subscribe. Stage 5 adds write operations send_prompt and abort; see [control](CONTROL.md). Requests carry unique IDs; mutation retries must be idempotent within a documented window. All state changes come from the runtime.

Planned events: message start/update/end, tool execution start/update/end, agent start/end, session state changes. Each event carries a runtime instance ID and monotonic sequence. Initial snapshot and event cursor must be obtained atomically; reconnect replays retained events or returns a new snapshot when a gap cannot be recovered.

Hello, ping, snapshot, history_item, subscribe, send_prompt and abort are implemented on the wire. Discovery is a separate local metadata interface. Future operation names and payloads remain provisional.
