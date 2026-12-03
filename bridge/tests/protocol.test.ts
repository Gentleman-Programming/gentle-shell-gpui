import assert from "node:assert/strict";
import { test } from "node:test";
import { isHello, PROTOCOL_VERSION } from "../src/protocol.ts";

test("accepts supported hello", () => {
  assert.equal(isHello({ type: "hello", version: PROTOCOL_VERSION }), true);
});

test("rejects invalid and unsupported hello values", () => {
  for (const value of [null, undefined, [], "hello", {}, { type: "hello", version: 2 }, { type: "hello", version: "1" }, { type: "prompt", version: 1 }]) {
    assert.equal(isHello(value), false);
  }
});
