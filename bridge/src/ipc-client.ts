import { randomUUID } from "node:crypto";
import type { Duplex } from "node:stream";
import { encodeFrame, FrameDecoder, isObject, isCursor, isRequestId, PROTOCOL_VERSION } from "./protocol.ts";
import { openLocalTransport } from "./local-transport.ts";
import type { BridgeEvent, HistoryRow, Snapshot } from "./transcript.ts";
import { validPrompt, type ControlRequest, type ControlReceipt } from "./control.ts";
import { isAdvancedRequest, type AdvancedRequest, type AdvancedResult } from "./advanced.ts";

const TIMEOUT_MS = 5000;

export class IpcClient {
  private readonly decoder = new FrameDecoder();
  private pending: { resolve: (value: unknown) => void; reject: (error: Error) => void; timer: ReturnType<typeof setTimeout> } | undefined;
  private closed = false;
  private instanceId = "";
  private eventHandler: ((event: BridgeEvent) => void) | undefined;
  private cursor: number | undefined;
  private readonly socket: Duplex;
  private readonly timeout: number;

  private constructor(socket: Duplex, timeout: number) {
    this.socket = socket;
    this.timeout = timeout;
    socket.on("data", (chunk: Buffer) => {
      try {
        this.decoder.push(chunk, (value) => {
          if (this.closed) return;
          if (isObject(value) && value.type === "event") {
            if (!this.eventHandler || !isCursor(value.seq) || value.seq !== (this.cursor ?? -1) + 1 || value.instanceId !== this.instanceId || typeof value.kind !== "string") throw new Error("Unexpected event or sequence gap");
            this.cursor = value.seq;
            this.eventHandler(value as unknown as BridgeEvent);
            return;
          }
          const pending = this.pending;
          if (!pending) throw new Error("Unexpected response");
          clearTimeout(pending.timer);
          this.pending = undefined;
          if (isObject(value) && value.type === "error") {
            pending.reject(new Error(`Bridge error: ${String(value.code)}`));
            this.close();
          } else pending.resolve(value);
        });
      } catch (error) { this.fail(error instanceof Error ? error : new Error(String(error))); }
    });
    socket.on("error", (error) => this.fail(error));
    socket.on("end", () => this.fail(new Error("Bridge connection ended")));
    socket.on("close", () => this.fail(new Error("Bridge connection closed")));
  }

  static async connect(instanceId: string, timeout = TIMEOUT_MS): Promise<IpcClient> {
    return IpcClient.fromTransport(instanceId, await openLocalTransport(instanceId), timeout);
  }

  static async fromTransport(instanceId: string, socket: Duplex, timeout = TIMEOUT_MS): Promise<IpcClient> {
    const client = new IpcClient(socket, timeout);
    client.instanceId = instanceId;
    try {
      // Node queues the first write until the Unix connection is established.
      const hello = await client.exchange({ type: "hello", version: PROTOCOL_VERSION });
      if (!isObject(hello) || hello.type !== "hello_ok" || hello.version !== PROTOCOL_VERSION || hello.instanceId !== instanceId) {
        throw new Error("Unexpected bridge identity or protocol version");
      }
      return client;
    } catch (error) { client.close(); throw error; }
  }

  private fail(error: Error): void {
    this.closed = true;
    const pending = this.pending;
    this.pending = undefined;
    if (pending) { clearTimeout(pending.timer); pending.reject(error); }
    this.socket.destroy();
  }

