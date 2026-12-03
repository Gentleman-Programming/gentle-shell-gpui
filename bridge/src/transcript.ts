import { randomUUID } from "node:crypto";
import { isObject } from "./protocol.ts";

export const REPLAY_LIMIT = 256;
const MAX_PAYLOAD = 40 * 1024;
const MAX_REPLAY_BYTES = 4 * 1024 * 1024;
export type Phase = "streaming" | "complete";
export interface MessageRow { kind: "message"; id: string; phase: Phase; message: unknown }
export interface ToolRow { kind: "tool"; id: string; phase: Phase; event: unknown }
export type HistoryRow = MessageRow | ToolRow;
export interface BridgeEvent { type: "event"; instanceId: string; seq: number; kind: string; data: unknown }
export interface Snapshot { seq: number; rows: HistoryRow[]; status: "idle" | "working"; turn?: number }

function bounded(value: unknown): unknown {
  try {
    const json = JSON.stringify(value);
    if (json !== undefined && Buffer.byteLength(json) <= MAX_PAYLOAD) return JSON.parse(json) as unknown;
    // Large images/tool output must not break the transport. Omission is explicit.
    const obj = isObject(value) ? value : {};
    const content = obj.content;
    const text = typeof content === "string" ? content : Array.isArray(content)
      ? content.flatMap((part) => isObject(part) && typeof part.text === "string" ? [part.text] : []).join("\n")
      : "";
    return { truncated: true, role: obj.role, timestamp: obj.timestamp, toolCallId: obj.toolCallId,
      toolName: obj.toolName, preview: text.slice(0, 4096) };
  } catch {
    return { truncated: true, reason: "not_serializable" };
  }
}

function key(message: unknown): string {
  if (!isObject(message)) return "unknown";
  return JSON.stringify([message.role, message.timestamp ?? null, message.toolCallId ?? null]);
}
function equal(a: unknown, b: unknown): boolean { return JSON.stringify(a) === JSON.stringify(b); }

export class Transcript {
  readonly instanceId: string;
  private rows: MessageRow[] = [];
  private readonly active = new Map<string, string>();
  private readonly tools = new Map<string, ToolRow>();
  private readonly persisted = new Map<string, string>();
  private readonly listeners = new Set<(event: BridgeEvent) => void>();
  private journal: BridgeEvent[] = [];
  private journalBytes = 0;
  private sequence = 0;
  private turn = 0;
  private status: "idle" | "working" = "idle";

  constructor(instanceId: string, branch: readonly unknown[] = []) {
    this.instanceId = instanceId;
    this.reconcile(branch, false);
  }

  snapshot(): Snapshot {
    return { seq: this.sequence, rows: [...this.rows, ...this.tools.values()], status: this.status, ...(this.status === "working" ? { turn: this.turn } : {}) };
  }

  private emit(kind: string, data: unknown): void {
    const event: BridgeEvent = { type: "event", instanceId: this.instanceId, seq: ++this.sequence, kind, data };
    this.journal.push(event);
    this.journalBytes += Buffer.byteLength(JSON.stringify(event));
    while (this.journal.length > REPLAY_LIMIT || this.journalBytes > MAX_REPLAY_BYTES) {
      const first = this.journal.shift();
      if (first) this.journalBytes -= Buffer.byteLength(JSON.stringify(first));
    }
    for (const listener of this.listeners) {
      try { listener(event); } catch { this.listeners.delete(listener); }
    }
  }

  /** Returns null when replay cannot safely fit the bounded socket queue. */
  replay(after: number): BridgeEvent[] | null {
    if (!Number.isSafeInteger(after) || after < 0 || after > this.sequence) return null;
    if (after < (this.journal[0]?.seq ?? this.sequence + 1) - 1) return null;
    const events = this.journal.filter((event) => event.seq > after);
    if (events.reduce((n, e) => n + Buffer.byteLength(JSON.stringify(e)) + 1, 0) > 128 * 1024) return null;
    return events;
  }

  subscribe(listener: (event: BridgeEvent) => void): () => void {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  }

  agent(working: boolean): void {
    this.status = working ? "working" : "idle";
    if (working) this.turn++;
    if (!working) this.tools.clear();
    this.emit(working ? "agent.start" : "agent.end", { status: this.status, ...(working ? { turn: this.turn } : {}) });
  }

  message(stage: "start" | "update" | "end", message: unknown): void {
    const identity = key(message);
    let id = this.active.get(identity);
    if (!id && stage !== "start" && isObject(message)) {
      // Some providers set the timestamp after message_start. Match a unique active role.
      const candidates = this.rows.filter((row) => row.phase === "streaming" && isObject(row.message) &&
        row.message.role === message.role && row.message.toolCallId === message.toolCallId);
      if (candidates.length === 1) id = candidates[0]?.id;
    }
    id ??= randomUUID();
    const row: MessageRow = { kind: "message", id, phase: stage === "end" ? "complete" : "streaming", message: bounded(message) };
    const index = this.rows.findIndex((existing) => existing.id === id);
    if (index === -1) this.rows.push(row);
    else this.rows[index] = row;
    for (const [k, activeId] of this.active) if (activeId === id) this.active.delete(k);
    if (stage !== "end") this.active.set(identity, id);
    this.emit(`message.${stage}`, row);
  }

  tool(stage: "start" | "update" | "end", event: unknown): void {
    if (!isObject(event) || typeof event.toolCallId !== "string") return;
    const id = event.toolCallId;
    const row: ToolRow = { kind: "tool", id, phase: stage === "end" ? "complete" : "streaming", event: bounded(event) };
    if (stage === "end") this.tools.delete(id);
    else this.tools.set(id, row);
    this.emit(`tool.${stage}`, row);
  }

  /** Rebuild from the host's selected branch, retaining live IDs when possible. */
  reconcile(branch: readonly unknown[], notify = true, preserveStreaming = false): void {
    const next: MessageRow[] = [];
    const previous = this.rows;
    const used = new Set<string>();
    const alreadyPersisted = new Set(this.persisted.values());
    for (const entry of branch) {
      if (!isObject(entry) || entry.type !== "message" || typeof entry.id !== "string") continue;
      const message = bounded(entry.message);
      let id = this.persisted.get(entry.id);
      if (!id) {
        const match = previous.find((row) => row.phase === "complete" && !used.has(row.id) &&
          !alreadyPersisted.has(row.id) && equal(row.message, message));
        id = match?.id ?? randomUUID();
        this.persisted.set(entry.id, id);
      }
      used.add(id);
      next.push({ kind: "message", id, phase: "complete", message });
    }
    if (preserveStreaming) {
      next.push(...previous.filter((row) => row.phase === "streaming" && !used.has(row.id)));
    } else this.active.clear();
    this.rows = next;
    if (notify && !equal(previous, next)) this.emit("history.reset", {});
  }
}
