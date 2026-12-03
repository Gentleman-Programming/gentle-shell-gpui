import assert from "node:assert/strict";
import { test } from "node:test";
import { Transcript, REPLAY_LIMIT, type BridgeEvent } from "../src/transcript.ts";
import { createSessionLifecycle } from "../src/session.ts";
import { IpcServer } from "../src/ipc-server.ts";
import { IpcClient } from "../src/ipc-client.ts";
const msg = (role: string, content: string, timestamp: number) => ({ role, content, timestamp });
const entry = (id: string, message: unknown) => ({ type: "message", id, message });

test("history and live messages use stable IDs, reconcile without duplicate rows", () => {
  const user = msg("user", "hello", 1);
  const transcript = new Transcript("instance", [entry("a", user)]);
  const initial = transcript.snapshot();
  transcript.message("start", msg("assistant", "", 2));
  transcript.message("update", msg("assistant", "hel", 2));
  const complete = msg("assistant", "hello", 2);
  transcript.message("end", complete);
  const before = transcript.snapshot();
  assert.equal(before.rows.length, 2);
  assert.equal(before.rows[1]?.phase, "complete");
  const events = transcript.replay(initial.seq);
  assert.equal(events?.length, 3);
  assert.equal(new Set(events?.map(e => (e.data as {id: string}).id)).size, 1);
  transcript.reconcile([entry("a", user), entry("b", complete)]);
  assert.deepEqual(transcript.snapshot(), before);
  transcript.reconcile([entry("a", user)]);
  assert.equal(transcript.snapshot().rows.length, 1);
  assert.equal(transcript.replay(before.seq)?.[0]?.kind, "history.reset");
});

test("bounded event replay detects gaps; large payloads explicitly marked", () => {
  const transcript = new Transcript("instance");
  for (let i = 0; i < REPLAY_LIMIT + 1; i++) transcript.agent(true);
  assert.equal(transcript.replay(0), null);
  const seq = transcript.snapshot().seq;
  transcript.message("end", msg("user", "x".repeat(100000), 1));
  assert.equal((transcript.replay(seq)?.[0]?.data as { message: { truncated: boolean } }).message.truncated, true);
});

test("snapshot cursor closes race with live events and two clients see identical sequences", { skip: process.platform !== "linux", timeout: 10000 }, async (t) => {
  const id = createSessionLifecycle().instanceId;
  const transcript = new Transcript(id, [entry("a", msg("user", "original", 1))]);
  const server = await IpcServer.start(id, undefined, transcript);
  t.after(() => server.close());
  const [a, b] = await Promise.all([IpcClient.connect(id), IpcClient.connect(id)]);
  t.after(() => { a.close(); b.close(); });
  const [sa, sb] = await Promise.all([a.history(), b.history()]);
  assert.deepEqual(sa, sb);
  transcript.agent(true);
  const eventsA: BridgeEvent[] = [], eventsB: BridgeEvent[] = [];
  assert.ok(await a.subscribe(sa.seq, (event) => eventsA.push(event)));
  assert.ok(await b.subscribe(sb.seq, (event) => eventsB.push(event)));
  transcript.message("start", msg("assistant", "", 2));
  transcript.message("update", msg("assistant", "stream", 2));
  transcript.tool("start", { toolCallId: "tool1", toolName: "read" });
  transcript.tool("end", { toolCallId: "tool1", result: "ok" });
  await Promise.all([a.ping(), b.ping()]);
  assert.deepEqual(eventsA, eventsB);
  assert.deepEqual(eventsA.map(e => e.seq), [1, 2, 3, 4, 5]);
  a.close();
  transcript.message("end", msg("assistant", "stream done", 2));
  const c = await IpcClient.connect(id);
  t.after(() => c.close());
  const replay: BridgeEvent[] = [];
  assert.ok(await c.subscribe(5, (event) => replay.push(event)));
  await c.ping();
  assert.deepEqual(replay.map(e => e.seq), [6]);
  assert.equal(replay[0]?.kind, "message.end");
});

test("compaction preserves the current streaming message identity", () => {
  const transcript = new Transcript("instance");
  transcript.message("start", msg("assistant", "", 3));
  const id = transcript.snapshot().rows[0]?.id;
  transcript.reconcile([], true, true);
  transcript.message("update", msg("assistant", "still streaming", 3));
  assert.equal(transcript.snapshot().rows.length, 1);
  assert.equal(transcript.snapshot().rows[0]?.id, id);
});

test("snapshot pages remain fixed when live messages arrive", { skip: process.platform !== "linux", timeout: 10000 }, async (t) => {
  const id = createSessionLifecycle().instanceId;
  const transcript = new Transcript(id, [entry("a", msg("user", "first", 1))]);
  const server = await IpcServer.start(id, undefined, transcript);
  t.after(() => server.close());
  const client = await IpcClient.connect(id);
  t.after(() => client.close());
  const snapshot = await client.history();
  for (let i = 0; i < REPLAY_LIMIT + 1; i++) transcript.agent(true);
  assert.equal(await client.subscribe(snapshot.seq, () => {}), false);
  const fresh = await client.history();
  assert.equal(fresh.rows.length, 1);
  assert.ok(await client.subscribe(fresh.seq, () => {}));
});