  private exchange(frame: unknown): Promise<unknown> {
    if (this.closed || this.socket.destroyed) return Promise.reject(new Error("Bridge connection closed"));
    if (this.pending) return Promise.reject(new Error("Another request is pending"));
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => this.fail(new Error("Bridge request timed out")), this.timeout);
      this.pending = { resolve, reject, timer };
      try { this.socket.write(encodeFrame(frame)); }
      catch (error) { this.fail(error instanceof Error ? error : new Error(String(error))); }
    });
  }

  async ping(): Promise<string> {
    const id = randomUUID();
    const pong = await this.exchange({ type: "ping", id });
    if (!isObject(pong) || pong.type !== "pong" || pong.id !== id) {
      this.close();
      throw new Error("Invalid ping response");
    }
    return id;
  }

  private async controlRequest(request: ControlRequest): Promise<ControlReceipt> {
    if (!isRequestId(request.id)) throw new Error("Invalid request ID");
    const response = await this.exchange(request);
    if (!isObject(response) || response.type !== "control_result" || response.id !== request.id ||
        response.action !== request.type || typeof response.ok !== "boolean" || typeof response.code !== "string" ||
        !["dispatched", "abort_requested", "busy", "idle", "disabled", "invalid_prompt", "id_conflict", "receipt_limit", "host_error", "dispatch_uncertain", "stale_turn", "already_stopping"].includes(response.code) ||
        response.ok !== (response.code === (request.type === "send_prompt" ? "dispatched" : "abort_requested"))) {
      this.close(); throw new Error("Invalid control receipt");
    }
    return response as unknown as ControlReceipt;
  }

  sendPrompt(text: string, id = randomUUID() as string): Promise<ControlReceipt> {
    if (!validPrompt(text)) return Promise.reject(new Error("Prompt must be nonempty plain text (max 16 KiB, no leading slash or bang)"));
    return this.controlRequest({ type: "send_prompt", id, text });
  }

  abort(id = randomUUID() as string): Promise<ControlReceipt> {
    return this.controlRequest({ type: "abort", id });
  }

  abortTurn(turn: number, id = randomUUID() as string): Promise<ControlReceipt> {
    if (!isCursor(turn) || turn === 0) return Promise.reject(new Error("Invalid turn"));
    return this.controlRequest({ type: "abort_turn", id, turn });
  }

  async advanced(request: AdvancedRequest): Promise<AdvancedResult> {
    if (!isAdvancedRequest(request)) throw new Error("Invalid advanced request");
    const response = await this.exchange(request);
    if (!isObject(response) || response.type !== "advanced_result" || response.id !== request.id ||
        response.action !== request.action || typeof response.ok !== "boolean" ||
        (!response.ok && typeof response.error !== "string")) {
      this.close(); throw new Error("Invalid advanced receipt");
    }
    return response as unknown as AdvancedResult;
  }

  async history(limits?: { maxRows: number; maxBytes: number }): Promise<Snapshot> {
    const id = randomUUID();
    const header = await this.exchange({ type: "snapshot", id });
    if (!isObject(header) || header.type !== "snapshot_ok" || header.id !== id ||
        !isCursor(header.seq) || !isCursor(header.count) || (header.status !== "idle" && header.status !== "working")) {
      this.close(); throw new Error("Invalid snapshot header");
    }
    this.eventHandler = undefined;
    this.cursor = undefined;
    if (limits && header.count > limits.maxRows) {
      this.close(); throw new Error("Desktop history exceeds row limit");
    }
    const rows: HistoryRow[] = [];
    let bytes = 0;
    for (let index = 0; index < header.count; index++) {
      const itemId = randomUUID();
      const item = await this.exchange({ type: "history_item", id: itemId, index });
      if (!isObject(item) || item.type !== "history_item_ok" || item.id !== itemId || item.index !== index ||
          !isObject(item.row) || typeof item.row.id !== "string" ||
          (item.row.kind !== "message" && item.row.kind !== "tool") ||
          (item.row.phase !== "streaming" && item.row.phase !== "complete")) {
        this.close(); throw new Error("Invalid snapshot item");
      }
      if (limits) {
        bytes += Buffer.byteLength(JSON.stringify(item.row));
        if (bytes > limits.maxBytes) {
          this.close(); throw new Error("Desktop history exceeds byte limit");
        }
      }
      rows.push(item.row as unknown as HistoryRow);
    }
    return { seq: header.seq, rows, status: header.status, ...(isCursor(header.turn) && header.turn > 0 ? { turn: header.turn } : {}) };
  }

  async subscribe(after: number, handler: (event: BridgeEvent) => void): Promise<boolean> {
    if (!isCursor(after)) throw new Error("Invalid event cursor");
    if (this.eventHandler) throw new Error("Already subscribed");
    this.eventHandler = handler;
    this.cursor = after;
    const id = randomUUID();
    const response = await this.exchange({ type: "subscribe", id, after });
    if (isObject(response) && response.id === id && response.type === "resync_required") {
      this.eventHandler = undefined; this.cursor = undefined; return false;
    }
    if (!isObject(response) || response.id !== id || response.type !== "subscribed" || response.after !== after) {
      this.close(); throw new Error("Invalid subscribe response");
    }
    return true;
  }

  onClose(callback: () => void): void {
    if (this.closed) callback();
    else this.socket.once("close", callback);
  }

  close(): void { this.fail(new Error("Bridge connection closed")); }
}
