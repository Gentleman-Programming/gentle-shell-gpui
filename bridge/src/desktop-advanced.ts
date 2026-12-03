/** Bounded single-shot advanced requests. The existing registry and private IPC
 * determine the target; caller data is read only from stdin, never shell argv. */
import { IpcClient } from "./ipc-client.ts";
import { SessionRegistry } from "./registry.ts";
import { isAdvancedRequest } from "./advanced.ts";
import { isObject } from "./protocol.ts";

export async function desktopAdvanced(instanceId: string): Promise<void> {
  const record = new SessionRegistry(process.env.GENTLE_BRIDGE_DESKTOP_REGISTRY)
    .list().find(row => row.instanceId === instanceId && row.transport && row.processState === "running");
  if (!record) throw new Error("No running session for advanced request");
  const chunks: Buffer[] = [];
  let length = 0;
  const timeout = setTimeout(() => process.stdin.destroy(new Error("Advanced input timed out")), 15000);
  try {
    for await (const chunk of process.stdin) {
      const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      length += bytes.length;
      if (length > 64000) throw new Error("Advanced request too large");
      chunks.push(bytes);
    }
  } finally { clearTimeout(timeout); }
  const raw: unknown = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(Buffer.concat(chunks)));
  if (!isObject(raw) || raw.version !== 1 || !isAdvancedRequest(raw)) throw new Error("Invalid advanced request");
  const client = await IpcClient.connect(instanceId, 100000);
  try {
    const receipt = await client.advanced({ type: "advanced", id: raw.id, action: raw.action, value: raw.value });
    await new Promise<void>((resolve, reject) => process.stdout.write(JSON.stringify({ ...receipt, version: 1, instanceId }) + "\n",
      error => error ? reject(error) : resolve()));
  } finally { client.close(); }
}
