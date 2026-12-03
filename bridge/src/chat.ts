import { createInterface } from "node:readline";
import { randomUUID } from "node:crypto";
import { IpcClient } from "./ipc-client.ts";
import { isObject } from "./protocol.ts";
import type { HistoryRow, MessageRow, BridgeEvent } from "./transcript.ts";

// Escape terminal control characters in untrusted model/tool output.
function safe(text: string): string {
  return text.replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f]/g, (c) => "\\x" + c.charCodeAt(0).toString(16).padStart(2, "0"));
}
function messageText(row: MessageRow): string {
  const m = row.message;
  if (!isObject(m)) return "";
  if (m.truncated === true) return safe(typeof m.preview === "string" ? m.preview : "") + " [truncated]";
  if (typeof m.content === "string") return safe(m.content);
  if (Array.isArray(m.content)) return safe(m.content.flatMap((p) => isObject(p) && p.type === "text" && typeof p.text === "string" ? [p.text] : []).join("\n"));
  return "";
}
function display(row: HistoryRow): void {
  if (row.kind !== "message" || row.phase !== "complete" || !isObject(row.message)) return;
  const role = row.message.role;
  if (role !== "assistant" && role !== "user") return;
  const text = messageText(row);
  if (text) console.log(`\n[${role}] ${text}`);
}

/** A read-only view and a control connection share the same runtime, never a second agent. */
export async function chat(instanceId: string, connect = IpcClient.connect): Promise<void> {
  const control = await connect(instanceId);
  let view: IpcClient | undefined;
  let stopping = false;
  const input = createInterface({ input: process.stdin, terminal: false });
  const stop = (): void => {
    stopping = true; input.close(); view?.close(); control.close();
  };
  control.onClose(stop);
  const reader = (async () => {
    let first = true;
    while (!stopping) {
      const client = await connect(instanceId);
      view = client;
      if (stopping) { client.close(); return; }
      let reset = false;
      try {
        const closed = new Promise<void>((resolve) => client.onClose(resolve));
        const seen = new Set<string>();
        const load = async (): Promise<number> => {
          const snapshot = await client.history();
          if (stopping) return snapshot.seq;
          console.log(first ? "\n--- Conversation ---" : "\n--- History replaced ---");
          first = false;
          seen.clear();
          for (const row of snapshot.rows) {
            if (row.kind === "message" && row.phase === "complete") { display(row); seen.add(row.id); }
          }
          console.log(`\n[${snapshot.status}] Type a prompt; /abort cancels, /quit disconnects.`);
          return snapshot.seq;
        };
        const handler = (event: BridgeEvent): void => {
          if (stopping || reset) return;
          if (process.stdout.writableLength > 1024 * 1024) { stop(); return; }
          if (event.kind === "history.reset") { reset = true; client.close(); return; }
          if (event.kind === "agent.start" || event.kind === "agent.end") console.log(event.kind === "agent.start" ? "[working]" : "[idle]");
          if (event.kind === "message.end" && isObject(event.data) && event.data.kind === "message" && typeof event.data.id === "string" && !seen.has(event.data.id)) {
            const row = event.data as unknown as MessageRow;
            seen.add(row.id); display(row);
          }
          if (event.kind === "tool.start" || event.kind === "tool.end") {
            const row = isObject(event.data) ? event.data : {};
            const tool = isObject(row.event) && typeof row.event.toolName === "string" ? safe(row.event.toolName) : "tool";
            console.log(`[${tool}: ${event.kind === "tool.start" ? "started" : "finished"}]`);
          }
        };
        let subscribed = await client.subscribe(await load(), handler);
        if (!subscribed && !stopping) subscribed = await client.subscribe(await load(), handler);
        if (!subscribed && !stopping) throw new Error("Transcript changed too quickly; reconnect");
        await closed;
      } finally { client.close(); }
      if (!reset) { stop(); return; }
    }
  })().catch((error: unknown) => {
    if (!stopping) console.error(error instanceof Error ? error.message : String(error));
    stop();
  });

  try {
    for await (const line of input) {
      const text = line.trim();
      if (!text) continue;
      if (text === "/quit") break;
      if (text.startsWith("/") && text !== "/abort") { console.error("Commands: /abort, /quit"); continue; }
      const id = randomUUID();
      try {
        const receipt = text === "/abort" ? await control.abort(id) : await control.sendPrompt(line, id);
        console.log(`[${receipt.code}; request ${id}]`);
      } catch (error) {
        console.error(`Request ${id}: ${error instanceof Error ? error.message : String(error)}. Check the transcript before retrying.`);
      }
    }
  } finally { stop(); await reader; }
}
