import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { Duplex } from "node:stream";
import { win32 } from "node:path";
import { psQuote } from "./platform.ts";
import { IpcClient } from "./ipc-client.ts";
import { isDiscoveredSession, type DiscoveredSession } from "./registry.ts";

export interface SshTarget { host: string; remoteCli: string; remoteNode?: string; remotePlatform?: "unix" | "win32" }
export type SpawnSsh = (args: readonly string[]) => ChildProcessWithoutNullStreams;
const MAX_LIST_BYTES = 4 * 1024 * 1024;
const SSH_TIMEOUT_MS = 20000;
const INSTANCE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function shellQuote(value: string): string {
  if (/[\x00-\x1f\x7f]/.test(value)) throw new Error("Invalid control character in remote argument");
  return "'" + value.replace(/'/g, "'\\''") + "'";
}

export function sshArgs(target: SshTarget, operation: "list" | "relay", id?: string): string[] {
  if (!/^(?:[A-Za-z0-9_][A-Za-z0-9_.-]*@)?[A-Za-z0-9_][A-Za-z0-9_.:-]*$/.test(target.host)) throw new Error("Invalid SSH host or alias");
  const windows = target.remotePlatform === "win32";
  const absolute = (path: string): boolean => windows ? /^[A-Za-z]:[\\\\/]/.test(path) && win32.isAbsolute(path) : path.startsWith("/");
  if (!absolute(target.remoteCli) || (target.remoteNode !== undefined && !absolute(target.remoteNode))) {
    throw new Error("Remote CLI and optional Node executable paths must be absolute");
  }
  if (operation === "relay" && (!id || !INSTANCE.test(id))) throw new Error("Invalid instance ID");
  const argv = ["--experimental-strip-types", target.remoteCli, operation, ...(operation === "relay" ? [id!] : [])];
  const executable = target.remoteNode ?? (windows ? "node.exe" : "node");
  let command: string;
  if (windows) {
    if ([executable, ...argv].some(v => /["\x00-\x1f\x7f]/.test(v))) throw new Error("Invalid Windows remote argument");
    // Inherit the original binary stdio handles; never use a PowerShell text pipeline.
    const args = argv.map(v => '"' + v + '"').join(" ");
    const script = "$ErrorActionPreference='Stop'; $i=New-Object System.Diagnostics.ProcessStartInfo; " +
      "$i.FileName=" + psQuote(executable) + "; $i.Arguments=" + psQuote(args) +
      "; $i.UseShellExecute=$false; $p=[System.Diagnostics.Process]::Start($i); $p.WaitForExit(); exit $p.ExitCode";
    command = "powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand " + Buffer.from(script, "utf16le").toString("base64");
  } else command = [executable, ...argv].map(shellQuote).join(" ");
  return ["-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
    "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3",
    "-o", "ClearAllForwardings=yes", "-o", "ForwardAgent=no", "-o", "ForwardX11=no",
    "-o", "PermitLocalCommand=no", "--", target.host, command];
}

const defaultSpawn: SpawnSsh = args => spawn("ssh", [...args], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });

function capture(child: ChildProcessWithoutNullStreams, timeout: number): Promise<string> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    let size = 0;
    let finished = false;
    const done = (error?: Error): void => {
      if (finished) return;
      finished = true; clearTimeout(timer);
      if (error) { child.kill(); reject(error); }
      else resolve(Buffer.concat(chunks).toString("utf8"));
    };
    const timer = setTimeout(() => done(new Error("SSH discovery timed out")), timeout);
    child.stderr.resume();
    child.stdin.on("error", () => {});
    child.stdin.end();
    child.stdout.on("data", (chunk: Buffer) => {
      if (finished) return;
      size += chunk.length;
      if (size > MAX_LIST_BYTES) done(new Error("SSH discovery response too large"));
      else chunks.push(chunk);
    });
    child.on("error", done);
    child.once("close", (code, signal) => done(code === 0 ? undefined : new Error(`SSH discovery failed (${signal ?? code}); verify SSH credentials, host key and remote CLI path`)));
  });
}

export class SshBridge {
  private readonly target: SshTarget;
  private readonly spawnSsh: SpawnSsh;
  constructor(target: SshTarget, spawnSsh = defaultSpawn) {
    this.target = { ...target };
    this.spawnSsh = spawnSsh;
    sshArgs(this.target, "list");
  }

  private get timeout(): number { return this.target.remotePlatform === "win32" ? 60000 : SSH_TIMEOUT_MS; }

  async list(): Promise<DiscoveredSession[]> {
    const result: unknown = JSON.parse(await capture(this.spawnSsh(sshArgs(this.target, "list")), this.timeout));
    if (!Array.isArray(result) || !result.every(isDiscoveredSession)) throw new Error("Invalid remote discovery response");
    return result;
  }

  /** Raw relay for external protocol clients; caller owns the stream. */
  openRelay(id: string): Duplex {
    const child = this.spawnSsh(sshArgs(this.target, "relay", id));
    child.stderr.resume();
    const stream = Duplex.from({ readable: child.stdout, writable: child.stdin });
    child.on("error", (error) => stream.destroy(error));
    child.once("close", (code, signal) => {
      if (!stream.destroyed) stream.destroy(new Error(`SSH relay closed (${signal ?? code})`));
    });
    stream.once("close", () => { if (child.exitCode === null && child.signalCode === null) child.kill(); });
    return stream;
  }

  async connect(id: string): Promise<IpcClient> {
    return IpcClient.fromTransport(id, this.openRelay(id), this.timeout);
  }
}
