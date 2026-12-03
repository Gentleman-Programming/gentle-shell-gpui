export const PROTOCOL_VERSION = 1 as const;
export const MAX_FRAME_BYTES = 64 * 1024;

export interface Hello {
  type: "hello";
  version: typeof PROTOCOL_VERSION;
}
export interface Ping { type: "ping"; id: string }
export interface HelloOk { type: "hello_ok"; version: typeof PROTOCOL_VERSION; instanceId: string }
export interface Pong { type: "pong"; id: string }
export interface ProtocolError { type: "error"; code: string }

export function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
export function isHello(value: unknown): value is Hello {
  return isObject(value) && value.type === "hello" && value.version === PROTOCOL_VERSION;
}
export function isPing(value: unknown): value is Ping {
  return isObject(value) && value.type === "ping" && typeof value.id === "string" &&
    /^[a-zA-Z0-9_-]{1,64}$/.test(value.id);
}
export function encodeFrame(value: unknown): Buffer {
  const text = JSON.stringify(value);
  if (text === undefined || Buffer.byteLength(text) > MAX_FRAME_BYTES) throw new Error("Invalid or oversized frame");
  return Buffer.from(text + "\n", "utf8");
}

/** Handles split frames and UTF-8 code points without unbounded buffering. */
export class FrameDecoder {
  private pending = Buffer.alloc(0);
  private readonly decoder = new TextDecoder("utf-8", { fatal: true });

  push(chunk: Buffer, receive: (value: unknown) => void): void {
    let start = 0;
    while (start < chunk.length) {
      const newline = chunk.indexOf(10, start);
      const end = newline === -1 ? chunk.length : newline;
      const part = chunk.subarray(start, end);
      if (this.pending.length + part.length > MAX_FRAME_BYTES) throw new Error("Frame too large");
      this.pending = Buffer.concat([this.pending, part]);
      if (newline === -1) return;
      const frame = this.pending;
      this.pending = Buffer.alloc(0);
      receive(JSON.parse(this.decoder.decode(frame)) as unknown);
      start = newline + 1;
    }
  }
}

export function isRequestId(value: unknown): value is string {
  return typeof value === "string" && /^[a-zA-Z0-9_-]{1,64}$/.test(value);
}
export function isCursor(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}
