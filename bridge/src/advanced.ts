import { execFile } from "node:child_process";
import { lstat, realpath, opendir, open, mkdtemp, writeFile, rename, rm, chmod } from "node:fs/promises";
import { constants } from "node:fs";
import { createHash } from "node:crypto";
import { dirname, isAbsolute, relative, resolve, sep, join } from "node:path";
import { promisify } from "node:util";
import { isObject, isRequestId, MAX_FRAME_BYTES } from "./protocol.ts";
import { SESSION_READS, SESSION_WRITES, type SessionManagement } from "./session-management.ts";

const exec = promisify(execFile);
const MAX_TEXT = 12000;
export const ACTIONS = ["state", "set_model", "set_effort", "files", "read_file", "write_file", "git_status", "git_log", "git_diff", "git_branches", "git_stage", "git_unstage", "rename", "compact", "launch", "dialog_answer", "shell_agents", "shell_profiles", "providers", "profile_apply", "profile_clear", "refresh_credentials", "refresh_usage", "engram", ...SESSION_READS, ...SESSION_WRITES] as const;
export type Action = typeof ACTIONS[number];
export interface AdvancedRequest { type: "advanced"; id: string; action: Action; value?: string }
export interface AdvancedResult { type: "advanced_result"; id: string; action: Action; ok: boolean; data?: unknown; error?: string }
export function isAdvancedRequest(v: unknown): v is AdvancedRequest {
  return isObject(v) && v.type === "advanced" && isRequestId(v.id) &&
    typeof v.action === "string" && (ACTIONS as readonly string[]).includes(v.action) &&
    (v.value === undefined || (typeof v.value === "string" && Buffer.byteLength(v.value) <= (v.action === "write_file" || v.action === "dialog_answer" ? 32000 : 2048) && !v.value.includes("\0")));
}

export interface ModelChoice { provider: string; id: string; name: string; reasoning: boolean; contextWindow?: number }
export interface AdvancedHost {
  state(): { models: ModelChoice[]; model: string | null; effort: string | null; levels: string[]; commands: string[]; context: { tokens?: number | null; contextWindow?: number; percent?: number | null } | null; usage?: import("./remote-ui.ts").UsageTotals | null; planLimits?: import("./remote-ui.ts").PlanLimit[]; dialog?: import("./remote-ui.ts").PendingDialog | null; hostPrompt?: { kind: string; title?: string } | null };
  sessions?: SessionManagement;
  stateDetails?(): Promise<Partial<ReturnType<AdvancedHost["state"]>>>;
  extra?(action: Action, value?: string): Promise<unknown>;
  answerDialog?(value: string): boolean | Promise<boolean>;
  setModel?(key: string): Promise<boolean>;
  setEffort?(level: string): void;
  rename?(name: string): void;
  compact?(): Promise<void>;
  cwd: string;
  trusted(): boolean;
  launchAvailable(): boolean;
  launch?(id: string): Promise<void>;
}

function bounded(text: string): string {
  const bytes = Buffer.from(text);
  return bytes.length <= MAX_TEXT ? text : bytes.subarray(0, MAX_TEXT).toString("utf8") + "\n[Output truncated]";
}

function inside(root: string, path: string): boolean {
  const rel = relative(root, path);
  return rel === "" || (!isAbsolute(rel) && rel !== ".." && !rel.startsWith(".." + sep));
}

async function projectPath(root: string, path: string): Promise<string> {
  if (isAbsolute(path) || path.split(/[\\/]/).some(part => part === ".." || part.toLowerCase() === ".git") || path.includes(":")) throw new Error("Use a relative project path");
  const base = await realpath(root);
  const candidate = resolve(base, path || ".");
  if (!inside(base, candidate)) throw new Error("Outside project");
  // Do not follow symlinks in the requested path, including directories.
  let cursor = base;
  for (const part of relative(base, candidate).split(sep).filter(Boolean)) {
    cursor = resolve(cursor, part);
    if ((await lstat(cursor)).isSymbolicLink()) throw new Error("Symbolic links are not supported");
  }
  const resolved = await realpath(candidate);
  if (!inside(base, resolved)) throw new Error("Outside project");
  return resolved;
}

