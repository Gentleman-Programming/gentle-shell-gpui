import assert from "node:assert/strict";
import { test } from "node:test";
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { SshBridge, sshArgs, shellQuote } from "../src/ssh.ts";
import { IpcClient } from "../src/ipc-client.ts";
import { relayTransport } from "../src/relay.ts";
import { PassThrough } from "node:stream";
import { SessionRegistry } from "../src/registry.ts";
import { createSessionLifecycle } from "../src/session.ts";
import { IpcServer } from "../src/ipc-server.ts";
import { Transcript, type BridgeEvent } from "../src/transcript.ts";
import { SessionControl } from "../src/control.ts";
import { watchSession } from "../src/watch.ts";

test("SSH arguments enforce verified host keys, no forwarding and safely quote remote paths", () => {
  const args = sshArgs({ host: "user@remote", remoteCli: "/home/user/a b's/cli.ts" }, "list");
  assert.ok(args.includes("StrictHostKeyChecking=yes"));
  assert.ok(args.includes("BatchMode=yes"));
  assert.ok(args.includes("ClearAllForwardings=yes"));
  assert.equal(args.at(-1), "'node' '--experimental-strip-types' '/home/user/a b'\\''s/cli.ts' 'list'");
  assert.equal(shellQuote("a;b"), "'a;b'");
  assert.throws(() => sshArgs({ host: "-oProxyCommand=x", remoteCli: "/cli.ts" }, "list"));
  assert.throws(() => sshArgs({ host: "remote", remoteCli: "relative" }, "list"));
  assert.throws(() => sshArgs({ host: "remote", remoteCli: "/cli.ts" }, "relay", "bad"));
});

test("real stdio relay carries discovery, history, control, events and replay over child streams", { skip: process.platform !== "linux", timeout: 15000 }, async t => {
  const root = mkdtempSync(join(tmpdir(), "gsb-ssh-"));
  const registry = new SessionRegistry(join(root, "gentle-session-bridge", "sessions"));
  const life = createSessionLifecycle();
  const transcript = new Transcript(life.instanceId);
  const sent: string[] = [];
  const control = new SessionControl({ isIdle: () => true, hasPendingMessages: () => false,
    sendPrompt: text => { sent.push(text); }, abort: () => {} });
  control.setEnabled(true);
  const server = await IpcServer.start(life.instanceId, undefined, transcript, control);
  t.after(async () => { await server.close(); rmSync(root, { recursive: true, force: true }); });
  registry.publish(life, { sessionId: "remote-fixture", cwd: process.cwd(), model: null, status: "idle", transport: "unix" });
  const cli = fileURLToPath(new URL("../src/cli.ts", import.meta.url));
  // Replace only the network transport with a local shell. Execute the exact generated command.
  const bridge = new SshBridge({ host: "fixture", remoteCli: cli, remoteNode: process.execPath },
    args => spawn("sh", ["-c", args.at(-1)!], { env: { ...process.env, XDG_STATE_HOME: root }, stdio: ["pipe", "pipe", "pipe"] }));
  assert.equal((await bridge.list())[0]?.instanceId, life.instanceId);
  const a = await IpcClient.fromTransport(life.instanceId, bridge.openRelay(life.instanceId));
  t.after(() => a.close());
  const snapshot = await a.history();
  const events: BridgeEvent[] = [];
  assert.ok(await a.subscribe(snapshot.seq, event => events.push(event)));
  assert.equal((await a.sendPrompt("test", "remote-id")).code, "dispatched");
  transcript.message("end", { role: "user", content: "test", timestamp: 1 });
  await a.ping();
  assert.equal(events[0]?.seq, 1);
  a.close();
  transcript.agent(true);
  const b = await bridge.connect(life.instanceId);
  t.after(() => b.close());
  assert.equal((await b.sendPrompt("test", "remote-id")).code, "dispatched");
  assert.deepEqual(sent, ["test"]);
  const replay: BridgeEvent[] = [];
  assert.ok(await b.subscribe(1, event => replay.push(event)));
  await b.ping();
  assert.equal(replay[0]?.kind, "agent.start");
  assert.equal(replay[0]?.seq, 2);
});

test("watch reconnects with last cursor without replaying already delivered events", { skip: process.platform !== "linux", timeout: 10000 }, async t => {
  const life = createSessionLifecycle();
  const transcript = new Transcript(life.instanceId);
  const server = await IpcServer.start(life.instanceId, undefined, transcript);
  t.after(() => server.close());
  const { IpcClient } = await import("../src/ipc-client.ts");
  const abort = new AbortController();
  let connections = 0;
  let snapshots = 0;
  const received: number[] = [];
  await watchSession(async id => {
    const client = await IpcClient.connect(id);
    connections++;
    if (connections === 1) {
      const subscribe = client.subscribe.bind(client);
      client.subscribe = async (after, handler) => {
        const ok = await subscribe(after, handler);
        if (ok) {
          transcript.agent(true);
          // Ping is a barrier: the first event has been delivered before disconnection.
          await client.ping();
          client.close();
          transcript.agent(false);
        }
        return ok;
      };
    }
    return client;
  }, life.instanceId, undefined, {
    snapshot: async () => { snapshots++; },
    event: event => { received.push(event.seq); if (event.seq === 2) abort.abort(); },
  }, { retries: 3, delayMs: 10, signal: abort.signal });
  assert.equal(connections, 2);
  assert.equal(snapshots, 1);
  assert.deepEqual(received, [1, 2]);
});

