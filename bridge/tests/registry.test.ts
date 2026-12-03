import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { mkdtempSync, rmSync, statSync, chmodSync, writeFileSync, readFileSync, existsSync, symlinkSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { createSessionLifecycle } from "../src/session.ts";
import { SessionRegistry, readProcessIdentity, type SessionMetadata } from "../src/registry.ts";

const linux = { skip: process.platform !== "linux" };
function fixture(t: TestContext): SessionRegistry {
  const root = mkdtempSync(join(tmpdir(), "gsb-test-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return new SessionRegistry(join(root, "sessions"));
}
const metadata: SessionMetadata = { sessionId: "conversation", cwd: process.cwd(), model: "provider/model", status: "idle" };

test("private registry publishes independent instances, updates and removes", linux, (t) => {
  const registry = fixture(t);
  const a = createSessionLifecycle();
  const b = createSessionLifecycle();
  registry.publish(a, metadata);
  registry.publish(b, metadata);
  assert.equal(registry.list().length, 2);
  assert.equal(statSync(registry.directory).mode & 0o777, 0o700);
  assert.equal(statSync(join(registry.directory, a.instanceId + ".json")).mode & 0o777, 0o600);
  registry.publish(a, { ...metadata, status: "working", model: "other/model" });
  const current = registry.list().find((r) => r.instanceId === a.instanceId);
  assert.equal(current?.status, "working");
  assert.equal(current?.model, "other/model");
  assert.equal(current?.processIdentity, readProcessIdentity(process.pid));
  registry.remove(a.instanceId);
  registry.remove(a.instanceId);
  assert.deepEqual(registry.list().map((r) => r.instanceId), [b.instanceId]);
});

test("reaps a stale identity even if the PID has been reused", linux, (t) => {
  const registry = fixture(t);
  const life = createSessionLifecycle();
  const record = registry.publish(life, metadata);
  const path = join(registry.directory, life.instanceId + ".json");
  writeFileSync(path, JSON.stringify({ ...record, processIdentity: "00000000-0000-4000-8000-000000000000:0" }));
  assert.deepEqual(registry.list(), []);
  assert.equal(existsSync(path), false);
});

test("malformed records and symlinks are ignored without touching their targets", linux, (t) => {
  const registry = fixture(t);
  const a = createSessionLifecycle();
  const b = createSessionLifecycle();
  const path = join(registry.directory, a.instanceId + ".json");
  writeFileSync(path, "{broken", { mode: 0o600 });
  symlinkSync(path, join(registry.directory, b.instanceId + ".json"));
  assert.deepEqual(registry.list(), []);
  assert.equal(readFileSync(path, "utf8"), "{broken");
  assert.throws(() => registry.remove("../outside"), /Invalid instance ID/);
});

test("rejects a registry readable by other users", linux, (t) => {
  const registry = fixture(t);
  chmodSync(registry.directory, 0o755);
  assert.throws(() => registry.list(), /private directory/);
});

test("ignores records readable by other users", linux, (t) => {
  const registry = fixture(t);
  const life = createSessionLifecycle();
  registry.publish(life, metadata);
  chmodSync(join(registry.directory, life.instanceId + ".json"), 0o644);
  assert.deepEqual(registry.list(), []);
});
