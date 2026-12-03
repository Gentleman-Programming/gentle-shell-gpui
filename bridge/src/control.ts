import { createHash } from "node:crypto";
import { isCursor, isRequestId } from "./protocol.ts";

export const MAX_PROMPT_BYTES = 16 * 1024;
export const CONTROL_TTL_MS = 10 * 60 * 1000;
const MAX_RECEIPTS = 2048;
const DISPATCH_GRACE_MS = 30000;

export type ControlRequest = { type: "send_prompt"; id: string; text: string } | { type: "abort"; id: string } | { type: "abort_turn"; id: string; turn: number };
export type ControlCode = "dispatched" | "abort_requested" | "busy" | "idle" | "disabled" | "invalid_prompt" | "id_conflict" | "receipt_limit" | "host_error" | "dispatch_uncertain" | "stale_turn" | "already_stopping";
export interface ControlReceipt { type: "control_result"; id: string; action: ControlRequest["type"]; ok: boolean; code: ControlCode }
export interface ControlHost {
  isIdle(): boolean;
  hasPendingMessages(): boolean;
  sendPrompt(text: string): void;
  abort(): void;
}

export function isControlRequest(value: Record<string, unknown>): value is Record<string, unknown> & ControlRequest {
  return isRequestId(value.id) && (value.type === "abort" || (value.type === "abort_turn" && isCursor(value.turn) && value.turn > 0) || (value.type === "send_prompt" && typeof value.text === "string"));
}

export function validPrompt(text: string): boolean {
  return text.trim().length > 0 && Buffer.byteLength(text, "utf8") <= MAX_PROMPT_BYTES &&
    !/^\s*[\/!]/.test(text) && !text.includes("\0");
}

/** One controller per runtime; receipts survive client disconnects, never session switches. */
export class SessionControl {
  private readonly host: ControlHost;
  private readonly now: () => number;
  private readonly receipts = new Map<string, { fingerprint: string; at: number; receipt: ControlReceipt }>();
  private working = false;
  private turn = 0;
  private stopping = false;
  private dispatching = false;
  private advancedBusy = false;
  private dispatchedAt: number | undefined;
  // A loaded bridge authorizes its private same-user clients by default.
  // The local operator may revoke control for this runtime at any time.
  private enabled = true;
  private closed = false;

  constructor(host: ControlHost, now = () => performance.now()) {
    this.host = host;
    this.now = now;
  }

  setEnabled(enabled: boolean): void { if (!this.closed) this.enabled = enabled; }
  get isEnabled(): boolean { return this.enabled && !this.closed; }
  reserveAdvanced(): (() => void) | undefined {
    if (!this.isEnabled || this.working || this.dispatching || this.advancedBusy || this.dispatchedAt !== undefined || !this.host.isIdle() || this.host.hasPendingMessages()) return undefined;
    this.advancedBusy = true;
    return () => { this.advancedBusy = false; };
  }
  get isDispatchUncertain(): boolean {
    return this.dispatchedAt !== undefined && this.now() - this.dispatchedAt >= DISPATCH_GRACE_MS;
  }
  agentStarted(): void { this.working = true; this.turn++; this.stopping = false; this.dispatchedAt = undefined; }
  agentEnded(): void { this.working = false; this.stopping = false; this.dispatchedAt = undefined; }
  close(): void { this.closed = true; this.enabled = false; }
  /** Explicit local operator recovery after an intercepted/unconfirmed dispatch. */
  clearUnconfirmed(): boolean {
    if (this.closed || this.working || this.dispatching || this.advancedBusy || !this.isDispatchUncertain ||
        !this.host.isIdle() || this.host.hasPendingMessages()) return false;
    this.dispatchedAt = undefined;
    return true;
  }

  handle(request: ControlRequest): ControlReceipt {
    const result = (code: ControlCode): ControlReceipt => ({
      type: "control_result", id: request.id, action: request.type,
      ok: code === "dispatched" || code === "abort_requested", code,
    });
    const now = this.now();
    for (const [id, saved] of this.receipts) {
      if (now - saved.at >= CONTROL_TTL_MS) this.receipts.delete(id);
    }
    const fingerprint = createHash("sha256").update(JSON.stringify(request.type === "send_prompt" ? [request.type, request.text] : request.type === "abort_turn" ? [request.type, request.turn] : [request.type])).digest("hex");
    const saved = this.receipts.get(request.id);
    if (saved) return saved.fingerprint === fingerprint ? saved.receipt : result("id_conflict");
    if (this.receipts.size >= MAX_RECEIPTS) return result("receipt_limit");
    let receipt: ControlReceipt;
    if (!this.isEnabled) receipt = result("disabled");
    else if (this.advancedBusy) receipt = result("busy");
    else {
      try {
        if (request.type === "send_prompt") {
          if (!validPrompt(request.text)) receipt = result("invalid_prompt");
          else if (this.isDispatchUncertain) receipt = result("dispatch_uncertain");
          else if (this.working || this.dispatching || this.dispatchedAt !== undefined ||
              !this.host.isIdle() || this.host.hasPendingMessages()) receipt = result("busy");
          else {
            // Reserve before calling Pi. No await, no external queue, no speculative message.
            this.dispatching = true;
            this.dispatchedAt = now;
            try { this.host.sendPrompt(request.text); receipt = result("dispatched"); }
            catch { receipt = result("host_error"); }
            finally { this.dispatching = false; }
          }
        } else if (request.type === "abort_turn" && (!this.working || request.turn !== this.turn)) {
          receipt = result("stale_turn");
        } else if (this.stopping) {
          receipt = result(request.type === "abort_turn" ? "already_stopping" : "busy");
        } else if (this.dispatching || (this.dispatchedAt !== undefined && this.host.isIdle())) {
          receipt = result(this.isDispatchUncertain ? "dispatch_uncertain" : "busy");
        } else if (this.host.isIdle()) receipt = result("idle");
        else {
          this.stopping = true;
          this.host.abort();
          receipt = result("abort_requested");
        }
      } catch { receipt = result("host_error"); }
    }
    this.receipts.set(request.id, { fingerprint, at: now, receipt });
    return receipt;
  }
}
