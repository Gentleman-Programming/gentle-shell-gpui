import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtempSync, writeFileSync, readFileSync, mkdirSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { AdvancedControl, isAdvancedRequest, type Action, type AdvancedHost } from "../src/advanced.ts";
import { SessionControl } from "../src/control.ts";

function fixture(cwd: string) {
  let model = "provider/model", effort = "low", renamed = "", launches = 0, compactions = 0, trusted = true, idle = true;
  const control = new SessionControl({ isIdle: () => idle, hasPendingMessages: () => false, sendPrompt: () => {}, abort: () => {} });
  const host: AdvancedHost = {
    cwd, trusted: () => trusted, launchAvailable: () => true,
    state: () => ({ model, effort, levels: ["low", "high"], commands: ["name", "compact"], context: null,
      models: [{ provider: "provider", id: "model", name: "Model", reasoning: true }, { provider: "provider", id: "other", name: "Other", reasoning: true }] }),
    setModel: async key => { model = key; return true; },
    setEffort: value => { effort = value; },
    rename: value => { renamed = value; },
    compact: async () => { compactions++; },
    launch: async () => { launches++; },
  };
  const advanced = new AdvancedControl(host, () => control.isEnabled, () => control.reserveAdvanced());
  let seq = 0;
  const request = (action: Action, value?: string, id = String(++seq)) => advanced.handle({ type: "advanced", id, action, value });
  return { request, control, state: host.state, setTrusted: (v: boolean) => { trusted = v; },
    setIdle: (v: boolean) => { idle = v; }, renamed: () => renamed, launches: () => launches, compactions: () => compactions };
}

test("model and effort reflect host state; unsupported values, busy and disabled mutations are rejected", async () => {
  const f = fixture(process.cwd());
  assert.equal((await f.request("set_model", "provider/other")).ok, true);
  assert.equal(f.state().model, "provider/other");
  assert.equal((await f.request("set_effort", "high")).ok, true);
  assert.equal(f.state().effort, "high");
  assert.equal((await f.request("set_model", "unknown")).ok, false);
  assert.equal((await f.request("set_effort", "invalid")).ok, false);
  assert.equal((await f.request("rename", "New title")).ok, true);
  assert.equal(f.renamed(), "New title");
  assert.equal((await f.request("compact")).ok, true);
  assert.equal(f.compactions(), 1);
  f.setIdle(false);
  assert.equal((await f.request("set_effort", "low")).ok, false);
  f.setIdle(true);
  f.control.setEnabled(false);
  assert.equal((await f.request("rename", "blocked")).ok, false);
  assert.equal((await f.request("state")).ok, true);
});

test("launch receipts are deduplicated and trusted project is required", async () => {
  const f = fixture(process.cwd());
  assert.equal((await f.request("launch", undefined, "launch-id")).ok, true);
  assert.equal((await f.request("launch", undefined, "launch-id")).ok, true);
  assert.equal((await f.request("rename", "different", "launch-id")).ok, false);
  assert.equal(f.launches(), 1);
  f.setTrusted(false);
  assert.equal((await f.request("launch")).ok, false);
});

test("advanced reservation prevents prompts until release", () => {
  const f = fixture(process.cwd());
  const release = f.control.reserveAdvanced();
  assert.ok(release);
  assert.equal(f.control.handle({ type: "send_prompt", id: "one", text: "hello" }).code, "busy");
  assert.equal(f.control.reserveAdvanced(), undefined);
  release();
  assert.equal(f.control.handle({ type: "send_prompt", id: "two", text: "hello" }).code, "dispatched");
});

test("project browser and guarded edit reject traversal, symlinks and stale revisions", async t => {
  const parent = mkdtempSync(join(tmpdir(), "bridge-advanced-"));
  t.after(() => rmSync(parent, { recursive: true, force: true }));
  const root = join(parent, "project"); mkdirSync(root);
  writeFileSync(join(root, "text.txt"), "original");
  writeFileSync(join(parent, "outside.txt"), "outside");
  const f = fixture(root);
  assert.equal((await f.request("files", "")).ok, true);
  assert.equal((await f.request("read_file", "../outside.txt")).ok, false);
  if (process.platform !== "win32") {
    symlinkSync(join(parent, "outside.txt"), join(root, "link.txt"));
    assert.equal((await f.request("read_file", "link.txt")).ok, false);
  }
  const read = await f.request("read_file", "text.txt");
  assert.equal(read.ok, true);
  const data = read.data as { revision: string; text: string };
  assert.equal(data.text, "original");
  writeFileSync(join(root, "text.txt"), "concurrent");
  assert.equal((await f.request("write_file", JSON.stringify({ path: "text.txt", revision: data.revision, text: "new" }))).ok, false);
  assert.equal(readFileSync(join(root, "text.txt"), "utf8"), "concurrent");
  const current = (await f.request("read_file", "text.txt")).data as { revision: string };
  assert.equal((await f.request("write_file", JSON.stringify({ path: "text.txt", revision: current.revision, text: "new" }))).ok, true);
  assert.equal(readFileSync(join(root, "text.txt"), "utf8"), "new");
  f.setTrusted(false);
  assert.equal((await f.request("files", "")).ok, false);
});

test("Git inspection and explicit stage/unstage only operate in the workspace repository", async t => {
  try { execFileSync("git", ["--version"]); } catch { t.skip("Git unavailable"); return; }
  const root = mkdtempSync(join(tmpdir(), "bridge-git-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const git = (...args: string[]) => execFileSync("git", args, { cwd: root, encoding: "utf8" });
  git("init", "-q"); git("config", "user.name", "Test"); git("config", "user.email", "test@example.invalid");
  writeFileSync(join(root, "text.txt"), "original");
  git("add", "text.txt"); git("-c", "commit.gpgsign=false", "commit", "-qm", "initial");
  writeFileSync(join(root, "text.txt"), "new");
  const f = fixture(root);
  assert.equal((await f.request("git_status")).ok, true);
  assert.equal((await f.request("git_log")).ok, true);
  assert.equal((await f.request("git_diff")).ok, true);
  assert.equal((await f.request("git_stage", "text.txt")).ok, true);
  assert.equal(git("diff", "--cached", "--name-only").trim(), "text.txt");
  assert.equal((await f.request("git_unstage", "text.txt")).ok, true);
  assert.equal(git("diff", "--cached", "--name-only").trim(), "");
  assert.equal(readFileSync(join(root, "text.txt"), "utf8"), "new");
  mkdirSync(join(root, "sub"));
  assert.equal((await fixture(join(root, "sub")).request("git_status")).ok, false);
});

test("advanced protocol rejects arbitrary command names and malformed values", () => {
  assert.equal(isAdvancedRequest({ type: "advanced", id: "valid", action: "state" }), true);
  assert.equal(isAdvancedRequest({ type: "advanced", id: "valid", action: "shell", value: "anything" }), false);
  assert.equal(isAdvancedRequest({ type: "advanced", id: "valid", action: "set_model", value: "a".repeat(2049) }), false);
});
