/** Versioned, read-only desktop transcript stream. Stdin EOF detaches. */
import { IpcClient } from "./ipc-client.ts";
import { SessionRegistry } from "./registry.ts";
import { watchSession } from "./watch.ts";
import type { BridgeEvent, Snapshot } from "./transcript.ts";

export const DESKTOP_MAX_ROWS = 4096;
export const DESKTOP_MAX_BYTES = 32 * 1024 * 1024;
const MAX_LINE_BYTES = 64 * 1024;
const MAX_QUEUE = 1024 * 1024;

type Frame = Record<string, unknown>;

export function desktopFrame(instanceId: string, frame: Frame): string {
  const line = JSON.stringify({ ...frame, version: 1, instanceId }) + "\n";
  if (Buffer.byteLength(line) > MAX_LINE_BYTES) throw new Error("Oversized desktop transcript frame");
  return line;
}

export async function writeSnapshot(
  instanceId: string, snapshot: Snapshot, write: (line: string) => Promise<void>,
): Promise<void> {
  if (snapshot.rows.length > DESKTOP_MAX_ROWS) throw new Error("Desktop history exceeds row limit");
  let bytes = 0;
  for (const row of snapshot.rows) {
    bytes += Buffer.byteLength(JSON.stringify(row));
    if (bytes > DESKTOP_MAX_BYTES) throw new Error("Desktop history exceeds byte limit");
  }
  await write(desktopFrame(instanceId, { type: "snapshot_begin", seq: snapshot.seq, status: snapshot.status, count: snapshot.rows.length, ...(snapshot.turn !== undefined ? { turn: snapshot.turn } : {}) }));
  for (const [index, row] of snapshot.rows.entries()) {
    await write(desktopFrame(instanceId, { type: "snapshot_row", index, row }));
  }
  await write(desktopFrame(instanceId, { type: "snapshot_end", seq: snapshot.seq }));
}

export function eventFrame(instanceId: string, event: BridgeEvent): string {
  if (event.instanceId !== instanceId) throw new Error("Wrong desktop event instance");
  return desktopFrame(instanceId, { type: "event", seq: event.seq, kind: event.kind, data: event.data });
}

export async function desktopWatch(instanceId: string, live = false): Promise<void> {
  const registry = new SessionRegistry(process.env.GENTLE_BRIDGE_DESKTOP_REGISTRY);
  const record = registry.list().find(row => row.instanceId === instanceId && row.transport);
  if (!record || record.processState !== "running") throw new Error("No running watchable session");

  const abort = new AbortController();
  const stop = (): void => abort.abort();
  const input = process.stdin;
  const output = process.stdout;
  let outputError: Error | undefined;
  const fail = (error: Error): void => { outputError = error; stop(); };

  input.once("data", stop);
  input.once("end", stop);
  input.once("error", stop);
  output.on("error", fail);
  input.resume();
  if (input.readableEnded) stop();

  const write = (line: string): Promise<void> => {
    if (abort.signal.aborted) return Promise.reject(new Error("Desktop stream closed"));
    return new Promise<void>((resolve, reject) => {
      output.write(line, error => error ? reject(error) : resolve());
    });
  };

  try {
    await watchSession(id => IpcClient.connect(id), instanceId, undefined, {
      snapshot: snapshot => writeSnapshot(instanceId, snapshot, write),
      ...(live ? { heartbeat: () => {
        if (abort.signal.aborted) return;
        if (output.writableLength > MAX_QUEUE) throw new Error("Desktop transcript reader too slow");
        output.write(desktopFrame(instanceId, { type: "heartbeat" }));
      } } : {}),
      event: event => {
        if (abort.signal.aborted) return;
        if (output.writableLength > MAX_QUEUE) throw new Error("Desktop transcript reader too slow");
        output.write(eventFrame(instanceId, event));
      },
    }, { retries: 0, signal: abort.signal, snapshotLimits: { maxRows: DESKTOP_MAX_ROWS, maxBytes: DESKTOP_MAX_BYTES } });
    if (outputError) throw outputError;
    if (!abort.signal.aborted) throw new Error("Desktop transcript disconnected");
  } catch (error) {
    if (outputError) throw outputError;
    if (!abort.signal.aborted) throw error;
  } finally {
    stop();
    input.off("data", stop);
    input.off("end", stop);
    input.off("error", stop);
    input.pause();
    output.off("error", fail);
  }
}
