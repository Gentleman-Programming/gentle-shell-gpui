import assert from "node:assert/strict";
import { test } from "node:test";
import { RemoteDialogs, sessionUsage, providerLimits, parsePlanLimits, type DialogResult } from "../src/remote-ui.ts";

test("session usage aggregates authoritative entry types and preserves unknown cost", () => {
  const usage = { input: 10, output: 2, cacheRead: 3, cacheWrite: 4, cost: { total: 0.2 } };
  assert.deepEqual(sessionUsage([
    { type: "message", message: { role: "assistant", usage } },
    { type: "usage", usage },
    { type: "message", message: { role: "toolResult", usage } },
    { type: "compaction", usage },
    { type: "branch_summary", usage },
    { type: "message", message: { role: "user", usage } },
  ]), { input: 50, output: 10, cacheRead: 15, cacheWrite: 20, cost: 1 });
  assert.equal(sessionUsage([{ type: "usage", usage: { input: 1 } }])?.cost, null);
  assert.equal(sessionUsage([]), null);
});

test("provider limits use reported window lengths and do not invent absent values", () => {
  assert.deepEqual(providerLimits("openai-codex", {
    "x-codex-primary-used-percent": "42", "x-codex-primary-window-minutes": "10080",
    "x-codex-primary-reset-at": "1800000000", "x-codex-secondary-window-minutes": "0",
    "x-codex-secondary-used-percent": "0",
  }), [{ provider: "openai-codex", label: "7d", percent: 42, resetAt: 1800000000000 }]);
  assert.deepEqual(providerLimits("anthropic", { "anthropic-ratelimit-unified-5h-utilization": "0.25" }),
    [{ provider: "anthropic", label: "5h", percent: 25 }]);
  assert.deepEqual(providerLimits("openai-codex", { "x-codex-primary-used-percent": "" }), []);
  assert.deepEqual(parsePlanLimits([{ provider: "x", label: "bad", percent: 101 }]), []);
});

test("cooperative dialog only accepts a matching ID and valid response once", () => {
  let enabled = true;
  const dialogs = new RemoteDialogs(() => enabled);
  const replies: DialogResult[] = [];
  dialogs.request({ kind: "confirm", title: "Allow this action?", complete: (result: DialogResult) => replies.push(result) });
  const first = dialogs.pending!;
  assert.equal(dialogs.answer(JSON.stringify({ id: "wrong", value: true })), false);
  assert.equal(dialogs.answer(JSON.stringify({ id: first.id, value: "yes" })), false);
  assert.equal(dialogs.answer(JSON.stringify({ id: first.id, value: false })), true);
  assert.deepEqual(replies, [{ status: "answered", value: false }]);
  assert.equal(dialogs.answer(JSON.stringify({ id: first.id, value: true })), false);
  dialogs.request({ kind: "select", title: "Choose", options: ["one", "two"], complete: (result: DialogResult) => replies.push(result) });
  const second = dialogs.pending!;
  assert.equal(dialogs.answer(JSON.stringify({ id: second.id, value: "three" })), false);
  enabled = false;
  assert.equal(dialogs.answer(JSON.stringify({ id: second.id, value: "one" })), false);
  dialogs.cancel();
  assert.equal(dialogs.pending, null);
  assert.deepEqual(replies.at(-1), { status: "cancelled" });
});

test("aborted or competing dialog requests cancel without granting permission", () => {
  const dialogs = new RemoteDialogs(() => true);
  const replies: DialogResult[] = [];
  const signal = new AbortController();
  const complete = (result: DialogResult) => replies.push(result);
  dialogs.request({ kind: "input", title: "Text", signal: signal.signal, complete });
  dialogs.request({ kind: "confirm", title: "Other", complete });
  assert.equal(replies.length, 1);
  signal.abort();
  assert.equal(dialogs.pending, null);
  assert.deepEqual(replies, [{ status: "cancelled" }, { status: "cancelled" }]);
});