async function projectFiles(root: string, path: string): Promise<unknown> {
  const directory = await projectPath(root, path);
  const entries: { name: string; directory: boolean }[] = [];
  let truncated = false;
  const handle = await opendir(directory);
  for await (const entry of handle) {
    if (entry.name.toLowerCase() === ".git" || !(entry.isFile() || entry.isDirectory())) continue;
    if (entries.length === 150) { truncated = true; break; }
    entries.push({ name: entry.name, directory: entry.isDirectory() });
  }
  entries.sort((a,b) => Number(b.directory) - Number(a.directory) || a.name.localeCompare(b.name));
  return { path, entries, truncated };
}

const digest = (buffer: Buffer) => createHash("sha256").update(buffer).digest("hex");
async function readProjectBytes(root: string, path: string) {
  const file = await projectPath(root, path);
  const stat = await lstat(file);
  if (!stat.isFile()) throw new Error("Not a regular file");
  const flags = constants.O_RDONLY | (process.platform === "win32" ? 0 : constants.O_NOFOLLOW | constants.O_NONBLOCK);
  const handle = await open(file, flags);
  try {
    if (!(await handle.stat()).isFile()) throw new Error("Not a regular file");
    const buffer = Buffer.alloc(MAX_TEXT + 1);
    let size = 0;
    while (size < buffer.length) {
      const { bytesRead } = await handle.read(buffer, size, buffer.length - size, size);
      if (bytesRead === 0) break;
      size += bytesRead;
    }
    const bytes = buffer.subarray(0, size);
    if (bytes.includes(0)) throw new Error("Binary file");
    return { file, mode: stat.mode & 0o777, bytes };
  } finally { await handle.close(); }
}

async function projectRead(root: string, path: string): Promise<unknown> {
  const { bytes } = await readProjectBytes(root, path);
  const truncated = bytes.length > MAX_TEXT;
  const text = truncated ? bounded(bytes.toString("utf8")) : new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  return { path, text, truncated, revision: truncated ? null : digest(bytes) };
}

async function projectWrite(root: string, raw: string): Promise<unknown> {
  const request: unknown = JSON.parse(raw);
  if (!isObject(request) || typeof request.path !== "string" || typeof request.revision !== "string"
      || !/^[a-f0-9]{64}$/.test(request.revision) || typeof request.text !== "string"
      || request.text.includes("\0") || Buffer.byteLength(request.text) > MAX_TEXT) throw new Error("Invalid edit");
  const path = request.path;
  const before = await readProjectBytes(root, path);
  if (before.bytes.length > MAX_TEXT || digest(before.bytes) !== request.revision) throw new Error("File changed");
  // Validate original encoding and replace only a previously read text file.
  new TextDecoder("utf-8", { fatal: true }).decode(before.bytes);
  const folder = await mkdtemp(join(dirname(before.file), ".gentle-edit-"));
  const temporary = join(folder, "replacement");
  try {
    await writeFile(temporary, request.text, { flag: "wx", mode: before.mode });
    if (process.platform !== "win32") await chmod(temporary, before.mode);
    const latest = await readProjectBytes(root, path);
    if (latest.file !== before.file || digest(latest.bytes) !== request.revision) throw new Error("File changed");
    await rename(temporary, latest.file);
  } finally { await rm(folder, { recursive: true, force: true }); }
  return { path, text: request.text, truncated: false, revision: digest(Buffer.from(request.text)) };
}

