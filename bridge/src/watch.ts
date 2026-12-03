import { setTimeout as delay } from "node:timers/promises";
import type { IpcClient } from "./ipc-client.ts";
import type { BridgeEvent, Snapshot } from "./transcript.ts";

export type Connector = (id: string) => Promise<IpcClient>;
export interface WatchSink {
  snapshot(snapshot: Snapshot): Promise<void>;
  event(event: BridgeEvent): void;
  retry?(error: unknown, attempt: number): void;
  heartbeat?(): void;
}
export interface WatchOptions { retries?: number; delayMs?: number; signal?: AbortSignal; snapshotLimits?: { maxRows: number; maxBytes: number } }

/** Reconnect only to the same runtime; never retry control operations. */
export async function watchSession(connect: Connector, id: string, after: number | undefined, sink: WatchSink, options: WatchOptions = {}): Promise<void> {
  let cursor = after;
  let failures = 0;
  const maxRetries = options.retries ?? 0;
  while (!options.signal?.aborted) {
    let client: IpcClient | undefined;
    let reset = false;
    let sinkError: unknown;
    let failure: unknown = new Error("Connection closed");
    let failed = false;
    let startedAt = 0;
    const cancel = (): void => client?.close();
    try {
      client = await connect(id);
      if (options.signal?.aborted) return;
      options.signal?.addEventListener("abort", cancel, { once: true });
      const active = client;
      const closed = new Promise<void>(resolve => active.onClose(resolve));
      const load = async (): Promise<number> => {
        const snapshot = await active.history(options.snapshotLimits);
        try { await sink.snapshot(snapshot); }
        catch (error) { sinkError = error; throw error; }
        cursor = snapshot.seq;
        return snapshot.seq;
      };
      if (cursor === undefined) cursor = await load();
      const handler = (event: BridgeEvent): void => {
        if (reset || sinkError !== undefined) return;
        try { sink.event(event); cursor = event.seq; }
        catch (error) { sinkError = error; active.close(); return; }
        if (event.kind === "history.reset") { reset = true; cursor = undefined; active.close(); }
      };
      let subscribed = await active.subscribe(cursor, handler);
      if (!subscribed) subscribed = await active.subscribe(await load(), handler);
      if (!subscribed) throw new Error("Events changed too quickly; resync required");
      startedAt = Date.now();
      if (sink.heartbeat) {
        const heartbeatStop = new AbortController();
        const heartbeat = async (): Promise<void> => {
          while (!heartbeatStop.signal.aborted) {
            await delay(5000, undefined, { signal: heartbeatStop.signal });
            await active.ping();
            if (!heartbeatStop.signal.aborted) sink.heartbeat?.();
          }
        };
        try { await Promise.race([closed, heartbeat()]); }
        finally { heartbeatStop.abort(); }
      } else await closed;
    } catch (error) { failed = true; failure = error; }
    finally { options.signal?.removeEventListener("abort", cancel); client?.close(); }
    if (sinkError !== undefined) throw sinkError;
    if (options.signal?.aborted) return;
    if (reset) continue;
    if (maxRetries === 0) { if (failed) throw failure; return; }
    // Short-lived connections must not reset the retry budget forever.
    if (startedAt && Date.now() - startedAt >= 30000) failures = 0;
    if (++failures > maxRetries) throw failure;
    sink.retry?.(failure, failures);
    try { await delay(Math.min((options.delayMs ?? 500) * 2 ** (failures - 1), 8000), undefined, { signal: options.signal }); }
    catch (error) { if (options.signal?.aborted) return; throw error; }
  }
}
