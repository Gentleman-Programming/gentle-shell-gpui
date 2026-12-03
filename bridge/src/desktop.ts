/** Desktop helper contract for automatic local discovery, no Rust binary needed. */
import { IpcClient } from "./ipc-client.ts";
import { SessionRegistry } from "./registry.ts";
import { setTimeout as delay } from "node:timers/promises";

function registry(): SessionRegistry {
  const path = process.env.GENTLE_BRIDGE_DESKTOP_REGISTRY;
  return new SessionRegistry(path);
}

export function desktopList(): void {
  console.log(JSON.stringify({ version: 1, sessions: registry().list() }));
}

export async function desktopAttach(instanceId: string): Promise<void> {
  const record = registry().list().find(row => row.instanceId === instanceId && row.transport);
  if (!record || record.processState !== "running") throw new Error("No running attachable session");
  const input = process.stdin;
  const abort = new AbortController();
  let client: IpcClient | undefined;
  let stopped = false;
  let resolveStop!: () => void;
  const stop = new Promise<void>(resolve => { resolveStop = resolve; });
  const detach = (): void => {
    stopped = true;
    abort.abort();
    client?.close();
    resolveStop();
  };
  input.once("data", detach);
  input.once("end", detach);
  input.once("error", detach);
  input.resume();
  if (input.readableEnded) detach();
  const connection = async (): Promise<void> => {
    client = await IpcClient.connect(instanceId);
    if (stopped) { client.close(); return; }
    await client.ping();
    if (stopped) return;
    console.log(JSON.stringify({ version: 1, type: "attached", instanceId }));
    while (!stopped) {
      await delay(5000, undefined, { signal: abort.signal });
      if (!stopped) await client.ping();
    }
  };
  try {
    await Promise.race([stop, connection()]);
  } catch (error) {
    if (!stopped) throw error;
  } finally {
    detach();
    input.off("data", detach);
    input.off("end", detach);
    input.off("error", detach);
    input.pause();
  }
}
