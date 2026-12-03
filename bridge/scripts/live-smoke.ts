import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";
import { IpcClient } from "../src/ipc-client.ts";
import { SessionRegistry, type DiscoveredSession } from "../src/registry.ts";
import { isObject } from "../src/protocol.ts";
import type { Connector } from "../src/watch.ts";
import type { BridgeEvent, HistoryRow } from "../src/transcript.ts";

function messageTexts(row: HistoryRow, role: "user" | "assistant"): string[] {
  if (row.kind !== "message" || row.phase !== "complete" || !isObject(row.message) || row.message.role !== role) return [];
  const content = row.message.content;
  if (typeof content === "string") return [content];
  return Array.isArray(content) ? content.flatMap(part => isObject(part) && part.type === "text" && typeof part.text === "string" ? [part.text] : []) : [];
}
function matchesPrompt(row: HistoryRow, text: string): boolean {
  return messageTexts(row, "user").some(part => part === text);
}
function matchesReply(row: HistoryRow, token: string): boolean {
  return messageTexts(row, "assistant").join("").includes(token);
}

/** Select only non-suspended runtimes; do not guess among several. */
export function selectLiveSession(records: readonly DiscoveredSession[], instanceId?: string): DiscoveredSession {
  const sessions = records.filter((entry) => entry.transport !== undefined);
  const candidates = sessions.filter((entry) => entry.processState !== "suspended");
  const selected = instanceId ? sessions.find((entry) => entry.instanceId === instanceId)
    : candidates.length === 1 ? candidates[0] : undefined;
  if (selected?.processState === "suspended") {
    throw new Error(`Session ${selected.instanceId} is suspended (PID ${selected.pid}); resume it first`);
  }
  if (!selected) {
    const suspended = sessions.filter(s => s.processState === "suspended");
    throw new Error("Select an available session using its instanceId. Candidate IDs: " +
      (candidates.map(s => s.instanceId).join(", ") || "(none)") +
      "; suspended IDs: " + (suspended.map(s => s.instanceId).join(", ") || "(none)"));
  }
  return selected;
}