async function git(root: string, action: Action, value?: string): Promise<unknown> {
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.toUpperCase().startsWith("GIT_")));
  const options = { cwd: root, timeout: 8000, maxBuffer: 256 * 1024, env: { ...env, GIT_TERMINAL_PROMPT: "0", GIT_PAGER: "cat" } };
  const base = ["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "core.hooksPath=", "-c", "color.ui=false", "--literal-pathspecs"];
  // Do not traverse above this workspace into an unrelated parent repo.
  const top = await exec("git", [...base, "rev-parse", "--show-toplevel"], options);
  if (await realpath(top.stdout.trim()) !== await realpath(root)) throw new Error("Workspace must be the repository root");
  let args: string[];
  if (action === "git_stage" || action === "git_unstage") {
    if (!value) throw new Error("Select one file");
    const target = await projectPath(root, value);
    if (!(await lstat(target)).isFile()) throw new Error("Select one regular file");
    args = action === "git_stage" ? ["add", "--", value] : ["restore", "--staged", "--", value];
  } else {
    args = action === "git_status" ? ["status", "--short", "--branch", "--untracked-files=normal", "--ignore-submodules=all"]
      : action === "git_log" ? ["log", "-20", "--oneline", "--no-decorate", "--no-show-signature"]
      : action === "git_branches" ? ["branch", "--list", "--all", "--no-color", "--no-column"]
      : ["diff", "--no-ext-diff", "--no-textconv", "--ignore-submodules=all", "--stat", "--patch", "HEAD", "--"];
  }
  const result = await exec("git", [...base, ...args], options);
  return { text: bounded(result.stdout) };
}

/** Deliberate independent TUI launch, only on Unix with tmux and the installed
 * gentle-shell executable on PATH. No caller-provided command or shell text. */
export async function launchAgent(cwd: string, id: string): Promise<void> {
  if (process.platform === "win32") {
    // Fixed command, no caller-provided shell text. START opens an independent console.
    await exec("cmd.exe", ["/d", "/c", "start", '""', "gentle-shell"], { cwd, windowsHide: true, windowsVerbatimArguments: true, timeout: 8000, maxBuffer: 8192 });
    return;
  }
  await exec("tmux", ["new-session", "-d", "-s", "gentle-" + id, "-c", cwd, "gentle-shell"], { timeout: 8000, maxBuffer: 8192 });
}

/** Read-only calls and mutations share the existing private runtime endpoint.
 * Mutation requests are serialized with prompt admission by SessionControl. */
