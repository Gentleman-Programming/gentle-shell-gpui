import assert from "node:assert/strict";
import { test } from "node:test";
import { SessionControl, CONTROL_TTL_MS, type ControlHost } from "../src/control.ts";
import { createSessionLifecycle } from "../src/session.ts";
import { IpcServer } from "../src/ipc-server.ts";
import { IpcClient } from "../src/ipc-client.ts";
import { Transcript } from "../src/transcript.ts";

function fixture() {
  let idle = true, pending = false, now = 0, aborts = 0;
  const sent: string[] = [];
  const host: ControlHost = {
    isIdle: () => idle,
    hasPendingMessages: () => pending,
    sendPrompt: text => { sent.push(text); },
    abort: () => { aborts++; },
  };
  const control = new SessionControl(host, () => now);
  return { control, sent, host, setIdle: (v: boolean) => { idle = v; }, setPending: (v: boolean) => { pending = v; },
    advance: (ms: number) => { now += ms; }, aborts: () => aborts };
}

test("default control, explicit revocation, duplicate protection and normal abort", () => {
  const f = fixture();
  const req = { type: "send_prompt", id: "a", text: "hello" } as const;
  assert.equal(f.control.isEnabled, true);
  f.control.setEnabled(false);
  assert.equal(f.control.handle(req).code, "disabled");
  f.control.setEnabled(true);
  assert.equal(f.control.handle(req).code, "disabled");
  const accepted = { ...req, id: "b" };
  assert.equal(f.control.handle(accepted).code, "dispatched");
  assert.equal(f.control.handle(accepted).code, "dispatched");
  assert.equal(f.control.handle({ ...accepted, text: "different" }).code, "id_conflict");
  assert.equal(f.control.handle({ ...req, id: "c" }).code, "busy");
  assert.equal(f.control.handle({ type: "abort", id: "pre" }).code, "busy");
  f.control.agentStarted(); f.setIdle(false);
  assert.equal(f.control.handle({ ...req, id: "d" }).code, "busy");
  assert.equal(f.control.handle({ type: "abort", id: "e" }).code, "abort_requested");
  assert.equal(f.control.handle({ type: "abort", id: "e" }).code, "abort_requested");
  assert.equal(f.aborts(), 1);
  f.control.agentEnded(); f.setIdle(true);
  f.setPending(true);
  assert.equal(f.control.handle({ ...req, id: "f" }).code, "busy");
  f.setPending(false);
  assert.equal(f.control.handle({ type: "abort", id: "g" }).code, "idle");
  assert.equal(f.control.handle({ ...req, id: "h" }).code, "dispatched");
  assert.deepEqual(f.sent, ["hello", "hello"]);
  f.control.close();
  assert.equal(f.control.handle({ ...req, id: "i" }).code, "disabled");
});

test("rejects command-like, empty, large prompts and requires local reset of unconfirmed dispatch", () => {
  const f = fixture(); f.control.setEnabled(true);
  for (const [i, text] of ["", " ", "/exit", " !ls", "x".repeat(17000)].entries()) {
    assert.equal(f.control.handle({ type: "send_prompt", id: String(i), text }).code, "invalid_prompt");
  }
  f.control.handle({ type: "send_prompt", id: "first", text: "intercepted" });
  assert.equal(f.control.clearUnconfirmed(), false);
  f.advance(31000);
  assert.equal(f.control.handle({ type: "send_prompt", id: "next", text: "next" }).code, "dispatch_uncertain");
  assert.equal(f.control.clearUnconfirmed(), true);
  assert.equal(f.control.handle({ type: "send_prompt", id: "next2", text: "next" }).code, "dispatched");
  f.control.agentEnded(); f.advance(CONTROL_TTL_MS);
  assert.equal(f.control.handle({ type: "send_prompt", id: "first", text: "intercepted" }).code, "dispatched");
});

