import assert from "node:assert/strict";
import { test } from "node:test";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { registerBridge } from "../src/index.ts";
import { SessionRegistry } from "../src/registry.ts";
import { IpcClient } from "../src/ipc-client.ts";
import { describeInstallation, readInstallation, writeInstallation } from "../src/installation.ts";

test("publishes lifecycle, model and agent status with Unix transport", { skip: process.platform !== "linux" }, async (t) => {
  const root = mkdtempSync(join(tmpdir(), "gsb-extension-"));
  const registry = new SessionRegistry(join(root, "sessions"));
  const notices: string[] = [];
  let sessionId = "first";
  let idle = true;
  let aborted = 0;
  const prompts: string[] = [];
  const ctx = {
    isIdle: () => idle, hasPendingMessages: () => false, abort: () => { aborted++; },
    hasUI: true, cwd: process.cwd(), model: { provider: "provider", id: "model" },
    sessionManager: { getSessionId: () => sessionId, getBranch: () => [] },
    ui: { notify: (message: string) => { notices.push(message); } },
  };
  type Handler = (event: unknown, context: typeof ctx) => void | Promise<void>;
  type Command = (args: string, context: typeof ctx) => Promise<void>;
  const events = new Map<string, Handler>();
  const commands = new Map<string, Command>();
  const host = {
    sendUserMessage: (text: string) => { prompts.push(text); },
    on: (name: string, handler: Handler) => events.set(name, handler),
    registerCommand: (name: string, options: { handler: Command }) => commands.set(name, options.handler),
  };
  const locator = join(root, "installation", "installation.json");
  registerBridge(host as unknown as ExtensionAPI, () => registry, (active) => {
    writeInstallation(describeInstallation(active.directory), locator);
  });
  assert.deepEqual([...events.keys()], ["session_start", "session_shutdown", "agent_start", "agent_end", "message_start", "message_update", "message_end", "tool_execution_start", "tool_execution_update", "tool_execution_end", "session_tree", "session_compact", "model_select", "after_provider_response", "ui_prompt_start", "ui_prompt_end"]);
  const command = commands.get("gentle-session-bridge");
  assert.ok(command);
  const emit = async (name: string, event: unknown = {}) => { const handler = events.get(name); assert.ok(handler); await handler(event, ctx); };
  t.after(async () => {
    try { await emit("session_shutdown"); }
    finally { rmSync(root, { recursive: true, force: true }); }
  });
  await emit("session_start");
  assert.equal(readInstallation(locator)?.registry, registry.directory);
  const first = registry.list()[0];
  assert.ok(first);
  assert.equal(first.sessionId, "first");
  assert.equal(first.status, "idle");
  assert.equal(first.transport, "unix");
  const client = await IpcClient.connect(first.instanceId);
  t.after(() => client.close());
  assert.ok(await client.ping());
  const capabilities = await client.advanced({ type: "advanced", id: "caps", action: "state" });
  assert.equal(capabilities.ok, true);
  assert.equal((capabilities.data as { model: string }).model, "provider/model");

  // The desktop process uses the actual registry, even when its XDG
  // environment differs. It attaches to the existing runtime, read-only.
  const cli = fileURLToPath(new URL("../src/cli.ts", import.meta.url));
  const env = { ...process.env, GENTLE_BRIDGE_DESKTOP_REGISTRY: registry.directory };
  const listed = JSON.parse(execFileSync(process.execPath,
    ["--experimental-strip-types", cli, "desktop-list"], { env, encoding: "utf8", timeout: 10000 }));
  assert.equal(listed.version, 1);
  assert.deepEqual(listed.sessions.map((row: { instanceId: string }) => row.instanceId), [first.instanceId]);
  const helper = spawn(process.execPath,
    ["--experimental-strip-types", cli, "desktop-attach", first.instanceId],
    { env, stdio: ["pipe", "pipe", "inherit"] });
  const lines = createInterface({ input: helper.stdout });
  t.after(() => { lines.close(); if (helper.exitCode === null) helper.kill(); });
  const exited = once(helper, "exit");
  const [line] = await once(lines, "line", { signal: AbortSignal.timeout(10000) });
  assert.deepEqual(JSON.parse(String(line)), { version: 1, type: "attached", instanceId: first.instanceId });
  helper.stdin.end();
  const [exitCode] = await Promise.race([
    exited,
    new Promise<never>((_, reject) => {
      setTimeout(() => reject(new Error("Desktop detach timed out")), 10000).unref();
    }),
  ]);
  assert.equal(exitCode, 0);
  lines.close();
  assert.ok(await client.ping());
  assert.deepEqual(prompts, []);

  const initial = await client.history();
  assert.equal(initial.rows.length, 0);

  // A read-only desktop stream never sends prompts even when control is enabled.
  const watcher = spawn(process.execPath,
    ["--experimental-strip-types", cli, "desktop-watch-live", first.instanceId],
    { env, stdio: ["pipe", "pipe", "inherit"] });
  const watchLines = createInterface({ input: watcher.stdout });
  const iterator = watchLines[Symbol.asyncIterator]();
  const watchExited = once(watcher, "exit");
  t.after(() => { watchLines.close(); if (watcher.exitCode === null) watcher.kill(); });
  const nextFrame = async (): Promise<Record<string, unknown>> => {
    const result = await Promise.race([
      iterator.next(),
      new Promise<never>((_, reject) => {
        setTimeout(() => reject(new Error("Desktop watch frame timed out")), 10000).unref();
      }),
    ]);
    assert.equal(result.done, false);
    const frame = JSON.parse(result.value) as Record<string, unknown>;
    assert.equal(frame.version, 1);
    assert.equal(frame.instanceId, first.instanceId);
    return frame;
  };
  assert.deepEqual(await nextFrame(), { type: "snapshot_begin", seq: initial.seq, status: "idle", count: 0, version: 1, instanceId: first.instanceId });
  assert.equal((await nextFrame()).type, "snapshot_end");
  assert.equal((await nextFrame()).type, "heartbeat");
  assert.deepEqual(prompts, []);

  const received: string[] = [];
  const desktopSend = async (id: string, text: string | number): Promise<Record<string, unknown>> => {
    const child = spawn(process.execPath, ["--experimental-strip-types", cli, typeof text === "number" ? "desktop-abort" : "desktop-prompt", first.instanceId],
      { env, stdio: ["pipe", "pipe", "inherit"] });
    const chunks: Buffer[] = [];
    child.stdout.on("data", (chunk: Buffer) => chunks.push(chunk));
    child.stdin.end(JSON.stringify(typeof text === "number" ? { version: 1, type: "abort_turn", id, turn: text } : { version: 1, type: "send_prompt", id, text }));
    const timer = setTimeout(() => child.kill(), 15000);
    try {
      const [code] = await once(child, "close");
      assert.equal(code, 0);
      const result = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
      assert.equal(result.version, 1);
      assert.equal(result.instanceId, first.instanceId);
      assert.equal(result.id, id);
      assert.equal(result.action, typeof text === "number" ? "abort_turn" : "send_prompt");
      return result;
    } finally { clearTimeout(timer); }
  };
  // No enable command is needed for the first prompt.
  assert.equal((await desktopSend("prompt-1", "from cli")).code, "dispatched");
  assert.equal((await desktopSend("prompt-1", "from cli")).code, "dispatched");
  assert.deepEqual(prompts, ["from cli"]);
  assert.equal((await client.history()).rows.length, 0);
  assert.ok(await client.subscribe(initial.seq, (event) => received.push(event.kind)));
  idle = false;
  await emit("agent_start");
  assert.equal((await desktopSend("wrong-turn", 2)).code, "stale_turn");
  assert.equal((await desktopSend("abort-1", 1)).code, "abort_requested");
  assert.equal((await desktopSend("abort-1", 1)).code, "abort_requested");
  assert.equal((await desktopSend("abort-2", 1)).code, "already_stopping");
  assert.equal(aborted, 1);
  assert.equal(registry.list()[0]?.status, "working");
  await emit("model_select", { model: { provider: "new", id: "model" } });
  assert.equal(registry.list()[0]?.model, "new/model");
  ctx.model = { provider: "new", id: "model" };
  await emit("message_start", { message: { role: "user", content: "hello", timestamp: 1 } });
  await emit("message_end", { message: { role: "user", content: "hello", timestamp: 1 } });
  idle = true;
  await emit("agent_end");
  await client.ping();
  assert.deepEqual(received, ["agent.start", "message.start", "message.end", "history.reset", "agent.end"]);
  assert.equal(registry.list()[0]?.status, "idle");

  // The desktop must see the events in order, then a fresh snapshot when
  // the selected history changes. The other IPC client remains connected.
  const kinds: unknown[] = [];
  let sawReset = false;
  let resynced = false;
  for (let i = 0; i < 16; i++) {
    const frame = await nextFrame();
    if (frame.type === "event") {
      kinds.push(frame.kind);
      if (frame.kind === "history.reset") sawReset = true;
    }
    if (sawReset && frame.type === "snapshot_end") { resynced = true; break; }
  }
  assert.deepEqual(kinds.slice(0, 4), ["agent.start", "message.start", "message.end", "history.reset"]);
  assert.ok(resynced);
  watcher.stdin.end();
  const [watchExitCode] = await Promise.race([
    watchExited,
    new Promise<never>((_, reject) => {
      setTimeout(() => reject(new Error("Desktop watch detach timed out")), 10000).unref();
    }),
  ]);
  assert.equal(watchExitCode, 0);
  assert.ok(await client.ping());
  assert.equal(registry.list()[0]?.instanceId, first.instanceId);
  assert.deepEqual(prompts, ["from cli"]);

  await command("disable", ctx);
  assert.equal((await desktopSend("after-disable", "blocked")).code, "disabled");
  assert.deepEqual(prompts, ["from cli"]);
  await command("", ctx);
  await emit("session_shutdown");
  assert.deepEqual(registry.list(), []);
  assert.equal(readInstallation(locator)?.registry, registry.directory);
  await assert.rejects(IpcClient.connect(first.instanceId));
  sessionId = "second";
  await emit("session_start");
  assert.equal(registry.list()[0]?.sessionId, "second");
  assert.notEqual(registry.list()[0]?.instanceId, first.instanceId);
  const second = await IpcClient.connect(registry.list()[0]!.instanceId);
  try { assert.equal((await second.sendPrompt("new session", "new")).code, "dispatched"); assert.deepEqual(prompts, ["from cli", "new session"]); } finally { second.close(); }
  await emit("session_shutdown");
  await command("", ctx);
  await command("", { ...ctx, hasUI: false });
  assert.deepEqual(notices, [
    "Gentle Session Bridge: external control disabled",
    "Gentle Session Bridge: active; discovery enabled; external control disabled; transport unix; protocol v1",
    "Gentle Session Bridge: inactive; discovery unavailable; transport disabled; protocol v1",
  ]);
});
