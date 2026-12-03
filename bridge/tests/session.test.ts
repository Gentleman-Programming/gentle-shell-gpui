import assert from "node:assert/strict";
import { test } from "node:test";
import { createSessionLifecycle } from "../src/session.ts";

test("each runtime receives a distinct identity and valid timestamp", () => {
  const first = createSessionLifecycle();
  const second = createSessionLifecycle();
  assert.notEqual(first.instanceId, second.instanceId);
  assert.match(first.instanceId, /^[0-9a-f-]{36}$/);
  assert.ok(Number.isFinite(Date.parse(first.startedAt)));
  assert.ok(Object.isFrozen(first));
});