test("watch reports initial failure locally and caps consecutive reconnect attempts", async () => {
  let attempts = 0;
  const connect = async () => { attempts++; throw new Error("connection refused"); };
  const sink = { snapshot: async () => {}, event: () => {} };
  await assert.rejects(watchSession(connect, "id", undefined, sink), /connection refused/);
  assert.equal(attempts, 1);
  attempts = 0;
  await assert.rejects(watchSession(connect, "id", undefined, sink, { retries: 2, delayMs: 1 }), /connection refused/);
  assert.equal(attempts, 3);
});

test("portable SSH client validates POSIX discovery and UTF-8 prompt frames through child stdio", { timeout: 10000 }, async t => {
  const life = createSessionLifecycle();
  const record = { ...life, schemaVersion: 1, protocolVersion: 1, pid: 42,
    processIdentity: "00000000-0000-4000-8000-000000000000:1", sessionId: "portable-fixture",
    cwd: "/home/remote/project", model: null, status: "idle", updatedAt: life.startedAt,
    transport: "unix", processState: "running" };
  const text = "Hola desde el cliente: áéíóú ñ — 日本語 🚀; 'quotes'";
  const fixture = `
    import { createInterface } from "node:readline";
    import { SessionControl } from ${JSON.stringify(new URL("../src/control.ts", import.meta.url).href)};
    const instanceId = process.argv[1];
    let idle = true;
    const rows = [];
    const control = new SessionControl({
      isIdle: () => idle,
      hasPendingMessages: () => false,
      sendPrompt: text => { rows.push({ kind: "message", id: "row", phase: "complete", message: { role: "user", content: text } }); idle = false; },
      abort: () => { idle = true; }
    });
    control.setEnabled(true);
    const send = value => process.stdout.write(JSON.stringify(value) + "\\n");
    for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
      const q = JSON.parse(line);
      if (q.type === "hello") send({ type: "hello_ok", version: 1, instanceId });
      else if (q.type === "ping") send({ type: "pong", id: q.id });
      else if (q.type === "send_prompt" || q.type === "abort") send(control.handle(q));
      else if (q.type === "snapshot") send({ type: "snapshot_ok", id: q.id, seq: 0, count: rows.length, status: idle ? "idle" : "working" });
      else if (q.type === "history_item") send({ type: "history_item_ok", id: q.id, index: q.index, row: rows[q.index] });
      else throw new Error("Unexpected fixture request");
    }
  `;
  const children: ReturnType<typeof spawn>[] = [];
  const bridge = new SshBridge({ host: "alias", remoteCli: "/home/remote/project/src/cli.ts" }, args => {
    const list = args.at(-1)?.endsWith("'list'");
    const child = spawn(process.execPath, ["--experimental-strip-types", "--input-type=module", "-e",
      list ? "console.log(" + JSON.stringify(JSON.stringify([record])) + ")" : fixture, life.instanceId],
      { stdio: ["pipe", "pipe", "pipe"] });
    children.push(child);
    return child;
  });
  t.after(() => { for (const child of children) if (child.exitCode === null && child.signalCode === null) child.kill(); });
  const listed = await bridge.list();
  assert.equal(listed[0]?.cwd, record.cwd);
  const client = await bridge.connect(life.instanceId);
  t.after(() => client.close());
  await client.ping();
  const receipt = await client.sendPrompt(text, "unicode-test");
  assert.equal(receipt.code, "dispatched");
  assert.deepEqual(await client.sendPrompt(text, "unicode-test"), receipt);
  assert.equal((await client.sendPrompt(text + " conflict", "unicode-test")).code, "id_conflict");
  const snapshot = await client.history();
  assert.equal(snapshot.rows.length, 1);
  assert.deepEqual(snapshot.rows[0], { kind: "message", id: "row", phase: "complete", message: { role: "user", content: text } });
  assert.equal((await client.abort("abort-test")).code, "abort_requested");
  client.close();
});

test("raw relay forwards binary frames in both directions without negotiating", { timeout: 5000 }, async () => {
  const { Duplex } = await import("node:stream");
  const input = new PassThrough();
  const output = new PassThrough();
  const requests = new PassThrough();
  const responses = new PassThrough();
  const socket = Duplex.from({ readable: responses, writable: requests });
  const running = relayTransport(socket, input, output);
  const first = new Promise<Buffer>(resolve => requests.once("data", resolve));
  input.write(Buffer.from([0, 1, 10, 255]));
  assert.deepEqual(await first, Buffer.from([0, 1, 10, 255]));
  const second = new Promise<Buffer>(resolve => output.once("data", resolve));
  responses.write(Buffer.from([255, 10, 0]));
  assert.deepEqual(await second, Buffer.from([255, 10, 0]));
  // Duplex.from treats premature destroy as an AbortError. Close both
  // halves normally to test a successful relay rather than cancellation.
  input.end();
  responses.end();
  await running;
  input.destroy(); output.destroy(); requests.destroy(); responses.destroy();
});

test("raw relay propagates a transport abort rather than reporting success", { timeout: 5000 }, async () => {
  const { Duplex } = await import("node:stream");
  const input = new PassThrough();
  const output = new PassThrough();
  const requests = new PassThrough();
  const responses = new PassThrough();
  const socket = Duplex.from({ readable: responses, writable: requests });
  try {
    const running = relayTransport(socket, input, output);
    const rejected = assert.rejects(running, { code: "ABORT_ERR" });
    socket.destroy();
    await rejected;
  } finally {
    input.destroy(); output.destroy(); requests.destroy(); responses.destroy();
  }
});
