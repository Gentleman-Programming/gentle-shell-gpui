import type { Duplex, Readable, Writable } from "node:stream";
import { SessionRegistry } from "./registry.ts";
import { openLocalTransport } from "./local-transport.ts";

/** Raw, backpressure-aware byte relay. Never writes diagnostics to stdout. */
export async function relay(instanceId: string, input: Readable = process.stdin, output: Writable = process.stdout): Promise<void> {
  const record = new SessionRegistry().list().find(entry => entry.instanceId === instanceId && entry.transport !== undefined);
  if (!record) throw new Error("No active session with that instance ID");
  if (record.processState === "suspended") throw new Error("Session is suspended");
  await relayTransport(await openLocalTransport(instanceId), input, output);
}

/** Forward raw bytes without performing a protocol handshake. */
export async function relayTransport(socket: Duplex, input: Readable = process.stdin, output: Writable = process.stdout): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    let settled = false;
    const finish = (error?: Error): void => {
      if (settled) return;
      settled = true;
      input.unpipe(socket);
      input.pause();
      socket.unpipe(output);
      socket.destroy();
      input.off("error", failed);
      output.off("error", failed);
      // Flush already queued bytes without ending stdout (owned by caller).
      if (error) reject(error);
      else output.write("", (err) => err ? reject(err) : resolve());
    };
    const failed = (error: Error): void => finish(error);
    socket.on("error", failed);
    input.on("error", failed);
    output.on("error", failed);
    socket.pipe(output, { end: false });
    input.pipe(socket);
    socket.once("close", (hadError?: boolean) => finish(hadError ? new Error("Bridge relay failed") : undefined));
    // EOF from SSH stdin closes the Unix connection, not the agent.
    input.once("end", () => socket.end());
  });
}
