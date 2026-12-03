import assert from "node:assert/strict";
import { test } from "node:test";
import { DESKTOP_MAX_ROWS, desktopFrame, eventFrame, writeSnapshot } from "../src/desktop-watch.ts";
import type { HistoryRow } from "../src/transcript.ts";

test("desktop snapshots are framed per row, ordered, versioned and bounded", async () => {
  const rows: HistoryRow[] = [
    { kind: "message", id: "m1", phase: "complete", message: { role: "user", content: "hola\nmundo 🌎" } },
    { kind: "message", id: "m2", phase: "streaming", message: { role: "assistant", content: "hola" } },
  ];
  const lines: string[] = [];
  await writeSnapshot("agent", { seq: 8, status: "working", rows, turn: 2 }, async line => { lines.push(line); });
  assert.deepEqual(lines.map(line => JSON.parse(line)), [
    { type: "snapshot_begin", seq: 8, status: "working", count: 2, turn: 2, version: 1, instanceId: "agent" },
    { type: "snapshot_row", index: 0, row: rows[0], version: 1, instanceId: "agent" },
    { type: "snapshot_row", index: 1, row: rows[1], version: 1, instanceId: "agent" },
    { type: "snapshot_end", seq: 8, version: 1, instanceId: "agent" },
  ]);
  assert.equal(lines.every(line => line.split("\n").length === 2), true);
  const count = lines.length;
  await assert.rejects(writeSnapshot("agent", { seq: 0, status: "idle", rows: Array.from({ length: DESKTOP_MAX_ROWS + 1 }, () => rows[0]!) },
    async line => { lines.push(line); }), /row limit/);
  assert.equal(lines.length, count);
  assert.throws(() => desktopFrame("agent", { type: "event", data: "x".repeat(65536) }), /Oversized/);
});

test("desktop events cannot cross instances", () => {
  const event = { type: "event" as const, instanceId: "agent", seq: 9, kind: "history.reset", data: {} };
  assert.deepEqual(JSON.parse(eventFrame("agent", event)), { ...event, version: 1 });
  assert.throws(() => eventFrame("other", event), /Wrong desktop event instance/);
});