test("two IPC clients race for one host; retries on a new connection do not duplicate prompts", { skip: process.platform !== "linux", timeout: 10000 }, async (t) => {
  const id = createSessionLifecycle().instanceId;
  const f = fixture(); f.control.setEnabled(true);
  const transcript = new Transcript(id);
  const server = await IpcServer.start(id, undefined, transcript, f.control);
  t.after(() => server.close());
  const [a,b] = await Promise.all([IpcClient.connect(id), IpcClient.connect(id)]);
  t.after(() => { a.close(); b.close(); });
  const [ra,rb] = await Promise.all([a.sendPrompt("alpha","alpha"), b.sendPrompt("beta","beta")]);
  const winner = ra.ok ? ra : rb;
  assert.equal(Number(ra.ok) + Number(rb.ok), 1);
  assert.equal(f.sent.length, 1);
  a.close();
  const c = await IpcClient.connect(id);
  t.after(() => c.close());
  assert.deepEqual(await c.sendPrompt(winner.id, winner.id), winner);
  assert.equal(f.sent.length, 1);
  assert.equal((await c.history()).rows.length, 0); // no speculative prompt append
  transcript.message("end", { role: "user", content: winner.id, timestamp: 1 });
  assert.equal((await b.history()).rows.length, 1);
  f.control.agentStarted(); f.setIdle(false);
  assert.equal((await c.abort("cancel")).code, "abort_requested");
  assert.equal((await b.abort("cancel")).code, "abort_requested");
  assert.equal(f.aborts(), 1);
});

test("a synchronous host failure cannot cause an automatic duplicate dispatch", () => {
  let calls = 0;
  const controller = new SessionControl({
    isIdle: () => true,
    hasPendingMessages: () => false,
    sendPrompt: () => { calls++; throw new Error("uncertain submission"); },
    abort: () => {},
  });
  controller.setEnabled(true);
  const request = { type: "send_prompt", id: "failure", text: "test" } as const;
  assert.equal(controller.handle(request).code, "host_error");
  assert.equal(controller.handle(request).code, "host_error");
  assert.equal(controller.handle({ ...request, id: "different" }).code, "busy");
  assert.equal(calls, 1);
});

test("revoking control prevents new prompts and aborts without changing cached receipts", () => {
  const f = fixture();
  f.control.setEnabled(true);
  const req = { type: "send_prompt", id: "one", text: "first" } as const;
  assert.equal(f.control.handle(req).code, "dispatched");
  f.control.agentStarted();
  f.setIdle(false);
  f.control.setEnabled(false);
  assert.equal(f.control.handle(req).code, "dispatched");
  assert.equal(f.control.handle({ type: "abort", id: "abort" }).code, "disabled");
  assert.equal(f.aborts(), 0);
  assert.equal(f.sent.length, 1);
});

test("guarded desktop abort cannot cancel a later turn or dispatch twice", () => {
  const f = fixture();
  f.control.agentStarted(); f.setIdle(false);
  f.control.setEnabled(false);
  assert.equal(f.control.handle({ type: "abort_turn", id: "off", turn: 1 }).code, "disabled");
  f.control.setEnabled(true);
  const first = { type: "abort_turn", id: "first", turn: 1 } as const;
  assert.equal(f.control.handle(first).code, "abort_requested");
  assert.equal(f.control.handle(first).code, "abort_requested");
  assert.equal(f.control.handle({ ...first, id: "other-client" }).code, "already_stopping");
  assert.equal(f.aborts(), 1);
  f.control.agentEnded(); f.setIdle(true);
  f.control.agentStarted(); f.setIdle(false);
  assert.equal(f.control.handle({ ...first, id: "late" }).code, "stale_turn");
  assert.equal(f.control.handle(first).code, "abort_requested"); // cached, no new side effect
  assert.equal(f.aborts(), 1);
  assert.equal(f.control.handle({ ...first, id: "current", turn: 2 }).code, "abort_requested");
  assert.equal(f.aborts(), 2);
});