export class AdvancedControl {
  private activeReads = 0;
  private receipts = new Map<string, { fingerprint: string; result: Promise<AdvancedResult> }>();
  private readonly host: AdvancedHost;
  private readonly admit: () => boolean;
  private readonly reserve: () => (() => void) | undefined;
  constructor(host: AdvancedHost, admit: () => boolean, reserve: () => (() => void) | undefined) { this.host = host; this.admit = admit; this.reserve = reserve; }
  handle(req: AdvancedRequest): Promise<AdvancedResult> {
    const fail = (error: string): AdvancedResult => ({ type: "advanced_result", id: req.id, action: req.action, ok: false, error });
    const fingerprint = JSON.stringify([req.action, req.value]);
    const read = ["state", "files", "read_file", "git_status", "git_log", "git_diff", "git_branches", "shell_agents", "shell_profiles", "providers", "engram", ...SESSION_READS].includes(req.action);
    if (!read) {
      const previous = this.receipts.get(req.id);
      if (previous) return previous.fingerprint === fingerprint ? previous.result : Promise.resolve(fail("Request ID conflict"));
      if (this.receipts.size >= 512) return Promise.resolve(fail("Advanced receipt limit reached"));
    }
    if (read && this.activeReads >= 4) return Promise.resolve(fail("Too many concurrent advanced reads"));
    if (read) this.activeReads++;
    const result = this.perform(req, read).then(data => {
      const response: AdvancedResult = { type: "advanced_result", id: req.id, action: req.action, ok: true, data };
      return Buffer.byteLength(JSON.stringify(response)) <= MAX_FRAME_BYTES ? response : fail("Response too large");
    }).catch((error: unknown) => {
      const message = error instanceof Error ? error.message : "";
      const known = ["File changed", "Project is not trusted", "External control disabled", "Agent busy or control disabled", "Model unavailable", "Effort unavailable", "No persistent launcher", "Workspace must be the repository root", "Symbolic links are not supported", "Dialog expired or invalid response", "Gentle Shell owner unavailable", "Engram unavailable on original host", "Invalid Engram request", "Invalid profile request", "Credential refresh unavailable", "Provider usage refresh unavailable", "Session operation unavailable", "Invalid session request", "Session changed; refresh first", "Session already active", "Session not found", "Session entry not found", "Conversation export exceeds size limit"];
      return fail(known.includes(message) ? message : "Operation refused or failed on the original host");
    }).finally(() => { if (read) this.activeReads--; });
    if (!read) this.receipts.set(req.id, { fingerprint, result });
    return result;
  }
  private async perform(req: AdvancedRequest, read: boolean): Promise<unknown> {
    const host = this.host;
    if (req.action === "state") {
      const state = { ...host.state(), ...await host.stateDetails?.() };
      // Keep the selected model even if a large registry needs truncating.
      const current = state.models.find(m => `${m.provider}/${m.id}` === state.model);
      const models = current ? [current, ...state.models.filter(m => m !== current)] : state.models;
      return { ...state, models: models.slice(0, 150), commands: state.commands.slice(0, 100),
        enabled: this.admit(), sessionOperation: host.sessions?.latest, capabilities: { model: !!host.setModel, effort: !!host.setEffort, rename: !!host.rename, compact: !!host.compact,
          files: host.trusted(), git: host.trusted(), sessions: host.trusted() ? host.sessions?.capabilities : undefined, launch: host.trusted() && host.launchAvailable() && !!host.launch } };
    }
    if (!this.admit()) throw new Error("External control disabled");
    if (read) {
      if (req.action === "shell_agents" || req.action === "shell_profiles" || req.action === "providers") {
        if (!host.extra) throw new Error("Gentle Shell owner unavailable");
        return host.extra(req.action, req.value);
      }
      if (!host.trusted()) throw new Error("Project is not trusted");
      if (req.action === "session_history" || req.action === "session_tree") {
        if (!host.sessions) throw new Error("Session operation unavailable");
        return host.sessions.read(req.action, req.value);
      }
      if (req.action === "engram") {
        if (!host.extra) throw new Error("Engram unavailable on original host");
        return host.extra(req.action, req.value);
      }
      if (req.action === "files") return projectFiles(host.cwd, req.value ?? "");
      if (req.action === "read_file") return projectRead(host.cwd, req.value ?? "");
      return git(host.cwd, req.action);
    }
    // A dialog response must be admitted even while the agent waits on it.
    // The runtime checks its unique ID, kind and exact available options.
    if (req.action === "dialog_answer") {
      if (!await host.answerDialog?.(req.value ?? "")) throw new Error("Dialog expired or invalid response");
      return { accepted: true };
    }
    const release = this.reserve();
    if (!release) throw new Error("Agent busy or control disabled");
    try {
      switch (req.action) {
        case "session_new": case "session_resume": case "session_fork": case "session_navigate": case "session_close": case "session_export":
          if (!host.trusted()) throw new Error("Project is not trusted");
          if (!host.sessions) throw new Error("Session operation unavailable");
          return await host.sessions.perform(req.action, req.value);
        case "profile_apply": case "profile_clear": case "refresh_credentials": case "refresh_usage":
          if (!host.extra) throw new Error("Gentle Shell owner unavailable");
          return await host.extra(req.action, req.value);
        case "set_model":
          if (!host.setModel || !host.state().models.some(m => m.provider + "/" + m.id === req.value) || !await host.setModel(req.value!)) throw new Error("Model unavailable");
          break;
        case "set_effort":
          if (!host.setEffort || !host.state().levels.includes(req.value ?? "")) throw new Error("Effort unavailable");
          host.setEffort(req.value!); break;
        case "write_file":
          if (!host.trusted()) throw new Error("Project is not trusted");
          return await projectWrite(host.cwd, req.value ?? "");
        case "git_stage": case "git_unstage":
          if (!host.trusted()) throw new Error("Project is not trusted");
          return await git(host.cwd, req.action, req.value);
        case "rename":
          if (!host.rename || !req.value?.trim() || req.value.length > 120 || /[\r\n]/.test(req.value)) throw new Error("Invalid name");
          host.rename(req.value.trim()); break;
        case "compact":
          if (!host.compact) throw new Error("Compaction unavailable");
          await host.compact(); break;
        case "launch":
          if (!host.trusted() || !host.launchAvailable() || !host.launch) throw new Error("No persistent launcher");
          await host.launch(req.id); return { accepted: true, session: "gentle-" + req.id, platform: process.platform };
        default: throw new Error("Unsupported action");
      }
      return { accepted: true };
    } finally { release(); }
  }
}
