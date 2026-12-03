import { createServer, type Server, type Socket } from "node:net";
import { lstatSync } from "node:fs";
import { encodeFrame, FrameDecoder, isHello, isObject, isPing, isRequestId, isCursor, PROTOCOL_VERSION } from "./protocol.ts";
import { localTransport, type LocalTransport } from "./platform.ts";
import { createPipeKey, removePipeKey, securePipeServer } from "./pipe-security.ts";
import { secureSocket, socketPath } from "./socket-path.ts";
import { Transcript, type Snapshot } from "./transcript.ts";
import { isControlRequest, type SessionControl } from "./control.ts";
import { isAdvancedRequest, type AdvancedControl } from "./advanced.ts";

const MAX_CLIENTS = 32;
const HANDSHAKE_TIMEOUT_MS = 5000;
const MAX_QUEUED_BYTES = 256 * 1024;

export class IpcServer {
  readonly path: string;
  readonly transport: LocalTransport;
  private pipeKeyOwned = false;
  readonly instanceId: string;
  readonly transcript: Transcript;
  readonly control: SessionControl | undefined;
  readonly advanced: AdvancedControl | undefined;
  private readonly server: Server;
  private readonly clients = new Set<Socket>();
  private readonly rawConnections = new Set<Socket>();
  private closing: Promise<void> | undefined;

  private constructor(instanceId: string, onError: (error: Error) => void, transcript: Transcript, control?: SessionControl, advanced?: AdvancedControl) {
    this.control = control;
    this.advanced = advanced;
    this.transcript = transcript;
    this.instanceId = instanceId;
    this.path = socketPath(instanceId);
    this.transport = localTransport();
    if (this.transport === "pipe") {
      const key = createPipeKey(instanceId);
      this.pipeKeyOwned = true;
      try { this.server = securePipeServer(instanceId, key, socket => this.accept(socket)); }
      catch (error) { removePipeKey(instanceId); throw error; }
      this.server.maxConnections = MAX_CLIENTS;
      this.server.on("connection", socket => {
        this.rawConnections.add(socket);
        socket.once("close", () => this.rawConnections.delete(socket));
      });
      this.server.on("tlsClientError", (_error, socket: Socket) => socket.destroy());
    } else this.server = createServer((socket) => this.accept(socket));
    this.server.on("error", onError);
  }

  static async start(instanceId: string, onError: (error: Error) => void = () => {}, transcript = new Transcript(instanceId), control?: SessionControl, advanced?: AdvancedControl): Promise<IpcServer> {
    const ipc = new IpcServer(instanceId, onError, transcript, control, advanced);
    // Never unlink an existing endpoint to take its place.
    if (ipc.transport === "unix") try {
      lstatSync(ipc.path);
      throw new Error("Socket path already exists");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    try {
      await new Promise<void>((resolve, reject) => {
        const onFailure = (error: Error) => reject(error);
        ipc.server.once("error", onFailure);
        ipc.server.listen(ipc.path, () => {
          ipc.server.off("error", onFailure);
          resolve();
        });
      });
      if (ipc.transport === "unix") secureSocket(ipc.path);
    } catch (error) {
      await ipc.close();
      throw error;
    }
    ipc.server.unref();
    return ipc;
  }

  private accept(socket: Socket): void {
    socket.on("error", () => socket.destroy());
    if (this.clients.size >= MAX_CLIENTS) { socket.destroy(); return; }
    this.clients.add(socket);
    socket.unref();
    const decoder = new FrameDecoder();
    let ready = false;
    let advancedPending = false;
    let ended = false;
    let snapshot: Snapshot | undefined;
    let unsubscribe: (() => void) | undefined;
    const deadline = setTimeout(() => fail("handshake_timeout"), HANDSHAKE_TIMEOUT_MS);
    deadline.unref();

    const send = (value: unknown): void => {
      const data = encodeFrame(value);
      if (socket.writableLength + data.length > MAX_QUEUED_BYTES) {
        ended = true;
        socket.destroy();
      } else if (!socket.destroyed) {
        socket.write(data);
      }
    };
    function fail(code: string): void {
      if (ended || socket.destroyed) return;
      ended = true;
      clearTimeout(deadline);
      socket.pause();
      socket.end(encodeFrame({ type: "error", code }), () => socket.destroy());
      // A peer refusing to read must not retain this connection.
      const timer = setTimeout(() => socket.destroy(), 1000);
      timer.unref();
      socket.once("close", () => clearTimeout(timer));
    }
    socket.on("close", () => { clearTimeout(deadline); unsubscribe?.(); this.clients.delete(socket); });
    socket.on("data", (chunk: Buffer) => {
      if (ended) return;
      try {
        decoder.push(chunk, (value) => {
          if (ended) return;
          if (!ready) {
            if (!isHello(value)) {
              fail(isObject(value) && value.type === "hello" ? "unsupported_version" : "hello_required");
              return;
            }
            ready = true;
            clearTimeout(deadline);
            send({ type: "hello_ok", version: PROTOCOL_VERSION, instanceId: this.instanceId });
            return;
          }
          if (isPing(value)) { send({ type: "pong", id: value.id }); return; }
          if (!isObject(value) || !isRequestId(value.id)) { fail("invalid_request"); return; }
          const id = value.id;
          if (isAdvancedRequest(value)) {
            if (advancedPending) { fail("request_pending"); return; }
            advancedPending = true;
            const result = this.advanced?.handle(value) ?? Promise.resolve({ type: "advanced_result", id, action: value.action, ok: false, error: "Unsupported" });
            void result.then(response => { if (!ended) send(response); }).catch(() => fail("advanced_failed")).finally(() => { advancedPending = false; });
          } else if (isControlRequest(value)) {
            const receipt = this.control?.handle(value) ?? { type: "control_result", id, action: value.type, ok: false, code: "disabled" };
            send(receipt);
          } else if (value.type === "snapshot") {
            unsubscribe?.(); unsubscribe = undefined;
            snapshot = this.transcript.snapshot();
            send({ type: "snapshot_ok", id, seq: snapshot.seq, count: snapshot.rows.length, status: snapshot.status, ...(snapshot.turn !== undefined ? { turn: snapshot.turn } : {}) });
          } else if (value.type === "history_item" && isCursor(value.index) && snapshot && value.index < snapshot.rows.length) {
            send({ type: "history_item_ok", id, index: value.index, row: snapshot.rows[value.index] });
          } else if (value.type === "subscribe" && isCursor(value.after)) {
            unsubscribe?.(); unsubscribe = undefined; snapshot = undefined;
            const replay = this.transcript.replay(value.after);
            if (replay === null) { send({ type: "resync_required", id }); return; }
            // No await between replay, registration and queued writes: no event can slip through.
            unsubscribe = this.transcript.subscribe(send);
            send({ type: "subscribed", id, after: value.after });
            for (const event of replay) send(event);
          } else {
            fail("invalid_request");
          }
        });
      } catch {
        fail("invalid_frame");
      }
    });
  }

  close(): Promise<void> {
    if (!this.closing) {
      this.control?.close();
      this.closing = new Promise<void>((resolve, reject) => {
        this.server.close((error) => {
          if (error && (error as NodeJS.ErrnoException).code !== "ERR_SERVER_NOT_RUNNING") reject(error);
          else {
            try { if (this.pipeKeyOwned) { removePipeKey(this.instanceId); this.pipeKeyOwned = false; } resolve(); }
            catch (cleanupError) { reject(cleanupError); }
          }
        });
        for (const socket of this.clients) socket.destroy();
        for (const socket of this.rawConnections) socket.destroy();
      });
    }
    return this.closing;
  }
}