export interface SmokeTransport { list(): Promise<DiscoveredSession[]>; connect: Connector }
export async function liveSmoke(instanceId: string | undefined, prompt: boolean, remote?: SmokeTransport): Promise<void> {
  const transport = remote ?? { list: async () => new SessionRegistry().list(), connect: IpcClient.connect };
  const sessions = await transport.list();
  const selected = selectLiveSession(sessions, instanceId);
  for (const session of sessions) {
    if (session.transport !== undefined && session.processState === "suspended") {
      console.log(`SKIP: suspended session ${session.instanceId} (PID ${session.pid})`);
    }
  }
  if (selected.status !== "idle") throw new Error("The selected session must be idle; do not interact with it during the smoke test");
  if (prompt && !instanceId) throw new Error("Write test requires an explicit instance ID");
  const id = selected.instanceId;
  const clients: IpcClient[] = [];
  const connect = async (): Promise<IpcClient> => {
    const client = await transport.connect(id);
    clients.push(client);
    return client;
  };
  try {
    const a = await connect(), b = await connect();
    const pings = await Promise.all([a.ping(), b.ping()]);
    assert.notEqual(pings[0], pings[1]);
    console.log("PASS: discovery, protocol negotiation, concurrent ping");
    const [sa, sb] = await Promise.all([a.history(), b.history()]);
    assert.equal(sa.status, "idle");
    assert.deepEqual(sa, sb, "Snapshots differ; keep the TUI idle while running this check");
    assert.equal(new Set(sa.rows.map(row => row.kind + ":" + row.id)).size, sa.rows.length, "Duplicate snapshot row IDs");
    console.log(`PASS: identical snapshots (${sa.rows.length} rows, seq ${sa.seq})`);
    const eventsA: BridgeEvent[] = [], eventsB: BridgeEvent[] = [];
    let disconnected = false;
    a.onClose(() => { disconnected = true; });
    b.onClose(() => { disconnected = true; });
    const collect = (events: BridgeEvent[]) => (event: BridgeEvent): void => {
      if (events.length >= 4096) throw new Error("Smoke-test event limit exceeded");
      events.push(event);
    };
    const subscriptions = await Promise.all([
      a.subscribe(sa.seq, collect(eventsA)),
      b.subscribe(sb.seq, collect(eventsB)),
    ]);
    assert.ok(subscriptions.every(Boolean), "Could not establish both event subscriptions");
    console.log("PASS: concurrent subscriptions");
    if (prompt) {
      // Unique, harmless prompt: no tools, no files, no destructive commands.
      const requestId = randomUUID();
      const token = `BRIDGE-SMOKE-${requestId}`;
      const text = `UTF-8 check: áéíóú ñ — 日本語 🚀. Reply with exactly ${token} and do not use tools.`;
      console.log(`Submitting one real model prompt (request ${requestId})`);
      const receipt = await a.sendPrompt(text, requestId);
      assert.equal(receipt.code, "dispatched", "Enable control in the TUI and ensure the session is idle");
      const retry = await b.sendPrompt(text, requestId);
      assert.deepEqual(retry, receipt, "Retry did not return the original receipt");
      const conflict = await b.sendPrompt(text + " conflict", requestId);
      assert.equal(conflict.code, "id_conflict");
      console.log("PASS: real prompt dispatch, identical retry and conflicting ID rejection");
      const deadline = Date.now() + 120000;
      const ended = (events: BridgeEvent[]): boolean => events.some(e => e.kind === "agent.end");
      while (!ended(eventsA) || !ended(eventsB)) {
        if (disconnected) throw new Error("Client disconnected during the live turn; inspect the TUI");
        if (Date.now() >= deadline) throw new Error("Timed out waiting for the agent to finish; inspect the TUI, do not automatically resend");
        await delay(100);
      }
      // Compare up to the first completed turn; the user must not send unrelated input.
      const turn = (events: BridgeEvent[]): BridgeEvent[] => events.slice(0, events.findIndex(e => e.kind === "agent.end") + 1);
      assert.deepEqual(turn(eventsA), turn(eventsB), "Clients received different live events");
      assert.ok(eventsA.some(e => e.kind === "message.end" && isObject(e.data) && e.data.kind === "message" && matchesPrompt(e.data as unknown as HistoryRow, text)), "No authoritative user message event");
      const c = await connect();
      const final = await c.history();
      assert.equal(final.rows.filter(row => matchesPrompt(row, text)).length, 1, "Test prompt was missing, corrupted or duplicated in authoritative history");
      const promptIndex = final.rows.findIndex(row => matchesPrompt(row, text));
      assert.ok(final.rows.slice(promptIndex + 1).some(row => matchesReply(row, token)), "No completed assistant reply with the expected test token; inspect the TUI/model");
      assert.ok(turn(eventsA).some(e => e.kind === "message.end" && isObject(e.data) && e.data.kind === "message" && matchesReply(e.data as unknown as HistoryRow, token)), "No completed assistant reply in live events");
      console.log("PASS: exact Unicode prompt preserved and expected assistant reply received");
      assert.equal(final.status, "idle");
      const last = turn(eventsA).at(-1)?.seq;
      assert.ok(last !== undefined);
      assert.ok(final.seq >= last);
      // Reconnect with a recent cursor; compare the retained suffix on a new connection.
      const suffix = turn(eventsA).slice(-1);
      const replay: BridgeEvent[] = [];
      assert.ok(await c.subscribe(last - 1, collect(replay)), "Recent event not replayable");
      await c.ping();
      assert.deepEqual(replay.slice(0, 1), suffix);
      console.log("PASS: matching live events, exactly one prompt in authoritative history, reconnect replay");
      console.log("Check the original TUI visually: the test prompt should appear once.");
    }
    a.close();
    await b.ping();
    const reconnected = await connect();
    await reconnected.ping();
    assert.ok((await transport.list()).some(entry => entry.instanceId === id), "Host disappeared after client disconnect");
    console.log("PASS: independent disconnect, reconnect and host still registered");
  } finally {
    for (const client of clients) client.close();
  }
}
